//! Сегментация потока на n-арные отрезки по неожиданности (в духе BLT).
//!
//! В отличие от попарного слияния в `merge.rs`, этот модуль режет поток
//! там, где следующий элемент трудно предсказать по уже накопленной
//! статистике контекстов. Отрезок любой длины (1, 2, 3, 4, …) целиком
//! интернируется в `Store` как один плоский узел следующей полки (`Floor`).
//!
//! В коде нет знаний о языке, UTF-8, пробелах или пунктуации.

use crate::floor::{Floor, TransitionRow};
use crate::store::{Store, TokenId};
use std::collections::HashMap;

/// Статистическая модель контекстов порядка `order` (без нейросети).
///
/// Поддерживает откат (backoff) от самого длинного контекста длины `order`
/// к более короткому (вплоть до 1), пока не найдётся контекст с достаточным
/// числом наблюдений `min_count`.
#[derive(Clone, Debug)]
pub struct ContextModel {
    order: usize,
    tables: Vec<HashMap<Vec<TokenId>, TransitionRow>>,
}

impl ContextModel {
    pub fn new(order: usize) -> Self {
        assert!(order >= 1, "order must be >= 1");
        Self {
            order,
            tables: (0..order).map(|_| HashMap::new()).collect(),
        }
    }

    pub fn order(&self) -> usize {
        self.order
    }

    /// Накопить переходы из последовательности `seq` для всех порядков `1..=order`.
    pub fn fit(&mut self, seq: &[TokenId]) {
        for i in 1..seq.len() {
            let next = seq[i];
            let max_k = self.order.min(i);
            for k in 1..=max_k {
                let ctx = &seq[i - k..i];
                let table = &mut self.tables[k - 1];
                if let Some(row) = table.get_mut(ctx) {
                    row.record(next);
                } else {
                    let mut row = TransitionRow::default();
                    row.record(next);
                    table.insert(ctx.to_vec(), row);
                }
            }
        }
    }

    /// Подобрать самый длинный наблюдавшийся контекст с `total >= min_count`.
    pub fn lookup(&self, prefix: &[TokenId], min_count: u64) -> Option<&TransitionRow> {
        let max_k = self.order.min(prefix.len());
        for k in (1..=max_k).rev() {
            let ctx = &prefix[prefix.len() - k..];
            if let Some(row) = self.tables[k - 1].get(ctx) {
                if row.total >= min_count {
                    return Some(row);
                }
            }
        }
        None
    }

    /// Энтропия ветвления (биты) для следующего элемента после `prefix`,
    /// либо `None`, если подходящего контекста с `total >= min_count` нет.
    pub fn entropy_opt(&self, prefix: &[TokenId], min_count: u64) -> Option<f64> {
        self.lookup(prefix, min_count)
            .map(TransitionRow::entropy_bits)
    }

    /// Энтропия ветвления (биты) для следующего элемента после `prefix`.
    pub fn entropy_at(&self, prefix: &[TokenId], min_count: u64) -> f64 {
        self.entropy_opt(prefix, min_count).unwrap_or(0.0)
    }

    /// Удивительность (биты) фактического перехода `prefix -> next`,
    /// либо `None`, если контекст или переход не наблюдались.
    pub fn surprisal_opt(&self, prefix: &[TokenId], next: TokenId, min_count: u64) -> Option<f64> {
        self.lookup(prefix, min_count)
            .and_then(|row| row.surprisal_bits(next))
    }

    /// Удивительность (биты) фактического перехода `prefix -> next`.
    pub fn surprisal_at(&self, prefix: &[TokenId], next: TokenId, min_count: u64) -> f64 {
        self.surprisal_opt(prefix, next, min_count).unwrap_or(0.0)
    }
}

/// Какой сигнал неожиданности использовать для постановки разреза.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundarySignal {
    /// Каузальная энтропия ветвления $H(\cdot \mid ctx)$ (ближе к BLT).
    Entropy,
    /// Фактическая удивительность $-\log_2 P(\text{next} \mid ctx)$.
    Surprisal,
}

/// Параметры детектора границ.
#[derive(Clone, Copy, Debug)]
pub struct BoundaryConfig {
    /// Сигнал неожиданности.
    pub signal: BoundarySignal,
    /// Минимальное число наблюдений контекста (иначе откат на более короткий).
    pub min_context_count: u64,
    /// Минимальное значение сигнала (в битах) для разреза.
    pub min_bits: f64,
    /// Минимальный скачок вверх относительно предыдущей позиции (в битах).
    /// Значение `0.0` выключает требование скачка (чистый порог).
    pub min_delta_bits: f64,
    /// Максимальная длина одного отрезка (защита от вырожденных длинных кусков).
    pub max_chunk_len: usize,
    /// Если `true`, незнакомый/редкий контекст (`total < min_context_count`)
    /// считается неопределённым и ставит разрез вместо слепого склеивания.
    pub cut_on_unknown: bool,
}

