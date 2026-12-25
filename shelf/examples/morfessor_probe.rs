//! Проба Этапа 2 (см. `ROADMAP.md`): Morfessor/MDL в режиме «сна».
//!
//! Проверяет два источника без знаний о языке в коде:
//! 1. Словарь русских слов (`docs/corpus/words/orfo_slovar.txt`, первые 10 000 слов) —
//!    чистый визуальный тест на корни, приставки и окончания.
//! 2. Токены, вырезанные нашим собственным `FloorStack` на `zaitsev_ocr.txt` —
//!    проверка связки Этап 1+3 -> Этап 2.
//!
//! Запуск:
//!   cargo run --release -p axmg --example morfessor_probe

use axmg::floor::{Floor, FloorStack, FloorStackConfig};
use axmg::segment::{segment_lexicon, SegmentConfig};
use axmg::{Store, TokenId};
use std::collections::HashMap;
use std::path::Path;

fn decode_atoms(atoms: &[TokenId], id_to_str: &HashMap<TokenId, String>) -> String {
    atoms
        .iter()
        .map(|id| id_to_str.get(id).map(String::as_str).unwrap_or("?"))
        .collect()
}

fn print_summary(label: &str, items_len: usize, res: &axmg::SegmentResult, id_to_str: &HashMap<TokenId, String>) {
    let split_count = res.splits.iter().filter(|(_, p)| p.len() >= 2).count();
    let multi_part_pct = 100.0 * split_count as f64 / items_len.max(1) as f64;
    println!(
        "=== {label}: слов={items_len}, эпох={}, изменилось в посл.={}",
        res.epochs, res.last_changed
    );
    println!(
        "  частей в словаре={}, разбито на >=2 части: {split_count} ({multi_part_pct:.1}%), цена={:.0} бит",
        res.lexicon.len(),
        res.final_cost_bits
    );

    let mut top: Vec<(&Vec<TokenId>, u64)> = res
        .lexicon
        .iter()
        .filter(|(p, c)| p.len() >= 2 && **c >= 5)
        .map(|(p, c)| (p, *c))
        .collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.len().cmp(&a.0.len())));
    let top_str: Vec<String> = top
        .iter()
        .take(20)
        .map(|(p, c)| format!("{:?}({c})", decode_atoms(p, id_to_str)))
        .collect();
    println!("  топ частей (длина>=2): {}", top_str.join(" "));

    let examples: Vec<String> = res
        .splits
        .iter()
        .filter(|(u, p)| u.len() >= 7 && p.len() >= 2)
        .take(24)
        .map(|(_, parts)| {
            parts
                .iter()
                .map(|p| decode_atoms(p, id_to_str))
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect();
    println!("  примеры (>=7 симв.): {}\n", examples.join("  "));
}

fn probe_orfo_dict(cfg: &SegmentConfig) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/corpus/words/orfo_slovar.txt");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        println!("[skip] orfo_slovar: файл не найден ({})", path.display());
        return;
    };
    let mut char_to_id: HashMap<char, TokenId> = HashMap::new();
    let mut id_to_str: HashMap<TokenId, String> = HashMap::new();
    let mut items: Vec<(Vec<TokenId>, u64)> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for line in raw.lines() {
        let word = line.trim().to_lowercase();
        if word.chars().count() < 2 || word.contains(' ') {
            continue;
        }
        if !seen.insert(word.clone()) {
            continue;
        }
        let ids: Vec<TokenId> = word
            .chars()
            .map(|ch| {
                let next = char_to_id.len() as TokenId;
                let id = *char_to_id.entry(ch).or_insert(next);
                id_to_str.entry(id).or_insert_with(|| ch.to_string());
                id
            })
            .collect();
        items.push((ids, 1));
        if items.len() >= 10_000 {
            break;
        }
    }

    let res = segment_lexicon(&items, cfg);
    print_summary("orfo_slovar.txt (первые 10 000 слов)", items.len(), &res, &id_to_str);
}

fn probe_from_floor_stack(cfg: &SegmentConfig) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/corpus/text/zaitsev_ocr.txt");
    let Ok(raw) = std::fs::read(&path) else {
        println!("[skip] zaitsev_ocr: файл не найден ({})", path.display());
        return;
    };
    let end = raw.len().min(300_000);
    let sample = match std::str::from_utf8(&raw[..end]) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&raw[..e.valid_up_to()]).unwrap_or(""),
    };

    let mut store = Store::new();
    store.init_factory();
    let base = Floor::from_str_chars(&mut store, sample);
    let stack = FloorStack::build(&mut store, base, &FloorStackConfig::default());
    // Полка 3 (индекс 2 в Vec) — та самая, где в stack_probe появились целые русские слова.
    let target = stack.floors.get(2).unwrap_or_else(|| stack.top());

    let mut char_to_id: HashMap<char, TokenId> = HashMap::new();
    let mut id_to_str: HashMap<TokenId, String> = HashMap::new();
    let mut items = Vec::new();
    for &tid in &target.tokens {
        let s = String::from_utf8_lossy(&store.bytes_of(tid)).into_owned();
        if s.chars().count() < 2 {
            continue;
        }
        let ids: Vec<TokenId> = s
            .chars()
            .map(|ch| {
                let next = char_to_id.len() as TokenId;
                let id = *char_to_id.entry(ch).or_insert(next);
                id_to_str.entry(id).or_insert_with(|| ch.to_string());
                id
            })
            .collect();
        items.push((ids, target.count_of(tid)));
    }

    let res = segment_lexicon(&items, cfg);
    print_summary(
        &format!("zaitsev_ocr.txt → FloorStack полка {}", target.index),
        items.len(),
        &res,
        &id_to_str,
    );
}

fn main() {
    let cfg = SegmentConfig::default();
    println!("=== axmg morfessor_probe (cfg={cfg:?}) ===\n");
    probe_orfo_dict(&cfg);
    probe_from_floor_stack(&cfg);
}
