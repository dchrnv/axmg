//! Проба реального аудио (Этап 5, см. `ROADMAP.md`):
//! `MP3 --(ffmpeg)--> 16 kHz mono PCM --> 12 log-частотных полос (Goertzel)
//!   --> GrowingVq --> Floor --> FloorStack --> KvStore`
//! плюс честный **shuffle-контроль** (те же кадры в случайном порядке).
//!
//! Запуск:
//!   cargo run --release -p axmg --example audio_probe
//!   cargo run --release -p axmg --example audio_probe -- path/to/file.mp3

use axmg::floor::{FloorStack, FloorStackConfig};
use axmg::kv::{KvConfig, KvStore};
use axmg::vq::{GrowingVq, VqConfig};
use axmg::Store;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;
use std::process::Command;

const SAMPLE_RATE: usize = 16_000;
const FRAME_SAMPLES: usize = 800; // 50 мс
const MAX_SECONDS: usize = 240; // страховка для очень длинных треков
const BAND_CENTERS_HZ: [f32; 12] = [
    90.0, 140.0, 210.0, 310.0, 460.0, 680.0, 1000.0, 1500.0, 2200.0, 3200.0, 4700.0, 6800.0,
];

fn decode_mp3_mono_f32(path: &Path) -> Vec<f32> {
    let out = Command::new("ffmpeg")
        .args([
            "-v", "error",
            "-i", path.to_str().expect("valid utf-8 path"),
            "-ac", "1",
            "-ar", &SAMPLE_RATE.to_string(),
            "-t", &MAX_SECONDS.to_string(),
            "-f", "f32le",
            "-",
        ])
        .output()
        .expect("не удалось запустить ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg завершился с ошибкой: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

fn goertzel_power(windowed: &[f32], freq_hz: f32, sample_rate: f32) -> f32 {
    let omega = 2.0 * PI * freq_hz / sample_rate;
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &x in windowed {
        let s0 = x + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)
}

fn extract_frames(samples: &[f32]) -> Vec<Vec<f32>> {
    let hann: Vec<f32> = (0..FRAME_SAMPLES)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (FRAME_SAMPLES - 1) as f32).cos()))
        .collect();
    let mut windowed = vec![0.0f32; FRAME_SAMPLES];
    let mut frames = Vec::new();

    for chunk in samples.chunks_exact(FRAME_SAMPLES) {
        for i in 0..FRAME_SAMPLES {
            windowed[i] = chunk[i] * hann[i];
        }
        let mut feat = Vec::with_capacity(BAND_CENTERS_HZ.len());
        for &hz in &BAND_CENTERS_HZ {
            let p = goertzel_power(&windowed, hz, SAMPLE_RATE as f32) / FRAME_SAMPLES as f32;
            feat.push((1.0 + p).ln());
        }
        frames.push(feat);
    }
    frames
}

struct Lcg(u64);
impl Lcg {
    fn next_usize(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((self.0 >> 32) as usize) % bound
    }
}

fn shuffle_copy(frames: &[Vec<f32>], seed: u64) -> Vec<Vec<f32>> {
    let mut out = frames.to_vec();
    let mut rng = Lcg(seed);
    for i in (1..out.len()).rev() {
        let j = rng.next_usize(i + 1);
        out.swap(i, j);
    }
    out
}

fn fmt_time(frame_idx: usize) -> String {
    let secs = (frame_idx * FRAME_SAMPLES) as f32 / SAMPLE_RATE as f32;
    let m = (secs / 60.0).floor() as u32;
    let s = secs - (m as f32 * 60.0);
    format!("{m:02}:{s:04.1}")
}

