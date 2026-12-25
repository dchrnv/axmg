//! Реальная полка (этаж) поверх общего append-only `Store`.
//!
//! `Store` хранит неизменяемые тела токенов в одной плоской арене.
//! `Floor` добавляет поверх него явный этаж: собственный словарь (`tokens`),
//! последовательность (`sequence`), частоты (`counts`) и статистику переходов.
//! Тела токенов не копируются — полка оперирует только `TokenId`.

use crate::store::{Store, TokenId};
use std::collections::{HashMap, HashSet};

/// Распределение следующего токена для одного контекста.
#[derive(Clone, Debug, Default)]
pub struct TransitionRow {
    pub next_counts: HashMap<TokenId, u64>,
    pub total: u64,
}

impl TransitionRow {
    pub fn record(&mut self, next: TokenId) {
        *self.next_counts.entry(next).or_insert(0) += 1;
        self.total += 1;
    }

    /// Энтропия ветвления $H(X \mid ctx)$ в битах (каузальная: не смотрит на следующий токен).
    pub fn entropy_bits(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        let total = self.total as f64;
        self.next_counts
            .values()
            .filter(|&&c| c > 0)
            .map(|&c| {
                let p = c as f64 / total;
                -p * p.log2()
            })
            .sum()
    }

    /// Удивительность (surprisal) конкретного перехода $-\log_2 P(\text{next} \mid ctx)$ в битах.
    pub fn surprisal_bits(&self, next: TokenId) -> Option<f64> {
        if self.total == 0 {
            return None;
        }
        let c = *self.next_counts.get(&next)?;
        if c == 0 {
            return None;
        }
        let p = c as f64 / self.total as f64;
        Some(-p.log2())
    }
}

/// Одна полка (этаж) иерархии представлений поверх `Store`.
#[derive(Clone, Debug)]
pub struct Floor {
    pub index: u32,
    pub tokens: Vec<TokenId>,
    token_set: HashSet<TokenId>,
    pub sequence: Vec<TokenId>,
    counts: HashMap<TokenId, u64>,
    transitions: HashMap<TokenId, TransitionRow>,
}

impl Floor {
    pub fn new(index: u32) -> Self {
        Self {
            index,
            tokens: Vec::new(),
            token_set: HashSet::new(),
            sequence: Vec::new(),
            counts: HashMap::new(),
            transitions: HashMap::new(),
        }
    }

    /// Построить базовую полку 0 из сырых байт, интернируя их в `Store`.
    pub fn from_bytes(store: &mut Store, bytes: &[u8]) -> Self {
        let mut floor = Self::new(0);
        floor.sequence.reserve(bytes.len());
        for &b in bytes {
            let id = store.intern(0, &[b as u32]);
            store.touch(id);
            floor.push(id);
        }
        floor
    }

    /// Построить текстовую полку символов Unicode поверх фабричных байт уровня 0.
    ///
    /// Однобайтовые ASCII-символы переиспользуют фабричный токен уровня 0;
    /// многобайтовые символы UTF-8 интернируются как плоские n-арные узлы уровня 1
    /// над своими байтами. Поэтому возвращаемая полка имеет `index = 1`, и
    /// следующая полка (отрезки BLT/H-Net) естественным образом получает уровень 2.
    pub fn from_str_chars(store: &mut Store, text: &str) -> Self {
        let mut floor = Self::new(1);
        floor.sequence.reserve(text.chars().count());
        let mut buf = [0u8; 4];
        for ch in text.chars() {
            let encoded = ch.encode_utf8(&mut buf).as_bytes();
            let id = if encoded.len() == 1 {
                store.intern(0, &[encoded[0] as u32])
            } else {
                let mut child_ids = [0u32; 4];
                for (i, &b) in encoded.iter().enumerate() {
                    let bid = store.intern(0, &[b as u32]);
                    store.touch(bid);
                    child_ids[i] = bid;
                }
                store.intern(1, &child_ids[..encoded.len()])
            };
            store.touch(id);
            floor.push(id);
        }
        floor
    }

