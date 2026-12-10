# Prism — Full Application Report

**Version:** code baseline `v1.1.57` (`2d34268`, 2026-12-03); the §1–18 snapshot was measured at `v1.1.26`
**Date:** 2026-12-07 (original report 2026-10-12; addenda 2026-10-13, 2026-10-23 and 2026-12-07)
**Scope:** high-level + in-depth technical analysis of product, architecture, frontend, backend, data, AI/privacy, build/release, testing, risks and roadmap
**Method:** static source read of `README.md`, `PRODUCT_SCOPE.md`, `docs/*`, `package.json`, `src/**`, `src-tauri/src/**`, resources, configs, tests, scripts and workflows at `2d34268`, plus `git` history from `v1.1.38` to `v1.1.57`. The 2026-10-23 addendum recorded full-suite Playwright validation; the 2026-12-07 addendum records `npx tsc --noEmit` and targeted Playwright runs for the subsystems added since.

> Version note: release identity comes from git tags (`v1.1.57` on `2d34268`). The committed manifests still declare `1.0.0` (`package.json:2`, `src-tauri/tauri.conf.json:4`) and `0.1.0` (`src-tauri/Cargo.toml:3`); `release.yml` rewrites all three from the tag during packaging, so packages are labelled correctly while the source tree is not — see §17. The original §1–18 measurements remain at the `v1.1.26` baseline unless a dated update supersedes them.

## Structure, research and optical-glass addendum — 2026-12-07

**Status: implemented on `main` at `v1.1.57` (`2d34268`), 88 commits after the 2026-10-23 baseline.** `npx tsc --noEmit` is clean. The 19 targeted Playwright tests covering the new subsystems pass on Linux (43.6 s, 2 workers). The full suite was not re-run for this addendum, and packaged Windows/macOS acceptance remains open.

### Deterministic structure layer (`src-tauri/src/structure/*`)

- Four commands: `inspect_note_structure`, `preview_note_format`, `plan_note_split` and `get_structure_model_status`. Their request/response shapes and error prefixes are in `docs/IPC_CONTRACT.md`.
- `inspect_note_structure` is a deterministic block/outline parser (headings, paragraphs, lists, tables, code, quotes, media; 1–20,000 blocks, `LIMIT:` beyond) that also reports usable split options. It never calls a model.
- `preview_note_format` only normalizes syntax the note already has: LF line endings, heading spacing, one H1 matching the title, extra H1s demoted to H2, trailing whitespace and excess blank lines removed. Fences, tables, lists, links, frontmatter and paragraph breaks are preserved; it never joins lines or invents headings. Applying is a confirmed editor edit that remains undoable, and a failed command falls back to the built-in formatter with an actionable error.
- `plan_note_split` renders sections from the original blocks and only chooses boundaries. `parentContent` keeps frontmatter/intro and appends a `## Sections` index; each section starts with an H1 plus a parent breadcrumb, and file names are de-duplicated against the vault and earlier sections. Modes are `auto`, `headings`, `paragraph` and `topics`; paragraph targets clamp to 500–50,000 characters (default 6,000).
- `topics` may use the optional local model only when the note has no usable outline (two or more headings at a usable level skip the model). The model returns JSON boundaries only; Rust validates coverage, block IDs and heading levels, renders section text itself, and rejects `INVALID_OUTPUT`. Any model failure (`MODEL_UNAVAILABLE`, `INVALID_OUTPUT`, `TIMEOUT`, `LIMIT`) falls back to the deterministic plan with a warning.
- The optional model is `LFM2.5-1.2B-Instruct-Q4_K_M` run by a short-lived `llama-cli` worker: 2,048 MB budget, 8,192 context, 2 threads, 120 s timeout, at most 80 blocks per call with a 4-block overlap. `resources/models/manifest.json` pins the source revision, license and SHA-256. The GGUF and `llama-cli` binaries are **not committed** and must be staged under `resources/models` / `resources/bin`; `PRISM_STRUCTURE_MODEL`, `PRISM_STRUCTURE_LLAMA` and `PRISM_STRUCTURE_MODEL_SHA256` override the paths.
- `FormatPreviewDialog` and `SplitPreviewDialog` show the outline before/after, disable Apply on a no-op or stale content, restore focus on Escape, and keep the applied result undoable.

### Research Discover (R1) (`src-tauri/src/knowledge/research/*`, `research.rs`)

- Commands: `research_start`, `research_cancel`, `research_get`, `research_add_sources`, `research_create_notes`, `research_add_url`, `research_preview`. PDF assets use `research_asset`, `research_read`, `research_close`, `research_open_pdf`, `research_import_attachment`, `research_annotations` and `research_save_annotations`.
- Pipeline: persist session + job → detached worker → plan up to five queries (model when configured, heuristics otherwise) → DuckDuckGo search through the existing `web_search` authorization → read pages → de-duplicate → rank → keep 12 candidates. Phases (`planning`, `searching`, `reading`, `deduping`, `ranking`) and candidates stream as `research-phase` / `research-candidates`; state is saved before it is emitted so cancellation or reload cannot lose the last step.
- Web access is permission-gated, never implicit or background: `web_search` obtains the cloud approval for the exact query, and Strict Local aborts the run.
- Fetch hardening: http/https only, no URL credentials, bounded redirects, global-IP check (loopback, private, link-local, multicast and broadcast rejected), 2 MiB response cap, 240,000 extracted characters, and `nav/footer/header/aside/form/script/style/noscript/iframe` stripped.
- URL identity lowercases the host and removes fragments, tracking parameters (`utm_*`, `fbclid`, `gclid`, `ref`) and trailing slashes. Duplicates are retained but point at the first source; title+domain and content hash also de-duplicate against existing notebook sources.
- Ranking is `0.55 lexical + 0.15 reputable-domain + 0.10 freshness + 0.20 graph proximity`, clamped 0–1. `why` explains the contributing signals, and displayed snippets always come from the fetched page, not the search provider.
- Storage: `.prism/research/cache` and `.prism/research/sources` hold content-addressed `<sha256>.md` + `.json` pairs (`prism-html-v1`, hash re-verified on read); sessions live in `.prism/research/sessions/<uuid>.json`. Promoted sources are ordinary notes under `Researched Sources/<batch>/` (≤100 per batch, 80-character folder/file limits, self-write masked, indexed normally). Adding to a notebook uses the existing collection API.
- UI: `ResearchPanel` is reachable from the Notebook workspace, shared chat and the AI sidebar's Web menu. Candidates show relevance, duplicate state and `why` copy, and can be saved as notes or added to a notebook. Deep Research reports `NOT_AVAILABLE` rather than simulating a result.

### Optical Liquid Glass titlebar pilot

- Optional WebGPU path from `@glass-sdk/liquid-glass` 0.0.2 behind `appearance.glassEngine: 'stable' | 'optical'` (default `stable`; existing settings migrate to it).
- Mounts only when Gloss, optical, a secure context, `navigator.gpu` and a real adapter all hold. Any failure logs the reason and keeps the CSS titlebar; the probe is re-evaluated each launch.
- Titlebar-only, bounded 36 px backdrop. The app tree is not wrapped or remounted, menus stay in the DOM above the scene, and the engine is a lazy chunk. Editor, PDF, graph, notebook and settings remain solid. Reduced motion maps to the library's `reduced` level.
- Headless Chromium has no usable adapter; `tests/glass/optical-fallback.spec.ts` asserts both the stable path and the forced fallback. Real WKWebView/WebView2 visual measurement is still required before expanding optical to panels.

### Editor, graph, notebook and platform delivery

- Editor: PDF workspace/reader moved under `components/editor` (`PdfWorkspace`, `PdfReader`, `PdfContextMenu`, annotation drafts), plus live-markdown decorations, outline preview, media and note-link components. Safe formatting and structure-aware splits are explicit preview dialogs.
- Graph: folder and topic hub nodes share a focus model (`graphFocus`) that dims non-focused nodes in 2D and 3D; dragging a node now carries its connected neighbourhood (`graph-drag` regression test).
- Notebook: Liquid Gloss coverflow/fan library with an Add card that stays reachable at narrow widths, plus gloss-specific settings controls (`WakeSlider`, `SquishSwitch`, `JellyRadio`).
- Import: `document-import-progress` telemetry (`verifying`, `publishing`, `done`, `error`, per-output and per-batch counters) drives progress and auto-close. Command results remain authoritative, and duplicate or out-of-order events are tolerated.
- Splash: the video is gone. The splash now runs the WebGL liquid-glass logo sequence (settles at 1.8 s) with a 6 s renderer backstop and the existing 15 s boot hard timeout.
- Platform/dev: ONNX staging matches the Cargo 1.100 build-script layout (the Linux static link is unchanged); macOS `libonnxruntime.dylib` is staged for clean checkouts and debug/release packaging; Windows Python resolution and VC CRT folder selection are fixed; `npm run dev` resolves a runtime and Python per platform. Frontend logs now batch to `~/.prism/appLogs/YYYY-MM-DD/{actions,errors}.log` (500 ms flush, ≤200 queued).

### Validation

- `npx tsc --noEmit`: clean at `2d34268`.
- Structure + research + optical glass: **19 passed** in 43.6 s with 2 workers on 2026-12-07 (Linux, Chromium).
- Full suite inventory: **243 tests in 27 files** (`npx playwright test --list`); not re-run here because it rewrites the tracked `output/playwright` screenshots. Rust `#[test]` attributes: 258 across `src-tauri/src`, including the separate ingest crate.
- Not established: packaged Windows/macOS behaviour, real WebGPU glass rendering, native file pickers and custom-protocol playback, and the optional structure model with the real GGUF/`llama-cli` payload.


## Dialog, material and accessibility update — 2026-10-23

**Status: implemented and validated on `main` (`a61fa86`, `v1.1.38`).** This update supersedes the brief dialog, theming and focus references in §3.1, §5.9, §12, §13 and §15, and refreshes §17 and Appendix A.

### Dialog contract

- All native-style alerts, confirmations and prompts go through `DialogProvider`; call sites do not use `window.alert/confirm/prompt`. Requests are queued FIFO and only one modal is rendered at a time.
- The modal uses the native `<dialog>` element with `showModal()`, giving top-layer rendering, an inert background, focus containment and native Escape handling. Backdrop click and the close button cancel; Escape is intercepted so a closing dialog settles its promise exactly once.
- Alerts and destructive confirmations use `role="alertdialog"`; ordinary confirmations and prompts use normal dialog semantics. Every dialog has `aria-modal`, an `aria-labelledby` title and an `aria-describedby` message; prompt inputs have their own accessible label.
- Safe default focus: the prompt input for prompts, **Cancel** for destructive confirmations, and the primary action otherwise. A 120 ms exit animation runs before the request leaves the queue.
- Dialog promises resolve only after the modal has unmounted, not inside the state update that removes it. This lets callers restore or move focus after the background is no longer inert.
- Focus restoration is guarded: it runs only when focus is still inside the closing dialog (or on `document.body`), the previous element is connected, and that element is not `document.body`. A caller that has already moved focus keeps it, so a closing dialog cannot steal focus from a menu trigger or other continuation.

### Material surfaces and motion

- `MaterialSurface` declares a semantic layer (`panel`, `chrome` or `popover`) while themes own fill, border, highlight, shadow, radius, blur and saturation through `--material-*` tokens. `LiquidGlass` remains a compatibility alias; the legacy `liquid-gloss-surface` class is retained for layout and back-compat.
- Gloss shell/panel opacity is clamped to a readable floor at load and apply time. Light and dark glass/gloss tokens are aligned, and blur is centralized behind the material tokens for WebView2 stability.
- `usePrefersReducedMotion` is read synchronously and watched for changes. Reduced motion disables the splash video, stops 2D graph settling, and disables 3D auto-rotate and directional particles while settling the 3D layout immediately.
- LinkHub toggle state exposes `aria-selected`; alerts and destructive confirmations expose alertdialog semantics. Playwright asserts roles, safe default focus and focus restoration after asynchronous close.

