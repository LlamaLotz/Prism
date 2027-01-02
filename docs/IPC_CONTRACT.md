# Prism IPC Contract

Single source of truth for Tauri command payloads. Owned by the backend lane.
Frontend is read-only here. Every change ships through main.

## Conventions

- Registered in `src-tauri/src/lib.rs` with `#[tauri::command]`; command names are `snake_case`.
- Args: single `request: <Type>` object unless noted (some commands take flat Tauri arguments, such as `study_chat`, `research_start`, and `scan_unlinked_mentions`). Errors: `Result<T, String>`; stable codes are prefixed as `CODE: message`.
- JSON request, response, and event payload keys are `camelCase` unless a legacy command explicitly documents snake_case fields (for example `scan_unlinked_mentions`).
- Vault paths in event payloads and command responses are normalized absolute paths without Windows `\\?\` verbatim prefixes.
- TypeScript mirrors live in `src/types/index.ts`.

## RuntimeConfig

`RuntimeConfig` is the persisted runtime settings schema at `~/.prism/settings.json` (wire-compatible `camelCase` mirror of TypeScript `AppSettings`), loaded by `get_runtime_config` and saved by `save_runtime_config`. New sections are additive and optional: persisted configs and callers that omit them remain valid and fall back to defaults.

### study

Optional `study` section controlling concurrent background execution of Notebook study material generation tasks. Backward-compatible: omitting `study` or either field uses the defaults below.

```json
{
  "study": {
    "minWorkers": 1,
    "maxWorkers": 4
  }
}
```

- `study`: optional object; omitting it is equivalent to `{ "minWorkers": 1, "maxWorkers": 4 }`.
- `study.minWorkers`: integer `1..=8`, default `1`; server-clamped to `1..=8`.
- `study.maxWorkers`: integer `1..=8`, default `4`; server-clamped to `1..=8`, then clamped so `maxWorkers >= minWorkers` (a value below `minWorkers` is raised to `minWorkers`).
- TypeScript: `study?: { minWorkers: number; maxWorkers: number }` on `AppSettings`.

### appearance

Optional nested `appearance` section containing persisted UI appearance settings, including 3D graph options `graph3dStyle` (`"regular" | "brain" | "neural"`, default `"regular"`), `brainDisplay` (`"living" | "nodes"`, default `"living"`), and `graphBioluminescence` (boolean, default `true`). New fields in `appearance` are additive and optional.

```json
{
  "appearance": {
    "graph3dStyle": "brain",
    "brainDisplay": "living",
    "graphBioluminescence": true,
    "brainNodeSize": 1.0,
    "neuralShowBlocks": false,
    "neuralGlow": false,
    "neuralPalette": "prism-cyan"
  }
}
```

- `appearance.brainNodeSize`: optional `number`, default `1.0`, server-clamped to `0.35..=2.50` (values below `0.35` are raised to `0.35`; values above `2.50` are lowered to `2.50`; omitted, `null`, or non-finite values fall back to `1.0`). Controls 3D Brain Graph note node size for both `brainDisplay: "living"` neurons and `brainDisplay: "nodes"` spheres, and proportionally scales synaptic link ribbon line thickness, travelling pulse packet size, and hover hit radius.
- `appearance.graph3dStyle` (Rust `AppearanceConfig.graph_3d_style`): `"regular" | "brain" | "neural"`, default `"regular"`. `"regular"` keeps the existing 3D force-directed Link Graph as the default 3D view; `"neural"` selects the Neural View. See [Neural View (EmbeddingGemma 3D Point Cloud)](#neural-view-embeddinggemma-3d-point-cloud).
- `appearance.neuralShowBlocks` (Rust `AppearanceConfig.neural_show_blocks`): optional `boolean`, default `false`. When `true`, the Neural View requests block satellite geometry (`includeBlocks: true` in `get_neural_projection_binary`).
- `appearance.neuralGlow` (Rust `AppearanceConfig.neural_glow`): optional `boolean`, default `false`. Industrial and Liquid Glass styles remain the default look; `true` enables Neural View glow rendering.
- `appearance.neuralPalette` (Rust `AppearanceConfig.neural_palette`): `"prism-cyan" | "synapse-violet" | "emerald" | "solar-amber" | "monochrome"`, default `"prism-cyan"`.
- TypeScript: `brainNodeSize?: number`, `graph3dStyle?: 'regular' | 'brain' | 'neural'`, `neuralShowBlocks?: boolean`, `neuralGlow?: boolean`, and `neuralPalette?: 'prism-cyan' | 'synapse-violet' | 'emerald' | 'solar-amber' | 'monochrome'` on `AppSettings['appearance']` (Rust `AppearanceConfig` fields `brain_node_size`, `graph_3d_style`, `neural_show_blocks`, `neural_glow`, and `neural_palette` serialized as `brainNodeSize`, `graph3dStyle`, `neuralShowBlocks`, `neuralGlow`, and `neuralPalette`).
- Backward-compatible: persisted settings omitting `brainNodeSize` or the Neural View fields remain valid and use the defaults above.

### models.routes

`models.routes` is the optional task-to-provider route map inside `RuntimeConfig` (wire key `models.routes`, object of `{ "<TASK>": "<providerProfileId>" }`) that routes tasks to saved provider profiles in `models.providers`.

- `"VIDEO_VISION"`: optional task route key mapping to a saved provider profile ID in `models.providers` used for video keyframe AI vision analysis during document/video ingestion (`prepare_document_import` and `prepare_document_batch` `videoVisualAnalysis` modes `"vision"` and `"ocr_and_vision"`).
- When `"VIDEO_VISION"` is omitted (or its routed profile is unavailable), video keyframe vision analysis falls back to a running/installed `prism-local` vision tier (`mmproj`) or any vision-capable configured provider.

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
- `queryAnchor`: MUST be an existing real note path (the active note or the top seed note) whenever available; do NOT emit a synthetic `query:<traceId>` node when real graph nodes exist. `null` only when no real note exists.
- `nodes`: at most 20 entries per event; `counts` carries the totals for the rest. Node IDs:
  - note: the note path (the same ID used by the graph);
  - block: `${notePath}#${blockId}`;
  - query: `query:${traceId}`; last-resort placeholder only when no real note node exists, never when real graph nodes exist;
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
- Frontend animation rule: the graph neuron-firing animation plays ONLY when the user is in the Graph panel alone or has no note open. It must never hijack an open note panel.
- `counts`: optional per-phase totals (`lexical`, `semantic`, `graph`, `pruned`, `tool`, etc.).
- `summary`: optional human-readable phase label (for the HUD).
- `done`: `true` on the final event. `error` carries a best-effort message on failure.
- A `pending-link` edge represents an `add_wikilink` suggestion. A later event marks the target `selected` on approval or `pruned` on rejection.
- Block nodes may be absent while only note-level retrieval is available; the frontend must handle note-only traces. When block indexing lands, the same event shape carries block nodes.
- Emission is best-effort. The command response remains authoritative. Emission failures must not fail retrieval, search, or a tool call.

### study-chat-delta

- Emitted by: `study_chat` while the assistant response streams.
- Channel: `study-chat-delta`
- Payload (`camelCase`):

```json
{
  "vaultPath": "C:\\Vaults\\Research",
  "conversationId": "conversation-id",
  "delta": "Osmosis is the movement",
  "done": false
}
```

- `vaultPath`: active vault path, always normalized without Windows `\\?\` verbatim prefixes (for example `C:\Vaults\Research`, never `\\?\C:\Vaults\Research`).
- `conversationId`: study conversation ID (the `sessionId` supplied to `study_chat`).
- `delta`: incremental assistant text chunk in stream order. May be an empty string on a terminal `done: true` event.
- `done`: `false` for intermediate chunks; `true` once on the final event for the request. The frontend appends `delta` values while `done` is `false` and finalizes on `done: true`.
- TypeScript: `{ vaultPath: string; conversationId: string; delta: string; done: boolean }`.
- Deltas for one `conversationId` are emitted in order; a new `study_chat` request cancels the previous stream for that conversation.
- Events are best-effort telemetry; the `study_chat` command response carries the persisted final assistant message.

### local-llm-download-progress

- Emitted by: `local_llm_download`, `local_llm_cancel_download`, and the background local model downloader.
- Channel: `local-llm-download-progress`
- Payload (`camelCase`):

```json
{
  "modelId": "Qwen3.5-9B-Q4_K_M",
  "tierId": "qwen3.5-9b",
  "phase": "downloading",
  "stage": "weights",
  "downloadedBytes": 1048576,
  "totalBytes": 5680522464,
  "progress": 0.0002,
  "error": null
}
```

- `modelId`: local model identifier for the tier being downloaded (for example `Qwen3.5-9B-Q4_K_M`).
- `tierId`: optional tier identifier being downloaded or updated (`"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`).
- `phase`: `"downloading" | "verifying" | "ready" | "cancelled" | "error"`.
- `stage`: optional current download stage: `"runtime"` (pinned `llama-server` runtime binary for the host OS/arch), `"weights"` (tier GGUF weights), `"vision"` (`mmproj` vision projector), `"verifying"` (on-disk verification), or `"ready"` (all requested components are ready).
- `downloadedBytes`: bytes downloaded for the current artifact or stage; non-negative integer.
- `totalBytes`: expected total bytes for the current artifact or stage; `0` when the server did not report a size.
- `progress`: normalized `0..=1` download progress; may stay `0` while `totalBytes` is `0`.
- `error`: `null` unless `phase` is `"error"`, in which case a human-readable failure message.
- TypeScript: `{ modelId: string; phase: "downloading" | "verifying" | "ready" | "cancelled" | "error"; downloadedBytes: number; totalBytes: number; progress: number; error: string | null; tierId?: string; stage?: "runtime" | "weights" | "vision" | "verifying" | "ready" }`.
- The final event has `phase` one of `ready`, `cancelled`, or `error`; `ready` is emitted only after the runtime (when fetched), weights, and requested vision projector are verified on disk.
- If the pinned on-demand `llama-server` runtime binary for the host OS/arch is not installed, the downloader fetches it first and emits `stage: "runtime"` progress before weights/vision stages.

### podcast-tts-progress

- Emitted by: on-demand Chatterbox-Nano model download triggered by `study_preview_voice` / `study_generate_podcast_audio` in unbundled (dev) builds. Bundled builds with complete weights never download and emit no progress events.
- Channel: `podcast-tts-progress`
- Emission: globally via `app.emit(...)`.
- Payload (`camelCase`):

```json
{
  "state": "downloading",
  "downloadedBytes": 184549376,
  "totalBytes": 412323273,
  "fileIndex": 4,
  "totalFiles": 10,
  "message": "Downloading Chatterbox-Nano voice model (4/10)…"
}
```

- `state`: `"downloading" | "ready" | "error"`.
- `downloadedBytes`: cumulative bytes downloaded across the model files; equals `totalBytes` on `"ready"`.
- `totalBytes`: total expected bytes for all 10 Chatterbox-Nano model files.
- `fileIndex`: 1-based index of the model file currently downloading; equals `totalFiles` on `"ready"`.
- `totalFiles`: total number of model files (`10`).
- `message`: human-readable progress or error detail; download progress updates are throttled (about every 256 KB and at file boundaries).
- Terminal event: `state: "ready"` at 100% on success, or `state: "error"` with the failure detail on download/verification failure.
- TypeScript: `{ state: "downloading" | "ready" | "error"; downloadedBytes: number; totalBytes: number; fileIndex: number; totalFiles: number; message: string }`.

### Provider limits (all model calls)

- A short provider limit (per minute or second) is waited out and the request is sent again, for up to 2 minutes in chat and one-off requests and 10 minutes per step in study and research jobs. Temporary faults (500, 502, 503, 504, 529, a connection lost before any answer text) get up to 3 more tries. The wait does not count towards the configured request timeout, and the request can be cancelled while waiting.
- While waiting, `study-chat-phase` carries a `phase` such as `"Waiting for Google's limit, 40 s"` or `"Google is busy, retrying in 4 s"`, repeated as the time runs down, then `"Waiting for model"`. The frontend shows a run of these as one step.
- `study_generate` reports the same text in the `stage` of `study-task-progress`, then returns to the previous stage.
- Errors, all prefixed `RATE_LIMITED:` — `"… daily limit is used up (429). …"` and `"… credit or billing limit is used up (…). …"` fail at once; `"… request limit is still in force (429). … try again in N."` follows an unsuccessful wait. The free routers of OpenRouter and Kilo keep their own messages.
- `execute_model` returns the answer as a string, or `{ "content": "…", "truncated": true }` when it stopped at the model's output limit (Gemini `MAX_TOKENS`, `finish_reason: "length"`, `stop_reason: "max_tokens"`); tool calls of such an answer are left out. `study_chat` keeps the text and sets `"cutOff": true` in the message `metadata`.
- Study tools ask for up to 16384 output tokens (lowered once if the provider refuses that), ask once more for a shorter result when a reply is cut, then fail with `"The answer was cut off at the model's output limit. …"`.
- A request that no waiting can fit (context length, 413, above the per-minute token allowance) is not waited for. Study tools and chat send fewer sources and older turns, at most twice (`excerpts: true`, or `shortfall` on study material), then fail with `"This request is too large for this model (its limit is N tokens). …"`.
- `"Google blocked this answer (SAFETY|RECITATION|…). …"` replaces the no-text error when Google blocks a request or answer.
- A `knowledge_jobs` row that gives its slot back during a wait reads `queued` until it takes the slot again.
- A `podcast` script that fails keeps its finished steps in memory: `study_generate` with the same collection, instructions, sources and model goes on from them. Closing Prism forgets them.

### study-task-progress

- Emitted by: `study_generate`, `study_generate_podcast_audio`, and other study artifact jobs.
- Channel: `study-task-progress`
- Payload (`camelCase`):

