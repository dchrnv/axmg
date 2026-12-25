<div align="center">

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/axiom-mark-light.svg" />
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/axiom-mark-dark.svg" />
  <img src="docs/assets/axiom-mark-dark.svg" alt="axmg" width="84" />
</picture>

# `axmg`

### Universal Merkle DAG Associative Memory Engine

[![Crates.io](https://img.shields.io/crates/v/axmg.svg?style=flat-square&color=fc6d26)](https://crates.io/crates/axmg)
[![Docs.rs](https://img.shields.io/docsrs/axmg?style=flat-square&logo=docsdotrs)](https://docs.rs/axmg)
[![GitHub Packages](https://img.shields.io/badge/ghcr.io-axmg-blue?style=flat-square&logo=docker)](https://github.com/dchrnv/axmg/pkgs/container/axmg)
[![GitHub Release](https://img.shields.io/github/v/release/dchrnv/axmg?style=flat-square&logo=github&color=blueviolet)](https://github.com/dchrnv/axmg/releases/latest)
[![CI](https://github.com/dchrnv/axmg/actions/workflows/ci.yml/badge.svg?style=flat-square)](https://github.com/dchrnv/axmg/actions/workflows/ci.yml)
[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg?style=flat-square)](LICENSE)
[![Rust: 2024](https://img.shields.io/badge/Rust-2024%20Edition-red.svg?style=flat-square&logo=rust)](https://www.rust-lang.org)

**Embedded, deterministic, zero-vocabulary associative memory engine for Rust.**

[Quickstart](#-quickstart) • [Architecture](#-architecture--data-flow) • [API Cheat Sheet](#-api-cheat-sheet) • [Roadmap](ROADMAP.md) • [Results](RESULTS.md) • [Guide](docs/GUIDE.md) • [Invariants](INVARIANTS.md)

</div>

---

`axmg` converts raw byte streams (text, logs, code, sensor telemetry) into a cryptographic **Merkle DAG (SHA-256)**, dynamically maintains active working memory through temporal noise eviction ($K=3$ epochs), calculates online information-theoretic surprise, and enables instant semantic recall via co-occurrence graphs (PPMI).

No vector databases. No embedding models. No dictionaries. 100% deterministic and byte-exact.

---

## ⚡ Key Highlights

- **Zero-Vocabulary Merkle DAG:** Operates purely on raw bytes. Level 0 consists of 256 factory bytes. All higher-level concepts, words, and phrases emerge bottom-up from co-occurrence frequency.
- **Dynamic Forgetting & Working Memory ($K=3$):** Generational GC without sweep. Active working memory is bounded to reachable roots from the last $K=3$ epochs, pruned by 25% lowest PPMI-weight borderlines.
- **Online Surprise Metric ($S_{\text{static}}, S_{\text{growth}}$):** Real-time measurement of compression efficiency and vocabulary growth without store cloning. Classifies inputs into `Familiar`, `NovelGrowth`, or `Noise`.
- **Sub-graph Associative Recall:** Instant recall of related concepts via sparse PPMI co-occurrence matrices and random walks.
- **ACID Persistence via `redb`:** Single-transaction atomic commits for token bodies and eviction logs. Resilient against crashes and power loss.
- **High Token Efficiency:** Proven **96.89% reduction** in LLM prompt context size (32.2x compression factor) when feeding active focus context.
- **Hierarchical Floors & N-ary Segmentation (v0.6.0):** Explicit `Floor` / `FloorStack` layers above the untouched `Store` (byte, Unicode char, and sensor VQ entry points), BLT-style entropy boundary detection (`boundary`), batch MDL morpheme discovery (`segment`), persistent sparse PPMI `KvStore` (`kv`, **31.8x–35.8x** above random on text), and growing VQ codebook (`vq`, **69.0% R@10 vs 5.7% shuffle** on real MP3 with per-band z-score).

---

## 🚀 Quickstart

### 1. Add as a Rust Dependency

Add `axmg` to your `Cargo.toml`:

```toml
[dependencies]
axmg = "0.6.0"
```

### 2. Or Run Pre-Built via GitHub Packages

```bash
docker pull ghcr.io/dchrnv/axmg:latest
docker run --rm -it ghcr.io/dchrnv/axmg:latest
```

### Basic Usage

```rust
use axmg::Axmg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Initialize an in-memory engine (or use Axmg::open("path.redb") for ACID disk storage)
    let mut memory = Axmg::in_memory();

    // 2. Ingest raw text or byte streams (turns the wheel, computes surprise, updates focus)
    let report = memory.ingest("Rust and Merkle DAG combine to build axmg associative memory")?;
    println!("Revolution: {}, Surprise Score: {:.3}, Verdict: {:?}", 
        report.revolution, report.surprise_score, report.verdict);

    // 3. Extract active focus context for LLM system prompt (K=3 working memory)
    println!("Prompt Context: {}", memory.prompt_context());

    // 4. Sub-graph associative recall
    let recall = memory.recall("Merkle", Some(5));
    println!("Associations: {}", recall.context_string);

    // 5. Read-only hypothesis checking (check surprise without modifying state)
    let surprise = memory.check_surprise("Rust systems programming");
    println!("S-static: {:.3} | Verdict: {:?}", surprise.s_static, surprise.verdict);

    Ok(())
}
```

Run the built-in quickstart example:
```bash
cargo run -p axmg --example quickstart
```

---

## 📖 Architecture & Data Flow

```
                      Raw Byte Stream (text, logs, code, sensors)
                                         │
                                         ▼
                     ┌───────────────────────────────────────┐
                     │          StreamingRecognizer          │
                     │  $O(N)$ Shift-Reduce Greedy Folding   │
                     └───────────────────┬───────────────────┘
                                         │
                                         ▼
                     ┌───────────────────────────────────────┐
                     │       Store (Merkle DAG Arena)        │
                     │  SoA Token Arena • SHA-256 Interning  │
                     └───────────────────┬───────────────────┘
                                         │
                   ┌─────────────────────┴─────────────────────┐
                   ▼                                           ▼
       ┌───────────────────────┐                   ┌───────────────────────┐
       │      WheelState       │                   │    DeathLog (K=3)     │
       │ Revolutions & Epochs  │                   │ Root Reachability GC  │
       │ S-static / S-growth   │                   │ 25% PPMI Weight Cut   │
       └───────────┬───────────┘                   └───────────┬───────────┘
                   │                                           │
                   └─────────────────────┬─────────────────────┘
                                         │
                                         ▼
                     ┌───────────────────────────────────────┐
                     │          High-Level Axmg API          │
                     │   ingest() • recall() • focus()       │
                     │   check_surprise() • stats() • save() │
                     └───────────────────────────────────────┘
```

---

## 🛠 API Cheat Sheet

| Method | Description |
|---|---|
| `Axmg::in_memory()` | Create an isolated in-memory engine instance. |
| `Axmg::open("path.redb")` | Open or create an ACID-persisted engine with automated timeline tracking. |
| `AxmgBuilder::new()` | Configurable builder (`birth_threshold`, `tie_break`, `focus_window`, etc.). |
| `memory.ingest(text)` | Ingest string, advance wheel, calculate surprise, update focus, and auto-persist. |
| `memory.ingest_bytes(bytes)` | Ingest arbitrary raw byte slices (logs, telemetry, binary streams). |
| `memory.recall(query, limit)` | Associative subgraph search returning related concepts and LLM prompt context string. |
| `memory.focus()` | Instant lock-free `Arc<FocusSet>` access to active working memory. |
| `memory.prompt_context()` | Formatted context string of active top concepts ready for LLM system prompts. |
| `memory.check_surprise(text)` | Non-mutating surprise evaluation on frozen state. |
| `memory.stats()` | Engine statistics (token count, compression ratio, active focus ratio). |
| `memory.save()` | Explicit transactional flush to disk. |

### Layered Memory Modules (v0.6.0)

| Module | Description |
|---|---|
| `axmg::floor` | `Floor` (`from_bytes`, `from_str_chars`) and multi-floor `FloorStack` over shared `Store` with lossless `decode_bytes()`. |
| `axmg::boundary` | Causal branching-entropy / surprisal boundary detector (`ContextModel`, `find_boundaries`, `segment_to_floor`) producing flat n-ary chunks of arbitrary length. |
| `axmg::segment` | Offline batch MDL decomposition (`segment_lexicon`, Morfessor 1.0 Baseline style) over arbitrary `TokenId` sequences. |
| `axmg::kv` | Persistent sparse L2-normalized PPMI `KvStore` (`query_by_features`, `query_similar`, `save_json` / `load_json`) stored outside `Store`. |
| `axmg::vq` | Growing vector quantizer (`GrowingVq`, `VqConfig`) creating prototypes on demand with channel isolation and `encode_to_floor()` feeding `FloorStack` and `KvStore`. |

Probe examples: `blt_probe`, `stack_probe`, `morfessor_probe`, `kv_probe`, `vq_probe`, `audio_probe` (see [RESULTS.md](RESULTS.md) for measured outputs).

---

## 📚 Documentation & Integration

- [Roadmap](ROADMAP.md) — staged plan for floors, n-ary boundaries, MDL segmentation, persistent KV, and growing VQ.
- [Experiment Results](RESULTS.md) — recorded numbers and observations across runs (`blt_probe`, `stack_probe`, `morfessor_probe`, `kv_probe`).
- [Detailed Integration Guide](docs/GUIDE.md) — embedding recipes for LLM agent loops, sensory streaming daemons, and vocalizers.
- [Fundamental Invariants](INVARIANTS.md) — architectural and cryptographic constraints of the Merkle storage engine.
- [Development Guide](DEV_GUIDE.md) — engineering rules and verification standards.
- **Local Rustdoc HTML Wiki:**
  ```bash
  cargo doc -p axmg --no-deps --open
  ```

---

## 🧪 Testing & Verification

Run the comprehensive test suite (108 unit tests + 1 doc test; 1 ignored local-corpus calibration test):
```bash
cargo test
```

---

## 📄 License

Licensed under the [GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0).