### Validation

- `npx tsc --noEmit` is clean.
- Full Playwright suite: **222 passed** in 5.6 minutes with 2 workers on 2026-10-23. Targeted dialog/focus coverage passed 16/16, and the focus-restoration test passed 30/30 across 5 repeats.
- The release workflow's frontend gate passed for `a61fa86`; the `version` job created `v1.1.38`. Platform packaging acceptance is tracked separately by the release build and is not established by this Linux frontend run.


## Editor and research delivery update — 2026-10-13

**Status: implementation under validation; release acceptance remains open.** This update supersedes the earlier static editor descriptions below. Markdown remains canonical; existing save/history, source provenance, indexing, shortcuts, large-note thresholds, and AI permission rules are retained.

### Delivered workflow

- Ordinary notes default to **Live**, with **Source** and **Read** modes and an optional persisted `editor.defaultMode` setting. The same CodeMirror document and history remain mounted across modes. Formatting, properties, attachment insertion, and Live task checkboxes use editor transactions and the existing autosave path. History, source details, split tools, and advanced actions remain under **More tools**.
- Live syntax decorations use the GFM Markdown parser. First-level note embeds render excerpts; recursive embeds become links. Current-note excerpts follow unsaved edits, and widget size changes request CodeMirror measurement. Read mode shares the GFM renderer for nested lists, tables, code, tasks, wiki/block links, and media. Generated linker footers stay hidden while source-line mapping is retained.
- Note links and LinkHub titles expose bounded previews and an explicit **Open note** action. Keyboard focus opens a preview, Arrow Down/Tab enters it, and Escape restores trigger focus. Duplicate titles resolve by path/local folder or remain visibly ambiguous.
- Attachments resolve relative to the containing note, preserving media fragments separately from filesystem paths. Images load lazily; audio/video use native controls; PDF cards open the reader. Remote media require an explicit click. File selection, paste, and drop copy attachments into the vault with collision-resistant names.
- **Open PDF** in Notes/File and **Open in Prism** on retained PDF sources open an in-app reader. PDF.js worker, CMaps, fonts, WASM, and ICC assets are bundled locally. Page navigation, zoom, rotation, selectable text, page search, highlights, point comments, annotation colors/edit/delete, and Markdown quote links share the note workspace. Scanned PDFs support point comments.
- PDF styles are scoped beneath `.pdf-reader`; the global PDF.js viewer stylesheet is absent. The reader sits below application dialogs and becomes inert during its confirmations. Cancel preserves the recovery draft; confirmed discard removes it. Saving while newer edits exist advances the recovery revision without replacing those edits. Recovery validates IDs, revisions, pages, coordinates, colors, text, and timestamps; malformed drafts remain downloadable. Conflicts remain visible. Relink attempts reset their state and accept only identical content hashes.
- The collapsible **Properties** panel edits `tags`, `aliases`, `status`, and `source` through targeted YAML edits. It preserves unrelated keys/comments, body bytes, and line endings; reading alone does not rewrite a note. Malformed/duplicate/unsupported editable structures offer **Edit in Source**. Frontmatter tags supplement inline `@tags`; removing a property tag preserves inline tags. Watcher/index aliases use the same YAML parser.

### Storage and bounds

| Data | Location / contract |
|---|---|
| Notes and editable properties | Existing `.md` files with optional YAML frontmatter; no metadata database replacement or bulk migration |
| Added attachments | Vault `attachments/`, uniquely prefixed filenames and relative Markdown links |
| Directly opened PDFs | `.prism/research/<sha256>.pdf`; original bytes unchanged |
| Retained imported PDFs | Existing retained `.prism/documents/` copy reused where available |
| PDF source registry | `.prism/research/<sha256>.source.json`, vault-relative source path |
| Annotations | `.prism/annotations/<sha256>.json`, version 1, revision-checked atomic writes |
| Unsaved recovery | Webview localStorage `prism_pdf_draft:<encoded-vault-path>:<sha256>`; optional recovery, not canonical storage |
| Document links | Ordinary Markdown `prism-pdf:<sha256>?page=<n>&annotation=<id>` links |
| Asset access | Vault-generation-scoped handles, bounded binary IPC and `prism-media` range responses |

Limits: PDFs 256 MiB; binary reads 1 MiB; playback range responses up to 8 MiB; images 32 MiB; browser paste/drop 16 MiB (native file picker for larger attachments); annotation sidecars 8 MiB / 10,000 annotations; excerpt previews up to 30 lines / 4,000 characters from a bounded note read; embeds one level deep. Existing large-note/plain-text/windowed fallbacks remain. Heading/block excerpts outside the bounded read ask the user to open the note. OCR, embedded PDF markup export, drawing/shapes, PDF text editing, rich-text replacement, executable HTML, and provider-specific web embeds remain excluded.

### Validation and release acceptance

Validation results recorded 2026-10-23: full Playwright suite 222 passed / 0 failed and `npx tsc --noEmit` clean; see the 2026-10-23 addendum and §15. The earlier baseline was 162 passed / 12 failed browser tests; those failures were the existing six-theme sidebar menu assertions.

**Pending — packaged Windows and macOS acceptance (not performed on this Linux host).** On each platform, install a production package and verify offline PDF worker/font loading, direct and retained-source opening, local audio/video seeking through the custom protocol, annotation save/restart/recovery and hash-safe relinking, quote link navigation to page/annotation, and vault switching invalidating old handles. Browser harnesses use mocked IPC and cannot establish native file-picker, custom-protocol, WebView, or packaged persistence correctness. These checks are release gates; this work is not marked complete or ready to ship until they pass.

---

## 1. Executive summary

Prism is a **local-first personal knowledge workspace** for students, researchers and note-takers. Tagline from `README.md:3-7`: turn your own notes and sources into connected, searchable knowledge you control. Markdown files remain canonical and user-owned.

Core loop (`PRODUCT_SCOPE.md:3`): **capture → find → connect → ask → save**.

What it is technically:

- **Desktop app** built on **Tauri v2 + React 19 + Vite 8 + Tailwind CSS 4**, Rust backend + webview frontend.
- **Vault-scoped Rust Knowledge Runtime** backed by SQLite (`prism_vault.db`): stable note/block IDs, FTS5 lexical search, local ONNX embeddings (`bge-base-en-v1.5` via vendored `fastembed`), HNSW vector search, hybrid RRF retrieval, agent tool bus with approval-gated writes and journaled undo.
- **No backend server, no account, no cloud store.** Optional AI routes through user-configured providers (27-entry registry) with explicit privacy gating in Rust. Default privacy is `AskBeforeCloud`.
- **Ingestion is staged + reviewed:** source → staged extraction → `PrismDocument v1` → persisted review → journaled Markdown publication. Never direct-to-vault.
- **Native Notebook/Study workspace** replaces the removed vendored Open Notebook Python server (deliberate removal, `PRODUCT_SCOPE.md:11-20`).

Scale of codebase (measured):

- `src/`: 149 files / 40,312 lines of `.ts`, `.tsx` and `.css`; 68 components. Largest: `components/Editor.tsx` (3,519), `components/SettingsPage.tsx` (2,227), `App.tsx` (1,964), `components/editor/PdfReader.tsx` (1,692), `components/GraphView.tsx` (933), `components/AISidebar.tsx` (906).
- `src-tauri/src/`: 69 `.rs` files / 31,209 lines excluding the ingestion crate's build artifacts; 17 files / 3,027 lines of that total are the separate `ingest` crate. Desktop core is 52 files / ~28,182 lines. Largest: `knowledge/documents.rs` (3,128), `lib.rs` (2,672), `knowledge/agent.rs` (2,155), `db.rs` (1,762), `engine/embeddings.rs` (1,606), `knowledge/operations.rs` (1,443), `structure/mod.rs` (1,282), `knowledge/retrieval.rs` (968).
- New since `v1.1.38`: `structure/*` (2,323 lines across format/mod/model), `knowledge/research/*` (2,451 lines across discover/dedupe/fetch/notes/providers/store), and the glass titlebar pilot under `components/glass`.
- Tests: Rust `cargo test` units in nearly every knowledge module (258 `#[test]` attributes) + Playwright suite (27 spec files / 243 tests; see §15) + ingest contracts.

---

## 2. Product vision and scope

Sources: `README.md:1-18`, `PRODUCT_SCOPE.md:1-34`, `docs/v2-runtime.md:1-100`.

### 2.1 Positioning

- Local-first, file-first. Markdown notes remain files you control. SQLite is an index, not the source of truth.
- Audience: students, researchers, anyone working with own notes/sources.
- Free, under active development.

### 2.2 Navigation model (`README.md:9-16`)

- **Notes** = main workspace (notes, search, imports, connections). AI assistant directly accessible.
- **More** = Graph, Topics, Split View, Notebook. Shortcuts + native menu entries preserved.
- **Notebook** = Research, Search, Chats prominent; **Tools** = Transform, Podcasts, Manage.
- AI settings keep privacy + primary provider visible; **Advanced AI settings** = per-feature routing + idle-model tuning.
- New installs start in Notes, 2D graphs by default. Existing prefs/features/notebooks/conversations/data preserved.

### 2.3 Scope guardrails (`PRODUCT_SCOPE.md`)

- **Simplification without removal:** grouping ≠ disabling. Preserve features, data, prefs, shortcuts, Notebook, graph views, advanced AI config. No storage merge or AI-permission change as part of UI cleanup.
- **Notebook definition:** Prism-native notebook only (library + Sources/Chat/Studio workspace + study materials from selected vault notes). One notebook.
- **Removed: Open Notebook integration** — vendored Python runtime, `notebook_*` commands, own DB, upload pipeline, transforms/podcast screens. Gone deliberately, not planned, not to be reinstated under this doc. Cost recorded:
  - sources/transforms/podcast/job screens gone; podcast audio generation gone (transcripts + saved audio kept).
  - study export now only podcast `.mp3` (plain Rust copy); other formats report missing runtime.
  - old Open Notebook data stays on disk but unreachable; linked conversations keep rows, adopt Prism stored messages, no server refresh.
- **Planned work stays eligible:** OpenClaw, V2 architecture, study tools under their specs. No blanket freeze.
- **Additions require justification:** workflow improved + evidence, why existing insufficient, nav/onboarding + maintenance cost, data/privacy/compat preservation. Prefer improving existing over new destinations.

---

## 3. Tech stack and repo layout

### 3.1 Stack