```json
{
  "vaultPath": "/vault",
  "requestId": "client-request-id-or-null",
  "collectionId": "collection-id",
  "jobId": "job-id",
  "progress": 0.25,
  "stage": "Synthesizing podcast segment 2 of 8",
  "currentSegment": 2,
  "totalSegments": 8,
  "state": "running",
  "tier": "heavy",
  "activeWorkers": 2,
  "maxWorkers": 4
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `requestId`: client request ID echoed from the command; `null` when the caller did not supply one.
- `jobId`: knowledge job ID; the frontend may pass it to `cancel_knowledge_job`.
- `progress`: `0..=1` completion fraction.
- `stage`: optional human-readable label for the current work; used by multi-speaker podcast synthesis to describe the current stage/segment.
- `currentSegment`: optional 1-based index of the segment currently being synthesized (multi-speaker podcast synthesis).
- `totalSegments`: optional total number of synthesis segments (multi-speaker podcast synthesis).
- `state`: optional additive lifecycle state: `"queued" | "running" | "done" | "failed" | "cancelled"`.
- `tier`: optional additive scheduling tier: `"quick" | "standard" | "heavy"`. Derived from the material kind: `flashcards`, `quiz`, `table`, and `mindmap` → `"quick"`; `slides` → `"standard"`; `podcast` → `"heavy"`.
- `activeWorkers`: optional additive integer count of study tasks currently running when the event was emitted.
- `maxWorkers`: optional additive integer configured maximum concurrent study workers (`RuntimeConfig.study.maxWorkers`).
- Concurrency guarantee: multiple materials can generate simultaneously in the same notebook or in different notebooks. When `maxWorkers >= 2`, `heavy` tasks leave at least one fast-lane slot for `quick` tasks whenever a `quick` task is queued or active (heavy tasks do not occupy every worker slot while a quick task is waiting or running).
- New fields (`state`, `tier`, `activeWorkers`, `maxWorkers`) are additive and optional for backward compatibility; older emitters may omit them and the frontend must tolerate their absence or `null`.
- TypeScript: `{ vaultPath: string; requestId: string | null; jobId: string; progress: number; stage?: string; currentSegment?: number; totalSegments?: number; collectionId?: string | null; state?: "queued" | "running" | "done" | "failed" | "cancelled"; tier?: "quick" | "standard" | "heavy"; activeWorkers?: number; maxWorkers?: number }`.
- `study_generate` with `podcast` writes a 15–40 minute script over several model calls and reports each step in `stage` (for example `"Writing chapter 3 of 8"`).
- Generation jobs may also include an optional `collectionId: string | null`. Non-podcast jobs may omit `stage`, `currentSegment`, and `totalSegments`; the frontend must tolerate their absence or `null`.

### study-missing-sources

- Emitted by: `study_generate` (and source validation paths) when generated material cites or requires one or more vault notes outside the notebook's currently selected sources.
- Channel: `study-missing-sources`
- Payload (`camelCase`):

```json
{
  "vaultPath": "/vault",
  "collectionId": "notebook-uuid",
  "requestId": "client-request-id-or-null",
  "kind": "quiz",
  "notes": [
    { "id": "note-id", "title": "Johann Sebastian Bach", "path": "yo/Johann Sebastian Bach.md" }
  ]
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `collectionId`: notebook/collection ID whose currently selected sources do not include the cited or required notes.
- `requestId`: client request ID echoed from the command; `null` when the caller did not supply one.
- `kind`: generated study material kind (`flashcards` | `quiz` | `table` | `mindmap` | `slides` | `podcast`).
- `notes`: one or more vault notes cited or required by the generated material but outside the notebook's currently selected sources.
  - `id`: note ID.
  - `title`: note title.
  - `path`: vault-relative path with `/` separators (never an absolute path).
- TypeScript: `{ vaultPath: string; collectionId: string; requestId: string | null; kind: string; notes: Array<{ id: string; title: string; path: string }> }`.
- Additive event: the frontend must tolerate unknown `kind` values and additional fields. Emission is best-effort; the command response remains authoritative.

### oauth-device-code

- Emitted by: `auth_start_oauth` when a browser device-code authorization flow (such as Kilo AI Gateway) begins, before polling for approval.
- Channel: `oauth-device-code`
- Emission: globally via `app.emit(...)`, so every app window receives the event.
- Payload (`camelCase`):

```json
{
  "provider": "kilo",
  "code": "ABCD-1234",
  "verificationUrl": "https://app.kilo.ai/device?code=ABCD-1234",
  "expiresIn": 300
}
```

- `provider`: normalized device-auth provider ID (for example `"kilo"`).
- `code`: short human-entered verification code the UI should display with a copy button.
- `verificationUrl`: HTTPS URL to open for device approval; it may already include the code.
- `expiresIn`: number of seconds until the code and verification URL expire (for example `300`).
- The event lets the UI display the short verification code and copy button while `auth_start_oauth` continues polling for approval; the pending `auth_start_oauth` command response remains authoritative for success, account label, and `credentialRef`.
- Additive event: frontends that do not listen for it are unaffected. Emission is best-effort telemetry; emission failures must not fail or cancel the OAuth flow.

## AI Providers

### Built-in `prism-local` provider

- `prism-local` is a first-class built-in provider ID for the app-managed local Qwen 3.5 models.
- baseUrl sentinel: `"local://prism-qwen"`. Callers may pass this sentinel (or `null`) as `baseUrl`; the backend resolves it to the managed `llama-server` loopback endpoint (for example `http://127.0.0.1:<port>/v1`) and never sends `local://prism-qwen` to an HTTP client.
- model ID: a Qwen 3.5 tier ID (`"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`) or a GGUF model ID (for example `"Qwen3.5-9B-Q4_K_M"`).
- Transparent resolution: `execute_model`, `execute_model_stream`, `provider_test_connection`, and `provider_list_models` resolve `prism-local` transparently by auto-starting or reusing the managed `llama-server` loopback endpoint via `local_llm::ensure_started_for_tier`. Callers do not need to call `local_llm_start` first.
- Zero cloud privacy prompts: requests routed to `prism-local` stay on the managed loopback endpoint and never trigger cloud privacy approval prompts, in any privacy mode, across all tasks: `CHAT`, `FORMAT`, `SUMMARIZE`, `TAG`, `CLASSIFY`, `LINK_SUGGEST`, `AI_SCAN`, and `RESEARCH`.
- `prism-local` is keyless: it requires no `apiKey`, `credentialRef`, or OAuth sign-in.
- Failures are reported with the local LLM error codes: `MODEL_MISSING: …`, `MODEL_INVALID: …`, `PORT_UNAVAILABLE: …`, `START_FAILED: …`.

Example `provider_test_connection` request for the managed provider:

```json
{
  "provider": "prism-local",
  "baseUrl": "local://prism-qwen",
  "apiKey": null,
  "credentialRef": null,
  "model": "qwen3.5-9b",
  "authMode": "none"
}
```

Example response:

```json
{
  "ok": true,
  "latencyMs": 24,
  "detectedModel": "qwen3.5-9b",
  "error": null
}
```

### Kilo AI Gateway provider

- `kilo` is a first-class built-in provider ID for the Kilo AI Gateway.
- `baseUrl`: defaults to `"https://ai-gateway.kilo.ai/api/v1"`.
- Default model: `"kilo-auto/free"`.
- Supported auth modes: `"oauth"` and `"apiKey"` (authentication defaults are documented below).
- API keys may be Kilo personal access tokens (`kilo_pat_...`) or Kilo bot keys (`kilo_bot_...`).
- Kilo OAuth sign-in uses a browser device-authorization flow with code polling and requires zero client secret. When the flow begins, `auth_start_oauth` emits the global `oauth-device-code` event so the UI can display the verification code while approval is pending; the command resolves once the token is stored in the OS keychain.
- `provider_list_models` pins `kilo-auto/free` as the first returned model (`models[0].id`).

### OpenAI provider (Sign in with ChatGPT)

- `openai` is the provider ID for OpenAI models and supports both `"oauth"` (Sign in with ChatGPT) and `"apiKey"`.
- `baseUrl`: defaults to `"https://api.openai.com/v1"`.
- Default model for OAuth sign-in: `"gpt-5.4-mini"`.
- OpenAI Sign in with ChatGPT (SIWC) uses OAuth 2.0 Authorization Code + PKCE with dynamic local-app registration, requiring zero hardcoded client secret.
- SIWC requests the `chatgpt.tokens.use.direct` scope for eligible ChatGPT Plus, Pro, Go, and Business plans.
- Refresh tokens rotate on each refresh; the rolling refresh-token rotation is persisted in the OS keychain.
- OAuth-authenticated OpenAI requests automatically refresh expired tokens and recover from a single `401` response with one token-refresh retry before reporting failure.

### Provider authentication defaults

- OpenRouter OAuth sign-in (`auth_start_oauth` with `provider: "openrouter"`) defaults to the `openrouter/free` model.
- Kilo AI Gateway OAuth sign-in (`auth_start_oauth` with `provider: "kilo"`, alias `"kilocode"`) defaults to `baseUrl: "https://ai-gateway.kilo.ai/api/v1"` and model `"kilo-auto/free"`; it uses the browser device-authorization code-polling flow and requires zero client secret.
- OpenAI Sign in with ChatGPT (`auth_start_oauth` with `provider: "openai"`, alias `"chatgpt"`) defaults to `baseUrl: "https://api.openai.com/v1"` and model `"gpt-5.4-mini"`; it uses OAuth 2.0 + PKCE with dynamic local-app registration and zero hardcoded client secret.
- Google Gemini uses an API key directly via Google AI Studio; Google browser OAuth is not offered.
- `auth_capabilities` returns `openrouterOauthAvailable: true`, `kiloOauthAvailable: true`, `openaiOauthAvailable: true`, `googleOauthAvailable: false`, and `googleAiStudioUrl: "https://aistudio.google.com/apikey"`.

## Commands

### example_command

- Status: draft
- Rust: `fn example_command(request: ExampleRequest) -> Result<ExampleResponse, String>`
- Request: `{ "noteId": "string", "limit": 20 }`
- Response: `{ "items": [...] } `

### delete_file / delete_folder

Deletion moves the note or folder to `<vault>/.prism/trash/<id>/` (`record.json` beside `item/<name>`) by rename, so nothing is erased. `.prism/trash` is never indexed, watched, searched or changed by other commands or AI tools.

- `delete_file({ filePath })` returns `TrashItem | null` (`null` when there was no file).
- `delete_folder({ vaultPath, relativePath, onlyIfEmpty? })` returns `TrashItem | null`. With `onlyIfEmpty` an empty folder is removed and nothing is kept.
- When the rename is not possible (the file is open elsewhere, or a link leads to another drive) the command fails and nothing is deleted.
- `TrashItem`: `{ id, originalPath, title, deletedAt, kind: "note" | "folder", noteCount, size }`. `originalPath` is relative to the vault with forward slashes, `deletedAt` is in seconds, `size` in bytes.

### list_trash / restore_trash_item / delete_trash_item / empty_trash

All act on the open vault.

- `list_trash()` returns `TrashItem[]`, newest first.
- `restore_trash_item({ id })` returns `{ path, relativePath, title, kind }`. The original folder is made again if needed. Nothing is overwritten: a taken name becomes `Name (restored)`. A restored folder is indexed after the command returns (`vault-tree-delta`).
- `delete_trash_item({ id })` removes one item and its version history for good.
- `empty_trash()` removes every item.
- Items older than 30 days are removed in the background when the vault is opened.

### get_structure_model_status

- Status: draft
- Rust: `async fn get_structure_model_status(app: AppHandle) -> Result<StructureModelStatus, String>`
- Request: none (`invoke('get_structure_model_status')`)
- Response:

```json
{
  "state": "ready",
  "model": "embeddinggemma-300m",
  "modelPath": "/…/models/embeddinggemma-300m",
  "source": "bundled",
  "memoryLimitMb": 2048,
  "contextTokens": 2048,
  "threads": 2,
  "message": "Semantic boundary segmentation model is ready."
}
```

- `state`: `ready` | `missing` | `invalid` | `unavailable`
- `model`: defaults to `"embeddinggemma-300m"` and identifies the shared EmbeddingGemma model used for semantic boundary segmentation.
- `modelPath`: `string | null`; resolved path to the shared EmbeddingGemma model directory when available (see `source`).
- `source`: optional additive `"bundled" | "cache" | "env"`; indicates where the EmbeddingGemma 300M ONNX files were resolved from:
  - `"env"`: `PRISM_GEMMA_MODEL_DIR` override;
  - `"bundled"`: read-only `<resource_dir>/resources/models/embeddinggemma`;
  - `"cache"`: `<app_cache>/embeddinggemma` (writable on-demand download cache).
  - Resolution order is `env`, then `bundled`, then `cache`. When no model directory resolves (for example `state` is `missing` or `unavailable`), `source` may be omitted or `null`; frontends must tolerate its absence.
- Topic split boundary segmentation uses the shared EmbeddingGemma embedding model. This replaces the previously mandatory 731 MB `LFM2.5` GGUF, which is no longer required or downloaded.
- `memoryLimitMb`, `contextTokens`, and `threads` report the embedding/segmentation worker budget and are retained for wire compatibility.
- Never loads the model. Reports only whether the shared model and runtime resolve and verify.
- Errors: `MODEL_UNAVAILABLE: …`, `MODEL_INVALID: …`

### inspect_note_structure

- Status: draft
- Rust: `async fn inspect_note_structure(request: StructureInspectRequest) -> Result<StructureInspection, String>`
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
  "vaultPath": "C:/Vault",
  "parentNotePath": "C:/Vault/Research notes.md",
  "allowModel": true,
  "allowEmbeddings": true
}
```

- `mode`: `auto` | `headings` | `paragraph` | `topics` | `semantic`
- `level`: required only for `headings`; `1..=6`; ignored otherwise.
- `targetChars`: optional paragraph/topic/semantic target, clamped `500..=50000`; default `6000`.
- `existingPaths`: optional `string[]`, default `[]`. Previously required for collision avoidance; callers may now omit it and rely on backend collision checks (see `parentNotePath`).
- `vaultPath`: optional `string | null`; active vault path used with `parentNotePath` for collision checks. When omitted or `null`, the active vault scope is used.
- `parentNotePath`: optional `string | null`; parent note path (normalized absolute or vault-relative). When `parentNotePath` (and `vaultPath` or the active vault scope) is provided, the backend checks filename collisions directly inside the target split subfolder (`<parentDir>/<sanitizedTitle>/`) via SQLite/filesystem in `O(K)` instead of requiring the frontend to send all vault paths over IPC or colliding globally against basenames in unrelated folders. `K` is the number of planned sections plus existing entries in the target subfolder.
- Vault folder nesting supports up to `32` levels (`MAX_VAULT_FOLDER_DEPTH = 32`, raised from `5`); split target subfolders are validated against this limit.
- `allowModel`: optional, default `true`. `topics` uses the shared local EmbeddingGemma (`embeddinggemma-300m`) semantic boundary segmentation only when the note has no usable outline (no mandatory LFM2.5 GGUF required). If the note already has at least two headings at a usable level, `topics` returns the deterministic heading split without starting the model. When unavailable or unusable, `topics` falls back to deterministic auto and reports a warning.
- `allowEmbeddings`: optional, default `true`. `semantic` uses the local embedding stack (`embeddinggemma-300m` primary) only when the note has no usable outline. Existing headings remain authoritative. When unavailable or unusable, `semantic` falls back to deterministic auto and reports a warning.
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
- `sections[].fileName` has no `.md` extension and is de-duplicated against `existingPaths` (when supplied), target subfolder collisions found for `parentNotePath`, and earlier sections.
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

- Status: implemented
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
  "traceId": "client-generated-uuid-or-null",
  "requestGroup": null
}
```

- `requestGroup`: optional `string | null`; a newer search in the same group cancels older ones, which reject with `CANCELLED: superseded`.
- `text`: may be empty when `tag` is supplied; an empty `text` with a non-empty `tag` performs a tag-only lookup.
- `mode`: `""` | `lexical` | `semantic` | `hybrid`. An empty mode is treated as lexical by the existing callers; the UI sends `hybrid`.
  - `lexical`: runs a fast SQLite-only FTS5 prefix query (`"term"*`) plus alias/tag/anchor search, without loading ONNX embeddings.
  - `hybrid`: blends semantic retrieval with lexical results; used on Enter / Show in graph.
