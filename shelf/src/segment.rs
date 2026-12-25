//! Декомпозиция составных единиц на повторяемые части (в духе Morfessor 1.0, режим «сна»).
//!
//! Оптимизирует минимальную длину описания (MDL):
//! `L = L_lexicon + L_corpus`,
//! где цена словаря пропорциональна суммарной длине уникальных частей в битах
//! (`|part| * log2(|Σ|)`), а цена представления — энтропии распределения частей.
//!
//! Работает батчем над любыми последовательностями `TokenId` без знаний о языке.

use crate::store::TokenId;
use std::collections::{HashMap, HashSet};

/// Параметры батчевой MDL-декомпозиции.
#[derive(Clone, Copy, Debug)]
pub struct SegmentConfig {
    /// Максимум полных проходов («эпох сна»).
    pub max_epochs: usize,
    /// Минимальная длина единицы, которую можно делить.
    pub min_split_len: usize,
    /// Классический режим Morfessor Baseline: считать каждую уникальную единицу
    /// с весом `1` (type-based), а не по частоте встречаемости в тексте.
    pub use_type_counts: bool,
    /// Вес штрафа за словарь (`1.0` = чистый MDL; `> 1.0` = крупнее части, `< 1.0` = мельче).
    pub lexicon_weight: f64,
}

impl Default for SegmentConfig {
    fn default() -> Self {
        Self {
            max_epochs: 5,
            min_split_len: 2,
            use_type_counts: true,
            lexicon_weight: 1.0,
        }
    }
}

/// Результат батчевой декомпозиции.
#[derive(Clone, Debug)]
pub struct SegmentResult {
    /// Разбиение каждой входной единицы на 1 или более частей (произвольной длины).
    pub splits: Vec<(Vec<TokenId>, Vec<Vec<TokenId>>)>,
    /// Словарь найденных частей и их суммарный вес.
    pub lexicon: HashMap<Vec<TokenId>, u64>,
    /// Число выполненных эпох.
    pub epochs: usize,
    /// Число единиц, которые изменили разбиение в последней эпохе.
    pub last_changed: usize,
    /// Итоговая цена описания (биты).
    pub final_cost_bits: f64,
}

/// Внутреннее состояние словаря для быстрого инкрементального расчёта цены MDL.
struct MdlState {
    counts: HashMap<Vec<TokenId>, u64>,
    total_tokens: u64,
    sum_c_log_c: f64,
    lexicon_atoms: usize,
    atom_bits: f64,
    lexicon_weight: f64,
}

#[inline]
fn x_log2_x(x: u64) -> f64 {
    if x == 0 {
        0.0
    } else {
        let f = x as f64;
        f * f.log2()
    }
}

impl MdlState {
    fn new(alphabet_size: usize, lexicon_weight: f64) -> Self {
        Self {
            counts: HashMap::new(),
            total_tokens: 0,
            sum_c_log_c: 0.0,
            lexicon_atoms: 0,
            atom_bits: (alphabet_size.max(2) as f64).log2(),
            lexicon_weight,
        }
    }

    fn add_part(&mut self, part: &[TokenId], weight: u64) {
        if weight == 0 {
            return;
        }
        let prev = self.counts.get(part).copied().unwrap_or(0);
        let next = prev + weight;
        if prev == 0 {
            self.lexicon_atoms += part.len();
            self.counts.insert(part.to_vec(), next);
        } else if let Some(entry) = self.counts.get_mut(part) {
            *entry = next;
        }
        self.sum_c_log_c += x_log2_x(next) - x_log2_x(prev);
        self.total_tokens += weight;
    }

    fn remove_part(&mut self, part: &[TokenId], weight: u64) {
        if weight == 0 {
            return;
        }
        let prev = self.counts.get(part).copied().unwrap_or(0);
        debug_assert!(prev >= weight);
        let next = prev - weight;
        if next == 0 {
            self.counts.remove(part);
            self.lexicon_atoms -= part.len();
        } else if let Some(entry) = self.counts.get_mut(part) {
            *entry = next;
        }
        self.sum_c_log_c += x_log2_x(next) - x_log2_x(prev);
        self.total_tokens -= weight;
    }

    /// Точная длина описания корпуса + словаря (в битах):
    /// `L_corpus = N log2 N - sum c log2 c`,
    /// `L_lexicon = lexicon_weight * (lexicon_atoms * atom_bits + |V| * atom_bits)`.
    /// Дополнительные `atom_bits` на каждую запись учитывают разделитель конца части в словаре.
    fn cost_bits(&self) -> f64 {
        let corpus = x_log2_x(self.total_tokens) - self.sum_c_log_c;
        let lexicon = self.lexicon_weight
            * ((self.lexicon_atoms + self.counts.len()) as f64 * self.atom_bits);
        corpus + lexicon
    }