| Layer | Choice | Evidence |
|---|---|---|
| Desktop shell | Tauri 2.11.3 (`tauri`, `tauri-plugin-log/http/updater`) | `src-tauri/Cargo.toml:25`, `src-tauri/tauri.conf.json` |
| Frontend | React 19.2, Vite 8.2, Tailwind 4.3, TypeScript 7 | `package.json`, `vite.config.ts` |
| Editor | CodeMirror 6 (commands/state/view/lang-markdown/theme-one-dark) | `package.json` |
| PDF | `pdfjs-dist` 6.4 with worker/CMaps/fonts/WASM/ICC bundled locally | `src/pdf-assets.ts`, `components/editor/PdfReader.tsx` |
| Graph | D3 7.9, `react-force-graph-3d`, `three` | `package.json` |
| Markdown | `react-markdown` | `package.json` |
| AI SDKs | `openai` 7.4, `@google/genai` 2.19 (frontend compat) — actual dispatch in Rust via `reqwest` | `package.json`, `knowledge/models.rs` |
| UI primitives | `@base-ui/react` 1.9, `@hugeicons/react`, `lucide-react`, `clsx`+`tailwind-merge` | `package.json` |
| Optical glass (beta) | `@glass-sdk/liquid-glass` 0.0.2 behind `appearance.glassEngine`, lazy WebGPU chunk | `components/glass/*`, `docs/GLASS_PILOT.md` |
| Local ML | vendored `fastembed` + ORT ONNX, `hnsw_rs`, `rayon` | `Cargo.toml`, `engine/embeddings.rs` |
| Structure model (optional) | `llama-cli` + LFM2.5-1.2B Q4_K_M GGUF; staged, not committed | `structure/model.rs`, `resources/models/manifest.json` |
| Web fetch | `reqwest` 0.12 (rustls) + `scraper` 0.22, hardened | `Cargo.toml:31-32`, `knowledge/research/fetch.rs` |
| DB | `rusqlite` 0.31 (`bundled`, `backup`), FTS5, WAL | `Cargo.toml:42`, `db.rs`, `knowledge/schema.rs` |
| FS watch | `notify` 6.1 | `Cargo.toml:47`, `watcher.rs` |
| Dialogs | Frontend `DialogProvider` on native `<dialog>.showModal()`; `rfd` native file/folder pickers | `src/components/DialogProvider.tsx`, `lib.rs` |
| Secrets | `keyring` 3 (OS credential store) | `Cargo.toml:33`, `config.rs` |
| Tests | Playwright 1.63 (243 tests / 27 files), `cargo test`, `tsc` | `package.json`, `playwright.config.ts` |

### 3.2 Top-level layout

```
Prism/
  src/                 # React frontend (App, components, services, utils, types)
  src-tauri/src/       # Rust backend (lib, config, db, engine, linker, knowledge, structure, study, watcher, menu)
  src-tauri/resources/ # models/manifest.json, bin/, licenses/ (payloads staged, not committed)
  src-tauri/vendor/    # vendored fastembed + hf-hub patches
  src-tauri/capabilities/, gen/, icons/, windows/
  docs/                # APP_REPORT, IPC_CONTRACT, v2-runtime, GLASS_PILOT/OPTICAL, LANE_WORKFLOW
  scripts/             # ingest + ONNX helpers and dev/lane scripts
  tests/               # notebook/, settings/, ingest/, glass/ Playwright specs + harnesses
  public/, Fonts/, Loaders/, Logo's/, Extractor Final/
  dist/, output/, prism_output/, test-results/
```

`src/` counts: 68 `*.tsx` under `components/` (including 17 editor files, 9 study files, 15 UI files, 8 research/glass files), 27 entries in `services/`, 12 in `utils/`.

`src-tauri/src/` modules: `bin/`, `db/` (`chat.rs`, `history.rs`), `engine/` (4 files), `ingest/` (separate crate, 17 files), `knowledge/` (19 files incl. `research/`), `linker/` (5), `structure/` (3), `study/` (5), plus `config.rs`, `db.rs`, `document_model.rs`, `lib.rs`, `main.rs`, `menu.rs`, `native_ingest.rs`, `note_properties.rs`, `path_util.rs`, `research.rs`, `search.rs`, `settings_smoke.rs`, `watcher.rs`.

---

## 4. System architecture

### 4.1 High-level

```
┌─ React WebView (Vite) ─────────────────────────┐
│ App.tsx orchestration                          │
│ Editor (CodeMirror) │ Sidebar │ Graph 2D/3D │ Topics │
│ AISidebar │ Notebook/Study │ Settings │ Ingest/Review │
│ services/* (invoke wrappers)                   │
└────────────── Tauri IPC (invoke/events) ───────┘
┌─ Rust Core (Tauri commands) ───────────────────┐
│ index_vault │ write/read/create/rename/delete  │
│ Knowledge Runtime (vault scope, generation)     │
│ SQLite prism_vault.db (notes/blocks/fts/edges/ │
│  jobs/events/operations/documents/chat)        │
│ Embeddings (ONNX bge-base) + HNSW │ Linker     │
│ Retrieval planner │ Agent bus │ Models gateway │
│ Watcher (notify) │ Indexer pool │ Jobs sched.  │
│ Config (~/.prism/settings.json) + keyring      │
└────────────── OS FS ──────────────────────────┘
  Vault/*.md (canonical) │ .prism/documents/ │ ~/.prism/models cache
```

Key invariants:

- Markdown is canonical; SQLite is derived. No migration writes IDs into Markdown (`docs/v2-runtime.md:9-14`).
- All AI-adjacent reads go through Knowledge Runtime; all writes go through mutation coordinator + approval + journal.
- IPC is metadata-light: `index_vault` returns `IndexedVault {files, folders}` without contents (`types/index.ts:171-177`); contents lazy-load via `readFile`. Graph is content-free (`getGraph` → `GraphPayload {nodes, links}`).

### 4.2 IPC surface (selected)

Frontend wrappers live in `src/types/index.ts`, `services/*` and `services/structure.ts`; Rust commands are registered in `src-tauri/src/lib.rs` and documented in `docs/IPC_CONTRACT.md`:

- Vault: `index_vault`, `index_note`, `get_graph`, `get_backlinks_for_note`, `get_incoming_backlinks`, `get_topic_groups`, `read_note_chunk`/`begin_note_save`/`append_note_save`/`finish_note_save`/`cancel_note_save`, `readFile`/`writeFile`, `create/delete/rename` file/folder, `select_file(s)/folder`, `select_ingest_folder`.
- Versions: `record_note_version`, `reconstruct_note_version`, `get_note_history`, `get_all_reconstructed_versions`, `purge_expired_history`.
- Knowledge: `knowledge_snapshot`, `get_knowledge_blocks`, `search_knowledge`, `get_relations`, `plan_retrieval`/`get_context`, `list_knowledge_jobs`/`cancel_knowledge_job`, `execute_model`, `cancel_model_request_command`, `prepare_ai_enhancement`, `model_service_status`, `list/resolve_approval`.
- Agent: `agent_list_tools/call_tool/list_pending/resolve_pending/list_operations/undo_operation/undo_last/recheck_operation`.
- Documents: `prepare_document_import`, `prepare_document_batch`, `commit_document_batch`, `list/get_preview/update/commit/recover_document_import`, `list_note_document_sources/get/open_document_source`.
- Structure: `get_structure_model_status`, `inspect_note_structure`, `preview_note_format`, `plan_note_split`.
- Research: `research_start/cancel/get/add_sources/create_notes/add_url/preview`; PDF assets via `research_asset/read/close/open_pdf/import_attachment/annotations/save_annotations`.
- Study/chat: `study_request`, `study_generate`, `study_chat`, `study_export`, `create/list/rename/delete_chat_session`, `get/append/replace_chat`, `unlink_notebook_session`.
- System: `get/save_runtime_config`, `relaunch_app`, `web_search` (DuckDuckGo keyless, privacy-gated), `append_app_log`, `append_ingestion_log`, extractor environment/install commands.

Events: `knowledge-event {sequence, vaultId, kind, entityId}`, `vault-changed {path, kind}`, `document-import-progress {id, batchId, phase, completed, total, title}`, `ingestion-progress/error`, `study-chat-delta/phase`, `research-phase` / `research-candidates`, `menu://*`.

### 4.3 Startup sequence (`src/App.tsx`)

1. Load `RuntimeConfig` from Rust (`~/.prism/settings.json`); first-run migrates `localStorage` and legacy appearance (amber `#feb05d` → `#38BDF8`, `glassEngine` → `stable`); applies startup-only appearance (view, AI panel, sidebar collapsed).
2. `fetchNotes()` → `index_vault(path)` (bounded pool, no contents) → sort + custom order → H1 sync (once per vault) → semantic backfill (once, during splash) → start `notify` watcher.
3. Splash gating: `settingsReady + vaultReady + backfillDone` → play the WebGL logo sequence (settles at 1.8 s, 6 s renderer backstop) → mount heavy UI; 15 s hard timeout fallback.
4. Lazy-load active note content (chunked `read_note_chunk`); debounced graph reload (1 s typing pause, signature skip if identical); debounced/coalesced embeddings on save (`embedDebounceMs` default 4,000 ms, 200 KB cap).

---

## 5. Frontend in depth

### 5.1 `src/App.tsx` — orchestrator

- Owns `settings`, `notes`, `folders`, `activeNote`, `layout: AppPage ('editor'|'graph'|'split'|'topics'|'notebook')`, panel sizes, AI/sidebar collapsed, context menu, ingestion logs, graph snapshot, `semanticTick`, `embeddingError`.
- Helpers: `deepMergeSettings` (old configs never leave undefined), `graphSignature` (skip identical D3 reloads), `scheduleEmbedding` (coalesce rapid autosaves, never overlap per note), `navigateWorkspace` (smart split promotion), `handleSaveContent/NewNote/NewFolder/RunIngest/SelectVault/SaveSettings`.
- Native menu bridge (`menu://open-settings/reload-app/new-note/new-folder/open-prism/set-layout/toggle-*`) via `listen` (`menu.rs`).
- Safety: disables WebView2 default context menu (custom dark menu), blocks browser-only shortcuts (Alt+←/→, F5/F3/F12, Ctrl+P/R/O/U/N/T/W/H/D/G/E/J, zoom, tab-switch) while leaving app keybindings intact.

### 5.2 Editor (`src/components/Editor.tsx`, 3,519 lines)

- CodeMirror 6 edit + markdown preview, autosave (`autosaveDebounceMs` 800 ms), full-render threshold (8,000 lines), find debounce. Auxiliary UI lives under `components/editor/` (17 files): `MarkdownView`, `liveMarkdown`, `EditorToolbar`, `PreviewDialog`, `OutlinePreview`, media/note-link renderers, properties and the PDF workspace/reader.
- Safe formatting and split previews: `FormatPreviewDialog` disables Apply on a no-op or stale content and keeps the applied edit undoable; `SplitPreviewDialog` shows heading/paragraph options and the planned sections, then applies the returned text exactly. Command failures fall back to the built-in formatter/splitter with `INVALID_INPUT`, `LIMIT`, `TIMEOUT`, `MODEL_UNAVAILABLE`, `INVALID_OUTPUT` or stale-content errors surfaced to the user.
- PDF workspace: `PdfWorkspace` opens below the app shell and keeps the note workspace; `PdfReader` (1,692) provides page navigation, zoom, rotation, text selection, search, highlights and point comments, with annotations stored as revision-checked sidecars and `prism-pdf:` quote links back into Markdown. PDF assets are bundled; styles scoped to `.pdf-reader`.
- LinkHub integration (`LinkHub.tsx` 745 lines): unlinked mentions, backlinks, semantic related, block matches, outbound links, denied/hidden tabs, approve/deny flows.
- Version Time Machine (`VersionHistoryRuler.tsx`): base + deltas reconstructed full-content; explicit-save/note-switch/unmount/formatter/30 s idle triggers, never per-autosave.
- Guards: `LARGE_NOTE_CHARS` disables heavy paths; oversized notes skip per-save mention rescan (mirrors Rust `LARGE_NOTE_CHARS`). Reads and saves above 1 MiB stream through `read_note_chunk` / `begin/append/finish_note_save` with a 50 MiB cap.
- Formatter, H1 sync, alias extraction, keyword (`---kw---`) bookkeeping, CodeMirror undo/redo toolbar, flash-highlight, block scroll requests.

