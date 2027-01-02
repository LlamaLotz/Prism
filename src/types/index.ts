import { afterSaves, forgetUnsaved, readNote, writeNote } from '../services/noteIO';
import { serialQueue } from '../services/serialQueue';
import { fitsHistory, reportCheckpointFailure } from '../services/noteHistory';
import { invoke } from '@tauri-apps/api/core';
import type { TrashItem } from '../services/trash';
import type {
  NeuralFoldersPayload,
  NeuralHoverMetaPayload,
  NeuralPalette,
  NeuralProjectionStatus,
} from '../services/neuralBinary';

// Contract mirrors for the offline structure commands. The service owns the
// implementation and request/response docs; these re-exports keep the shared
// type surface in one place for callers that import from `../types`.
export type {
  NoteFormatPreview,
  NoteFormatRequest,
  NoteSplitPlan,
  NoteSplitRequest,
  OutlineNode,
  SectionPlan,
  SplitOption,
  SplitStats,
  StructureBlock,
  StructureBlockKind,
  StructureErrorCode,
  StructureErrorInfo,
  StructureInspection,
  StructureInspectRequest,
  StructureModelState,
  StructureModelStatus,
  StructureSplitMode,
} from '../services/structure';

export type AppPage = 'editor' | 'graph' | 'split' | 'topics' | 'notebook';
export const APP_PAGES: AppPage[] = ['editor', 'graph', 'split', 'topics', 'notebook'];

export interface NoteFile {
  path: string;
  relativePath: string;
  name: string;
  title: string;
  // Metadata-only until the note is opened: `undefined` means "not loaded
  // yet" (and must be distinguished from a genuinely empty note, `""`).
  content?: string;
  updatedAt: number;
}

export interface WikiLink {
  targetTitle: string;
  alias?: string;
  blockId?: string;
  raw: string;
}

export interface GraphNode {
  kind?: 'note'|'folder'|'topic';
  folderPath?:string;
  /** Original @tag (without the leading @) for topic nodes. */
  tag?: string;
  id: string; // The note title
  title: string;
  exists: boolean;
  linksCount: number;
}

// Content-free graph snapshot served from the SQLite index (zero-IPC vault).
export interface GraphNodeMeta {
  id: string;
  title: string;
  exists: boolean;
  /** Optional precomputed degree from the backend graph snapshot. */
  linksCount?: number;
}

export interface GraphLinkMeta {
  source: string;
  target: string;
}

export interface GraphPayload {
  version?: number;
  nodes: GraphNodeMeta[];
  links: GraphLinkMeta[];
}

// ---------------------------------------------------------------------------
// High-Scale Vault, Relocation & Graph Accuracy (docs/IPC_CONTRACT.md)
// ---------------------------------------------------------------------------

export interface VaultTreeFolderEntry {
  relativePath: string;
  parentRelativePath: string;
  name: string;
  directFolderCount: number;
  directNoteCount: number;
  directItemCount: number;
}

export interface VaultTreeNoteEntry {
  path: string;
  relativePath: string;
  title: string;
  updatedAt: number;
}

