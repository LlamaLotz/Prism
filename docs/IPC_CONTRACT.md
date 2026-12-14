# Prism IPC Contract

Single source of truth for Tauri command payloads. Owned by the backend lane.
Frontend is read-only here. Every change ships through main.

## Conventions

- Registered in `src-tauri/src/lib.rs` with `#[tauri::command]`; command names are `snake_case`.
- Args: single `request: <Type>` object unless noted. Errors: `Result<T, String>`.
- TypeScript mirrors live in `src/types/index.ts`.

## Events

Frontend listens with `listen(...)` from `@tauri-apps/api/event`. Event payloads are best-effort telemetry and are not a commit acknowledgement; command responses remain authoritative.

### document-import-progress

- Emitted by: `commit_document_import`, `commit_document_batch` (and their internal commit paths)
- Channel: `document-import-progress`
- Payload (`camelCase`):

```json
{
  "id": "import-plan-id",
  "batchId": "batch-id-or-null",
  "phase": "verifying",
  "completed": 0,
  "total": 1,
  "title": "optional note name"
}
```

- `id`: document import plan/job id.
- `batchId`: outer document batch id for `commit_document_batch` items, or `null` for a direct single import.
- `phase`:
  - `verifying`: approval and source/publication preconditions are being verified before publication.
  - `publishing`: publication is in progress.
  - `done`: the import item committed successfully.
  - `error`: the import item failed; the command result carries the authoritative error.
- `completed` / `total`: non-negative counters. For a single import, `total` is the number of planned outputs and `completed` advances as outputs are published. For a batch import item, `completed` is the 1-based item position and `total` is the number of batch items considered for commit.
- `title`: optional note/import name when known (for example the planned output name or batch item name); may be `null`.
- Emission failures must not roll back or fail an otherwise successful import. The frontend may receive duplicate or out-of-order telemetry; treat command success/failure as final.

### retrieval-trace

- Emitted by: `plan_retrieval`, `search_knowledge`, and `agent_call_tool` when the request carries a `traceId`.
- Channel: `retrieval-trace`
- Payload (`camelCase`):

```json
{
  "version": 1,
  "traceId": "client-generated-uuid",
  "seq": 0,
  "phase": "query",
  "atMs": 0,
  "level": "note",
  "queryAnchor": "/vault/book/chapter-3.md",
  "nodes": [
    {
      "id": "/vault/book/chapter-3.md",
      "kind": "note",
      "title": "Chapter 3",
      "notePath": "/vault/book/chapter-3.md",
      "page": 42,
      "headingPath": ["Chapter 3", "3.2 Membranes"],
      "score": 0.82,
      "reason": "semantic"
    }
  ],
  "edges": [
    {
      "source": "/vault/book/chapter-3.md",
      "target": "/vault/notes/osmosis.md",
      "kind": "semantic",
      "score": 0.82
    }
  ],
  "selected": ["/vault/book/chapter-3.md"],
  "counts": { "lexical": 42, "semantic": 18, "graph": 7, "pruned": 31 },
  "summary": "Matching meaning",
  "done": false,
  "error": null
}
```

- `version`: payload schema version; currently `1`.
- `traceId`: the client-generated ID echoed from the command request. Events without a `traceId` are never emitted.
- `seq`: monotonic per-trace sequence, starting at `0`. The frontend may receive duplicate or out-of-order telemetry; filter by `traceId` and use `seq` for ordering. A new request cancels the previous trace.
- `phase`: `query` | `lexical` | `semantic` | `graph` | `tool_search` | `tool_related` | `tool_read` | `rank` | `select` | `done` | `error`.
- `atMs`: milliseconds since the trace started. Informational; the frontend may replay at its own pace.
- `level`: `note` | `block` — the deepest granularity represented by this event.
- `queryAnchor`: active note path, or the synthetic query node ID. `null` when neither is available.
- `nodes`: at most 20 entries per event; `counts` carries the totals for the rest. Node IDs:
  - note: the note path (the same ID used by the graph);
  - block: `${notePath}#${blockId}`;
  - query: `query:${traceId}`;
  - external: the external URL or provider ID.