impl Default for BoundaryConfig {
    fn default() -> Self {
        Self {
            signal: BoundarySignal::Entropy,
            min_context_count: 5,
            min_bits: 1.5,
            min_delta_bits: 0.5,
            max_chunk_len: 16,
            cut_on_unknown: false,
        }
    }
}

/// Найти индексы разрезов в `seq` (позиции `i`, перед которыми начинается новый отрезок).
/// Всегда включает `0`, если `seq` не пуст.
pub fn find_boundaries(
    seq: &[TokenId],
    model: &ContextModel,
    cfg: &BoundaryConfig,
) -> Vec<usize> {
    if seq.is_empty() {
        return Vec::new();
    }
    let mut cuts = vec![0usize];
    let mut prev_score = 0.0f64;
    let mut chunk_start = 0usize;

    for i in 1..seq.len() {
        let prefix = &seq[..i];
        let opt_score = match cfg.signal {
            BoundarySignal::Entropy => model.entropy_opt(prefix, cfg.min_context_count),
            BoundarySignal::Surprisal => model.surprisal_opt(prefix, seq[i], cfg.min_context_count),
        };
        let hit_unknown = cfg.cut_on_unknown && opt_score.is_none();
        let score = opt_score.unwrap_or(0.0);
        let delta = score - prev_score;
        let hit_limit = cfg.max_chunk_len > 0 && (i - chunk_start) >= cfg.max_chunk_len;
        let hit_signal = score >= cfg.min_bits && delta >= cfg.min_delta_bits;

        if hit_limit || hit_unknown || hit_signal {
            cuts.push(i);
            chunk_start = i;
        }
        prev_score = score;
    }

    cuts
}

/// Построить следующую полку (`input.index + 1`), разрезав поток `input`
/// на n-арные отрезки по `model` и `cfg` и интернировав каждый кусок в `store`.
pub fn segment_to_floor(
    store: &mut Store,
    input: &Floor,
    model: &ContextModel,
    cfg: &BoundaryConfig,
) -> Floor {
    let cuts = find_boundaries(&input.sequence, model, cfg);
    let next_level = input.index + 1;
    let mut next_floor = Floor::new(next_level);

    for w in 0..cuts.len() {
        let start = cuts[w];
        let end = cuts.get(w + 1).copied().unwrap_or(input.sequence.len());
        if start >= end {
            continue;
        }
        let slice = &input.sequence[start..end];
        let id = store.intern(next_level, slice);
        store.touch(id);
        next_floor.push(id);
    }

    next_floor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_preserve_bytes_and_form_chunks_longer_than_two() {
        let mut store = Store::new();
        store.init_factory();
        let text = "alpha beta gamma alpha beta delta alpha beta gamma ".repeat(20);
        let floor0 = Floor::from_bytes(&mut store, text.as_bytes());

        let mut model = ContextModel::new(2);
        model.fit(&floor0.sequence);

        let cfg = BoundaryConfig {
            signal: BoundarySignal::Entropy,
            min_context_count: 3,
            min_bits: 0.8,
            min_delta_bits: 0.3,
            max_chunk_len: 16,
            cut_on_unknown: false,
        };
        let floor1 = segment_to_floor(&mut store, &floor0, &model, &cfg);

        assert_eq!(floor1.index, 1);
        assert!(floor1.len() < floor0.len(), "должно произойти сжатие потока");
        assert_eq!(
            floor1.decode_bytes(&store),
            text.as_bytes(),
            "побитовый round-trip обязан совпадать"
        );

        let has_len_3_or_more = floor1
            .tokens
            .iter()
            .any(|&id| store.get(id).1.len() >= 3);
        assert!(has_len_3_or_more, "ожидались n-арные узлы длины >= 3");
    }

    #[test]
    fn deterministic_boundaries_for_same_input() {
        let mut store = Store::new();
        store.init_factory();
        let bytes = b"one two three one two four one two three ".repeat(10);
        let floor0 = Floor::from_bytes(&mut store, &bytes);
        let mut model = ContextModel::new(2);
        model.fit(&floor0.sequence);
        let cfg = BoundaryConfig::default();

        let c1 = find_boundaries(&floor0.sequence, &model, &cfg);
        let c2 = find_boundaries(&floor0.sequence, &model, &cfg);
        assert_eq!(c1, c2);
    }
}
