//! Проба Этапа 5 (см. `ROADMAP.md`): растущий VQ + полный сквозной конвейер
//! `Сенсоры → GrowingVq → Floor → FloorStack → KvStore`.
//!
//! Проверяет два потока:
//! 1. Синтетический многополосный сигнал с джиттером (3 повторяющихся «тона» +
//!    пауза) против равномерного белого шума (детерминированный LCG).
//! 2. Реальный файл `docs/corpus/binary/polyphonic_prelude.mid` — 16-байтные
//!    оконные гистограммы/энергии байтов.
//!
//! Запуск:
//!   cargo run --release -p axmg --example vq_probe

use axmg::floor::FloorStack;
use axmg::kv::{KvConfig, KvStore};
use axmg::vq::{GrowingVq, VqConfig};
use axmg::Store;
use std::path::Path;

struct Lcg(u64);
impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((self.0 >> 32) as u32) as f32 / (u32::MAX as f32)
    }
    fn jitter(&mut self, amp: f32) -> f32 {
        (self.next_f32() * 2.0 - 1.0) * amp
    }
}

fn make_tone_stream(frames: usize, seed: u64) -> Vec<Vec<f32>> {
    // 4 повторяющихся паттерна («нота A», «нота B», «нота C», «пауза») с шумом и разной громкостью.
    let templates = [
        [1.0, 0.2, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0],
        [0.0, 0.1, 1.0, 0.3, 0.0, 0.0, 0.1, 0.0],
        [0.0, 0.0, 0.1, 0.0, 1.0, 0.4, 0.0, 0.1],
        [0.05, 0.05, 0.05, 0.05, 0.05, 0.05, 1.0, 0.05],
    ];
    let mut rng = Lcg(seed);
    let mut out = Vec::with_capacity(frames);
    let motif = [0usize, 1, 2, 1, 3, 0, 2, 3];
    for i in 0..frames {
        let base = &templates[motif[i % motif.len()]];
        let gain = 0.5 + rng.next_f32() * 1.5; // переменная громкость
        out.push(base.iter().map(|&x| (x + rng.jitter(0.05)) * gain).collect());
    }
    out
}

fn make_noise_stream(frames: usize, dim: usize, seed: u64) -> Vec<Vec<f32>> {
    let mut rng = Lcg(seed);
    (0..frames)
        .map(|_| (0..dim).map(|_| rng.next_f32()).collect())
        .collect()
}

fn make_byte_frame_stream(bytes: &[u8], frame_len: usize, bins: usize) -> Vec<Vec<f32>> {
    bytes
        .chunks_exact(frame_len)
        .map(|chunk| {
            let mut v = vec![0.0f32; bins];
            for &b in chunk {
                v[(b as usize * bins) / 256] += 1.0;
            }
            v
        })
        .collect()
}

fn run_pipeline(label: &str, stream: &[Vec<f32>], cfg: VqConfig) {
    let mut store = Store::new();
    store.init_factory();
    let mut vq = GrowingVq::new(cfg);
    let floor1 = vq.encode_to_floor(&mut store, stream);

    let stack = FloorStack::build(&mut store, floor1, &axmg::floor::FloorStackConfig::default());
    let kv = KvStore::build_from_floor(
        &store,
        &stack.floors[0],
        &KvConfig {
            window: 2,
            min_token_count: 2,
            min_pair_count: 2,
            top_k_features: 16,
        },
    );

    let ratio = stack.floors[0].len() as f64 / stack.top().len().max(1) as f64;
    let floors_summary: Vec<String> = stack
        .floors
        .iter()
        .map(|f| format!("P{}:len={}/voc={}", f.index, f.len(), f.vocab_len()))
        .collect();

    println!("=== {label} ===");
    println!(
        "  кадров={}, выросло образцов VQ={}, этажей={}, сжатие={:.2}x, записей KV={}",
        stream.len(),
        vq.len(),
        stack.floors.len(),
        ratio,
        kv.len()
    );
    println!("  полки: {} (стоп: {:?})\n", floors_summary.join(" → "), stack.stop_reason);
}

fn main() {
    println!("=== axmg vq_probe (GrowingVq → Floor → FloorStack → KvStore) ===\n");

    let tone_cfg = VqConfig {
        dim: 8,
        threshold: 0.35,
        max_prototypes: 2048,
        ema_alpha: 0.05,
        normalize: true,
        channel_tag: b'A',
    };
    let tones = make_tone_stream(1200, 42);
    let noise = make_noise_stream(1200, 8, 99);
    run_pipeline("синтетический мотив (4 паттерна + шум + громкость)", &tones, tone_cfg);
    run_pipeline("белый шум (контроль, 8D)", &noise, tone_cfg);

    let midi_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/corpus/binary/polyphonic_prelude.mid");
    if let Ok(bytes) = std::fs::read(&midi_path) {
        let frames = make_byte_frame_stream(&bytes, 16, 8);
        let midi_cfg = VqConfig {
            dim: 8,
            threshold: 0.35,
            max_prototypes: 2048,
            ema_alpha: 0.05,
            normalize: true,
            channel_tag: b'M',
        };
        run_pipeline(&format!("polyphonic_prelude.mid ({} байт, 16B кадры)", bytes.len()), &frames, midi_cfg);
    } else {
        println!("[skip] polyphonic_prelude.mid не найден");
    }
}
