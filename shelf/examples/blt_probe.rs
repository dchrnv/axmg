//! Проба Этапа 1 (см. `ROADMAP.md`): строим полку 0 (байты) и полку 1
//! (n-арные отрезки по энтропии ветвления, без знания о языке и UTF-8)
//! на локальных корпусах из `docs/corpus/`.
//!
//! Запуск:
//!   cargo run --release -p axmg --example blt_probe

use axmg::boundary::{segment_to_floor, BoundaryConfig, BoundarySignal, ContextModel};
use axmg::floor::Floor;
use axmg::Store;
use std::collections::BTreeMap;
use std::path::Path;

const SAMPLE_BYTES: usize = 200_000;
const PREVIEW_BYTES: usize = 260;

fn is_utf8_cont(b: u8) -> bool {
    (b & 0b1100_0000) == 0b1000_0000
}

fn probe_corpus(label: &str, rel_path: &str, order: usize, cfg: &BoundaryConfig) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_path);
    let Ok(raw) = std::fs::read(&path) else {
        println!("[skip] {label}: файл не найден ({})", path.display());
        return;
    };
    let sample: Vec<u8> = raw.into_iter().take(SAMPLE_BYTES).collect();

    let mut store = Store::new();
    store.init_factory();
    let floor0 = Floor::from_bytes(&mut store, &sample);

    let mut model = ContextModel::new(order);
    model.fit(&floor0.sequence);

    let floor1 = segment_to_floor(&mut store, &floor0, &model, cfg);
    assert_eq!(floor1.decode_bytes(&store), sample, "round-trip mismatch on {label}");

    let mut len_hist: BTreeMap<usize, usize> = BTreeMap::new();
    let mut utf8_splits = 0usize;
    let mut pos = 0usize;
    for &id in &floor1.sequence {
        let k = store.get(id).1.len();
        *len_hist.entry(k).or_insert(0) += 1;
        if pos > 0 && is_utf8_cont(sample[pos]) {
            utf8_splits += 1;
        }
        pos += k;
    }

    let ratio = floor0.len() as f64 / floor1.len().max(1) as f64;
    let utf8_split_pct = 100.0 * utf8_splits as f64 / floor1.len().saturating_sub(1).max(1) as f64;
    println!("=== {label} ({} байт, order={order}) ===", sample.len());
    println!(
        "  полка 0: len={}, vocab={} | полка 1: len={}, vocab={} | ср. длина={:.2} | разрывов UTF-8={utf8_splits} ({utf8_split_pct:.1}%)",
        floor0.len(),
        floor0.vocab_len(),
        floor1.len(),
        floor1.vocab_len(),
        ratio
    );
    let hist_str: Vec<String> = len_hist
        .iter()
        .map(|(len, cnt)| format!("{len}:{cnt}"))
        .collect();
    println!("  гистограмма длин (длина:кол-во): {}", hist_str.join(" "));

    // Показать начало потока с `|` на границах (если валидный UTF-8 с потерями).
    let mut preview_parts: Vec<String> = Vec::new();
    let mut shown = 0usize;
    for &id in &floor1.sequence {
        let b = store.bytes_of(id);
        shown += b.len();
        preview_parts.push(String::from_utf8_lossy(&b).replace('\n', "↵"));
        if shown >= PREVIEW_BYTES {
            break;
        }
    }
    println!("  разрезы: {}\n", preview_parts.join("|"));
}

fn main() {
    let cfg = BoundaryConfig {
        signal: BoundarySignal::Entropy,
        min_context_count: 5,
        min_bits: 1.5,
        min_delta_bits: 0.5,
        max_chunk_len: 16,
    };
    println!("=== axmg blt_probe (cfg={cfg:?}) ===\n");

    let corpora = [
        ("cyrillic (zaitsev_ocr)", "../docs/corpus/text/zaitsev_ocr.txt"),
        ("english (wikitext_2)", "../docs/corpus/text/wikitext_2_train.txt"),
        ("chinese (three_kingdoms)", "../docs/corpus/text/three_kingdoms_zh.txt"),
        ("chess (Kasparov.pgn)", "../docs/corpus/games/Kasparov.pgn"),
    ];

    for (label, path) in corpora {
        probe_corpus(label, path, 2, &cfg);
    }
}