    /// Добавить один токен в конец потока этой полки.
    pub fn push(&mut self, id: TokenId) {
        if let Some(&prev) = self.sequence.last() {
            self.transitions.entry(prev).or_default().record(id);
        }
        if self.token_set.insert(id) {
            self.tokens.push(id);
        }
        *self.counts.entry(id).or_insert(0) += 1;
        self.sequence.push(id);
    }

    /// Длина последовательности на этой полке.
    pub fn len(&self) -> usize {
        self.sequence.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sequence.is_empty()
    }

    /// Размер словаря (число уникальных токенов на этой полке).
    pub fn vocab_len(&self) -> usize {
        self.tokens.len()
    }

    /// Число уникальных токенов на этой полке, встретившихся минимум `min_count` раз.
    pub fn vocab_len_min_count(&self, min_count: u64) -> usize {
        self.counts.values().filter(|&&c| c >= min_count).count()
    }

    pub fn contains(&self, id: TokenId) -> bool {
        self.token_set.contains(&id)
    }

    pub fn count_of(&self, id: TokenId) -> u64 {
        self.counts.get(&id).copied().unwrap_or(0)
    }

    pub fn transition_row(&self, prev: TokenId) -> Option<&TransitionRow> {
        self.transitions.get(&prev)
    }

    /// Энтропия ветвления после токена `prev` на этой полке.
    pub fn conditional_entropy(&self, prev: TokenId) -> Option<f64> {
        self.transitions.get(&prev).map(TransitionRow::entropy_bits)
    }

    /// Побитно раскрыть последовательность этой полки обратно в исходные байты.
    pub fn decode_bytes(&self, store: &Store) -> Vec<u8> {
        let mut out = Vec::new();
        for &id in &self.sequence {
            out.extend_from_slice(&store.bytes_of(id));
        }
        out
    }
}

/// Причина остановки роста `FloorStack`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FloorStackStop {
    /// Достигнут предохранитель `max_floors`.
    MaxFloors,
    /// Поток стал короче `min_seq_len`.
    TooShort { len: usize },
    /// Сжатие очередного этажа ниже `min_compression`.
    LowCompression { ratio: f64 },
    /// Доля повторяющихся (>= 2 раз) узлов на новом этаже ниже `min_repeated_ratio`.
    LowRepetition { repeated_ratio: f64 },
}

/// Параметры многоэтажного роста (принцип H-Net: одно правило этаж за этажом).
#[derive(Clone, Copy, Debug)]
pub struct FloorStackConfig {
    pub order: usize,
    pub boundary: crate::boundary::BoundaryConfig,
    /// Минимальная длина потока для попытки построить следующий этаж.
    pub min_seq_len: usize,
    /// Минимальное сжатие `prev.len() / next.len()` для принятия нового этажа.
    pub min_compression: f64,
    /// Минимальная доля уникальных токенов с частотой >= 2 на новом этаже.
    pub min_repeated_ratio: f64,
    /// Предохранитель числа дополнительных этажей (не фиксированная архитектура).
    pub max_floors: usize,
}

impl Default for FloorStackConfig {
    fn default() -> Self {
        Self {
            order: 2,
            boundary: crate::boundary::BoundaryConfig {
                cut_on_unknown: true,
                ..crate::boundary::BoundaryConfig::default()
            },
            min_seq_len: 32,
            min_compression: 1.08,
            min_repeated_ratio: 0.05,
            max_floors: 12,
        }
    }
}

/// Стопка реальных полок поверх одного общего `Store`.
#[derive(Clone, Debug)]
pub struct FloorStack {
    pub floors: Vec<Floor>,
    pub stop_reason: FloorStackStop,
}

