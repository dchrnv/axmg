//! Проба Этапа 1 (см. `ROADMAP.md`): сравниваем байтовую полку 0 (`from_bytes`)
//! и символьную полку Unicode (`from_str_chars`) перед BLT-нарезкой.
//!
//! Запуск:
//!   cargo run --release -p axmg --example blt_probe

use axmg::boundary::{segment_to_floor, BoundaryConfig, BoundarySignal, ContextModel};
use axmg::floor::Floor;
use axmg::Store;
use std::collections::BTreeMap;
use std::path::Path;

const SAMPLE_BYTES: usize = 200_000;
const PREVIEW_CHARS: usize = 220;

fn take_utf8_prefix(bytes: &[u8], max_len: usize) -> &str {
    let end = bytes.len().min(max_len);
    match std::str::from_utf8(&bytes[..end]) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
    }
}

fn format_hist(store: &Store, floor: &Floor) -> String {
    let mut len_hist: BTreeMap<usize, usize> = BTreeMap::new();
    for &id in &floor.sequence {
        let k = store.get(id).1.len();
        *len_hist.entry(k).or_insert(0) += 1;
    }
    len_hist
        .iter()
        .take(10)
        .map(|(len, cnt)| format!("{len}:{cnt}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn preview_cuts(store: &Store, floor: &Floor, skip_chars: usize) -> String {
    let mut parts = Vec::new();
    let mut seen = 0usize;
    let mut shown = 0usize;
    for &id in &floor.sequence {
        let s = String::from_utf8_lossy(&store.bytes_of(id)).replace(['\n', '\r'], "↵");
        let n = s.chars().count();
        if seen + n <= skip_chars {
            seen += n;
            continue;
        }
        parts.push(s);
        shown += n;
        if shown >= PREVIEW_CHARS {
            break;
        }
    }
    parts.join("|")
}

fn probe_chars(label: &str, rel_path: &str, order: usize, cfg: &BoundaryConfig, skip_preview: usize) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_path);
    let Ok(raw) = std::fs::read(&path) else {
        println!("[skip] {label}: файл не найден ({})", path.display());
        return;
    };
    // Если файл начинается с UTF-8 текста — берём валидный префикс.
    // Для three_kingdoms_zh.txt пропускаем английский заголовок Gutenberg только в пробе,
    // чтобы глазами увидеть именно китайские разрезы.
    let slice = if skip_preview > 0 {
        let text = String::from_utf8_lossy(&raw);
        let start = text.find("三國演義").or_else(|| text.find("第一回")).unwrap_or(0);
        raw[start..].to_vec()
    } else {
        raw
    };
    let sample_str = take_utf8_prefix(&slice, SAMPLE_BYTES);

    let mut store = Store::new();
    store.init_factory();
    let floor_in = Floor::from_str_chars(&mut store, sample_str);

    let mut model = ContextModel::new(order);
    model.fit(&floor_in.sequence);

    let floor_out = segment_to_floor(&mut store, &floor_in, &model, cfg);
    assert_eq!(floor_out.decode_bytes(&store), sample_str.as_bytes(), "round-trip mismatch on {label}");

    let ratio = floor_in.len() as f64 / floor_out.len().max(1) as f64;
    println!("=== {label} [chars] ({} байт, {} симв., order={order}) ===", sample_str.len(), floor_in.len());
    println!(
        "  вход (полка {}): len={}, vocab={} | выход (полка {}): len={}, vocab={} | ср. длина={:.2} симв.",
        floor_in.index,
        floor_in.len(),
        floor_in.vocab_len(),
        floor_out.index,
        floor_out.len(),
        floor_out.vocab_len(),
        ratio
    );
    println!("  гистограмма длин (симв:кол-во): {}", format_hist(&store, &floor_out));
    println!("  разрезы: {}\n", preview_cuts(&store, &floor_out, 0));
}

fn main() {
    let cfg = BoundaryConfig {
        signal: BoundarySignal::Entropy,
        min_context_count: 5,
        min_bits: 1.5,
        min_delta_bits: 0.5,
        max_chunk_len: 16,
        cut_on_unknown: false,
    };
    println!("=== axmg blt_probe [chars] (cfg={cfg:?}) ===\n");

    let corpora = [
        ("cyrillic (zaitsev_ocr)", "../docs/corpus/text/zaitsev_ocr.txt", 0),
        ("english (wikitext_2)", "../docs/corpus/text/wikitext_2_train.txt", 0),
        ("chinese (three_kingdoms)", "../docs/corpus/text/three_kingdoms_zh.txt", 1),
        ("chess (Kasparov.pgn)", "../docs/corpus/games/Kasparov.pgn", 0),
    ];

    for (label, path, skip_header) in corpora {
        probe_chars(label, path, 2, &cfg, skip_header);
    }
}