- `node.kind`: `note` | `block` | `query` | `external`.
- `node.title`: human label for the graph. Never include note text in events.
- `node.notePath`, `node.blockId`, `node.parentId`: optional location fields. `parentId` points a block node at its parent note.
- `node.page`, `node.headingPath`: optional source metadata. `headingPath` is an array of heading strings.
- `node.score`: optional retrieval score.
- `node.reason`: `lexical` | `semantic` | `explicit` | `backlink` | `tag` | `folder` | `read` | `selected` | `pruned`.
- `edges[].source` / `edges[].target`: node IDs.
- `edges[].kind`: `lexical` | `semantic` | `explicit` | `backlink` | `tag` | `folder` | `read` | `contains` | `pending-link`.
- `selected`: node IDs that survived ranking. The frontend keeps their path lit.
- `counts`: optional per-phase totals (`lexical`, `semantic`, `graph`, `pruned`, `tool`, etc.).
- `summary`: optional human-readable phase label (for the HUD).
- `done`: `true` on the final event. `error` carries a best-effort message on failure.
- A `pending-link` edge represents an `add_wikilink` suggestion. A later event marks the target `selected` on approval or `pruned` on rejection.
- Block nodes may be absent while only note-level retrieval is available; the frontend must handle note-only traces. When block indexing lands, the same event shape carries block nodes.
- Emission is best-effort. The command response remains authoritative. Emission failures must not fail retrieval, search, or a tool call.

## Commands

### example_command

- Status: draft
- Rust: `fn example_command(request: ExampleRequest) -> Result<ExampleResponse, String>`
- Request: `{ "noteId": "string", "limit": 20 }`
- Response: `{ "items": [...] } `

### get_structure_model_status

- Status: draft
- Rust: `fn get_structure_model_status(app: AppHandle) -> Result<StructureModelStatus, String>`
- Request: none (`invoke('get_structure_model_status')`)
- Response:

```json
{
  "state": "ready",
  "model": "LFM2.5-1.2B-Instruct-Q4_K_M",
  "modelPath": "/…/models/LFM2.5-1.2B-Instruct-Q4_K_M.gguf",
  "memoryLimitMb": 2048,
  "contextTokens": 8192,
  "threads": 2,
  "message": "Local structure model is ready."
}
```

- `state`: `ready` | `missing` | `invalid` | `unavailable`
- `modelPath`: `string | null`
- Never loads the model. Reports only whether the bundled model and runtime resolve and verify.
- Errors: `MODEL_UNAVAILABLE: …`, `MODEL_INVALID: …`

### inspect_note_structure

- Status: draft
- Rust: `fn inspect_note_structure(request: StructureInspectRequest) -> Result<StructureInspection, String>`
- Request:

```json
{
  "title": "Research notes",
  "content": "# Research notes\n\nIntro…\n\n## Methods\n\n…",
  "maxBlocks": 5000
}
```

- Response:

```json
{
  "title": "Research notes",
  "blocks": [
    {
      "id": "b0",
      "kind": "heading",
      "level": 2,
      "text": "## Methods",
      "startLine": 5,
      "endLine": 5
    }
  ],
  "outline": [
    {
      "id": "b0",
      "title": "Methods",
      "level": 2,
      "startBlock": "b0",
      "endBlock": "b4",
      "children": []
    }
  ],
  "splitOptions": [
    {
      "mode": "headings",
      "level": 2,
      "sections": 4,
      "label": "Heading 2 · 4 sections"
    },
    {
      "mode": "paragraph",
      "level": null,
      "sections": 6,
      "label": "Paragraph chunks · 6 sections"
    },
    {
      "mode": "semantic",
      "level": null,
      "sections": 0,
      "label": "Semantic · local embeddings"
    }
  ],
  "warnings": []
}
```