impl FloorStack {
    /// Выращивать этажи поверх `base`, пока очередное применение того же правила
    /// границы реально сжимает поток и порождает повторяемые узлы.
    pub fn build(store: &mut Store, base: Floor, cfg: &FloorStackConfig) -> Self {
        let mut floors = vec![base];
        let mut stop_reason = FloorStackStop::MaxFloors;

        for _ in 0..cfg.max_floors {
            let prev = floors.last().expect("floors always non-empty");
            if prev.len() < cfg.min_seq_len {
                stop_reason = FloorStackStop::TooShort { len: prev.len() };
                break;
            }
            let mut model = crate::boundary::ContextModel::new(cfg.order);
            model.fit(&prev.sequence);
            let next = crate::boundary::segment_to_floor(store, prev, &model, &cfg.boundary);

            let ratio = prev.len() as f64 / next.len().max(1) as f64;
            if ratio < cfg.min_compression {
                stop_reason = FloorStackStop::LowCompression { ratio };
                break;
            }
            let repeated = next.vocab_len_min_count(2) as f64;
            let repeated_ratio = repeated / next.vocab_len().max(1) as f64;
            if repeated_ratio < cfg.min_repeated_ratio {
                stop_reason = FloorStackStop::LowRepetition { repeated_ratio };
                break;
            }
            floors.push(next);
        }

        Self {
            floors,
            stop_reason,
        }
    }

    pub fn top(&self) -> &Floor {
        self.floors.last().expect("floors always non-empty")
    }

    pub fn decode_bytes(&self, store: &Store) -> Vec<u8> {
        self.top().decode_bytes(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_tracks_vocab_counts_transitions_and_roundtrips() {
        let mut store = Store::new();
        store.init_factory();
        let bytes = b"abacab";
        let floor = Floor::from_bytes(&mut store, bytes);

        assert_eq!(floor.index, 0);
        assert_eq!(floor.len(), 6);
        assert_eq!(floor.vocab_len(), 3);
        assert_eq!(floor.decode_bytes(&store), bytes);

        let a = store.intern(0, &[b'a' as u32]);
        let b = store.intern(0, &[b'b' as u32]);
        assert_eq!(floor.count_of(a), 3);
        assert_eq!(floor.count_of(b), 2);
        // После 'a' встречаются 'b' (2 раза) и 'c' (1 раз) => энтропия > 0.
        let h_a = floor.conditional_entropy(a).expect("row for a");
        assert!(h_a > 0.9 && h_a < 0.93, "unexpected entropy {h_a}");
    }

    #[test]
    fn from_str_chars_keeps_multibyte_utf8_intact_and_roundtrips() {
        let mut store = Store::new();
        store.init_factory();
        let text = "Привет, 孔明!";
        let floor = Floor::from_str_chars(&mut store, text);

        assert_eq!(floor.index, 1);
        assert_eq!(floor.len(), text.chars().count());
        assert_eq!(floor.decode_bytes(&store), text.as_bytes());
    }

    #[test]
    fn floor_stack_grows_multiple_floors_and_roundtrips_losslessly() {
        let mut store = Store::new();
        store.init_factory();
        let text = "alpha beta gamma alpha beta delta alpha beta gamma ".repeat(40);
        let base = Floor::from_str_chars(&mut store, &text);
        let cfg = FloorStackConfig {
            boundary: crate::boundary::BoundaryConfig {
                min_context_count: 3,
                min_bits: 0.8,
                min_delta_bits: 0.3,
                max_chunk_len: 16,
                cut_on_unknown: true,
                ..crate::boundary::BoundaryConfig::default()
            },
            min_compression: 1.05,
            min_repeated_ratio: 0.05,
            ..FloorStackConfig::default()
        };
        let stack = FloorStack::build(&mut store, base, &cfg);
        assert!(stack.floors.len() >= 2, "ожидался рост хотя бы на 1 этаж");
        assert_eq!(stack.decode_bytes(&store), text.as_bytes());
    }
}