- `folder` and `tag` are optional filters; `null` means no filter.
- `tag`: filtering works even when `text` is empty (tag-only lookup). Matching is case-insensitively compared with any leading `@` or `#` stripped, so `"@Biology"`, `"#biology"`, and `"biology"` match the same tag.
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
      "score": 0.032,
      "matchKind": "heading",
      "heading": "Transport > Osmosis"
    }
  ],
  "degraded": null,
  "nextOffset": null
}
```

- `blockId` may be `null` for semantic-only hits.
- `lexical` and `semantic` are `number | null`.
- `matchKind`: optional `"title" | "alias" | "tag" | "heading" | "block" | "content" | null`; indicates the highest-priority signal that matched the note. `null` when no match signal was recorded (for example a semantic-only hit).
- `heading`: optional `string | null`; matched heading breadcrumb path (for example `"Transport > Osmosis"`) when the match is inside a heading or headed block, otherwise `null`.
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
- `get_related_notes` accepts the upgraded input `{ "noteId": "optional note ID or path", "query": "optional related-note query", "topic": "optional topic or tag", "limit": 20 }`:
  - TypeScript: `{ noteId?: string; query?: string; topic?: string; limit?: number }`.
  - `noteId`: optional note reference; when omitted and neither `query` nor `topic` is supplied, the active note is used.
  - `query`: optional free-text query; finds notes related to the query even when no note is open.
  - `topic`: optional topic/tag; finds notes related to that topic.
  - `limit`: optional maximum number of related notes returned; server-clamped.
  - Any combination is allowed; the agent can search notes related to any note, the active note, or a topic/query.
- `resolve_note` accepts stable note IDs, canonical absolute paths, and vault-relative paths (for example `notes/transport.md`), and the same note-reference forms are accepted by tool inputs. Resolution is vault-scoped and rejects paths outside the active vault.
- `create_note` input aliases:
  - Target path accepts `path` | `relativePath` | `relative_path` | `file` | `filePath` | `file_path` (first non-empty string wins), OR `title` / `name` combined with optional `folder` / `directory` / `dir` to form `<folder>/<title>` (or `<title>` when no folder is given). Paths without a Markdown extension receive `.md`, and missing intermediate folders are created when the pending edit is approved.
  - Note body accepts `content` | `text` | `body` | `markdown` and defaults to `""`.
  - When a file already exists at the resolved destination, the tool returns an actionable error: `A file already exists at <relativePath>. Use edit_note (with replaceAll or append) to update it, or choose a different path.`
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

### study_generate

- Status: draft
- Mind-map validation (`kind: "mindmap"`): the generated `nodes` must form a single-root acyclic tree (exactly one node with `parentId: null`) at most six levels deep. Five-level and six-level trees are accepted; deeper trees, cycles, duplicate or missing node IDs, and missing parents are rejected. Validation error for depth/cycles: `Mind map must be acyclic and at most six levels deep`.

### study_chat

- Status: draft
- Rust: `fn study_chat(app: AppHandle, vault_path: String, session_id: String, message: String, request_id: Option<String>, provider_id: Option<String>, web_enabled: Option<bool>) -> Result<ChatMessage, String>`
- Request (flat Tauri arguments):

```json
{
  "vaultPath": "/vault",
  "sessionId": "conversation-id",
  "message": "Explain osmosis using the selected sources.",
  "requestId": "client-request-id-or-null",
  "providerId": "provider-id-or-null",
  "webEnabled": false
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `sessionId`: study conversation ID; this is the `conversationId` echoed by `study-chat-delta`.
- `message`: non-empty user message, at most 64 KB (`64000` bytes).
- `requestId`: optional client request ID used for cancellation and job correlation.
- `providerId`: optional provider ID; omitted or `null` uses the conversation/global default; empty string `""` explicitly selects the default model.
- `webEnabled`: optional boolean, default `false`. When `webEnabled` is `false` (or omitted), the backend MUST NOT run web search or call `web::evidence`; only selected notebook sources / vault context are used. When `true`, the backend may run MCP-backed web search and include `web::evidence` in the prompt.
- Response:

```json
{
  "id": "message-uuid",
  "sessionId": "conversation-id",
  "role": "assistant",
  "content": "Osmosis is …",
  "metadata": "{\"snapshotId\":\"snapshot-id\",\"excerpts\":false}",
  "createdAt": 1798159524
}
```

- Response is the persisted assistant `ChatMessage`.
- Streaming: emits `study-chat-delta` events `{ vaultPath, conversationId, delta, done }` with a normalized `vaultPath` (no `\\?\` prefix). The command response is authoritative.
- Errors: `"Enter a message up to 64 KB"`, `"Conversation not found"`, `"This conversation already has a response in progress"`, `"Vault changed; reopen this workspace"`, provider/model errors, and storage errors.

### study_export

- Status: draft
- Rust: `async fn study_export(app: AppHandle, vault_path: String, id: String, format: String) -> Result<bool, String>`
- Request (flat Tauri arguments):

```json
{
  "vaultPath": "/vault",
  "id": "artifact-id",
  "format": "md"
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `id`: saved study artifact ID in the active vault's study library.
- `format`: export format for the artifact kind. All formats listed below are generated offline by pure-Rust exporters; no Python interpreter or external Notebook runtime is required.
- Supported pure-Rust export matrix:
  - `table`: `"csv"` | `"md"`
  - `quiz`: `"md"`
  - `flashcards`: `"apkg"` | `"csv"` | `"md"`
  - `mindmap`: `"svg"` | `"md"`
  - `slides`: `"pptx"` | `"md"`
  - `podcast`: `"mp3"` | `"md"`
- Response:
  - `true` when the export was saved through the native save dialog.
  - `false` when the user cancelled the native save dialog; nothing is written.
- For `podcast` with `"mp3"`, the existing generated audio at `<vault>/.prism/study/media/<id>.mp3` is exported; if audio has not been generated, the command returns an error.
- Errors: `Err(String)` on an unsupported format for the artifact kind, missing podcast audio, invalid artifact body that cannot be rendered in the requested format, vault mismatch, or dialog/storage/write failure.

### study_save_as_note

- Status: draft
- Rust: `async fn study_save_as_note(app: AppHandle, vault_path: String, id: String, folder: Option<String>) -> Result<StudySaveAsNoteResponse, String>`
- Request (flat Tauri arguments):

```json
{
  "vaultPath": "/vault",
  "id": "artifact-id",
  "folder": null
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `id`: saved study artifact ID.
- `folder`: optional `string | null`. When omitted or `null`, the note is created in `Notebook/<sanitized notebook title>/`, where `<sanitized notebook title>` is derived from the artifact's notebook/collection title with filesystem-unsafe characters removed. When provided, it is a vault-relative folder path (for example `"Notebook/Biology 101"`), validated against the active vault.
- Response:

```json
{
  "relativePath": "Notebook/Biology 101/Photosynthesis.md"
}
```

- `relativePath`: vault-relative path of the newly created Markdown note using `/` separators (never an absolute path, leading slash, or drive prefix).
- Renders the saved study artifact `id` as clean Markdown and creates a new vault note through `knowledge::operations` using the `create_note` mutation path.
- The `create_note` mutation path validates the destination against symlink and vault-boundary rules, immediately indexes the new note in SQLite and FTS5, records an undoable mutation, and emits `knowledge-event` (best-effort telemetry; the returned `relativePath` is authoritative).
- Missing intermediate folders inside the vault are created as needed.
- Never overwrites an existing note: on filename collision the filename stem receives ` (2)`, ` (3)`, … until unused (for example `Photosynthesis.md`, `Photosynthesis (2).md`, `Photosynthesis (3).md`).
- Errors: `Err(String)` on vault mismatch, missing artifact or parent collection/notebook, invalid folder path (absolute path, `..` traversal, symlink escape, or path outside the active vault), or persistence failure.

### auth_capabilities

- Status: draft
- Rust: `fn auth_capabilities() -> Result<AuthCapabilities, String>`
- Request: none (`invoke('auth_capabilities')`)
- Response:

```json
{
  "openrouterOauthAvailable": true,
  "kiloOauthAvailable": true,
  "openaiOauthAvailable": true,
  "googleOauthAvailable": false,
  "googleAiStudioUrl": "https://aistudio.google.com/apikey"
}
```

- Reports whether browser OAuth sign-in is available for each provider. Read-only; never starts OAuth or reads stored credentials.
- `openrouterOauthAvailable`: always `true`; OpenRouter browser OAuth sign-in is always configured. OpenRouter OAuth sign-in defaults to the `openrouter/free` model.
- `kiloOauthAvailable`: always `true`; Kilo AI Gateway browser device-authorization sign-in is always configured and requires zero client secret. See `oauth-device-code` and the Kilo AI Gateway provider in `AI Providers`.
- `openaiOauthAvailable`: always `true`; OpenAI Sign in with ChatGPT (SIWC) OAuth 2.0 + PKCE sign-in with dynamic local-app registration is always configured and requires zero hardcoded client secret. See the OpenAI provider in `AI Providers`.
- `googleOauthAvailable`: always `false`; Google Gemini uses an API key directly via Google AI Studio instead of browser OAuth.
- `googleAiStudioUrl`: URL to the Google AI Studio API key page (`"https://aistudio.google.com/apikey"`) for manual API key setup.
- `prism-local` requires no OAuth sign-in or API key; see `AI Providers`.
- Additive fields: `kiloOauthAvailable` and `openaiOauthAvailable` are backward-compatible additions; existing fields are unchanged and frontends that ignore unknown fields remain compatible.
- Errors: none in normal operation.

### auth_start_oauth

- Status: draft
- Rust: `fn auth_start_oauth(app: AppHandle, request: AuthStartOAuthRequest) -> Result<OAuthSession, String>`
- Request:

```json
{
  "provider": "openrouter"
}
```

- `provider`: `"openrouter" | "kilo" | "openai"`. Provider IDs are trimmed and matched case-insensitively; backward-compatible aliases normalize `"kilocode"` -> `"kilo"` and `"chatgpt"` -> `"openai"`. Google Gemini uses an API key directly via Google AI Studio (`auth_capabilities.googleAiStudioUrl`); `googleOauthAvailable` is `false` and `"google"` is rejected with `INVALID_PROVIDER: …`.
  - `"openrouter"`: system-browser OAuth 2.0 Authorization Code + PKCE flow; defaults to the `openrouter/free` model.
  - `"kilo"`: browser device-authorization flow with code polling and zero client secret required; defaults to `baseUrl: "https://ai-gateway.kilo.ai/api/v1"` and model `"kilo-auto/free"`. Emits the global `oauth-device-code` event when the flow begins so the UI can display the verification code while polling for approval.
  - `"openai"`: OpenAI Sign in with ChatGPT (SIWC) OAuth 2.0 + PKCE with dynamic local-app registration and zero hardcoded client secret; defaults to `baseUrl: "https://api.openai.com/v1"` and model `"gpt-5.4-mini"`. Requests the `chatgpt.tokens.use.direct` scope for eligible ChatGPT Plus, Pro, Go, and Business plans; refresh tokens use rolling rotation persisted in the OS keychain.
- Response:

```json
{
  "authMode": "oauth",
  "provider": "openrouter",
  "accountLabel": "user@example.com",
  "credentialRef": "oauth:openrouter:9f1c…",
  "expiresAt": 1798761600000
}
```

- Starts the provider's system-browser sign-in flow. Neither the client secret nor raw tokens are exposed to the frontend. Resolves after browser approval completes (callback for OpenRouter/OpenAI, device-code polling for Kilo) and the token is stored in the OS keychain.
- `authMode`: always `"oauth"`.
- `provider`: echoes the normalized canonical provider ID (`"openrouter"`, `"kilo"`, or `"openai"`), including when the request used an alias.
- `accountLabel`: human-readable account label from the provider profile (for example email or account name).
- `credentialRef`: opaque keychain reference in the form `oauth:<provider>:<uuid>` (for example `"oauth:kilo:..."` or `"oauth:openai:..."`), usable by `provider_test_connection`, `provider_list_models`, and model execution. It is never a raw access or refresh token.
- `expiresAt`: Unix epoch milliseconds when the access token expires, or `null` when the provider does not issue an expiry.
- Errors: `INVALID_PROVIDER: …`, `OAUTH_CANCELLED: …`, `OAUTH_TIMEOUT: …`, `OAUTH_FAILED: …`, `KEYCHAIN_ERROR: …`

### auth_disconnect

- Status: draft
- Rust: `async fn auth_disconnect(app: AppHandle, request: AuthDisconnectRequest) -> Result<AuthDisconnectResponse, String>`
- Request:

```json
{
  "provider": "openrouter",
  "credentialRef": "oauth:openrouter:9f1c…"
}
```

- `provider`: provider ID string matching the stored credential.
- `credentialRef`: opaque reference returned by `auth_start_oauth` or stored in saved provider settings.
- Response:

```json
{
  "ok": true
}
```

- Removes the credential from the OS keychain and clears local OAuth state for that reference. Idempotent: disconnecting an already-absent credential returns `{ "ok": true }`.
- Errors: `INVALID_PROVIDER: …`, `KEYCHAIN_ERROR: …`

### provider_test_connection

- Status: draft
- Rust: `fn provider_test_connection(app: AppHandle, request: ProviderTestRequest) -> Result<ProviderTestResult, String>`
- Request:

```json
{
  "provider": "openrouter",
  "baseUrl": null,
  "apiKey": null,
  "credentialRef": "oauth:openrouter:9f1c…",
  "model": "openai/gpt-4o-mini",
  "authMode": "oauth"
}
```

- `provider`: required non-empty provider ID (for example `openrouter`, `kilo`, `openai`, `google`, `ollama`, `lmstudio`, `prism-local`, or an OpenAI-compatible provider ID).
- `baseUrl`: optional override endpoint URL; `null` uses the provider default or the detected local provider URL. For `prism-local`, `null` or the sentinel `"local://prism-qwen"` resolves to the managed `llama-server` loopback endpoint via `local_llm::ensure_started_for_tier`.
- `apiKey`: optional raw API key for an in-flight test; never persisted by this command. May be `null` when `credentialRef` or keyless/local auth is used.
- `credentialRef`: optional keychain reference from `auth_start_oauth` or saved provider settings.
- `model`: optional model ID to probe; `null` tests credentials/endpoint and reports the detected model when available. For `prism-local`, may be a Qwen 3.5 tier ID (`"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`) or a GGUF model ID.
- `authMode`: optional `"apiKey" | "oauth" | "none"`; `null` infers from the supplied credential fields.
- `kilo` defaults to `baseUrl: "https://ai-gateway.kilo.ai/api/v1"` and model `"kilo-auto/free"`; it supports both `"oauth"` (Kilo AI Gateway device-authorization `credentialRef`) and `"apiKey"` with `kilo_pat_...` or `kilo_bot_...` keys.
- `openai` defaults to `baseUrl: "https://api.openai.com/v1"` and supports both `"oauth"` (Sign in with ChatGPT `credentialRef`) and `"apiKey"`. OAuth requests refresh expired tokens automatically and recover from a single `401` response with one token-refresh retry.
- At least one of `apiKey`, `credentialRef`, or a keyless/local provider (`ollama`, `lmstudio`, `prism-local`) is required.
- When `provider` is `prism-local`, the command transparently auto-starts or reuses the managed `llama-server` loopback endpoint (via `local_llm::ensure_started_for_tier`) with zero cloud privacy prompts.
- Response:

```json
{
  "ok": true,
  "latencyMs": 412,
  "detectedModel": "openai/gpt-4o-mini",
  "error": null
}
```

- `ok`: `true` when the endpoint answered and authentication (if any) succeeded.
- `latencyMs`: non-negative round-trip latency in milliseconds; `0` when no request could be made.
- `detectedModel`: model ID reported by the provider or echoed from the request; otherwise `null`.
- `error`: `null` when `ok` is `true`; otherwise a human-readable failure message (network, HTTP status, auth, or model unavailable). Reachability/auth failures are returned as `ok: false` with `error`, not as a rejected command.
- Errors (rejected command): `INVALID_INPUT: …`, `MISSING_CREDENTIAL: …`, `UNSUPPORTED_PROVIDER: …`, `KEYCHAIN_ERROR: …`; for `prism-local`, local server start errors such as `MODEL_MISSING: …`, `MODEL_INVALID: …`, `PORT_UNAVAILABLE: …`, and `START_FAILED: …`

### provider_list_models

- Status: draft
- Rust: `fn provider_list_models(app: AppHandle, request: ProviderListModelsRequest) -> Result<ProviderModelsResponse, String>`
- Request (same credential/endpoint fields as `provider_test_connection`, without `model`):

```json
{
  "provider": "openrouter",
  "baseUrl": null,
  "apiKey": null,
  "credentialRef": "oauth:openrouter:9f1c…",
  "authMode": "oauth"
}
```

- Response:

```json
{
  "models": [
    {
      "id": "openai/gpt-4o-mini",
      "label": "GPT-4o mini",
      "supportsVision": true,
      "supportsTools": true
    }
  ]
}
```

- `models`: provider model catalog; empty array when the provider exposes no list.
- `models[].id`: model ID sent on chat/generation requests.
- `models[].label`: display label; falls back to `id`.
- `models[].supportsVision`: `true` when the provider/model metadata advertises image input.
- `models[].supportsTools`: `true` when the provider/model metadata advertises tool calling.
- When `provider` is `kilo`, the command defaults to `baseUrl: "https://ai-gateway.kilo.ai/api/v1"`, supports both `"oauth"` and `"apiKey"` (`kilo_pat_...` / `kilo_bot_...` keys), and pins `kilo-auto/free` as the first returned model (`models[0].id`).
- When `provider` is `openai`, the command defaults to `baseUrl: "https://api.openai.com/v1"` and supports both `"oauth"` (Sign in with ChatGPT) and `"apiKey"`. OAuth requests refresh expired tokens automatically and recover from a single `401` response with one token-refresh retry.
- When `provider` is `prism-local`, the command resolves transparently through the managed local Qwen 3.5 endpoint via `local_llm::ensure_started_for_tier` (accepting `baseUrl: null` or `"local://prism-qwen"` with no cloud credentials), returns the available Qwen 3.5 tier/GGUF model IDs, and shows zero cloud privacy prompts.
- Errors: `INVALID_INPUT: …`, `MISSING_CREDENTIAL: …`, `UNSUPPORTED_PROVIDER: …`, `PROVIDER_ERROR: …`, `KEYCHAIN_ERROR: …`; for `prism-local`, local server start errors such as `MODEL_MISSING: …`, `MODEL_INVALID: …`, `PORT_UNAVAILABLE: …`, and `START_FAILED: …`

### detect_local_providers

- Status: draft
- Rust: `fn detect_local_providers() -> Result<DetectLocalProvidersResponse, String>`
- Request: none (`invoke('detect_local_providers')`)
- Response:

```json
{
  "providers": [
    {
      "id": "ollama",
      "baseUrl": "http://127.0.0.1:11434",
      "models": ["qwen3.5:4b"],
      "available": true
    },
    {
      "id": "lmstudio",
      "baseUrl": "http://127.0.0.1:1234/v1",
      "models": [],
      "available": false
    }
  ]
}
```

- Always returns one entry per supported local provider: `id` is `"ollama" | "lmstudio"`.
- `baseUrl`: probed local OpenAI-compatible endpoint.
- `models`: model IDs discovered on the local server; empty array when `available` is `false`.
- `available`: `true` when the local server responded during this probe. Probe failures do not reject the command; they produce `available: false` with an empty `models` array.
- `prism-local` is a first-class built-in managed provider and is not included in this probe response; see `AI Providers`.
- Errors: `PROVIDER_ERROR: …` only for unexpected internal probe failures.

### local_llm_status

- Status: draft
- Rust: `async fn local_llm_status(app: AppHandle) -> Result<LocalLlmStatus, String>`
- Request: none (`invoke('local_llm_status')`)
- Response:

```json
{
  "modelId": "Qwen3.5-9B-Q4_K_M",
  "installed": false,
  "mmprojInstalled": false,
  "runtimeInstalled": false,
  "running": false,
  "endpointUrl": null,
  "downloading": false,
  "progress": 0.0,
  "sizeBytes": 0,
  "systemRamGb": 16,
  "recommendedTier": "qwen3.5-9b",
  "selectedTier": "qwen3.5-9b",
  "tiers": [
    {
      "id": "qwen3.5-4b",
      "label": "Qwen 3.5 4B",
      "minRamGb": 8,
      "weightsSizeBytes": 2740937888,
      "mmprojSizeBytes": 672423616,
      "installed": false,
      "mmprojInstalled": false,
      "recommended": false
    },
    {
      "id": "qwen3.5-9b",
      "label": "Qwen 3.5 9B",
      "minRamGb": 16,
      "weightsSizeBytes": 5680522464,
      "mmprojSizeBytes": 918166080,
      "installed": false,
      "mmprojInstalled": false,
      "recommended": true
    },
    {
      "id": "qwen3.5-35b-a3b",
      "label": "Qwen 3.5 35B-A3B",
      "minRamGb": 24,
      "weightsSizeBytes": 22016023168,
      "mmprojSizeBytes": 899283648,
      "installed": false,
      "mmprojInstalled": false,
      "recommended": false
    }
  ],
  "error": null
}
```

- Reports available RAM-tiered local Qwen 3.5 models (`qwen3.5-4b`, `qwen3.5-9b`, `qwen3.5-35b-a3b`), the pinned on-demand `llama-server` runtime, and each tier's optional `mmproj` vision projector. Never downloads, starts, or deletes anything.
- Top-level fields describe the currently selected tier:
  - `modelId`: stable local model ID for `selectedTier` (for example `"Qwen3.5-9B-Q4_K_M"` for `qwen3.5-9b`).
  - `installed`: `true` when the selected tier's Q4_K_M weights are present and verified on disk.
  - `mmprojInstalled`: `true` when the selected tier's optional vision projector (`mmproj`) is present and verified; vision analysis requires it.
  - `progress`: `0..=1` download progress for the selected tier; `1.0` when installed and not downloading, `0.0` when missing.
  - `sizeBytes`: installed size in bytes for the selected tier (weights plus installed `mmproj`); `0` when not installed.
- Shared fields:
  - `runtimeInstalled`: `true` when the pinned on-demand `llama-server` runtime binary for the host OS/arch is present and verified.
  - `running`: `true` when the local inference server process is up.
  - `endpointUrl`: OpenAI-compatible base URL while running (for example `http://127.0.0.1:11434/v1`), otherwise `null`.
  - `downloading`: `true` while a download job is active.
  - `error`: `null` unless the last operation failed, in which case a human-readable message.
- Tier recommendation:
  - `systemRamGb`: total system RAM in whole gigabytes used for the recommendation.
  - `recommendedTier`: tier ID recommended from RAM: `<= 12 GB` -> `"qwen3.5-4b"`, `13..=23 GB` -> `"qwen3.5-9b"`, `>= 24 GB` -> `"qwen3.5-35b-a3b"`.
  - `selectedTier`: currently selected tier ID (`"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`); defaults to `recommendedTier` when no selection is stored.
  - `tiers`: all supported tiers, in ascending size order. Each entry has:
    - `id`: `"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`.
    - `label`: display label (for example `"Qwen 3.5 9B"`).
    - `minRamGb`: minimum recommended RAM in gigabytes for the tier.
    - `weightsSizeBytes`: expected tier GGUF weights size in bytes.
    - `mmprojSizeBytes`: expected `mmproj` vision projector size in bytes.
    - `installed`: `true` when the tier's weights are present and verified on disk.
    - `mmprojInstalled`: `true` when the tier's `mmproj` vision projector is present and verified.
    - `recommended`: `true` only for the entry whose `id` equals `recommendedTier`.
- The managed `llama-server` reported by `running` and `endpointUrl` is the same server transparently resolved for the built-in `prism-local` provider via `local_llm::ensure_started_for_tier`.
- Errors: `STORAGE_ERROR: …` when the model directory cannot be inspected.

### local_llm_download

- Status: draft
- Rust: `async fn local_llm_download(app: AppHandle, request: LocalLlmDownloadRequest) -> Result<LocalLlmDownloadResponse, String>`
- Request:

```json
{
  "tierId": "qwen3.5-9b",
  "includeVision": true
}
```

- `tierId`: optional `"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`; defaults to `recommendedTier` when omitted or `null`.
- `includeVision`: boolean. `true` downloads the tier's Q4_K_M weights plus the matching `mmproj` vision projector; `false` downloads weights only.
- The download also fetches the pinned on-demand `llama-server` runtime binary for the host OS/arch if it is not yet installed (`runtimeInstalled: false`).
- Response:

```json
{
  "jobId": "download-job-uuid"
}
```

- Starts a background download and returns immediately. Progress is reported on `local-llm-download-progress` with `modelId`, `tierId`, `phase`, `stage`, `downloadedBytes`, `totalBytes`, `progress`, and `error`.
- If the requested tier's components and the pinned runtime are already installed, returns a job ID and emits a single `ready` progress event. If a download is already active, rejects with `DOWNLOAD_IN_PROGRESS: …`.
- Errors: `DOWNLOAD_IN_PROGRESS: …`, `DISK_SPACE: …`, `NETWORK_ERROR: …` (startup/preflight failures); download failures after acceptance are reported on the event with `phase: "error"`.

### local_llm_cancel_download

- Status: draft
- Rust: `async fn local_llm_cancel_download(app: AppHandle) -> Result<LocalLlmCancelDownloadResponse, String>`
- Request: none (`invoke('local_llm_cancel_download')`)
- Response:

```json
{
  "ok": true
}
```

- Cancels an active download and emits a final `local-llm-download-progress` event with `phase: "cancelled"`. Idempotent: returns `{ "ok": true }` when no download is active.
- Errors: `STORAGE_ERROR: …`

### local_llm_delete

- Status: draft
- Rust: `async fn local_llm_delete(app: AppHandle, request: Option<LocalLlmDeleteRequest>) -> Result<LocalLlmDeleteResponse, String>`
- Request (optional; omitted is equivalent to `{ "tierId": null }`):

```json
{
  "tierId": "qwen3.5-9b"
}
```

- `tierId`: optional `string | null`. Omitted or `null` deletes the currently selected/installed tier; otherwise deletes the specified tier (`"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`).
- Response:

```json
{
  "ok": true
}
```

- Stops the local server if running, then deletes the target tier's weights and `mmproj` projector. Idempotent: returns `{ "ok": true }` when nothing is installed for that tier.
- Errors: `MODEL_IN_USE: …` (a running server could not be stopped), `STORAGE_ERROR: …`

### local_llm_start

- Status: draft
- Rust: `fn local_llm_start(app: AppHandle, request: Option<LocalLlmStartRequest>) -> Result<LocalLlmStartResponse, String>`
- Request (optional; omitted is equivalent to `{ "tierId": null }`):

```json
{
  "tierId": "qwen3.5-9b"
}
```

- `tierId`: optional `string | null`. Omitted or `null` starts the currently selected/installed tier; otherwise starts the specified tier (`"qwen3.5-4b" | "qwen3.5-9b" | "qwen3.5-35b-a3b"`).
- Response:

```json
{
  "endpointUrl": "http://127.0.0.1:11434/v1",
  "modelId": "Qwen3.5-9B-Q4_K_M"
}
```

- Starts the local OpenAI-compatible inference server for the installed tier's model using the pinned `llama-server` runtime (including the vision projector when `mmproj` is installed). Returns once the server accepts connections; if already running, returns the current endpoint.
- `endpointUrl`: OpenAI-compatible base URL accepted by `provider_test_connection`, `provider_list_models`, and model execution.
- `modelId`: model served at `endpointUrl` for the started tier.
- Transparent `prism-local` resolution (`execute_model`, `execute_model_stream`, `provider_test_connection`, `provider_list_models`) auto-starts or reuses this same managed server through `local_llm::ensure_started_for_tier` using the requested Qwen 3.5 tier; callers do not need to call `local_llm_start` first. The `baseUrl` sentinel `"local://prism-qwen"` resolves to the returned `endpointUrl`.
- Errors: `MODEL_MISSING: …`, `MODEL_INVALID: …`, `PORT_UNAVAILABLE: …`, `START_FAILED: …`

### local_llm_stop

- Status: draft
- Rust: `async fn local_llm_stop(app: AppHandle) -> Result<LocalLlmStopResponse, String>`
- Request: none (`invoke('local_llm_stop')`)
- Response:

```json
{
  "ok": true
}
```

- Stops the local inference server. Idempotent: returns `{ "ok": true }` when not running.
- Errors: `STOP_FAILED: …`

### web_search_mcp_status

- Status: draft
- Rust: `async fn web_search_mcp_status(app: AppHandle) -> Result<WebSearchMcpStatus, String>`
- Request: none (`invoke('web_search_mcp_status')`)
- Response:

```json
{
  "enabled": true,
  "installed": true,
  "running": true,
  "nodeAvailable": true,
  "browserPath": "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "message": "Web search MCP is ready."
}
```

- `enabled`: whether the user has enabled `mrkrsl/web-search-mcp`.
- `installed`: whether the pinned `mrkrsl/web-search-mcp` package is installed in the app-managed runtime.
- `running`: whether the MCP server process is currently running.
- `nodeAvailable`: whether a usable Node.js runtime was detected.
- `browserPath`: path to the detected Chromium/Chrome browser executable used for search, or `null`.
- `message`: human-readable status or next-step hint.
- Read-only; never installs or starts the server.
- Errors: `STATUS_ERROR: …` only for unexpected internal failures; normal states are reported in the response.

### web_search_mcp_install

- Status: draft
- Rust: `fn web_search_mcp_install(app: AppHandle) -> Result<WebSearchMcpInstallResult, String>`
- Request: none (`invoke('web_search_mcp_install')`)
- Response:

```json
{
  "ok": true,
  "message": "Installed mrkrsl/web-search-mcp."
}
```

- Installs the pinned `mrkrsl/web-search-mcp` package into the app-managed runtime. Does not change the `enabled` setting.
- Recoverable failures (missing Node.js, download/install error) return `{ "ok": false, "message": "…" }` rather than rejecting.
- Errors (rejected command): `INSTALL_ERROR: …` only for unexpected internal failures.

### web_search_mcp_set_enabled

- Status: draft
- Rust: `fn web_search_mcp_set_enabled(app: AppHandle, request: WebSearchMcpSetEnabledRequest) -> Result<WebSearchMcpEnabledResult, String>`
- Request:

```json
{
  "enabled": true
}
```

- Response:

```json
{
  "enabled": true,
  "running": true
}
```

- Persists the `enabled` setting. Enabling starts the MCP server when the package is installed and Node.js is available; otherwise it returns `running: false` without error. Disabling stops the server and returns `{ "enabled": false, "running": false }`.
- Errors: `CONFIG_WRITE_FAILED: …`, `SERVER_START_FAILED: …`

### research_start

- Status: draft
- Rust: `async fn research_start(app: AppHandle, vault_path: String, collection_id: Option<String>, query: String, depth: String, include_web: bool, use_sources: bool, request_id: Option<String>, follow_up_of: Option<String>) -> Result<ResearchStart, String>`
- Request (flat Tauri arguments):

```json
{
  "vaultPath": "/vault",
  "collectionId": "collection-id-or-null",
  "query": "What causes osmosis?",
  "depth": "discover",
  "includeWeb": true,
  "useSources": true,
  "requestId": "client-request-id-or-null",
  "followUpOf": "earlier-session-id-or-null"
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `collectionId`: optional notebook/collection ID; required to use selected sources.
- `query`: non-empty research question.
- `depth`: `"discover" | "deep"` (`"discover"` is shown as "Quick"). Both values are supported; `"deep"` MUST NOT return `NOT_AVAILABLE` or be rejected as unavailable. Quick: up to 60 sources, up to 6 pages with thin passages read, 2 model calls. Deep: up to 120 sources, up to 16 pages read (well-described ones too), one or two rounds of gap searches (the first always makes at least 3 new searches), a 700-1200 word answer, at most 5 model calls.
- `includeWeb`: boolean. May be `false` when `useSources` is `true` (source-only research over the selected notebook); the backend MUST NOT require web access in that mode. At least one of `includeWeb` or `useSources` must be `true`.
- `useSources`: boolean; when `true`, selected notebook sources seed dedupe and ranking context and take part as numbered sources. Their text, titles and paths never go into a search query or the search planner.
- `followUpOf`: optional earlier session ID. Its question (and, without notebook sources, its answer) is context, and its cited sources are reused under their old numbers.
- `requestId`: optional client request ID echoed on research progress events.
- Response:

```json
{
  "jobId": "research-job-uuid",
  "sessionId": "research-session-uuid"
}
```

- Returns immediately after persisting the session and starting a detached worker. `research_get` reads the authoritative session state. Events, all with `jobId` and `sessionId`:
  - `research-phase` `{ phase, progress, detail? }`: `queued`, `planning`, `searching`, `reading`, `ranking`, `checking` (deep; `searching` can follow it), `writing`, `done` | `failed` | `cancelled`. `detail` says what is awaited, such as a provider limit.
  - `research-activity` `{ queries, stats, notices }`, whenever they change.
  - `research-candidates` `{ candidates }`, several times during a run; merge by `key`. A list whose candidates carry numbers is the complete list.
  - `research-answer` `{ text, done }`: the whole answer so far, at most 10 per second.
- `ResearchSession` also holds `answer` (Markdown, citations `[1]` or `[2][5]`), `answerState` (`none`|`writing`|`done`|`failed`), `answerError`, `queries`, `stats` (`{ found, sites, read, cited, seconds, kept }`: `found` counts every page seen, `kept` the sources in `candidates` (at most 60 Quick, 120 Deep, set at the last ranking), `read` the pages downloaded in full), `followUps`, `notices`, `followUpOf`, `unchecked` (`[start, end)` UTF-16 offsets in `answer` of statements with a figure found in none of the sources they cite). A run cancelled while writing keeps the text with `answerState: "done"`.
- `ResearchCandidate` also holds `n` (citation number, null until the last ranking), `publishedAt`, `passages` (up to 3 quotes as plain text without Markdown marks, 500 characters each), `cited`, `fullText`. The key of a web candidate is derived from its address.
- Search services: Parallel and Exa (keyless, over MCP), the user's SearXNG server when set (`researchSearxngUrl` in the app config), OpenAlex and Wikipedia; DuckDuckGo and Brave Search only when these give nothing. Strict Local blocks all of them.
- Errors: `"Enter a research question."`, `INVALID_INPUT: Enable web scanning or selected sources.`, `"Notebook not found"`, `"Invalid research depth"`, vault/storage errors. `NOT_AVAILABLE` is never returned for `depth: "deep"`.

### research_list / research_delete / research_save_report

- `research_list { vaultPath, limit? }` -> `[{ sessionId, query, depth, status, created, stats, followUpOf }]`, newest first (default 50).
- `research_delete { vaultPath, sessionId }` -> `null`. Removes the session only; saved notes and sources stay. Refused while it runs.
- `research_save_report { vaultPath, sessionId }` -> `{ path }`: one note under `Researched Sources/` with the question, answer and numbered sources.

### research_add_url_note

- `research_add_url_note { vaultPath, url }` -> `{ path, existing }`: reads one web page and saves it as a note under `Researched Sources/`, without a notebook. `path` is vault-relative.
- A page that already has a note under `Researched Sources/` (same address, or the address it redirects to) returns that note with `existing: true`; nothing is written.
- A private or loopback address written as such, `localhost`, a `.local` or `.internal` name and a scheme other than `http`/`https` are refused before the consent question ("Prism can't open private network addresses."), for `research_add_url` too.
- The same rules as `research_add_url`: public `http`/`https` addresses only (private and loopback addresses, cross-site redirects and embedded credentials are refused), the same consent question, HTML pages only, 2 MB.

### research_set_search_key / research_search_status

- `research_set_search_key { provider: "exa", key }` -> `null`; an empty key removes it. Stored in the system credential store and never returned.
- `research_search_status {}` -> `{ exaKey: boolean, searxngUrl: string }`.

### research_add_sources / research_create_notes / research_preview

- A source known only by its passages is read in full when it is added or saved (one consent question for all). If that fails, the passages are saved and the note says it is an excerpt. A source with no text at all is not saved or added; the others still are. `research_preview` shows the stored passages until then.
- `research_create_notes` -> `{ folder, paths, excerpts, unreadKeys }`: `excerpts` counts the saved sources that hold only the search excerpt, `unreadKeys` lists those with no text. With nothing to write, `folder` is empty and no folder is made.
- `research_add_sources` -> the notebook, plus `excerpts` and `unreadKeys` with the same meaning.
- Pages that keep their content back (bot check, demand for JavaScript or consent, access refusal, empty page) are errors, "The site did not let Prism read this page.", and are never cached. Cached or saved copies of such pages from earlier versions are treated as absent. Prism does not try to get past the block.
- Provider titles and passages lose HTML tags and reference markers, and entities are decoded; sessions saved earlier are cleaned when they are read.

### get_embedding_model_status

- Status: draft
- Rust: `async fn get_embedding_model_status(app: AppHandle) -> Result<EmbeddingModelStatus, String>`
- Request: none (`invoke('get_embedding_model_status')`)
- Response:

```json
{
  "state": "ready",
  "model": "embeddinggemma-300m",
  "source": "bundled",
  "dimensions": 768,
  "contextTokens": 2048,
  "indexedNotes": 124,
  "indexedBlocks": 890,
  "message": "Embedding model is ready."
}
```

- `state`: `"ready" | "downloading" | "missing" | "error"`.
- `model`: embedding model ID (`"embeddinggemma-300m"`), shared with semantic boundary segmentation and `get_structure_model_status`.
- `source`: optional additive `"bundled" | "cache" | "env"`; indicates where the EmbeddingGemma 300M ONNX files were resolved from:
  - `"env"`: `PRISM_GEMMA_MODEL_DIR` override;
  - `"bundled"`: read-only `<resource_dir>/resources/models/embeddinggemma`;
  - `"cache"`: `<app_cache>/embeddinggemma` (writable on-demand download cache).
  - Resolution order is `env`, then `bundled`, then `cache`. When no model directory resolves (for example `state` is `missing` or `error`), `source` may be omitted or `null`; frontends must tolerate its absence.
- `dimensions`: embedding vector dimension; `0` when unknown or missing.
- `contextTokens`: maximum input context in tokens; `0` when unknown or missing.
- `indexedNotes`: number of notes with stored embeddings in the active vault.
- `indexedBlocks`: number of blocks with stored embeddings in the active vault.
- `message`: human-readable status or error detail.
- Never starts a download or loads the model.
- Errors: `STORAGE_ERROR: …` when vault/embedding state cannot be read; model conditions are reported via `state` and `message`.

### scan_unlinked_mentions

- Status: draft
- Rust: `fn scan_unlinked_mentions(state: State<AppState>, app_handle: AppHandle, content: String, current_note_id: String, dictionary: Vec<(String, String)>) -> Vec<LinkMention>`
- Request (flat Tauri arguments):

```json
{
  "content": "Osmosis moves water across membranes. 🧪",
  "currentNoteId": "note-uuid",
  "dictionary": [["target-note-uuid", "Osmosis"], ["other-note-uuid", "Diffusion"]]
}
```

- `content`: note body to scan.
- `currentNoteId`: ID of the note being edited; mentions targeting this note are excluded.
- `dictionary`: array of `[targetNoteId, titleOrAlias]` pairs from `get_vault_dictionary`.
- Response:

```json
[
  {
    "target_note_id": "target-note-uuid",
    "matched_text": "Osmosis",
    "start": 0,
    "end": 7
  }
]
```

- Field names are legacy snake_case: `target_note_id`, `matched_text`, `start`, `end`.
- `start` is inclusive and `end` is exclusive. Both are UTF-16 code-unit indices into `content`, so JavaScript `content.slice(start, end)` and CodeMirror positions are safe for emoji and other non-BMP Unicode text.
- Mentions are ordered by `start` ascending and capped at 500 per note.
- The scan is infallible; backlink/graph resynchronization is best-effort and never fails the scan (returns `[]` when the dictionary has no match).

### rename_topic_tag

- Status: implemented
- Rust: `fn rename_topic_tag(app: AppHandle, request: RenameTopicTagRequest) -> Result<RenameTopicTagResponse, String>`
- Request:

```json
{
  "oldTag": "biology",
  "newTag": "life-sciences"
}
```

- `oldTag`: existing topic tag to rename; non-empty after trimming. A leading `@` or `#` is stripped before matching; matching existing tags is case-insensitive.
- `newTag`: replacement tag; non-empty after trimming, with a leading `@` or `#` stripped. If `newTag` already exists, notes carrying `oldTag` are merged into it; duplicate tags on the same note collapse to one.
- Response:

```json
{
  "updatedNotes": 3
}
```

- `updatedNotes`: number of notes modified in the active vault.
- Errors: `INVALID_INPUT: …`, `VAULT_CHANGED: …`, storage/write errors.
- Limits: no fixed note-count limit. The rename runs in chunks, each taking the operations lock briefly, and emits one `vault-tree-resync` (`topic-rename`) at the end.

### index_vault

- Status: implemented
- Rust: `async fn index_vault(app_handle: AppHandle, vault_path: String) -> Result<IndexedVault, String>`
- Request (flat Tauri arguments: `invoke('index_vault', { vaultPath })`):

```json
{
  "vaultPath": "C:/Vault"
}
```

- `vaultPath`: vault root. It is resolved to a canonical root (mapped drives, symlinks, UNC spellings) and the vault is activated before indexing.
- Response (`IndexedVault`, `camelCase`): `files` (note metadata, no contents), `folders` (every folder under the vault), and `vaultPath` (the canonical root; the frontend must reuse it for later commands).
- Runs as a tracked background job on a blocking thread, rebuilds the SQLite graph as a side effect, and resumes pending embeddings afterwards.
- Errors: plain `String` messages from path resolution, activation and the indexer. No stable `CODE:` prefix is guaranteed.
- Limits: returns metadata only; note contents never cross IPC.
- TypeScript: `indexVault(vaultPath: string): Promise<IndexedVault>`.

### get_backlinks_for_note

- Status: implemented
- Rust: `async fn get_backlinks_for_note(app_handle: AppHandle, note_path: String) -> Result<Vec<BacklinkInfo>, String>`
- Request (flat Tauri arguments: `invoke('get_backlinks_for_note', { notePath })`):

```json
{
  "notePath": "C:/Vault/Loose.md"
}
```

- Response: array of `BacklinkInfo` with **snake_case** keys (a documented exception to the camelCase convention; the TypeScript mirror `BacklinkInfo` in `src/services/linkerService.ts` uses the same keys): `source_path`, `source_title`, `start_line` and `end_line` (1-based start and end lines of the matched mention in the source note), `matched_text` (string or `null`).
- Returns the incoming backlinks of the active vault's note only. The whole graph never crosses IPC.
- Errors: the error string from the active-vault lookup or the database. No stable `CODE:` prefix is guaranteed.
- Limits: one note per call; no paging.
- TypeScript: `getBacklinksForNote(notePath: string): Promise<BacklinkInfo[]>` in `src/services/linkerService.ts`.

### Bundled Chatterbox-Nano model resolution

Applies to `get_podcast_tts_status`, `study_preview_voice`, and `study_generate_podcast_audio`.

- Read-only model weights resolve from the first candidate that contains all 10 Chatterbox-Nano model files at their expected sizes, in order:
  1. `PRISM_CHATTERBOX_DIR` (development/test override)
  2. `<resource_dir>/resources/models/chatterbox-nano`
  3. `<resource_dir>/models/chatterbox-nano`
  4. `<executable-dir>/resources/models/chatterbox-nano`
  5. `<app_cache>/tts/chatterbox-nano` (fallback, downloaded on demand in unbundled/dev builds)
- Writable cache is always `<app_cache>/tts/chatterbox-nano`. Preview samples (`previews-v2/<voiceId>.wav`) always read and write there, never inside the read-only bundled weights directory (installed app bundles may be read-only).
- The recorded voice clips that Chatterbox-Nano clones (`src-tauri/resources/voices/<voiceId>.wav`) are compiled into the app. They must be real speech of 5–10 seconds.
- When complete bundled weights are present, no network request is made. Otherwise missing model files are downloaded into `<app_cache>/tts/chatterbox-nano` while emitting `podcast-tts-progress` events.

### get_podcast_tts_status

- Status: draft
- Rust: `async fn get_podcast_tts_status(app: AppHandle) -> Result<PodcastTtsStatus, String>`
- Request: none (`invoke('get_podcast_tts_status')`)
- Response:

```json
{
  "state": "ready",
  "model": "chatterbox-nano-110m-onnx",
  "voices": [
    {
      "id": "narrator-us",
      "name": "Narrator",
      "role": "host",
      "sampleAvailable": true
    }
  ],
  "message": "Podcast TTS is ready."
}
```

- `state`: `"ready" | "missing" | "downloading" | "error"`. `"ready"` when complete weights resolve from a bundled candidate or the writable cache.
- `model`: always `"chatterbox-nano-110m-onnx"` for Chatterbox-Nano multi-speaker podcast synthesis.
- `voices`: available voice profiles; `id` is sent as `voiceId` to `study_generate_podcast_audio` and `study_preview_voice`; `role` is the intended podcast role (for example `host`, `guest`, or `narrator`); `sampleAvailable` is `true` in `ready`, `missing`, and `downloading` states (voice previews trigger automatic model download/synthesis) and `false` only in `error`.
- `message`: human-readable status or error detail.
- Never downloads the model or generates audio.
- Errors: `STORAGE_ERROR: …`; model conditions are reported via `state` and `message`.

### study_generate_podcast_audio

- Status: draft
- Rust: `fn study_generate_podcast_audio(app: AppHandle, request: StudyGeneratePodcastAudioRequest) -> Result<PodcastAudioResult, String>`
- Request:

```json
{
  "vaultPath": "/vault",
  "artifactId": "podcast-artifact-id",
  "speakers": [
    { "speakerId": "Host", "voiceId": "narrator-us" },
    { "speakerId": "Guest", "voiceId": "guest-uk" }
  ],
  "requestId": "client-request-id"
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` prefixes.
- `artifactId`: podcast artifact ID in the vault's study library; its transcript is synthesized.
- `speakers`: non-empty list mapping transcript `speakerId` values to TTS `voiceId` values. Every speaker in the transcript must have a mapping; duplicate `speakerId` entries or unknown `voiceId` values are rejected.
- `requestId`: client request ID echoed on `study-task-progress` events.
- Response:

```json
{
  "artifactId": "podcast-artifact-id",
  "audioPath": "C:\\Vaults\\Research\\.prism\\study\\media\\podcast-artifact-id.mp3",
  "durationSec": 312.4,
  "sizeBytes": 4997120
}
```

- `audioPath`: normalized absolute path to the generated MP3 under `<vault>/.prism/study/media/`; Windows `\\?\` verbatim prefixes are stripped.
- `durationSec`: duration of the generated audio in seconds.
- `sizeBytes`: generated MP3 size in bytes.
- Emits `study-task-progress` events with `progress` and optional `stage`, `currentSegment`, and `totalSegments` while synthesizing multi-speaker segments.
- Uses bundled read-only weights when available; otherwise downloads on demand into the writable cache and emits `podcast-tts-progress` events.
- Errors: `TTS_NOT_READY: …`, `INVALID_INPUT: …`, `NOT_FOUND: …`, `VAULT_CHANGED: …`, `GENERATION_FAILED: …`, `"Operation cancelled"`.

### study_podcast_audio

- Status: draft
- Rust: `async fn study_podcast_audio(app: AppHandle, vault_path: String, id: String) -> Result<tauri::ipc::Response, String>`
- Request: `{ "vaultPath": "...", "id": "podcast-artifact-id" }`
- Response: `ArrayBuffer` with the saved MP3 bytes. Replaces the `audio` action of `study_request`, which sent a JSON number array.
- Errors: `Err(String)` when the artifact does not exist or has no saved audio.

### study_preview_voice

- Status: draft
- Rust: `fn study_preview_voice(app: AppHandle, request: StudyPreviewVoiceRequest) -> Result<Vec<u8>, String>`
- Request:

```json
{
  "voiceId": "narrator-us"
}
```

- `voiceId`: voice profile ID from `get_podcast_tts_status`.
- Response: `number[]` — a JSON array of unsigned bytes (`0..=255`) forming a complete WAV preview clip (16-bit PCM) for the voice:

```json
[82, 73, 70, 70, 36, 0, 0, 0, 87, 65, 86, 69]
```

- Preview samples are cached at `<app_cache>/tts/chatterbox-nano/previews-v2/<voiceId>.wav` (always writable cache, never the read-only bundled weights directory). Missing models are downloaded on demand in dev builds, emitting `podcast-tts-progress`.
- Errors: `TTS_NOT_READY: …`, `INVALID_INPUT: …` (unknown or unavailable voice), `TTS_FAILED: …`

### prepare_document_import

- Status: draft
- Rust: `fn prepare_document_import(app: AppHandle, window: Window, request: PrepareRequest) -> Result<ImportSummary, String>`
- Request:

```json
{
  "kind": "file",
  "value": "C:\\Docs\\paper.pdf",
  "method": "yt-dlp",
  "savedRevision": null,
  "folder": "Imports",
  "ocrMode": "adaptive",
  "videoVisualAnalysis": "ocr",
  "webCrawlScope": "single",
  "maxSublinks": 15
}
```

- `kind`: `"file" | "url"`.
- `value`: absolute file path or URL; for `"file"` it may include a trailing `|<source id>` locator suffix.
- `method`: extractor method (for example `"yt-dlp"` or the installed document extractor).
- `savedRevision`: optional cached document revision ID to reuse instead of re-extracting; `null` when not reusing.
- `folder`: vault-relative destination folder; `""` means vault root. The folder must already exist.
- `ocrMode`: `"off" | "adaptive" | "on"`, default `"adaptive"`.
  - `off`: disables optional OCR for text-bearing documents.
  - `adaptive`: runs OCR only where needed (scanned pages, image-only content).
  - `on`: runs OCR on all supported pages/images.
  - In every mode, image files and image-only PDF pages always run OCR via the fast ONNX RapidOCR runtime because they have no text layer.
- `videoVisualAnalysis`: `"off" | "ocr" | "vision" | "ocr_and_vision"`, default `"ocr"`.
  - `off`: no video frame extraction or visual analysis (audio/transcript only).
  - `ocr`: extracts scene-change keyframes (plus a `30s` periodic fallback interval for gradual visual changes, deduplicated across the full duration via perceptual `dHash` and evenly capped to `<= 40` frames) and runs batched on-frame RapidOCR only.
  - `vision`: extracts scene-change keyframes plus a `30s` periodic fallback interval for gradual visual changes (`dHash` deduplicated across the full timeline, evenly capped to `<= 40` frames) and analyzes keyframes directly with the configured AI vision model (`models.routes.VIDEO_VISION`, managed `prism-local` Qwen 3.5 with `mmproj` auto-started on demand, or a vision-capable cloud/local provider) **without** running RapidOCR. Supplies video/chapter titles, surrounding `±20s` spoken transcript segments, and prior-frame visual continuity so the model explains the meaning, visual demonstrations, diagrams/charts/code/UI actions, and key on-screen text in context. When no vision model is available or all vision requests fail, it degrades gracefully to `ocr` behavior and records a warning in the staged preview.
  - `ocr_and_vision`: extracts scene-change keyframes plus a `30s` periodic fallback interval for gradual visual changes (`dHash` deduplicated across the full timeline, evenly capped to `<= 40` frames), runs batched on-frame RapidOCR, and runs context-aware AI vision across the deduplicated visual blocks (passing detected OCR text as grounding context rather than skipping frames with `>= 12` OCR words). Degrades to `ocr` with a warning when no vision model is available.
- `webCrawlScope`: optional `"single" | "sublinks"`, default `"single"`. When `"sublinks"` is set on a webpage URL, the extractor crawls same-host meaningful sub-links filtered with chunked `embeddinggemma-300m` semantic scoring (or TF-IDF fallback if unavailable) and stages the seed page plus accepted sub-pages.
- `maxSublinks`: optional `number`, default `15`, server-clamped `1..=30`; maximum number of accepted sub-links when `webCrawlScope` is `"sublinks"`.
- Response:

```json
{
  "id": "import-id",
  "title": "paper",
  "state": "review",
  "revision": "revision-id",
  "outputs": 1,
  "needsRefresh": false,
  "batchId": null,
  "batchLabel": null
}
```

- Creates a staged review import; never publishes notes directly. Use `get_document_preview` and `commit_document_import` to review and approve.
- `state`: staged import state (`"review"` for a new plan).
- `outputs`: number of planned output notes.
- `needsRefresh`: `true` when the vault changed since the plan was created.
- `batchId` / `batchLabel`: `null` for a single import; batch identifiers when created by a single-item batch.
- Errors: `"Unsupported source kind"`, `INVALID_INPUT: …`, `CONFLICT: …` (destination/source changed or invalid folder), `LIMIT: …`, extraction errors.

### prepare_document_batch

- Status: draft
- Rust: `fn prepare_document_batch(app: AppHandle, window: Window, request: BatchPrepareRequest) -> Result<BatchPrepareResult, String>`
- Request:

```json
{
  "files": ["C:\\Docs\\paper.pdf"],
  "folders": ["C:\\Docs\\videos"],
  "urls": ["https://example.com/article"],
  "includeSubfolders": true,
  "method": "yt-dlp",
  "folder": "Imports",
  "ocrMode": "adaptive",
  "videoVisualAnalysis": "ocr",
  "webCrawlScope": "single",
  "maxSublinks": 15
}
```

- `files`: absolute file paths to import; may be empty when `folders` or `urls` is non-empty.
- `folders`: absolute folders to scan; may be empty when `files` or `urls` is non-empty.
- `urls`: optional `string[]`, default `[]`; accepts mixed YouTube and webpage URLs alongside optional `files` and `folders`. At least one of `files`, `folders`, or `urls` must be non-empty.
- `includeSubfolders`: boolean, default `true`; recursively scans each folder when `true`.
- `method`: extractor method applied to every source.
- `folder`: vault-relative destination folder for all imports; must already exist.
- `ocrMode`: `"off" | "adaptive" | "on"`, default `"adaptive"`; same semantics as `prepare_document_import` (image files and image-only PDF pages always run OCR via fast ONNX RapidOCR). Legacy `ocr: "A" | "O" | "N"` is accepted when `ocrMode` is absent and maps to `"adaptive"`, `"on"`, and `"off"` respectively; new callers send `ocrMode`.
- `videoVisualAnalysis`: `"off" | "ocr" | "vision" | "ocr_and_vision"`, default `"ocr"`; same semantics as the upgraded `prepare_document_import` (scene-change + `30s` periodic fallback keyframes, `dHash` deduplication and `<= 40`-frame cap, batched on-frame RapidOCR, and optional context-aware AI vision via `models.routes.VIDEO_VISION` or a fallback vision model).
- `webCrawlScope`: optional `"single" | "sublinks"`, default `"single"`; same semantics as `prepare_document_import` (applies to webpage URLs).
- `maxSublinks`: optional `number`, default `15`, server-clamped `1..=30`; same semantics as `prepare_document_import`.
- Response:

```json
{
  "batchId": "batch-id",
  "batchLabel": "paper",
  "imports": [
    {
      "id": "import-id",
      "title": "paper",
      "state": "review",
      "revision": "revision-id",
      "outputs": 1,
      "needsRefresh": false,
      "batchId": "batch-id",
      "batchLabel": "paper",
      "source": "C:\\Docs\\paper.pdf",
      "destination": "Imports/paper.md",
      "cached": false
    }
  ],
  "failures": [],
  "skipped": []
}
```

- `imports[].source`: original absolute source path.
- `imports[].destination`: vault-relative planned destination of the primary output.
- `imports[].cached`: `true` when the import plan reused a cached extraction/revision.
- `failures` / `skipped`: arrays of `{ "source": "…", "error": "…" }` for sources that failed or were unsupported/excluded; these do not reject the batch.
- Each accepted item is a staged review import; nothing is published until `commit_document_batch` / `commit_document_import`.
- Errors: `CONFLICT: …` (destination folder invalid or vault changed), `"No supported files were selected"`, `"No files could be prepared: …"`, `"Batch extraction failed: …"`, `"Batch import failed: …"`, `LIMIT: …`

## Custom Fonts

Custom fonts extend the app-wide font picker with user-imported `.ttf`, `.otf`, and `.woff2` files. Imported font files are stored at `<appDataDir>/fonts/<id>.<ext>` and indexed in `<appDataDir>/fonts/manifest.json`. These commands are additive and do not alter existing font-setting commands.

### CustomFontEntry

Shared entry shape used by `list_custom_fonts` and returned by `import_custom_font`:

```json
{
  "id": "font_a1b2c3d4",
  "family": "IBM Plex Sans",
  "fileName": "IBMPlexSans-Regular.woff2",
  "format": "woff2",
  "sizeBytes": 48210
}
```

- `id`: stable custom font ID (for example `font_a1b2c3d4`) used by `read_custom_font_data` and `delete_custom_font`.
- `family`: font family name parsed from the font metadata.
- `fileName`: original file name at import time.
- `format`: `"ttf" | "otf" | "woff2"`.
- `sizeBytes`: stored font file size in bytes.

### list_custom_fonts

- Status: draft
- Rust: `async fn list_custom_fonts(app: AppHandle) -> Result<CustomFontListResponse, String>`
- Request (no args; `invoke('list_custom_fonts')`):

```json
{}
```

- Response:

```json
{
  "fonts": [
    {
      "id": "font_a1b2c3d4",
      "family": "IBM Plex Sans",
      "fileName": "IBMPlexSans-Regular.woff2",
      "format": "woff2",
      "sizeBytes": 48210
    }
  ]
}
```

- `fonts`: array of `CustomFontEntry` objects from `<appDataDir>/fonts/manifest.json`; empty array when no custom fonts are imported.
- Errors: `STORAGE_ERROR: …` when the fonts directory or manifest cannot be read.

### import_custom_font

- Status: draft
- Rust: `fn import_custom_font(app: AppHandle, request: ImportCustomFontRequest) -> Result<Option<CustomFontEntry>, String>`
- Request:

```json
{
  "path": "C:/path/to/MyFont.ttf"
}
```

- `path`: optional `string | null`. When omitted or `null`, the backend opens the native OS file picker filtered to `ttf`, `otf`, and `woff2`; the command returns `null` if the user cancels the picker.
- Alternative request (opens the native OS file picker):

```json
{
  "path": null
}
```

- Validation:
  - Extension must be `ttf | otf | woff2` (one of `.ttf`, `.otf`, `.woff2`).
  - Binary magic header validated (`00 01 00 00` / `true`, `OTTO`, `wOF2`): TrueType `00 01 00 00` or `true`, OpenType `OTTO`, or WOFF2 `wOF2`.
  - Maximum file size is 25 MB.
  - The font is stored at `<appDataDir>/fonts/<id>.<ext>` and recorded in `<appDataDir>/fonts/manifest.json`.
- Response (`CustomFontEntry | null`), imported:

```json
{
  "id": "font_a1b2c3d4",
  "family": "IBM Plex Sans",
  "fileName": "IBMPlexSans-Regular.woff2",
  "format": "woff2",
  "sizeBytes": 48210
}
```

- Response when the native file picker is cancelled:

```json
null
```

- Errors: `INVALID_INPUT: …` (missing/invalid path or unsupported extension), `INVALID_FONT: …` (binary magic header validation failed), `LIMIT: …` (file exceeds 25 MB), `STORAGE_ERROR: …` (copy or manifest write failed).

### read_custom_font_data

- Status: draft
- Rust: `async fn read_custom_font_data(app: AppHandle, request: ReadCustomFontDataRequest) -> Result<CustomFontData, String>`
- Request:

```json
{
  "id": "font_a1b2c3d4"
}
```

- `id`: custom font ID from `list_custom_fonts` or `import_custom_font`.
- Response:

```json
{
  "id": "font_a1b2c3d4",
  "family": "IBM Plex Sans",
  "format": "woff2",
  "dataBase64": "d09GMgABAAAAAA..."
}
```

- `dataBase64`: standard base64-encoded bytes of the stored font file (`.ttf`, `.otf`, or `.woff2`).
- Errors: `INVALID_INPUT: …` (empty id), `NOT_FOUND: …` (unknown id), `STORAGE_ERROR: …` (manifest or font file unreadable).

### delete_custom_font

- Status: draft
- Rust: `async fn delete_custom_font(app: AppHandle, request: DeleteCustomFontRequest) -> Result<CustomFontDeleteResponse, String>`
- Request:

```json
{
  "id": "font_a1b2c3d4"
}
```

- `id`: custom font ID to remove.
- Response:

```json
{
  "ok": true
}
```

- Removes `<appDataDir>/fonts/<id>.<ext>` and its entry from `<appDataDir>/fonts/manifest.json`. Idempotent: returns `{ "ok": true }` when the id is already absent.
- Errors: `INVALID_INPUT: …` (empty id), `STORAGE_ERROR: …` (font file or manifest removal failed).

## High-Scale Vault, Relocation & Graph Accuracy

Additive events and commands supporting 1M-note vaults, incremental vault tree updates, instant virtual relocations, atomic note splits, batched reference resolution, and canonical disambiguated graph links. Existing commands and payloads remain backward compatible; new fields are additive and optional unless stated.

### vault-tree-delta

- Emitted by: single-note and folder mutations, atomic note splits (`apply_note_split`), virtual relocations (`relocate_vault_entry`), and background stat-reconciliation deltas, so the frontend updates incrementally without calling `index_vault`.
- Channel: `vault-tree-delta`
- Payload (`camelCase`):

```json
{
  "vaultPath": "C:/Vault",
  "revision": 42,
  "graphVersion": 19,
  "kind": "created",
  "addedNotes": [
    {
      "path": "C:/Vault/FolderA/Note.md",
      "relativePath": "FolderA/Note.md",
      "title": "Note",
      "updatedAt": 1735000000
    }
  ],
  "removedPaths": ["C:/Vault/Old.md"],
  "movedEntries": [
    {
      "kind": "folder",
      "oldRelativePath": "BigFolder",
      "newRelativePath": "Archive/BigFolder"
    }
  ],
  "addedFolders": ["FolderA", "Archive/BigFolder"],
  "removedFolders": ["BigFolder"]
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` verbatim prefixes.
- `revision`: monotonic vault tree revision counter (`u64`); events may be delivered more than once, so ignore deltas with a revision at or below the last applied revision.
- `graphVersion`: current monotonic graph structural version counter (`u64`), matching `get_graph_version` and `GraphPayload.version`.
- `kind`: `"created" | "deleted" | "moved" | "split" | "reconciled"`.
- `addedNotes`: created or reconciled notes: `{ path, relativePath, title, updatedAt }`. `path` is a normalized absolute path; `relativePath` uses `/` separators; `updatedAt` is the note's last-modified Unix timestamp in seconds.
- `removedPaths`: normalized absolute note paths removed from the vault index.
- `movedEntries`: moved notes or folders: `{ kind, oldRelativePath, newRelativePath }` with `kind: "note" | "folder"` and `/`-separated vault-relative paths.
- `addedFolders`: `/`-separated vault-relative folder paths added to the vault tree.
- `removedFolders`: `/`-separated vault-relative folder paths removed from the vault tree.
- Emission is best-effort telemetry; command responses remain authoritative. After a reconnect or missed revision gap, callers resync with `get_vault_tree_snapshot`.
- TypeScript:

```ts
interface VaultTreeDelta {
  vaultPath: string;
  revision: number;
  graphVersion: number;
  kind: 'created' | 'deleted' | 'moved' | 'split' | 'reconciled';
  addedNotes: Array<{
    path: string;
    relativePath: string;
    title: string;
    updatedAt: number;
  }>;
  removedPaths: string[];
  movedEntries: Array<{
    kind: 'note' | 'folder';
    oldRelativePath: string;
    newRelativePath: string;
  }>;
  addedFolders: string[];
  removedFolders: string[];
}
```

### vault-relocation-progress

- Emitted by: the background physical relocation worker while draining physical moves, chunked SQLite path updates, and incoming wikilink rewrites.
- Channel: `vault-relocation-progress`
- Payload (`camelCase`):

```json
{
  "relocationId": "reloc_01be23",
  "vaultPath": "C:/Vault",
  "kind": "folder",
  "oldRelativePath": "BigFolder",
  "newRelativePath": "Archive/BigFolder",
  "state": "updating_index",
  "movedItems": 42000,
  "totalItems": 100000,
  "error": null
}
```

- `relocationId`: opaque relocation ID returned by `relocate_vault_entry`.
- `vaultPath`: active vault path, normalized without Windows `\\?\` verbatim prefixes.
- `kind`: `"note" | "folder"`.
- `oldRelativePath` / `newRelativePath`: `/`-separated vault-relative source and destination paths.
- `state`: `"pending" | "moving_fs" | "updating_index" | "rewriting_links" | "done" | "failed"`.
- `movedItems`: non-negative count of items processed so far in this relocation (monotonic within a relocation).
- `totalItems`: total number of items covered by the relocation.
- `error`: `null` unless `state` is `"failed"`, in which case a human-readable failure message.
- Terminal states are `"done"` and `"failed"`. Events are best-effort telemetry; `vault-tree-delta` and subsequent `get_vault_tree_snapshot` / `get_graph` reads reflect the authoritative state.
- TypeScript:

```ts
type VaultRelocationState =
  | 'pending'
  | 'moving_fs'
  | 'updating_index'
  | 'rewriting_links'
  | 'done'
  | 'failed';

interface VaultRelocationProgress {
  relocationId: string;
  vaultPath: string;
  kind: 'note' | 'folder';
  oldRelativePath: string;
  newRelativePath: string;
  state: VaultRelocationState;
  movedItems: number;
  totalItems: number;
  error: string | null;
}
```

### open_vault

- Status: implemented
- Rust: `async fn open_vault(app_handle: AppHandle, vault_path: String, sequence: Option<u64>) -> Result<OpenedVault, String>`
- Request: `invoke('open_vault', { vaultPath, sequence })`
- Response: `{ "vaultPath": "C:/Vault" }`, the canonical vault root. Persist it when it differs.
- Makes the vault active without reading its notes or listing them. Call it before `get_vault_tree_snapshot`, `start_watching_vault` and the graph commands. The legacy tag pass of old vaults runs in the background.
- `sequence`: a number that increases with every call of the app. A request older than one already received is refused.
- Stored roots of other vaults are resolved off-thread within 2 seconds in total; one that does not answer counts as a different vault.
- Errors: `SUPERSEDED: …` (a newer request replaced this one; ignore it), otherwise a readable message (folder missing, drive unavailable, storage error) that the app shows with a retry.
- Indexing never activates a vault. Background and watcher indexing of a vault that is no longer active stops.
- Background failures arrive as `vault-index-progress` with `phase: "error"` and `error: string` (`null` for every other phase).
- `index_vault` response additions: `totalNotes: number` and `truncated: boolean`. Above 10,000 notes `truncated` is `true` and `files` and `folders` are empty; page through `get_vault_tree_snapshot` instead.
- TypeScript:

```ts
interface OpenedVault {
  vaultPath: string;
}
```

### get_vault_tree_snapshot

- Status: implemented
- Rust: `fn get_vault_tree_snapshot(app: AppHandle, vault_path: String, parent_relative_path: Option<String>, offset: Option<usize>, limit: Option<usize>, cursor: Option<String>, rescan: Option<bool>) -> Result<VaultTreeSnapshot, String>` (async)
- Request (`invoke('get_vault_tree_snapshot', { vaultPath, parentRelativePath, offset, limit, cursor, rescan })`):

```json
{
  "vaultPath": "C:/Vault",
  "parentRelativePath": null,
  "offset": 0,
  "limit": 500,
  "cursor": null
}
```

- `vaultPath`: active vault path (`string`).
- `parentRelativePath`: optional `string | null`; `null` or `""` queries vault root direct notes.
- `offset`: optional `number | null`, default `0`.
- `limit`: optional `number | null`, default `500`, server-clamped `1..=5000`.
- `cursor`: optional opaque `string | null` from a previous page's `nextCursor`; when present, `offset` is ignored. Pages never skip or repeat notes when the vault changes between pages.
- `rescan`: optional `boolean | null`, default `false`. Pass `true` only for the user's Refresh action.
- A root read (`parentRelativePath` empty, `offset` 0, no `cursor`) starts a file-stat pass when the vault has at most 10,000 notes. Above that it starts one only when: the first index is unfinished; `rescan` is `true`; no pass has completed since the vault was opened; the watcher is not running on the vault; changes may have been missed since the last pass (watcher stopped, errored or overflowed, on Windows a burst of 100 or more events, a failed relocation, or an app write that left the tree behind); or the last pass is older than `max(10 minutes, 20 x its duration)`. A full pass also puts back a note stored under the wrong folder, without reading it, and then emits `vault-tree-resync` (`bulk`).
- Response (`VaultTreeSnapshot`, `camelCase`):

```json
{
  "totalNotes": 1000000,
  "totalFolders": 4200,
  "indexedFromCache": true,
  "reconciling": true,
  "graphVersion": 19,
  "folders": [
    {
      "relativePath": "folder1",
      "parentRelativePath": "",
      "name": "folder1",
      "directFolderCount": 2,
      "directNoteCount": 0,
      "directItemCount": 2
    }
  ],
  "notes": [
    {
      "path": "C:/Vault/Welcome.md",
      "relativePath": "Welcome.md",
      "title": "Welcome",
      "updatedAt": 1735000000
    }
  ],
  "nextOffset": null,
  "nextCursor": null
}
```

- `totalNotes` / `totalFolders`: total notes and folders in the vault index.
- `indexedFromCache`: `false` until the first index of a vault has completed, also after the app was closed or the index failed midway: `totalNotes`, `folders` and `notes` then cover only what is written so far. Reading the vault resumes the index, and when it ends the backend emits `vault-tree-resync`. Vaults indexed by older builds count as complete.
- `reconciling`: `true` while background stat-first `(mtime_ns, size_bytes)` reconciliation is scheduled or running for the vault.
- A failed background index emits `vault-index-progress` with `phase: "error"` (see `open_vault`). A first index of up to 500 notes runs inside this command and returns its error instead.
- `graphVersion`: monotonic graph structural version (`u64`), matching `get_graph_version`.
- `folders[]`: folder entries with `relativePath` (`/`-separated vault-relative path), `parentRelativePath` (`""` for direct children of the vault root), `name` (folder basename), `directFolderCount`, `directNoteCount`, and `directItemCount`.
- `directItemCount` equals `directFolderCount + directNoteCount` and counts direct children only: direct subfolders plus direct `.md` notes, excluding `.prism`, `.git`, `note metadata`, and dotfiles.
- `folders` is populated when querying the root (`parentRelativePath` is `null` or `""`) at `offset == 0` so the sidebar can render the full folder tree and `"items"` badges immediately (`< 50 ms`) from the SQLite cache; `folders` is omitted or empty (`[]`) for child-folder queries or `offset > 0` note pages.
- `notes[]`: paged direct notes of the requested folder (or vault root): `{ path, relativePath, title, updatedAt }`; `path` is normalized absolute, `relativePath` uses `/` separators, and `updatedAt` is the last-modified Unix timestamp in seconds.
- `nextOffset`: next `offset` for `notes`, or `null` when this page is the last.
- `nextCursor`: opaque cursor for the next page, or `null` when this page is the last.
- A root read that is due for a pass (see `rescan`) spawns non-blocking stat-first `(mtime_ns, size_bytes)` background reconciliation, reading only changed files (never full vault contents) and emitting `vault-tree-delta` with `kind: "reconciled"` if changes are discovered.
- Errors: `INVALID_INPUT: …` (missing/invalid `vaultPath` or `parentRelativePath` escaping the vault), `VAULT_CHANGED: …` (vault no longer matches the active vault scope), `STORAGE_ERROR: …` (SQLite index read failed).
- TypeScript:

```ts
interface VaultTreeFolderEntry {
  relativePath: string;
  parentRelativePath: string;
  name: string;
  directFolderCount: number;
  directNoteCount: number;
  directItemCount: number;
}

interface VaultTreeNoteEntry {
  path: string;
  relativePath: string;
  title: string;
  updatedAt: number;
}

interface VaultTreeSnapshot {
  totalNotes: number;
  totalFolders: number;
  indexedFromCache: boolean;
  reconciling: boolean;
  graphVersion: number;
  folders: VaultTreeFolderEntry[];
  notes: VaultTreeNoteEntry[];
  nextOffset: number | null;
  nextCursor: string | null;
}
```

### relocate_vault_entry

- Status: implemented
- Rust: `async fn relocate_vault_entry(app: AppHandle, request: RelocateVaultEntryRequest) -> Result<RelocateVaultEntryResponse, String>`
- Request (`invoke('relocate_vault_entry', { request })`):

```json
{
  "vaultPath": "C:/Vault",
  "kind": "folder",
  "oldRelativePath": "BigFolder",
  "newRelativePath": "Archive/BigFolder"
}
```

- `vaultPath`: active vault path.
- `kind`: `"note" | "folder"`.
- `oldRelativePath` / `newRelativePath`: `/`-separated vault-relative source and destination paths.
- Response (`RelocateVaultEntryResponse`, `camelCase`):

```json
{
  "success": true,
  "relocationId": "reloc_01be23",
  "oldPath": "C:/Vault/BigFolder",
  "newPath": "C:/Vault/Archive/BigFolder",
  "oldRelativePath": "BigFolder",
  "newRelativePath": "Archive/BigFolder",
  "background": true,
  "totalItems": 100000,
  "error": null
}
```

- `success`: `true` when the relocation was accepted and the logical-to-physical overlay is active.
- `relocationId`: opaque relocation ID used by `vault-relocation-progress`.
- `oldPath` / `newPath`: normalized absolute paths without Windows `\\?\` verbatim prefixes.
- `oldRelativePath` / `newRelativePath`: echoed `/`-separated vault-relative paths.
- `background`: `true` when the physical filesystem move, chunked SQLite path updates, and incoming wikilink rewrites continue asynchronously in the background; `false` when completed synchronously.
- `totalItems`: number of notes/folders covered by the relocation.
- `error`: `null` unless `success` is `false`, in which case a human-readable failure message.
- Semantics:
  - Validates path safety (`MAX_VAULT_FOLDER_DEPTH = 32`), cycle prevention (a folder cannot be moved into itself or a descendant), and destination collision synchronously.
  - Records durable intent in the `vault_relocations` table.
  - Registers a logical-to-physical overlay in `PathRouter` so immediate reads, saves, formatting, and splitting against `newPath` resolve seamlessly without race conditions.
  - Emits `vault-tree-delta` with `kind: "moved"`.
  - Completes the physical filesystem move, chunked SQLite path updates, and incoming wikilink rewrites asynchronously in the background, emitting `vault-relocation-progress` updates.
- Errors: `INVALID_INPUT: …`, `CONFLICT: …` (destination already exists or cycle), `NOT_FOUND: …`
- TypeScript:

```ts
interface RelocateVaultEntryRequest {
  vaultPath: string;
  kind: 'note' | 'folder';
  oldRelativePath: string;
  newRelativePath: string;
}

interface RelocateVaultEntryResponse {
  success: boolean;
  relocationId: string;
  oldPath: string;
  newPath: string;
  oldRelativePath: string;
  newRelativePath: string;
  background: boolean;
  totalItems: number;
  error: string | null;
}
```

### resolve_note_refs

- Status: implemented
- Rust: `async fn resolve_note_refs(app: AppHandle, vault_path: String, from_path: Option<String>, targets: Vec<String>) -> Result<Vec<ResolvedNoteRef>, String>`
- Request (`invoke('resolve_note_refs', { vaultPath, fromPath, targets })`):

```json
{
  "vaultPath": "C:/Vault",
  "fromPath": "C:/Vault/FolderA/Source.md",
  "targets": ["FolderB/Intro", "Intro", "Missing Note"]
}
```

- `vaultPath`: active vault path (`string`).
- `fromPath`: optional `string | null`; source note path used for same-folder / nearest-ancestor disambiguation.
- `targets`: `string[]` of raw wikilink or markdown link targets, up to `1000` per call (larger arrays are rejected with `LIMIT: …`).
- Response (`ResolvedNoteRef[]`, `camelCase`):

```json
[
  {
    "query": "FolderB/Intro",
    "exists": true,
    "path": "C:/Vault/FolderB/Intro.md",
    "relativePath": "FolderB/Intro.md",
    "title": "Intro"
  }
]
```

- One entry per input `targets` element, in the same order.
- `query`: original target string echoed back.
- `exists`: `true` when a matching vault note was resolved.
- `path`: normalized absolute note path when `exists` is `true`; otherwise the normalized target string.
- `relativePath`: `/`-separated vault-relative note path when `exists` is `true`; otherwise the normalized target string.
- `title`: resolved note title when `exists` is `true`; otherwise the query-derived label.
- Resolution order matches `get_graph` canonical link resolution: exact relative path with or without `.md`, relative subpath suffix, same-folder sibling title, unique vault-wide title or YAML alias, then nearest-ancestor folder tie-breaker using `fromPath`.
- Errors: `INVALID_INPUT: …`, `LIMIT: …`, `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
interface ResolvedNoteRef {
  query: string;
  exists: boolean;
  path: string;
  relativePath: string;
  title: string;
}
```

### apply_note_split

- Status: implemented
- Rust: `async fn apply_note_split(app: AppHandle, request: ApplyNoteSplitRequest) -> Result<ApplyNoteSplitResponse, String>`
- Request (`invoke('apply_note_split', { request })`):

```json
{
  "vaultPath": "C:/Vault",
  "parentNotePath": "C:/Vault/Book.md",
  "parentContent": "# Book\n\n## Sections\n\n- [[One]]\n- [[Two]]\n",
  "sectionDir": "Book",
  "sections": [
    {
      "title": "One",
      "fileName": "One",
      "content": "# One\n\nBody..."
    }
  ]
}
```

- `vaultPath`: active vault path.
- `parentNotePath`: parent note path (normalized absolute or vault-relative).
- `parentContent`: final parent note content to persist.
- `sectionDir`: `/`-separated vault-relative target subfolder under the parent note's directory (for example `"Book"` targets `<parentDir>/Book/`).
- `sections`: non-empty array of `{ title, fileName, content }`; `fileName` has no `.md` extension.
- Response (`ApplyNoteSplitResponse`, `camelCase`):

```json
{
  "createdPaths": ["C:/Vault/Book/One.md", "C:/Vault/Book/Two.md"],
  "sectionDir": "Book",
  "graphVersion": 20
}
```

- `createdPaths`: normalized absolute paths of the created section notes, in request order.
- `sectionDir`: `/`-separated vault-relative section folder that was created/populated.
- `graphVersion`: new monotonic graph structural version after the split.
- Semantics:
  - Commits the parent note content and section note files atomically, indexes them in SQLite/FTS5, and emits `vault-tree-delta` with `kind: "split"`.
  - Checks target collisions inside `<parentDir>/<sectionDir>/`; any pre-existing target section file returns `CONFLICT`.
  - Validates folder nesting against `MAX_VAULT_FOLDER_DEPTH = 32`.
- Errors: `INVALID_INPUT: …`, `CONFLICT: …` (target section file already exists), `STORAGE_ERROR: …` (rolls back any partially created section files before returning error)
- TypeScript:

```ts
interface ApplyNoteSplitSection {
  title: string;
  fileName: string;
  content: string;
}

interface ApplyNoteSplitRequest {
  vaultPath: string;
  parentNotePath: string;
  parentContent: string;
  sectionDir: string;
  sections: ApplyNoteSplitSection[];
}

interface ApplyNoteSplitResponse {
  createdPaths: string[];
  sectionDir: string;
  graphVersion: number;
}
```

### get_graph_version

- Status: implemented
- Rust: `async fn get_graph_version(app: AppHandle) -> Result<u64, String>`
- Request: none (`invoke('get_graph_version')`)
- Response: a single `number` (`u64` monotonic graph structural version counter):

```json
19
```

- Increments whenever graph structure changes (note create/delete/rename/relocation/split and link-resolution updates). Matches `GraphPayload.version` and the `graphVersion` field on `vault-tree-delta` and `VaultTreeSnapshot`.
- Errors: `STORAGE_ERROR: …`

### get_graph

- Status: implemented
- Rust: `fn get_graph(app_handle: AppHandle) -> Result<GraphPayload, String>`
- Request: none (`invoke('get_graph')`)
- Response: existing `GraphPayload` with additive fields (`camelCase`):

```json
{
  "version": 19,
  "nodes": [
    {
      "id": "FolderA/Intro.md",
      "title": "Intro",
      "exists": true,
      "linksCount": 3
    },
    {
      "id": "FolderB/Methods.md",
      "title": "Methods",
      "exists": true,
      "linksCount": 1
    }
  ],
  "links": [
    {
      "source": "FolderA/Intro.md",
      "target": "FolderB/Methods.md"
    }
  ]
}
```

- Additive fields on `GraphPayload` and its entries:
  - `version`: `number` (`u64`) monotonic graph structural version counter, matching `get_graph_version`.
  - `nodes[].id`: canonical vault-relative path with `/` separators for existing notes (for example `"FolderA/Intro.md"`), or the normalized target string for uncreated targets (`exists: false`).
  - `nodes[].linksCount`: optional precomputed degree (`number`).
  - `links[].source` and `links[].target`: canonical resolved node `id`s. Resolution happens in SQLite/Rust by exact relative path with/without `.md`, relative subpath suffix, same-folder sibling title, unique vault-wide title/YAML alias, or nearest-ancestor folder tie-breaker — never dropping outgoing links from duplicate-titled notes and never creating fake ghost nodes when a matching note or alias exists.
- Existing `nodes[].title` and `nodes[].exists` are unchanged; `version` and `linksCount` are additive and optional for older consumers.
- Errors: `STORAGE_ERROR: …` (SQLite graph snapshot read failed)
- TypeScript:

```ts
interface GraphNodeMeta {
  id: string;
  title: string;
  exists: boolean;
  linksCount?: number;
}

interface GraphLinkMeta {
  source: string;
  target: string;
}

interface GraphPayload {
  version: number;
  nodes: GraphNodeMeta[];
  links: GraphLinkMeta[];
}
```

### scan_note_mentions

- Status: implemented
- Rust: `async fn scan_note_mentions(app: AppHandle, note_path: String, content: String, limit: Option<usize>) -> Result<Vec<NoteMention>, String>`
- Request (flat Tauri arguments: `invoke('scan_note_mentions', { notePath, content, limit })`):

```json
{
  "notePath": "C:/Vault/FolderA/Source.md",
  "content": "Osmosis moves water across membranes.",
  "limit": 500
}
```

- `notePath`: active vault note path the content belongs to (normalized absolute or vault-relative).
- `content`: note body to scan.
- `limit`: optional maximum number of mentions; default `500`, server-clamped `1..=5000`.
- Response (`NoteMention[]`, `camelCase`):

```json
[
  {
    "targetNoteId": "note-uuid",
    "targetTitle": "Osmosis",
    "matchedText": "Osmosis",
    "start": 0,
    "end": 7,
    "ambiguous": false
  }
]
```

- `targetNoteId`: stable ID of the matched note.
- `targetTitle`: display title (or alias text) of the matched note.
- `matchedText`: exact text slice from `content` that matched.
- `start` is inclusive and `end` is exclusive; both are UTF-16 code-unit indices into `content`, so `content.slice(start, end)` and CodeMirror offsets are safe for emoji and other non-BMP Unicode text.
- `ambiguous`: `true` when more than one note in the active vault has that title/alias.
- Longest match wins at each position; mentions are ordered by `start` ascending.
- Read-only: it never writes backlinks.
- Errors: `INVALID_INPUT: …`, `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
interface NoteMention {
  targetNoteId: string;
  targetTitle: string;
  matchedText: string;
  start: number;
  end: number;
  ambiguous: boolean;
}

interface ScanNoteMentionsRequest {
  notePath: string;
  content: string;
  limit?: number | null;
}
```

### get_incoming_mentions

- Status: implemented
- Rust: `async fn get_incoming_mentions(app: AppHandle, note_path: String, limit: Option<usize>) -> Result<IncomingMentionsPage, String>`
- Request (flat Tauri arguments: `invoke('get_incoming_mentions', { notePath, limit })`):

```json
{
  "notePath": "C:/Vault/FolderA/Osmosis.md",
  "limit": 500
}
```

- `notePath`: active vault note whose incoming unlinked mentions are requested.
- `limit`: optional maximum number of mentions; default `500`, server-clamped `1..=5000`.
- Response (`IncomingMentionsPage`, `camelCase`):

```json
{
  "items": [
    {
      "sourcePath": "C:/Vault/FolderB/Transport.md",
      "sourceTitle": "Transport",
      "startLine": 12,
      "endLine": 12,
      "matchedText": "Osmosis"
    }
  ],
  "truncated": true
}
```

- `items`: unlinked text mentions of the target note's title/aliases in other notes.
- `sourcePath` / `sourceTitle`: normalized absolute path and title of the mentioning note.
- `startLine` / `endLine`: 1-based start and end line of the matched mention in the source note.
- `matchedText`: exact text slice that matched.
- `truncated`: `true` when more mentions exist than `limit` returned.
- Errors: `INVALID_INPUT: …`, `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
interface IncomingMention {
  sourcePath: string;
  sourceTitle: string;
  startLine: number;
  endLine: number;
  matchedText: string;
}

interface IncomingMentionsPage {
  items: IncomingMention[];
  truncated: boolean;
}
```

### get_topic_summaries

- Status: implemented
- Rust: `async fn get_topic_summaries(app: AppHandle, filter: Option<String>, sort: Option<String>, offset: Option<usize>, limit: Option<usize>) -> Result<TopicSummariesPage, String>`
- Request (flat Tauri arguments: `invoke('get_topic_summaries', { filter, sort, offset, limit })`):

```json
{
  "filter": "bio",
  "sort": "notes",
  "offset": 0,
  "limit": 200
}
```

- `filter`: optional case-insensitive topic filter; `null` returns all topics.
- `sort`: optional `"alpha"` (default) or `"notes"`.
- `offset`: optional page offset; default `0`.
- `limit`: optional page size; default `200`, server-clamped `1..=1000`.
- Response (`TopicSummariesPage`, `camelCase`):

```json
{
  "totalTopics": 42,
  "totalTaggedNotes": 310,
  "items": [
    { "tag": "biology", "noteCount": 18 }
  ],
  "nextOffset": null
}
```

- `totalTopics` / `totalTaggedNotes`: full-vault totals after applying `filter`.
- `items[]`: `{ tag, noteCount }` topic summaries where `noteCount` is the number of distinct notes in the active vault carrying that tag.
- `nextOffset`: next `offset`, or `null` when this is the last page.
- Errors: `INVALID_INPUT: …` (unsupported `sort`), `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
type TopicSummariesSort = 'alpha' | 'notes';

interface TopicSummary {
  tag: string;
  noteCount: number;
}

interface TopicSummariesPage {
  totalTopics: number;
  totalTaggedNotes: number;
  items: TopicSummary[];
  nextOffset: number | null;
}

interface GetTopicSummariesRequest {
  filter?: string | null;
  sort?: TopicSummariesSort | null;
  offset?: number | null;
  limit?: number | null;
}
```

### get_topic_notes

- Status: implemented
- Rust: `async fn get_topic_notes(app: AppHandle, tag: String, cursor: Option<String>, limit: Option<usize>) -> Result<TopicNotesPage, String>`
- Request (flat Tauri arguments: `invoke('get_topic_notes', { tag, cursor, limit })`):

```json
{
  "tag": "biology",
  "cursor": null,
  "limit": 200
}
```

- `tag`: topic tag to list notes for (leading `@`/`#` tolerated, matched case-insensitively).
- `cursor`: opaque cursor returned as `nextCursor` by the previous page; `null` starts at the first page.
- `limit`: optional page size; default `200`, server-clamped `1..=1000`.
- Response (`TopicNotesPage`, `camelCase`):

```json
{
  "tag": "biology",
  "totalNotes": 18,
  "items": [
    {
      "path": "C:/Vault/Biology/Cell.md",
      "relativePath": "Biology/Cell.md",
      "title": "Cell"
    }
  ],
  "nextCursor": null
}
```

- Ordered by `title` then `path` (both ascending, case-insensitive title order).
- `cursor` / `nextCursor` are opaque; clients must not parse or construct them.
- `nextCursor`: cursor for the next page, or `null` when this is the last page.
- Errors: `INVALID_INPUT: …`, `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
interface TopicNoteItem {
  path: string;
  relativePath: string;
  title: string;
}

interface TopicNotesPage {
  tag: string;
  totalNotes: number;
  items: TopicNoteItem[];
  nextCursor: string | null;
}

interface GetTopicNotesRequest {
  tag: string;
  cursor?: string | null;
  limit?: number | null;
}
```

### duplicate_note

- Status: implemented
- Rust: `async fn duplicate_note(app: AppHandle, vault_path: String, source_path: String, content: Option<String>) -> Result<VaultTreeNoteEntry, String>`
- Request (flat Tauri arguments: `invoke('duplicate_note', { vaultPath, sourcePath, content })`):

```json
{
  "vaultPath": "C:/Vault",
  "sourcePath": "C:/Vault/Note.md",
  "content": "# Note\n\nUnsaved editor text"
}
```

- `vaultPath`: active vault path.
- `sourcePath`: source note path (normalized absolute or vault-relative).
- `content`: optional editor's current text; when present it wins over the source file on disk. When `null` or omitted, the source file content is copied.
- Response (`VaultTreeNoteEntry`, `camelCase`):

```json
{
  "path": "C:/Vault/Note copy.md",
  "relativePath": "Note copy.md",
  "title": "Note copy",
  "updatedAt": 1735000000
}
```

- Creates `<title> copy.md`, `<title> copy 2.md`, ... in the source note's folder using exclusive file creation so concurrent calls never overwrite each other.
- Indexes the new note and emits `vault-tree-delta` with `kind: "created"`.
- Errors: `INVALID_INPUT: …`, `CONFLICT: …` (could not exclusively create a copy), `NOT_FOUND: …` (source note missing), `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- Limits: none beyond the filesystem's own.
- TypeScript:

```ts
interface DuplicateNoteRequest {
  vaultPath: string;
  sourcePath: string;
  content?: string | null;
}
```

### get_graph_neighborhood

- Status: implemented
- Rust: `async fn get_graph_neighborhood(app: AppHandle, active_note_path: Option<String>, focus_id: Option<String>, max_nodes: Option<usize>, include_topics: Option<bool>) -> Result<GraphNeighborhoodPayload, String>`
- Request (flat Tauri arguments: `invoke('get_graph_neighborhood', { activeNotePath, focusId, maxNodes, includeTopics })`):

```json
{
  "activeNotePath": "C:/Vault/FolderA/Intro.md",
  "focusId": null,
  "maxNodes": 2500,
  "includeTopics": false
}
```

- `activeNotePath`: optional active note path included as a seed.
- `focusId`: optional focused hub node ID included as a seed.
- `maxNodes`: optional node cap; default and max `2500`.
- `includeTopics`: optional; when `false`, topic nodes are excluded and counted in `hiddenTopics`. Defaults to `false` on large graphs.
- Response (`GraphNeighborhoodPayload`, `camelCase`):

```json
{
  "version": 19,
  "totalNodes": 1000000,
  "totalLinks": 2400000,
  "truncated": true,
  "hiddenTopics": 14,
  "nodes": [
    {
      "id": "FolderA/Intro.md",
      "title": "Intro",
      "exists": true,
      "linksCount": 3
    }
  ],
  "links": [
    {
      "source": "FolderA/Intro.md",
      "target": "FolderB/Methods.md"
    }
  ]
}
```

- `nodes` / `links` use the `GraphPayload` shape.
- `version`: monotonic graph version for the snapshot.
- `totalNodes` / `totalLinks`: full-vault totals.
- `truncated`: `true` when the returned subgraph was capped by `maxNodes`.
- `hiddenTopics`: count of topic nodes omitted because `includeTopics` is `false` (or omitted from the capped subgraph).
- Selection order: active note, focused hub, their 2-hop neighbourhood, then highest-degree notes until `maxNodes` is reached.
- `linksCount` is the full-vault degree, not the degree within the returned subgraph.
- Errors: `VAULT_CHANGED: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
interface GraphNeighborhoodPayload {
  version: number;
  totalNodes: number;
  totalLinks: number;
  truncated: boolean;
  hiddenTopics: number;
  nodes: GraphNodeMeta[];
  links: GraphLinkMeta[];
}

interface GetGraphNeighborhoodRequest {
  activeNotePath?: string | null;
  focusId?: string | null;
  maxNodes?: number | null;
  includeTopics?: boolean | null;
}
```

### get_graph_binary

- Status: implemented
- Rust: `async fn get_graph_binary(app: AppHandle, include_folders: Option<bool>, include_topics: Option<bool>) -> Result<tauri::ipc::Response, String>`
- Request (flat Tauri arguments: `invoke('get_graph_binary', { includeFolders, includeTopics })`):

```json
{
  "includeFolders": true,
  "includeTopics": false
}
```

- Response: raw bytes (`tauri::ipc::Response`), no JSON envelope. Little-endian binary layout:
  - Header, 32 bytes: magic `PRG1` (4 bytes), `formatVersion` `u32` = 1, `graphVersion` `u64`, `nodeCount` `u32`, `edgeCount` `u32`, `domainCount` `u32`, `flags` `u32` = 0.
  - Then, each section padded with zero bytes to a multiple of 4 bytes:
    - `edgeSource` `u32[edgeCount]`
    - `edgeTarget` `u32[edgeCount]`
    - `degree` `u32[nodeCount]`
    - `domain` `u32[nodeCount]`
    - `domainHash` `u32[domainCount]`
    - `edgeKind` `u8[edgeCount]` (`0` link, `1` contains, `2` topic)
    - `nodeKind` `u8[nodeCount]` (`0` note, `1` folder, `2` topic, `3` missing note)
  - `domain` is `u32` because a vault can have more than 65,535 domains. No strings are included.
  - Node index is the position in the arrays and is only valid for that vault, `graphVersion`, `includeFolders` and `includeTopics`.
- Defaults: `includeFolders` is `true` and `includeTopics` is `false` when omitted or `null`.
- Errors: `VAULT_CHANGED: …` (no vault open), `STORAGE_ERROR: …`.
- Limits: none; the arrays cover the whole active vault graph in one response.
- TypeScript: `getGraphBinary(...): Promise<ArrayBuffer>`; parse with `parseGraphBinary` from `src/services/graphBinary.ts`.

```ts
interface GetGraphBinaryRequest {
  includeFolders?: boolean | null;
  includeTopics?: boolean | null;
}

interface ParsedGraphBinary {
  formatVersion: number;
  graphVersion: number;
  nodeCount: number;
  edgeCount: number;
  domainCount: number;
  flags: number;
  edgeSource: Uint32Array;
  edgeTarget: Uint32Array;
  degree: Uint32Array;
  domain: Uint32Array;
  domainHash: Uint32Array;
  edgeKind: Uint8Array;
  nodeKind: Uint8Array;
}
```

### get_graph_nodes

- Status: implemented
- Rust: `async fn get_graph_nodes(app: AppHandle, graph_version: u64, indices: Vec<u32>, include_folders: Option<bool>, include_topics: Option<bool>) -> Result<GraphNodesPage, String>`
- Request (flat Tauri arguments: `invoke('get_graph_nodes', { graphVersion, indices, includeFolders, includeTopics })`):

```json
{
  "graphVersion": 19,
  "indices": [0, 4, 12],
  "includeFolders": true,
  "includeTopics": false
}
```

- `graphVersion`: graph version the indices were read from.
- `includeFolders` / `includeTopics`: must equal the options the binary was loaded with, because they change the node numbering.
- Switching vaults also makes a `graphVersion` stale: a lookup must never resolve against another vault.
- `indices`: node indices to resolve; at most `2000` (larger requests fail with `LIMIT: …`).
- Response (`GraphNodesPage`, `camelCase`):

```json
{
  "stale": false,
  "items": [
    {
      "index": 4,
      "id": "FolderA/Intro.md",
      "path": "C:/Vault/FolderA/Intro.md",
      "title": "Intro",
      "kind": "note",
      "exists": true,
      "linksCount": 3
    }
  ]
}
```

- `stale`: `true` with empty `items` when `graphVersion` no longer matches the current graph version; callers reload with `get_graph_binary`.
- `kind`: `"note" | "folder" | "topic" | "missing"`.
- `path`: normalized absolute path for notes/folders, or the canonical ID for topics/missing targets.
- Errors: `LIMIT: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
type GraphNodeKind = 'note' | 'folder' | 'topic' | 'missing';

interface GraphNodeRecord {
  index: number;
  id: string;
  path: string;
  title: string;
  kind: GraphNodeKind;
  exists: boolean;
  linksCount: number;
}

interface GraphNodesPage {
  stale: boolean;
  items: GraphNodeRecord[];
}
```

### find_graph_nodes

- Status: implemented
- Rust: `async fn find_graph_nodes(app: AppHandle, graph_version: u64, ids: Vec<String>, include_folders: Option<bool>, include_topics: Option<bool>) -> Result<GraphNodeMatchesPage, String>`
- Request (flat Tauri arguments: `invoke('find_graph_nodes', { graphVersion, ids, includeFolders, includeTopics })`):

```json
{
  "graphVersion": 19,
  "ids": ["FolderA/Intro.md", "C:/Vault/FolderB/Methods.md", "folder:FolderA", "topic:biology"],
  "includeFolders": true,
  "includeTopics": true
}
```

- `includeFolders` / `includeTopics`: must equal the options the binary was loaded with, because they change the node numbering.
- Switching vaults also makes a `graphVersion` stale: a lookup must never resolve against another vault.
- `ids`: vault-relative or absolute paths, `folder:<rel>`, and `topic:<tag>`; at most `5000` (larger requests fail with `LIMIT: …`).
- Response (`GraphNodeMatchesPage`, `camelCase`):

```json
{
  "stale": false,
  "items": [
    { "id": "FolderA/Intro.md", "index": 4 }
  ]
}
```

- `stale`: `true` with empty `items` when `graphVersion` no longer matches the current graph version.
- `items[]`: resolved `{ id, index }` pairs; unmatched IDs are omitted.
- Errors: `LIMIT: …`, `STORAGE_ERROR: …`
- TypeScript:

```ts
interface GraphNodeMatch {
  id: string;
  index: number;
}

interface GraphNodeMatchesPage {
  stale: boolean;
  items: GraphNodeMatch[];
}
```

### find_notes_by_title

- Status: implemented
- Rust: `async fn find_notes_by_title(app: AppHandle, title: String, limit: Option<usize>) -> Result<Vec<NoteTitleMatch>, String>`
- Request (flat Tauri arguments: `invoke('find_notes_by_title', { title, limit })`):

```json
{ "title": "Osmosis", "limit": 50 }
```

- `title`: title or YAML alias to look up; matched exactly, ignoring ASCII case. Blank returns `[]`.
- `limit`: optional; default `50`, server-clamped `1..=200`.
- Response (`NoteTitleMatch[]`, `camelCase`), active vault only, one entry per note, ordered by `relativePath`. It lists every candidate for an ambiguous mention.

```ts
interface NoteTitleMatch {
  path: string;
  relativePath: string;
  title: string;
}
```

- Errors: `VAULT_CHANGED: …`, `STORAGE_ERROR: …`

### get_embedding_progress

- Status: implemented
- Rust: `async fn get_embedding_progress(app: AppHandle) -> Result<EmbeddingProgress, String>`
- Request: none (`invoke('get_embedding_progress')`)
- Response (`EmbeddingProgress`, `camelCase`):

```json
{
  "state": "running",
  "embeddedNotes": 1200,
  "totalNotes": 1000000,
  "failedNotes": 3,
  "reason": null
}
```

- `state`: `"idle" | "running" | "paused" | "unavailable"`.
- `embeddedNotes` / `totalNotes` / `failedNotes`: non-negative counts for the active vault.
- `reason`: `null` unless progress is paused or unavailable, in which case a human-readable explanation.
- `noteSectionsDone` / `noteSectionsTotal`: optional, present only while the background run embeds a note with more than 5 sections to embed; absent otherwise.
- Errors: `STORAGE_ERROR: …`
- TypeScript:

```ts
type EmbeddingProgressState = 'idle' | 'running' | 'paused' | 'unavailable';

interface EmbeddingProgress {
  state: EmbeddingProgressState;
  embeddedNotes: number;
  totalNotes: number;
  failedNotes: number;
  reason: string | null;
  noteSectionsDone?: number;
  noteSectionsTotal?: number;
}
```

### Additive changes to existing commands

- `get_vault_tree_snapshot`: request gains optional `cursor: string | null`; response gains `nextCursor: string | null`. When `cursor` is present, `offset` is ignored. Pages never skip or repeat notes when the vault changes between pages. `offset` / `nextOffset` keep working for existing callers.
  - TypeScript additions: `GetVaultTreeSnapshotRequest.cursor?: string | null`; `VaultTreeSnapshot.nextCursor: string | null` (additive; older backends may omit it and clients treat missing as `null`).
- `search_knowledge`: request gains optional `query.requestGroup: string | null`. A newer search in the same group cancels older ones, which reject with `CANCELLED: superseded`.
  - TypeScript addition: `SearchKnowledgeRequest.requestGroup?: string | null`.
- `study_request` action `folderSourceIds`: payload `{ folder: string, limit?: number }`; response `{ sourceIds: string[], paths: string[], totalInFolder: number, truncated: boolean }`. Recursive. `limit` default and max `500`. The UI must never apply a truncated result silently.
  - TypeScript:

```ts
interface StudyFolderSourceIdsRequest {
  folder: string;
  limit?: number;
}

interface StudyFolderSourceIdsResponse {
  sourceIds: string[];
  paths: string[];
  totalInFolder: number;
  truncated: boolean;
}
```

- `study_request` action `sourceIdsForPaths`: payload `{ paths: string[] }` (max `1000`); response `{ items: [{ path, sourceId }] }`.
  - TypeScript:

```ts
interface StudySourceIdsForPathsRequest {
  paths: string[];
}

interface StudySourceIdEntry {
  path: string;
  sourceId: string;
}

interface StudySourceIdsForPathsResponse {
  items: StudySourceIdEntry[];
}
```

- `vault-changed` with several files: emit one event with `kind: "batch"` and `path: ""` instead of one event per file.

### Events (high-scale additions)

#### vault-tree-resync

- Emitted by: vault mutations and background reconciliation when more than 500 notes changed at once.
- Channel: `vault-tree-resync`
- Sent INSTEAD of `vault-tree-delta` when more than 500 notes changed at once. The UI re-reads the pages it is showing.
- Payload (`camelCase`):

```json
{
  "vaultPath": "C:/Vault",
  "revision": 43,
  "graphVersion": 20,
  "reason": "bulk"
}
```

- `reason`: `"bulk" | "overflow" | "topic-rename"`.
- TypeScript:

```ts
type VaultTreeResyncReason = 'bulk' | 'overflow' | 'topic-rename';

interface VaultTreeResync {
  vaultPath: string;
  revision: number;
  graphVersion: number;
  reason: VaultTreeResyncReason;
}
```

#### embedding-progress

- Emitted by: background embedding/indexing work while it progresses, at most twice per second.
- Channel: `embedding-progress`
- Payload: same shape as `get_embedding_progress` (`EmbeddingProgress`, `camelCase`).

```json
{
  "state": "running",
  "embeddedNotes": 1200,
  "totalNotes": 1000000,
  "failedNotes": 3,
  "reason": null
}
```

#### index-maintenance-progress

- Emitted by: long-running index maintenance tasks (deferred index build, backfills, reconciliation).
- Channel: `index-maintenance-progress`
- Payload (`camelCase`):

```json
{
  "stage": "deferred_indexes",
  "done": 2,
  "total": 5,
  "state": "running",
  "message": null
}
```

- `state`: `"running" | "done" | "failed"`.
- `message`: `null` unless `state` is `"failed"`, in which case a human-readable failure message.
- TypeScript:

```ts
type IndexMaintenanceProgressState = 'running' | 'done' | 'failed';

interface IndexMaintenanceProgress {
  stage: string;
  done: number;
  total: number;
  state: IndexMaintenanceProgressState;
  message: string | null;
}
```

## Links

### open_external_url

- Status: implemented
- Rust: `async fn open_external_url(url: String) -> Result<(), String>`
- Request: `invoke('open_external_url', { url })`.
- Opens `url` in the default browser or mail program, without a shell.
- Accepts only `http`, `https` and `mailto` (with an address), no control characters, no user name or password in the URL, at most 8192 bytes.
- Errors: `This link cannot be opened.`, or `Could not open the system browser: …`.
- The window itself loads only the app's own origin, the dev server, `prism-media`, `blob:` and `about:` pages.

## File access of commands

- `apply_approved_links`, `duplicate_note`, `add_denied_link`, `get_denied_links` and `remove_denied_link` refuse a path outside the active vault (`Path is outside the active vault`, or `Path contains '..'`). `apply_approved_links` also refuses anything but a Markdown note.
- `run_ingestion_script`: `invoke('run_ingestion_script', { vaultPath })`. It runs `ingestionScript` from the saved settings, after the usual approval. A command line passed by the window is ignored.
- `init_linker` takes no arguments.
- Removed, nothing called them: `linker_scan`, `linker_diff`, `linker_apply`, `read_file`, `get_relations`, `get_knowledge_blocks`, `knowledge_snapshot`.

## Embedding model

- The model is loaded at the first text to embed, not when a vault opens. `backfill_embeddings` with nothing pending, `find_semantic_related_notes` and `find_block_related_notes` on embedded notes do not load it.
- `linking.embeddingThreads` is the ONNX thread count, held to 1..=min(8, physical cores). Saving a different value drops the loaded model; the next use loads it with the new count.

## Neural View (EmbeddingGemma 3D Point Cloud)

The Neural View renders vault notes as a 3D point cloud projected exclusively from current EmbeddingGemma note vectors (`embeddinggemma-300m:v3-chunk-avg`, `length(e.vector) = 3072`). Prism's existing 3D force-directed Link Graph (`graph3dStyle = "regular"`) remains the default 3D view; the Neural View is opt-in through the additive `appearance` settings documented in [appearance](#appearance): `graph3dStyle` (`"regular" | "brain" | "neural"`, default `"regular"`), `neuralShowBlocks` (boolean, default `false`), `neuralGlow` (boolean, default `false`), and `neuralPalette` (`"prism-cyan" | "synapse-violet" | "emerald" | "solar-amber" | "monochrome"`, default `"prism-cyan"`).

Legacy BGE fallback vectors and stale model signatures are strictly excluded from the Neural View. The commands below never load the EmbeddingGemma ONNX session or the BGE fallback; they serve cached coordinates from SQLite immediately and run any projection recompute in a deduplicated background job.

### get_neural_projection_binary

- Status: planned
- Rust: `async fn get_neural_projection_binary(app: AppHandle, include_blocks: Option<bool>) -> Result<tauri::ipc::Response, String>`
- Request (flat Tauri arguments: `invoke('get_neural_projection_binary', { includeBlocks })`):

```json
{
  "includeBlocks": false
}
```

- Defaults: `includeBlocks` is `false` when omitted or `null`.
- Behavior:
  - Exclusively reads vectors generated by EmbeddingGemma (`embeddinggemma-300m:v3-chunk-avg`, `length(e.vector) = 3072`). Legacy BGE fallback vectors and stale model signatures are strictly excluded.
  - Never loads the EmbeddingGemma ONNX session or the BGE fallback.
  - Serves cached 3D coordinates from SQLite immediately, off the main thread via `read_db`.
  - If the cache is missing or stale (`>= 10%` or `>= 50` embedded notes changed, or model signature / Matryoshka dimension mismatch), triggers a deduplicated background recompute job (capped at `(physical_cores / 2).clamp(1, 4)` worker threads) and immediately returns the current cached snapshot (or `noteCount = 0` with `FLAG_COMPUTING = 1 << 1` set if no cache exists yet).
  - Joins cached UUID-keyed coordinates with live `knowledge_notes` (`deleted = 0`) and `graph_node_degree`, so note/folder renames reflect immediately without invalidating cached coordinates.
- Response: raw bytes (`tauri::ipc::Response`), no JSON envelope. Little-endian binary layout:
  - Header, 48 bytes:
    - `0..4`: magic `PRN1` (4 bytes)
    - `4..8`: `formatVersion` `u32` = `1`
    - `8..16`: `projectionVersion` `u64`
    - `16..20`: `noteCount` `u32`
    - `20..24`: `blockCount` `u32` (`0` when `includeBlocks` is `false`)
    - `24..28`: `folderCount` `u32`
    - `28..32`: `totalVaultNotes` `u32`
    - `32..36`: `embeddedNoteCount` `u32`
    - `36..40`: `flags` `u32`
    - `40..44`: `matryoshkaDim` `u32` (`128` or `256`, default `256`)
    - `44..48`: `computedAtSec` `u32` (Unix seconds, `0` if never computed)
  - `flags` bits:
    - bit 0 (`1 << 0`): `cachedReady`
    - bit 1 (`1 << 1`): `computing`
    - bit 2 (`1 << 2`): `stale`
    - bit 3 (`1 << 3`): `geometricFallback` (true when `< 16` embedded notes)
    - bit 4 (`1 << 4`): `gemmaAvailable` (true when at least one current EmbeddingGemma vector exists in the vault)
  - Sections (all naturally 4-byte aligned, in order):
    - `noteXYZ`: `f32[noteCount * 3]` (interleaved `x, y, z` normalized to `[-1, 1]`)
    - `noteFolderIdx`: `u32[noteCount]` (`0..folderCount`)
    - `noteFolderHash`: `u32[folderCount]` (FNV-1a 32-bit hash of normalized folder path)
    - `noteTimestampSec`: `u32[noteCount]` (Unix seconds: `mtime_ns / 1_000_000_000`, fallback `updated_at`)
    - `noteDegree`: `u32[noteCount]` (from `graph_node_degree`, `0` if absent)
    - `blockParentIdx`: `u32[blockCount]` (`0..noteCount`)
    - `blockDeltaXYZ`: `f32[blockCount * 3]` (interleaved `dx, dy, dz` local semantic satellite offset relative to parent note)
  - Flag constants: `FLAG_CACHED_READY = 1 << 0`, `FLAG_COMPUTING = 1 << 1`, `FLAG_STALE = 1 << 2`, `FLAG_GEOMETRIC_FALLBACK = 1 << 3`, `FLAG_GEMMA_AVAILABLE = 1 << 4`.
  - Node index is the position in the arrays and is only valid for that vault and `projectionVersion`. No strings are included.
- Errors: `VAULT_CHANGED: …` (no vault open), `STORAGE_ERROR: …`.
- TypeScript: `getNeuralProjectionBinary(includeBlocks?: boolean): Promise<ArrayBuffer>`; parse with `parseNeuralBinary` from `src/services/neuralBinary.ts`.

```ts
interface GetNeuralProjectionBinaryRequest {
  includeBlocks?: boolean | null;
}

interface ParsedNeuralBinary {
  formatVersion: number;
  projectionVersion: number;
  noteCount: number;
  blockCount: number;
  folderCount: number;
  totalVaultNotes: number;
  embeddedNoteCount: number;
  flags: number;
  matryoshkaDim: number;
  computedAtSec: number;
  noteXYZ: Float32Array;
  noteFolderIdx: Uint32Array;
  noteFolderHash: Uint32Array;
  noteTimestampSec: Uint32Array;
  noteDegree: Uint32Array;
  blockParentIdx: Uint32Array;
  blockDeltaXYZ: Float32Array;
}
```

### get_neural_folders

- Status: planned
- Rust: `async fn get_neural_folders(app: AppHandle, projection_version: u64, active_note_path: Option<String>) -> Result<NeuralFoldersPayload, String>`
- Request (flat Tauri arguments: `invoke('get_neural_folders', { projectionVersion, activeNotePath })`):

```json
{
  "projectionVersion": 42,
  "activeNotePath": "/vault/Research/Methods.md"
}
```

- `projectionVersion`: `projectionVersion` read from the loaded neural binary header.
- `activeNotePath`: optional active note path (normalized absolute or vault-relative); omitted or `null` means no active note.
- Response (`NeuralFoldersPayload`, `camelCase`):

```json
{
  "stale": false,
  "projectionVersion": 42,
  "activeNoteIndex": 7,
  "folders": [
    {
      "index": 0,
      "path": "Research",
      "name": "Research",
      "count": 12
    }
  ]
}
```

- Behavior: returns `{ "stale": true, "projectionVersion": currentVersion, "activeNoteIndex": null, "folders": [] }` when `projectionVersion` no longer matches the active in-memory snapshot for this vault; callers reload with `get_neural_projection_binary`.
- `projectionVersion`: the active in-memory snapshot version; equals the requested version when `stale` is `false`.
- `activeNoteIndex`: index into the binary note arrays for `activeNotePath`, or `null` when no active note is supplied or it is not present in the snapshot.
- `folders[].index`: index into `noteFolderHash` / `noteFolderIdx` (`0..folderCount`).
- `folders[].path`: normalized folder path (matching the path used for `noteFolderHash`).
- `folders[].name`: folder display name.
- `folders[].count`: number of notes in the folder.
- Errors: `VAULT_CHANGED: …` (no vault open), `STORAGE_ERROR: …`.
- TypeScript: `getNeuralFolders(projectionVersion: number, activeNotePath?: string | null): Promise<NeuralFoldersPayload>`

```ts
interface NeuralFolderEntry {
  index: number;
  path: string;
  name: string;
  count: number;
}

interface NeuralFoldersPayload {
  stale: boolean;
  projectionVersion: number;
  activeNoteIndex: number | null;
  folders: NeuralFolderEntry[];
}
```

### get_neural_hover_meta

- Status: planned
- Rust: `async fn get_neural_hover_meta(app: AppHandle, projection_version: u64, kind: String, indices: Vec<u32>) -> Result<NeuralHoverMetaPayload, String>`
- Request (flat Tauri arguments: `invoke('get_neural_hover_meta', { projectionVersion, kind, indices })`):

```json
{
  "projectionVersion": 42,
  "kind": "note",
  "indices": [7, 12]
}
```

- `kind`: `"note" | "block"`; any other value returns `INVALID_INPUT: …`.
- `indices`: note or block indices from the binary; at most `64` items. Larger requests fail with `INVALID_INPUT: indices must contain at most 64 items`.
- Response (`NeuralHoverMetaPayload`, `camelCase`):

```json
{
  "stale": false,
  "items": [
    {
      "index": 7,
      "kind": "note",
      "notePath": "/vault/Research/Methods.md",
      "title": "Methods",
      "folder": "Research",
      "updatedAtSec": 1798853974,
      "blockHeading": null,
      "blockAnchor": null,
      "blockLine": null
    },
    {
      "index": 2,
      "kind": "block",
      "notePath": "/vault/Research/Methods.md",
      "title": "Methods",
      "folder": "Research",
      "updatedAtSec": 1798853974,
      "blockHeading": "Methods > Procedure",
      "blockAnchor": "procedure",
      "blockLine": 42
    }
  ]
}
```

- `stale`: `true` with empty `items` when `projectionVersion` no longer matches the active in-memory snapshot for this vault.
- `items[]`: resolved hover metadata for the requested indices; unresolvable or out-of-range indices are omitted.
- `blockHeading`, `blockAnchor`, `blockLine`: populated only for `kind: "block"` entries, otherwise `null`.
- **Privacy invariant**: NEVER selects or returns note body text or block body text (`knowledge_blocks.text` and `block_embeddings.text` are never queried).
- Errors: `INVALID_INPUT: …`, `VAULT_CHANGED: …`, `STORAGE_ERROR: …`.
- TypeScript: `getNeuralHoverMeta(projectionVersion: number, kind: 'note' | 'block', indices: number[]): Promise<NeuralHoverMetaPayload>`

```ts
interface NeuralHoverMetaItem {
  index: number;
  kind: 'note' | 'block';
  notePath: string;
  title: string;
  folder: string;
  updatedAtSec: number;
  blockHeading: string | null;
  blockAnchor: string | null;
  blockLine: number | null;
}

interface NeuralHoverMetaPayload {
  stale: boolean;
  items: NeuralHoverMetaItem[];
}
```

### get_neural_projection_status / recompute_neural_projection

- Status: planned
- Rust:
  - `async fn get_neural_projection_status(app: AppHandle) -> Result<NeuralProjectionStatus, String>`
  - `async fn recompute_neural_projection(app: AppHandle, matryoshka_dim: Option<u32>) -> Result<NeuralProjectionStatus, String>`
- Request:
  - `get_neural_projection_status`: none (`invoke('get_neural_projection_status')`)
  - `recompute_neural_projection` (flat Tauri arguments: `invoke('recompute_neural_projection', { matryoshkaDim })`):

```json
{
  "matryoshkaDim": 256
}
```

- `matryoshkaDim`: optional; accepts `128` or `256` and defaults to `256` when omitted or `null`. Any other value returns `INVALID_INPUT: matryoshkaDim must be 128 or 256`.
- `recompute_neural_projection` starts or joins a deduplicated background recompute at the requested dimension and returns the current status snapshot (`state: "computing"` while the job runs).
- Response (`NeuralProjectionStatus`, `camelCase`):

```json
{
  "state": "ready",
  "projectionVersion": 42,
  "layoutKind": "umap",
  "matryoshkaDim": 256,
  "modelSignature": "embeddinggemma-300m:v3-chunk-avg",
  "embeddedNotes": 1200,
  "embeddedBlocks": 8400,
  "totalVaultNotes": 1250,
  "computedAtSec": 1798853974,
  "stale": false,
  "progress": 1.0,
  "message": null
}
```

- `state`: `"idle" | "ready" | "computing" | "empty" | "error"`.
- `projectionVersion`: active (or in-progress) projection version for this vault.
- `layoutKind`: `"umap" | "geometric_fallback" | "none"`.
- `matryoshkaDim`: `128` or `256`.
- `modelSignature`: EmbeddingGemma model signature (`embeddinggemma-300m:v3-chunk-avg`).
- `embeddedNotes` / `embeddedBlocks`: counts of current EmbeddingGemma vectors available for projection.
- `totalVaultNotes`: live count of non-deleted vault notes (`knowledge_notes.deleted = 0`).
- `computedAtSec`: Unix seconds when the cached coordinates were computed; `0` if never computed.
- `stale`: `true` when the cached snapshot is stale under the same criteria as `get_neural_projection_binary`.
- `progress`: `0..=1` progress of the active or last recompute job.
- `message`: `null` unless `state` is `"error"`, in which case a human-readable explanation.
- Errors: `INVALID_INPUT: …`, `VAULT_CHANGED: …`, `STORAGE_ERROR: …`.
- TypeScript: `getNeuralProjectionStatus(): Promise<NeuralProjectionStatus>`; `recomputeNeuralProjection(matryoshkaDim?: number): Promise<NeuralProjectionStatus>`

```ts
interface NeuralProjectionStatus {
  state: 'idle' | 'ready' | 'computing' | 'empty' | 'error';
  projectionVersion: number;
  layoutKind: 'umap' | 'geometric_fallback' | 'none';
  matryoshkaDim: number;
  modelSignature: string;
  embeddedNotes: number;
  embeddedBlocks: number;
  totalVaultNotes: number;
  computedAtSec: number;
  stale: boolean;
  progress: number;
  message: string | null;
}
```

### neural-projection-progress

- Emitted by: Neural projection background recompute jobs (cache miss/staleness from `get_neural_projection_binary`, `recompute_neural_projection`).
- Channel: `neural-projection-progress`
- Payload (`camelCase`):

```json
{
  "vaultPath": "C:/Vault",
  "state": "computing",
  "projectionVersion": 42,
  "layoutKind": "umap",
  "embeddedNotes": 1200,
  "totalVaultNotes": 1250,
  "progress": 0.35,
  "message": null
}
```

- `vaultPath`: active vault path, normalized without Windows `\\?\` verbatim prefixes.
- `state`: `"computing" | "ready" | "error"`.
- `projectionVersion`: projection version being computed or reported.
- `layoutKind`: `"umap" | "geometric_fallback" | "none"`.
- `embeddedNotes`: count of current EmbeddingGemma-embedded notes included in the projection.
- `totalVaultNotes`: live count of non-deleted vault notes.
- `progress`: `0..=1`; starts at `0.0`, advances through the k-NN, UMAP, and block phases, and reaches `1.0` on completion.
- `message`: `null` unless `state` is `"error"`, in which case a human-readable failure message.
- Emitted at start (`progress: 0.0`), k-NN/UMAP/block phases, completion (`state: "ready", progress: 1.0`), or failure (`state: "error"`). Emission is best-effort telemetry; command responses remain authoritative.
- TypeScript: `listen<NeuralProjectionProgressEvent>('neural-projection-progress', ...)`

```ts
interface NeuralProjectionProgressEvent {
  vaultPath: string;
  state: 'computing' | 'ready' | 'error';
  projectionVersion: number;
  layoutKind: 'umap' | 'geometric_fallback' | 'none';
  embeddedNotes: number;
  totalVaultNotes: number;
  progress: number;
  message: string | null;
}
```

### Neural projection SQLite cache schema and invariants

The Neural View adds three additive SQLite cache tables to the vault index database, created by idempotent `CREATE TABLE IF NOT EXISTS` migrations. They are UUID-keyed (no paths) and declare **no `FOREIGN KEY` constraints**:

- `neural_projection_meta`: one metadata row per vault (`vault_id` primary key) storing `projection_version`, `model_signature`, `matryoshka_dim`, `layout_kind`, `embedded_notes`, `embedded_blocks`, and `computed_at`.
- `neural_note_coords`: cached coordinates keyed by `(vault_id, note_id)`, where `note_id` is the stable note UUID from `knowledge_notes.id`; stores `x`, `y`, `z` (`f32` / `REAL`) normalized to `[-1, 1]`.
- `neural_block_coords`: cached satellite offsets keyed by `(vault_id, block_id)`, where `block_id` is the stable block UUID from `knowledge_blocks.id` and `note_id` is the parent note UUID; stores `dx`, `dy`, `dz` (`f32` / `REAL`) relative to the parent note.

Invariants:

- Coordinate rows are keyed only by stable UUIDs, never by filesystem path or folder path. `relocate_vault_entry` and `purge.rs` perform no cascading updates or deletes against these tables because there are no foreign keys, keeping relocation and purge fast; note/folder renames do not invalidate cached coordinates.
- Reads join cached UUID rows to live `knowledge_notes` (`deleted = 0`), `knowledge_blocks` (`deleted = 0`), and `graph_node_degree` at request time, so renames, folder moves, and link-degree changes are reflected immediately without recomputing coordinates. Rows for deleted notes or blocks are never returned and are cleaned up lazily on recompute.
- Coordinates are populated only from current EmbeddingGemma vectors matching `embeddinggemma-300m:v3-chunk-avg` at the recorded `matryoshka_dim` (`128` or `256`). Legacy BGE fallback vectors and any row with a different model signature are ignored and treated as cache miss/stale.
- No cache table contains note or block body text; only numeric coordinates, offsets, and projection metadata are persisted.