    /// Рекурсивно выбрать лучшее MDL-разбиение последовательности `unit` (с весом `weight`).
    /// Предполагается, что `unit` в данный момент уже удалена из `self`.
    fn split_recursive(&mut self, unit: &[TokenId], weight: u64, min_split_len: usize) -> Vec<Vec<TokenId>> {
        if unit.len() < min_split_len || unit.len() < 2 {
            self.add_part(unit, weight);
            return vec![unit.to_vec()];
        }

        // Вариант 0: оставить `unit` целиком.
        self.add_part(unit, weight);
        let mut best_cost = self.cost_bits();
        let mut best_split: Option<usize> = None;
        self.remove_part(unit, weight);

        // Перебираем все бинарные точки разреза (рекурсия даёт произвольное число частей).
        for k in 1..unit.len() {
            let (left, right) = unit.split_at(k);
            self.add_part(left, weight);
            self.add_part(right, weight);
            let c = self.cost_bits();
            self.remove_part(right, weight);
            self.remove_part(left, weight);

            if c + 1e-9 < best_cost {
                best_cost = c;
                best_split = Some(k);
            }
        }

        match best_split {
            None => {
                self.add_part(unit, weight);
                vec![unit.to_vec()]
            }
            Some(k) => {
                let (left, right) = unit.split_at(k);
                let mut parts = self.split_recursive(left, weight, min_split_len);
                let mut right_parts = self.split_recursive(right, weight, min_split_len);
                parts.append(&mut right_parts);
                parts
            }
        }
    }
}

/// Запустить батчевую MDL-декомпозицию над списком `(последовательность_атомов, частота)`.
///
/// Порядок обработки детерминирован (отсортирован по длине и содержимому).
pub fn segment_lexicon(
    items: &[(Vec<TokenId>, u64)],
    cfg: &SegmentConfig,
) -> SegmentResult {
    let mut alphabet: HashSet<TokenId> = HashSet::new();
    let mut entries: Vec<(Vec<TokenId>, u64)> = items
        .iter()
        .filter(|(seq, freq)| !seq.is_empty() && *freq > 0)
        .map(|(seq, freq)| {
            for &id in seq {
                alphabet.insert(id);
            }
            let w = if cfg.use_type_counts { 1 } else { *freq };
            (seq.clone(), w)
        })
        .collect();
    // Детерминированный порядок: сначала более частые/короткие, затем лексикографически.
    entries.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut state = MdlState::new(alphabet.len(), cfg.lexicon_weight);
    let mut splits: Vec<Vec<Vec<TokenId>>> = Vec::with_capacity(entries.len());

    // Инициализация: каждая единица целиком как одна часть.
    for (unit, weight) in &entries {
        state.add_part(unit, *weight);
        splits.push(vec![unit.clone()]);
    }

    let mut epochs = 0usize;
    let mut last_changed = 0usize;
    for _ in 0..cfg.max_epochs {
        epochs += 1;
        let mut changed = 0usize;
        for i in 0..entries.len() {
            let (ref unit, weight) = entries[i];
            if unit.len() < cfg.min_split_len || unit.len() < 2 {
                continue;
            }
            for part in &splits[i] {
                state.remove_part(part, weight);
            }
            let new_split = state.split_recursive(unit, weight, cfg.min_split_len);
            if new_split != splits[i] {
                changed += 1;
                splits[i] = new_split;
            }
        }
        last_changed = changed;
        if changed == 0 {
            break;
        }
    }

    let final_cost_bits = state.cost_bits();
    let result_splits = entries
        .into_iter()
        .zip(splits)
        .map(|((unit, _), parts)| (unit, parts))
        .collect();

    SegmentResult {
        splits: result_splits,
        lexicon: state.counts,
        epochs,
        last_changed,
        final_cost_bits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_ids(s: &str) -> Vec<TokenId> {
        s.chars().map(|c| c as u32).collect()
    }

    #[test]
    fn mdl_discovers_shared_prefixes_and_suffixes() {
        let words = [
            "walk", "talk", "play", "work", "jump", "cook",
            "walking", "talking", "playing", "working", "jumping", "cooking",
            "walked", "talked", "played", "worked", "jumped", "cooked",
            "walker", "talker", "player", "worker", "jumper", "cooker",
            "rework", "replay", "retalk", "rewalk", "rejump", "recook",
        ];
        let items: Vec<(Vec<TokenId>, u64)> = words.iter().map(|w| (to_ids(w), 1)).collect();
        let res = segment_lexicon(&items, &SegmentConfig::default());

        let ing = to_ids("ing");
        let ed = to_ids("ed");
        let walk = to_ids("walk");
        let play = to_ids("play");
        assert!(res.lexicon.contains_key(&ing), "ожидали найти 'ing'");
        assert!(res.lexicon.contains_key(&ed), "ожидали найти 'ed'");
        assert!(res.lexicon.contains_key(&walk) || res.lexicon.contains_key(&play), "ожидали выделить общий корень");

        // Каждое разбиение обязано точно собирать исходное слово.
        for (unit, parts) in &res.splits {
            let joined: Vec<TokenId> = parts.iter().flat_map(|p| p.iter().copied()).collect();
            assert_eq!(&joined, unit);
        }
    }

    #[test]
    fn segmentation_is_deterministic() {
        let words = ["reading", "reader", "reads", "writing", "writer", "writes"];
        let items: Vec<(Vec<TokenId>, u64)> = words.iter().map(|w| (to_ids(w), 2)).collect();
        let cfg = SegmentConfig::default();
        let r1 = segment_lexicon(&items, &cfg);
        let r2 = segment_lexicon(&items, &cfg);
        assert_eq!(r1.splits, r2.splits);
        assert_eq!(r1.epochs, r2.epochs);
        assert!((r1.final_cost_bits - r2.final_cost_bits).abs() < 1e-9);
    }
}
