//! Проба Этапа 3 (см. `ROADMAP.md`): выращиваем `FloorStack` — одно и то же
//! правило BLT-границы этаж за этажом, без заранее заданного числа полок.
//!
//! Запуск:
//!   cargo run --release -p axmg --example stack_probe

use axmg::boundary::{BoundaryConfig, BoundarySignal};
use axmg::floor::{Floor, FloorStack, FloorStackConfig};
use axmg::Store;
use std::path::Path;

const SAMPLE_BYTES: usize = 300_000;
const PREVIEW_CHARS: usize = 200;

fn take_utf8_prefix(bytes: &[u8], max_len: usize) -> &str {
    let end = bytes.len().min(max_len);
    match std::str::from_utf8(&bytes[..end]) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
    }
}

fn preview_floor(store: &Store, floor: &Floor) -> String {
    let mut parts = Vec::new();
    let mut shown = 0usize;
    for &id in &floor.sequence {
        let s = String::from_utf8_lossy(&store.bytes_of(id)).replace(['\n', '\r'], "↵");
        shown += s.chars().count();
        parts.push(s);
        if shown >= PREVIEW_CHARS {
            break;
        }
    }
    parts.join("|")
}

fn top_tokens(store: &Store, floor: &Floor, limit: usize) -> String {
    let mut items: Vec<(u64, u32)> = floor
        .tokens
        .iter()
        .map(|&id| (floor.count_of(id), id))
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    items
        .into_iter()
        .take(limit)
        .map(|(cnt, id)| {
            let s = String::from_utf8_lossy(&store.bytes_of(id)).replace(['\n', '\r'], "↵");
            format!("{s:?}({cnt})")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn probe(label: &str, rel_path: &str, skip_zh_header: bool, cfg: &FloorStackConfig) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_path);
    let Ok(raw) = std::fs::read(&path) else {
        println!("[skip] {label}: файл не найден ({})", path.display());
        return;
    };
    let slice = if skip_zh_header {
        let text = String::from_utf8_lossy(&raw);
        let start = text.find("三國演義").or_else(|| text.find("第一回")).unwrap_or(0);
        raw[start..].to_vec()
    } else {
        raw
    };
    let sample_str = take_utf8_prefix(&slice, SAMPLE_BYTES);

    let mut store = Store::new();
    store.init_factory();
    let base = Floor::from_str_chars(&mut store, sample_str);
    let stack = FloorStack::build(&mut store, base, cfg);
    assert_eq!(stack.decode_bytes(&store), sample_str.as_bytes(), "round-trip mismatch on {label}");

    println!(
        "=== {label} ({} байт) → этажей: {}, стоп: {:?} ===",
        sample_str.len(),
        stack.floors.len(),
        stack.stop_reason
    );
    let base_len = stack.floors[0].len() as f64;
    for floor in &stack.floors {
        let rep = floor.vocab_len_min_count(2);
        let rep_pct = 100.0 * rep as f64 / floor.vocab_len().max(1) as f64;
        let ratio = base_len / floor.len().max(1) as f64;
        println!(
            "  полка {}: len={:6}, vocab={:6}, rep>=2={:5} ({:4.1}%), сжатие={:.2}x",
            floor.index,
            floor.len(),
            floor.vocab_len(),
            rep,
            rep_pct,
            ratio
        );
        if floor.index > 1 {
            println!("    топ-8: {}", top_tokens(&store, floor, 8));
            println!("    срез : {}", preview_floor(&store, floor));
        }
    }
    println!();
}

fn main() {
    let cfg = FloorStackConfig {
        order: 2,
        boundary: BoundaryConfig {
            signal: BoundarySignal::Entropy,
            min_context_count: 5,
            min_bits: 1.5,
            min_delta_bits: 0.5,
            max_chunk_len: 16,
            cut_on_unknown: true,
        },
        min_seq_len: 32,
        min_compression: 1.08,
        min_repeated_ratio: 0.05,
        max_floors: 12,
    };
    println!("=== axmg stack_probe (cfg={cfg:?}) ===\n");

    let corpora = [
        ("cyrillic (zaitsev_ocr)", "../docs/corpus/text/zaitsev_ocr.txt", false),
        ("english (wikitext_2)", "../docs/corpus/text/wikitext_2_train.txt", false),
        ("chinese (three_kingdoms)", "../docs/corpus/text/three_kingdoms_zh.txt", true),
        ("chess (Kasparov.pgn)", "../docs/corpus/games/Kasparov.pgn", false),
    ];

    for (label, path, skip_header) in corpora {
        probe(label, path, skip_header, &cfg);
    }
}
