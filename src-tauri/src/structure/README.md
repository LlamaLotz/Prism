# Local structure assistant

Optional, offline topic segmentation for notes and reviewed imports.

## Contract

- The model receives block IDs and short previews.
- It returns **ordered section start blocks only**.
- Rust derives section ends, so coverage cannot overlap or leave gaps.
- The model never receives note-text write access. The deterministic splitter renders the original blocks.
- Auto-apply headings are extractive where possible; a generated label falls back to the section's first line.

## Commands

- `inspect_note_structure` — deterministic blocks, outline and split options. Always advertises the `semantic` option.
- `preview_note_format` — safe offline formatting; no line joining or heading inference. Optional `generateHeadings` inserts extractive `##` headings with the local embedding stack.
- `plan_note_split` — headings, auto, paragraph, local-model topics, or local-embedding semantic. Headings win when the note already has a usable outline.
- `get_structure_model_status` — availability, path, checksum, worker budget. Never loads the model.

## Semantic split and generated headings

The semantic path proposes whole-block boundaries only; titles are copied from
the section text. It is used only when the note has no usable heading outline.
Existing headings stay authoritative, and `topics` is unchanged.

- Primary embedder: **EmbeddingGemma 300M q8 ONNX** (`sentence_embedding`,
  768-dim). The graph, its external `_data` file, and `tokenizer.json` are
  downloaded once into `<app cache>/embeddinggemma`, verified by size and
  SHA-256, then run fully offline. The manifest is
  `resources/models/embeddinggemma.json`; the weights are never bundled.
- Fallback: the existing BGE `bge-base-en-v1.5-q` engine.
- If both are unavailable, `semantic` falls back to deterministic auto with a
  warning and `preview_note_format` returns the safe formatted content with
  `generatedHeadings: 0`. Neither command fails because embeddings are down.

The segmenter (`semantic.rs`) is independent of ONNX and is unit-tested with a
fake embedder: it embeds short left/right windows at each block boundary,
smooths the dissimilarity, favors real heading starts, and runs a size-
constrained dynamic program over whole blocks. A boundary is never proposed
immediately after a heading, and a leading title H1 matching the requested
note title stays in the parent intro.

## Runtime

- Bundled model: `LFM2.5-1.2B-Instruct-Q4_K_M.gguf` (Q4_K_M, 731 MB) or the QAD-Q4_0 benchmark candidate.
- Worker: short-lived `llama-cli` process, CPU-only, 2 threads, 8K context.
- Budget: 2 GB worker memory. Linux/macOS set an address-space limit; Windows assigns the worker to a Job Object with a process-memory ceiling when permitted; all platforms also monitor resident memory and kill the worker if it exceeds the budget.
- Lazy: the worker is never started at app startup, on note save, or on format.

## Staging

```sh
python3 src-tauri/scripts/stage-structure-runtime.py
python3 src-tauri/scripts/stage-structure-model.py --model q4-k-m
```

The model and runtime are gitignored. The license, notices and `manifest.json` are committed.

Release packaging must sign the staged `resources/bin` executable and shared libraries with the same identity as the application on macOS, and sign `llama-cli.exe` on Windows. The model file is data and does not need a code signature.

Development overrides:

```sh
PRISM_STRUCTURE_MODEL=/path/to/model.gguf
PRISM_STRUCTURE_LLAMA=/path/to/llama-cli
PRISM_STRUCTURE_MODEL_SHA256=<optional pinned digest>
# EmbeddingGemma: directory holding model_quantized.onnx,
# model_quantized.onnx_data and tokenizer.json. Skips the download.
PRISM_GEMMA_MODEL_DIR=/path/to/embeddinggemma
```

Resolution order is the environment override first, then the bundled `resources/models` and `resources/bin`.

The Gemma smoke test is ignored by default (it needs the ~310 MB weights):

```sh
PRISM_GEMMA_MODEL_DIR=/path/to/embeddinggemma \
  cargo test structure::gemma -- --ignored --nocapture
```

## Benchmark

```sh
python3 src-tauri/scripts/structure-benchmark.py \
  --llama /path/to/llama-cli \
  --model /path/to/LFM2.5-1.2B-Instruct-Q4_K_M.gguf \
  --model /path/to/LFM2.5-1.2B-Instruct-QAD-Q4_0.gguf
```

Fixtures live in `fixtures/`. The harness measures boundary F1 (with ±1 block tolerance), WindowDiff, JSON validity, coverage, extractive/short headings, latency and peak RSS. Add documents to `fixtures/benchmark.json` before changing the model or prompt.

Initial results are recorded in `fixtures/benchmark-results.md`. Q4_K_M is the bundled artifact; QAD-Q4_0 is a benchmark alternative. The product uses deterministic headings first and calls the model only when the note has no usable outline.

## License

LFM Open License v1.0 (`resources/licenses/LFM-OPEN-LICENSE.txt`). The license includes a commercial-use threshold; review it before distributing Prism commercially. llama.cpp is MIT (`resources/licenses/LLAMA-CPP-LICENSE.txt`). The bundled GGUFs are unmodified official LiquidAI quantized releases.
