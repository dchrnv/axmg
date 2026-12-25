//! Растущая книга образцов (Growing Vector Quantizer) для сенсорных потоков.
//!
//! В отличие от классического VQ с фиксированным размером книги кодов, здесь
//! новый образец (прототип) создаётся тогда, когда входной вектор не похож
//! ни на один существующий (расстояние L2 больше `threshold`).
//!
//! Каждый образец получает детерминированный `TokenId` в `Store` (на уровне 1
//! с тегом канала `[channel_tag, id_be_bytes]`), поэтому выходной поток сразу
//! ложится в `Floor` и может идти дальше через `FloorStack`, `boundary`,
//! `segment` и `KvStore` — по той же схеме, что и текст.

use crate::floor::Floor;
use crate::store::{Store, TokenId};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Параметры растущего VQ.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct VqConfig {
    /// Размерность входного вектора.
    pub dim: usize,
    /// Порог расстояния L2: дальше него создаётся новый образец.
    pub threshold: f32,
    /// Максимум образцов (`0` = без ограничения).
    pub max_prototypes: usize,
    /// Скорость плавной подстройки центроида (`0.0` = неизменяемые прототипы).
    pub ema_alpha: f32,
    /// L2-нормировать ли входной вектор (инвариантность к громкости/масштабу).
    pub normalize: bool,
    /// Тег канала для изоляции токенов разных сенсоров в общем `Store`.
    pub channel_tag: u8,
}

impl Default for VqConfig {
    fn default() -> Self {
        Self {
            dim: 8,
            threshold: 0.35,
            max_prototypes: 4096,
            ema_alpha: 0.05,
            normalize: true,
            channel_tag: b'V',
        }
    }
}

/// Один образец (прототип) в растущей книге кодов.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VqPrototype {
    pub id: u32,
    pub token_id: TokenId,
    pub centroid: Vec<f32>,
    pub hits: u64,
}

fn l2_normalize(src: &[f32]) -> Vec<f32> {
    let norm = src.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-12 {
        src.iter().map(|x| x / norm).collect()
    } else {
        vec![0.0; src.len()]
    }
}

#[inline]
fn l2_distance(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| {
            let d = x - y;
            d * d
        })
        .sum::<f32>()
        .sqrt()
}

fn intern_prototype(store: &mut Store, channel_tag: u8, proto_id: u32) -> TokenId {
    let id_bytes = proto_id.to_be_bytes();
    let mut child_ids = [0u32; 5];
    child_ids[0] = store.intern(0, &[channel_tag as u32]);
    store.touch(child_ids[0]);
    for (i, &b) in id_bytes.iter().enumerate() {
        child_ids[i + 1] = store.intern(0, &[b as u32]);
        store.touch(child_ids[i + 1]);
    }
    store.intern(1, &child_ids)
}

/// Растущий векторный квантователь (отдельная библиотека поверх `Store`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GrowingVq {
    pub cfg: VqConfig,
    prototypes: Vec<VqPrototype>,
}

