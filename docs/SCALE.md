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
- Automatic full-vault embedding backfill and automatic per-save/editor
  semantic queries are enabled only for vaults up to 5,000 notes (aligned with
  `LARGE_VAULT_UI_THRESHOLD`; frontend and `knowledge::jobs::resume_embeddings`).
  Interrupted automatic EMBED jobs above the threshold are marked cancelled on
  launch instead of being resumed.
- New `embed_scope({ folder?, tag?, limit? })` command runs an explicit,
  resumable, scope-limited `EMBED_BACKFILL` job (≤50,000 notes per run) with
  strict folder prefix bounds and path validation.
- `LinkHub` exposes an explicit **Semantic** action in paged mode to embed/query
  the active note on demand.

### Phase 6 — Hot-path scale pass (schema v8)
- **Schema v8**: `knowledge_notes.folder` (direct parent, backfilled in the
  migration), `knowledge_notes_hash`, `knowledge_notes_id`,
  `knowledge_notes_folder_title`, `knowledge_notes_folder_updated`,
  `knowledge_edges_target_nocase`, `idx_tags_norm_note`, and materialized
  `knowledge_topics` (incrementally maintained by tag sync/remove/restore).
  Old `.before-runtime-*.db` backups are pruned to the latest one after a
  successful migration.
- **Save path**: `write_file` uses the bounded `dictionary_for_auto_link` gate
  backed by cached `large_vault` state (no whole-vault dictionary load on save),
  skips duplicate metadata FTS rebuilds via `upsert_note_deferred`, and returns
  `{ revision, bytes }` so `noteIO` no longer reads the note back over IPC.
  `remove`/reconcile delete FTS rows by stored rowid instead of scanning the
  unindexed `note_id` column.
- **Indexing**: `sync_in_tx` uses the `(vault_id, hash)` index for move
  inference and an indexed predicate for `document_block_sources`; readers use
  all 4 `MAX_INDEX_WORKERS`; removed paths purge legacy rows directly instead of
  scanning whole legacy tables; Phase 3 full mention scans are skipped above
  the large-vault threshold (graph edges are built in Phase 1); a bounded
  preflight walk enters paged/background mode immediately for fresh large
  vaults.
- **Paged queries**: `list_notes` supports direct-child `parentFolder` paging
  over dedicated folder indexes; `list_folders` supports bounded `query` search
  for the large-vault folder picker; `list_topics` reads `knowledge_topics`;
  `search::backlinks` uses the NOCASE edge index with forced index order;
  `get_graph` uses `knowledge_notes_id` for random pools; `study::notes_page`
  uses `knowledge_notes_title` for empty queries; `get_graph_topics` returns
  the graph topic layer in one bounded call.
- **Editor/App**: per-keystroke React updates are removed (content state
  debounced, undo/redo only updates on state change, keyword scan skipped
  without `---`); large-vault autosaves no longer re-render App; graph reloads
  are decoupled from active-note switches and debounced on link-changing saves
  or index completion; `knowledge-event` listeners ignore `job_changed` ticks.
- **Graph rendering**: resting 3D links use lightweight `THREE.Line` (thick
  cylinders only for active trace paths); link/sprited objects are excluded
  from pointer raycasting; bloom mip chains render at half resolution; idle
  3D/Brain loops and hidden/offscreen graph panes stop rendering entirely and
  wake on interaction, auto-rotate, tweens, or visual changes; 2D force layout
  no longer rebuilds on active-note changes.
- **Sidebar/Editor no-compromise**: large-mode sidebar paging uses direct-child
  queries, reconciles in place (no page clears/scroll jumps), and keeps pins
  stable; LinkHub suggestions and auto-link work in paged mode; bounded
  on-demand mention scanning (`scan_note_mentions`) finds titles/aliases
  without a full dictionary; `FolderPicker` queries folders remotely.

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

### Post-fix query measurements (46,466-note live index copy)

| Probe | Before | After |
|---|---|---|
| Direct root/folder `list_notes` | ~202 ms (2 root notes) | 0.00–0.06 ms (index `knowledge_notes_folder_title`) |
| `list_topics` (first page) | 2,026 ms | 0.01–0.03 ms (`knowledge_topics`) |
| `get_backlinks_for_note` (1 note) | 56.2 ms | 0.09 ms (`knowledge_edges_target_nocase`) |
| `study` empty-query notes page | 44.1 ms | 0.06–0.22 ms |
| Move-inference hash lookup | 32.2 ms (table scan) | indexed (`knowledge_notes_hash`) |
| `document_block_sources` reset | 7.4 ms (table scan) | indexed PK predicate |
| Random graph pool (1,000 rows) | full scan + temp sort | 1.6–2.4 ms (`knowledge_notes_id`) |
| Save metadata FTS delete | unindexed `note_id` scan | direct `rowid` lookup |

## Deliberately not done yet / known limits

- Vector storage still uses SQLite blobs + in-memory HNSW once the engine loads;
  an on-disk quantized ANN (mmap/int8) remains the next semantic step. The
  auto-backfill gate + scoped `embed_scope` prevent unbounded embedding/loading.
- Custom note order (`prism_order_<vault>` in localStorage) and move-up/down
  remain small-vault behavior; large-vault reorder is a no-op.
- Legacy derived index tables (`notes/links/backlinks/tags/aliases`) are still
  dual-written alongside `knowledge_*`; retiring them is a follow-up migration.
  Legacy mention backlinks are not rebuilt by full index above 5,000 notes
  (UI backlinks/graph use `knowledge_edges`; active-note mentions use the
  bounded on-demand scanner).
- Large-mode folder source-chooser checkboxes cover loaded notes only; physical
  1M-file migration/soak has not been run (DB-level 1M probe only).

## Known baseline test failures (pre-existing on `test`)

- `local_llm::tests::extract_runtime_zip_keeps_server_and_shared_libraries`
- `study::tests::event_vault_paths_drop_windows_verbatim_prefixes`