### 5.3 Sidebar (`Sidebar.tsx` 725 lines) + related

- Folder tree from `folders` (incl. empty), custom note order (`prism_order_<path>`), folder reveal, move dialog (`FolderPicker.tsx`), rename/delete via context menu. Gloss mode renders the tree through `VaultBranchedTree` (546 lines) with branched rails; move/rename flush pending saves through `services/editorRelocation.ts`.
- `LinkerToolbar.tsx`, `NoteGraphWorkspace.tsx`, `ResizeHandle.tsx`, `sidebar-panels.css`.

### 5.4 Graph + Topics

- `GraphViewContainer.tsx`: 2D/3D switch (persisted `GRAPH_MODE_KEY`, default `2d`), passes content-free snapshot.
- `GraphView.tsx` (933): D3 force-graph, single-transaction snapshot read to avoid `node not found` races. Folder and topic hubs are first-class nodes; `services/graphFocus.ts` selects a hub's subtree/set and dims everything else. Dragging carries the connected neighbourhood.
- `GraphView3D.tsx` (887): `react-force-graph-3d` + `three`, label quality, auto-rotate, per-node focus opacity and a camera-facing hub halo.
- `TopicsView.tsx`: `@tag` groups from the `tags` table; boundary rule ignores `text@topic`.

### 5.5 AI Sidebar (`AISidebar.tsx`, 906 lines)

- `sendChatMessageWithRetrieval`: `plan_retrieval({query, activeNoteId})` → append `contextText` (vault block with `[[path]]`/`[[path#^anchor]]` hints) to system prompt → `execute_model`. Privacy gating only at `execute_model` time; retrieval itself local/offline.
- Renders ≤6 retrieved-source chips (`[[path]]` pill + `^anchor`/`blockId`, hover full source), amber `degraded` banner on lexical fallback, and separates `contextCitations` from paged results.
- Agent mode: manual JSON + model-driven read/preview loop; write tools stop at preview + approval gate; `Approve for me` auto-approve toggle; abort controller per request; chat library persistence with collapse threshold (50 chars).
- Web: with the Web toggle on, `web_search` is exposed as a tool and no vault writes are allowed; the same menu opens `ResearchPanel` for Discover. Deep Research is reported unavailable, not simulated.
- `AIEnhancements.tsx`, `AIRoutingSettings.tsx`, `ModelServiceRecovery.tsx`, `ui/PromptBar.tsx`, `ui/ModelPicker.tsx`, `ui/AiStatusLine.tsx`.

### 5.6 Notebook / Study (`components/study/*`, `services/study.ts`)

- `StudyWorkspace`, `AssistantWorkspace`, `NotebookLibrary`, `SharedChat`, `StudyPanels`, `ArtifactView`, `AgentReview` (+ `study.css`, `notebook-library.css`). The library renders a Liquid Gloss coverflow/fan with an Add card that remains reachable at narrow widths.
- Concepts: collections (`{id,title,sourceIds,revision}`), sources (`{title,path,hash,text,missing}`), snapshots (context + excerpts), artifacts (`table|quiz|flashcards|podcast|slides|mindmap` — `slides` retained for compat), reviews/attempts, managed sessions.
- `studyRequest(vaultPath, action, payload)` → `study_request`; export via `study_export` (only podcast `.mp3` fully works post-Open-Notebook removal).
- Discover is available inside the workspace and shared chat through `ResearchPanel`; candidates can be added to a notebook or written as notes.
- Shared streaming state: `study-chat-delta/phase` events, per-vault stores, activity ledger (`running|done|failed|cancelled`).

### 5.7 Settings (`SettingsPage.tsx`, 2,227 lines)

Sections (`SectionId`: `general|ai|appearance|editor|linking|system`):

- General: vault path, ingestion engine/script.
- AI: provider registry (27 providers, see §8), base URL (locked when `canEditBaseUrl=false`), key format soft warnings, model ID exactness warning, per-task routes (`models.routes`), privacy mode, idle seconds, user profile injection.
- Appearance: `themeStyle (industrial|glass|gloss)`, `themeMode (dark|light)`, `glassEngine (stable|optical)` for Gloss, startup view, graph mode, background pattern/environment (`none|solar-system|stars|clouds`), AI panel/sidebar startup, LinkHub defaults, label quality, auto-rotate, accent/hover/graph colors, app icon data-URL, sidebar status `{date|time}`, gloss opacity.
- Editor: autosave/full-render/find debounces.
- Linking: auto-link, similarity threshold (default 0.70), embed debounce, backfill on open, threads/batch, persist positions.
- System: watch vault, H1 sync, retention days.

### 5.8 Ingest / Review / Jobs UI

- `IngestModal.tsx`: URL/file ingest, `yt-dlp` method, folder target → `documents.prepare` → review request.
- `DocumentImports.tsx` + `ReviewWindow.tsx` (198): paged review (≤100 outputs, 8k chars/excerpt), H2 split default, exclude sections, settings-change invalidation, restart/vault-switch refresh.
- `RuntimeActivity.tsx` (95) + `IngestionLogPanel.tsx` + `services/ingestionStore.ts` (199): jobs list (latest 100), progress, cancel, approvals polling + events.

### 5.9 Chrome / system UI

- `TitleBar.tsx`: frameless (`decorations:false`, transparent), window controls, AI/sidebar toggles. In Gloss with `glassEngine: 'optical'`, `components/glass/TitlebarGlass` mounts a bounded WebGPU backdrop behind the existing titlebar via `useOpticalGlass` (capability-probed; stable CSS otherwise). Menus stay above the scene.
- `NavigationMenu.tsx`, `ContextMenu.tsx`, `DialogProvider.tsx` (queued themed alerts/confirms/prompts on native `<dialog>`; alerts and destructive confirms use `role="alertdialog"`), `ErrorBoundary.tsx`, `UpdateBanner.tsx` (updater plugin), `MaterialSurface.tsx` (`panel|chrome|popover` layers; `LiquidGlass.tsx` is a compatibility alias)/`runtime.css`, `VersionHistoryRuler.tsx`.
- `SplashScreen.tsx`: WebGL liquid-glass logo sequence (no video), reduced-motion aware, with a renderer backstop and the app-level 15 s timeout.
- `utils/`: `accentColor`, `sidebarLayout`, `formatter`, `markdownParser`, `errors`, `keywords`, `largeText`, `splitter`, `structurePreview`, `agentIntent`, `useDialogFocus`, `usePrefersReducedMotion`.
- `services/appLogger.ts` batches frontend logs (500 ms, ≤200 queued) to `~/.prism/appLogs/YYYY-MM-DD/actions.log` / `errors.log` through `append_app_log`.

---

## 6. Backend (Rust) in depth

### 6.1 `lib.rs` (2,672 lines) — command surface

- `AppState {linker, db_path, watcher_path/stop, embeddings (memoized Result), embed_lock, linker_cache}`. Embeddings memoized success+failure to avoid re-download loops.
- Embedding init: `resolve_embedding_cache_dir` (app cache `fastembed`, legacy `~/.prism/models` compat), `verify_model_cache` (5 required files, resume missing via `hf_hub` patched for relative `Location`), `sanitize_embedding_error` (network → friendly one-time-download message), `initialize_safely` (catch ONNX panic, degrade to lexical).
- Vault ops: `index_vault` (async `spawn_blocking` → `activate` + `jobs::run INDEX`), `write_file` (validate vault containment, 50 MiB cap, `.md` only, `suppress_self_write` 600 ms, `sync_file` + graph sync + tags + Aho-Corasick backlinks, 200 KB large-note shortcut), `read_file`, `read_note_chunk`, `begin/append/finish/cancel_note_save` (streamed saves >1 MiB with revision guards), `create_file/folder`, `delete/rename` file/folder (5-level depth guard, traversal/sidecar/root guards, DB re-point).
- Linker: `scan_unlinked_mentions` (cached automaton + backlink sync), `init_linker`, `linker_scan/diff/apply`, `apply_approved_links` (reverse-offset rewrite + atomic footer), denied-link CRUD + prune.
- Semantic: `generate_and_store_embedding/block`, `find_semantic_related/block`, `backfill_embeddings` (32-note chunks, size gate).
- Ingest: `run_ingestion_script` (custom subprocess, cancellable, StrictLocal-aware), `run_builtin_extractor_async` → `documents::prepare_document_import` (staged review, never direct publish), extractor install/environment commands, `append_ingestion_log`.
- Config/system bridge: `get/save_runtime_config` (hot-apply similarity/batch), `purge_expired_history`, `select_file(s)/folder/ingest_folder` (`rfd`), `relaunch_app`, `web_search` (DuckDuckGo, privacy-gated; also the research provider), `append_app_log`, backlink/graph/topic getters.
- Delegated command groups: `structure::{get_structure_model_status, inspect_note_structure, preview_note_format, plan_note_split}`, `knowledge::research::{...}`, `knowledge::{agent, documents, jobs, models, note_io}`, `study`, `research` assets.
- Windows: `webview2-com` accelerator disable (`AreBrowserAcceleratorKeysEnabled`), job objects; macOS: `libonnxruntime.dylib` staging; Linux: static `libonnxruntime.a` link.

### 6.2 `config.rs` (538 lines)

- `RuntimeConfig` mirrors TS `AppSettings` exactly (`camelCase`), persisted pretty-printed to `~/.prism/settings.json` via atomic `NamedTempFile` + `persist` + `sync_all`.
- Secrets: `api_key` migrated to OS keyring (`com.prism.app.models`), stored as `credentialRef`; empty-key save preserves previous ref when provider+URL unchanged; failure preserves previous file (tested).
- Defaults match `defaultSettings.ts` (accent `#38BDF8`, startup `editor`, Industrial theme, `glassEngine: stable`, 2D graph, autosave 800 ms, similarity 0.70, threads 1, batch 16, watch+H1 on, retention 0).
- `IngestionEngine {Python|Rust}` defaults Python for old settings (compat test). The default `ingestion_script` still embeds a developer absolute path (`/Users/Shiver/Documents/Prism/Extractor Final/master_extractor.py`) — see §17.

### 6.3 `db.rs` (1,762 lines) + `db/chat.rs`, `db/history.rs`

- `prism_vault.db` in app-data dir, `PRAGMA busy_timeout=5000, WAL, NORMAL, foreign_keys=ON`.
- Legacy tables: `notes/id,title,path`, `aliases`, `backlinks(source_path,target_path,block_id,lines,matched_text)` (migrated across 3 layouts), `links(source,target)`, `denied_links`, `embeddings(note_id→blob)`, `block_embeddings(note,block→text,vector)`, `tags(note,tag)`, `note_history_base/deltas`, `chat_sessions/messages` (vault-scoped, `copilot|notebook` origins, notebook linked entries).
- Helpers: `upsert_note`, `rename_folder_paths` (prefix update without `LIKE`, FK deferred, all tables follow), `purge_stale_notes` (ghost purge), `update_backlinks` (caps: 5/target, 500/note; O(log n) line mapping; mention + applied-link union), `extract_applied_links` (dedup case-insensitive), `update_links_flat`, `get_graph` (single-tx consistent snapshot), denied-link prune (keyword/backlink/outbound/block liveness), vector blob ser/deser, block-text fetch.

### 6.4 `engine/indexer.rs` (446 lines)