impl GrowingVq {
    pub fn new(cfg: VqConfig) -> Self {
        assert!(cfg.dim > 0, "VqConfig::dim must be > 0");
        Self {
            cfg,
            prototypes: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.prototypes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.prototypes.is_empty()
    }

    pub fn prototypes(&self) -> &[VqPrototype] {
        &self.prototypes
    }

    fn prepare(&self, vec: &[f32]) -> Vec<f32> {
        assert_eq!(
            vec.len(),
            self.cfg.dim,
            "vector dim mismatch: got {}, expected {}",
            vec.len(),
            self.cfg.dim
        );
        if self.cfg.normalize {
            l2_normalize(vec)
        } else {
            vec.to_vec()
        }
    }

    /// Найти ближайший существующий образец без изменения книги кодов.
    pub fn nearest(&self, vec: &[f32]) -> Option<(u32, f32)> {
        if self.prototypes.is_empty() {
            return None;
        }
        let v = self.prepare(vec);
        let mut best_id = 0u32;
        let mut best_dist = f32::INFINITY;
        for p in &self.prototypes {
            let d = l2_distance(&v, &p.centroid);
            if d < best_dist {
                best_dist = d;
                best_id = p.id;
            }
        }
        Some((best_id, best_dist))
    }

    /// Квантовать один вектор: вернуть `(proto_id, token_id, created_new)`.
    pub fn quantize(&mut self, store: &mut Store, vec: &[f32]) -> (u32, TokenId, bool) {
        let v = self.prepare(vec);
        let mut best_idx: Option<usize> = None;
        let mut best_dist = f32::INFINITY;

        for (idx, p) in self.prototypes.iter().enumerate() {
            let d = l2_distance(&v, &p.centroid);
            if d < best_dist {
                best_dist = d;
                best_idx = Some(idx);
            }
        }

        let can_grow = self.cfg.max_prototypes == 0 || self.prototypes.len() < self.cfg.max_prototypes;
        if let Some(idx) = best_idx {
            if best_dist <= self.cfg.threshold || !can_grow {
                let p = &mut self.prototypes[idx];
                p.hits += 1;
                if self.cfg.ema_alpha > 0.0 {
                    let a = self.cfg.ema_alpha;
                    for (c, &x) in p.centroid.iter_mut().zip(v.iter()) {
                        *c = (1.0 - a) * *c + a * x;
                    }
                    if self.cfg.normalize {
                        p.centroid = l2_normalize(&p.centroid);
                    }
                }
                let token_id = p.token_id;
                let proto_id = p.id;
                store.touch(token_id);
                return (proto_id, token_id, false);
            }
        }

        let proto_id = self.prototypes.len() as u32;
        let token_id = intern_prototype(store, self.cfg.channel_tag, proto_id);
        store.touch(token_id);
        self.prototypes.push(VqPrototype {
            id: proto_id,
            token_id,
            centroid: v,
            hits: 1,
        });
        (proto_id, token_id, true)
    }

    /// Пропустить поток векторов через растущий VQ и вернуть готовую полку (`index = 1`)
    /// для дальнейшей передачи в `FloorStack` и `KvStore`.
    pub fn encode_to_floor(&mut self, store: &mut Store, stream: &[Vec<f32>]) -> Floor {
        let mut floor = Floor::new(1);
        for v in stream {
            let (_, tid, _) = self.quantize(store, v);
            floor.push(tid);
        }
        floor
    }

    pub fn save_json(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let file = std::fs::File::create(path)?;
        serde_json::to_writer(file, self)?;
        Ok(())
    }

    pub fn load_json(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let file = std::fs::File::open(path)?;
        let vq: Self = serde_json::from_reader(file)?;
        Ok(vq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::floor::FloorStack;

    #[test]
    fn growing_vq_collapses_similar_vectors_and_grows_for_novel_ones() {
        let mut store = Store::new();
        store.init_factory();
        let cfg = VqConfig {
            dim: 4,
            threshold: 0.25,
            max_prototypes: 64,
            ema_alpha: 0.0,
            normalize: true,
            channel_tag: b'A',
        };
        let mut vq = GrowingVq::new(cfg);

        // Почти одинаковые векторы разной громкости должны лечь в один образец.
        let (p1, t1, new1) = vq.quantize(&mut store, &[1.0, 0.0, 0.0, 0.0]);
        let (p2, t2, new2) = vq.quantize(&mut store, &[5.0, 0.1, 0.0, 0.0]);
        assert!(new1);
        assert!(!new2);
        assert_eq!(p1, p2);
        assert_eq!(t1, t2);

        // Ортогональный вектор обязан родить новый образец.
        let (p3, t3, new3) = vq.quantize(&mut store, &[0.0, 0.0, 1.0, 0.0]);
        assert!(new3);
        assert_ne!(p1, p3);
        assert_ne!(t1, t3);
        assert_eq!(vq.len(), 2);
    }

    #[test]
    fn vq_feeds_floor_stack_end_to_end() {
        let mut store = Store::new();
        store.init_factory();
        let mut vq = GrowingVq::new(VqConfig {
            dim: 4,
            threshold: 0.2,
            ema_alpha: 0.05,
            ..VqConfig::default()
        });

        let a = vec![1.0, 0.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0, 0.0];
        let c = vec![0.0, 0.0, 1.0, 0.0];
        let mut stream = Vec::new();
        for _ in 0..40 {
            stream.push(a.clone());
            stream.push(b.clone());
            stream.push(c.clone());
        }

        let floor = vq.encode_to_floor(&mut store, &stream);
        assert_eq!(vq.len(), 3);
        assert_eq!(floor.len(), 120);

        let stack = FloorStack::build(&mut store, floor, &crate::floor::FloorStackConfig::default());
        assert!(stack.floors.len() >= 1);
        assert_eq!(stack.decode_bytes(&store), stack.floors[0].decode_bytes(&store));
    }
}
