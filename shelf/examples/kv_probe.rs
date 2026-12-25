//! Проба Этапа 4 (см. `ROADMAP.md`): постоянный `KvStore` поверх `FloorStack`.
//!
//! Проверяет два сценария без знания о языке:
//! 1. **Поиск по контексту без имени (masked recall):** берём позиции в потоке
//!    полки 3, прячем целевой токен, передаём только его соседей в `±window` и
//!    считаем Recall@1 / Recall@5 / Recall@10 против случайного уровня `k / N`.
//! 2. **Сходство по ключу (second-order):** для частых токенов выводим топ-5
//!    других токенов с самым похожим PPMI-ключом.
//!
//! Запуск:
//!   cargo run --release -p axmg --example kv_probe

use axmg::floor::{Floor, FloorStack, FloorStackConfig};
use axmg::kv::{KvConfig, KvStore};
use axmg::Store;
use std::path::Path;

const SAMPLE_BYTES: usize = 300_000;

fn fmt_tok(store: &Store, id: u32) -> String {
    String::from_utf8_lossy(&store.bytes_of(id)).replace(['\n', '\r'], "↵")
}

fn probe(label: &str, rel_path: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_path);
    let Ok(raw) = std::fs::read(&path) else {
        println!("[skip] {label}: файл не найден ({})", path.display());
        return;
    };
    let end = raw.len().min(SAMPLE_BYTES);
    let sample = match std::str::from_utf8(&raw[..end]) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&raw[..e.valid_up_to()]).unwrap_or(""),
    };

    let mut store = Store::new();
    store.init_factory();
    let base = Floor::from_str_chars(&mut store, sample);
    let stack = FloorStack::build(&mut store, base, &FloorStackConfig::default());
    // Полка 3 (индекс 2 в Vec) — уровень целых слов/единиц.
    let target_floor = stack.floors.get(2).unwrap_or_else(|| stack.top());

    let cfg = KvConfig {
        window: 3,
        min_token_count: 3,
        min_pair_count: 2,
        top_k_features: 32,
    };
    let kv = KvStore::build_from_floor(&store, target_floor, &cfg);

    // Честный замер Recall@1/@5/@10 по равномерно выбранным позициям (без самого токена).
    let seq = &target_floor.sequence;
    let step = (seq.len() / 500).max(1);
    let (mut tested, mut r1, mut r5, mut r10) = (0usize, 0usize, 0usize, 0usize);
    let mut i = cfg.window;
    while i + cfg.window < seq.len() && tested < 250 {
        let center = seq[i];
        if kv.get(center).is_some() {
            let mut query = Vec::new();
            for j in (i - cfg.window)..=(i + cfg.window) {
                if j != i {
                    query.push((seq[j], 1.0f32));
                }
            }
            let hits = kv.query_by_features(&query, 10);
            if let Some(rank) = hits.iter().position(|h| h.token_id == center) {
                if rank == 0 {
                    r1 += 1;
                }
                if rank < 5 {
                    r5 += 1;
                }
                if rank < 10 {
                    r10 += 1;
                }
            }
            tested += 1;
        }
        i += step;
    }

    let n = kv.len().max(1) as f64;
    let rand10 = 100.0 * 10.0 / n;
    println!("=== {label} (полка {}, записей KV={}) ===", target_floor.index, kv.len());
    println!(
        "  masked recall (n={tested}): R@1={:.1}% | R@5={:.1}% | R@10={:.1}% (случайно R@10={rand10:.2}%, кратность={:.1}x)",
        100.0 * r1 as f64 / tested.max(1) as f64,
        100.0 * r5 as f64 / tested.max(1) as f64,
        100.0 * r10 as f64 / tested.max(1) as f64,
        (100.0 * r10 as f64 / tested.max(1) as f64) / rand10.max(1e-6),
    );

    // Показать 5 похожих по ключу для нескольких частых токенов (длина >= 3 символов).
    let mut frequent: Vec<(u64, u32)> = kv
        .entries
        .iter()
        .filter(|e| fmt_tok(&store, e.token_id).chars().count() >= 3)
        .map(|e| (e.value.count, e.token_id))
        .collect();
    frequent.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (cnt, tid) in frequent.into_iter().take(4) {
        let sims: Vec<String> = kv
            .query_similar(tid, 5)
            .into_iter()
            .map(|h| format!("{:?}({:.2})", fmt_tok(&store, h.token_id), h.score))
            .collect();
        println!("  похожие для {:?} ({cnt}): {}", fmt_tok(&store, tid), sims.join(" "));
    }
    println!();
}

fn main() {
    println!("=== axmg kv_probe ===\n");
    probe("cyrillic (zaitsev_ocr)", "../docs/corpus/text/zaitsev_ocr.txt");
    probe("english (wikitext_2)", "../docs/corpus/text/wikitext_2_train.txt");
}
