# Vault Scale Notes (1M target, 10M-ready seams)

Branch: `feature/vault-scale-1m` (off `test`). This document records the
landed scale work and the Phase 0 benchmark harness/results.

## Landed

### Phase 1 — Incremental indexing and targeted refresh
- **Schema v6** (`knowledge/schema.rs`): `knowledge_notes.mtime_ns` and
  `size_bytes`, `knowledge_index_state`, materialized `knowledge_folders`,
  reverse edge index `knowledge_edges_target`, title/updated keyset indexes.
- **Metadata-only scan** (`engine/indexer.rs`): unchanged notes (matching
  `mtime_ns`/`size_bytes`) are skipped without reading content; changed/new
  notes are read once.
- **Unchanged-start fast path**: no changed/removed files skips folder rewrite,
  legacy purge scans, tag cleanup, link graph work, and note content reads.
- **Large-vault response cap**: above 5,000 notes `index_vault` returns
  `truncated/totalNotes/indexing` with no full metadata payload and suppresses
  per-note `vault-index-batch` streaming; previously indexed large vaults return
  immediately while reconciliation runs in a background `INDEX` job.
- **Targeted change refresh**: `vault-changed` patches touched notes via
  `get_notes_metadata` instead of re-running the full index; renames emit an old
  path removal.
- **Watcher scale guards**: non-blocking send, overflow → reconciliation, 5-min
  periodic metadata reconciliation, periodic-scan fallback when OS watch setup
  fails. Mention scans skip past 20,000 dictionary entries.

### Phase 2 — Paged backend + large-vault frontend mode
- Commands: `list_notes` (keyset cursor, title/updated sort, folder/tag
  filters), `list_folders` (materialized direct children + counts), `list_topics`
  (paged normalized aggregates), `resolve_notes`, `count_notes`.
- `App.tsx` switches to `largeVaultMode` when the index response is truncated:
  no vault-wide `notes` array, lookups use `resolve_notes`/`get_notes_metadata`.
- `Sidebar` renders a lazy paged tree in large mode (`list_folders` + `list_notes`)
  with **folders fetched/rendered first at every level**, seamless
  `IntersectionObserver` auto-paging on scroll (no "Load more" buttons), and
  folder reveal expansion. Progress/revision subscriptions live in Sidebar so
  indexing events don't re-render the graph panes.
- **Pinning (schema v7)**: `knowledge_pins` + `list_pins` / `set_pin`; right-click
  Pin/Unpin moves notes or folders into a Pinned section at the top of the
  sidebar. Pins follow renames/moves and are removed on delete.
- `TopicsView` uses paged topic aggregates + paged topic notes in large mode.
- `Editor`/`LinkHub` accept `pagedVault` to avoid loading the full vault
  dictionary and to stop filtering LinkHub entries against an empty all-notes
  set. Editor link navigation falls back to `resolve_notes`.

### Phase 3/4 — Search, graph, links
- **Graph bound**: full snapshot under 3,000 notes; above that a capped overview
  (≤500 nodes / ≤6,000 links: up to 200 top-connected notes + folder-diverse
  round-robin sample from random/recent pools) with
  `truncated/totalNodes/totalLinks`. Frontend displays a truncation banner; dense
  graphs hide per-node labels, use lighter 2D forces, skip 3D label/halo sprites
  and run the 3D layout with a finite cooldown instead of animating forever.
  Brain placement splits a dominant single folder domain across all lobes and
  both hemispheres.
- **Broad FTS bound**: lexical search probes the match count (capped at 20,000)
  and ranks a bounded newest-candidate set for very broad queries, setting
  `degraded`/`truncated` instead of scanning/ranking millions of matches.
- **Targeted mention rescans**: when titles/aliases change, only changed notes
  plus FTS candidate notes for added/removed terms are rescanned (capped at
  2,000 notes), replacing the old full-vault mention rescan.
- **Folder maintenance**: note create/rename/delete/move and folder
  create/rename/delete keep materialized folder rows/counts current.

### Phase 5 — Semantic tiering
- Automatic full-vault embedding backfill is skipped above 50,000 notes
  (frontend and `knowledge::jobs::resume_embeddings`).
- New `embed_scope({ folder?, tag?, limit? })` command runs an explicit,
  resumable, scope-limited `EMBED_BACKFILL` job (≤50,000 notes per run).

### Phase 0 harness

`scripts/vault-bench.py` (stdlib only): `generate`, `scan`, `sqlite-probe`.

```sh
python3 scripts/vault-bench.py scan --vault /home/shiva/mac/projects/PrismVault/BulkNotes
python3 scripts/vault-bench.py sqlite-probe --db /tmp/prism-bench/1m.db --notes 1000000 --blocks-per-note 2
```

#### Baseline measurements (2026-12-28)

| Probe | Result |
|---|---|
| Scan existing `PrismVault/BulkNotes` (100k notes, network mount) | 58.1 s, 1,720 notes/s |
| Scan local 5k fixture | 0.079 s, 63,484 notes/s |
| SQLite probe: 1M notes + 2M blocks + FTS + tags + edges | 150.8 s seed, 1.8 GB DB |
| FTS count single term / multi term | p50 25–29 ms / 35–52 ms |
| FTS `ORDER BY bm25 LIMIT 20` (very broad synthetic term, before cap) | p50 ~560–620 ms |
| Title keyset prefix page | p50 18–54 ms |
| Folder list page / tag page | ~0.1–41 ms / ~55 ms |

## Deliberately not done yet / known limits

- Vector storage still uses SQLite blobs + in-memory HNSW once the engine loads;
  an on-disk quantized ANN (mmap/int8) remains the next semantic step. The
  auto-backfill gate + scoped `embed_scope` prevent unbounded embedding/loading.
- Custom note order (`prism_order_<vault>` in localStorage) and move-up/down
  remain small-vault behavior; large-vault reorder is a no-op.
- Legacy derived index tables (`notes/links/backlinks/tags/aliases`) are still
  dual-written alongside `knowledge_*`; retiring them is a follow-up migration.
- Large-mode folder source-chooser checkboxes cover loaded notes only; physical
  1M-file migration/soak has not been run (DB-level 1M probe only).

## Known baseline test failures (pre-existing on `test`)

- `local_llm::tests::extract_runtime_zip_keeps_server_and_shared_libraries`
- `study::tests::event_vault_paths_drop_windows_verbatim_prefixes`