export interface VaultTreeSnapshot {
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

export interface GetVaultTreeSnapshotRequest {
  vaultPath: string;
  parentRelativePath?: string | null;
  offset?: number | null;
  limit?: number | null;
  cursor?: string | null;
  /** The user's Refresh: rescan the files even of a very large vault. */
  rescan?: boolean;
}

export interface VaultTreeDelta {
  vaultPath: string;
  revision: number;
  graphVersion: number;
  kind: 'created' | 'deleted' | 'moved' | 'split' | 'reconciled';
  addedNotes: VaultTreeNoteEntry[];
  removedPaths: string[];
  movedEntries: Array<{
    kind: 'note' | 'folder';
    oldRelativePath: string;
    newRelativePath: string;
  }>;
  addedFolders: string[];
  removedFolders: string[];
}

export type VaultRelocationState =
  | 'pending'
  | 'moving_fs'
  | 'updating_index'
  | 'rewriting_links'
  | 'done'
  | 'failed';

export interface VaultRelocationProgress {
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

export interface RelocateVaultEntryRequest {
  vaultPath: string;
  kind: 'note' | 'folder';
  oldRelativePath: string;
  newRelativePath: string;
}

export interface RelocateVaultEntryResponse {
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

export interface ResolvedNoteRef {
  query: string;
  exists: boolean;
  path: string;
  relativePath: string;
  title: string;
}

export interface ResolveNoteRefsRequest {
  vaultPath: string;
  fromPath?: string | null;
  targets: string[];
}

export interface ApplyNoteSplitSection {
  title: string;
  fileName: string;
  content: string;
}

export interface ApplyNoteSplitRequest {
  vaultPath: string;
  parentNotePath: string;
  parentContent: string;
  sectionDir: string;
  sections: ApplyNoteSplitSection[];
}

export interface ApplyNoteSplitResponse {
  createdPaths: string[];
  sectionDir: string;
  graphVersion: number;
}

// ---------------------------------------------------------------------------
// High-Scale Vault, Relocation & Graph Accuracy — additive commands/events
// ---------------------------------------------------------------------------

export interface ScanNoteMentionsRequest {
  notePath: string;
  content: string;
  limit?: number | null;
}

export interface NoteMention {
  targetNoteId: string;
  targetTitle: string;
  matchedText: string;
  start: number;
  end: number;
  ambiguous: boolean;
}

export interface GetIncomingMentionsRequest {
  notePath: string;
  limit?: number | null;
}

export interface IncomingMention {
  sourcePath: string;
  sourceTitle: string;
  startLine: number;
  endLine: number;
  matchedText: string;
}

export interface IncomingMentionsPage {
  items: IncomingMention[];
  truncated: boolean;
}

export type TopicSummariesSort = 'alpha' | 'notes';

export interface GetTopicSummariesRequest {
  filter?: string | null;
  sort?: TopicSummariesSort | null;
  offset?: number | null;
  limit?: number | null;
}

export interface TopicSummary {
  tag: string;
  noteCount: number;
}

export interface TopicSummariesPage {
  totalTopics: number;
  totalTaggedNotes: number;
  items: TopicSummary[];
  nextOffset: number | null;
  /** Changes are still being counted: ask again. */
  counting?: boolean;
}

export interface GetTopicNotesRequest {
  tag: string;
  cursor?: string | null;
  limit?: number | null;
}

export interface TopicNoteItem {
  path: string;
  relativePath: string;
  title: string;
}

export interface TopicNotesPage {
  tag: string;
  totalNotes: number;
  items: TopicNoteItem[];
  nextCursor: string | null;
}

export interface NoteTitleMatch {
  path: string;
  relativePath: string;
  title: string;
}

export interface FindNotesByTitleRequest {
  title: string;
  limit?: number | null;
}

export interface DuplicateNoteRequest {
  vaultPath: string;
  sourcePath: string;
  content?: string | null;
}

export interface GetGraphNeighborhoodRequest {
  activeNotePath?: string | null;
  focusId?: string | null;
  maxNodes?: number | null;
  includeTopics?: boolean | null;
}

export interface GraphNeighborhoodPayload {
  version: number;
  totalNodes: number;
  totalLinks: number;
  truncated: boolean;
  hiddenTopics: number;
  nodes: GraphNodeMeta[];
  links: GraphLinkMeta[];
}

export interface GetGraphBinaryRequest {
  includeFolders?: boolean | null;
  includeTopics?: boolean | null;
}

export type { ParsedGraphBinary } from '../services/graphBinary';
export type {
  NeuralFolderEntry,
  NeuralFoldersPayload,
  NeuralHoverMetaItem,
  NeuralHoverMetaPayload,
  NeuralLayoutKind,
  NeuralPalette,
  NeuralProjectionProgressEvent,
  NeuralProjectionState,
  NeuralProjectionStatus,
  ParsedNeuralBinary,
} from '../services/neuralBinary';

export interface GetGraphNodesRequest {
  graphVersion: number;
  indices: number[];
  /** Must match the options the binary was loaded with: they change the numbering. */
  includeFolders?: boolean | null;
  includeTopics?: boolean | null;
}

export type GraphNodeKind = 'note' | 'folder' | 'topic' | 'missing';

export interface GraphNodeRecord {
  index: number;
  id: string;
  path: string;
  title: string;
  kind: GraphNodeKind;
  exists: boolean;
  linksCount: number;
}

export interface GraphNodesPage {
  stale: boolean;
  items: GraphNodeRecord[];
}

export interface FindGraphNodesRequest {
  graphVersion: number;
  ids: string[];
  /** Must match the options the binary was loaded with: they change the numbering. */
  includeFolders?: boolean | null;
  includeTopics?: boolean | null;
}

export interface GraphNodeMatch {
  id: string;
  index: number;
}

export interface GraphNodeMatchesPage {
  stale: boolean;
  items: GraphNodeMatch[];
}

export type EmbeddingProgressState = 'idle' | 'running' | 'paused' | 'unavailable';

export interface EmbeddingProgress {
  state: EmbeddingProgressState;
  embeddedNotes: number;
  totalNotes: number;
  failedNotes: number;
  reason: string | null;
  /** Sections of the note under way; present only while a long note is embedded. */
  noteSectionsDone?: number;
  noteSectionsTotal?: number;
}

export type VaultTreeResyncReason = 'bulk' | 'overflow' | 'topic-rename';

export interface VaultTreeResync {
  vaultPath: string;
  revision: number;
  graphVersion: number;
  reason: VaultTreeResyncReason;
}

export interface IndexMaintenanceProgress {
  stage: string;
  done: number;
  total: number;
  state: 'running' | 'done' | 'failed';
  message: string | null;
}

export interface StudyFolderSourceIdsRequest {
  folder: string;
  limit?: number;
}

export interface StudyFolderSourceIdsResponse {
  sourceIds: string[];
  paths: string[];
  totalInFolder: number;
  truncated: boolean;
}

export interface StudySourceIdsForPathsRequest {
  paths: string[];
}

export interface StudySourceIdEntry {
  path: string;
  sourceId: string;
}

export interface StudySourceIdsForPathsResponse {
  items: StudySourceIdEntry[];
}

export interface VaultChangedEvent {
  path: string;
  kind: 'created' | 'modified' | 'deleted' | 'batch' | string;
}

export interface GraphLink {
  kind?: 'link'|'contains'|'topic';
  source: string;
  target: string;
}

// ---------------------------------------------------------------------------
// retrieval-trace — mirrors docs/IPC_CONTRACT.md § Events / retrieval-trace.
// The event channel is telemetry: command responses stay authoritative, and
// the UI must tolerate duplicate or out-of-order events.
// ---------------------------------------------------------------------------

export type RetrievalTracePhase =
  | 'query'
  | 'lexical'
  | 'semantic'
  | 'graph'
  | 'tool_search'
  | 'tool_related'
  | 'tool_read'
  | 'rank'
  | 'select'
  | 'done'
  | 'error';

export type RetrievalTraceLevel = 'note' | 'block';

export type RetrievalTraceNodeKind = 'note' | 'block' | 'query' | 'external';

export type RetrievalTraceReason =
  | 'lexical'
  | 'semantic'
  | 'explicit'
  | 'backlink'
  | 'tag'
  | 'folder'
  | 'read'
  | 'selected'
  | 'pruned';

export type RetrievalTraceEdgeKind =
  | 'lexical'
  | 'semantic'
  | 'explicit'
  | 'backlink'
  | 'tag'
  | 'folder'
  | 'read'
  | 'contains'
  | 'pending-link';

export interface RetrievalTraceNode {
  /** Note path, `${notePath}#${blockId}`, `query:${traceId}`, or an external id. */
  id: string;
  kind: RetrievalTraceNodeKind;
  /** Human label for the graph. Never contains note body text. */
  title: string;
  notePath?: string;
  blockId?: string;
  parentId?: string;
  page?: number;
  headingPath?: string[];
  score?: number;
  reason?: RetrievalTraceReason;
}

export interface RetrievalTraceEdge {
  source: string;
  target: string;
  kind: RetrievalTraceEdgeKind;
  score?: number;
}

export interface RetrievalTraceCounts {
  lexical?: number;
  semantic?: number;
  graph?: number;
  pruned?: number;
  tool?: number;
  [key: string]: number | undefined;
}

export interface RetrievalTraceEvent {
  version: 1;
  traceId: string;
  seq: number;
  phase: RetrievalTracePhase;
  atMs: number;
  level: RetrievalTraceLevel;
  queryAnchor: string | null;
  nodes?: RetrievalTraceNode[];
  edges?: RetrievalTraceEdge[];
  selected?: string[];
  counts?: RetrievalTraceCounts;
  summary?: string | null;
  done?: boolean;
  error?: string | null;
}

export type WebSearchResult = {
  title: string;
  url: string;
  snippet: string;
};

// ---------------------------------------------------------------------------
// Wave 2 IPC contract mirrors (docs/IPC_CONTRACT.md). These types are the
// frontend's exact wire surface for provider onboarding, local Qwen 3.5 4B,
// web-search MCP, embeddings, tag rename and the upgraded related-notes tool.
// ---------------------------------------------------------------------------

/**
 * Providers that can complete browser OAuth sign-in. `'google'` is retained
 * only so legacy saved credentials can be read safely; Google Gemini uses an
 * API key and is never offered as a sign-in button.
 */
export type OAuthProvider = 'openrouter' | 'kilo' | 'openai' | 'google';
export type ProviderAuthMode = 'apiKey' | 'oauth' | 'none';

export interface AuthStartOAuthRequest {
  provider: OAuthProvider;
}

export interface OAuthSession {
  authMode: 'oauth';
  provider: OAuthProvider;
  accountLabel: string;
  credentialRef: string;
  expiresAt: number | null;
}

/**
 * Emitted by `auth_start_oauth` while a browser device-code flow (for example
 * Kilo AI Gateway) is waiting for approval; mirrors docs/IPC_CONTRACT.md.
 */
export interface OAuthDeviceCodeEvent {
  provider: string;
  code: string;
  verificationUrl: string;
  expiresIn?: number;
}

export interface AuthDisconnectRequest {
  provider: string;
  credentialRef: string;
}

export interface AuthDisconnectResponse {
  ok: boolean;
}

export interface ProviderTestRequest {
  provider: string;
  baseUrl?: string | null;
  apiKey?: string | null;
  credentialRef?: string | null;
  model?: string | null;
  authMode?: ProviderAuthMode | null;
}

export interface ProviderTestResult {
  ok: boolean;
  latencyMs: number;
  detectedModel: string | null;
  error: string | null;
}

export type ProviderListModelsRequest = Omit<ProviderTestRequest, 'model'>;

export interface ProviderModel {
  id: string;
  label: string;
  supportsVision: boolean;
  supportsTools: boolean;
}

export interface ProviderModelsResponse {
  models: ProviderModel[];
}

export interface DetectedLocalProvider {
  id: 'ollama' | 'lmstudio' | string;
  baseUrl: string;
  models: string[];
  available: boolean;
}

export interface DetectLocalProvidersResponse {
  providers: DetectedLocalProvider[];
}

export type LocalLlmModelId = 'Qwen3.5-4B-Q4_K_M' | string;
export type LocalLlmTierId = 'qwen3.5-4b' | 'qwen3.5-9b' | 'qwen3.5-35b-a3b';

export interface LocalLlmTierStatus {
  id: LocalLlmTierId;
  label: string;
  minRamGb: number;
  weightsSizeBytes: number;
  mmprojSizeBytes: number;
  installed: boolean;
  mmprojInstalled: boolean;
  recommended: boolean;
}

export interface LocalLlmStatus {
  modelId: LocalLlmModelId;
  installed: boolean;
  mmprojInstalled: boolean;
  runtimeInstalled: boolean;
  running: boolean;
  endpointUrl: string | null;
  downloading: boolean;
  progress: number;
  sizeBytes: number;
  systemRamGb: number;
  recommendedTier: LocalLlmTierId;
  selectedTier: LocalLlmTierId;
  tiers: LocalLlmTierStatus[];
  error: string | null;
}

export interface LocalLlmDownloadRequest {
  tierId?: LocalLlmTierId | null;
  includeVision: boolean;
}

export interface LocalLlmStartRequest {
  tierId?: LocalLlmTierId | null;
}

export interface LocalLlmDeleteRequest {
  tierId?: LocalLlmTierId | null;
}

export interface LocalLlmDownloadResponse {
  jobId: string;
}

export interface LocalLlmCancelDownloadResponse {
  ok: boolean;
}

export interface LocalLlmDeleteResponse {
  ok: boolean;
}

export interface LocalLlmStartResponse {
  endpointUrl: string;
  modelId: LocalLlmModelId;
}

export interface LocalLlmStopResponse {
  ok: boolean;
}

export type LocalLlmDownloadPhase = 'downloading' | 'verifying' | 'ready' | 'cancelled' | 'error';

export interface LocalLlmDownloadProgressEvent {
  modelId: LocalLlmModelId;
  tierId?: LocalLlmTierId;
  phase: LocalLlmDownloadPhase;
  stage?: 'runtime' | 'weights' | 'vision' | 'verifying' | 'ready';
  downloadedBytes: number;
  totalBytes: number;
  progress: number;
  error: string | null;
}

export interface AuthCapabilities {
  openrouterOauthAvailable: boolean;
  kiloOauthAvailable?: boolean;
  openaiOauthAvailable?: boolean;
  googleOauthAvailable: boolean;
  googleAiStudioUrl: string;
}

/** Bundled custom-font formats accepted by the desktop font store. */
export type CustomFontFormat = 'ttf' | 'otf' | 'woff2';

/** One imported user font stored under `<appDataDir>/fonts`. */
export interface CustomFontEntry {
  id: string;
  family: string;
  fileName: string;
  format: CustomFontFormat;
  sizeBytes: number;
}

export interface CustomFontListResponse {
  fonts: CustomFontEntry[];
}

export interface ImportCustomFontRequest {
  path?: string | null;
}

export interface CustomFontData {
  id: string;
  family: string;
  format: CustomFontFormat;
  dataBase64: string;
}

export interface ReadCustomFontDataRequest {
  id: string;
}

export interface DeleteCustomFontRequest {
  id: string;
}

export interface CustomFontDeleteResponse {
  ok: boolean;
}

/** Dark palette variants layered over the active archetype. */
export type DarkVariant = 'default' | 'pure-black';

export interface WebSearchMcpStatus {
  enabled: boolean;
  installed: boolean;
  running: boolean;
  nodeAvailable: boolean;
  browserPath: string | null;
  message: string;
}

export interface WebSearchMcpInstallResult {
  ok: boolean;
  message: string;
}

export interface WebSearchMcpSetEnabledRequest {
  enabled: boolean;
}

export interface WebSearchMcpEnabledResult {
  enabled: boolean;
  running: boolean;
}

export type EmbeddingModelState = 'ready' | 'downloading' | 'missing' | 'error';

export interface EmbeddingModelStatus {
  state: EmbeddingModelState;
  model: string;
  dimensions: number;
  contextTokens: number;
  indexedNotes: number;
  indexedBlocks: number;
  message: string;
}

export interface RenameTopicTagRequest {
  oldTag: string;
  newTag: string;
}

export interface RenameTopicTagResponse {
  updatedNotes: number;
}

/** Upgraded `get_related_notes` tool input (agent_call_tool). */
export interface RelatedNotesInput {
  noteId?: string;
  query?: string;
  topic?: string;
  limit?: number;
}

export type SearchKnowledgeMode = '' | 'lexical' | 'semantic' | 'hybrid';

export type SearchMatchKind = 'title' | 'alias' | 'tag' | 'heading' | 'block' | 'content';

export interface SearchHit {
  noteId: string;
  blockId: string | null;
  path: string;
  title: string;
  snippet: string;
  score: number;
  lexical: number | null;
  semantic: number | null;
  /** Highest-priority signal that matched the note (null for semantic-only hits). */
  matchKind?: SearchMatchKind | null;
  /** Matched heading breadcrumb path when the match is inside a heading/headed block. */
  heading?: string | null;
}

export interface SearchKnowledgeRequest {
  text: string;
  mode?: SearchKnowledgeMode;
  folder?: string | null;
  tag?: string | null;
  offset?: number;
  limit?: number;
  traceId?: string | null;
  requestGroup?: string | null;
}

export interface SearchKnowledgePage {
  items: SearchHit[];
  degraded: string | null;
  nextOffset: number | null;
}

export interface StudyChatRequest {
  vaultPath: string;
  sessionId: string;
  message: string;
  requestId?: string | null;
  providerId?: string | null;
  webEnabled?: boolean;
}

export interface StudyChatMessage {
  id: string;
  sessionId: string;
  role: 'assistant' | string;
  content: string;
  metadata: string | null;
  createdAt: number;
}

export interface StudyChatDeltaEvent {
  vaultPath: string;
  conversationId: string;
  delta: string;
  done: boolean;
}

// ---------------------------------------------------------------------------
// Podcast TTS + study-task-progress — mirrors docs/IPC_CONTRACT.md.
// ---------------------------------------------------------------------------

export type PodcastTtsState = 'ready' | 'missing' | 'downloading' | 'error';

export interface PodcastVoiceProfile {
  id: string;
  name: string;
  role: string;
  sampleAvailable: boolean;
}

export interface PodcastTtsStatus {
  state: PodcastTtsState;
  model: string;
  voices: PodcastVoiceProfile[];
  message: string;
}

/** Best-effort progress events while the local podcast TTS model downloads on demand. */
export interface PodcastTtsProgressEvent {
  state: 'downloading' | 'ready' | 'error';
  downloadedBytes?: number;
  totalBytes?: number;
  fileIndex?: number;
  totalFiles?: number;
  message?: string;
}

export interface PodcastSpeakerMapping {
  speakerId: string;
  voiceId: string;
}

export interface StudyGeneratePodcastAudioRequest {
  vaultPath: string;
  artifactId: string;
  speakers: PodcastSpeakerMapping[];
  requestId?: string | null;
}

export interface PodcastAudioResult {
  artifactId: string;
  audioPath: string;
  durationSec: number;
  sizeBytes: number;
}

export interface StudyPreviewVoiceRequest {
  voiceId: string;
}

export type StudyTaskProgressState = 'queued' | 'running' | 'done' | 'failed' | 'cancelled';
export type StudyTaskTier = 'quick' | 'standard' | 'heavy';

export interface StudyTaskProgressEvent {
  vaultPath: string;
  requestId: string | null;
  jobId: string;
  progress: number;
  stage?: string | null;
  currentSegment?: number | null;
  totalSegments?: number | null;
  collectionId?: string | null;
  state?: StudyTaskProgressState | null;
  tier?: StudyTaskTier | null;
  activeWorkers?: number | null;
  maxWorkers?: number | null;
}

/** Emitted by study_generate when material cites notes outside the notebook sources. */
export interface StudyMissingSourcesNote {
  id: string;
  title: string;
  path: string;
}

export interface StudyMissingSourcesEvent {
  vaultPath: string;
  collectionId: string;
  requestId: string | null;
  kind: string;
  notes: StudyMissingSourcesNote[];
}

// ---------------------------------------------------------------------------
// Document ingest options — mirrors prepare_document_import / batch contract.
// ---------------------------------------------------------------------------

export type OcrMode = 'off' | 'adaptive' | 'on';

export type VideoVisualAnalysis = 'off' | 'ocr' | 'vision' | 'ocr_and_vision';

export type WebCrawlScope = 'single' | 'sublinks';

export interface PrepareDocumentImportRequest {
  kind: 'file' | 'url';
  value: string;
  method: string;
  savedRevision: string | null;
  folder: string;
  ocrMode: OcrMode;
  videoVisualAnalysis: VideoVisualAnalysis;
  webCrawlScope?: WebCrawlScope;
  maxSublinks?: number;
}

export interface PrepareDocumentBatchRequest {
  files: string[];
  folders: string[];
  includeSubfolders: boolean;
  method: string;
  folder: string;
  ocrMode: OcrMode;
  videoVisualAnalysis: VideoVisualAnalysis;
  urls?: string[];
  webCrawlScope?: WebCrawlScope;
  maxSublinks?: number;
}

// ---------------------------------------------------------------------------
// Notebook sidebar source chooser bridge (App <-> StudyWorkspace <-> Sidebar).
// ---------------------------------------------------------------------------

export interface NotebookWebSource {
  id: string;
  title: string;
  url?: string;
}

export interface NotebookWebSourcePreview {
  id: string;
  title: string;
  url?: string;
  text: string;
  missing?: boolean;
}

export interface NotebookSourceChooserState {
  enabled: boolean;
  notebookId: string | null;
  notebookTitle: string;
  selectedSourceIds: Set<string>;
  sourceIdByPath: Map<string, string>;
  selectedSourcePaths: Set<string>;
  /** Web sources (Discover / Deep Research) attached to the active notebook. */
  webSources: NotebookWebSource[];
}

export interface NotebookSourceTreeInvalidation {
  token: number;
  clearAll: boolean;
  /** Folders whose recursive source id cache changed (includes ancestors). */
  folders: string[];
  /** Folders whose descendant folder caches/paths may have changed (moved/removed/added folders). */
  folderPrefixes: string[];
  removedPaths: string[];
  addedPaths: string[];
  movedNotes: Array<{ oldRelativePath: string; newRelativePath: string }>;
  movedFolders: Array<{ oldRelativePath: string; newRelativePath: string }>;
  removedFolders: string[];
  addedFolders: string[];
}

export interface NotebookSourceChooserActions {
  toggleNoteSource: (notePathOrId: string, checked: boolean) => void;
  removeSource: (sourceId: string) => void;
  previewSource: (sourceId: string) => Promise<NotebookWebSourcePreview | null>;
  /** Resolve stable source ids for the visible note rows via `sourceIdsForPaths`. */
  requestSourceIdsForPaths?: (paths: string[]) => void | Promise<boolean>;
  /** Resolve every note source id below a folder via recursive `folderSourceIds`. */
  resolveFolderSourceIds?: (folder: string) => Promise<StudyFolderSourceIdsResponse | null>;
  /** Add/remove all notes in a folder atomically, enforcing the 500-source limit. */
  toggleFolderSource?: (folder: string, checked: boolean) => void;
}

export const EMPTY_SOURCE_CHOOSER_STATE: NotebookSourceChooserState = {
  enabled: false,
  notebookId: null,
  notebookTitle: '',
  selectedSourceIds: new Set(),
  sourceIdByPath: new Map(),
  selectedSourcePaths: new Set(),
  webSources: [],
};

/**
 * Normalizes a vault path for comparisons and event correlation: strips
 * Windows `\\?\` verbatim prefixes, unifies separators, removes trailing
 * slashes and folds case (Windows paths are case-insensitive). The backend
 * contract guarantees normalized paths in event payloads; older configs may
 * still carry a verbatim or differently-cased path.
 */
export function normalizeVaultPath(value: string | null | undefined): string {
  let path = String(value ?? '').trim();
  if (!path) return '';
  // Verbatim UNC first, then ordinary verbatim paths (drive or root alias).
  path = path.replace(/^\\\\\?\\UNC\\/i, '\\\\').replace(/^\/\/\?\/UNC\//i, '//');
  path = path.replace(/^\\\\\?\\/, '').replace(/^\/\/\?\//, '');
  path = path.replace(/\\/g, '/').replace(/\/+/g, '/');
  if (path.length > 1 && !/^[A-Za-z]:\/$/.test(path)) path = path.replace(/\/+$/, '');
  return path.toLowerCase();
}

export function vaultPathsEqual(a: string | null | undefined, b: string | null | undefined): boolean {
  return normalizeVaultPath(a) === normalizeVaultPath(b);
}

export interface OmniRouteConfig {
  /** Provider id from the API provider registry (see apiProviders.ts). */
  provider: string;
  apiKey: string;
  credentialRef?: string;
  /** Credential strategy persisted alongside the provider (e.g. `oauth`, `local`). */
  authMode?: ProviderAuthMode | 'api_key' | 'local';
  /** Human-readable account label for OAuth credentials. */
  accountLabel?: string;
  /** Provider whose OAuth flow issued the credential. */
  oauthProvider?: OAuthProvider;
  /** Unix epoch milliseconds when the OAuth access token expires. */
  tokenExpiresAt?: number | null;
  baseUrl: string;
  model: string;
  /** Chat sampling temperature (0..2) sent with every AI request. */
  temperature: number;
  /** When true, the user profile below is injected into AI system prompts. */
  injectUserProfile: boolean;
  /** Free-form user context prepended to AI prompts when injectUserProfile is on. */
  userProfile: string;
}

// Result of a full vault index: note metadata plus every folder under the
// vault (POSIX-style relative paths), including folders with no notes, so the
// sidebar can render the real folder structure.
export interface IndexedVault {
  files: NoteFile[];
  folders: string[];
  /** Canonical vault root after resolving mapped drives, symlinks and UNC paths. */
  vaultPath?: string;
  totalNotes?: number;
  /** Too many notes for one list: `files` and `folders` are empty. */
  truncated?: boolean;
}

export interface OpenedVault {
  /** Canonical vault root. */
  vaultPath: string;
}

// One entry in a note's version timeline: the oldest original (version_id
// null) or a later version. Text is fetched per version.
// Tauri serializes Rust struct fields as they are (snake_case).
export interface NoteVersionInfo {
  version_id: number | null;
  created_at: string;
  added: number;
  removed: number;
  size: number;
}

export interface NoteVersionText {
  content: string;
  /** Line patch (` `, `+`, `-`) from the compared text to this version. */
  changes: string | null;
}

export interface AppSettings {
  models?: {
    privacy: 'strict_local' | 'ask_before_cloud' | 'hybrid' | 'cloud_allowed';
    idleSeconds: number;
    routes: Record<string, string>;
    providers?: Array<{ id: string; name: string; config: OmniRouteConfig; capabilities: string[] }>;
    /** 'until_failure' has no application deadline; 'custom' uses requestTimeoutSeconds. */
    requestTimeoutMode?: 'until_failure' | 'custom';
    /** Custom model-request deadline in seconds (10..3600). */
    requestTimeoutSeconds?: number;
  };
  vaultPath: string;
  /** Address of the user's own SearXNG server for Research; empty is off. */
  researchSearxngUrl?: string;
  ingestionScript: string;
  ingestionEngine: 'python' | 'rust';
  omniRoute: OmniRouteConfig & {
    temperature: number;
    injectUserProfile: boolean;
  };
  appearance: {
    /** Design language: 'industrial' (square, opaque, razor-sharp technical) or 'gloss' (rounded, translucent, deep blur + vibrant blue accent). */
    themeStyle: 'industrial' | 'gloss';
    /** Color scheme: 'dark' or 'light'. */
    themeMode: 'dark' | 'light';
    /**
     * Dark-only palette variant: 'default' keeps the archetype's dark palette,
     * 'pure-black' uses a true OLED #000000 canvas.
     */
    darkVariant?: DarkVariant;
    /** App UI font choice (bundled id, custom:<id>, or 'theme-default'). */
    uiFont?: string;
    /** Note editor / read-mode font choice (bundled id, custom:<id>, or 'match-ui'). */
    editorFont?: string;
    /** Code / monospace font choice (bundled id, custom:<id>, or 'jetbrains-mono'). */
    monoFont?: string;
    startupView: AppPage;
    defaultGraphMode: '2d' | '3d';
    backgroundPattern: 'grid' | 'mesh' | 'solid';
    aiPanelOpenOnStart: boolean;
    sidebarCollapsedOnStart: boolean;
    linkHubVisibleByDefault: boolean;
    linkHubDefaultHeight: number;
    labelQuality: 'standard' | 'high';
    autoRotateOnLoad: boolean;
    autoRotateSpeed: number;
    /** Brand accent color (hex) applied as the CSS --color-brand-* ramp. */
    accentColor: string;
    /** Color of the button/slider hover underglow (hex). */
    hoverGlowColor: string;
    /** Base color for knowledge-graph nodes (hex). */
    graphNodeColor: string;
    /** Custom app icon as a data URL (empty = default /logo.png). */
    appIcon: string;
    /** Status line beside the sidebar logo; supports {date} and {time} tokens. */
    sidebarStatusText: string;
    /** Opacity of Liquid Gloss glass surfaces (0.0–1.0). Only affects the 'gloss' theme style. */
    liquidGlassOpacity: number;
    /**
     * Liquid Gloss optical effects. 'full' keeps live per-control refraction;
     * 'balanced' disables it and the blur on dense controls; 'off' disables
     * decorative backdrop blur across Glisse surfaces.
     */
    glossEffects: 'full' | 'balanced' | 'off';
    /** Backdrop drawn behind the app panels. */
    backgroundEnvironment: 'none' | 'solar-system' | 'stars' | 'clouds' | 'prism';
    /** Backdrop behind the graphs; 'match' follows the app backdrop. */
    graphBackdrop: 'none' | 'match' | 'prism' | 'solar-system' | 'stars' | 'clouds';
    /** 3D knowledge-graph visual style: regular force constellation, living brain, or Neural View point cloud. */
    graph3dStyle: 'regular' | 'brain' | 'neural';
    /** 3D Brain display mode: living particle brain or explicit note nodes. */
    brainDisplay: 'living' | 'nodes';
    /** Brain note node size multiplier (0.35..2.5, default 1). Scales nodes, links, pulses. */
    brainNodeSize?: number;
    /** Neural View: request block satellite geometry (includeBlocks, default false). */
    neuralShowBlocks?: boolean;
    /** Neural View: enable glow rendering (default false). */
    neuralGlow?: boolean;
    /** Neural View: folder color palette (default 'prism-cyan'). */
    neuralPalette?: NeuralPalette;
    /** Subtle bloom and luminous glow in Regular 3D and Brain graphs (default true). */
    graphBioluminescence?: boolean;
  };
  editor: {
    defaultMode?: 'edit' | 'preview';
    autosaveDebounceMs: number;
    fullRenderLineThreshold: number;
    findDebounceMs: number;
  };
  linking: {
    autoLinkOnSave: boolean;
    similarityThreshold: number; // Rust MIN_SIMILARITY_SCORE (default 0.48)
    embedDebounceMs: number;
    backfillOnVaultOpen: boolean;
    embeddingThreads: number; // fastembed intra-op cap (default 1)
    embeddingBatchSize: number;
    persistNodePositions: boolean;
  };
  system: {
    watchVault: boolean;
    syncH1OnStartup: boolean;
    versionRetentionDays: number;
  };
  /**
   * Concurrent background study task workers (`RuntimeConfig.study`).
   * Optional for backward compatibility; defaults `{ minWorkers: 1, maxWorkers: 4 }`.
   */
  study?: {
    minWorkers: number;
    maxWorkers: number;
  };
}

// Unified API Wrapper mapping frontend calls to Tauri Rust commands
// Lines reach ingestion.log in the order they were logged.
const appendIngestion = serialQueue();

export const tauriAPI = {
  selectFile: async (): Promise<string | null> => {
    return await invoke<string | null>('select_file');
  },
  selectFiles: async (): Promise<string[]> => {
    return await invoke<string[]>('select_files');
  },
  selectIngestFolder: async (): Promise<string | null> => {
    return await invoke<string | null>('select_ingest_folder');
  },
  selectFolder: async (): Promise<string | null> => {
    return await invoke<string | null>('select_folder');
  },
  // Indexes the vault in Rust (bounded worker pool) and returns lightweight
  // metadata WITHOUT contents (`content` is absent). Note contents are fetched
  // lazily via `readFile` when opened; the Editor/App normalize `undefined`
  // to an empty string where needed. Also returns every folder under the
  // vault (incl. empty ones) so the sidebar can render the real tree.
  // Activates the vault without reading its notes. `sequence` must increase
  // with every call so a late request cannot replace a newer vault.
  openVault: async (vaultPath: string, sequence: number): Promise<OpenedVault | null> => {
    return await invoke<OpenedVault | null>('open_vault', { vaultPath, sequence });
  },
  indexVault: async (vaultPath: string): Promise<IndexedVault> => {
    return await invoke<IndexedVault>('index_vault', { vaultPath });
  },
  // Content-free knowledge graph (nodes + edges) straight from SQLite.
  getGraph: async (): Promise<GraphPayload> => {
    return await invoke<GraphPayload>('get_graph');
  },
  // Monotonic graph structural version (u64) - O(1) replacement for comparing
  // full node/link signature strings on large vaults.
  getGraphVersion: async (): Promise<number> => {
    return await invoke<number>('get_graph_version');
  },
  // Paged vault tree snapshot served from the SQLite cache. The root query
  // (parentRelativePath '' / null, offset 0) also returns every folder with
  // authoritative direct children counts so the sidebar can render "items"
  // badges for 1,000,000-note vaults without pulling all notes into JS.
  getVaultTreeSnapshot: async (request: GetVaultTreeSnapshotRequest): Promise<VaultTreeSnapshot> => {
    return await invoke<VaultTreeSnapshot>('get_vault_tree_snapshot', {
      vaultPath: request.vaultPath,
      parentRelativePath: request.parentRelativePath ?? null,
      offset: request.offset ?? 0,
      limit: request.limit ?? 500,
      cursor: request.cursor ?? null,
      rescan: request.rescan === true,
    });
  },
  // Instant virtual relocation (folder/note move or rename). Accepts the
  // logical-to-physical overlay immediately; physical disk/index/backlink work
  // continues in the background and reports via `vault-relocation-progress`.
  relocateVaultEntry: async (request: RelocateVaultEntryRequest): Promise<RelocateVaultEntryResponse> => {
    return await invoke<RelocateVaultEntryResponse>('relocate_vault_entry', { request });
  },
  // Batched reference resolution (up to 1000 targets) - canonical backend
  // disambiguation for links, previews, and embeds in paged 1M-note mode.
  resolveNoteRefs: async (request: ResolveNoteRefsRequest): Promise<ResolvedNoteRef[]> => {
    return await invoke<ResolvedNoteRef[]>('resolve_note_refs', {
      vaultPath: request.vaultPath,
      fromPath: request.fromPath ?? null,
      targets: request.targets,
    });
  },
  // Atomically commits parent content and all split section notes, indexes
  // them, emits a vault-tree-delta, and returns the created paths.
  applyNoteSplit: async (request: ApplyNoteSplitRequest): Promise<ApplyNoteSplitResponse> => {
    return await invoke<ApplyNoteSplitResponse>('apply_note_split', { request });
  },
  scanNoteMentions: async (request: ScanNoteMentionsRequest): Promise<NoteMention[]> => {
    return await invoke<NoteMention[]>('scan_note_mentions', {
      notePath: request.notePath,
      content: request.content,
      limit: request.limit ?? null,
    });
  },
  getIncomingMentions: async (request: GetIncomingMentionsRequest): Promise<IncomingMentionsPage> => {
    return await invoke<IncomingMentionsPage>('get_incoming_mentions', {
      notePath: request.notePath,
      limit: request.limit ?? null,
    });
  },
  getTopicSummaries: async (request: GetTopicSummariesRequest = {}): Promise<TopicSummariesPage> => {
    return await invoke<TopicSummariesPage>('get_topic_summaries', {
      filter: request.filter ?? null,
      sort: request.sort ?? null,
      offset: request.offset ?? null,
      limit: request.limit ?? null,
    });
  },
  getTopicNotes: async (request: GetTopicNotesRequest): Promise<TopicNotesPage> => {
    return await invoke<TopicNotesPage>('get_topic_notes', {
      tag: request.tag,
      cursor: request.cursor ?? null,
      limit: request.limit ?? null,
    });
  },
  findNotesByTitle: async (request: FindNotesByTitleRequest): Promise<NoteTitleMatch[]> => {
    return await invoke<NoteTitleMatch[]>('find_notes_by_title', {
      title: request.title,
      limit: request.limit ?? null,
    });
  },
  duplicateNote: async (request: DuplicateNoteRequest): Promise<VaultTreeNoteEntry> => {
    return await invoke<VaultTreeNoteEntry>('duplicate_note', {
      vaultPath: request.vaultPath,
      sourcePath: request.sourcePath,
      content: request.content ?? null,
    });
  },
  getGraphNeighborhood: async (request: GetGraphNeighborhoodRequest = {}): Promise<GraphNeighborhoodPayload> => {
    return await invoke<GraphNeighborhoodPayload>('get_graph_neighborhood', {
      activeNotePath: request.activeNotePath ?? null,
      focusId: request.focusId ?? null,
      maxNodes: request.maxNodes ?? null,
      includeTopics: request.includeTopics ?? null,
    });
  },
  getGraphBinary: async (request: GetGraphBinaryRequest = {}): Promise<ArrayBuffer> => {
    return await invoke<ArrayBuffer>('get_graph_binary', {
      includeFolders: request.includeFolders ?? null,
      includeTopics: request.includeTopics ?? null,
    });
  },
  getGraphNodes: async (request: GetGraphNodesRequest): Promise<GraphNodesPage> => {
    return await invoke<GraphNodesPage>('get_graph_nodes', {
      graphVersion: request.graphVersion,
      indices: request.indices,
      includeFolders: request.includeFolders ?? null,
      includeTopics: request.includeTopics ?? null,
    });
  },
  findGraphNodes: async (request: FindGraphNodesRequest): Promise<GraphNodeMatchesPage> => {
    return await invoke<GraphNodeMatchesPage>('find_graph_nodes', {
      graphVersion: request.graphVersion,
      ids: request.ids,
      includeFolders: request.includeFolders ?? null,
      includeTopics: request.includeTopics ?? null,
    });
  },
  getNeuralProjectionBinary: async (includeBlocks = false): Promise<ArrayBuffer> => {
    return await invoke<ArrayBuffer>('get_neural_projection_binary', {
      includeBlocks: Boolean(includeBlocks),
    });
  },
  getNeuralFolders: async (
    projectionVersion: number,
    activeNotePath: string | null = null,
  ): Promise<NeuralFoldersPayload> => {
    return await invoke<NeuralFoldersPayload>('get_neural_folders', {
      projectionVersion,
      activeNotePath,
    });
  },
  getNeuralHoverMeta: async (
    projectionVersion: number,
    kind: 'note' | 'block',
    indices: number[],
  ): Promise<NeuralHoverMetaPayload> => {
    return await invoke<NeuralHoverMetaPayload>('get_neural_hover_meta', {
      projectionVersion,
      kind,
      indices,
    });
  },
  getNeuralProjectionStatus: async (): Promise<NeuralProjectionStatus> => {
    return await invoke<NeuralProjectionStatus>('get_neural_projection_status');
  },
  recomputeNeuralProjection: async (
    matryoshkaDim: 128 | 256 = 256,
  ): Promise<NeuralProjectionStatus> => {
    return await invoke<NeuralProjectionStatus>('recompute_neural_projection', {
      matryoshkaDim,
    });
  },
  getEmbeddingProgress: async (): Promise<EmbeddingProgress> => {
    return await invoke<EmbeddingProgress>('get_embedding_progress');
  },
  searchKnowledge: async (request: SearchKnowledgeRequest): Promise<SearchKnowledgePage> => {
    return await invoke<SearchKnowledgePage>('search_knowledge', {
      query: {
        text: request.text,
        mode: request.mode ?? 'hybrid',
        folder: request.folder ?? null,
        tag: request.tag ?? null,
        offset: request.offset ?? 0,
        limit: request.limit ?? 100,
        traceId: request.traceId ?? null,
        requestGroup: request.requestGroup ?? null,
      },
    });
  },
  studyFolderSourceIds: async (
    vaultPath: string,
    request: StudyFolderSourceIdsRequest,
  ): Promise<StudyFolderSourceIdsResponse> => {
    return await invoke<StudyFolderSourceIdsResponse>('study_request', {
      vaultPath,
      action: 'folderSourceIds',
      payload: { folder: request.folder, limit: request.limit },
    });
  },
  studySourceIdsForPaths: async (
    vaultPath: string,
    request: StudySourceIdsForPathsRequest,
  ): Promise<StudySourceIdsForPathsResponse> => {
    return await invoke<StudySourceIdsForPathsResponse>('study_request', {
      vaultPath,
      action: 'sourceIdsForPaths',
      payload: { paths: request.paths },
    });
  },
  readFile: async (filePath: string): Promise<string> => {
    return await readNote(filePath);
  },
  // Space-optimized delta version history: records a snapshot only when the
  // frontend explicitly asks (explicit save, note switch/unmount, formatter
  // run, 30s idle debounce) — never per autosave.
  // A failure is logged here and shown once, so callers that only checkpoint
  // may ignore it. Notes over the history limit are left out.
  recordNoteVersion: async (notePath: string, content: string): Promise<number | null> => {
    if (!fitsHistory(content)) return null;
    try {
      return await invoke<number | null>('record_note_version', { notePath, content });
    } catch (error) {
      reportCheckpointFailure(notePath, error);
      throw error;
    }
  },
  // The version timeline of a note, oldest first, without the texts.
  getNoteVersions: async (notePath: string): Promise<NoteVersionInfo[]> => {
    return await invoke<NoteVersionInfo[]>('get_note_history', { notePath });
  },
  // One version's text; with `current`, also what differs from it.
  getNoteVersion: async (notePath: string, versionId: number | null, current: string | null): Promise<NoteVersionText> => {
    return await invoke<NoteVersionText>('reconstruct_note_version', { notePath, targetDeltaId: versionId ?? 0, current });
  },
  renameFolder: async (data: { vaultPath: string; oldRelativePath: string; newRelativePath: string }): Promise<{ success: boolean; error?: string }> => {
    try {
      await afterSaves(`${data.vaultPath}/${data.oldRelativePath}`, () =>
        invoke('rename_folder', {
          vaultPath: data.vaultPath,
          oldRelativePath: data.oldRelativePath,
          newRelativePath: data.newRelativePath,
        }),
      );
      return { success: true };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  writeFile: async (data: { filePath: string; content: string }): Promise<{ success: boolean; error?: string }> => {
    try {
      await writeNote(data.filePath, data.content);
      return { success: true };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  createFile: async (data: { vaultPath: string; relativePath: string; content?: string }): Promise<{ success: boolean; fullPath?: string; error?: string }> => {
    try {
      const fullPath = await invoke<string>('create_file', { 
        vaultPath: data.vaultPath, 
        relativePath: data.relativePath, 
        content: data.content 
      });
      return { success: true, fullPath };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  deleteFile: async (filePath: string): Promise<{ success: boolean; item?: TrashItem | null; error?: string }> => {
    try {
      const item = await afterSaves(filePath, () => invoke<TrashItem | null>('delete_file', { filePath }));
      forgetUnsaved(filePath);
      return { success: true, item };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  createFolder: async (data: { vaultPath: string; relativePath: string }): Promise<{ success: boolean; fullPath?: string; error?: string }> => {
    try {
      const fullPath = await invoke<string>('create_folder', {
        vaultPath: data.vaultPath,
        relativePath: data.relativePath,
      });
      return { success: true, fullPath };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  deleteFolder: async (data: { vaultPath: string; relativePath: string; onlyIfEmpty?: boolean }): Promise<{ success: boolean; item?: TrashItem | null; error?: string }> => {
    try {
      const item = await afterSaves(`${data.vaultPath}/${data.relativePath}`, () =>
        invoke<TrashItem | null>('delete_folder', {
          vaultPath: data.vaultPath,
          relativePath: data.relativePath,
          onlyIfEmpty: data.onlyIfEmpty ?? false,
        }),
      );
      forgetUnsaved(`${data.vaultPath}/${data.relativePath}`);
      return { success: true, item };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  renameFile: async (data: { oldPath: string; newPath: string }): Promise<{ success: boolean; error?: string }> => {
    try {
      await afterSaves(data.oldPath, () =>
        invoke('rename_file', { oldPath: data.oldPath, newPath: data.newPath }),
      );
      return { success: true };
    } catch (err: any) {
      return { success: false, error: err.toString() };
    }
  },
  // Runs the command stored in the saved settings, never one passed from here.
  runIngestionScript: async (data: { vaultPath: string }): Promise<{ success: boolean; output: string }> => {
    try {
      const output = await invoke<string>('run_ingestion_script', { vaultPath: data.vaultPath });
      return { success: true, output };
    } catch (err: any) {
      return { success: false, output: err.toString() };
    }
  },
  runBuiltinExtractorAsync: async (data: { vaultPath: string; ingestType: 'url' | 'file'; value: string; ytMethod: string }): Promise<{ success: boolean; output: string; error?: string }> => {
    try {
      const output = await invoke<string>('run_builtin_extractor_async', {
        vaultPath: data.vaultPath,
        ingestType: data.ingestType,
        value: data.value,
        ytMethod: data.ytMethod,
      });
      return { success: true, output };
    } catch (err: any) {
      return { success: false, output: err.toString(), error: err.toString() };
    }
  },
  runExtractorInstaller: async (): Promise<{ success: boolean; output: string }> => {
    try {
      const output = await invoke<string>('run_extractor_installer');
      return { success: true, output };
    } catch (err: any) {
      return { success: false, output: err.toString() };
    }
  },
  extractorEnvStatus: async (): Promise<{ state: string; detail: string; python: string | null }> => {
    return await invoke('extractor_env_status');
  },
  prepareExtractorEnvironment: async (): Promise<{ state: string; detail: string; python: string | null }> => {
    return await invoke('prepare_extractor_environment');
  },
  appendIngestionLog: async (level: string, message: string): Promise<void> => {
    try {
      await appendIngestion(() => invoke('append_ingestion_log', { level, message }));
    } catch (err) {
      console.error('Failed to append ingestion log file entry:', err);
    }
  },
  // --- Rust runtime config bridge ------------------------------------------
  // Settings are persisted by Rust to ~/.prism/settings.json (single source
  // of truth), with localStorage kept only as a legacy migration source.
  // Returns null when no config file exists yet (first run / corrupt file) so
  // the frontend can migrate legacy localStorage settings before saving.
  getRuntimeConfig: async (): Promise<AppSettings | null> => {
    return await invoke<AppSettings | null>('get_runtime_config');
  },
  // Persists the full settings object and hot-applies the runtime-tunable
  // values (similarity threshold, embedding batch) on the Rust side.
  saveRuntimeConfig: async (settings: AppSettings): Promise<SettingsSaveResult> => {
    return await invoke<SettingsSaveResult>('save_runtime_config', { config: settings });
  },
  // Deletes version-history rows older than `retentionDays` (0 = keep all).
  purgeExpiredHistory: async (retentionDays: number): Promise<void> => {
    await invoke('purge_expired_history', { retentionDays });
  },
  getIngestionEngineStatus: async (): Promise<{ engine: string; rustAvailable: boolean; rustPath?: string | null; reason?: string }> => {
    return await invoke('get_ingestion_engine_status');
  },
  // Fully closes Prism and starts a fresh instance (real process restart, not
  // a webview reload). Never resolves on success — the process exits.
  relaunchApp: async (): Promise<void> => {
    await invoke('relaunch_app');
  },
  // Web search via DuckDuckGo (no API key needed) — returns top 5 results.
  webSearch: async (query: string): Promise<WebSearchResult[]> => {
    return await invoke<WebSearchResult[]>('web_search', { query });
  },
  onVaultChanged: (callback: (data: { eventType: string; filename: string }) => void) => {
    // Return unsubscribe no-op since UI action saves trigger list refresh directly
    return () => {};
  },
  isElectron: false,
};

export interface SettingsSaveResult {
  settings: AppSettings;
  runtimeWarning: string | null;
}

// A committed save whose live application failed. The UI must retain the
// canonical settings and explain that a restart/repair is still needed.
export class SettingsApplyError extends Error {
  constructor(message: string, public readonly savedSettings: AppSettings) {
    super(message);
    this.name = 'SettingsApplyError';
  }
}

// --- Research runtime -------------------------------------------------------
// Mirrors the Rust research contract exactly; the backend owns the scoring and
// extraction, the UI only selects and files the resulting sources.
export type ResearchDepth = 'discover' | 'deep';

export interface ResearchRelevance {
  lexical: number;
  domain: number;
  freshness: number;
  graphProximity: number;
  finalScore: number;
}

export interface ResearchCandidate {
  key: string;
  title: string;
  url: string;
  domain: string;
  snippet: string;
  extractedChars: number;
  relevance: ResearchRelevance;
  duplicateOf: string | null;
  why: string;
  /** Stable citation number; never renumbered once set. */
  n?: number | null;
  /** YYYY-MM-DD */
  publishedAt?: string | null;
  /** Short exact quotes that matched. */
  passages?: string[];
  cited?: boolean;
  /** False while only the search passages are stored. */
  fullText?: boolean;
}

export interface ResearchStats {
  found: number;
  sites: number;
  read: number;
  cited: number;
  seconds: number;
  /** Sources in the session list. Absent or 0 in old sessions. */
  kept?: number;
}

export type ResearchAnswerState = 'none' | 'writing' | 'done' | 'failed';

export interface ResearchSession {
  sessionId: string;
  jobId: string;
  query: string;
  depth: ResearchDepth;
  includeWeb: boolean;
  useSources: boolean;
  collectionId: string | null;
  status: 'queued' | 'running' | 'done' | 'failed' | 'cancelled';
  phase: string;
  progress: number;
  candidates: ResearchCandidate[];
  addedKeys: string[];
  error: string | null;
  created: number;
  /** Markdown with citations as [1] or [2][5]. Absent in old saved sessions. */
  answer?: string;
  answerState?: ResearchAnswerState;
  answerError?: string | null;
  queries?: string[];
  stats?: ResearchStats;
  followUps?: string[];
  notices?: string[];
  followUpOf?: string | null;
  /** UTF-16 [start, end) ranges of `answer` whose numbers no cited source has. */
  unchecked?: number[][];
}

export interface ResearchSummary {
  sessionId: string;
  query: string;
  depth: ResearchDepth;
  status: ResearchSession['status'];
  created: number;
  stats?: ResearchStats;
  followUpOf?: string | null;
}

export interface ResearchActivityEvent {
  jobId: string;
  sessionId: string;
  queries: string[];
  stats: ResearchStats;
  notices: string[];
}

export interface ResearchAnswerEvent {
  jobId: string;
  sessionId: string;
  /** The whole answer so far. */
  text: string;
  done: boolean;
}

export interface ResearchStartArgs {
  vaultPath: string;
  collectionId?: string;
  query: string;
  depth: ResearchDepth;
  includeWeb: boolean;
  useSources: boolean;
  requestId?: string;
  followUpOf?: string;
}

export interface ResearchPhaseEvent {
  jobId: string;
  sessionId: string;
  phase: string;
  progress: number;
  detail?: string;
}

/** Opens the notebook Research panel from the Vault Sidebar action. */
export interface NotebookResearchRequest {
  key: number;
  depth: ResearchDepth;
}

export interface ResearchCandidatesEvent {
  jobId: string;
  sessionId: string;
  candidates: ResearchCandidate[];
}