fn masked_kv_recall(kv: &KvStore, seq: &[u32], window: usize) -> (usize, f64, f64, f64) {
    let step = (seq.len() / 500).max(1);
    let (mut tested, mut r1, mut r5, mut r10) = (0usize, 0usize, 0usize, 0usize);
    let mut i = window;
    while i + window < seq.len() && tested < 300 {
        let center = seq[i];
        if kv.get(center).is_some() {
            let mut q = Vec::new();
            for j in (i - window)..=(i + window) {
                if j != i {
                    q.push((seq[j], 1.0));
                }
            }
            let hits = kv.query_by_features(&q, 10);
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
    let d = tested.max(1) as f64;
    (
        tested,
        100.0 * r1 as f64 / d,
        100.0 * r5 as f64 / d,
        100.0 * r10 as f64 / d,
    )
}

fn dominant_hz(centroid: &[f32]) -> f32 {
    let mut best_i = 0usize;
    let mut best_v = f32::NEG_INFINITY;
    for (i, &v) in centroid.iter().enumerate() {
        if v > best_v {
            best_v = v;
            best_i = i;
        }
    }
    BAND_CENTERS_HZ[best_i]
}

fn run_one(label: &str, frames: &[Vec<f32>], threshold: f32, show_details: bool) {
    let mut store = Store::new();
    store.init_factory();
    let mut vq = GrowingVq::new(VqConfig {
        dim: BAND_CENTERS_HZ.len(),
        threshold,
        max_prototypes: 4096,
        ema_alpha: 0.05,
        normalize: true,
        channel_tag: b'A',
    });
    let floor1 = vq.encode_to_floor(&mut store, frames);
    let stack = FloorStack::build(&mut store, floor1, &FloorStackConfig::default());

    let kv_cfg = KvConfig {
        window: 3,
        min_token_count: 3,
        min_pair_count: 2,
        top_k_features: 24,
    };
    let kv = KvStore::build_from_floor(&store, &stack.floors[0], &kv_cfg);
    let (tested, r1, r5, r10) = masked_kv_recall(&kv, &stack.floors[0].sequence, kv_cfg.window);
    let rand10 = 100.0 * 10.0 / kv.len().max(1) as f64;

    let ratio = stack.floors[0].len() as f64 / stack.top().len().max(1) as f64;
    let summary: Vec<String> = stack
        .floors
        .iter()
        .map(|f| {
            format!(
                "P{}:len={}/voc={}/rep={}",
                f.index,
                f.len(),
                f.vocab_len(),
                f.vocab_len_min_count(2)
            )
        })
        .collect();

    println!("=== {label} (threshold={threshold:.2}) ===");
    println!(
        "  VQ образцов={}, этажей={}, сжатие={:.2}x (стоп: {:?})",
        vq.len(),
        stack.floors.len(),
        ratio,
        stack.stop_reason
    );
    println!("  полки: {}", summary.join(" → "));
    println!(
        "  KV (n={tested}, K={}): R@1={r1:.1}% | R@5={r5:.1}% | R@10={r10:.1}% (случайно={rand10:.2}%, кратность={:.1}x)",
        kv.len(),
        r10 / rand10.max(1e-6)
    );

    if show_details {
        let mut protos: Vec<_> = vq.prototypes().iter().collect();
        protos.sort_by(|a, b| b.hits.cmp(&a.hits));
        let top_p: Vec<String> = protos
            .iter()
            .take(8)
            .map(|p| format!("#{}({}×, ~{:.0}Гц)", p.id, p.hits, dominant_hz(&p.centroid)))
            .collect();
        println!("  топ образцов VQ: {}", top_p.join(" "));

        // Найдём самые частые многокадровые мотивы на полке 2 и покажем таймкоды!
        if let Some(f2) = stack.floors.get(1) {
            let mut positions: HashMap<u32, Vec<usize>> = HashMap::new();
            let mut frame_cursor = 0usize;
            for &tid in &f2.sequence {
                let k = store.get(tid).1.len();
                if k >= 3 {
                    positions.entry(tid).or_default().push(frame_cursor);
                }
                frame_cursor += k;
            }
            let mut motifs: Vec<(usize, u32, Vec<usize>)> = positions
                .into_iter()
                .filter(|(_, ps)| ps.len() >= 3)
                .map(|(tid, ps)| (store.get(tid).1.len(), tid, ps))
                .collect();
            motifs.sort_by(|a, b| {
                (b.2.len() * b.0)
                    .cmp(&(a.2.len() * a.0))
                    .then_with(|| b.2.len().cmp(&a.2.len()))
            });
            for (len_frames, _tid, ps) in motifs.into_iter().take(5) {
                let times: Vec<String> = ps.iter().take(8).map(|&p| fmt_time(p)).collect();
                let dur = len_frames as f32 * FRAME_SAMPLES as f32 / SAMPLE_RATE as f32;
                println!(
                    "  мотив ({len_frames} кадров ≈ {dur:.2}с, {} повторов): {}",
                    ps.len(),
                    times.join(", ")
                );
            }
        }
    }
    println!();
}

fn zscore_bands(frames: &[Vec<f32>]) -> Vec<Vec<f32>> {
    if frames.is_empty() {
        return Vec::new();
    }
    let dim = frames[0].len();
    let n = frames.len() as f32;
    let mut mean = vec![0.0f32; dim];
    for f in frames {
        for (j, &v) in f.iter().enumerate() {
            mean[j] += v;
        }
    }
    for m in &mut mean {
        *m /= n;
    }
    let mut std = vec![0.0f32; dim];
    for f in frames {
        for (j, &v) in f.iter().enumerate() {
            let d = v - mean[j];
            std[j] += d * d;
        }
    }
    for s in &mut std {
        *s = (*s / n).sqrt().max(1e-6);
    }
    frames
        .iter()
        .map(|f| {
            f.iter()
                .enumerate()
                .map(|(j, &v)| (v - mean[j]) / std[j])
                .collect()
        })
        .collect()
}

fn main() {
    let default_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../docs/corpus/10 Колесо фортуны..mp3");
    let path = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or(default_path);
    assert!(path.exists(), "аудиофайл не найден: {}", path.display());

    println!("=== axmg audio_probe: {} ===", path.display());
    let samples = decode_mp3_mono_f32(&path);
    let secs = samples.len() as f32 / SAMPLE_RATE as f32;
    let frames_raw = extract_frames(&samples);
    let frames_z = zscore_bands(&frames_raw);
    println!(
        "Декодировано: {secs:.1} с ({} сэмплов → {} кадров по 50 мс, 12 полос)\n",
        samples.len(),
        frames_raw.len()
    );

    println!("--- A) RAW log-energy (без выравнивания полос) ---\n");
    let shuffled_raw = shuffle_copy(&frames_raw, 0xC01E_5012);
    run_one("RAW REAL", &frames_raw, 0.25, true);
    run_one("RAW SHUFFLE", &shuffled_raw, 0.25, false);

    println!("--- B) PER-BAND Z-SCORE (выровненные полосы) ---\n");
    let shuffled_z = shuffle_copy(&frames_z, 0xC01E_5012);
    for threshold in [0.50f32, 0.70f32] {
        run_one("ZSCORE REAL", &frames_z, threshold, true);
        run_one("ZSCORE SHUFFLE", &shuffled_z, threshold, false);
    }
}
