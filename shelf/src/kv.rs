//! Постоянный KV-индекс поверх `Store` и `Floor`.
//!
//! В отличие от временного KV-кэша в нейросетях, ключи (`K`) и значения (`V`)
//! здесь хранятся постоянно как отдельный пересчитываемый индекс (не меняя
//! неизменяемые тела `Store`).
//!
//! - `key`: разреженный L2-нормированный профиль PPMI-соседей токена.
//! - `value`: метаданные полки, частота, число детей и топ-связи.
//! - Поиск по запросу `query` сравнивает запрос со всеми строками `K`
//!   (косинусное сходство = скалярное произведение) и возвращает топ-`limit`
//!   подходящих вещей даже когда точное имя искомого узла неизвестно.

use crate::floor::Floor;
use crate::store::{Store, TokenId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// Значение (`V`), которое отдаёт найденная вещь.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KvValue {
    pub floor: u32,
    pub count: u64,
    pub children_len: usize,
    pub top_neighbors: Vec<(TokenId, f32)>,
}

/// Одна строка постоянной пары ключ/значение (`K`, `V`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KvEntry {
    pub token_id: TokenId,
    /// Отсортированный по `TokenId` L2-нормированный разреженный ключ.
    pub key: Vec<(TokenId, f32)>,
    pub value: KvValue,
}

/// Результат поиска в `KvStore`.
#[derive(Clone, Debug)]
pub struct KvHit<'a> {
    pub token_id: TokenId,
    pub score: f32,
    pub value: &'a KvValue,
}

/// Параметры построения постоянного KV-индекса.
#[derive(Clone, Copy, Debug)]
pub struct KvConfig {
    /// Ширина контекстного окна в обе стороны на данной полке.
    pub window: usize,
    /// Минимальная частота токена на полке для включения в индекс.
    pub min_token_count: u64,
    /// Минимальная частота пары `(token, neighbor)` для расчёта PPMI.
    pub min_pair_count: u64,
    /// Максимум признаков в ключе `key` и соседей в `value`.
    pub top_k_features: usize,
}

impl Default for KvConfig {
    fn default() -> Self {
        Self {
            window: 3,
            min_token_count: 2,
            min_pair_count: 2,
            top_k_features: 32,
        }
    }
}

/// Постоянное KV-хранилище, построенное поверх одной полки (`Floor`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KvStore {
    pub floor: u32,
    pub entries: Vec<KvEntry>,
    #[serde(skip)]
    by_token: HashMap<TokenId, usize>,
}

#[inline]
fn dot_sorted(a: &[(TokenId, f32)], b: &[(TokenId, f32)]) -> f32 {
    let (mut i, mut j) = (0usize, 0usize);
    let mut sum = 0.0f32;
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                sum += a[i].1 * b[j].1;
                i += 1;
                j += 1;
            }
        }
    }
    sum
}

fn normalize_and_sort(mut features: Vec<(TokenId, f32)>) -> Vec<(TokenId, f32)> {
    // Слить дубликаты по TokenId.
    features.sort_by_key(|&(id, _)| id);
    let mut merged: Vec<(TokenId, f32)> = Vec::with_capacity(features.len());
    for (id, w) in features {
        if w <= 0.0 {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.0 == id {
                last.1 += w;
                continue;
            }
        }
        merged.push((id, w));
    }
    let norm = merged.iter().map(|(_, w)| w * w).sum::<f32>().sqrt();
    if norm > 0.0 {
        for (_, w) in &mut merged {
            *w /= norm;
        }
    }
    merged
}

