# Vault Scale Notes (1M target, 10M-ready seams)

Branch: `feature/vault-scale-1m` (off `test`). Scope and phase plan live in the
implementation plan; this document records what landed and the Phase 0
benchmark harness/results.

## Landed

### Phase 1 — Incremental indexing and targeted refresh
- **Schema v6** (`knowledge/schema.rs`): `knowledge_notes.mtime_ns` and
  `size_bytes`, `knowledge_index_state`, materialized `knowledge_folders`,
  reverse edge index `knowledge_edges_target`, and title/updated keyset indexes.
- **Metadata-only scan** (`engine/indexer.rs`): `scan_markdown_files` collects
  paths + stat pairs without reading contents. Notes whose `mtime_ns`/`size_bytes`
  match the stored row are skipped entirely; changed/new notes are read once.
- **Unchanged-start fast path**: when the scan finds no changed or removed files,
  `index_vault` skips the folder rewrite, legacy purge scans, tag cleanup,
  dictionary/link work, and all note content reads.
- **Dictionary-gated link rescans**: only changed notes are rescanned unless the
  title/alias dictionary changed (then a full mention scan preserves parity).
- **Targeted change refresh**: `vault-changed` no longer triggers `fetchNotes()`
  / full `index_vault`; `App.tsx` batches touched paths and calls the new
  `get_notes_metadata(paths)` command to patch only those rows. File renames
  emit an explicit removal for the old path.
- **Watcher scale guards**: non-blocking `try_send`, overflow flag triggering
  metadata reconciliation, 5-minute periodic reconciliation, periodic-scan
  fallback if OS watch setup fails. Mention scans are skipped past 20,000
  dictionary entries; explicit `[[wikilinks]]` always stay in sync.
- **Semantic gate**: automatic full-vault embedding backfill is skipped above
  50,000 notes in both the frontend (`SEMANTIC_AUTO_BACKFILL_MAX_NOTES`) and
  `knowledge::jobs::resume_embeddings` (`auto_backfill_allowed`).

### Phase 2 backend groundwork — paged queries
`knowledge/paging.rs` + commands in `lib.rs` + TS wrappers: `list_notes`
(keyset cursor, title/updated sort, folder/tag filters), `list_folders`
(materialized direct children with note/child counts), `list_topics` (paged
normalized tag aggregates). Frontend migration to virtualized/paged rendering
is the remaining Phase 2 item.

### Phase 3/4 partial — storage and graph bounds
- DB connection defaults for large vaults: `temp_store=MEMORY`,
  `cache_size=-65536`, `mmap_size=1 GiB`, `journal_size_limit=64 MiB`; legacy
  `links(target)` index added.
- `knowledge::search::graph` keeps the complete snapshot under 3,000 notes and
  returns a bounded overview (≤2,000 nodes / ≤20,000 links, ranked by degree
  then recency) above that, with `truncated`, `totalNodes`, `totalLinks`.
  Frontend surfacing of the truncation banner is still open.

## Phase 0 harness

`scripts/vault-bench.py` (stdlib only):

```sh
python3 scripts/vault-bench.py generate --out /tmp/prism-bench/vault --notes 100000
python3 scripts/vault-bench.py scan --vault /tmp/prism-bench/vault
python3 scripts/vault-bench.py sqlite-probe --db /tmp/prism-bench/1m.db --notes 1000000 --blocks-per-note 2
```

### Baseline measurements (2026-12-28)

| Probe | Result |
|---|---|
| Scan existing `PrismVault/BulkNotes` (100k notes, network mount) | 58.1 s, 1,720 notes/s |
| Scan local 5k fixture | 0.079 s, 63,484 notes/s |
| Generate local 5k fixture (~1 KB notes) | 1.0 s |
| SQLite probe: 1M notes + 2M blocks + FTS + tags + edges | 150.8 s seed, 1.8 GB DB |
| FTS count single term / multi term | p50 25–29 ms / 35–52 ms |
| FTS `ORDER BY bm25 LIMIT 20` (very broad synthetic term) | **p50 ~560–620 ms, p95 ~700–780 ms** |
| Title keyset prefix page | p50 18–54 ms, p95 57–87 ms |
| Folder list page | p50 0.1 ms (shallow), ~41 ms (deep range) |
| Tag page | ~55 ms |
| `COUNT(*)` notes in vault | ~45–68 ms |

Key finding: broad FTS top-k is the slowest query at 1M and needs a candidate
bound/timeout + degrade path in the search layer (not yet implemented).

## Remaining work (next phases)

1. **Phase 2 frontend**: move `App.tsx` off the vault-wide `notes` array and
   `index_vault` full payload; virtualize sidebar/tree/search results over
   `list_notes`/`list_folders`; migrate custom note order to SQLite; surface
   graph truncation and topic totals.
2. **Phase 3**: bounded FTS candidate path / timeout with `truncated` metadata;
   retire legacy dual-write tables after readers migrate.
3. **Phase 4**: candidate-based mention updates for dictionary changes instead
   of an occasional full mention rescan.
4. **Phase 5**: on-disk quantized vector store + scoped/opt-in embedding queue.
5. **Phase 6**: 1M soak, migration/rollback rehearsal, Playwright perf smoke.

## Known baseline test failures (pre-existing on `test`)

- `local_llm::tests::extract_runtime_zip_keeps_server_and_shared_libraries`
  (depends on downloaded llama-server runtime archive layout)
- `study::tests::event_vault_paths_drop_windows_verbatim_prefixes`
  (Windows path expectation on Linux)