- Bounded pool `MAX_INDEX_WORKERS=4`, bounded channel back-pressure, per-worker SQLite conn, sorted paths, no content buffering.
- `is_hidden` (dot segments + `note metadata` case-insensitive), markdown filter, folder collection incl. empty, `IndexedFile {path,relativePath,name,title,updatedAt}` (no content).
- 3 phases: upsert+`knowledge::sync`+tags → purge (`knowledge::remove` + `purge_stale_notes`) → link-graph rebuild (shared `NoteLinker`, `update_backlinks` + `update_links_flat`). Sorted output by title.
- Self-write mask: `IGNORE_WRITES` + single sweeper thread (50 ms drain), `suppress_self_write(path, 600ms)` — fixes prior per-write thread pile-up.

### 6.5 `engine/embeddings.rs` (1,606 lines)

- Model: `BGEBaseENV15Q` 768-dim, `max_length 512`, `intra_op_threads` clamped 1–64 (default 1, patched fastembed caps at 2 to avoid all-core spikes).
- HNSW (`hnsw_rs`): `M=24, efConstruction=200, efSearch=128`, capacity pow2, stale-slot + compact (>50% stale + >32), threshold-gated search (no fallback — empty is honest).
- Policy constants: `MIN_SIMILARITY 0.70` (tunable), `QUERY_UNIT_LIMIT 8`, `BACKFILL_BATCH 16` (tunable), `MIN_BLOCK 40`, `MIN_SEMANTIC 50 chars`, `MAX_BLOCKS 400`, `BLOCK_EMBED_BATCH 32`, `MAX_EMBED 200k`.
- Behaviors: empty → purge (never suggest), oversized → skip/purge, short → skip (exact matcher only), identical-content memo (`FNV-1a64` + provenance) skips inference+write, block reuse by `(blockId,text)` (small edits don't re-embed all), batched backfill, foreground yield (`yield_to_foreground`), dim-change wipe, empty-note hygiene, vault-prefix filter.
- `split_into_blocks`: strip linker footer/frontmatter → heading/blank-line split → merge undersized (≤120 chars) → cap by pairwise merge → deterministic `block-<fnv32>-<i>` or existing `^anchor`.

### 6.6 `linker/*` (558 lines)

- `NoteLinker` (Aho-Corasick): `find_mentions(content, currentId)` skips wikilink spans, case-insensitive, cached per dictionary (`cached_linker`).
- `LinkerEngine`: file scan/diff/`apply_file` (atomic footer `<!-- LINKER_START -->`), `update_db_links`.
- `differ::Delta {added, removed}`, `scanner`, `writer::atomic_write`.

### 6.7 `watcher.rs` (326 lines)

- `notify` recursive watch, 500 ms debounce, 256-event channel, paired renames (`RenameMode::Both`) vs split From/To (never guess — content match for unique moves).
- Filters: self-write, non-markdown, hidden/sidecar. Batch: renames → `handle_rename` (DB `move_path`, `[[Old]]`→`[[New]]` rewrite with alias preservation, self-write masked, graph+embedding re-point, re-index target) + `handle_change` (sync+upsert+tags+mentions+links, emit `vault-changed:modified`) / `handle_remove` (purge + emit `removed`).
- Alias extractor: inline + block-list YAML frontmatter.

### 6.8 `menu.rs` (233 lines)

Native File/Edit/View/Prism menus → `menu://` events. Shortcuts: `CmdOrCtrl+N/Shift+N/O`, `1/2/3/5` views, `Shift+A/S` panels, `,/Shift+R` settings/reload. macOS About/Services/Hide; Windows/Linux simplified.

### 6.9 `study/*`, `document_model.rs`, `native_ingest.rs`, `engine/formatter.rs`, `knowledge/note_io.rs`

- `study/`: `artifacts.rs`, `exports.rs`, `library.rs`, `web.rs`; `scope/check/db/context` helpers; snapshot/artifact/review/attempt persistence; export gates.
- `document_model.rs` (366): shared `PrismDocument v1`, revision-scoped block IDs (separate from canonical), PDF/slide/sheet/MD-range/URL locations, normalization preserves text/tables/lists/fences/anchors/frontmatter, no generation model.
- `native_ingest.rs` (262): experimental Rust extractor behind `ingest-rust` feature.
- `formatter.rs`: deterministic local formatting (used by `models::format` — never external).
- `note_io.rs` (68): 50 MiB cap, revision guard, streamed-save interface for >1 MiB.

### 6.10 `structure/*` (2,323 lines)

- `mod.rs` (1,282): deterministic block parser, outline builder, format entry, split planner and validation. Frontmatter is split off before parsing; block IDs are `b0…bN`; limits are 5,000 blocks by default and 20,000 maximum. Split modes are `auto`, `headings`, `paragraph`, `topics`; section text is rendered from the original blocks, so the planner can never inject text.
- `format.rs`: safe normalization only (LF, heading syntax/spacing, one H1 matching the title, extra H1 → H2, trailing whitespace, excess blank lines). Fences, tables, lists, links, frontmatter and paragraph breaks are preserved; lines are never joined.
- `model.rs`: optional short-lived `llama-cli` worker for `topics` when no usable outline exists. Resolves paths from `resources/` or `PRISM_STRUCTURE_MODEL` / `PRISM_STRUCTURE_LLAMA`, verifies SHA-256 against `resources/models/manifest.json` (cached by file size), prompts with block summaries in ≤80-block windows (4-block overlap), enforces a 2,048 MB RSS budget and 120 s timeout on all platforms (Windows job object), parses JSON boundaries only, and maps failures to `MODEL_UNAVAILABLE`, `INVALID_OUTPUT`, `TIMEOUT` and `LIMIT`.
- `docs/IPC_CONTRACT.md` is the authoritative payload reference; `services/structure.ts` mirrors it and maps error prefixes to actionable UI codes.

### 6.11 `knowledge/research/*` (2,451 lines) + `research.rs`

- `mod.rs` (391): session lifecycle, command surface, persistence under `.prism/research/sessions/<uuid>.json`, monotonic phase advance (saved before emit), cancellation via the job state, and `research_add_sources` / `research_add_url` / `research_preview` delegating to the study library and source cache.
- `discover.rs` (694): request validation, heuristic/model query planning (≤5 queries), bounded search, page reads, de-duplication, relevance scoring (`0.55 lexical + 0.15 domain + 0.10 freshness + 0.20 graph proximity`), `why` copy and a 12-candidate cap.
- `fetch.rs` (373): hardened HTML fetch and readable-text extraction; 2 MiB/240k-character caps, redirect policy, global-IP checks, and tag stripping.
- `dedupe.rs`: URL normalization (host casing, fragments, tracking params, trailing slash) plus title+domain and content-hash identity, including existing notebook sources.
- `notes.rs` (505): promotes selected sources to ordinary Markdown notes under `Researched Sources/<batch>/` (≤100, 80-character folder/file limits, collision-suffixed folder names, self-write masked).
- `store.rs` and `providers.rs`: content-addressed `.prism/research/cache` / `sources` pairs (`prism-html-v1`, hash verified on read) and the DuckDuckGo provider that reuses the privacy-gated `web_search`.
- `research.rs` (`src-tauri/src/research.rs`): vault-generation-scoped PDF asset handles, bounded binary reads (1 MiB), range responses, document/attachment resolution, and revision-checked annotation sidecars under `.prism/annotations/`.

---

## 7. Knowledge Runtime v2 (core differentiator)

Source: `docs/v2-runtime.md`, `knowledge/mod.rs` (740), `schema.rs` (246), `search.rs` (534), `retrieval.rs` (968), `agent.rs` (2,155), `jobs.rs` (335), `models.rs` (817), `operations.rs` (1,443), `documents.rs` (3,128), `gateway.rs` (234), `blocks.rs` (155), `note_io.rs` (68), `research/` (2,451).

### 7.1 Storage & identity (`schema.rs:48-79`, `mod.rs:85-366`)

- Versioned additive schema, `PRAGMA user_version` 0→4; unknown future rejected; pre-migration SQLite backup API captures WAL-consistent `prism_vault.db.before-runtime-*.db`; schema+version commit together; failure rolls back (tested: `migration_is_additive_and_repeatable`, `failed_schema_rolls_back`, WAL-backup tests).
- Tables: `knowledge_vaults(id,root,revision)`, `knowledge_notes(id,vault,path,title,hash,revision,deleted,empty_fts_rowid)`, `knowledge_blocks(id,note,anchor,text,kind,heading_path,hash,ordinal,lines,source_id/page/bbox,fts_rowid,deleted)`, `knowledge_fts (FTS5 unicode61)`, `knowledge_edges(source,source_block,target_ref,target_anchor,line)`, `knowledge_embedding_provenance(path,kind,hash,model)`, `knowledge_chunk_blocks`, `knowledge_jobs`, `knowledge_events(sequence,vault,kind,entity)`, plus v2 `knowledge_operations`, v3 document tables (see §9).
- Vault identity: canonical root path; `activate` canonicalizes, creates/fetches vault ID, new `generation` UUID per activation, recovers ops/batches, clears embeddings/approvals.
- Note identity: stable UUID; legacy path compat; explicit app moves retain; external moves via paired FS events or unique exact-content match; ambiguous → new ID. No IDs in Markdown.
- Block identity: separate from embedding chunks; explicit `^anchors` + unique unchanged text retain; unanchored edit retains only when bracketed by exactly one unchanged neighbor pair of same kind/heading; removed → tombstones; unchanged text + FTS rows reused; source/page/bbox nullable until ingestion.
- Embedding provenance: legacy rows preserved but not reused without matching input+model signature (`revision + tokenization`); inference chunks map to canonical blocks separately.

### 7.2 Lexical / semantic / hybrid (`search.rs`)

- `search_knowledge({text,mode,folder,tag,offset,limit})`: lexical/semantic/hybrid. Candidate window 1,000 notes; pages ≤100. Folder = absolute dir prefix; tag = exact. Responses: note/block IDs, snippets (`snippet(fts,36)`), component scores, `degraded`, `nextOffset`.
- Lexical: FTS5/BM25 (`bm25(fts,0,0,3,1)`), best block/note (`row_number() PARTITION BY note`), `fts_query` quotes+`AND`s 32 tokens (escapes `OR`, `x:y`).
- Hybrid: RRF `k=60` (`1/(60+rank)` per list, dedup, deterministic `noteId` tie-break). Semantic never downloads/models — unloaded → explicit lexical fallback message.
- `get_relations({noteId,kinds,offset,limit})`: explicit wiki/block edges, tags, folders; incoming derived from outgoing; semantic on-demand for explicit note (requires loaded model); ambiguous titles → `unresolved:`; block anchors only when unique live.
- `graph`/`backlinks` projections preserve legacy shapes; mention suggestions stay separate from explicit links.

### 7.3 Retrieval Planner Phase 2a (`retrieval.rs:315-807`)

Every AI request can go through: active note → explicit edges → backlinks → tags → semantic neighbors → graph-aware rerank → budget pack.

Ranking: `RRF(k=60) + 0.30 explicit + 0.20 graph proximity (1-hop explicit|backlink) + 0.15 tagOverlap + 0.10 folderSibling + 0.05 semantic-neighbor` (deterministic `noteId` tie-break). Explicit outranks pure semantic by design (tested).

- Union set: fused + explicit + backlink + semantic neighbors (active `find_related` top 20) + tag neighbors (shared tags, vault-isolated).
- Block detail: prefer lexical hit `blockId`, else first block; empty notes still citable (empty text).
- Citations: `path#^anchor` or `path#blockId`, heading path, snippet (240 chars), `scores{lexical,semantic,rrf,explicit,graphProximity,tagOverlap,folderSibling,finalScore}`.
- Packing (`pack_context`): default 12k chars (clamp 1k–100k), active note first when header fits (body cap 4k Unicode scalars), `---` separators, exact char accounting incl. headers/markers, Unicode-safe `truncate_chars`. `contextCitations` (packed sources) vs `citations` (paged results). Offset/limit (≤100) paginate blocks after packing.
- Read-only, no agent writes, no network, vault-scoped, degraded lexical-only when embeddings unloaded. Validated by `explicit_outranks_high_semantic`, `vault_isolation`, `context_budget_truncates`, Unicode packing tests.

### 7.4 Agent Tool Bus Phase 2b (`agent.rs`)

Flow: `Model → agent_call_tool → Permission → Rust op → Version snapshot → FS/SQLite → Reindex`. No direct FS from model; every request validated in Rust, vault `Scope` bound.

- Read (auto-approved): `read_note{noteId}`, `read_block{blockId}`, `search_vault{query,mode,folder,tag}`, `get_related_notes{noteId,kinds}`, `get_backlinks{noteId}`.
- Write (approval preview, 10 min expiry, generation-bound): `edit_note{noteId,operations[]}`, `create_note{path,content}`, `rename_note{noteId,newPath}`, `delete_note{noteId}`, `create_folder`, `move_folder`, `add/remove_tag`, `add_wikilink{noteId,target,blockId?}`, `format_note{noteId}`. Preview = diff/rename diff; no Markdown write during preview.
- `edit_note` patches: `replaceBlock/insertAfter/Before/deleteBlock/addTag/removeTag/addWikilink/append/replaceAll` (2 MiB limit, ≤32 ops, frontmatter preserved, block-ID validated, anchor honored).
- Permissions: `PendingEdit {vault_id+generation+600s}`; apply rejects on mismatch/expiry; `knowledge-event: agent_approval_required/applied`.
- Safety: traversal rejected, self-write masked, 2 MiB caps, vault-contained depth, dup coalesce, symlink reject, shared mutation coordinator (app writes/moves/deletes/linker/watcher/exports/ingest batch hold it; external editors independent).
- Journal (`operations.rs`, schema v2): transactional migration + backup; payloads carry before/after, paths/IDs/states/errors, vault-scoped; manifests bounded 64 MiB/10k entries; FS + SQLite reconciliation separate; displaced files staged as `.prism-recovery-*` siblings (retained, not auto-purged); exclusive moves + no-clobber; external races → `recovery_required` (no exclusive claim).
- Undo: `agent_list_operations` (latest 100), `agent_undo_operation` (post-image/identity/manifest/collision checks), `agent_undo_last` compat (history-only rejected). Success returns `operationId + undoAvailable`. Restart reconciles without replay; ambiguous preserves recovery; `agent_recheck_operation` retries metadata only. Prefixes: `CONFLICT:/PERSISTENCE:/RECOVERY_REQUIRED:`.
- Frontend: stale approvals discarded + **Generate fresh preview**; undo controls from journal after restart, vanish after success; recovery entries expose **Recheck recovery**. Manual JSON + model-driven loop both supported.

### 7.5 Jobs & approvals (`jobs.rs`, `models.rs`, `gateway.rs`)

- Scheduler: 256 active cap, separate foreground (≥50) / background slots, atomic `claim` with priority + dependency (`json_each`) + failure propagation, cooperative `checkpoint` between units, `yield_background`, progress, `recover` (interrupted → resumable for INDEX/EMBED, else retry message), dedup (`vault,dedup` unique while queued/running/waiting).
- Approvals: 10 min expiry, generation-invalidated, vault-change-invalidated, `approval_required` events, UI polling + event listen, `waiting_for_approval` state.

### 7.6 Service contracts (camelCase)

`knowledge_snapshot → {scope{generation,vaultId,root}, revision, sequence}`; `get_knowledge_blocks(noteId|path, offset, limit≤100)`; `search_knowledge`; `get_relations`; `plan_retrieval/get_context`; legacy graph/backlink projections; `list/cancel_knowledge_job`; `execute_model({task,messages})` (unsupported capability errors, never silent substitution); `list/resolve_approval`. Consumers recover via fresh snapshot.

---

## 8. AI, providers and privacy

### 8.1 Provider registry (`services/apiProviders.ts`)

27 entries alphabetically: AgentRouter, Anthropic (native `messages` path), BazaarLink, Cerebras, Cloudflare Workers AI (`{account_id}` token), Cohere, DeepSeek, Fireworks, Google Gemini (OpenAI-compat + lowercase model), Groq, Hugging Face, LM Studio (local, key optional), Meta Llama, MiniMax, Mistral (UUID pattern), NVIDIA NIM, Ollama (local), OmniRoute local gateway (`http://localhost:20128/v1`, `auto`), OpenAI, OpenRouter, Perplexity, Pollinations (keyless), Qwen, Scaleway, SiliconFlow, Together, xAI.

Each drives Settings UI: base-URL autofill (+ lock when `canEditBaseUrl=false`), key placeholder/format + soft warning (`isValidKeyForProvider`), free-tier/requirement note, extra fields (Cloudflare). Reference aligned to OmniRoute `PROVIDER_REFERENCE.md` 2026-07-28.

### 8.2 Dispatch (`knowledge/models.rs`, `services/apiService.ts`, `apiProviders.ts`)

- `execute_model({task: CHAT|SUMMARIZE|TAG|FORMAT|CLASSIFY|LINK_SUGGEST|AI_SCAN, messages})` runs in `jobs::run MODEL` (priority 80), `spawn_blocking`.
- Route: explicit `provider_id` → `models.providers` (must have `generation` capability) else `models.routes[task]` → provider else `omniRoute`. Missing route → error, never substitution.
- Validation: roles ∈ `system|user|assistant`, URL `http|https` no userinfo, non-empty base+model, Anthropic vs OpenAI-compat payload (`max_tokens 4096`, temperature passthrough, Google lowercases model).
- Loopback is NOT proof of local — BYO endpoints still get external checks.
- `authorize(destination, task, payload)`: StrictLocal denies external; Hybrid allows explicitly routed cloud task; CloudAllowed allows configured; else Ask (blocking approval loop, 100 ms poll, StrictLocal/vault-change/timeout aborts). EXTRACT approval text notes subprocess egress uninspectable.
- Transport: shared `reqwest` Rustls client (redirect `none`, 180 s timeout), Bearer or `x-api-key` (Anthropic), streaming SSE (`text/event-stream`, 8 MiB cap, `data: [DONE]`, `finish_reason`/`message_stop` completeness, cancellation via `checkpoint`). Errors typed: `SERVICE_UNAVAILABLE/AUTHENTICATION/MODEL_OR_ENDPOINT_MISSING/PROVIDER_ERROR`. Rust bypasses WebView2 network quirks.
- `model_service_status(task)`: content-free readiness (`ready|authentication|configuration|unavailable|manual`), `ollama serve` / `omniroute` hints for local, never installs/starts.

### 8.3 Privacy modes (default `AskBeforeCloud`)

- `StrictLocal`: rejects external. `AskBeforeCloud` (default, incl. upgrades): every external needs consent. `Hybrid`: explicitly routed cloud tasks allowed, rest need consent. `CloudAllowed`: configured externals allowed.
- Secrets in keyring, refs in settings atomically (`config.rs:261-300`). Idle unload 300 s, only without leases. Built-in embeddings + deterministic formatting stay local; no generation/rerank/classify weights bundled.

---

## 9. Ingestion and structured documents (Phase 3)

Backend: `knowledge/documents.rs` (3,128), `document_model.rs` (366), `native_ingest.rs` (262), `engine` ingest; frontend: `IngestModal.tsx`, `DocumentImports.tsx`, `ReviewWindow.tsx`, `services/documents.ts`, `ingestionStore.ts`.

Pipeline: **source → staged extraction → `PrismDocument v1` → persisted review → journaled Markdown publication**.

- `document_model.rs`: revision-scoped block IDs (≠ canonical), PDF pages/slides/sheets/MD ranges/URLs retained when supplied else absent+warning; normalization preserves text/tables/lists/fences/anchors/frontmatter; no generation model.
- Schema v3 (transactional + backup): `knowledge_documents`, `document_revisions (revision,vault,doc,source_hash,settings,runtime,artifact,hash,bytes,pinned,last_used)`, `document_imports`, `document_outputs (vault,doc,output_key→note_id,path,revision,fingerprint,physical)`, `document_block_sources`, `document_import_batches`. No Markdown/history migration.
- Revisions in `.prism/documents/revisions`; reuse verifies hashes/schema/normalization/fingerprint/settings/extractor identity; saved URL snapshots explicitly selected; refresh always re-extracts via privacy auth; disposable LRU 2 GiB; review/recovery pinned; optional originals content-addressed in `.prism/documents/sources` (outside mutation payloads); logs in `.prism/documents/logs` (legacy untouched).
- Workers get staging destinations; native work/data + legacy Python copy under staging; desktop parses only final top-level Markdown; local snapshots verified before subprocess consent; Python fallback separately authorized; StrictLocal blocks uncontrollable-egress subprocesses (no new offline default claimed).
- Commands: `prepare/list/get_preview/update/commit/recover_document_import`, `list_note_document_sources/get/open_document_source`. Legacy extractor keeps args/progress shape but returns staged-review, never direct publish. Review pages ≤100 outputs, 8k chars/excerpt, pageable; default 1 note, H2 split when selected; excludable sections (intro parent retained); settings change invalidates confirmation; restart/vault-switch needs refreshed preview.
- Publication: complete batch journal first (selected outputs + recovery, all destinations checked, 64 MiB/10k limits); per-file mutation coordinator + atomic publish/reconcile; reimport refuses edited/moved/deleted/replaced/unrelated; omitted outputs stay; canonical IDs via reconcile rules; source mappings retain excerpt, mark later block edits. `document-import-progress` events (`verifying`, `publishing`, `done`, `error` with per-output and per-batch counters) drive the UI; the command result is authoritative and emission failures never roll back a successful import.
- Resume from Jobs; confirmed imports get operation undo; batch records survive restart; interrupted reconcile without replay; explicit **Roll back interrupted import** validates full state before reversing; FS vs SQLite deliberately separate recoverable steps.
- Editor **Sources** button opens excerpts/details/locations; originals hash-verified; saved web revisions reusable without fetch or refreshed with approval; dialogs use theme tokens + modal keyboard behavior.

---

## 10. Notebook and Study (native)

Backend `study/*` (5 files), `db/chat.rs`; frontend `study/*` + `services/study.ts` + `services/chatLibrary.tsx`.

- One Prism-native notebook: library + Sources/Chat/Studio + study materials from selected vault notes. No Python gateway.
- Collections/snapshots/artifacts model (`study.ts:18-23`): snapshot freezes sources+context+excerpts; artifact `{kind,title,version,parent,snapshot,body}`; reviews (`cardId,interval,due`) + attempts (`score,total,created`).
- Tools: tables, quiz, flashcards, podcast, mind map (+ legacy `slides` compat). Generation via vault-scoped `study_request` with streaming deltas/phases; activity ledger per vault.
- Discover (`ResearchPanel`) scans the web for source candidates and can add them to the open notebook or write them as vault notes; the notebook library is the Liquid Gloss coverflow/fan described in §5.6.
- Chat library unified: Co-Pilot direct + Notebook linked (`origin`); vault-scoped; `create/list/rename/delete`, `get/append/replace_transcript`, `unlink_notebook_session`. Old Open Notebook links keep rows, adopt stored messages.
- Export: only podcast `.mp3` (Rust copy) fully exports; other formats report missing runtime (honest degradation).

---

## 11. Linking, graph and topics flows

- **Capture:** new note/folder (5-level guard), ingest review publish, H1 sync on startup.
- **Find:** hybrid search (FTS + HNSW + RRF), folder/tag filters, 1k window, 100/page, degraded banner when embeddings unloaded.
- **Connect:** auto-link on save (Aho-Corasick), manual `[[title|alias]]` + `[[#^anchor]]`, LinkHub approve/deny (denied persists per `kind/target/matched_text`, stale pruned), backlinks with line ranges, topics via `@tag`, graph 2D/3D from SQLite.
- **Ask:** planner context (active + explicit + backlinks + tags + semantic, 12k budget) → provider → citations (≤6 chips) + degraded flag + chat library save.
- **Save:** atomic write + sync + tags + graph + debounced embeddings (4 s) + version delta (explicit/idle, not per-autosave) + undo journal for agent writes.

---

## 12. Settings, theming and persistence

- Source of truth: `~/.prism/settings.json` (Rust). `localStorage` only legacy migration + lightweight caches (`prism_order_<vault>`, panel widths, collapsed, graph mode, LinkHub prefs). `deepMergeSettings` prevents undefined on old configs.
- Appearance: `industrial|glass|gloss` × `dark|light` → `theme-*` + `mode-*` classes; CSS tokens swap instantly; accent ramp + hover glow + graph color; background pattern/environment (incl. solar-system/stars/clouds viewport canvas); custom window icon (`appIcon` data-URL, light-mode grey swap). Industrial is the default; `glassEngine: stable` is the default for Gloss and `optical` opts into the titlebar pilot.
- Material surfaces: components declare a semantic layer (`panel|chrome|popover`) through `MaterialSurface`; themes own fill, border, highlight, shadow, radius, blur and saturation via `--material-*`. Gloss shell/panel opacity is clamped to a readable floor, light/dark glass and gloss tokens are aligned, and blur is centralized for WebView2 stability. `LiquidGlass` is a compatibility alias and `liquid-gloss-surface` remains for layout/back-compat.
- Motion/accessibility: `useDialogFocus` traps Tab/Shift+Tab and restores trigger focus in page-sized modals (Settings, unsaved guard, icon preview); CSS and `usePrefersReducedMotion` honor reduced motion for the splash, 2D graph settling, and 3D auto-rotate and particles. Dialog focus defaults and guarded restoration are described in the 2026-10-23 addendum.
- Retention: `versionRetentionDays` (0=keep all) enforced at startup via `purge_expired_history`.
- Hot-apply without restart: similarity threshold + embedding batch (threads need relaunch — baked into ONNX session).

---

## 13. Cross-cutting concerns

- **Events:** `knowledge-event` (jobs/approvals/notes/moves), `vault-changed` (400 ms coalesced refresh), `document-import-progress`, ingestion progress/error, study deltas/phases, `research-phase` / `research-candidates`, `menu://`.
- **Jobs UI:** `RuntimeActivity` + `JobsButton`, latest 100, cancel, resumable INDEX/EMBED after restart (`resume_embeddings`).
- **Logging:** `appLogger` batches to `~/.prism/appLogs/YYYY-MM-DD/{actions,errors}.log` via `append_app_log`; `append_ingestion_log` keeps ingestion files; Rust `println!` diagnostics cover model cache size/load time and purge/skip reasons. `docs/LANE_WORKFLOW.md` records the frontend/backend worktree process (`scripts/lanes.sh`).
- **Updater:** `tauri-plugin-updater` + pubkey + `latest.json` endpoint (`github.com/LlamaLotz/Prism/releases`), passive Windows install; `UpdateBanner`.
- **Shortcuts/menus:** native menu + in-app `navigateWorkspace`; browser accelerators disabled natively (Windows COM) + JS fallback (macOS/WKWebView).
- **Accessibility/motion:** native modal focus containment for dialogs; `useDialogFocus` for page-sized Settings modals; alertdialog semantics for alerts and destructive confirmations; guarded focus restoration after unmount; reduced-motion handling for the splash, 2D settling, 3D graph motion and optical glass.
- **Errors:** `utils/errors.ts` (`ErrorDetails {human, raw}`), `SettingsApplyError` (saved but not fully applied), sanitized embedding errors (never leak `RelativeUrlWithoutBase`/TLS internals to UI), typed provider errors, and structure/research error prefixes mapped to actionable UI codes.
- **Splash:** WebGL liquid-glass logo sequence (settles at 1.8 s, 6 s renderer backstop) after boot work; 15 s force-dismiss; heavy UI gated on `splashVisible`.
- **Layout:** `sidebarLayout` + `ResizeHandle`, persisted widths, collapse rail, AI expand, narrow-window (<1000 px) adaptations, 6 themes/modes incl. narrow validated by Playwright.

---

## 14. Build, packaging and platform matrix

- Scripts (`package.json`): `dev` (`node scripts/dev.mjs`: stages the dev runtime and resolves a Python/Node per platform, then `tauri dev --features ingest-rust`), `web` (Vite), `build` (Tauri), `build-universal`, `build-frontend` (`tsc && vite build`), `build-ingest` (`run-python.mjs scripts/build-ingest-runtime.py`), `stage-dev-runtime`, `test-ingest` (ingest crate).
- Tauri configs: `tauri.conf.json` (1200×800, frameless transparent, `../dist`, updater, NSIS/MSI/DMG targets; resources are `../Extractor Final`, `resources/models`, `resources/bin`, `resources/licenses`), `tauri.macos.conf.json`, `tauri.ingest.conf.json`.
- ONNX: Linux links static `libonnxruntime.a`; Windows `onnxruntime.dll`, macOS `libonnxruntime.dylib`. Staging now follows the Cargo 1.100 build-script layout, macOS dylibs are staged for clean checkouts (debug beside the executable, release bundled), and Windows Python/CRT discovery no longer assumes an interactive PATH or a numeric VC folder. `ORT_LIB_LOCATION` (build) / `ORT_DYLIB_PATH` (runtime) overrides remain; helpers are `scripts/verify-onnxruntime.py`, `stage-dev-runtime.py`, `build-ingest-runtime.py`, `stage-windows-onnx.py`, `stage-macos-onnx.py`.
- Optional structure model: `resources/models/manifest.json` pins `LFM2.5-1.2B-Instruct-Q4_K_M.gguf` (730,895,168 bytes, SHA-256) with the LFM Open License v1.0; `resources/bin` holds `llama-cli`. Both payloads are **absent from the repository** (only `.gitkeep`, manifest and licenses are committed), so packaging must stage them or the feature reports `MODEL_UNAVAILABLE` and `topics` falls back.
- Vendored patches: `fastembed` intra-op cap 2 threads (fixes per-save 96% spike) + `hf-hub` relative-`Location` fix.
- CI (`.github/workflows/`): `frontend.yml` (Node 22, `npm ci`, `build-frontend`, Playwright Chromium), `ingest.yml` (macOS Intel/ARM + Windows, `cargo test/check --features pdfium,ml,browser`), `release.yml` (frontend gate → version/tag → manifest sync → packaging; no Open Notebook runtime build/download/bundle). The release `version` job rewrites `package.json`, `tauri.conf.json` and `Cargo.toml` from the tag, so packaged labels are correct even though the committed tree is stale.
- Validation gates (`docs/v2-runtime.md`): `cargo test --manifest-path src-tauri/Cargo.toml --lib`, ignored `hundred_thousand_blocks`, `npx tsc --noEmit`, `npx playwright test`. Phase 2 acceptance + Phase 1 release/packaging separate; no native release enablement/model weights/Notebook packaging/PrismWeb in Phase 3.

---

## 15. Testing

- **Rust:** units in `knowledge/mod` (identity reorder/bounded edit, dup retarget, FTS reuse, parallel writers), `schema` (additive/repeatable, rollback, WAL backup, v1/v2 upgrades), `search` (FTS escape, RRF agreement, vault isolation, block edges, 100k ignored), `retrieval` (isolation/folders, boosts, explicit>semantic, budget/Unicode packing), `jobs` (priority/foreground/background, deps, cancel/recover), `models` (privacy matrix), `config` (round-trip camelCase, keyring, unwritable-dir safety, engine default, appearance compat), `indexer` (empty folders, hidden/sidecar), `embeddings` (cosine, blocks, memo, caps), `structure` (block/outline, safe formatting, split coverage, model validation/limits), `research` (URL identity, de-dupe, ranking, request validation, notes promotion).
- **Frontend (Playwright):** **27 spec files / 243 tests** (`npx playwright test --list`, 2026-12-07). `tests/notebook/` holds 22 specs: `app`, `runtime`, `vault-workflows`, `documents`, `study`, `library`, `library-actions`, `editor-properties`, `editor-research`, `annotation-draft`, `note-graph-workspace`, `large-text`, `sidebar-layout`, `theming`, `accent-updates`, `contrast`, `prompt-model`, `ui-enhancements`, `agent-durability`, `graph-drag`, `structure`, `research`; `tests/settings/` covers settings persistence, contrast and editor preferences; `tests/ingest/` covers ingestion contracts; `tests/glass/` covers optical fallback. Harnesses: `app-harness`, `runtime-harness`, `study-harness`, `graph-harness`, plus `settings/harness` and `ingest/harness`. `playwright.config.ts`: base `127.0.0.1:5178`, Vite web server, 30 s timeout, `global-setup.ts`.
- **Frontend validation:** `npx tsc --noEmit` clean at `2d34268`; structure + research + optical glass **19 passed** in 43.6 s with 2 workers on 2026-12-07 (Linux). The last recorded full-suite run is 222 passed on 2026-10-23; it was not repeated for this update. The full suite rewrites tracked screenshots under `output/playwright/`; restore them before committing unless the visual change is intentional.
- **Ingest:** `cargo test --locked --manifest-path src-tauri/src/ingest/Cargo.toml`, fixtures/baseline/benchmark scripts.
- Gaps noted: manifests stale in the source tree (release syncs them, no CI check), the structure model payload is not exercised by CI, research web tests use mocked candidates, optical glass is not visually exercised headlessly, no PrismWeb contract tests in Phase 3, 100k test ignored by default.

---

## 16. Data, security and privacy analysis

- **Local-first:** vault files + `~/.prism/settings.json` + app-data `prism_vault.db` + `.prism/documents/` + `.prism/research/` + `.prism/annotations/` + `~/.prism/appLogs/` + cache `fastembed` (+ legacy `~/.prism/models`). No account, no telemetry noted.
- **Containment:** `validate_path` (canonical ancestor + `..` reject + vault-root prefix), `validate_vault_relative_path` (relative only, no `.:..:NUL`, 5-level depth), symlink reject (agent), `resolve_active`/`eligible` vault-ID scoping, `Path::starts_with(root)` defense-in-depth, `record_path_change` in same tx as mutation (no new-path/old-revision snapshots). Research paths pass `operations::validate`, and research note folders accept a single safe segment (letters, numbers, space, `-`, `_`, `.`; no `..`).
- **Secrets:** keyring only, refs in JSON, verification read-back, empty-key preserves ref, failure preserves file, no key in logs (sanitized errors, hashed payloads).
- **Privacy:** default Ask, StrictLocal hard block (incl. subprocess with uncontrollable egress), Hybrid explicit-route allow, CloudAllowed configured allow; loopback treated external; approvals 10 min, generation/vault-bound, payload-hash logged not content; retrieval local/offline, gating at dispatch. Research web access is a permission-gated `web_search` per query; the local structure model is offline and spawned only by explicit `topics` planning.
- **Safety:** 2 MiB agent op cap, 32 ops, 50 MiB note cap, 200 KB embed skip, 8 MiB provider response cap, 4 MiB ingestion pipe cap, 256-job cap, 100-job list, 100-block review pages, traversal/depth/empty/folder guards, atomic writes + recovery siblings (never auto-purged), no-clobber + exclusive moves, external races stay `recovery_required`. Research fetch caps responses at 2 MiB / 240k characters, rejects non-global IPs and URL credentials, and bounds redirects; research notes cap at 100 per batch and 80-character folder/file names; the structure worker is capped at 2,048 MB RSS and 120 s and verifies the model hash.
- **Backup:** pre-migration SQLite backup API (WAL-inclusive), `before-runtime-*.db`, additive migrations, unknown-future reject, Markdown never rewritten by migration.

---

## 17. Strengths, risks and tech debt

### Strengths

- True local-first with file-canonical + index-derived separation; honest degraded modes (lexical fallback, export limits, empty semantic panels).
- Vault-scoped deterministic retrieval (RRF + explicit boosts) with full score breakdown + citations — auditable AI context.
- Approval-gated agent writes + journaled undo + recovery siblings — rare rigor for a note app.
- Bounded concurrency everywhere (index pool 4, serial ONNX, single sweeper, 256 jobs, caps) — large-vault aware.
- Comprehensive Rust unit coverage + harness-driven Playwright; additive migrations with WAL backups.

### Risks / debt (load-bearing)

1. **Version drift:** tags (`v1.1.57`) vs committed manifests (`1.0.0`/`0.1.0`). `release.yml` now rewrites all three manifests from the tag during packaging, but the source tree still mislabels itself and nothing fails when it drifts. Fix: add a CI check or derive versions from `git describe`, and commit the bumped manifests.
2. **Legacy resource and dev-path leak:** `tauri.conf.json` still bundles `../Extractor Final`, and the default `ingestionScript` in `defaultSettings.ts:10` and `config.rs:222` still contains `/Users/Shiver/Documents/Prism/...`. Decide whether the legacy extractor is supported, and replace the default with a packaged/resolved path.
3. **Tracked visual artifacts:** the full Playwright suite rewrites the tracked `output/playwright/*.png` screenshots. Restore them before committing unless the visual delta is intentional; otherwise documentation or release commits can pick up machine-specific rendering noise.
4. **Dual embedding caches:** `AppState.embeddings` vs `KnowledgeRuntime.embeddings` with fallback logic; divergence risk because search uses the legacy cache. Unify on the runtime cache.
5. **Legacy tables dual-write:** `notes/links/backlinks` + `knowledge_*` both maintained (watcher, `write_file`, renames). Ghost risk if one path is missed; consider a single source plus views.
6. **ONNX platform fragility:** dynamic dylib/dll on macOS/Windows, static on Linux, platform staging scripts and vendored patches to maintain. The recent staging fixes reduce friction, but `verify-onnxruntime.py` and the ingest contracts are still not all wired into `release.yml`.
7. **Provider sprawl (27):** best-effort URLs/keys will rot. Add a contract test for base-URL shape and key-prefix docs, or split the registry per release channel.
8. **Optional model supply chain:** the structure feature depends on a 730 MB GGUF plus `llama-cli` binaries that are deliberately not committed. The manifest pins the hash, but nothing in CI verifies the packaged payload, its license files, or its behaviour on a clean install.
9. **Research storage growth:** `.prism/research/cache`, `sources` and `sessions` are content-addressed and append-only. Document revisions have a 2 GiB LRU; research has no equivalent retention or eviction policy, so long-running Discover use will grow the vault-side directory.
10. **Monoliths:** `Editor.tsx` (3,519), `knowledge/documents.rs` (3,128), `lib.rs` (2,672), `SettingsPage.tsx` (2,227) and `agent.rs` (2,155) are large enough that review and test isolation suffer. The editor and documents modules are the best candidates for extraction.
11. **Research breadth:** Discover has one search provider (DuckDuckGo HTML) and a deliberately unavailable Deep Research mode. The alternative is an honest stub, but the feature ceiling is low until providers and multi-step reading ship.
12. **Beta glass dependency:** `@glass-sdk/liquid-glass` is 0.0.2 and only covers the titlebar. Keep it behind the wrapper, and do not expand to panels without real WKWebView/WebView2 measurements.

---

## 18. Roadmap suggestions (consistent with `PRODUCT_SCOPE.md`)

- Fix §17.1–17.3 first (manifest CI sync, dev-path/resource cleanup, screenshot commit discipline) — zero user value but release-blocking.
- Ship the structure model only with a staged, hash-verified payload and a documented offline behaviour; otherwise leave `topics` as a deterministic fallback.
- Add a retention/eviction policy for `.prism/research` and surface cache size in settings.
- Unify the embedding cache + deprecate legacy `notes/links` writes behind a projection (preserve compat shapes).
- Wire `verify-onnxruntime.py` + ingest contracts into `release.yml` gates; un-ignore the 100k-block test nightly.
- Retrieval: expose `offset/limit` pagination in the UI (backend supports it), add folder/tag filter chips to the planner request.
- Research R2: additional providers, multi-page reading, and an explicit egress budget; keep Deep Research unavailable until it is real.
- Measure optical glass on macOS WKWebView and Windows WebView2, then decide whether panels follow the titlebar.
- Study: restore non-MP3 export via native Rust (no Python) or remove the UI entry — the honest error is correct but incomplete.
- Docs: add `docs/SECURITY.md` (threat model: vault containment, approval lifecycle, recovery semantics, research egress) + `docs/RELEASE.md` (tag→manifest sync, model/payload staging, platform matrix, validation gates).

---

## Appendix A — Key files

| Area | File |
|---|---|
| Product | `PRODUCT_SCOPE.md:1`, `README.md:1`, `docs/v2-runtime.md:1` |
| App orchestration | `src/App.tsx` |
| Editor | `src/components/Editor.tsx`, `components/editor/PdfReader.tsx`, `components/editor/PdfWorkspace.tsx`, `components/editor/FormatPreviewDialog.tsx`, `components/editor/SplitPreviewDialog.tsx`, `LinkHub.tsx`, `VersionHistoryRuler.tsx` |
| Structure | `src-tauri/src/structure/mod.rs`, `structure/format.rs`, `structure/model.rs`, `src/services/structure.ts`, `docs/IPC_CONTRACT.md` |
| Research | `src-tauri/src/knowledge/research/{mod,discover,fetch,dedupe,notes,store,providers}.rs`, `src-tauri/src/research.rs`, `src/components/research/ResearchPanel.tsx`, `src/services/researchRuntime.ts` |
| Graph/Topics | `GraphViewContainer.tsx`, `GraphView.tsx`, `GraphView3D.tsx`, `TopicsView.tsx`, `services/graphFocus.ts`, `services/folderGraph.ts` |
| AI | `AISidebar.tsx`, `services/apiProviders.ts`, `services/apiService.ts`, `services/knowledge.ts`, `services/agentRunner.ts` |
| Notebook/Study | `components/study/StudyWorkspace.tsx`, `components/study/NotebookLibrary.tsx`, `services/study.ts`, `src-tauri/src/study/mod.rs` |
| Settings | `components/SettingsPage.tsx`, `src/defaultSettings.ts`, `src/types/index.ts`, `src/services/settingsMigration.ts` |
| Glass | `components/glass/*`, `components/TitleBar.tsx`, `docs/GLASS_PILOT.md`, `docs/GLASS_OPTICAL.md`, `tests/glass/optical-fallback.spec.ts` |
| UI/chrome | `components/DialogProvider.tsx`, `components/MaterialSurface.tsx`, `components/SplashScreen.tsx`, `utils/useDialogFocus.ts`, `utils/usePrefersReducedMotion.ts`, `components/TitleBar.tsx` |
| IPC types | `src/types/index.ts`, `docs/IPC_CONTRACT.md` |
| Rust entry | `src-tauri/src/lib.rs`, `main.rs`, `menu.rs`, `watcher.rs`, `config.rs`, `db.rs` |
| Runtime | `knowledge/mod.rs`, `schema.rs`, `search.rs`, `retrieval.rs`, `agent.rs`, `jobs.rs`, `models.rs`, `operations.rs`, `documents.rs`, `gateway.rs`, `blocks.rs`, `note_io.rs` |
| Engine | `engine/indexer.rs`, `engine/embeddings.rs`, `engine/formatter.rs`, `linker/mod.rs` |
| Build/test | `package.json`, `vite.config.ts`, `tauri.conf.json`, `Cargo.toml`, `playwright.config.ts`, `release.yml`, `scripts/lanes.sh` |

## Appendix B — Command inventory (abridged)

`index_vault`, `index_note`, `get_graph`, `get_backlinks_for_note`, `get_incoming_backlinks`, `get_topic_groups`, `read_note_chunk`, `begin/append/finish/cancel_note_save`, `read/write/create/rename/delete_file`, `create/delete/rename_folder`, `select_file(s)/folder/ingest_folder`, `record_note_version`, `reconstruct_note_version`, `get_note_history`, `get_all_reconstructed_versions`, `purge_expired_history`, `knowledge_snapshot`, `get_knowledge_blocks`, `search_knowledge`, `get_relations`, `plan_retrieval`/`get_context`, `list/cancel_knowledge_job`, `execute_model`, `cancel_model_request_command`, `prepare_ai_enhancement`, `model_service_status`, `list/resolve_approval`, `agent_list_tools/call_tool/list_pending/resolve_pending/list_operations/undo_operation/undo_last/recheck_operation`, `prepare_document_import`, `prepare_document_batch`, `commit_document_batch`, `list/get_preview/update/commit/recover_document_import`, `list_note_document_sources/get/open_document_source`, `get_structure_model_status`, `inspect_note_structure`, `preview_note_format`, `plan_note_split`, `research_start/cancel/get/add_sources/create_notes/add_url/preview`, `research_asset/read/close/open_pdf/import_attachment/annotations/save_annotations`, `study_request/generate/chat/export`, chat library CRUD, `get/save_runtime_config`, `relaunch_app`, `web_search`, `append_app_log`, `append_ingestion_log`, extractor install/environment, `run_ingestion_script`, `run_builtin_extractor_async`, linker scan/diff/apply, embeddings generate/find/backfill, watcher start/stop.

## Appendix C — Glossary

- **Vault:** user-selected folder of `*.md`; canonical source.
- **Scope/Generation:** `vault_id + root + generation UUID`; invalidates approvals/jobs/embeddings on switch.
- **Block:** structural unit (heading/paragraph) with stable ID + optional `^anchor`; ≠ embedding chunk. Structure-layer block IDs (`b0…bN`) are scoped to one inspection/split request and are not canonical knowledge IDs.
- **RRF:** reciprocal rank fusion `1/(60+rank)`; hybrid lexical+semantic.
- **Degraded:** lexical-only when embeddings unloaded/failed.
- **PendingEdit/Approval:** 10-min, generation-bound write/cloud gate.
- **Operation/Journal:** durable write record enabling undo/recheck/recovery.
- **PrismDocument v1:** staged structured doc + revision; published only after review.
- **HNSW:** approximate nearest-neighbor graph for local vector search.
- **Discover (R1):** the research pipeline that plans queries, fetches public pages, de-duplicates and ranks candidates; it never writes a note without an explicit save action.
- **Candidate:** a de-duplicated research result with URL identity, relevance components and `why` copy; saving promotes it to `Researched Sources/<batch>/`.
- **Optical glass:** the opt-in WebGPU titlebar material; `stable` CSS remains the permanent fallback.

---

*Generated for `docs/APP_REPORT.md`. §1–18 baseline `v1.1.26`; dialog/material addendum validated at `v1.1.38` (`a61fa86`) on 2026-10-23; structure/research/optical addendum at `v1.1.57` (`2d34268`) on 2026-12-07. Re-run `git describe` + manifest sync before release.*