- `blocks[].kind`: `heading` | `paragraph` | `list` | `table` | `code` | `quote` | `media` | `text`
- `outline[].children` recursive; `startBlock`/`endBlock` are inclusive block IDs.
- `maxBlocks` clamps to `1..=20000`; exceeding it returns `LIMIT: …`.
- Deterministic; never calls the model or embeddings. The `semantic` option is advertised unconditionally; its section count is only known when `plan_note_split` runs.
- Errors: `LIMIT: …`, `INVALID_INPUT: …`

### preview_note_format

- Status: draft
- Rust: `async fn preview_note_format(app: AppHandle, request: NoteFormatRequest) -> Result<NoteFormatPreview, String>`
- Request:

```json
{
  "title": "Research notes",
  "content": "# Research notes\n\n##  Methods\n\nBody",
  "generateHeadings": false
}
```

- Response:

```json
{
  "content": "# Research notes\n\n## Methods\n\nBody\n",
  "changed": true,
  "outline": [],
  "warnings": [],
  "generatedHeadings": 0,
  "semanticUsed": false
}
```

- Safe formatting is deterministic and offline by default. It performs only safe normalization: LF line endings, heading syntax/spacing, one H1 matching `title`, demotes other H1s to H2, trims trailing whitespace, collapses excess blank lines, and preserves code fences, tables, lists, links, frontmatter, and paragraph line breaks. It never joins lines or invents headings.
- `generateHeadings` is optional and defaults to `false`. When `true`, after safe formatting the command uses the local embedding stack to propose section boundaries and inserts `##` headings with extractive titles. The primary model is EmbeddingGemma 300M q8; the existing BGE engine is the fallback. No model-generated body text is inserted. `generatedHeadings` reports how many headings were added and `semanticUsed` reports whether an embedding model actually ran.
- If the note already has a usable outline, or both embedding engines are unavailable, the command returns the safe formatted content with `generatedHeadings: 0`, `semanticUsed: false`, and a warning. It never fails the whole format preview because embeddings are unavailable.
- The first use of the EmbeddingGemma path may download the local model (~310 MB). The model stays in the app cache and runs fully offline afterwards.
- `outline` uses the `inspect_note_structure` outline shape.
- Errors: `INVALID_INPUT: …`, `LIMIT: …`

### plan_note_split

- Status: draft
- Rust: `async fn plan_note_split(app: AppHandle, request: NoteSplitRequest) -> Result<NoteSplitPlan, String>`
- Request:

```json
{
  "title": "Research notes",
  "content": "# Research notes\n\nIntro…",
  "mode": "auto",
  "level": null,
  "targetChars": 6000,
  "existingPaths": ["/vault/Research notes.md"],
  "allowModel": true,
  "allowEmbeddings": true
}
```

- `mode`: `auto` | `headings` | `paragraph` | `topics` | `semantic`
- `level`: required only for `headings`; `1..=6`; ignored otherwise.
- `targetChars`: optional paragraph/topic/semantic target, clamped `500..=50000`; default `6000`.
- `allowModel`: optional, default `true`. `topics` uses the local model only when the note has no usable outline. If the note already has at least two headings at a usable level, `topics` returns the deterministic heading split without starting the model. When the model is unavailable or unusable, `topics` falls back to deterministic auto and reports a warning.
- `allowEmbeddings`: optional, default `true`. `semantic` uses the local embedding stack only when the note has no usable outline. Existing headings remain authoritative. EmbeddingGemma 300M q8 is the primary model; the existing BGE engine is the fallback. When both are unavailable or unusable, `semantic` falls back to deterministic auto and reports a warning.
- Response:

