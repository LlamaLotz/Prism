# Local structure assistant

Optional, offline topic segmentation and formatting for notes and reviewed imports.

## Contract

- Embeds whole block windows only; never generates note text.
- Rust validates coverage and renders sections from the original blocks.
- Titles are extractive: block headings or deterministic top TF-IDF phrases.

## Commands

- `inspect_note_structure` — deterministic blocks, outline and split options. Always advertises the `semantic` option.
- `preview_note_format` — safe offline formatting; no line joining or heading inference. Optional `generateHeadings` inserts extractive `##` headings with the local embedding stack.
- `plan_note_split` — headings, auto, paragraph, EmbeddingGemma topic segmentation, or local-embedding semantic. Headings win when the note already has a usable outline.
- `get_structure_model_status` — reports the shared EmbeddingGemma model availability and path. Never loads the model.

## Semantic split, topics and generated headings

The semantic/topic path proposes whole-block boundaries only; titles are
extractive (block headings or top TF-IDF phrases). It is used only when the
note has no usable heading outline. Existing headings stay authoritative.

- Primary embedder: **EmbeddingGemma 300M q8 ONNX** (`sentence_embedding`,
  768-dim, 2048-token context) loaded through the shared process-wide cache in
  `structure/gemma.rs`, so the embedding engine (LinkHub, search, RAG) and the
  structure layer use one ONNX session. The graph, its external `_data` file,
  and `tokenizer.json` are downloaded once into `<app cache>/embeddinggemma`,
  verified by size and SHA-256, then run fully offline. The manifest is
  `resources/models/embeddinggemma.json`; the weights are never bundled.
- Fallback: the existing BGE `bge-base-en-v1.5-q` engine when cached.
- If both are unavailable, `topics`/`semantic` fall back to deterministic auto
  with a warning and `preview_note_format` returns the safe formatted content
  with `generatedHeadings: 0`. Neither command fails because embeddings are
  down.
- The previous mandatory 731 MB GGUF and `llama-cli` worker were removed; no
  local LLM or GGUF is required, downloaded, or bundled for structure splitting.

The segmenter (`semantic.rs`) is independent of ONNX and is unit-tested with a
fake embedder: it embeds short left/right windows at each block boundary,
smooths the dissimilarity, favors real heading starts, and runs a size-
constrained dynamic program over whole blocks. A boundary is never proposed
immediately after a heading, and a leading title H1 matching the requested
note title stays in the parent intro.

## Runtime

- Shared embedder: EmbeddingGemma 300M q8 ONNX, CPU, 2 threads, 2048-token
  context, 2 GB worker budget. Weights are fetched on first semantic use into
  the app cache.
- Lazy: the embedder is never started at app startup, on note save, or on
  format.

Development overrides:

```sh
# EmbeddingGemma: directory holding model_quantized.onnx,
# model_quantized.onnx_data and tokenizer.json. Skips the download.
PRISM_GEMMA_MODEL_DIR=/path/to/embeddinggemma
```

The Gemma smoke test is ignored by default (it needs the ~310 MB weights):

```sh
PRISM_GEMMA_MODEL_DIR=/path/to/embeddinggemma \
  cargo test structure::gemma -- --ignored --nocapture
```

## Benchmark

Fixtures live in `fixtures/`. The harness measures boundary F1 (with ±1 block
tolerance), WindowDiff, JSON validity, coverage, extractive/short headings,
latency and peak RSS. Add documents to `fixtures/benchmark.json` before
changing the segmentation algorithm.

## License

EmbeddingGemma is governed by the Gemma Terms of Use
(`resources/licenses/EMBEDDINGGEMMA-NOTICE.txt`). The ONNX weights are
downloaded on demand and are not bundled with the installer.