impl KvStore {
    /// Построить постоянные пары `(K, V)` из контекстной статистики `floor`.
    pub fn build_from_floor(store: &Store, floor: &Floor, cfg: &KvConfig) -> Self {
        let seq = &floor.sequence;
        let mut cooc: HashMap<TokenId, HashMap<TokenId, u64>> = HashMap::new();
        let mut row_totals: HashMap<TokenId, u64> = HashMap::new();
        let mut col_totals: HashMap<TokenId, u64> = HashMap::new();
        let mut grand_total: u64 = 0;

        for i in 0..seq.len() {
            let center = seq[i];
            if floor.count_of(center) < cfg.min_token_count {
                continue;
            }
            let start = i.saturating_sub(cfg.window);
            let end = (i + cfg.window + 1).min(seq.len());
            for j in start..end {
                if i == j {
                    continue;
                }
                let neigh = seq[j];
                *cooc.entry(center).or_default().entry(neigh).or_insert(0) += 1;
                *row_totals.entry(center).or_insert(0) += 1;
                *col_totals.entry(neigh).or_insert(0) += 1;
                grand_total += 1;
            }
        }

        let mut token_ids: Vec<TokenId> = cooc.keys().copied().collect();
        token_ids.sort_unstable();

        let total_f = grand_total.max(1) as f64;
        let mut entries = Vec::with_capacity(token_ids.len());
        let mut by_token = HashMap::with_capacity(token_ids.len());

        for tid in token_ids {
            let row_sum = row_totals.get(&tid).copied().unwrap_or(0) as f64;
            if row_sum == 0.0 {
                continue;
            }
            let neighs = &cooc[&tid];
            let mut scored: Vec<(TokenId, f32)> = Vec::new();
            for (&nid, &c) in neighs {
                if c < cfg.min_pair_count {
                    continue;
                }
                let col_sum = col_totals.get(&nid).copied().unwrap_or(0) as f64;
                if col_sum == 0.0 {
                    continue;
                }
                let pmi = ((c as f64 * total_f) / (row_sum * col_sum)).log2();
                if pmi > 0.0 {
                    scored.push((nid, pmi as f32));
                }
            }
            if scored.is_empty() {
                continue;
            }
            scored.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
            scored.truncate(cfg.top_k_features);

            let top_neighbors = scored.clone();
            let key = normalize_and_sort(scored);
            let idx = entries.len();
            by_token.insert(tid, idx);
            entries.push(KvEntry {
                token_id: tid,
                key,
                value: KvValue {
                    floor: floor.index,
                    count: floor.count_of(tid),
                    children_len: store.get(tid).1.len(),
                    top_neighbors,
                },
            });
        }

        Self {
            floor: floor.index,
            entries,
            by_token,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, token_id: TokenId) -> Option<&KvEntry> {
        self.by_token.get(&token_id).map(|&i| &self.entries[i])
    }

    /// Поиск по признакам/соседям (`query`), когда имя искомой вещи неизвестно.
    pub fn query_by_features(&self, query: &[(TokenId, f32)], limit: usize) -> Vec<KvHit<'_>> {
        if limit == 0 || query.is_empty() {
            return Vec::new();
        }
        let q = normalize_and_sort(query.to_vec());
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<KvHit<'_>> = self
            .entries
            .iter()
            .filter_map(|e| {
                let s = dot_sorted(&q, &e.key);
                if s > 0.0 {
                    Some(KvHit {
                        token_id: e.token_id,
                        score: s,
                        value: &e.value,
                    })
                } else {
                    None
                }
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.token_id.cmp(&b.token_id))
        });
        hits.truncate(limit);
        hits
    }

    /// Поиск вещей с наиболее похожим контекстным ключом (`K`) — аналог по роли/окружению.
    pub fn query_similar(&self, token_id: TokenId, limit: usize) -> Vec<KvHit<'_>> {
        let Some(entry) = self.get(token_id) else {
            return Vec::new();
        };
        let mut hits = self.query_by_features(&entry.key, limit + 1);
        hits.retain(|h| h.token_id != token_id);
        hits.truncate(limit);
        hits
    }

    /// Сохранить постоянный KV-индекс в отдельный JSON-файл вне `Store`.
    pub fn save_json(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let file = std::fs::File::create(path)?;
        serde_json::to_writer(file, self)?;
        Ok(())
    }

    /// Загрузить постоянный KV-индекс и восстановить таблицу `by_token`.
    pub fn load_json(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let file = std::fs::File::open(path)?;
        let mut kv: Self = serde_json::from_reader(file)?;
        kv.by_token = kv
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.token_id, i))
            .collect();
        Ok(kv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::floor::Floor;

    #[test]
    fn kv_finds_entity_by_context_without_its_name_and_persists() {
        let mut store = Store::new();
        store.init_factory();
        // Два разных «предмета» (X и Y) с разными устойчивыми окружениями.
        let mut seq = Vec::new();
        for _ in 0..10 {
            for b in [b'a', b'b', b'X', b'c', b'd', b' '] {
                seq.push(store.intern(0, &[b as u32]));
            }
            for b in [b'p', b'q', b'Y', b'r', b's', b' '] {
                seq.push(store.intern(0, &[b as u32]));
            }
        }
        let mut floor = Floor::new(0);
        for id in seq {
            floor.push(id);
        }

        let kv = KvStore::build_from_floor(&store, &floor, &KvConfig::default());
        let id_x = store.intern(0, &[b'X' as u32]);
        let id_a = store.intern(0, &[b'a' as u32]);
        let id_b = store.intern(0, &[b'b' as u32]);
        let id_c = store.intern(0, &[b'c' as u32]);
        let id_d = store.intern(0, &[b'd' as u32]);

        // Ищем по признакам окружения ('a', 'b', 'c', 'd') — без самого 'X'.
        let query = [(id_a, 1.0), (id_b, 1.0), (id_c, 1.0), (id_d, 1.0)];
        let hits = kv.query_by_features(&query, 3);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].token_id, id_x, "ожидали найти X по его соседям");

        // Round-trip сохранения на диск.
        let path = std::env::temp_dir().join(format!("axmg_kv_test_{}.json", std::process::id()));
        kv.save_json(&path).expect("save_json");
        let loaded = KvStore::load_json(&path).expect("load_json");
        let _ = std::fs::remove_file(&path);

        assert_eq!(loaded.len(), kv.len());
        let hits2 = loaded.query_by_features(&query, 3);
        assert_eq!(hits2[0].token_id, id_x);
    }
}