```json
{
  "mode": "auto",
  "level": 2,
  "modelUsed": false,
  "semanticUsed": false,
  "parentContent": "# Research notes\n\nIntro…\n\n## Sections\n\n- [[Methods]]\n",
  "sections": [
    {
      "title": "Methods",
      "fileName": "Methods",
      "content": "# Methods\n\n> Part of [[Research notes]] · Section 1 of 4\n\n…\n\n[[Research notes]]\n",
      "startBlock": "b5",
      "endBlock": "b12"
    }
  ],
  "warnings": [],
  "stats": {
    "blocks": 18,
    "sections": 4,
    "modelMs": 0,
    "embeddingMs": 0,
    "embeddingModel": ""
  }
}
```

- `parentContent` keeps frontmatter and intro content, then appends a `## Sections` link index.
- `sections[].fileName` has no `.md` extension and is de-duplicated against `existingPaths` and earlier sections.
- `sections[].content` starts with an H1 (the section title), then a parent breadcrumb/backlink. Original block text is preserved inside the section; the boundary heading block is rendered as that H1 rather than duplicated.
- `topics` may only propose block boundaries and relative heading levels. Rust validates coverage and never accepts generated note text.
- `semantic` proposes boundaries only from local embedding similarity and reuses extractive titles. It never accepts generated note text. `semanticUsed` is only `true` when embeddings actually ran. `stats.embeddingModel` is `embeddinggemma-300m-q8`, `bge-base-en-v1.5-q`, or empty when no embedding model ran. The first Gemma use may download ~310 MB; the model stays in the app cache and runs offline afterwards.
- Errors:
  - `INVALID_INPUT: …`
  - `LIMIT: …`
  - `MODEL_UNAVAILABLE: …`
  - `MODEL_INVALID: …`
  - `TIMEOUT: …`
  - `INVALID_OUTPUT: …` (model output failed structural validation)
  - `CONFLICT: …` (content changed or plan no longer valid)

### plan_retrieval

- Status: draft
- Rust: `fn plan_retrieval(app: AppHandle, request: RetrievalRequest) -> Result<RetrievalPlan, String>`
- Request:

```json
{
  "query": "what causes osmosis?",
  "activeNoteId": "/vault/notes/transport.md",
  "budgetChars": 12000,
  "offset": 0,
  "limit": 20,
  "traceId": "client-generated-uuid-or-null"
}
```

- `query` and `activeNoteId` are both optional in practice, but at least one must be non-empty.
- `budgetChars` clamps server-side; the default context budget is `12000`.
- `offset` and `limit` are reserved for block pagination; the server clamps them.
- `traceId` is optional. When present, the command emits `retrieval-trace` events with this ID and includes the collected events in `trace`.
- Response:

```json
{
  "query": "what causes osmosis?",
  "activeNoteId": "/vault/notes/transport.md",
  "activeNotePath": "/vault/notes/transport.md",
  "degraded": null,
  "blocks": [
    {
      "noteId": "/vault/notes/transport.md",
      "path": "/vault/notes/transport.md",
      "title": "Transport",
      "blockId": "a1b2c3",
      "anchor": "osmosis",
      "text": "Osmosis is the movement of water…",
      "kind": "paragraph",
      "headingPath": ["Transport", "Osmosis"],
      "snippet": "Osmosis is the movement of water…",
      "scores": {
        "lexical": 1.2,
        "semantic": 0.81,
        "rrf": 0.032,
        "explicit": 0.0,
        "graphProximity": 0.0,
        "tagOverlap": 0.0,
        "folderSibling": 0.0,
        "finalScore": 0.72
      },
      "citation": "notes/transport.md#^osmosis"
    }
  ],
  "citations": [
    {
      "noteId": "/vault/notes/transport.md",
      "path": "/vault/notes/transport.md",
      "title": "Transport",
      "blockId": "a1b2c3",
      "anchor": "osmosis",
      "headingPath": ["Transport", "Osmosis"]
    }
  ],
  "contextCitations": [],
  "contextText": "## Source: notes/transport.md#^osmosis — Transport (Transport > Osmosis)\n…",
  "trace": []
}
```

- `degraded`: `string | null`; non-null when semantic inference is unavailable and lexical results are used.
- `blocks[].kind`: `heading` | `paragraph` | `list` | `table` | `code` | `quote` | `media` | `text`.
- `blocks[].headingPath`: array of heading strings.
- `blocks[].scores` fields are non-negative numbers or `null` for signals that did not run.
- `citation`: the canonical `relative/path.md#^anchor` string used in AI context.
- `trace`: present only when the request supplied `traceId`; contains the same events emitted on `retrieval-trace`, in `seq` order. Omitted otherwise.
- Errors: `Provide a query or active note`, plus storage/inference errors. `degraded` is used instead of failing when semantic inference is unavailable.

### search_knowledge

- Status: draft
- Rust: `fn search_knowledge(app: AppHandle, query: SearchQuery) -> Result<SearchPage, String>`
- Request:

```json
{
  "text": "osmosis",
  "mode": "hybrid",
  "folder": null,
  "tag": null,
  "offset": 0,
  "limit": 100,
  "traceId": "client-generated-uuid-or-null"
}
```

- `mode`: `""` | `lexical` | `semantic` | `hybrid`. An empty mode is treated as lexical by the existing callers; the UI sends `hybrid`.
- `folder` and `tag` are optional filters; `null` means no filter.
- `offset` and `limit` are clamped server-side (`limit` to `100`).
- `traceId` is optional. When present, the command emits `retrieval-trace` events for lexical hits, semantic hits, ranking, and final selection.
- Response:

```json
{
  "items": [
    {
      "noteId": "/vault/notes/transport.md",
      "blockId": "a1b2c3",
      "path": "/vault/notes/transport.md",
      "title": "Transport",
      "snippet": "…Osmosis is the movement of water…",
      "lexical": 1.2,
      "semantic": null,
      "score": 0.032
    }
  ],
  "degraded": null,
  "nextOffset": null
}
```

- `blockId` may be `null` for semantic-only hits.
- `lexical` and `semantic` are `number | null`.
- `nextOffset` is `number | null`; `null` means the page is the last.
- `degraded` is `string | null`; non-null when semantic inference is unavailable and lexical results are used.
- Errors: `Unsupported search mode`, plus storage/inference errors.

### agent_call_tool

- Status: draft
- Rust: `fn agent_call_tool(app: AppHandle, request: AgentToolRequest) -> Result<AgentToolResponse, String>`
- Request:

```json
{
  "tool": "search_vault",
  "input": { "query": "osmosis", "limit": 20 },
  "webEnabled": true,
  "readOnly": false,
  "traceId": "client-generated-uuid-or-null"
}
```

- `input` is tool-specific; its schema is published by `agent_list_tools`.
- `webEnabled` defaults to `true`; `readOnly` defaults to `false`.
- `traceId` is optional. When present, read tools emit `retrieval-trace` events:
  - `search_vault` → `tool_search`;
  - `get_related_notes` → `tool_related`;
  - `read_block` / `read_note` → `tool_read`;
  - `add_wikilink` → a `pending-link` edge; approval or rejection emits a follow-up event that marks the target `selected` or `pruned`.
- Response:

```json
{
  "tool": "search_vault",
  "requiresApproval": false,
  "approvalId": null,
  "preview": null,
  "result": { "items": [], "degraded": null, "nextOffset": null },
  "error": null
}
```

- `requiresApproval`: `true` for write tools. `approvalId` identifies the pending edit; `preview` is the human-readable diff.
- `result` is tool-specific (`null` for pending writes).
- `error` is `string | null`; tool-level failures are returned here rather than as a command error when the tool bus can recover.
- Errors: `READ_ONLY: write tools are disabled in this mode`, `WEB_DISABLED: web access is disabled for this turn`, unknown tool, and storage/permission errors.

