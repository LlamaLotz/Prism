import './viewStyles';
import { PdfWorkspace } from './components/editor/PdfWorkspace';
import { noteGraph } from './services/folderGraph';
import { MoveNoteDialog } from './components/FolderPicker';
import { relocateNote } from './services/editorRelocation';
import { AssistantWorkspace, BatchImportReview, Editor, GraphViewContainer, IngestModal, ResearchDialog, SettingsPage, StudyWorkspace, TopicsView, preloadViewsWhenIdle } from './components/lazyViews';
import { preload3D } from './components/graph/lazy3D';
import { hasUnsavedMaterials } from './components/study/materialSession';
import { activeSharedChat, sharedStudy, study, type Collection } from './services/study';
import { ModelServiceRecovery } from './components/ModelServiceRecovery';
import { TraceProvider } from './components/trace/TraceProvider';
import { traceRuntime } from './services/traceRuntime';
import { resolveGraphBackdrop } from './components/backdrop/scenes';
import { AgentHud } from './components/AgentHud';
import { appController } from './services/appController';
import {
  DEFAULT_SETTINGS,
  MIN_LIQUID_GLASS_OPACITY,
  MIN_LIQUID_GLASS_PANEL_OPACITY,
} from './defaultSettings';
import { migrateEditorMode, migrateGlossEffects, migrateLegacyGoogleModel, migrateSimilarityThreshold } from './services/settingsMigration';
import React, { useState, useEffect, useMemo, useRef, useCallback, Suspense, lazy, type ReactNode } from 'react';
import {
  closeContextMenu,
  openContextMenu,
  resolveContextMenu,
  useContextMenuState,
  wasContextMenuEventHandled,
} from './services/contextMenuBus';
import { APP_PAGES, EMPTY_SOURCE_CHOOSER_STATE, normalizeVaultPath, vaultPathsEqual, type AppPage, type NotebookResearchRequest, type NotebookSourceChooserActions, type NotebookSourceChooserState, type StudyMissingSourcesEvent } from './types';
import { normalizeSourcePath } from './utils/sourcePaths';
import { Sidebar } from './components/Sidebar';
import { ErrorBoundary } from './components/ErrorBoundary';
import type { ChatModelPicker } from './components/study/SharedChat';
import type { ModelPickerOption } from './components/ui/ModelPicker';
import type { SectionId } from './components/SettingsPage';
import type { IngestRequest } from './components/IngestModal';
import { IngestionLogPanel } from './components/IngestionLogPanel';
import { useIngestionSelector } from './services/ingestionStore';
import { setBackgroundProgress } from './services/backgroundProgress';
import { AppSettings, SettingsApplyError, NoteFile, GraphNode, GraphLink, GraphPayload, tauriAPI } from './types';
import type {
  CustomFontEntry,
  LocalLlmTierId,
  LocalLlmTierStatus,
  VaultTreeSnapshot,
  OpenedVault,
  IndexedVault,
  VaultTreeFolderEntry,
  VaultTreeNoteEntry,
  VaultRelocationProgress, VaultTreeDelta,
  VaultTreeResync,
  EmbeddingProgress,
  IndexMaintenanceProgress,
  NotebookSourceTreeInvalidation,
  RelocateVaultEntryResponse,
  ResolvedNoteRef,
} from './types';
import {
  MAX_VAULT_FOLDER_DEPTH,
  MASSIVE_VAULT_THRESHOLD,
  baseNameOf,
  isIgnoredVaultPath,
  normalizeVaultRelativePath,
  parentRelativePathOf,
  sanitizeVaultFolders,
  snapshotNoteToNoteFile,
  vaultFolderDepth,
} from './utils/vaultTree';
import { createFolderPageQueue } from './services/folderPageQueue';
import { vaultGate } from './services/vaultGate';
import {
  applyStoredVaultOrder,
  folderKeyForNote,
  mergeFolderOrderIntoStoredOrder,
  readStoredVaultOrder,
  reorderNoteWithinFolder,
  vaultRelativePathForOrder,
  writeStoredVaultOrder,
} from './utils/vaultOrder';
import { absoluteNotePath, nativeNotePath, noteKey } from './utils/notePaths';
import { currentEditorDraft, discardEditorDraft } from './services/editorDraft';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { holdSaves, pendingPaths, readDisk, redirectSaves, settleAlso, settleSaves, unsavedText } from './services/noteIO';
import { BUSY_RETRY_MS, BUSY_WARN_MS, type BusySave, copyConflictingText, isBusyError, isOutsideChange, newestText, SavedAsConflictCopy } from './services/saveFailures';
import type { LinkContext } from './components/editor/NoteLink';
import { localLlmStatus } from './services/localLlm';
import { applyTypographySettings, listCustomFonts, loadCustomFontsIntoDocument } from './services/fonts';
import { listen } from '@tauri-apps/api/event';
import { linkerService } from './services/linkerService';
import { knowledge } from './services/knowledge';
import { backfillEmbeddings, generateAndStoreEmbedding, generateAndStoreBlockEmbeddings } from './services/semantic';
import { appLogger } from './services/appLogger';
import { syncNoteTitle } from './utils/formatter';
import { syncHeadings } from './services/headingSync';
import { applyAccentColor } from './utils/accentColor';
import { applyWindowIcon } from './services/appIcon';
import { rememberSplashLogo } from './components/splashMedia';
import { NoteGraphWorkspace } from './components/NoteGraphWorkspace';
import { ResizeHandle } from './components/ResizeHandle';
import { sidebarLayout, savedPanelWidth } from './utils/sidebarLayout';
import './components/sidebar-panels.css';
import { ContextMenu } from './components/ContextMenu';
import { useDialog } from './components/DialogProvider';
import { TitleBar as TitleBarView } from './components/TitleBar';
import { withStableHandlers } from './components/stableHandlers';
import { MaterialSurface } from './components/MaterialSurface';
import { createErrorDetails, createRawErrorDetails, errorDialogMessage } from './utils/errors';

import { documents, type BatchPrepareResult } from './services/documents';
import { DocumentImports } from './components/DocumentImports';
import { RuntimeActivity, JobsButton } from './components/RuntimeActivity';
import { ResearchMenuButton } from './components/ResearchMenuButton';
import { splashStore, useSplash } from './components/splashStore';
import { UpdateBanner } from './components/UpdateBanner';
import { PanelLeftOpen } from './components/icons';
import { ToastCenter } from './components/ui/ToastCenter';
import { toast } from './services/toast';
import { coverAmbient } from './lib/ambient';
import type { BackdropLook } from './components/backdrop/scenes';
import { restoreTrashItem, saveBeforeDelete, type TrashItem } from './services/trash';
import { installExternalLinks, openExternal } from './services/externalLinks';
import { relocationOutcome } from './services/relocationOutcome';

// Decoration only: the app goes on without it when its code cannot be loaded.
const AppBackdrop = lazy<(look: BackdropLook) => ReactNode>(() => import('./components/backdrop/AppBackdrop')
  .catch(() => ({ default: () => null })));

const LOCAL_STORAGE_KEY = 'prism_app_settings';

/** Which two panes share the workspace while layout === 'split'. */
type SplitPair = 'editor+graph' | 'editor+topics' | 'graph+topics';

// Reconstructs the D3 graph from the SQLite-served snapshot, adding uncreated
// nodes for any linked-but-missing titles (same semantics as buildGraphData).
const buildGraphFromPayload = noteGraph;

// Structural fingerprint of a graph snapshot: node identity/existence/degree
// plus link endpoints (endpoints may be node object references after a force
// library mutates the live data). Used by loadGraph to skip setGraphData when
// a reload produced an identical vault graph — see loadGraph for why.
function graphSignature(g: { nodes: GraphNode[]; links: GraphLink[] }): string {
  const endpoint = (e: any) => (typeof e === 'object' && e !== null ? e.id ?? e.title ?? '' : e);
  const nodes = g.nodes
    .map((n) => `${n.id.toLowerCase()}|${n.exists ? 1 : 0}|${n.linksCount ?? 0}`)
    .sort()
    .join(';');
  const links = g.links
    .map((l) => `${String(endpoint(l.source)).toLowerCase()}->${String(endpoint(l.target)).toLowerCase()}`)
    .sort()
    .join(';');
  return `${g.nodes.length}#${nodes}||${g.links.length}#${links}`;
}

const LOCAL_LLM_CHANGED_EVENT = 'prism:local-llm-changed';
const CUSTOM_FONTS_CHANGED_EVENT = 'prism:custom-fonts-changed';
const PRISM_LOCAL_PROVIDER = 'prism-local';
const PRISM_LOCAL_BASE_URL = 'local://prism-qwen';

const LOCAL_TIER_LABELS: Record<string, string> = {
  'qwen3.5-4b': 'Qwen 3.5 4B',
  'qwen3.5-9b': 'Qwen 3.5 9B',
  'qwen3.5-35b-a3b': 'Qwen 3.5 35B-A3B',
};

type InstalledLocalTier = {
  id: LocalLlmTierId;
  label: string;
  mmprojInstalled: boolean;
};

type ConfiguredProvider = NonNullable<NonNullable<AppSettings['models']>['providers']>[number];

/** Reads installed Qwen 3.5 tiers from the desktop backend; no-op in previews. */
async function readInstalledLocalTiers(): Promise<InstalledLocalTier[]> {
  if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return [];
  try {
    const status = await localLlmStatus();
    const tiers: LocalLlmTierStatus[] = Array.isArray(status?.tiers) ? status.tiers : [];
    return tiers
      .filter((tier) => tier?.installed)
      .map((tier) => ({
        id: tier.id,
        label: tier.label || LOCAL_TIER_LABELS[tier.id] || tier.id,
        mmprojInstalled: !!tier.mmprojInstalled,
      }));
  } catch {
    // Local models are optional; keep whatever was previously known.
    return [];
  }
}

function localTierLabel(tierId: string, tiers: InstalledLocalTier[]): string {
  return tiers.find((tier) => tier.id === tierId)?.label ?? LOCAL_TIER_LABELS[tierId] ?? tierId;
}

/** Configured-provider entry for a downloaded Qwen 3.5 tier (prism-local). */
function prismLocalProviderEntry(
  baseRoute: AppSettings['omniRoute'],
  tierId: string,
  tier?: InstalledLocalTier,
): ConfiguredProvider {
  const id = `${PRISM_LOCAL_PROVIDER}:${tierId}`;
  const label = tier?.label ?? localTierLabel(tierId, []);
  const capabilities = ['generation', ...(tier?.mmprojInstalled ? ['vision'] : [])];
  const config: AppSettings['omniRoute'] = {
    ...baseRoute,
    provider: PRISM_LOCAL_PROVIDER,
    baseUrl: PRISM_LOCAL_BASE_URL,
    model: tierId,
    apiKey: '',
    credentialRef: undefined,
    authMode: 'local',
    accountLabel: undefined,
    oauthProvider: undefined,
    tokenExpiresAt: undefined,
  };
  return { id, name: `${label} (Local)`, config, capabilities };
}

function upsertConfiguredProvider(
  providers: ConfiguredProvider[] | undefined,
  entry: ConfiguredProvider,
): ConfiguredProvider[] {
  const list = Array.isArray(providers) ? providers : [];
  return list.some((provider) => provider.id === entry.id)
    ? list.map((provider) => (provider.id === entry.id ? entry : provider))
    : [...list, entry];
}

/** True when the configured route or a saved provider looks vision-capable. */
function hasConfiguredVisionModel(settings: AppSettings): boolean {
  const visionRoute = settings.models?.routes?.VIDEO_VISION?.trim();
  if (visionRoute && settings.models?.providers?.some((provider) => provider.id === visionRoute)) {
    return true;
  }
  const vision = /(gemini|gemma-?4|gpt-4o|gpt-4\.1|gpt-5|claude|vision|pixtral|llava|qwen.*vl|qwen3\.5|qwen.*vision|deepseek[-_]?vl|kimi[-_]?vl|glm[-_]?4(?:\.\d+)?v|omni|o[34](?:-|$)|-vl\b)/i;
  const candidates = [
    settings.omniRoute?.model ?? '',
    ...(settings.models?.providers ?? []).flatMap((provider) =>
      provider.capabilities.some((capability) => capability === 'vision' || capability === 'image')
        ? ['vision', provider.config?.model ?? '']
        : [provider.config?.model ?? ''],
    ),
  ];
  return candidates.some((model) => !!model && vision.test(model));
}

function setsEqual<T>(a: ReadonlySet<T>, b: ReadonlySet<T>): boolean {
  if (a === b) return true;
  if (a.size !== b.size) return false;
  for (const value of a) if (!b.has(value)) return false;
  return true;
}

function mapsEqual<K, V>(a: ReadonlyMap<K, V>, b: ReadonlyMap<K, V>): boolean {
  if (a === b) return true;
  if (a.size !== b.size) return false;
  for (const [key, value] of a) if (b.get(key) !== value) return false;
  return true;
}

function sameSourceChooserState(a: NotebookSourceChooserState, b: NotebookSourceChooserState): boolean {
  return (
    a.enabled === b.enabled &&
    a.notebookId === b.notebookId &&
    a.notebookTitle === b.notebookTitle &&
    setsEqual(a.selectedSourceIds, b.selectedSourceIds) &&
    setsEqual(a.selectedSourcePaths, b.selectedSourcePaths) &&
    mapsEqual(a.sourceIdByPath, b.sourceIdByPath) &&
    a.webSources.length === b.webSources.length &&
    a.webSources.every((entry, index) => {
      const other = b.webSources[index];
      return other && entry.id === other.id && entry.title === other.title && entry.url === other.url;
    })
  );
}

/** Minimal shape returned by the `notes` study action for source resolution. */
interface StudyNoteIndexItem {
  id: string;
  title: string;
  path: string;
}

const normalizeSourceKey = (key: string): string => {
  const trimmed = String(key ?? '').trim();
  return /^(note|web|doc):/.test(trimmed) ? trimmed : `note:${trimmed}`;
};

interface VaultIndexProgressPayload {
  vaultPath: string;
  phase: string;
  processed: number;
  total: number;
  folders?: string[] | null;
  /** Set with phase `error` when a background index failed. */
  error?: string | null;
}

interface VaultIndexBatchPayload {
  vaultPath: string;
  files: NoteFile[];
  processed: number;
  total: number;
}

interface DeletedNoteDraft {
  vaultPath: string;
  path: string;
  title: string;
  relativePath?: string;
  content?: string;
}

function deletedDraftStorageKey(vaultPath: string): string {
  return `prism_deleted_draft_${vaultPath}`;
}

function readStoredDeletedDraft(vaultPath: string): DeletedNoteDraft | null {
  if (!vaultPath || typeof localStorage === 'undefined') return null;
  try {
    const raw = localStorage.getItem(deletedDraftStorageKey(vaultPath));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<DeletedNoteDraft> | null;
    if (!parsed || typeof parsed.path !== 'string' || !parsed.path) return null;
    return {
      vaultPath: typeof parsed.vaultPath === 'string' ? parsed.vaultPath : vaultPath,
      path: nativeNotePath(parsed.path, vaultPath),
      title: typeof parsed.title === 'string' ? parsed.title : baseNameOf(parsed.path).replace(/\.md$/i, ''),
      relativePath: typeof parsed.relativePath === 'string' ? parsed.relativePath : undefined,
      content: typeof parsed.content === 'string' ? parsed.content : undefined,
    };
  } catch {
    return null;
  }
}

function writeStoredDeletedDraft(draft: DeletedNoteDraft | null): void {
  if (!draft?.vaultPath || typeof localStorage === 'undefined') return;
  try {
    if (typeof draft.content === 'string') {
      localStorage.setItem(deletedDraftStorageKey(draft.vaultPath), JSON.stringify(draft));
    } else {
      localStorage.removeItem(deletedDraftStorageKey(draft.vaultPath));
    }
  } catch {
    // Storage unavailable — the draft stays in memory for this session.
  }
}

function waitingDraftsStorageKey(vaultPath: string): string {
  return `prism_deleted_drafts_waiting_${vaultPath}`;
}

/** Older unresolved drafts, offered one by one once the current one is settled. */
function readWaitingDeletedDrafts(vaultPath: string): DeletedNoteDraft[] {
  if (!vaultPath || typeof localStorage === 'undefined') return [];
  try {
    const parsed = JSON.parse(localStorage.getItem(waitingDraftsStorageKey(vaultPath)) ?? '[]');
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (draft): draft is DeletedNoteDraft =>
        !!draft && typeof draft.path === 'string' && typeof draft.title === 'string' && typeof draft.content === 'string',
    ).map((draft) => ({ ...draft, path: nativeNotePath(draft.path, vaultPath) }));
  } catch {
    return [];
  }
}

function writeWaitingDeletedDrafts(vaultPath: string, drafts: DeletedNoteDraft[]): void {
  if (!vaultPath || typeof localStorage === 'undefined') return;
  try {
    if (drafts.length) localStorage.setItem(waitingDraftsStorageKey(vaultPath), JSON.stringify(drafts));
    else localStorage.removeItem(waitingDraftsStorageKey(vaultPath));
  } catch {
    // Storage unavailable — only the current draft is kept.
  }
}

/** Large vaults skip the sequential read+rewrite startup H1 pass. */
const H1_SYNC_MAX_NOTES = 2000;

// Deep-merges persisted settings over the defaults so a config file written by
// an older version (missing newly-added fields) never leaves the app with
// undefined values. Nested objects (omniRoute, appearance, editor, linking,
// system) are merged recursively; scalars are replaced wholesale.
function deepMergeSettings<T>(defaults: T, overrides: Partial<T>): T {
  const out: any = { ...defaults };
  for (const key of Object.keys(overrides) as (keyof T)[]) {
    const dv = (defaults as any)[key];
    const ov = (overrides as any)[key];
    if (ov === undefined || ov === null) continue;
    if (
      dv &&
      typeof dv === 'object' &&
      !Array.isArray(dv) &&
      ov &&
      typeof ov === 'object' &&
      !Array.isArray(ov)
    ) {
      out[key] = deepMergeSettings(dv, ov);
    } else {
      out[key] = ov;
    }
  }
  return out;
}

// Backend reports go to a store that only the sidebar's status rows read.
const setVaultIndexing = (next: Parameters<typeof setBackgroundProgress<'indexing'>>[1]) => setBackgroundProgress('indexing', next);
const setEmbeddingProgress = (next: EmbeddingProgress | null) => setBackgroundProgress('embedding', next);
const setIndexMaintenanceProgress = (next: IndexMaintenanceProgress | null) => setBackgroundProgress('maintenance', next);

// Renders only when what it shows changes, not with every App render.
const TitleBar = withStableHandlers(TitleBarView);

/** The agent acts on a view as soon as it has opened it, so load its code first. */
async function loadViewsFor(target: string): Promise<void> {
  const views =
    target === 'settings' ? [SettingsPage]
    : target === 'ingest' ? [IngestModal]
    : target === 'notebook' ? [StudyWorkspace]
    : target === 'topics' ? [TopicsView]
    : target === 'graph' || target === 'graph3d' ? [GraphViewContainer]
    : target === 'split' ? [Editor, GraphViewContainer]
    : [];
  if (target === 'graph3d') preload3D();
  // A view that cannot load shows its own error once it is opened.
  await Promise.all(views.map((view) => view.preload())).catch(() => {});
}

export default function App() {
  // Prism's own dialog system (replaces native alert/confirm/prompt).
  const { alert, confirm, prompt } = useDialog();
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const handleRequestBrain3D = useCallback(() => {
    if (settingsRef.current.appearance.graph3dStyle === 'brain') return;
    const nextSettings: AppSettings = {
      ...settingsRef.current,
      appearance: { ...settingsRef.current.appearance, graph3dStyle: 'brain' },
    };
    settingsRef.current = nextSettings;
    setSettings(nextSettings);
    tauriAPI.saveRuntimeConfig(nextSettings).catch((error) => {
      console.error('Failed to persist Brain 3D style:', error);
    });
  }, []);
  const handleSelectGraph3dStyle = useCallback((style: 'regular' | 'neural') => {
    if (settingsRef.current.appearance.graph3dStyle === style) return;
    const nextSettings: AppSettings = {
      ...settingsRef.current,
      appearance: { ...settingsRef.current.appearance, graph3dStyle: style },
    };
    settingsRef.current = nextSettings;
    setSettings(nextSettings);
    tauriAPI.saveRuntimeConfig(nextSettings).catch((error) => {
      console.error('Failed to persist 3D graph style:', error);
    });
  }, []);
  const handleNeuralShowBlocksChange = useCallback((value: boolean) => {
    if ((settingsRef.current.appearance.neuralShowBlocks ?? false) === value) return;
    const nextSettings: AppSettings = {
      ...settingsRef.current,
      appearance: { ...settingsRef.current.appearance, neuralShowBlocks: value },
    };
    settingsRef.current = nextSettings;
    setSettings(nextSettings);
    tauriAPI.saveRuntimeConfig(nextSettings).catch((error) => {
      console.error('Failed to persist Neural View blocks toggle:', error);
    });
  }, []);
  const handleNeuralGlowChange = useCallback((value: boolean) => {
    if ((settingsRef.current.appearance.neuralGlow ?? false) === value) return;
    const nextSettings: AppSettings = {
      ...settingsRef.current,
      appearance: { ...settingsRef.current.appearance, neuralGlow: value },
    };
    settingsRef.current = nextSettings;
    setSettings(nextSettings);
    tauriAPI.saveRuntimeConfig(nextSettings).catch((error) => {
      console.error('Failed to persist Neural View glow toggle:', error);
    });
  }, []);
  const handleNeuralPaletteChange = useCallback(
    (value: AppSettings['appearance']['neuralPalette']) => {
      if ((settingsRef.current.appearance.neuralPalette ?? 'prism-cyan') === value) return;
      const nextSettings: AppSettings = {
        ...settingsRef.current,
        appearance: { ...settingsRef.current.appearance, neuralPalette: value },
      };
      settingsRef.current = nextSettings;
      setSettings(nextSettings);
      tauriAPI.saveRuntimeConfig(nextSettings).catch((error) => {
        console.error('Failed to persist Neural View palette:', error);
      });
    },
    [],
  );
  const [notes, setNotes] = useState<NoteFile[]>([]);
  const notesRef = useRef<NoteFile[]>([]);
  notesRef.current = notes;
  // O(1) path -> NoteFile index, mutated in place as pages/deltas arrive.
  // Unchanged note objects keep their references; only changed notes are new.
  const notesByPathRef = useRef<Map<string, NoteFile>>(new Map());
  const noteArrayKeysRef = useRef<Set<string>>(new Set());
  // Paged 1M-vault metadata: authoritative folder summaries + per-folder note
  // page offsets/cursors. `massiveVaultRef` is true when totalNotes > 10,000.
  const [totalVaultNotes, setTotalVaultNotes] = useState(0);
  const totalVaultNotesRef = useRef(0);
  totalVaultNotesRef.current = totalVaultNotes;
  const massiveVaultRef = useRef(false);
  // True while a first index runs, so the size is not known yet.
  const sizePendingRef = useRef(false);
  const openSequenceRef = useRef(0);
  // The vault the backend has activated and reported a size for ('' when none is
  // configured). Graph commands answer for the active vault, so nothing graph
  // related is loaded while this differs from the selected one.
  const [graphVaultPath, setGraphVaultPath] = useState<string | null>(null);
  const graphVaultRef = useRef<string | null>(null);
  const confirmGraphVault = (path: string | null) => {
    graphVaultRef.current = path;
    setGraphVaultPath(path);
  };
  const [folderEntries, setFolderEntries] = useState<VaultTreeFolderEntry[]>([]);
  const folderEntriesRef = useRef<Map<string, VaultTreeFolderEntry>>(new Map());
  const [folderNextOffsets, setFolderNextOffsets] = useState<Map<string, number | null>>(new Map());
  const folderNextOffsetsRef = useRef<Map<string, number | null>>(new Map());
  const folderNextCursorsRef = useRef<Map<string, string | null>>(new Map());
  const folderPagesLoadedRef = useRef<Map<string, number>>(new Map());
  const folderSeenRef = useRef<Map<string, number>>(new Map());
  const [folderLoading, setFolderLoading] = useState<Set<string>>(new Set());
  const folderLoadingRef = useRef<Set<string>>(new Set());
  const [folderPageQueue] = useState(() => createFolderPageQueue());
  const folderLoadedRef = useRef<Set<string>>(new Set());
  const lastDeltaRevisionRef = useRef(0);
  const lastDeltaVaultRef = useRef('');
  const lastLoadedVaultRef = useRef('');
  const [graphVersion, setGraphVersion] = useState(0);
  const graphVersionRef = useRef(0);
  const loadedGraphVersionRef = useRef<number | null>(null);
  const graphVisibleRef = useRef(false);
  const graphLoadTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const graphLoadInFlightRef = useRef(false);
  const graphReloadQueuedRef = useRef(false);
  const snapshotFetchedAtRef = useRef(0);
  const [deletedActiveNote, setDeletedActiveNote] = useState<DeletedNoteDraft | null>(null);
  const deletedActiveNoteRef = useRef<DeletedNoteDraft | null>(null);
  deletedActiveNoteRef.current = deletedActiveNote;
  const previousActivePathRef = useRef('');
  const handleRestoreDeletedNoteRef = useRef<(() => Promise<void>) | null>(null);
  const [sourceInvalidation, setSourceInvalidation] = useState<NotebookSourceTreeInvalidation>({
    token: 0,
    clearAll: false,
    folders: [],
    folderPrefixes: [],
    removedPaths: [],
    addedPaths: [],
    movedNotes: [],
    movedFolders: [],
    removedFolders: [],
    addedFolders: [],
  });
  const sourceInvalidationTokenRef = useRef(0);
  // Every folder under the vault (incl. empty ones), POSIX-style relative
  // paths, from the indexer — drives the sidebar's folder tree.
  const [selectedFolder,setSelectedFolder]=useState('');
  const selectedFolderRef = useRef('');
  selectedFolderRef.current = selectedFolder;
  const [moveTarget,setMoveTarget]=useState<NoteFile|null>(null);
  const [folderReveal,setFolderReveal]=useState<{path:string;ts:number}|null>(null);
  const revealFolder=(path:string)=>{setSelectedFolder(path);setSidebarCollapsed(false);setFolderReveal({path,ts:Date.now()});};
  const [folders, setFolders] = useState<string[]>([]);
  const foldersRef = useRef<string[]>([]);
  foldersRef.current = folders;
  const vaultPathRef = useRef(settings.vaultPath);
  vaultPathRef.current = settings.vaultPath;
  // Closes the gate before any child asks the backend about a newly chosen vault.
  vaultGate.want(settings.vaultPath ?? '');
  const vaultGenerationRef = useRef(0);
  const visibleFoldersRef = useRef<Set<string>>(new Set());
  const vaultDeltaQueueRef = useRef<VaultTreeDelta[]>([]);
  const vaultDeltaFlushRef = useRef<number | null>(null);
  const vaultDeltaTimerRef = useRef<number | null>(null);
  const cancelVaultDeltaFlush = () => {
    if (vaultDeltaFlushRef.current !== null) cancelAnimationFrame(vaultDeltaFlushRef.current);
    if (vaultDeltaTimerRef.current !== null) window.clearTimeout(vaultDeltaTimerRef.current);
    vaultDeltaFlushRef.current = null;
    vaultDeltaTimerRef.current = null;
  };
  const streamNotesRef = useRef<Map<string, NoteFile> | null>(null);
  const streamFlushTimerRef = useRef<number | null>(null);
  const [activeNote, setActiveNote] = useState<NoteFile | null>(null);
  const activeNoteRef = useRef<NoteFile | null>(null);
  activeNoteRef.current = activeNote;
  const [noteLoadingPath, setNoteLoadingPath] = useState<string | null>(null);
  const [noteLoadError, setNoteLoadError] = useState<string | null>(null);
  const [noteLoadErrorPath, setNoteLoadErrorPath] = useState<string | null>(null);
  const [noteLoadNonce, setNoteLoadNonce] = useState(0);
  const noteLoadRequestRef = useRef(0);
  const unsavedPathsRef = useRef<Set<string>>(new Set());
  const [isIngesting, setIsIngesting] = useState(false);
  const [isSettingsOpen, setIsSettingsOpen] = useState(false);
  const [documentReviewRequest, setDocumentReviewRequest] = useState<{id:string;ts:number;vault:string}|null>(null);
  const [batchReview, setBatchReview] = useState<BatchPrepareResult | null>(null);
  const [isIngestModalOpen, setIsIngestModalOpen] = useState(false);
  // Which Settings section to land on when the window opens (the AI Co-Pilot
  // "Configure Now" link jumps straight to the AI page).
  const [settingsInitialSection, setSettingsInitialSection] = useState<SectionId>('general');
  const [graphTopicFocus, setGraphTopicFocus] = useState<{ tag: string; ts: number } | null>(null);
  const [graphModeRequest, setGraphModeRequest] = useState<{ mode: '2d' | '3d'; ts: number } | null>(null);
  const [topicsFocusTag, setTopicsFocusTag] = useState<{ tag: string; ts: number } | null>(null);
  const [sidebarSearchRequest, setSidebarSearchRequest] = useState<{ query: string; ts: number } | null>(null);
  const notebookOpenRef = useRef(false);
  const notebookIndexDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Notebook source chooser bridge: StudyWorkspace publishes the active
  // notebook selection; Sidebar renders checkboxes and drag sources from it.
  const [notebookSourceChooser, setNotebookSourceChooser] = useState<NotebookSourceChooserState>(EMPTY_SOURCE_CHOOSER_STATE);
  const sourceChooserActions = useRef<NotebookSourceChooserActions | null>(null);
  // Notebooks + vault note index for the Add to Notebook submenu (sidebar &
  // graph) and cross-view Research requests from the Sidebar action.
  const [notebooks, setNotebooks] = useState<Collection[]>([]);
  const [vaultStudyNotes, setVaultStudyNotes] = useState<StudyNoteIndexItem[]>([]);
  const [highlightedSources, setHighlightedSources] = useState<{ collectionId: string; paths: Set<string> } | null>(null);
  const [notebookResearchRequest, setNotebookResearchRequest] = useState<NotebookResearchRequest | null>(null);
  const [sourcesReveal, setSourcesReveal] = useState<number | null>(null);
  // Research outside an open notebook happens in a popup. It is loaded on first
  // use and then kept, closed, so that a run and its text survive.
  const [notebookIsOpen, setNotebookIsOpen] = useState(false);
  const [researchPopup, setResearchPopup] = useState<{ vault: string; open: boolean; depth: 'discover' | 'deep'; key: number } | null>(null);
  const researchReturnRef = useRef<HTMLElement | null>(null);
  const notebooksRef = useRef(notebooks); notebooksRef.current = notebooks;

  const handleSourceChooserState = useCallback((next: NotebookSourceChooserState) => {
    setNotebookSourceChooser(previous => (sameSourceChooserState(previous, next) ? previous : next));
  }, []);
  const registerSourceChooserActions = useCallback((actions: NotebookSourceChooserActions | null) => {
    sourceChooserActions.current = actions;
  }, []);
  const handleToggleNoteSource = useCallback((notePathOrId: string, checked: boolean) => {
    if (checked) {
      const norm = normalizeSourcePath(notePathOrId);
      setHighlightedSources(previous => {
        if (!previous || !previous.paths.has(norm)) return previous;
        const next = new Set(previous.paths);
        next.delete(norm);
        return next.size ? { ...previous, paths: next } : null;
      });
    }
    sourceChooserActions.current?.toggleNoteSource(notePathOrId, checked);
  }, []);
  const resolveNoteRecord = useCallback((ref: string) => {
    const clean = String(ref ?? '').trim();
    if (!clean) return null;
    const vaultNorm = normalizeSourcePath(settings.vaultPath);
    const stripVault = (value: string) => {
      const norm = normalizeSourcePath(value);
      return vaultNorm && norm.startsWith(`${vaultNorm}/`) ? norm.slice(vaultNorm.length + 1) : norm;
    };
    const targetRel = stripVault(clean);
    const file =
      notes.find(note => note.path === clean || normalizeSourcePath(note.relativePath) === targetRel) ??
      notes.find(note => normalizeSourcePath(note.path) === targetRel) ??
      notes.find(note => note.title.toLowerCase() === clean.toLowerCase());
    const relativePath = file ? file.relativePath.replace(/\\/g, '/') : clean.replace(/\\/g, '/').replace(/^\/+/, '');
    const relNorm = normalizeSourcePath(relativePath);
    const cachedSourceId =
      notebookSourceChooser.sourceIdByPath.get(relNorm) ??
      (targetRel ? notebookSourceChooser.sourceIdByPath.get(normalizeSourcePath(targetRel)) : undefined);
    const studyNote =
      vaultStudyNotes.find(entry => normalizeSourcePath(entry.path) === relNorm) ??
      vaultStudyNotes.find(entry => normalizeSourcePath(entry.id) === relNorm || normalizeSourcePath(entry.id) === targetRel) ??
      vaultStudyNotes.find(entry => entry.title.toLowerCase() === (file?.title ?? clean).toLowerCase());
    const sourceId = cachedSourceId ?? studyNote?.id ?? (targetRel || relativePath);
    return { relativePath, sourceId, sourceKey: normalizeSourceKey(sourceId), title: studyNote?.title ?? file?.title ?? clean };
  }, [notes, vaultStudyNotes, notebookSourceChooser.sourceIdByPath, settings.vaultPath]);
  const resolveNoteRecordRef = useRef(resolveNoteRecord); resolveNoteRecordRef.current = resolveNoteRecord;
  const persistNotebookUpdate = useCallback(async (row: Collection) => {
    setNotebooks(rows => rows.some(c => c.id === row.id) ? rows.map(c => c.id === row.id ? row : c) : [...rows, row]);
    try {
      window.dispatchEvent(new CustomEvent('study-collections-changed', { detail: { vaultPath: settings.vaultPath, fromApp: true } }));
    } catch {
      // CustomEvent unavailable — StudyWorkspace catches up on next open.
    }
  }, [settings.vaultPath]);
  const handleToggleNoteInNotebook = useCallback(async (noteRef: string, notebookId: string) => {
    const collection = notebooksRef.current.find(c => c.id === notebookId);
    if (!collection) {
      toast.error('That notebook is no longer available.', { key: 'notebook-toggle', title: 'Notebook error' });
      return;
    }
    const record = resolveNoteRecordRef.current(noteRef);
    if (!record) {
      toast.error('Could not match that note in the vault index.', { key: 'notebook-toggle', title: 'Notebook error' });
      return;
    }
    if (!settings.vaultPath) return;
    const has = collection.sourceIds.some(id => normalizeSourceKey(id) === record.sourceKey);
    if (!has && collection.sourceIds.length >= 500) {
      toast.error('This notebook already has 500 sources. Remove a source before adding more; nothing was changed.', {
        key: 'notebook-toggle',
        title: 'Notebook source limit',
      });
      return;
    }
    const sourceIds = has
      ? collection.sourceIds.filter(id => normalizeSourceKey(id) !== record.sourceKey)
      : [...collection.sourceIds, record.sourceId];
    try {
      const row = await study.request<Collection>(settings.vaultPath, 'saveCollection', { ...collection, sourceIds });
      await persistNotebookUpdate(row);
      const title = row?.title ?? collection.title;
      toast.success(has ? `Removed from “${title}”.` : `Added to “${title}”.`, { key: 'notebook-toggle' });
    } catch (error) {
      toast.error(String((error as Error)?.message ?? error), { key: 'notebook-toggle', title: 'Notebook error' });
    }
  }, [persistNotebookUpdate, settings.vaultPath]);
  const handleCreateNotebookWithNote = useCallback(async (noteRef: string) => {
    const record = resolveNoteRecordRef.current(noteRef);
    const title = await prompt('Notebook name', { title: 'New notebook', confirmLabel: 'Create' });
    if (!title?.trim() || !settings.vaultPath) return;
    try {
      const row = await study.request<Collection>(settings.vaultPath, 'saveCollection', {
        title: title.trim(),
        sourceIds: record ? [record.sourceId] : [],
      });
      await persistNotebookUpdate(row);
      toast.success(`Created “${row?.title ?? title.trim()}”.`, { key: 'notebook-toggle' });
    } catch (error) {
      toast.error(String((error as Error)?.message ?? error), { key: 'notebook-toggle', title: 'Notebook error' });
    }
  }, [persistNotebookUpdate, prompt, settings.vaultPath]);
  const isNoteInNotebook = useCallback((noteRef: string, notebookId: string) => {
    const collection = notebooks.find(c => c.id === notebookId);
    if (!collection) return false;
    const record = resolveNoteRecord(noteRef);
    if (!record) return false;
    return collection.sourceIds.some(id => normalizeSourceKey(id) === record.sourceKey);
  }, [notebooks, resolveNoteRecord]);
  const previewNotebookSource = useCallback((sourceId: string) => {
    return sourceChooserActions.current?.previewSource(sourceId) ?? Promise.resolve(null);
  }, []);
  const removeNotebookSource = useCallback((sourceId: string) => {
    sourceChooserActions.current?.removeSource(sourceId);
  }, []);
  const requestSourceIdsForPaths = useCallback((paths: string[]) => {
    return sourceChooserActions.current?.requestSourceIdsForPaths?.(paths);
  }, []);
  const handleVisibleFoldersChange = useCallback((folders: string[]) => {
    const visible = new Set(folders);
    visibleFoldersRef.current = visible;
    // A folder scrolled away before its turn is not read.
    folderPageQueue.keep((folder) => visible.has(folder.toLowerCase()));
  }, []);
  const resolveFolderSourceIds = useCallback((folder: string) => {
    return sourceChooserActions.current?.resolveFolderSourceIds?.(folder) ?? Promise.resolve(null);
  }, []);
  const toggleFolderSource = useCallback((folder: string, checked: boolean) => {
    sourceChooserActions.current?.toggleFolderSource?.(folder, checked);
  }, []);
  const activeHighlightedPaths = useMemo(() => {
    if (!highlightedSources) return new Set<string>();
    if (
      notebookSourceChooser.notebookId &&
      highlightedSources.collectionId &&
      highlightedSources.collectionId !== notebookSourceChooser.notebookId
    ) {
      return new Set<string>();
    }
    return highlightedSources.paths;
  }, [highlightedSources, notebookSourceChooser.notebookId]);

  // Notebook list + vault note index for the sidebar/graph Add to Notebook
  // submenu. Refreshes on vault change and whenever notebooks or the vault
  // knowledge index change.
  const loadNotebookIndex = useCallback(async () => {
    const vault = settings.vaultPath;
    if (!vault) {
      setNotebooks([]);
      setVaultStudyNotes([]);
      return;
    }
    try {
      const rows = await study.request<Collection[]>(vault, 'collections');
      setNotebooks(Array.isArray(rows) ? rows : []);
    } catch {
      // Keep the previous notebook list when the vault is still indexing.
    }
    try {
      const page = await study.request<{ items: StudyNoteIndexItem[] }>(vault, 'notes', { query: '', offset: 0 });
      setVaultStudyNotes(Array.isArray(page?.items) ? page.items : []);
    } catch {
      // The note index may not be ready yet; membership checkmarks fall back
      // to path/title matching and refresh on the next knowledge-event.
    }
  }, [settings.vaultPath]);
  useEffect(() => { void loadNotebookIndex(); }, [loadNotebookIndex]);
  const scheduleNotebookIndexRefresh = useCallback((delay: number, requireNotebookOpen: boolean) => {
    if (notebookIndexDebounceRef.current !== null) clearTimeout(notebookIndexDebounceRef.current);
    notebookIndexDebounceRef.current = setTimeout(() => {
      notebookIndexDebounceRef.current = null;
      if (requireNotebookOpen && !notebookOpenRef.current) return;
      void loadNotebookIndex();
    }, delay);
  }, [loadNotebookIndex]);
  useEffect(() => {
    const onCollectionsChanged = () => scheduleNotebookIndexRefresh(120, false);
    // Knowledge events are frequent during indexing; only refresh the notebook
    // index (debounced) while the notebook workspace is actually open.
    const onKnowledgeEvent = () => {
      if (!notebookOpenRef.current) return;
      scheduleNotebookIndexRefresh(300, true);
    };
    window.addEventListener('study-collections-changed', onCollectionsChanged);
    let stop: (() => void) | undefined;
    let disposed = false;
    listen('knowledge-event', onKnowledgeEvent).then(off => {
      if (disposed) off();
      else stop = off;
    }).catch(() => {});
    return () => {
      disposed = true;
      window.removeEventListener('study-collections-changed', onCollectionsChanged);
      stop?.();
      if (notebookIndexDebounceRef.current !== null) {
        clearTimeout(notebookIndexDebounceRef.current);
        notebookIndexDebounceRef.current = null;
      }
    };
  }, [scheduleNotebookIndexRefresh]);

  // Highlight cited notes outside the notebook selection in the Vault Sidebar
  // (`study-missing-sources`), tolerating a browser CustomEvent fallback.
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    const applyMissingSources = (payload: StudyMissingSourcesEvent | null | undefined) => {
      if (!payload || !Array.isArray(payload.notes)) return;
      if (!vaultPathsEqual(payload.vaultPath, settings.vaultPath)) return;
      const paths = new Set(
        payload.notes.map(note => normalizeSourcePath(note?.path)).filter(Boolean),
      );
      if (!paths.size) return;
      setHighlightedSources({ collectionId: String(payload.collectionId ?? ''), paths });
    };
    listen<StudyMissingSourcesEvent>('study-missing-sources', ({ payload }) => applyMissingSources(payload))
      .then(off => {
        if (disposed) off();
        else stop = off;
      })
      .catch(() => {});
    const onCustom = (event: Event) => {
      const detail = (event as CustomEvent<StudyMissingSourcesEvent | { payload?: StudyMissingSourcesEvent }>).detail;
      const payload = (detail as { payload?: StudyMissingSourcesEvent } | null)?.payload ?? (detail as StudyMissingSourcesEvent | null);
      applyMissingSources(payload);
    };
    window.addEventListener('study-missing-sources', onCustom);
    return () => {
      disposed = true;
      stop?.();
      window.removeEventListener('study-missing-sources', onCustom);
    };
  }, [settings.vaultPath]);
  // Switching notebooks (or leaving the notebook workspace) clears highlights.
  useEffect(() => {
    setHighlightedSources(null);
  }, [notebookSourceChooser.notebookId]);
  useEffect(() => {
    setNotebookResearchRequest(null);
    setResearchPopup(null);
    setHighlightedSources(null);
  }, [settings.vaultPath]);

  const openSettings = (section?: SectionId) => {
    setSettingsInitialSection(section ?? 'general');
    setIsSettingsOpen(true);
  };
  const focusOmnisearch = () => {
    setSidebarCollapsed(false);
    try {
      localStorage.setItem('prism_sidebar_collapsed', 'false');
    } catch {
      // Storage unavailable — expansion still works for this session.
    }
    requestAnimationFrame(() => requestAnimationFrame(() => {
      const input =
        document.querySelector<HTMLInputElement>('input[aria-label="Search notes"], [role="combobox"][aria-label="Search notes"]') ??
        document.querySelector<HTMLInputElement>('.sidebar-note-search input, .sidebar-note-search textarea');
      if (!input) return;
      input.focus();
      input.select?.();
    }));
  };
  const showTopicInGraph = (tag: string) => {
    setSelectedFolder('');
    setGraphTopicFocus({ tag, ts: Date.now() });
    // From a Topics split, keep Topics visible and bring Graph in beside it
    // (editor+topics -> graph+topics). Every other layout uses the same
    // symmetric navigation rules as the toolbar buttons.
    if (
      layoutStateRef.current === 'split' &&
      (splitPairRef.current === 'editor+topics' || splitPairRef.current === 'graph+topics')
    ) {
      syncWorkspaceState('split', 'graph+topics');
      focusPane('graph');
      return;
    }
    navigateWorkspace('graph');
  };
  const showTopicView = (tag: string) => {
    setTopicsFocusTag({ tag, ts: Date.now() });
    navigateWorkspace('topics');
  };
  const searchSidebar = (query: string) => {
    setSidebarSearchRequest({ query, ts: Date.now() });
    setSidebarCollapsed(false);
    setSelectedFolder('');
  };
  const searchTopicInSidebar = (tag: string) => searchSidebar(`@${tag}`);
  const findRelatedNotesInAI = (ref: string) => {
    const prompt = `Find notes related to "${ref}".`;
    setShowAICoPilot(true);
    if (layout === 'notebook') setLayout('editor');
    const target = activeSharedChat(settings.vaultPath);
    sharedStudy.setInput(settings.vaultPath, target ?? 'new', prompt);
    requestAnimationFrame(() => requestAnimationFrame(() => {
      const input = document.querySelector<HTMLTextAreaElement>('.ai-shell textarea, .ai-sidebar textarea');
      input?.focus();
      input?.select?.();
    }));
  };
  const handleGraphSelectTopic = (tag: string) => {
    setSelectedFolder('');
    setGraphTopicFocus((previous) => (previous?.tag === tag ? previous : { tag, ts: Date.now() }));
  };

  // Re-theme the brand ramp + hover glow whenever the saved colors change.
  useEffect(() => {
    applyAccentColor(settings.appearance.accentColor, {
      hoverGlow: settings.appearance.hoverGlowColor,
    });
  }, [settings.appearance.accentColor, settings.appearance.hoverGlowColor]);

  // Apply theme classes to the root element: .theme-industrial or .theme-gloss
  // combined with .mode-dark or .mode-light, plus the optional OLED variant
  // (.dark-pure-black). CSS tokens swap instantly.
  useEffect(() => {
    const root = document.documentElement;
    // Clear all theme/mode classes first.
    root.classList.remove(
      'theme-industrial',
      'theme-gloss',
      'mode-dark',
      'mode-light',
      'dark-pure-black',
    );
    // Mount the active combination.
    const style = settings.appearance.themeStyle;
    const mode = settings.appearance.themeMode;
    root.classList.add(`theme-${style}`, `mode-${mode}`);
    if (mode === 'dark' && settings.appearance.darkVariant === 'pure-black') {
      root.classList.add('dark-pure-black');
    }

    // Gloss optical budget. Full keeps Glisse's live per-control refraction;
    // Balanced/Off flatten the lens and let CSS keep the tint and rim. Setting
    // the attribute on <html> also covers portalled menus and dialogs.
    const glossEffects = settings.appearance.glossEffects ?? 'balanced';
    root.dataset.glossEffects = glossEffects;
    if (style === 'gloss' && glossEffects !== 'full') {
      root.setAttribute('data-glisse-refraction', 'off');
    } else {
      root.removeAttribute('data-glisse-refraction');
    }
    // Liquid Gloss surface opacity (CSS variables consumed by gloss backgrounds).
    // Clamp here as well as at load time so a stale persisted value can never
    // push text contrast below the readable floor.
    const glassOpacity = Math.min(
      1,
      Math.max(MIN_LIQUID_GLASS_OPACITY, settings.appearance.liquidGlassOpacity),
    );
    root.style.setProperty('--liquid-glass-opacity', String(glassOpacity));
    root.style.setProperty(
      '--liquid-glass-panel-opacity',
      String(Math.max(MIN_LIQUID_GLASS_PANEL_OPACITY, glassOpacity)),
    );
  }, [
    settings.appearance.themeStyle,
    settings.appearance.themeMode,
    settings.appearance.darkVariant,
    settings.appearance.liquidGlassOpacity,
    settings.appearance.glossEffects,
  ]);

  // ── Downloaded Qwen 3.5 tiers (first-class Prism Local provider) ──────────
  const [installedLocalTiers, setInstalledLocalTiers] = useState<InstalledLocalTier[]>([]);
  const refreshInstalledLocalTiers = useCallback(async () => {
    const tiers = await readInstalledLocalTiers();
    setInstalledLocalTiers(tiers);
    return tiers;
  }, []);
  useEffect(() => {
    void refreshInstalledLocalTiers();
    const onChanged = () => {
      void refreshInstalledLocalTiers();
    };
    window.addEventListener(LOCAL_LLM_CHANGED_EVENT, onChanged);
    return () => window.removeEventListener(LOCAL_LLM_CHANGED_EVENT, onChanged);
  }, [refreshInstalledLocalTiers]);

  // ── Typography: custom fonts + bundled font picker CSS variables ──────────
  const [customFonts, setCustomFonts] = useState<CustomFontEntry[]>([]);
  const refreshCustomFonts = useCallback(async () => {
    const fonts = await listCustomFonts();
    setCustomFonts(fonts);
  }, []);
  useEffect(() => {
    void refreshCustomFonts();
    const onChanged = () => {
      void refreshCustomFonts();
    };
    window.addEventListener(CUSTOM_FONTS_CHANGED_EVENT, onChanged);
    return () => window.removeEventListener(CUSTOM_FONTS_CHANGED_EVENT, onChanged);
  }, [refreshCustomFonts]);
  useEffect(() => {
    let active = true;
    applyTypographySettings(settings.appearance, customFonts);
    void loadCustomFontsIntoDocument(customFonts).then(() => {
      if (active) applyTypographySettings(settings.appearance, customFonts);
    });
    return () => {
      active = false;
    };
  }, [settings.appearance, customFonts]);

  useEffect(() => {
    // One generation per active vault: every async read checks it after each
    // await so responses from the previous vault can never be applied here.
    vaultGenerationRef.current += 1;
    folderLoadingRef.current.clear();
    setFolderLoading(new Set());
    folderPageQueue.clear();
    vaultDeltaQueueRef.current = [];
    cancelVaultDeltaFlush();
    if (vaultResyncTimerRef.current !== null) {
      window.clearTimeout(vaultResyncTimerRef.current);
      vaultResyncTimerRef.current = null;
    }
    vaultResyncQueuedRef.current = null;
    vaultResyncRunningRef.current = false;
    setSelectedFolder('');
    setMoveTarget(null);
    setFolderReveal(null);
    const previousDraft = deletedActiveNoteRef.current;
    if (previousDraft && previousDraft.vaultPath && previousDraft.vaultPath !== settings.vaultPath) {
      const liveDraft = currentEditorDraft();
      const content = liveDraft && pathToNoteKey(liveDraft.path) === pathToNoteKey(previousDraft.path)
        ? liveDraft.content
        : previousDraft.content;
      writeStoredDeletedDraft({ ...previousDraft, content });
    }
    const storedDraft = readStoredDeletedDraft(settings.vaultPath);
    deletedActiveNoteRef.current = storedDraft;
    setDeletedActiveNote(storedDraft);
    return () => sharedStudy.cancelAgents(settings.vaultPath);
  }, [settings.vaultPath]);
  const isRounded = settings.appearance.themeStyle === 'gloss';


  // Apply the chosen logo as the OS window (taskbar) icon. The theme mode is
  // passed so light mode swaps white logos to their grey counterparts.
  useEffect(() => {
    applyWindowIcon(settings.appearance.appIcon, settings.appearance.themeMode);
    // Only loaded settings: the defaults would overwrite the remembered icon.
    if (settingsReadyRef.current) rememberSplashLogo(settings.appearance.appIcon);
  }, [settings.appearance.appIcon, settings.appearance.themeMode]);

  // Startup splash: the Liquid Glass logo entrance plays immediately while
  // boot + first-run backfill run. Once all work is done, `isBooting` flips
  // false and the splash finishes its intro (plus a shine if it was waiting)
  // before fading out.
  const [isBooting, setIsBooting] = useState(true);
  // The splash is outside this tree (SplashShell); it is driven through splashStore.
  const splash = useSplash();
  // Copied into state, so the work that waits for it starts only after the
  // splash is off the screen and not inside the commit that removes it.
  const [splashGone, setSplashGone] = useState(false);
  useEffect(() => { if (splash.gone) setSplashGone(true); }, [splash.gone]);
  const splashGoneRef = useRef(false);
  splashGoneRef.current = splashGone;
  const [vaultReady, setVaultReady] = useState(false);
  // True once the splash starts fading out: the live app shell beneath it
  // crossfades in from blur + slight scale, then settles to remove the filter
  // and transform containing blocks.
  const splashReveal = splash.revealed;
  const [splashSettled, setSplashSettled] = useState(false);
  // The app tree waits for the settings: it is keyed by the vault path, so
  // mounting it before they arrive would mount it twice.
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  const settingsReadyRef = useRef(false);
  const vaultReadyRef = useRef(false);
  const bootReadyRef = useRef(false);
  const hardLimitTimerRef = useRef<number | null>(null);

  // Boot is ready as soon as settings and the first sidebar page are in.
  // Background indexing and embedding continue afterwards and report progress
  // through embedding-progress / index-maintenance-progress; they must never
  // hold the splash behind the 15s hard limit.
  const markBootReady = () => {
    if (bootReadyRef.current) return;
    if (!settingsReadyRef.current || !vaultReadyRef.current) return;
    bootReadyRef.current = true;
    setIsBooting(false);
  };

  // The reveal transition runs ~420ms (instant crossfade for reduced motion).
  // Once it completes, drop the blur/scale so fixed descendants (menus,
  // dialogs, context menus) are not trapped in a filtered containing block.
  useEffect(() => {
    if (!splashReveal) return;
    const reduce = typeof window !== 'undefined' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const timer = window.setTimeout(() => setSplashSettled(true), reduce ? 160 : 460);
    return () => window.clearTimeout(timer);
  }, [splashReveal]);

  // Hard safety timeout: if the splash hasn't dismissed after 15 seconds
  // (regardless of backend state - e.g. model download hangs, Rust backend
  // unresponsive), release the boot wait so the splash still plays its normal
  // fade-out instead of snapping off abruptly.
  useEffect(() => {
    const timer = window.setTimeout(() => {
      if (splashStore.get().gone) return;
      console.warn('[splash] Hard timeout - releasing splash fade');
      bootReadyRef.current = true;
      setIsBooting(false);
      // If the splash component cannot complete its own fade, unmount it only
      // after the fade window so the hard limit still fades instead of cutting.
      window.setTimeout(() => {
        if (splashStore.get().gone) return;
        splashStore.reveal();
        splashStore.finish();
      }, 1600);
    }, 15_000);
    hardLimitTimerRef.current = timer;
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The editor is on the first screen: fetch it after the splash has painted.
  // The other views follow once the splash is gone.
  useEffect(() => {
    const frame = requestAnimationFrame(() => { void Editor.preload().catch(() => {}); });
    return () => cancelAnimationFrame(frame);
  }, []);
  useEffect(() => {
    if (!splashGone) return;
    const settings = settingsRef.current;
    const mode = localStorage.getItem('prism_graph_mode') ?? settings.appearance.defaultGraphMode;
    return preloadViewsWhenIdle(mode === '3d');
  }, [splashGone]);

  useEffect(() => {
    splashStore.set({
      loading: isBooting,
      logo: settingsLoaded ? settings.appearance.appIcon || undefined : undefined,
    });
  }, [isBooting, settingsLoaded, settings.appearance.appIcon]);

  // Layout views: 'editor' | 'graph' | 'split' | 'topics'. Startup lands on
  // Notes by default with the AI panel minimized — the toolbar
  // toggles both.
  const [layout, setLayout] = useState<AppPage>(
    DEFAULT_SETTINGS.appearance.startupView
  );
  const [splitPair, setSplitPair] = useState<SplitPair>('editor+graph');
  // Refs mirror layout + splitPair synchronously so one navigation call can
  // compute the next pair and layout together without stale closures.
  const layoutStateRef = useRef(layout);
  layoutStateRef.current = layout;
  notebookOpenRef.current = layout === 'notebook';
  const splitPairRef = useRef(splitPair);
  splitPairRef.current = splitPair;
  useEffect(() => {
    if (layout === 'notebook') scheduleNotebookIndexRefresh(120, false);
  }, [layout, scheduleNotebookIndexRefresh]);
  const syncWorkspaceState = (nextLayout: AppPage, nextPair?: SplitPair) => {
    if (nextPair) {
      splitPairRef.current = nextPair;
      setSplitPair(nextPair);
    }
    layoutStateRef.current = nextLayout;
    setLayout(nextLayout);
  };
  const focusPane = (pane: 'editor' | 'graph' | 'topics') => requestAnimationFrame(() => {
    const target =
      pane === 'topics'
        ? document.querySelector<HTMLElement>('[data-workspace-pane="topics"]') ??
          document.querySelector<HTMLElement>('[data-region="topics"]')
        : document.querySelector<HTMLElement>(`[data-workspace-pane="${pane}"]`);
    if (!target) return;
    if (pane === 'editor') {
      (target.querySelector<HTMLElement>('.cm-content, textarea') ?? target).focus({ preventScroll: true });
      return;
    }
    target.focus({ preventScroll: true });
  });
  const navigateWorkspace = (view: AppPage, openingNote = false) => {
    const currentLayout = layoutStateRef.current;
    const currentPair = splitPairRef.current;

    if (view === 'notebook') {
      syncWorkspaceState('notebook');
      return;
    }
    if (view === 'split') {
      syncWorkspaceState('split', 'editor+graph');
      return;
    }
    if (view !== 'editor' && view !== 'graph' && view !== 'topics') {
      syncWorkspaceState(view);
      return;
    }

    const hasNote = Boolean(activeNote || openingNote);

    if (currentLayout === 'notebook') {
      // Notebook is a standalone workspace: returning to a workspace view
      // always lands on that single pane.
      syncWorkspaceState(view);
      focusPane(view);
      return;
    }

    if (currentLayout === 'editor') {
      if (view === 'editor') {
        syncWorkspaceState('editor');
        focusPane('editor');
        return;
      }
      // With a note open, Notes splits with Graph or Topics. With no note
      // open, never split an empty "Select a note" placeholder.
      if (hasNote) {
        syncWorkspaceState('split', view === 'graph' ? 'editor+graph' : 'editor+topics');
      } else {
        syncWorkspaceState(view);
      }
      focusPane(view);
      return;
    }

    if (currentLayout === 'graph') {
      if (view === 'graph') {
        syncWorkspaceState('graph');
        focusPane('graph');
        return;
      }
      if (view === 'topics') {
        syncWorkspaceState('split', 'graph+topics');
        focusPane('topics');
        return;
      }
      // Notes clicked from Graph: split beside the graph whenever a note is
      // selected (or the vault has notes to choose from); an empty vault
      // lands on the single Notes view.
      if (hasNote || notes.length > 0 || totalVaultNotesRef.current > 0) {
        syncWorkspaceState('split', 'editor+graph');
      } else {
        syncWorkspaceState('editor');
      }
      focusPane('editor');
      return;
    }

    if (currentLayout === 'topics') {
      if (view === 'topics') {
        syncWorkspaceState('topics');
        focusPane('topics');
        return;
      }
      syncWorkspaceState('split', view === 'graph' ? 'graph+topics' : 'editor+topics');
      focusPane(view);
      return;
    }

    // currentLayout === 'split': keep the existing split when the clicked view
    // is already visible, otherwise swap the 3rd pane into the workspace.
    if (currentPair === 'editor+graph' || currentPair === 'editor+topics' || currentPair === 'graph+topics') {
      const visible = currentPair.split('+') as Array<'editor' | 'graph' | 'topics'>;
      if (visible.includes(view)) {
        syncWorkspaceState('split');
        focusPane(view);
        return;
      }
    }
    if (currentPair === 'editor+topics' && view === 'graph') {
      syncWorkspaceState('split', 'editor+graph');
    } else if (currentPair === 'graph+topics' && view === 'editor') {
      syncWorkspaceState('split', 'editor+graph');
    } else if (currentPair === 'editor+graph' && view === 'topics') {
      syncWorkspaceState('split', activeNote ? 'editor+topics' : 'graph+topics');
    } else {
      // Defensive fallback for an unknown pair value.
      syncWorkspaceState('split', view === 'topics' ? 'editor+topics' : 'editor+graph');
    }
    focusPane(view);
  };
  const showEditorPane =
    layout === 'editor' ||
    (layout === 'split' && (splitPair === 'editor+graph' || splitPair === 'editor+topics'));
  const showGraphPane =
    layout === 'graph' ||
    (layout === 'split' && (splitPair === 'editor+graph' || splitPair === 'graph+topics'));
  // Someone looking at the graph may switch it to 3D next.
  useEffect(() => {
    if (!showGraphPane || !splashGone) return;
    const timer = window.setTimeout(preload3D, 1500);
    return () => window.clearTimeout(timer);
  }, [showGraphPane, splashGone]);
  graphVisibleRef.current = showGraphPane;
  const showTopicsPane =
    layout === 'topics' ||
    (layout === 'split' && (splitPair === 'editor+topics' || splitPair === 'graph+topics'));
  const handleClosePane = (pane: 'editor' | 'graph' | 'topics') => {
    if (layoutStateRef.current !== 'split') return;
    const currentPair = splitPairRef.current;
    let remaining: 'editor' | 'graph' | 'topics';
    if (currentPair === 'editor+graph') remaining = pane === 'editor' ? 'graph' : 'editor';
    else if (currentPair === 'editor+topics') remaining = pane === 'editor' ? 'topics' : 'editor';
    else remaining = pane === 'graph' ? 'topics' : 'graph';
    syncWorkspaceState(remaining);
    focusPane(remaining);
  };
  const [notebookVisited, setNotebookVisited] = useState(false);
  const [studyUnsavedPaths,setStudyUnsavedPaths]=useState<string[]>([]);
  useEffect(()=>{const changed=(event:Event)=>{const {path,dirty}=(event as CustomEvent<{path:string;dirty:boolean}>).detail;if(dirty)unsavedPathsRef.current.add(path);else unsavedPathsRef.current.delete(path);// The same list while nothing changes: this is sent with every keystroke.
    setStudyUnsavedPaths(paths=>paths.includes(path)===dirty?paths:dirty?[...paths,path]:paths.filter(p=>p!==path));};window.addEventListener('study-note-dirty',changed);return()=>window.removeEventListener('study-note-dirty',changed);},[]);

  useEffect(() => { if (layout === 'notebook') setNotebookVisited(true); }, [layout]);
  const [aiExpanded,setAiExpanded]=useState(false);
  const [windowWidth,setWindowWidth]=useState(window.innerWidth);
  useEffect(()=>{const resize=()=>setWindowWidth(window.innerWidth);window.addEventListener('resize',resize);return()=>window.removeEventListener('resize',resize);},[]);

  const [showAICoPilot, setShowAICoPilot] = useState(DEFAULT_SETTINGS.appearance.aiPanelOpenOnStart);
  // Closing the AI Assistant clears any active retrieval trace so AI-driven
  // graph highlights fade away instead of remaining lit.
  const previousShowAssistantRef = useRef(showAICoPilot);
  useEffect(() => {
    if (previousShowAssistantRef.current && !showAICoPilot) {
      traceRuntime.clear();
    }
    previousShowAssistantRef.current = showAICoPilot;
  }, [showAICoPilot]);
  // Requested block scroll (blockId or 1-based line + timestamp), passed to the Editor.
  const [scrollRequest, setScrollRequest] = useState<{ blockId?: string; line?: number; ts: number } | null>(null);

  // Persisted panel sizes
  const [sidebarWidth, setSidebarWidth] = useState(() => {
    return savedPanelWidth(localStorage.getItem('prism_sidebar_width'), 'vault');
  });
  const [aiWidth, setAiWidth] = useState(() => {
    return savedPanelWidth(localStorage.getItem('prism_ai_width'), 'ai');
  });
  const [sidebarCollapsed, setSidebarCollapsed] = useState(
    () => localStorage.getItem('prism_sidebar_collapsed') === 'true'
  );
  const revealSourcesSidebar = useCallback(() => {
    setSidebarCollapsed(false);
    try {
      localStorage.setItem('prism_sidebar_collapsed', 'false');
    } catch {
      // Storage unavailable — expansion still works for this session.
    }
    setSourcesReveal(Date.now());
  }, []);
  const handleSidebarResearch = useCallback((depth: 'discover' | 'deep') => {
    if (layout === 'notebook' && notebookIsOpen) {
      setNotebookResearchRequest({ key: Date.now(), depth });
      return;
    }
    researchReturnRef.current = document.activeElement as HTMLElement | null;
    setResearchPopup({ vault: settings.vaultPath, open: true, depth, key: Date.now() });
  }, [layout, notebookIsOpen, settings.vaultPath]);
  const closeResearchPopup = useCallback(() => setResearchPopup(popup => popup && { ...popup, open: false }), []);
  const clearNotebookResearchRequest = useCallback(() => setNotebookResearchRequest(null), []);

  const [layoutElement, setLayoutElement] = useState<HTMLDivElement | null>(null);
  const [layoutSize, setLayoutSize] = useState({ width: window.innerWidth, gap: 0 });
  const [panelOverrides, setPanelOverrides] = useState<{ vault: number; ai: number; context: string } | null>(null);
  const [panelDragging, setPanelDragging] = useState(false);
  const [panelAnimating, setPanelAnimating] = useState(false);
  const animationTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const animatePanels = () => {
    setPanelAnimating(true);
    if (animationTimer.current) clearTimeout(animationTimer.current);
    animationTimer.current = setTimeout(() => setPanelAnimating(false), 180);
  };
  useEffect(() => () => { if (animationTimer.current) clearTimeout(animationTimer.current); }, []);
  useEffect(() => {
    if (!layoutElement) return;
    const measure = () => {
      const css = getComputedStyle(layoutElement);
      const width = layoutElement.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight);
      const gap = isRounded ? 8 : 0;
      setLayoutSize(old => old.width === width && old.gap === gap ? old : { width, gap });
      setPanelOverrides(null);
      setPanelAnimating(false);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(layoutElement);
    return () => observer.disconnect();
  }, [layoutElement, isRounded]);
  const panelContext = `${layout}:${showAICoPilot}:${sidebarCollapsed}:${aiExpanded}:${windowWidth < 1000}`;
  const effectiveOverrides = panelOverrides?.context === panelContext ? panelOverrides : null;
  const panels = sidebarLayout({
    width: layoutSize.width, viewport: windowWidth, gap: layoutSize.gap,
    vault: effectiveOverrides?.vault ?? sidebarWidth, ai: effectiveOverrides?.ai ?? aiWidth,
    collapsed: sidebarCollapsed, aiVisible: showAICoPilot && layout !== 'notebook', manualExpanded: aiExpanded,
  });
  const expandedAI = panels.expanded;
  const changePanelWidth = (side: 'vault' | 'ai', width: number) => {
    setPanelOverrides({ vault: side === 'vault' ? width : panels.vaultWidth, ai: side === 'ai' ? width : panels.aiWidth, context: panelContext });
  };
  const finishPanelResize = (side: 'vault' | 'ai', width: number, changed: boolean) => {
    setPanelDragging(false);
    if (!changed) return;
    if (side === 'vault') setSidebarWidth(width); else setAiWidth(width);
    localStorage.setItem(side === 'vault' ? 'prism_sidebar_width' : 'prism_ai_width', String(width));
  };
  const toggleAIExpansion = () => { animatePanels(); setPanelOverrides(null); setAiExpanded(v => !v); };
  const closeAI = () => {
    animatePanels(); setPanelOverrides(null); setShowAICoPilot(false);
    requestAnimationFrame(() => document.querySelector<HTMLButtonElement>('.titlebar-action[aria-label="AI assistant"]')?.focus());
  };

  // Shared panel-scoped context menu state. Panels register their own menu
  // resolvers through contextMenuBus; there is no generic editor fallback.
  const contextMenu = useContextMenuState();
  const toggleSidebar = () => {
    const restoreFocus = !!document.activeElement?.closest('.vault-shell');
    const opening = panels.rail;
    animatePanels(); setPanelOverrides(null);
    if (restoreFocus) requestAnimationFrame(() => layoutElement?.querySelector<HTMLButtonElement>(opening ? '.sidebar [title="Collapse sidebar"]' : '.sidebar-collapsed-rail button')?.focus());
    setSidebarCollapsed((prev) => {
      const next = !prev;
      localStorage.setItem('prism_sidebar_collapsed', String(next));
      // A manual toggle overrides the "Start with sidebar collapsed" setting
      // (and persists across restarts) until that setting is changed again.
      localStorage.setItem('prism_sidebar_toggled', '1');
      return next;
    });
  };

  // Debounced, coalesced semantic embedding generation on save: rapid saves
  // (autosave every ~800ms while typing) collapse into a single embedding job
  // that runs only after the user pauses, and never overlaps itself per note.
  // The pause length is tunable via the Linking setting `embedDebounceMs`.
  const embedTimersRef = useRef<Record<string, ReturnType<typeof setTimeout>>>({});
  const embedInFlightRef = useRef<Record<string, boolean>>({});
  const embedContentRef = useRef<Record<string, string>>({});
  const scheduleEmbedding = (filePath: string, content: string) => {
    if (new Blob([content]).size > 200_000) {
      if (embedTimersRef.current[filePath]) clearTimeout(embedTimersRef.current[filePath]);
      delete embedTimersRef.current[filePath];
      delete embedContentRef.current[filePath];
      return;
    }
    embedContentRef.current[filePath] = content;
    if (embedTimersRef.current[filePath]) {
      clearTimeout(embedTimersRef.current[filePath]);
    }
    embedTimersRef.current[filePath] = setTimeout(() => {
      delete embedTimersRef.current[filePath];
      if (embedInFlightRef.current[filePath]) return;
      embedInFlightRef.current[filePath] = true;
      const latest = embedContentRef.current[filePath] ?? content;
      Promise.all([
        generateAndStoreEmbedding(filePath, latest),
        generateAndStoreBlockEmbeddings(filePath, latest),
      ]).finally(() => {
        embedInFlightRef.current[filePath] = false;
        delete embedContentRef.current[filePath];
        // Embeddings changed: nudge the Editor so its semantic/block suggestion
        // lists re-query and drop stale entries (e.g. deleted blocks).
        setSemanticTick((t) => t + 1);
      });
    }, settings.linking.embedDebounceMs);
  };


  const addLog = useIngestionSelector((ingestion) => ingestion.addLog);
  const updateProgress = useIngestionSelector((ingestion) => ingestion.updateProgress);
  const isIngestionHidden = useIngestionSelector((ingestion) => ingestion.isHidden);
  const setIngestionHidden = useIngestionSelector((ingestion) => ingestion.setHidden);
  const setIngestionMinimized = useIngestionSelector((ingestion) => ingestion.setMinimized);

  // Prepare the isolated Python extractor once, at first launch (and after an
  // update changes the extractor/requirements), instead of making the first
  // ingestion wait through a multi-minute pip install.
  const extractorSetupStartedRef = useRef(false);
  useEffect(() => {
    if (!splashGone) return;
    if (extractorSetupStartedRef.current) return;
    if (!('__TAURI_INTERNALS__' in window) && !('__TAURI__' in window)) return;
    extractorSetupStartedRef.current = true;
    void (async () => {
      try {
        const status = await tauriAPI.extractorEnvStatus();
        if (status.state === 'ready') return;
        if (status.state === 'needs_python') {
          addLog({
            level: 'warn',
            message:
              status.detail +
              ' Open Settings → Extractor and click Run Auto-Installer to finish setup.',
          });
          return;
        }
        addLog({ level: 'info', message: 'Preparing document extractor (one-time setup)…' });
        updateProgress({ status: 'ingesting', current: 0, total: 0, currentFileName: '' });
        const prepared = await tauriAPI.prepareExtractorEnvironment();
        addLog({
          level: prepared.state === 'ready' ? 'success' : 'warn',
          message: prepared.detail,
        });
        updateProgress({ status: prepared.state === 'ready' ? 'completed' : 'error' });
      } catch (error) {
        const details = createErrorDetails(
          error,
          'Extractor setup failed. Open Settings → Extractor and click Run Auto-Installer to retry.',
        );
        addLog({
          level: 'error',
          message: `${details.human}\nRaw error:\n${details.raw}`,
        });
        updateProgress({ status: 'error' });
      }
    })();
  }, [addLog, updateProgress, splashGone]);

  // Debounced snapshot of the graph inputs: updates immediately on note switch,
  // but only after a typing pause (1s) when the active note is being edited,
  // so the D3 force simulation is not rebuilt on every keystroke.
  const [graphActiveNote, setGraphActiveNote] = useState<NoteFile | null>(null);
  const graphDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const graphNotePathRef = useRef<string | null>(null);
  const backfilledVaultRef = useRef<string | null>(null);
  // The vault whose folder tree is in: the backend has it open, and knows
  // whether its first index is still to run.
  const [listedVaultPath, setListedVaultPath] = useState<string | null>(null);
  const h1SyncRanRef = useRef<string | null>(null);
  const watcherStartedRef = useRef<string | null>(null);
  // Content-free graph snapshot served from SQLite (zero-IPC force graph).
  const [graphData, setGraphData] = useState<{ nodes: GraphNode[]; links: GraphLink[] }>({
    nodes: [],
    links: [],
  });
  // Incremented when a vault's semantic backfill completes, so the
  // Related Notes panel knows embeddings now exist and refreshes itself.
  const [semanticTick, setSemanticTick] = useState(0);

  // Background progress events keep running after the splash leaves; they are
  // shown in the sidebar without holding up boot.
  useEffect(() => {
    let disposed = false;
    let stopEmbedding: (() => void) | undefined;
    let stopMaintenance: (() => void) | undefined;
    listen<EmbeddingProgress>('embedding-progress', ({ payload }) => {
      if (disposed || !payload || typeof payload.state !== 'string') return;
      setEmbeddingProgress(payload);
    }).then((off) => {
      if (disposed) off();
      else stopEmbedding = off;
    }).catch(() => {});
    listen<IndexMaintenanceProgress>('index-maintenance-progress', ({ payload }) => {
      if (disposed || !payload || typeof payload.stage !== 'string') return;
      setIndexMaintenanceProgress(payload);
    }).then((off) => {
      if (disposed) off();
      else stopMaintenance = off;
    }).catch(() => {});
    return () => {
      disposed = true;
      stopEmbedding?.();
      stopMaintenance?.();
    };
  }, []);

  useEffect(() => {
    if (!splashGone || !settings.vaultPath) return;
    let cancelled = false;
    tauriAPI.getEmbeddingProgress()
      .then((progress) => {
        if (!cancelled && progress && typeof progress.state === 'string') {
          setEmbeddingProgress(progress);
        }
      })
      .catch(() => {
        // Older backends / browser mocks may not expose embedding progress.
      });
    return () => { cancelled = true; };
  }, [splashGone, settings.vaultPath]);

  useEffect(() => {
    setEmbeddingProgress(null);
    setIndexMaintenanceProgress(null);
  }, [settings.vaultPath]);

  // First-run semantic backfill runs only once the splash is gone, so boot is
  // never waiting on a large vault's embedding pass.
  useEffect(() => {
    if (!splashGone || !vaultReady) return;
    const vaultPath = settings.vaultPath;
    // Once for each vault opened: not before the backend has it open.
    if (!vaultPath || listedVaultPath === null || !vaultPathsEqual(listedVaultPath, vaultPath)) return;
    if (!settings.linking.backfillOnVaultOpen || backfilledVaultRef.current === vaultPath) return;
    backfilledVaultRef.current = vaultPath;
    backfillEmbeddings()
      .then((count) => {
        console.log(`Semantic backfill complete: ${count} notes embedded.`);
        setSemanticTick((tick) => tick + 1);
      })
      .catch((e) => {
        console.error('Embedding backfill failed:', e);
        toast.error(createErrorDetails(e, 'Semantic search is unavailable.').human, {
          key: 'embedding-error',
          title: 'Semantic search unavailable',
        });
      });
  }, [splashGone, vaultReady, listedVaultPath, settings.vaultPath, settings.linking.backfillOnVaultOpen]);

  // Startup H1 sync is deferred until the splash has faded; large vaults skip
  // the sequential read/write pass entirely. Small vaults still cover every
  // note, including folders whose sidebar page has not been opened yet.
  useEffect(() => {
    if (!splashGone || !vaultReady) return;
    const vaultPath = settings.vaultPath;
    if (!vaultPath || !settings.system.syncH1OnStartup) return;
    // The sweep needs the real size; a running first index does not know it.
    if (graphVaultPath === null || !vaultPathsEqual(graphVaultPath, vaultPath)) return;
    if (h1SyncRanRef.current === vaultPath) return;
    if (totalVaultNotesRef.current > H1_SYNC_MAX_NOTES) {
      h1SyncRanRef.current = vaultPath;
      appLogger.info(`Skipped startup H1 sync for large vault (${totalVaultNotesRef.current} notes)`);
      return;
    }
    let cancelled = false;
    const generation = vaultGenerationRef.current;
    const isStale = () =>
      cancelled ||
      generation !== vaultGenerationRef.current ||
      !vaultPathsEqual(vaultPath, vaultPathRef.current);
    const collectAllNotes = async (): Promise<VaultTreeNoteEntry[]> => {
      const limit = 5000;
      const entries: VaultTreeNoteEntry[] = [];
      const fetchFolderPages = async (folder: string, first?: VaultTreeSnapshot) => {
        let snapshot = first ?? await tauriAPI.getVaultTreeSnapshot({
          vaultPath,
          parentRelativePath: folder,
          offset: 0,
          limit,
          cursor: null,
        });
        if (isStale()) return;
        if (!snapshot || !Array.isArray(snapshot.notes)) return;
        entries.push(...snapshot.notes);
        let nextCursor = snapshot.nextCursor ?? null;
        let nextOffset = snapshot.nextOffset ?? null;
        let guard = 0;
        while ((nextCursor != null || nextOffset != null) && guard < 100) {
          guard += 1;
          const page = await tauriAPI.getVaultTreeSnapshot({
            vaultPath,
            parentRelativePath: folder,
            offset: nextOffset ?? 0,
            limit,
            cursor: nextCursor,
          });
          if (isStale()) return;
          if (!page || !Array.isArray(page.notes)) break;
          entries.push(...page.notes);
          const pageCursor = page.nextCursor ?? null;
          const pageOffset = page.nextOffset ?? null;
          if (pageCursor == null && pageOffset == null) break;
          if (pageCursor == null && pageOffset != null && nextOffset != null && pageOffset <= nextOffset) break;
          nextCursor = pageCursor;
          nextOffset = pageOffset;
        }
      };
      const root = await tauriAPI.getVaultTreeSnapshot({
        vaultPath,
        parentRelativePath: '',
        offset: 0,
        limit,
        cursor: null,
      });
      if (isStale()) return [];
      if (!root || !Array.isArray(root.notes) || !Array.isArray(root.folders)) {
        return notesRef.current.map((note) => ({
          path: note.path,
          relativePath: note.relativePath,
          title: note.title,
          updatedAt: note.updatedAt,
        }));
      }
      await fetchFolderPages('', root);
      if (isStale()) return [];
      for (const folder of root.folders) {
        if (!folder?.relativePath) continue;
        await fetchFolderPages(folder.relativePath);
        if (isStale()) return [];
      }
      const seen = new Set<string>();
      const unique: VaultTreeNoteEntry[] = [];
      for (const entry of entries) {
        if (!entry?.path) continue;
        const key = pathToNoteKey(entry.path);
        if (seen.has(key)) continue;
        seen.add(key);
        unique.push(entry);
      }
      return unique;
    };
    const timer = window.setTimeout(() => {
      if (isStale() || h1SyncRanRef.current === vaultPath) return;
      h1SyncRanRef.current = vaultPath;
      void (async () => {
        const targets = await collectAllNotes();
        if (isStale()) return;
        await syncHeadings(targets, isStale, handleContentSynced);
      })().catch((e) => console.error('Startup H1 sync failed:', e));
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [splashGone, vaultReady, settings.vaultPath, settings.system.syncH1OnStartup, graphVaultPath]);

  const runGraphLoad = async () => {
    if (!graphVisibleRef.current || !splashGoneRef.current) return;
    if (graphLoadInFlightRef.current) {
      graphReloadQueuedRef.current = true;
      return;
    }
    const loadVault = graphVaultRef.current;
    if (loadVault === null || !vaultPathsEqual(loadVault, vaultPathRef.current ?? '')) return;
    graphLoadInFlightRef.current = true;
    let keepQueued = false;
    try {
      const fetchGraph = () =>
        tauriAPI.getGraph().then((payload) => {
          // The vault changed while this was on its way.
          if (graphVaultRef.current !== loadVault) return;
          if (!payload || !Array.isArray(payload.nodes) || !Array.isArray(payload.links)) return;
          const incomingVersion =
            typeof payload.version === 'number' && Number.isFinite(payload.version)
              ? payload.version
              : null;
          if (incomingVersion !== null) {
            // O(1) version check: skip rebuilding the force graph when the
            // backend structural version has not changed (no O(N log N) sort).
            if (loadedGraphVersionRef.current === incomingVersion) return;
            loadedGraphVersionRef.current = incomingVersion;
            graphVersionRef.current = incomingVersion;
            setGraphVersion(incomingVersion);
          }
          const next = buildGraphFromPayload(payload, vaultPathRef.current);
          setGraphData((prev) => {
            if (incomingVersion === null) {
              // Legacy/mock payloads without `version`: keep the small-graph
              // structural signature skip; never sort huge vaults in JS.
              if (prev.nodes.length + prev.links.length <= 4000 && graphSignature(next) === graphSignature(prev)) {
                return prev;
              }
            }
            return next;
          });
        });
      // O(1) version probe first so note switches never refetch a giant graph
      // snapshot when the structure is unchanged; falls back to getGraph when
      // the command is unavailable (browser mocks). `get_graph` is never used
      // for a very large vault.
      const isMassive = () => massiveVaultRef.current || totalVaultNotesRef.current > MASSIVE_VAULT_THRESHOLD;
      await tauriAPI
        .getGraphVersion()
        .then((version) => {
          if (graphVaultRef.current !== loadVault) return;
          // Very large vaults: the graph pane loads bounded or binary data
          // itself, so only the version is tracked and nothing is held here.
          if (isMassive()) {
            if (typeof version !== 'number' || !Number.isFinite(version)) return;
            loadedGraphVersionRef.current = null;
            graphVersionRef.current = version;
            setGraphVersion(version);
            setGraphData((prev) => (prev.nodes.length || prev.links.length ? { nodes: [], links: [] } : prev));
            return;
          }
          if (typeof version === 'number' && Number.isFinite(version)) {
            if (loadedGraphVersionRef.current === version) {
              graphVersionRef.current = version;
              return;
            }
          }
          return fetchGraph();
        })
        .catch(() => (isMassive() ? undefined : fetchGraph()));
    } catch (e) {
      console.error('Failed to load graph:', e);
      appLogger.error('Failed to load graph', e);
    } finally {
      graphLoadInFlightRef.current = false;
      if (graphReloadQueuedRef.current) {
        graphReloadQueuedRef.current = false;
        keepQueued = true;
      }
      if (keepQueued) scheduleGraphLoad(0);
    }
  };

  function scheduleGraphLoad(delay = 30) {
    if (!graphVisibleRef.current || !splashGoneRef.current) return;
    if (graphLoadTimerRef.current !== null) return;
    graphLoadTimerRef.current = setTimeout(() => {
      graphLoadTimerRef.current = null;
      void runGraphLoad();
    }, delay);
  }

  const loadGraph = () => {
    // Kept as the named entry point used by vault mutations; it only actually
    // loads while a graph pane is visible and after the splash has left.
    scheduleGraphLoad(0);
  };

  useEffect(() => {
    if (graphDebounceRef.current) clearTimeout(graphDebounceRef.current);
    if (!showGraphPane || !splashGone) return;
    if (!activeNote) {
      graphNotePathRef.current = null;
      setGraphActiveNote(null);
      loadGraph();
      return;
    }
    if (graphNotePathRef.current !== activeNote.path) {
      graphNotePathRef.current = activeNote.path;
      setGraphActiveNote(activeNote);
      loadGraph();
      return;
    }
    graphDebounceRef.current = setTimeout(() => {
      setGraphActiveNote(activeNote);
      loadGraph();
    }, 1000);
  }, [activeNote, notes, showGraphPane, splashGone]);

  // A vault was activated: load its graph.
  useEffect(() => {
    if (graphVaultPath !== null) loadGraph();
  }, [graphVaultPath]);

  // Load once the graph pane becomes visible (or once the splash is gone while
  // the graph pane was already visible). Hidden graph panes never fetch.
  useEffect(() => {
    graphVisibleRef.current = showGraphPane;
    if (showGraphPane && splashGone) scheduleGraphLoad(0);
  }, [showGraphPane, splashGone]);

  // Right-click policy: the custom panel-scoped menu replaces the default
  // WebView2 menu. Settings chrome is suppressed (native paste stays in text
  // inputs), the titlebar and modal surfaces are suppressed, the PDF reader
  // owns its own menu, and every other panel resolves through contextMenuBus.
  useEffect(() => {
    const handleContextMenu = (e: MouseEvent) => {
      if (wasContextMenuEventHandled(e)) return;
      const el = e.target as Element | null;

      // Settings: allow the native OS edit menu only in editable text fields
      // (so right-click Paste works for API keys); suppress everywhere else.
      if (el?.closest('[data-region="settings"]')) {
        const editable = el.closest('input, textarea, [contenteditable="true"], [contenteditable=""]') as HTMLElement | null;
        if (
          editable &&
          (editable.tagName === 'INPUT' ||
            editable.tagName === 'TEXTAREA' ||
            editable.isContentEditable)
        ) {
          closeContextMenu();
          return;
        }
        e.preventDefault();
        closeContextMenu();
        return;
      }

      // Titlebar chrome and modal surfaces never get a generic app menu.
      if (
        el?.closest('[data-region="titlebar"]') ||
        el?.closest('dialog[open], [role="dialog"][aria-modal="true"], [data-modal-backdrop], .dialog-root')
      ) {
        e.preventDefault();
        closeContextMenu();
        return;
      }

      const region = el?.closest('[data-region]')?.getAttribute('data-region') ?? null;
      if (region === 'pdf') {
        // The PDF reader owns its own text/annotation context menu.
        e.preventDefault();
        closeContextMenu();
        return;
      }

      if (region) {
        const resolution = resolveContextMenu(region, e, el);
        if (resolution === 'native') {
          closeContextMenu();
          return;
        }
        e.preventDefault();
        if (resolution && resolution !== 'suppress') {
          openContextMenu({
            x: e.clientX,
            y: e.clientY,
            items: resolution.items,
            ariaLabel: resolution.ariaLabel,
          });
        } else {
          closeContextMenu();
        }
        return;
      }

      e.preventDefault();
      closeContextMenu();
    };
    const closeMenu = () => closeContextMenu();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') closeContextMenu();
    };
    // Scrolling inside a long portaled submenu (e.g. the Add to Notebook
    // list) must keep the menu open; any other scroll dismisses it.
    const closeMenuOnScroll = (e: Event) => {
      const target = e.target;
      if (target instanceof Element && target.closest('.context-menu-surface, .context-menu-submenu')) return;
      closeContextMenu();
    };
    window.addEventListener('contextmenu', handleContextMenu);
    window.addEventListener('click', closeMenu);
    window.addEventListener('scroll', closeMenuOnScroll, true);
    window.addEventListener('resize', closeMenu);
    window.addEventListener('keydown', onKey);
    window.addEventListener('blur', closeMenu);
    return () => {
      window.removeEventListener('contextmenu', handleContextMenu);
      window.removeEventListener('click', closeMenu);
      window.removeEventListener('scroll', closeMenuOnScroll, true);
      window.removeEventListener('resize', closeMenu);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('blur', closeMenu);
    };
  }, []);

  // Belt-and-braces browser-shortcut blocker (the native WebView2 accelerator
  // disable in Rust handles Windows; this also covers macOS WKWebView and any
  // combo outside the native list). preventDefault suppresses the browser's
  // action while leaving the event visible to the app's own keybindings, so
  // Ctrl+S / Ctrl+F / editor shortcuts are untouched (they aren't listed).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const key = e.key.toLowerCase();
      // Alt+←/→ : browser back/forward navigation.
      if (e.altKey && !e.ctrlKey && !e.metaKey && (key === 'arrowleft' || key === 'arrowright')) {
        e.preventDefault();
        return;
      }
      // Bare function keys: F5 reload, F3 find-next, F12 devtools.
      if (!e.ctrlKey && !e.metaKey && !e.altKey && (key === 'f5' || key === 'f3' || key === 'f12')) {
        e.preventDefault();
        return;
      }
      const mod = (e.ctrlKey || e.metaKey) && !e.altKey;
      if (!mod) return;
      const shift = e.shiftKey;
      // Ctrl(+Shift) combos that are browser-only in this app:
      //   p=print, r=reload, o=open-file, u=view-source, n/t/w=window/tab,
      //   h=history, d=bookmark, g=find-next, e=search, j=downloads,
      //   tab=tab-cycle, 1-9=tab-switch, +/-/=/0=zoom,
      //   shift+i/c=devtools inspect/console, shift+delete=clear-data.
      if (
        ['p', 'r', 'o', 'u', 'n', 't', 'w', 'h', 'd', 'g', 'e', 'j', 'tab'].includes(key) ||
        (shift && (key === 'i' || key === 'c' || key === 'delete')) ||
        ['+', '=', '-', '0'].includes(key) ||
        /^[1-9]$/.test(key)
      ) {
        e.preventDefault();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // App-wide keyboard shortcuts: Omnisearch, Import and New Note.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = (e.ctrlKey || e.metaKey) && !e.altKey;
      if (!mod) return;
      const key = e.key.toLowerCase();
      const target = e.target as HTMLElement | null;
      const modalOpen =
        shortcutHandlersRef.current.settingsOpen ||
        !!document.querySelector('dialog[open], [role="dialog"][aria-modal="true"]');
      if (key === 'k' && !e.shiftKey) {
        if (modalOpen) return;
        e.preventDefault();
        e.stopPropagation();
        shortcutHandlersRef.current.focusSearch();
        return;
      }
      if (key === 'f' && e.shiftKey) {
        if (modalOpen) return;
        e.preventDefault();
        e.stopPropagation();
        shortcutHandlersRef.current.focusSearch();
        return;
      }
      if (key === 'i') {
        if (modalOpen) return;
        const inCodeMirror = !!target?.closest?.('.cm-editor');
        const editable = !!target?.closest?.(
          'input, textarea, select, [contenteditable="true"], [contenteditable=""]',
        );
        if (e.shiftKey || (!inCodeMirror && !editable)) {
          e.preventDefault();
          e.stopPropagation();
          setIsIngestModalOpen(true);
        }
        return;
      }
      if (key === 'n' && !e.shiftKey) {
        if (modalOpen) return;
        e.preventDefault();
        e.stopPropagation();
        shortcutHandlersRef.current.newNote('');
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  useEffect(() => {
    return () => {
      if (graphDebounceRef.current) clearTimeout(graphDebounceRef.current);
      Object.values(embedTimersRef.current).forEach((t) => clearTimeout(t));
    };
  }, []);

  // Refs for stable menu-event handler access (avoids re-registering listeners
  // when user-triggered handler functions change identity on every render).
  const isIngestionHiddenRef = useRef(isIngestionHidden);
  isIngestionHiddenRef.current = isIngestionHidden;
  const shortcutHandlersRef = useRef({
    focusSearch: () => {},
    newNote: (_folder?: string) => {},
    settingsOpen: false,
  });
  shortcutHandlersRef.current.settingsOpen = isSettingsOpen;
  // Settings is opaque: nothing behind it needs drawing.
  useEffect(() => (isSettingsOpen ? coverAmbient() : undefined), [isSettingsOpen]);
  const menuHandlersRef = useRef({
    handleNewNote: null as (() => void) | null,
    handleNewFolder: null as (() => void) | null,
    handleSelectVault: null as (() => void) | null,
    toggleSidebar: null as (() => void) | null,
    navigate: null as ((view: AppPage) => void) | null,
  });

  useEffect(() => installExternalLinks(), []);

  // Native menu-bar events from Rust (File / Edit / View / Help menus).
  // Refs keep the listener callbacks current without re-subscribing.
  useEffect(() => {
    const unlisteners: Promise<() => void>[] = [];

    unlisteners.push(
      listen('menu://open-settings', () => {
        setIsSettingsOpen(true);
      })
    );

    unlisteners.push(
      listen('menu://reload-app', () => {
        tauriAPI.relaunchApp();
      })
    );

    unlisteners.push(
      listen('menu://new-note', () => {
        menuHandlersRef.current.handleNewNote?.();
      })
    );

    unlisteners.push(
      listen('menu://new-folder', () => {
        menuHandlersRef.current.handleNewFolder?.();
      })
    );

    unlisteners.push(
      listen('menu://open-prism', () => {
        menuHandlersRef.current.handleSelectVault?.();
      })
    );

    unlisteners.push(
      listen<string>('menu://set-layout', (event) => {
        const view = event.payload as AppPage;
        if (APP_PAGES.includes(view)) menuHandlersRef.current.navigate?.(view);
      })
    );

    unlisteners.push(
      listen('menu://toggle-ingestion-logs', () => {
        setIngestionHidden(!isIngestionHiddenRef.current);
        isIngestionHiddenRef.current = !isIngestionHiddenRef.current;
      })
    );

    unlisteners.push(
      listen('menu://toggle-ai-sidebar', () => {
        animatePanels(); setPanelOverrides(null); setShowAICoPilot((prev) => !prev);
      })
    );

    unlisteners.push(
      listen('menu://toggle-sidebar', () => {
        menuHandlersRef.current.toggleSidebar?.();
      })
    );

    unlisteners.push(
      listen<string>('menu://open-url', (event) => {
        void openExternal(event.payload);
      })
    );

    return () => {
      unlisteners.forEach((p) => p.then((unlisten) => unlisten()));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 1. Load settings on startup. Rust (~/.prism/settings.json) is the source
  // of truth; on first run it returns null and we migrate whatever legacy
  // localStorage settings exist, then persist them to Rust. Startup-only
  // appearance settings (startup view, AI panel, collapsed sidebar) are applied
  // here since this effect runs once at launch.
  useEffect(() => {
    let cancelled = false;
    (async () => {
      let merged: AppSettings;
      try {
        const rustCfg = await tauriAPI.getRuntimeConfig();
        if (rustCfg) {
          merged = deepMergeSettings(DEFAULT_SETTINGS, rustCfg);
        } else {
          // First run / no config file yet: adopt legacy localStorage values.
          let parsed: Partial<AppSettings> = {};
          const raw = localStorage.getItem(LOCAL_STORAGE_KEY);
          if (raw) {
            try {
              parsed = JSON.parse(raw);
            } catch (e) {
              console.error('Failed to parse localStorage settings:', e);
              appLogger.error('Failed to parse localStorage settings', e);
            }
          }
          merged = deepMergeSettings(DEFAULT_SETTINGS, parsed);
          // Persist the migrated settings so Rust owns them from now on.
          tauriAPI.saveRuntimeConfig(merged).catch((e) => {
            console.error('Failed to persist migrated settings:', e);
            appLogger.error('Failed to persist migrated settings', e);
          });
        }
      } catch (e) {
        console.error('Failed to load runtime config:', e);
        appLogger.error('Failed to load runtime config', e);
        merged = deepMergeSettings(DEFAULT_SETTINGS, {});
      }
      if (cancelled) return;

      // The retired "Rounded" archetype ('glass') folds into Liquid Gloss.
      // Preserve the user's mode, accent and glass opacity while upgrading.
      const hadGlassStyle = (merged.appearance.themeStyle as string) === 'glass';
      if (hadGlassStyle) merged.appearance.themeStyle = 'gloss';

      // Migrate the former built-in amber defaults without overwriting any
      // custom color the user has explicitly chosen. Legacy settings files may
      // carry retired appearance fields; tolerate them on load and drop any
      // field Prism no longer defines before persisting the upgraded config.
      const legacyDefault = '#feb05d';
      const cleanAppearance = { ...merged.appearance } as AppSettings['appearance'] & Record<string, unknown>;
      let hadRetiredAppearanceFields = false;
      for (const key of Object.keys(cleanAppearance)) {
        if (!(key in DEFAULT_SETTINGS.appearance)) {
          delete cleanAppearance[key];
          hadRetiredAppearanceFields = true;
        }
      }
      const safeGlassOpacity = Math.min(
        1,
        Math.max(
          MIN_LIQUID_GLASS_OPACITY,
          cleanAppearance.liquidGlassOpacity ?? DEFAULT_SETTINGS.appearance.liquidGlassOpacity,
        ),
      );
      // Normalize retired 3D-graph style labels: 'classic' folds into 'regular'
      // while explicit 'brain' and 'neural' styles are preserved. The retired
      // 'static' brain display maps to the explicit 'nodes' display.
      const rawGraph3dStyle = cleanAppearance.graph3dStyle as string | undefined;
      const rawBrainDisplay = cleanAppearance.brainDisplay as string | undefined;
      const graph3dStyle: AppSettings['appearance']['graph3dStyle'] =
        rawGraph3dStyle === 'brain'
          ? 'brain'
          : rawGraph3dStyle === 'neural'
            ? 'neural'
            : 'regular';
      const brainDisplay: AppSettings['appearance']['brainDisplay'] =
        rawBrainDisplay === 'nodes' || rawBrainDisplay === 'static' ? 'nodes' : 'living';
      const hadGraphStyleMigration =
        rawGraph3dStyle !== graph3dStyle || rawBrainDisplay !== brainDisplay;
      const rawDarkVariant = cleanAppearance.darkVariant as string | undefined;
      // Legacy 'after-dark' (and any other unknown value) migrates safely to
      // the standard Dark palette; only Pure Black remains as a dark variant.
      const darkVariant: AppSettings['appearance']['darkVariant'] =
        cleanAppearance.themeMode === 'light'
          ? 'default'
          : rawDarkVariant === 'pure-black'
            ? 'pure-black'
            : 'default';
      const hadDarkVariantMigration = rawDarkVariant !== darkVariant;
      const migratedAppearance = {
        ...cleanAppearance,
        liquidGlassOpacity: safeGlassOpacity,
        graph3dStyle,
        brainDisplay,
        darkVariant,
        accentColor: cleanAppearance.accentColor?.toLowerCase() === legacyDefault
          ? '#38BDF8'
          : cleanAppearance.accentColor,
        hoverGlowColor: cleanAppearance.hoverGlowColor?.toLowerCase() === legacyDefault
          ? '#38BDF8'
          : cleanAppearance.hoverGlowColor,
        graphNodeColor: cleanAppearance.graphNodeColor?.toLowerCase() === legacyDefault
          ? '#38BDF8'
          : cleanAppearance.graphNodeColor,
      };
      const hadLegacyDefault =
        cleanAppearance.accentColor?.toLowerCase() === legacyDefault ||
        cleanAppearance.hoverGlowColor?.toLowerCase() === legacyDefault ||
        cleanAppearance.graphNodeColor?.toLowerCase() === legacyDefault;
      const hadUnsafeGlassOpacity =
        safeGlassOpacity !== cleanAppearance.liquidGlassOpacity;
      merged = { ...merged, appearance: migratedAppearance };

      // A settings file that still carries the retired hardcoded OmniRoute
      // endpoint/model was never actually configured (no provider was ever
      // chosen), so clear it instead of presenting it as a saved choice.
      const hadLegacyAiPrefill =
        !merged.omniRoute.provider &&
        merged.omniRoute.baseUrl === 'https://api.omniroute.ai/v1' &&
        merged.omniRoute.model === 'gpt-4o';
      if (hadLegacyAiPrefill) {
        merged = { ...merged, omniRoute: { ...merged.omniRoute, baseUrl: '', model: '' } };
      }

      // Google stopped serving the old Gemma default on its hosted endpoint.
      // Migrate both the global config and saved generation profiles once.
      const googleMigration = migrateLegacyGoogleModel(merged);
      merged = googleMigration.settings;
      const glossEffectsMigration = migrateGlossEffects(merged);
      merged = glossEffectsMigration.settings;
      const editorModeMigration = migrateEditorMode(merged);
      merged = editorModeMigration.settings;
      const similarityMigration = migrateSimilarityThreshold(merged);
      merged = similarityMigration.settings;

      if (hadLegacyDefault || hadUnsafeGlassOpacity || hadGlassStyle || hadLegacyAiPrefill || hadRetiredAppearanceFields || hadGraphStyleMigration || hadDarkVariantMigration || googleMigration.changed || glossEffectsMigration.changed || editorModeMigration.changed || similarityMigration.changed) {
        tauriAPI.saveRuntimeConfig(merged).catch((e) => {
          console.error('Failed to persist appearance migration:', e);
          appLogger.error('Failed to persist appearance migration', e);
        });
      }
      setSettings(merged);
      setSettingsLoaded(true);

      // Settings own the vault path; once loaded the splash can proceed if
      // there's no vault to index (otherwise it waits for the first sidebar page).
      settingsReadyRef.current = true;
      if (!merged.vaultPath) {
        vaultReadyRef.current = true;
        setVaultReady(true);
      }
      markBootReady();

      // Apply startup-only appearance settings (these only affect launch state).
      setLayout(merged.appearance.startupView);
      setShowAICoPilot(merged.appearance.aiPanelOpenOnStart);
      // The saved startup preference is authoritative on every launch. The
      // toolbar state is still persisted for the current session, but it must
      // not mask this setting after a restart.
      setSidebarCollapsed(merged.appearance.sidebarCollapsedOnStart);
      localStorage.setItem(
        'prism_sidebar_collapsed',
        String(merged.appearance.sidebarCollapsedOnStart)
      );
      localStorage.removeItem('prism_sidebar_toggled');

      // Enforce the version-history retention policy once at startup.
      if (merged.system.versionRetentionDays > 0) {
        tauriAPI.purgeExpiredHistory(merged.system.versionRetentionDays).catch((e) => {
          console.error('Failed to purge expired history:', e);
        });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // ---- High-scale vault tree helpers (paged snapshot, deltas, relocation) ----
  const snapshotIsValid = (value: unknown): value is VaultTreeSnapshot => {
    const snapshot = value as VaultTreeSnapshot | null;
    return (
      !!snapshot &&
      typeof snapshot === 'object' &&
      typeof snapshot.totalNotes === 'number' &&
      Array.isArray(snapshot.notes) &&
      Array.isArray(snapshot.folders)
    );
  };

  const vaultRootPath = (path = vaultPathRef.current): string =>
    String(path ?? '').replace(/\\/g, '/').replace(/\/+$/, '');

  // In the backend's own form, so it equals the `note.path` the backend sends.
  const absoluteVaultPath = (relativePath: string, path = vaultPathRef.current): string =>
    absoluteNotePath(String(path ?? ''), normalizeVaultRelativePath(relativePath));

  const toVaultRelative = (value: string, path = vaultPathRef.current): string => {
    const normalized = String(value ?? '').replace(/\\/g, '/');
    const root = vaultRootPath(path);
    if (root && normalized.toLowerCase().startsWith(`${root.toLowerCase()}/`)) {
      return normalizeVaultRelativePath(normalized.slice(root.length + 1));
    }
    return normalizeVaultRelativePath(normalized);
  };

  // The key of a note path: the same for both slash forms in a Windows vault.
  // Every comparison of two note paths goes through it.
  const pathToNoteKey = (path: string) => noteKey(path, vaultPathRef.current ?? '');

  const isUnsavedPath = (path: string): boolean => {
    if (unsavedPathsRef.current.has(path)) return true;
    const key = pathToNoteKey(path);
    for (const dirtyPath of unsavedPathsRef.current) {
      if (pathToNoteKey(dirtyPath) === key) return true;
    }
    return false;
  };

  const setDeletedDraftState = (next: DeletedNoteDraft | null) => {
    const previous = deletedActiveNoteRef.current;
    let draft = next;
    if (previous?.vaultPath) {
      const waiting = readWaitingDeletedDrafts(previous.vaultPath);
      if (!draft) {
        // The current draft was restored or discarded: offer the next one.
        draft = waiting.pop() ?? null;
        writeWaitingDeletedDrafts(previous.vaultPath, waiting);
      } else if (
        draft.vaultPath === previous.vaultPath &&
        pathToNoteKey(draft.path) !== pathToNoteKey(previous.path)
      ) {
        // A second note was deleted while edited: keep the earlier text too.
        const draftKey = pathToNoteKey(draft.path);
        const previousKey = pathToNoteKey(previous.path);
        const kept = waiting.filter((entry) => {
          const key = pathToNoteKey(entry.path);
          return key !== draftKey && key !== previousKey;
        });
        if (typeof previous.content === 'string') kept.push(previous);
        writeWaitingDeletedDrafts(previous.vaultPath, kept);
      }
    }
    if (previous?.vaultPath && (!draft || previous.vaultPath !== draft.vaultPath)) {
      try {
        localStorage.removeItem(deletedDraftStorageKey(previous.vaultPath));
      } catch {
        // Storage unavailable — clearing memory state still applies.
      }
    }
    deletedActiveNoteRef.current = draft;
    setDeletedActiveNote(draft);
    writeStoredDeletedDraft(draft);
  };

  const rememberDeletedDraft = (
    note: { path: string; title: string; relativePath?: string },
    content?: string,
  ): DeletedNoteDraft => {
    const vaultPath = vaultPathRef.current || settings.vaultPath;
    const existing = deletedActiveNoteRef.current;
    const samePath = !!existing && pathToNoteKey(existing.path) === pathToNoteKey(note.path);
    const nextContent = typeof content === 'string' ? content : samePath ? existing?.content : undefined;
    const next: DeletedNoteDraft = {
      vaultPath,
      path: note.path,
      title: note.title,
      relativePath: note.relativePath,
      ...(typeof nextContent === 'string' ? { content: nextContent } : {}),
    };
    if (
      existing &&
      existing.vaultPath === next.vaultPath &&
      existing.path === next.path &&
      existing.title === next.title &&
      existing.relativePath === next.relativePath &&
      existing.content === next.content
    ) {
      deletedActiveNoteRef.current = existing;
      return existing;
    }
    setDeletedDraftState(next);
    return next;
  };

  const captureDeletedDraft = (matchPath?: string, explicitContent?: string): DeletedNoteDraft | null => {
    const pending = deletedActiveNoteRef.current;
    if (!pending) return null;
    if (matchPath && pathToNoteKey(pending.path) !== pathToNoteKey(matchPath)) return pending;
    let content = explicitContent;
    if (typeof content !== 'string') {
      const draft = currentEditorDraft();
      if (draft && pathToNoteKey(draft.path) === pathToNoteKey(pending.path)) content = draft.content;
    }
    if (typeof content !== 'string') {
      const active = activeNoteRef.current;
      if (active && pathToNoteKey(active.path) === pathToNoteKey(pending.path) && typeof active.content === 'string') {
        content = active.content;
      }
    }
    if (typeof content === 'string') {
      const next = pending.content === content && pending.vaultPath === (vaultPathRef.current || pending.vaultPath)
        ? pending
        : { ...pending, vaultPath: pending.vaultPath || vaultPathRef.current, content };
      if (next !== pending) setDeletedDraftState(next);
      const active = activeNoteRef.current;
      if (active && pathToNoteKey(active.path) === pathToNoteKey(next.path) && active.content !== content) {
        const nextActive = { ...active, content };
        activeNoteRef.current = nextActive;
        setActiveNote(nextActive);
      }
    }
    return deletedActiveNoteRef.current;
  };

  useEffect(() => {
    const persistDraft = () => {
      const pending = deletedActiveNoteRef.current;
      if (!pending) return;
      const draft = currentEditorDraft();
      if (draft && pathToNoteKey(draft.path) === pathToNoteKey(pending.path) && typeof draft.content === 'string') {
        writeStoredDeletedDraft({ ...pending, vaultPath: pending.vaultPath || vaultPathRef.current, content: draft.content });
      } else if (typeof pending.content === 'string') {
        writeStoredDeletedDraft(pending);
      }
    };
    window.addEventListener('beforeunload', persistDraft);
    window.addEventListener('pagehide', persistDraft);
    return () => {
      window.removeEventListener('beforeunload', persistDraft);
      window.removeEventListener('pagehide', persistDraft);
    };
  }, []);

  const commitNoteList = (next: NoteFile[]) => {
    const map = notesByPathRef.current;
    map.clear();
    const keys = new Set<string>();
    for (const note of next) {
      const key = pathToNoteKey(note.path);
      map.set(key, note);
      keys.add(key);
    }
    noteArrayKeysRef.current = keys;
    notesRef.current = next;
    setNotes(next);
  };

  /**
   * Publishes incremental changes already written into `notesByPathRef`
   * without cloning the whole map or every note object. Only changed note
   * references are replaced; unchanged rows keep their React identity.
   */
  const patchNotesFromMap = (
    changedKeys?: Iterable<string>,
    addedKeys?: Iterable<string>,
    removedKeys?: Iterable<string>,
  ) => {
    const removed = removedKeys ? new Set(removedKeys) : null;
    const changed = changedKeys ? new Set(changedKeys) : null;
    let next = notesRef.current;
    let dirty = false;
    if (removed && removed.size) {
      const filtered = next.filter((note) => !removed.has(pathToNoteKey(note.path)));
      if (filtered.length !== next.length) {
        next = filtered;
        dirty = true;
      }
      for (const key of removed) noteArrayKeysRef.current.delete(key);
    }
    if (addedKeys) {
      let appended: NoteFile[] | null = null;
      for (const key of addedKeys) {
        if (noteArrayKeysRef.current.has(key)) {
          changed?.add(key);
          continue;
        }
        const note = notesByPathRef.current.get(key);
        if (!note) continue;
        if (!appended) appended = next.slice();
        appended.push(note);
        noteArrayKeysRef.current.add(key);
        dirty = true;
      }
      if (appended) next = appended;
    }
    if (changed && changed.size) {
      let copy: NoteFile[] | null = null;
      for (let index = 0; index < next.length; index += 1) {
        const key = pathToNoteKey(next[index].path);
        if (!changed.has(key)) continue;
        const replacement = notesByPathRef.current.get(key);
        if (replacement && replacement !== next[index]) {
          if (!copy) copy = next.slice();
          copy[index] = replacement;
        }
      }
      if (copy) {
        next = copy;
        dirty = true;
      }
    }
    if (!dirty) return;
    notesRef.current = next;
    setNotes(next);
  };

  const cacheNoteMetadata = (note: NoteFile, syncArray = true) => {
    const key = pathToNoteKey(note.path);
    notesByPathRef.current.set(key, note);
    if (!syncArray || notesRef.current.length > 500) return;
    const index = notesRef.current.findIndex((n) => pathToNoteKey(n.path) === key);
    if (index < 0) return;
    const next = notesRef.current.slice();
    next[index] = note;
    notesRef.current = next;
    setNotes(next);
  };

  const mergeSnapshotNote = (entry: VaultTreeNoteEntry, existing?: NoteFile): NoteFile => {
    const base = snapshotNoteToNoteFile(entry);
    const prev = existing ?? notesByPathRef.current.get(pathToNoteKey(base.path));
    if (!prev) return base;
    let content = prev.content;
    if (typeof content === 'string') {
      const preserve =
        prev.updatedAt === base.updatedAt ||
        isUnsavedPath(prev.path) ||
        isUnsavedPath(base.path);
      if (!preserve) content = undefined;
    }
    if (
      prev.path === base.path &&
      prev.relativePath === base.relativePath &&
      prev.name === base.name &&
      prev.title === base.title &&
      prev.updatedAt === base.updatedAt &&
      prev.content === content
    ) {
      return prev;
    }
    const merged: NoteFile = { ...base };
    if (typeof content === 'string') merged.content = content;
    return merged;
  };

  const publishFolderEntries = () => {
    const entries = Array.from(folderEntriesRef.current.values());
    setFolderEntries(entries);
    const nextFolders = entries.map((entry) => entry.relativePath);
    const previousFolders = foldersRef.current;
    if (
      nextFolders.length !== previousFolders.length ||
      nextFolders.some((path, index) => path !== previousFolders[index])
    ) {
      foldersRef.current = nextFolders;
      setFolders(nextFolders);
    }
  };

  const commitFolderEntryMap = (map: Map<string, VaultTreeFolderEntry>) => {
    if (map !== folderEntriesRef.current) {
      folderEntriesRef.current.clear();
      for (const [key, value] of map) folderEntriesRef.current.set(key, value);
    }
    publishFolderEntries();
  };

  const applySnapshotFolderList = (list: readonly VaultTreeFolderEntry[]) => {
    const previous = folderEntriesRef.current;
    const nextMap = new Map<string, VaultTreeFolderEntry>();
    let changed = false;
    for (const raw of list ?? []) {
      if (!raw?.relativePath || isIgnoredVaultPath(raw.relativePath)) continue;
      const relativePath = normalizeVaultRelativePath(raw.relativePath);
      const directFolderCount = Math.max(0, Number(raw.directFolderCount) || 0);
      const directNoteCount = Math.max(0, Number(raw.directNoteCount) || 0);
      const directItemCount = Number.isFinite(raw.directItemCount)
        ? Math.max(0, Number(raw.directItemCount))
        : directFolderCount + directNoteCount;
      const parentRelativePath = normalizeVaultRelativePath(
        raw.parentRelativePath ?? parentRelativePathOf(relativePath),
      );
      const name = raw.name || baseNameOf(relativePath);
      const existing = previous.get(relativePath);
      if (
        existing &&
        existing.parentRelativePath === parentRelativePath &&
        existing.name === name &&
        existing.directFolderCount === directFolderCount &&
        existing.directNoteCount === directNoteCount &&
        existing.directItemCount === directItemCount
      ) {
        nextMap.set(relativePath, existing);
      } else {
        changed = true;
        nextMap.set(relativePath, {
          relativePath,
          parentRelativePath,
          name,
          directFolderCount,
          directNoteCount,
          directItemCount,
        });
      }
    }
    if (!changed) {
      if (previous.size !== nextMap.size) changed = true;
      else {
        for (const key of previous.keys()) {
          if (!nextMap.has(key)) {
            changed = true;
            break;
          }
        }
      }
    }
    if (!changed) return;
    previous.clear();
    for (const [key, value] of nextMap) previous.set(key, value);
    publishFolderEntries();
  };

  const ensureFolderEntry = (map: Map<string, VaultTreeFolderEntry>, rawPath: string): boolean => {
    const rel = normalizeVaultRelativePath(rawPath);
    if (!rel || isIgnoredVaultPath(rel) || map.has(rel)) return false;
    const parent = parentRelativePathOf(rel);
    if (parent) ensureFolderEntry(map, parent);
    map.set(rel, {
      relativePath: rel,
      parentRelativePath: parent,
      name: baseNameOf(rel),
      directFolderCount: 0,
      directNoteCount: 0,
      directItemCount: 0,
    });
    if (parent) {
      const parentEntry = map.get(parent);
      if (parentEntry) {
        const directFolderCount = parentEntry.directFolderCount + 1;
        map.set(parent, {
          ...parentEntry,
          directFolderCount,
          directItemCount: directFolderCount + parentEntry.directNoteCount,
        });
      }
    }
    return true;
  };

  const bumpFolderEntry = (
    map: Map<string, VaultTreeFolderEntry>,
    rawPath: string,
    kind: 'note' | 'folder',
    delta: number,
  ): boolean => {
    const rel = normalizeVaultRelativePath(rawPath);
    if (!rel || isIgnoredVaultPath(rel)) return false;
    const existing = map.get(rel);
    if (!existing && map.size === 0) return false;
    const entry = existing ?? {
      relativePath: rel,
      parentRelativePath: parentRelativePathOf(rel),
      name: baseNameOf(rel),
      directFolderCount: 0,
      directNoteCount: 0,
      directItemCount: 0,
    };
    const directFolderCount = Math.max(
      0,
      entry.directFolderCount + (kind === 'folder' ? delta : 0),
    );
    const directNoteCount = Math.max(
      0,
      entry.directNoteCount + (kind === 'note' ? delta : 0),
    );
    map.set(rel, {
      ...entry,
      directFolderCount,
      directNoteCount,
      directItemCount: directFolderCount + directNoteCount,
    });
    return true;
  };

  const bumpNoteParentCount = (
    map: Map<string, VaultTreeFolderEntry>,
    relativePath: string,
    delta: number,
  ): boolean => {
    const parent = parentRelativePathOf(relativePath);
    if (!parent) return false;
    return bumpFolderEntry(map, parent, 'note', delta);
  };

  const removeFolderEntryTree = (map: Map<string, VaultTreeFolderEntry>, rawPath: string): boolean => {
    const rel = normalizeVaultRelativePath(rawPath);
    if (!rel || !map.has(rel)) return false;
    const parent = parentRelativePathOf(rel);
    for (const key of Array.from(map.keys())) {
      if (key === rel || key.startsWith(`${rel}/`)) map.delete(key);
    }
    if (parent && map.has(parent)) {
      bumpFolderEntry(map, parent, 'folder', -1);
    }
    return true;
  };

  const remapFolderEntryTree = (
    map: Map<string, VaultTreeFolderEntry>,
    oldRaw: string,
    newRaw: string,
  ): boolean => {
    const oldRel = normalizeVaultRelativePath(oldRaw);
    const newRel = normalizeVaultRelativePath(newRaw);
    if (!oldRel || !newRel || oldRel === newRel || !map.has(oldRel) || map.has(newRel)) return false;
    const oldParent = parentRelativePathOf(oldRel);
    const newParent = parentRelativePathOf(newRel);
    const moved: Array<[string, VaultTreeFolderEntry]> = [];
    for (const [key, entry] of map) {
      if (key !== oldRel && !key.startsWith(`${oldRel}/`)) continue;
      const nextKey = key === oldRel ? newRel : `${newRel}${key.slice(oldRel.length)}`;
      moved.push([
        nextKey,
        {
          ...entry,
          relativePath: nextKey,
          parentRelativePath: parentRelativePathOf(nextKey),
          name: baseNameOf(nextKey),
        },
      ]);
    }
    for (const key of Array.from(map.keys())) {
      if (key === oldRel || key.startsWith(`${oldRel}/`)) map.delete(key);
    }
    for (const [nextKey, entry] of moved) map.set(nextKey, entry);
    if (oldParent && oldParent !== newParent && map.has(oldParent)) bumpFolderEntry(map, oldParent, 'folder', -1);
    if (newParent && oldParent !== newParent) {
      ensureFolderEntry(map, newParent);
      if (map.has(newParent)) bumpFolderEntry(map, newParent, 'folder', 1);
    }
    return true;
  };

  const remapLoadedNotePaths = (
    oldRelRaw: string,
    newRelRaw: string,
    nextTitle?: string,
  ): Map<string, NoteFile> => {
    const oldRel = normalizeVaultRelativePath(oldRelRaw);
    const newRel = normalizeVaultRelativePath(newRelRaw);
    const map = notesByPathRef.current;
    if (!oldRel || !newRel || oldRel === newRel) return map;
    const oldAbs = pathToNoteKey(absoluteVaultPath(oldRel));
    const newAbs = absoluteVaultPath(newRel);
    const oldPrefix = `${oldRel.toLowerCase()}/`;
    const newPrefix = `${newRel}/`;
    const updates: Array<[string, string, NoteFile]> = [];
    for (const [key, note] of map) {
      const rel = normalizeVaultRelativePath(note.relativePath || '');
      const relLower = rel.toLowerCase();
      let nextRelative = '';
      if (relLower === oldRel.toLowerCase()) nextRelative = newRel;
      else if (relLower.startsWith(oldPrefix)) nextRelative = `${newPrefix}${rel.slice(oldRel.length + 1)}`;
      else if (key === oldAbs) nextRelative = newRel;
      else if (key.startsWith(`${oldAbs}/`)) {
        nextRelative = `${newPrefix}${key.slice(oldAbs.length + 1)}`;
      }
      if (!nextRelative) continue;
      const nextPath = absoluteVaultPath(nextRelative);
      const nextNote: NoteFile = {
        ...note,
        path: nextPath,
        relativePath: nextRelative,
        name: baseNameOf(nextRelative),
        title: nextTitle ?? (nextRelative === newRel ? baseNameOf(newRel).replace(/\.md$/i, '') : note.title),
      };
      updates.push([key, pathToNoteKey(nextPath), nextNote]);
    }
    if (updates.length === 0) return map;
    for (const [oldKey] of updates) map.delete(oldKey);
    for (const [, newKey, nextNote] of updates) map.set(newKey, nextNote);
    const active = activeNoteRef.current;
    if (active) {
      const activeLower = pathToNoteKey(active.path);
      const activeRel = normalizeVaultRelativePath(active.relativePath || '').toLowerCase();
      if (activeLower === oldAbs || activeRel === oldRel.toLowerCase()) {
        const nextRelative = newRel;
        const nextActive: NoteFile = {
          ...active,
          path: absoluteVaultPath(nextRelative),
          relativePath: nextRelative,
          name: baseNameOf(nextRelative),
          title: nextTitle ?? baseNameOf(nextRelative).replace(/\.md$/i, ''),
        };
        activeNoteRef.current = nextActive;
        setActiveNote(nextActive);
      } else if (activeLower.startsWith(`${oldAbs}/`) || activeRel.startsWith(`${oldRel.toLowerCase()}/`)) {
        // Sliced from the real spelling: lower case would name the note anew.
        const suffix = activeRel.startsWith(`${oldRel.toLowerCase()}/`)
          ? normalizeVaultRelativePath(active.relativePath).slice(oldRel.length + 1)
          : active.path.replace(/\\/g, '/').slice(oldAbs.length + 1);
        const nextRelative = suffix ? `${newRel}/${suffix}` : newRel;
        const nextActive: NoteFile = {
          ...active,
          path: absoluteVaultPath(nextRelative),
          relativePath: nextRelative,
          name: baseNameOf(nextRelative),
          title: active.title,
        };
        activeNoteRef.current = nextActive;
        setActiveNote(nextActive);
      }
    }
    const nextList = Array.from(map.values());
    noteArrayKeysRef.current = new Set(map.keys());
    notesRef.current = nextList;
    setNotes(nextList);
    return map;
  };

  const updateFolderPageKeysAfterMove = (oldRelRaw: string, newRelRaw: string) => {
    const oldRel = normalizeVaultRelativePath(oldRelRaw);
    const newRel = normalizeVaultRelativePath(newRelRaw);
    if (!oldRel || !newRel || oldRel === newRel) return;
    const remapPrefix = (value: string) =>
      value === oldRel ? newRel : value.startsWith(`${oldRel}/`) ? `${newRel}${value.slice(oldRel.length)}` : value;
    const loaded = new Set(Array.from(folderLoadedRef.current, remapPrefix));
    folderLoadedRef.current = loaded;
    const remapMap = <T,>(source: Map<string, T>) => {
      const next = new Map<string, T>();
      for (const [key, value] of source) next.set(remapPrefix(key), value);
      return next;
    };
    folderNextCursorsRef.current = remapMap(folderNextCursorsRef.current);
    folderPagesLoadedRef.current = remapMap(folderPagesLoadedRef.current);
    folderSeenRef.current = remapMap(folderSeenRef.current);
    if (folderNextOffsetsRef.current.size) {
      const next = remapMap(folderNextOffsetsRef.current);
      folderNextOffsetsRef.current = next;
      setFolderNextOffsets(next);
    }
  };

  const VAULT_PAGE_SIZE = 2000;
  const MAX_LOADED_VAULT_NOTES = 20_000;

  const noteFolderLower = (note: NoteFile): string =>
    parentRelativePathOf(normalizeVaultRelativePath(note.relativePath || '')).toLowerCase();

  const isProtectedNote = (note: NoteFile): boolean => {
    const active = activeNoteRef.current;
    if (active && pathToNoteKey(active.path) === pathToNoteKey(note.path)) return true;
    return isUnsavedPath(note.path);
  };

  const setFolderOffsetsState = (next: Map<string, number | null>) => {
    folderNextOffsetsRef.current = next;
    setFolderNextOffsets(next);
  };

  const applySavedOrderToNotes = (vaultPath: string) => {
    const stored = readStoredVaultOrder(typeof localStorage !== 'undefined' ? localStorage : undefined, vaultPath);
    if (!stored.length || notesRef.current.length === 0) return;
    const ordered = applyStoredVaultOrder(notesRef.current, stored);
    if (
      ordered.length !== notesRef.current.length ||
      ordered.some((note, index) => note !== notesRef.current[index])
    ) {
      notesRef.current = ordered;
      setNotes(ordered);
    }
  };

  /**
   * Drops loaded folder pages that are far from the current view once the
   * number of loaded notes exceeds ~20k. The open note and any note with
   * unsaved edits are never dropped; the dropped folder reloads its first page
   * when it becomes visible again.
   */
  const trimLoadedNotePages = (protectFolder?: string) => {
    if (notesByPathRef.current.size <= MAX_LOADED_VAULT_NOTES) return;
    const vaultPath = vaultPathRef.current;
    const activeNote = activeNoteRef.current;
    const protectedFolderLower = protectFolder ? normalizeVaultRelativePath(protectFolder).toLowerCase() : '';
    const activeFolder = activeNote
      ? folderKeyForNote(vaultPath, activeNote.path).toLowerCase()
      : normalizeVaultRelativePath(selectedFolderRef.current).toLowerCase();
    const folderKeys = new Map<string, string[]>();
    for (const [key, note] of notesByPathRef.current) {
      const folder = noteFolderLower(note);
      let list = folderKeys.get(folder);
      if (!list) {
        list = [];
        folderKeys.set(folder, list);
      }
      list.push(key);
    }
    const distanceFromView = (folder: string): number => {
      if (!folder) return 4; // root notes stay reachable from the top of the tree
      const target = activeFolder ? activeFolder.split('/').filter(Boolean) : [];
      const parts = folder.split('/').filter(Boolean);
      let common = 0;
      while (common < target.length && common < parts.length && target[common] === parts[common]) common += 1;
      return (target.length - common) + (parts.length - common);
    };
    const loadedFolderKeys = Array.from(folderKeys.keys())
      .filter((folder) => folder !== '')
      .map((folder) => ({
        folder,
        lower: folder,
        distance: distanceFromView(folder),
        seen: folderSeenRef.current.get(folder) ?? 0,
      }))
      .filter((entry) => (folderKeys.get(entry.lower)?.length ?? 0) > 0)
      // Never unload a folder whose rows are currently in the viewport or the
      // folder whose page was just loaded, even if the total stays above cap.
      .filter((entry) => !visibleFoldersRef.current.has(entry.lower))
      .filter((entry) => !protectedFolderLower || entry.lower !== protectedFolderLower)
      .sort((a, b) => b.distance - a.distance || a.seen - b.seen);
    if (loadedFolderKeys.length === 0) return;
    const removedKeys = new Set<string>();
    let total = notesByPathRef.current.size;
    for (const entry of loadedFolderKeys) {
      if (total <= MAX_LOADED_VAULT_NOTES) break;
      let removedHere = 0;
      for (const key of folderKeys.get(entry.lower) ?? []) {
        const note = notesByPathRef.current.get(key);
        if (!note || isProtectedNote(note)) continue;
        notesByPathRef.current.delete(key);
        removedKeys.add(key);
        removedHere += 1;
        total -= 1;
      }
      if (removedHere === 0) continue;
      const matches = (value: string) => normalizeVaultRelativePath(value).toLowerCase() === entry.lower;
      for (const loaded of Array.from(folderLoadedRef.current)) {
        if (matches(loaded)) folderLoadedRef.current.delete(loaded);
      }
      for (const key of Array.from(folderNextOffsetsRef.current.keys())) {
        if (matches(key)) folderNextOffsetsRef.current.delete(key);
      }
      for (const key of Array.from(folderNextCursorsRef.current.keys())) {
        if (matches(key)) folderNextCursorsRef.current.delete(key);
      }
      for (const key of Array.from(folderPagesLoadedRef.current.keys())) {
        if (matches(key)) folderPagesLoadedRef.current.delete(key);
      }
      setFolderOffsetsState(new Map(folderNextOffsetsRef.current));
    }
    if (total > MAX_LOADED_VAULT_NOTES) {
      for (const [key, note] of Array.from(notesByPathRef.current)) {
        if (total <= MAX_LOADED_VAULT_NOTES) break;
        if (noteFolderLower(note) !== '' || isProtectedNote(note)) continue;
        notesByPathRef.current.delete(key);
        removedKeys.add(key);
        total -= 1;
      }
    }
    if (removedKeys.size) patchNotesFromMap(undefined, undefined, removedKeys);
  };

  /** Queues one folder page; only a few are ever read at the same time. */
  const loadFolderPage = (rawRelativePath: string, offset = 0) => {
    const rel = normalizeVaultRelativePath(rawRelativePath);
    folderPageQueue.request(rel, () => fetchFolderPage(rel, offset));
  };

  const fetchFolderPage = async (rel: string, offset: number): Promise<void> => {
    const vaultPath = vaultPathRef.current;
    const generation = vaultGenerationRef.current;
    const isStale = () =>
      generation !== vaultGenerationRef.current || !vaultPathsEqual(vaultPath, vaultPathRef.current);
    if (!vaultPath || folderLoadingRef.current.has(rel)) return;
    // Right after a switch the sidebar still shows the previous vault's rows.
    // Folders are only asked for once this vault's root page is in.
    if (!folderLoadedRef.current.has('')) return;
    // A later page is only wanted while the earlier ones are still loaded.
    if (folderLoadedRef.current.has(rel) !== offset > 0) return;
    folderSeenRef.current.set(rel.toLowerCase(), Date.now());
    folderLoadingRef.current.add(rel);
    setFolderLoading(new Set(folderLoadingRef.current));
    try {
      const cursor = offset > 0 ? (folderNextCursorsRef.current.get(rel) ?? null) : null;
      const snapshot = await tauriAPI.getVaultTreeSnapshot({
        vaultPath,
        parentRelativePath: rel,
        offset,
        limit: VAULT_PAGE_SIZE,
        cursor,
      });
      if (isStale()) return;
      flushPendingVaultDeltas();
      if (!snapshotIsValid(snapshot)) {
        folderLoadedRef.current.add(rel);
        return;
      }
      const addedKeys = new Set<string>();
      const changedKeys = new Set<string>();
      for (const entry of snapshot.notes ?? []) {
        if (!entry?.path) continue;
        const key = pathToNoteKey(absoluteVaultPath(entry.relativePath || entry.path, vaultPath));
        // Prefer entries keyed by the returned absolute path (normalized).
        const noteKey = pathToNoteKey(entry.path || absoluteVaultPath(entry.relativePath, vaultPath));
        const prev = notesByPathRef.current.get(noteKey) ?? notesByPathRef.current.get(key);
        const merged = mergeSnapshotNote(entry, prev);
        if (prev === merged) continue;
        notesByPathRef.current.set(noteKey, merged);
        if (prev) changedKeys.add(noteKey);
        else addedKeys.add(noteKey);
      }
      if (addedKeys.size || changedKeys.size) {
        patchNotesFromMap(changedKeys, addedKeys);
        applySavedOrderToNotes(vaultPath);
      }
      if (offset === 0) {
        folderLoadedRef.current.add(rel);
        folderPagesLoadedRef.current.set(rel, 1);
      } else {
        folderPagesLoadedRef.current.set(rel, Math.max(1, folderPagesLoadedRef.current.get(rel) ?? 1) + 1);
      }
      folderNextOffsetsRef.current.set(
        rel,
        snapshot.nextOffset ??
          (snapshot.nextCursor != null ? offset + (snapshot.notes?.length ?? VAULT_PAGE_SIZE) : null),
      );
      folderNextCursorsRef.current.set(rel, snapshot.nextCursor ?? null);
      setFolderOffsetsState(new Map(folderNextOffsetsRef.current));
      if (snapshot.folders?.length) {
        const foldersMap = folderEntriesRef.current;
        let foldersChanged = false;
        for (const entry of snapshot.folders) {
          if (ensureFolderEntry(foldersMap, entry.relativePath)) foldersChanged = true;
        }
        if (foldersChanged) publishFolderEntries();
      }
      trimLoadedNotePages(rel);
    } catch (error) {
      if (isStale()) return;
      console.error('Failed to load folder page:', error);
      appLogger.error(`Failed to load folder page: ${rel}`, error);
    } finally {
      if (generation === vaultGenerationRef.current) {
        folderLoadingRef.current.delete(rel);
        setFolderLoading(new Set(folderLoadingRef.current));
      }
    }
  };

  const handleExpandFolder = (relativePath: string) => {
    const rel = normalizeVaultRelativePath(relativePath);
    if (!rel) return;
    folderSeenRef.current.set(rel.toLowerCase(), Date.now());
    if (folderLoadedRef.current.has(rel)) return;
    loadFolderPage(rel, 0);
  };

  const handleLoadMoreFolderNotes = (relativePath: string, offset: number) => {
    loadFolderPage(relativePath, offset);
  };

  interface SourceChangeSet {
    folders: Set<string>;
    folderPrefixes: Set<string>;
    removedPaths: Set<string>;
    addedPaths: Set<string>;
    movedNotes: Array<{ oldRelativePath: string; newRelativePath: string }>;
    movedFolders: Array<{ oldRelativePath: string; newRelativePath: string }>;
    removedFolders: Set<string>;
    addedFolders: Set<string>;
  }

  const createSourceChangeSet = (): SourceChangeSet => ({
    folders: new Set(),
    folderPrefixes: new Set(),
    removedPaths: new Set(),
    addedPaths: new Set(),
    movedNotes: [],
    movedFolders: [],
    removedFolders: new Set(),
    addedFolders: new Set(),
  });

  const addSourceFolderChain = (change: SourceChangeSet, rawFolder: string) => {
    let folder = normalizeVaultRelativePath(rawFolder);
    while (folder) {
      change.folders.add(folder);
      folder = parentRelativePathOf(folder);
    }
  };

  const hasSourceChange = (change: SourceChangeSet): boolean =>
    change.folders.size > 0 ||
    change.folderPrefixes.size > 0 ||
    change.removedPaths.size > 0 ||
    change.addedPaths.size > 0 ||
    change.movedNotes.length > 0 ||
    change.movedFolders.length > 0 ||
    change.removedFolders.size > 0 ||
    change.addedFolders.size > 0;

  const emitSourceInvalidation = (change: SourceChangeSet | null, clearAll = false) => {
    if (!clearAll && (!change || !hasSourceChange(change))) return;
    const token = ++sourceInvalidationTokenRef.current;
    setSourceInvalidation({
      token,
      clearAll,
      folders: change ? Array.from(change.folders) : [],
      folderPrefixes: change ? Array.from(change.folderPrefixes) : [],
      removedPaths: change ? Array.from(change.removedPaths) : [],
      addedPaths: change ? Array.from(change.addedPaths) : [],
      movedNotes: change ? change.movedNotes : [],
      movedFolders: change ? change.movedFolders : [],
      removedFolders: change ? Array.from(change.removedFolders) : [],
      addedFolders: change ? Array.from(change.addedFolders) : [],
    });
  };

  const emitDeltaSourceInvalidation = (deltas: VaultTreeDelta[]) => {
    const change = createSourceChangeSet();
    for (const delta of deltas) {
      for (const entry of delta.addedNotes ?? []) {
        if (!entry) continue;
        const rel = normalizeVaultRelativePath(entry.relativePath || toVaultRelative(entry.path));
        if (!rel) continue;
        change.addedPaths.add(rel);
        addSourceFolderChain(change, parentRelativePathOf(rel));
      }
      for (const removedRaw of delta.removedPaths ?? []) {
        if (!removedRaw) continue;
        const rel = normalizeVaultRelativePath(toVaultRelative(removedRaw));
        change.removedPaths.add(rel);
        addSourceFolderChain(change, parentRelativePathOf(rel));
      }
      for (const move of delta.movedEntries ?? []) {
        if (!move?.oldRelativePath || !move?.newRelativePath) continue;
        const oldRel = normalizeVaultRelativePath(move.oldRelativePath);
        const newRel = normalizeVaultRelativePath(move.newRelativePath);
        if (!oldRel || !newRel || oldRel === newRel) continue;
        if (move.kind === 'folder') {
          change.movedFolders.push({ oldRelativePath: oldRel, newRelativePath: newRel });
          change.folderPrefixes.add(oldRel);
          change.folderPrefixes.add(newRel);
          addSourceFolderChain(change, oldRel);
          addSourceFolderChain(change, newRel);
        } else {
          change.movedNotes.push({ oldRelativePath: oldRel, newRelativePath: newRel });
          addSourceFolderChain(change, parentRelativePathOf(oldRel));
          addSourceFolderChain(change, parentRelativePathOf(newRel));
        }
      }
      for (const folderRaw of delta.addedFolders ?? []) {
        if (!folderRaw) continue;
        const rel = normalizeVaultRelativePath(folderRaw);
        if (!rel) continue;
        change.addedFolders.add(rel);
        addSourceFolderChain(change, rel);
      }
      for (const folderRaw of delta.removedFolders ?? []) {
        if (!folderRaw) continue;
        const rel = normalizeVaultRelativePath(folderRaw);
        if (!rel) continue;
        change.removedFolders.add(rel);
        change.folderPrefixes.add(rel);
        addSourceFolderChain(change, rel);
      }
    }
    emitSourceInvalidation(change);
  };

  interface VaultDeltaBatchState {
    changedKeys: Set<string>;
    addedKeys: Set<string>;
    removedKeys: Set<string>;
    foldersChanged: boolean;
    graphVersionChanged: boolean;
    graphVersion: number | null;
  }

  const applyVaultDeltaCore = (delta: VaultTreeDelta, batch: VaultDeltaBatchState) => {
    if (!delta || typeof delta !== 'object') return;
    const vaultPath = vaultPathRef.current;
    if (!vaultPath || !vaultPathsEqual(delta.vaultPath, vaultPath)) return;
    let graphVersionChanged = false;
    if (typeof delta.graphVersion === 'number' && Number.isFinite(delta.graphVersion)) {
      if (graphVersionRef.current !== delta.graphVersion) graphVersionChanged = true;
      graphVersionRef.current = delta.graphVersion;
      batch.graphVersion = delta.graphVersion;
      if (graphVersionChanged) batch.graphVersionChanged = true;
    }

    // Mutate the live maps in place; only changed entries get new references.
    const folderMap = folderEntriesRef.current;
    const noteMap = notesByPathRef.current;
    const changedKeys = batch.changedKeys;
    const addedKeys = batch.addedKeys;
    const removedKeys = batch.removedKeys;
    let foldersChanged = false;

    for (const removedRaw of delta.removedPaths ?? []) {
      if (!removedRaw) continue;
      const key = pathToNoteKey(removedRaw);
      const existing = noteMap.get(key);
      const rel = existing
        ? normalizeVaultRelativePath(existing.relativePath)
        : toVaultRelative(removedRaw, vaultPath);
      if (existing) {
        noteMap.delete(key);
        removedKeys.add(key);
      }
      if (bumpNoteParentCount(folderMap, rel, -1)) foldersChanged = true;
      const active = activeNoteRef.current;
      if (active && pathToNoteKey(active.path) === key) {
        const hasUnsaved = isUnsavedPath(active.path);
        if (hasUnsaved) {
          // Keep the editor open with its draft; mark the note as missing on
          // disk and offer Restore / Discard instead of silently closing it.
          const liveDraft = currentEditorDraft();
          const content =
            liveDraft && pathToNoteKey(liveDraft.path) === pathToNoteKey(active.path)
              ? liveDraft.content
              : typeof active.content === 'string'
                ? active.content
                : undefined;
          rememberDeletedDraft(
            { path: active.path, title: active.title, relativePath: active.relativePath },
            content,
          );
          if (typeof content === 'string' && active.content !== content) {
            const nextActive = { ...active, content };
            activeNoteRef.current = nextActive;
            setActiveNote(nextActive);
          }
        } else {
          activeNoteRef.current = null;
          setActiveNote(null);
        }
      }
    }

    for (const entry of delta.addedNotes ?? []) {
      if (!entry?.path) continue;
      const key = pathToNoteKey(entry.path);
      const prev = noteMap.get(key);
      const merged = mergeSnapshotNote(entry, prev);
      if (prev === merged) continue;
      noteMap.set(key, merged);
      if (prev) {
        changedKeys.add(key);
      } else {
        addedKeys.add(key);
        if (bumpNoteParentCount(folderMap, normalizeVaultRelativePath(entry.relativePath), 1)) {
          foldersChanged = true;
        }
      }
    }

    for (const move of delta.movedEntries ?? []) {
      if (!move?.oldRelativePath || !move?.newRelativePath) continue;
      const oldRel = normalizeVaultRelativePath(move.oldRelativePath);
      const newRel = normalizeVaultRelativePath(move.newRelativePath);
      if (oldRel === newRel) continue;
      if (move.kind === 'note') {
        const oldAbs = absoluteVaultPath(oldRel, vaultPath);
        const newAbs = absoluteVaultPath(newRel, vaultPath);
        if (noteMap.has(pathToNoteKey(newAbs)) && !noteMap.has(pathToNoteKey(oldAbs))) {
          // Already applied optimistically by a command handler.
          continue;
        }
        const existingKey = Array.from(noteMap.keys()).find((key) => {
          const note = noteMap.get(key);
          return (
            key === pathToNoteKey(oldAbs) ||
            normalizeVaultRelativePath(note?.relativePath ?? '').toLowerCase() === oldRel.toLowerCase()
          );
        });
        if (existingKey) {
          const note = noteMap.get(existingKey)!;
          noteMap.delete(existingKey);
          removedKeys.add(existingKey);
          const nextNote: NoteFile = {
            ...note,
            path: newAbs,
            relativePath: newRel,
            name: baseNameOf(newRel),
            title: baseNameOf(newRel).replace(/\.md$/i, ''),
          };
          const nextKey = pathToNoteKey(newAbs);
          noteMap.set(nextKey, nextNote);
          addedKeys.add(nextKey);
          const oldParent = parentRelativePathOf(oldRel);
          const newParent = parentRelativePathOf(newRel);
          if (oldParent !== newParent) {
            if (bumpFolderEntry(folderMap, oldParent, 'note', -1)) foldersChanged = true;
            if (bumpFolderEntry(folderMap, newParent, 'note', 1)) foldersChanged = true;
          }
          if (activeNoteRef.current && pathToNoteKey(activeNoteRef.current.path) === pathToNoteKey(note.path)) {
            activeNoteRef.current = nextNote;
            setActiveNote(nextNote);
          }
        } else if (!noteMap.has(pathToNoteKey(newAbs)) && folderMap.size > 0) {
          const oldParent = parentRelativePathOf(oldRel);
          const newParent = parentRelativePathOf(newRel);
          if (oldParent !== newParent) {
            if (bumpFolderEntry(folderMap, oldParent, 'note', -1)) foldersChanged = true;
            if (bumpFolderEntry(folderMap, newParent, 'note', 1)) foldersChanged = true;
          }
        }
      } else {
        const oldRelLower = oldRel.toLowerCase();
        const newRelLower = newRel.toLowerCase();
        const hasSnapshotFolders = folderMap.size > 0;
        const alreadyOptimistic = hasSnapshotFolders
          ? folderMap.has(newRel) && !folderMap.has(oldRel)
          : foldersRef.current.some((f) => normalizeVaultRelativePath(f).toLowerCase() === newRelLower) &&
            !foldersRef.current.some((f) => normalizeVaultRelativePath(f).toLowerCase() === oldRelLower);
        if (!alreadyOptimistic) {
          let movedFolder = false;
          if (hasSnapshotFolders) {
            if (remapFolderEntryTree(folderMap, oldRel, newRel)) {
              foldersChanged = true;
              movedFolder = true;
            }
          } else {
            let changed = false;
            const nextFolders = foldersRef.current.map((folder) => {
              const lower = normalizeVaultRelativePath(folder).toLowerCase();
              if (lower === oldRelLower) {
                changed = true;
                return newRel;
              }
              if (lower.startsWith(`${oldRelLower}/`)) {
                changed = true;
                return `${newRel}${folder.slice(oldRel.length)}`;
              }
              return folder;
            });
            if (changed) {
              foldersRef.current = nextFolders;
              setFolders(nextFolders);
            }
            movedFolder = true;
          }
          if (movedFolder) {
            // Remap loaded notes under the moved folder.
            const oldAbsLower = pathToNoteKey(absoluteVaultPath(oldRel, vaultPath));
            const updates: Array<[string, NoteFile]> = [];
            for (const [key, note] of noteMap) {
              const rel = normalizeVaultRelativePath(note.relativePath || '');
              const relLower = rel.toLowerCase();
              if (key === oldAbsLower || key.startsWith(`${oldAbsLower}/`) || relLower === oldRelLower || relLower.startsWith(`${oldRelLower}/`)) {
                const nextRel = relLower === oldRelLower
                  ? newRel
                  : relLower.startsWith(`${oldRelLower}/`)
                    ? `${newRel}/${rel.slice(oldRel.length + 1)}`
                    : `${newRel}${key.slice(oldAbsLower.length)}`;
                const nextPath = absoluteVaultPath(nextRel, vaultPath);
                updates.push([key, {
                  ...note,
                  path: nextPath,
                  relativePath: nextRel,
                  name: baseNameOf(nextRel),
                }]);
              }
            }
            if (updates.length) {
              for (const [oldKey] of updates) {
                noteMap.delete(oldKey);
                removedKeys.add(oldKey);
              }
              for (const [, nextNote] of updates) {
                const nextKey = pathToNoteKey(nextNote.path);
                noteMap.set(nextKey, nextNote);
                addedKeys.add(nextKey);
              }
              const active = activeNoteRef.current;
              if (active) {
                const activeLower = pathToNoteKey(active.path);
                const activeRelLower = normalizeVaultRelativePath(active.relativePath || '').toLowerCase();
                if (activeLower.startsWith(`${oldAbsLower}/`) || activeRelLower.startsWith(`${oldRelLower}/`)) {
                  // Sliced from the real spelling: lower case would name the note anew.
                  const suffix = activeRelLower.startsWith(`${oldRelLower}/`)
                    ? normalizeVaultRelativePath(active.relativePath).slice(oldRel.length + 1)
                    : active.path.replace(/\\/g, '/').slice(oldAbsLower.length + 1);
                  const nextRel = suffix ? `${newRel}/${suffix}` : newRel;
                  const nextActive: NoteFile = {
                    ...active,
                    path: absoluteVaultPath(nextRel, vaultPath),
                    relativePath: nextRel,
                    name: baseNameOf(nextRel),
                  };
                  activeNoteRef.current = nextActive;
                  setActiveNote(nextActive);
                }
              }
            }
          }
        }
      }
    }

    for (const folderRaw of delta.addedFolders ?? []) {
      if (!folderRaw) continue;
      if (folderMap.size > 0) {
        if (ensureFolderEntry(folderMap, folderRaw)) foldersChanged = true;
      } else {
        ensureFoldersList([folderRaw]);
      }
    }
    const removedFolders = [...(delta.removedFolders ?? [])].sort(
      (a, b) => vaultFolderDepth(a) - vaultFolderDepth(b),
    );
    for (const folderRaw of removedFolders) {
      if (!folderRaw) continue;
      if (folderMap.size > 0) {
        if (removeFolderEntryTree(folderMap, folderRaw)) foldersChanged = true;
      } else {
        const relLower = normalizeVaultRelativePath(folderRaw).toLowerCase();
        const nextFolders = foldersRef.current.filter((folder) => {
          const lower = normalizeVaultRelativePath(folder).toLowerCase();
          return lower !== relLower && !lower.startsWith(`${relLower}/`);
        });
        if (nextFolders.length !== foldersRef.current.length) {
          foldersRef.current = nextFolders;
          setFolders(nextFolders);
        }
      }
    }

    if (foldersChanged) batch.foldersChanged = true;
  };

  /** Everything still to be saved under `from` goes to `to`. */
  const redirectPending = (from: string, to: string) => {
    redirectSaves(from, to);
    const prefix = pathToNoteKey(from);
    for (const [key, entry] of [...retriesRef.current]) {
      if (key !== prefix && !key.startsWith(`${prefix}/`)) continue;
      window.clearTimeout(entry.timer);
      window.clearTimeout(entry.warning);
      retriesRef.current.delete(key);
      scheduleRetry(to + entry.path.slice(from.length), 0, entry.error);
    }
  };

  // A move failed and nothing said where each file is (a folder that ended up
  // in both places): look on disk, and follow the open note and unsaved text.
  const followUnmoved = async (failed: VaultRelocationProgress | undefined) => {
    if (!failed?.oldRelativePath || !failed.newRelativePath) return;
    if (!vaultPathsEqual(failed.vaultPath, vaultPathRef.current)) return;
    const from = absoluteVaultPath(failed.oldRelativePath);
    const to = absoluteVaultPath(failed.newRelativePath);
    const open = activeNoteRef.current;
    const paths = new Set(pendingPaths(to));
    const target = pathToNoteKey(to);
    if (open && (pathToNoteKey(open.path) === target || pathToNoteKey(open.path).startsWith(`${target}/`))) {
      paths.add(open.path);
    }
    for (const path of paths) {
      const back = from + path.slice(to.length);
      const release = holdSaves(path);
      try {
        await readDisk(back);
      } catch {
        release(path);
        continue;
      }
      redirectPending(path, back);
      release(back);
      if (activeNoteRef.current?.path !== path) continue;
      applyVaultDelta({
        vaultPath: vaultPathRef.current,
        kind: 'moved',
        movedEntries: [{ kind: 'note', oldRelativePath: toVaultRelative(path), newRelativePath: toVaultRelative(back) }],
      } as VaultTreeDelta);
      flushPendingVaultDeltas();
    }
  };

  // The open note was renamed or moved outside the app while it had unsaved
  // text: as after a rename in the app, the editor keeps the text and saves it
  // under the new name. Once per batch, so only the final name is written.
  const followRenamedDraft = (before: NoteFile | null) => {
    const after = activeNoteRef.current;
    if (!before || !after || after.path === before.path || !isUnsavedPath(before.path)) return;
    const draft = currentEditorDraft();
    if (draft && pathToNoteKey(draft.path) === pathToNoteKey(before.path)) {
      activeNoteRef.current = { ...after, content: draft.content };
      setActiveNote(activeNoteRef.current);
    }
    void relocateNote(before.path, after.path, async () => {}, true).catch(() => {});
  };

  const flushVaultDeltas = () => {
    const queued = vaultDeltaQueueRef.current;
    vaultDeltaQueueRef.current = [];
    if (!queued.length) return;
    const batch: VaultDeltaBatchState = {
      changedKeys: new Set(),
      addedKeys: new Set(),
      removedKeys: new Set(),
      foldersChanged: false,
      graphVersionChanged: false,
      graphVersion: null,
    };
    let maxRevision = lastDeltaRevisionRef.current;
    const processed: VaultTreeDelta[] = [];
    const activeBefore = activeNoteRef.current;
    for (const item of queued) {
      if (!item || typeof item !== 'object') continue;
      if (!vaultPathsEqual(item.vaultPath, vaultPathRef.current)) continue;
      if (typeof item.revision === 'number' && Number.isFinite(item.revision)) {
        if (item.revision <= maxRevision) continue;
        maxRevision = item.revision;
      }
      applyVaultDeltaCore(item, batch);
      processed.push(item);
    }
    lastDeltaRevisionRef.current = maxRevision;
    followRenamedDraft(activeBefore);
    if (batch.foldersChanged) publishFolderEntries();
    if (batch.changedKeys.size || batch.addedKeys.size || batch.removedKeys.size) {
      patchNotesFromMap(batch.changedKeys, batch.addedKeys, batch.removedKeys);
    }
    if (batch.addedKeys.size) trimLoadedNotePages();
    if (processed.length) emitDeltaSourceInvalidation(processed);
    if (batch.graphVersionChanged) {
      if (batch.graphVersion !== null) setGraphVersion(batch.graphVersion);
      loadedGraphVersionRef.current = null;
      loadGraph();
    }
  };

  /**
   * Apply queued deltas now. Snapshot readers call this before applying their
   * answer, so an older queued delta never lands on top of newer counts.
   */
  const flushPendingVaultDeltas = () => {
    cancelVaultDeltaFlush();
    flushVaultDeltas();
  };

  const enqueueVaultDelta = (delta: VaultTreeDelta) => {
    if (!delta || typeof delta !== 'object') return;
    vaultDeltaQueueRef.current.push(delta);
    if (vaultDeltaFlushRef.current !== null) return;
    vaultDeltaFlushRef.current = window.requestAnimationFrame(flushPendingVaultDeltas);
    // Animation frames stop while the window is minimised; never let the
    // queue wait for the window to come back.
    vaultDeltaTimerRef.current = window.setTimeout(flushPendingVaultDeltas, 250);
  };

  const applyVaultDelta = (delta: VaultTreeDelta) => {
    enqueueVaultDelta(delta);
  };

  // While a first index runs, a snapshot only counts the rows written so far,
  // so it must never make the vault look smaller.
  const applyVaultSize = (snapshot: VaultTreeSnapshot) => {
    const pending = snapshot.indexedFromCache === false;
    const total = pending ? Math.max(snapshot.totalNotes, totalVaultNotesRef.current) : snapshot.totalNotes;
    if (sizePendingRef.current && !pending) {
      setVaultIndexing((previous) =>
        previous.phase === 'error' ? previous : { active: false, phase: 'complete', processed: total, total, error: null },
      );
    }
    sizePendingRef.current = pending;
    massiveVaultRef.current = total > MASSIVE_VAULT_THRESHOLD;
    totalVaultNotesRef.current = total;
    setTotalVaultNotes(total);
  };

  const refreshVaultFromSnapshot = async (options: { fallbackToIndex?: boolean } = {}): Promise<boolean> => {
    const path = vaultPathRef.current;
    const generation = vaultGenerationRef.current;
    const isStale = () =>
      generation !== vaultGenerationRef.current || !vaultPathsEqual(path, vaultPathRef.current);
    if (!path) return false;
    try {
      const snapshot = await tauriAPI.getVaultTreeSnapshot({
        vaultPath: path,
        parentRelativePath: '',
        offset: 0,
        limit: VAULT_PAGE_SIZE,
        cursor: null,
      });
      if (isStale()) return false;
      flushPendingVaultDeltas();
      if (!snapshotIsValid(snapshot)) {
        if (options.fallbackToIndex) return false;
        return false;
      }
      snapshotFetchedAtRef.current = performance.now();
      applyVaultSize(snapshot);
      if (typeof snapshot.graphVersion === 'number') {
        if (graphVersionRef.current !== snapshot.graphVersion) {
          loadedGraphVersionRef.current = null;
        }
        graphVersionRef.current = snapshot.graphVersion;
        setGraphVersion(snapshot.graphVersion);
      }
      if (snapshot.indexedFromCache !== false) confirmGraphVault(path);
      applySnapshotFolderList(snapshot.folders);
      folderLoadedRef.current.add('');
      folderPagesLoadedRef.current.set('', 1);
      folderNextOffsetsRef.current.set(
        '',
        snapshot.nextOffset ?? (snapshot.nextCursor != null ? snapshot.notes?.length ?? VAULT_PAGE_SIZE : null),
      );
      folderNextCursorsRef.current.set('', snapshot.nextCursor ?? null);
      setFolderOffsetsState(new Map(folderNextOffsetsRef.current));

      // Reconcile only the vault-root page here; loaded child folder pages are
      // left untouched (deltas/resync update those).
      const changedKeys = new Set<string>();
      const addedKeys = new Set<string>();
      const removedKeys = new Set<string>();
      const fetchedRootKeys = new Set<string>();
      for (const entry of snapshot.notes ?? []) {
        if (!entry?.path) continue;
        const key = pathToNoteKey(entry.path);
        fetchedRootKeys.add(key);
        const prev = notesByPathRef.current.get(key);
        const merged = mergeSnapshotNote(entry, prev);
        if (prev === merged) continue;
        notesByPathRef.current.set(key, merged);
        if (prev) changedKeys.add(key); else addedKeys.add(key);
      }
      for (const [key, note] of Array.from(notesByPathRef.current)) {
        if (noteFolderLower(note) !== '' || fetchedRootKeys.has(key)) continue;
        if (isProtectedNote(note)) continue;
        notesByPathRef.current.delete(key);
        removedKeys.add(key);
      }
      if (changedKeys.size || addedKeys.size || removedKeys.size) {
        patchNotesFromMap(changedKeys, addedKeys, removedKeys);
        applySavedOrderToNotes(path);
      }
      trimLoadedNotePages();
      loadGraph();
      return true;
    } catch {
      return false;
    }
  };

  const vaultResyncTimerRef = useRef<number | null>(null);
  const vaultResyncRunningRef = useRef(false);
  const vaultResyncQueuedRef = useRef<VaultTreeResync | null>(null);

  /**
   * Re-reads only the folder pages already loaded in memory (using nextCursor
   * paging), preserving expansion state, scroll position, selection, the open
   * note and any unsaved text.
   */
  const resyncVaultPages = async (payload: VaultTreeResync) => {
    const vaultPath = vaultPathRef.current;
    const generation = vaultGenerationRef.current;
    const isStale = () =>
      generation !== vaultGenerationRef.current || !vaultPathsEqual(payload.vaultPath, vaultPathRef.current);
    if (!vaultPath || !vaultPathsEqual(payload.vaultPath, vaultPath)) return;
    // A resync invalidates every cached folder/source-path summary.
    emitSourceInvalidation(null, true);
    const targets = Array.from(folderLoadedRef.current).map((folder) => ({
      folder,
      pages: Math.max(1, folderPagesLoadedRef.current.get(folder) ?? 1),
    }));
    if (!targets.some((target) => target.folder === '')) targets.unshift({ folder: '', pages: 1 });
    let rootFirst: VaultTreeSnapshot | null = null;
    const fetched = new Map<
      string,
      { entries: VaultTreeNoteEntry[]; nextOffset: number | null; nextCursor: string | null; pages: number }
    >();
    for (const target of targets) {
      let offset = 0;
      let cursor: string | null = null;
      let nextOffset: number | null = null;
      let nextCursor: string | null = null;
      let pages = 0;
      let valid = false;
      const entries: VaultTreeNoteEntry[] = [];
      while (pages < target.pages) {
        const snapshot = await tauriAPI.getVaultTreeSnapshot({
          vaultPath,
          parentRelativePath: target.folder,
          offset,
          limit: VAULT_PAGE_SIZE,
          cursor,
        });
        if (isStale()) return;
        if (!snapshotIsValid(snapshot)) break;
        valid = true;
        if (target.folder === '' && pages === 0) rootFirst = snapshot;
        entries.push(...(snapshot.notes ?? []));
        nextCursor = snapshot.nextCursor ?? null;
        nextOffset =
          snapshot.nextOffset ??
          (nextCursor != null ? offset + (snapshot.notes?.length ?? VAULT_PAGE_SIZE) : null);
        pages += 1;
        if (pages >= target.pages || (nextCursor == null && nextOffset == null)) break;
        if (nextCursor != null) {
          cursor = nextCursor;
          offset = nextOffset ?? offset + VAULT_PAGE_SIZE;
        } else {
          cursor = null;
          offset = nextOffset ?? offset + VAULT_PAGE_SIZE;
        }
      }
      if (valid) {
        fetched.set(target.folder, { entries, nextOffset, nextCursor, pages: Math.max(1, pages) });
      }
    }

    if (isStale()) return;
    flushPendingVaultDeltas();
    if (rootFirst) {
      snapshotFetchedAtRef.current = performance.now();
      applyVaultSize(rootFirst);
      if (rootFirst.indexedFromCache !== false) confirmGraphVault(vaultPath);
      if (typeof rootFirst.graphVersion === 'number') {
        if (graphVersionRef.current !== rootFirst.graphVersion) loadedGraphVersionRef.current = null;
        graphVersionRef.current = rootFirst.graphVersion;
        setGraphVersion(rootFirst.graphVersion);
      }
      applySnapshotFolderList(rootFirst.folders);
    }

    const changedKeys = new Set<string>();
    const addedKeys = new Set<string>();
    const removedKeys = new Set<string>();
    for (const [folder, result] of fetched) {
      const folderLower = normalizeVaultRelativePath(folder).toLowerCase();
      const localFetched = new Set<string>();
      for (const entry of result.entries) {
        if (!entry?.path) continue;
        const key = pathToNoteKey(entry.path);
        localFetched.add(key);
        const prev = notesByPathRef.current.get(key);
        const merged = mergeSnapshotNote(entry, prev);
        if (prev === merged) continue;
        notesByPathRef.current.set(key, merged);
        if (prev) changedKeys.add(key);
        else addedKeys.add(key);
      }
      for (const [key, note] of Array.from(notesByPathRef.current)) {
        if (noteFolderLower(note) !== folderLower || localFetched.has(key)) continue;
        // Never drop the open note or unsaved drafts during a resync.
        if (isProtectedNote(note)) continue;
        notesByPathRef.current.delete(key);
        removedKeys.add(key);
      }
      folderLoadedRef.current.add(folder);
      folderPagesLoadedRef.current.set(folder, result.pages);
      folderNextOffsetsRef.current.set(folder, result.nextOffset);
      folderNextCursorsRef.current.set(folder, result.nextCursor);
    }
    if (changedKeys.size || addedKeys.size || removedKeys.size) {
      patchNotesFromMap(changedKeys, addedKeys, removedKeys);
      if (typeof vaultPathRef.current === 'string') applySavedOrderToNotes(vaultPathRef.current);
    }
    setFolderOffsetsState(new Map(folderNextOffsetsRef.current));
    trimLoadedNotePages();
    if (typeof payload.revision === 'number' && Number.isFinite(payload.revision)) {
      lastDeltaRevisionRef.current = Math.max(lastDeltaRevisionRef.current, payload.revision);
    }
    if (typeof payload.graphVersion === 'number' && Number.isFinite(payload.graphVersion)) {
      if (graphVersionRef.current !== payload.graphVersion) loadedGraphVersionRef.current = null;
      graphVersionRef.current = payload.graphVersion;
      setGraphVersion(payload.graphVersion);
    }
    loadGraph();
  };

  const flushVaultResync = async () => {
    if (vaultResyncRunningRef.current) return;
    const payload = vaultResyncQueuedRef.current;
    if (!payload) return;
    vaultResyncQueuedRef.current = null;
    vaultResyncRunningRef.current = true;
    try {
      await resyncVaultPages(payload);
    } catch (error) {
      console.error('Failed to resync vault pages:', error);
      appLogger.error('Failed to resync vault pages', error);
    } finally {
      vaultResyncRunningRef.current = false;
      if (vaultResyncQueuedRef.current && vaultResyncTimerRef.current === null) {
        vaultResyncTimerRef.current = window.setTimeout(() => {
          vaultResyncTimerRef.current = null;
          void flushVaultResync();
        }, 120);
      }
    }
  };

  const scheduleVaultResync = (payload: VaultTreeResync) => {
    if (!payload || !vaultPathsEqual(payload.vaultPath, vaultPathRef.current)) return;
    // Resync only re-reads current state, so its revision may trail delta
    // revisions; never drop it. Coalesce bursts into the latest payload.
    vaultResyncQueuedRef.current = payload;
    if (vaultResyncTimerRef.current !== null) return;
    vaultResyncTimerRef.current = window.setTimeout(() => {
      vaultResyncTimerRef.current = null;
      void flushVaultResync();
    }, 120);
  };

  const ensureFoldersList = (paths: string[]) => {
    const current = new Set(foldersRef.current);
    let changed = false;
    for (const raw of paths) {
      const rel = normalizeVaultRelativePath(raw);
      if (!rel || isIgnoredVaultPath(rel)) continue;
      const parts = rel.split('/').filter(Boolean);
      let acc = '';
      for (const part of parts) {
        acc = acc ? `${acc}/${part}` : part;
        if (!current.has(acc)) {
          current.add(acc);
          changed = true;
        }
      }
    }
    if (changed) {
      const next = Array.from(current).sort((a, b) => a.localeCompare(b));
      foldersRef.current = next;
      setFolders(next);
    }
  };

  const addLocalNoteEntry = (note: NoteFile): NoteFile => {
    const rel = normalizeVaultRelativePath(note.relativePath || note.path);
    const normalized: NoteFile = { ...note, relativePath: rel, name: baseNameOf(rel) || note.name };
    const key = pathToNoteKey(normalized.path);
    const prev = notesByPathRef.current.get(key);
    notesByPathRef.current.set(key, normalized);
    const current = notesRef.current;
    if (prev) {
      const index = current.findIndex((entry) => pathToNoteKey(entry.path) === key);
      if (index >= 0) {
        const next = current.slice();
        next[index] = normalized;
        notesRef.current = next;
        setNotes(next);
      } else {
        patchNotesFromMap(new Set([key]));
      }
    } else {
      const vaultPath = vaultPathRef.current;
      const folderPath = parentRelativePathOf(rel);
      const newFolder = folderPath.toLowerCase();
      const storedOrder = readStoredVaultOrder(typeof localStorage !== 'undefined' ? localStorage : undefined, vaultPath);
      const storedIndex = new Map<string, number>();
      storedOrder.forEach((storedPath, index) => {
        storedIndex.set(vaultRelativePathForOrder(vaultPath, storedPath).toLowerCase(), index);
      });
      const orderKey = (path: string) => vaultRelativePathForOrder(vaultPath, path).toLowerCase();
      const folderOf = (candidate: NoteFile) =>
        parentRelativePathOf(normalizeVaultRelativePath(candidate.relativePath || candidate.path)).toLowerCase();
      const compareFolderNotes = (a: NoteFile, b: NoteFile): number => {
        const rankA = storedIndex.get(orderKey(a.path));
        const rankB = storedIndex.get(orderKey(b.path));
        if (rankA !== undefined || rankB !== undefined) {
          if (rankA === undefined) return 1;
          if (rankB === undefined) return -1;
          return rankA - rankB;
        }
        return a.title.localeCompare(b.title) || a.path.localeCompare(b.path);
      };
      // Insert relative to the same folder's loaded notes (the array is a
      // sequence of folder pages, not globally title-sorted) and respect any
      // saved custom order for that folder.
      let insertIndex = -1;
      let lastSameFolderIndex = -1;
      for (let index = 0; index < current.length; index += 1) {
        const candidate = current[index];
        if (folderOf(candidate) !== newFolder) continue;
        lastSameFolderIndex = index;
        if (compareFolderNotes(normalized, candidate) < 0) {
          insertIndex = index;
          break;
        }
      }
      if (insertIndex < 0) insertIndex = lastSameFolderIndex >= 0 ? lastSameFolderIndex + 1 : current.length;
      const next = current.slice();
      next.splice(insertIndex, 0, normalized);
      notesRef.current = next;
      noteArrayKeysRef.current.add(key);
      setNotes(next);
      const change = createSourceChangeSet();
      change.addedPaths.add(rel);
      addSourceFolderChain(change, folderPath);
      emitSourceInvalidation(change);
      if (folderPath) {
        if (folderEntriesRef.current.size > 0) {
          const folderMap = folderEntriesRef.current;
          ensureFolderEntry(folderMap, folderPath);
          bumpFolderEntry(folderMap, folderPath, 'note', 1);
          publishFolderEntries();
        } else {
          ensureFoldersList([folderPath]);
        }
      }
    }
    return normalized;
  };

  const removeLocalNoteEntry = (pathOrRelative: string): NoteFile | null => {
    const raw = String(pathOrRelative ?? '');
    const key = pathToNoteKey(raw);
    let note = notesByPathRef.current.get(key) ?? null;
    if (!note) {
      const relLower = toVaultRelative(raw).toLowerCase();
      for (const [candidateKey, candidate] of notesByPathRef.current) {
        if (normalizeVaultRelativePath(candidate.relativePath).toLowerCase() === relLower) {
          note = candidate;
          break;
        }
      }
    }
    if (!note) return null;
    const noteKey = pathToNoteKey(note.path);
    notesByPathRef.current.delete(noteKey);
    patchNotesFromMap(undefined, undefined, new Set([noteKey]));
    if (folderEntriesRef.current.size > 0) {
      if (bumpNoteParentCount(folderEntriesRef.current, normalizeVaultRelativePath(note.relativePath), -1)) {
        publishFolderEntries();
      }
    }
    const rel = normalizeVaultRelativePath(note.relativePath || note.path);
    const change = createSourceChangeSet();
    change.removedPaths.add(rel);
    addSourceFolderChain(change, parentRelativePathOf(rel));
    emitSourceInvalidation(change);
    return note;
  };

  const addLocalFolderEntry = (rawRelativePath: string): string => {
    const rel = normalizeVaultRelativePath(rawRelativePath);
    if (!rel || isIgnoredVaultPath(rel)) return '';
    if (folderEntriesRef.current.size > 0) {
      if (ensureFolderEntry(folderEntriesRef.current, rel)) publishFolderEntries();
    } else {
      ensureFoldersList([rel]);
    }
    const change = createSourceChangeSet();
    change.addedFolders.add(rel);
    addSourceFolderChain(change, rel);
    emitSourceInvalidation(change);
    return rel;
  };

  const removeLocalFolderEntry = (rawRelativePath: string): void => {
    const rel = normalizeVaultRelativePath(rawRelativePath);
    if (!rel) return;
    const relLower = rel.toLowerCase();
    const prefix = `${relLower}/`;
    const removedKeys = new Set<string>();
    for (const note of notesRef.current) {
      const noteRel = normalizeVaultRelativePath(note.relativePath).toLowerCase();
      if (noteRel === relLower || noteRel.startsWith(prefix)) {
        removedKeys.add(pathToNoteKey(note.path));
      }
    }
    if (removedKeys.size > 0) {
      for (const key of removedKeys) notesByPathRef.current.delete(key);
      patchNotesFromMap(undefined, undefined, removedKeys);
      if (activeNoteRef.current && removedKeys.has(pathToNoteKey(activeNoteRef.current.path))) {
        // Deleted: what still waits for its autosave must not write it back.
        discardEditorDraft(activeNoteRef.current.path);
        activeNoteRef.current = null;
        setActiveNote(null);
      }
    }
    if (folderEntriesRef.current.size > 0) {
      if (removeFolderEntryTree(folderEntriesRef.current, rel)) publishFolderEntries();
    } else {
      const nextFolders = foldersRef.current.filter((folder) => {
        const lower = folder.toLowerCase();
        return lower !== relLower && !lower.startsWith(prefix);
      });
      foldersRef.current = nextFolders;
      setFolders(nextFolders);
    }
    const matchesRemoved = (folder: string) => {
      const lower = folder.toLowerCase();
      return lower === relLower || lower.startsWith(prefix);
    };
    for (const loaded of Array.from(folderLoadedRef.current)) {
      if (matchesRemoved(loaded)) folderLoadedRef.current.delete(loaded);
    }
    for (const key of Array.from(folderNextOffsetsRef.current.keys())) {
      if (matchesRemoved(key)) folderNextOffsetsRef.current.delete(key);
    }
    for (const key of Array.from(folderNextCursorsRef.current.keys())) {
      if (matchesRemoved(key)) folderNextCursorsRef.current.delete(key);
    }
    for (const key of Array.from(folderPagesLoadedRef.current.keys())) {
      if (matchesRemoved(key)) folderPagesLoadedRef.current.delete(key);
    }
    if (folderNextOffsetsRef.current.size !== folderNextOffsets.size) {
      setFolderOffsetsState(new Map(folderNextOffsetsRef.current));
    }
    const change = createSourceChangeSet();
    change.removedFolders.add(rel);
    change.folderPrefixes.add(rel);
    addSourceFolderChain(change, rel);
    emitSourceInvalidation(change);
  };

  const applyLocalNoteRelocation = (
    oldPath: string,
    newRelativePath: string,
    newTitle?: string,
  ): NoteFile | null => {
    const newRel = normalizeVaultRelativePath(newRelativePath);
    const newPath = absoluteVaultPath(newRel);
    const map = notesByPathRef.current;
    let oldKey = pathToNoteKey(oldPath);
    let existing = map.get(oldKey);
    if (!existing) {
      const oldRelLower = normalizeVaultRelativePath(toVaultRelative(oldPath)).toLowerCase();
      for (const [key, note] of map) {
        if (normalizeVaultRelativePath(note.relativePath).toLowerCase() === oldRelLower) {
          existing = note;
          oldKey = key;
          break;
        }
      }
    }
    if (!existing) return null;
    const oldRel = normalizeVaultRelativePath(existing.relativePath);
    map.delete(oldKey);
    const title = newTitle ?? baseNameOf(newRel).replace(/\.md$/i, '');
    const nextNote: NoteFile = {
      ...existing,
      path: newPath,
      relativePath: newRel,
      name: baseNameOf(newRel),
      title,
    };
    const nextKey = pathToNoteKey(newPath);
    map.set(nextKey, nextNote);
    patchNotesFromMap(undefined, new Set([nextKey]), new Set([oldKey]));
    const oldParent = parentRelativePathOf(oldRel).toLowerCase();
    const newParent = parentRelativePathOf(newRel).toLowerCase();
    if (folderEntriesRef.current.size > 0 && oldParent !== newParent) {
      const folderMap = folderEntriesRef.current;
      if (oldParent) bumpFolderEntry(folderMap, oldParent, 'note', -1);
      if (newParent) {
        ensureFolderEntry(folderMap, newParent);
        bumpFolderEntry(folderMap, newParent, 'note', 1);
      }
      publishFolderEntries();
    }
    if (activeNoteRef.current && pathToNoteKey(activeNoteRef.current.path) === oldKey) {
      const nextActive: NoteFile = {
        ...activeNoteRef.current,
        path: newPath,
        relativePath: newRel,
        name: baseNameOf(newRel),
        title,
      };
      activeNoteRef.current = nextActive;
      setActiveNote(nextActive);
    }
    const change = createSourceChangeSet();
    if (oldRel !== newRel) {
      change.movedNotes.push({ oldRelativePath: oldRel, newRelativePath: newRel });
      addSourceFolderChain(change, parentRelativePathOf(oldRel));
      addSourceFolderChain(change, parentRelativePathOf(newRel));
      emitSourceInvalidation(change);
    }
    return nextNote;
  };

  const applyLocalFolderRelocation = (oldRelativePath: string, newRelativePath: string): boolean => {
    const oldRel = normalizeVaultRelativePath(oldRelativePath);
    const newRel = normalizeVaultRelativePath(newRelativePath);
    if (!oldRel || !newRel || oldRel === newRel) return false;
    if (folderEntriesRef.current.size > 0) {
      const folderMap = folderEntriesRef.current;
      if (!remapFolderEntryTree(folderMap, oldRel, newRel)) return false;
      publishFolderEntries();
    } else {
      const oldLower = oldRel.toLowerCase();
      const next = foldersRef.current.map((folder) => {
        const lower = folder.toLowerCase();
        if (lower === oldLower) return newRel;
        if (lower.startsWith(`${oldLower}/`)) return `${newRel}${folder.slice(oldRel.length)}`;
        return folder;
      });
      foldersRef.current = next;
      setFolders(next);
    }
    remapLoadedNotePaths(oldRel, newRel);
    updateFolderPageKeysAfterMove(oldRel, newRel);
    const change = createSourceChangeSet();
    change.movedFolders.push({ oldRelativePath: oldRel, newRelativePath: newRel });
    change.folderPrefixes.add(oldRel);
    change.folderPrefixes.add(newRel);
    addSourceFolderChain(change, oldRel);
    addSourceFolderChain(change, newRel);
    emitSourceInvalidation(change);
    return true;
  };

  const handleContentSynced = useCallback((filePath: string, content: string) => {
    const key = pathToNoteKey(filePath);
    const cached = notesByPathRef.current.get(key);
    if (cached) {
      const updated = { ...cached, content };
      notesByPathRef.current.set(key, updated);
      if (notesRef.current.length <= 500) {
        const idx = notesRef.current.findIndex((n) => pathToNoteKey(n.path) === key);
        if (idx >= 0) {
          const next = notesRef.current.slice();
          next[idx] = updated;
          notesRef.current = next;
          setNotes(next);
        }
      }
    }
    setActiveNote((prev) => (prev && pathToNoteKey(prev.path) === key ? { ...prev, content } : prev));
  }, []);

  // 2. Streaming index progress/batches so a large vault shows notes and a
  // real progress state while indexing instead of the empty-vault message.
  useEffect(() => {
    if (!settings.vaultPath) return;
    let disposed = false;
    let offProgress: (() => void) | undefined;
    let offBatch: (() => void) | undefined;
    const currentVault = settings.vaultPath;
    const matchesVault = (value: string | null | undefined) =>
      !!value && (value === currentVault || vaultPathsEqual(value, currentVault));
    const scheduleFlush = () => {
      if (streamFlushTimerRef.current !== null) return;
      streamFlushTimerRef.current = window.setTimeout(() => {
        streamFlushTimerRef.current = null;
        if (disposed) return;
        const map = streamNotesRef.current;
        if (!map) return;
        const changedKeys = new Set<string>();
        const addedKeys = new Set<string>();
        for (const [pathKey, note] of map) {
          const key = pathToNoteKey(note.path || pathKey);
          const prev = notesByPathRef.current.get(key);
          if (prev === note) continue;
          notesByPathRef.current.set(key, note);
          if (prev) changedKeys.add(key); else addedKeys.add(key);
        }
        if (changedKeys.size || addedKeys.size) patchNotesFromMap(changedKeys, addedKeys);
      }, 250);
    };
    listen<VaultIndexProgressPayload>('vault-index-progress', ({ payload }) => {
      if (disposed || !payload || !matchesVault(payload.vaultPath)) return;
      const total = Number(payload.total) || 0;
      if (total > MASSIVE_VAULT_THRESHOLD) {
        massiveVaultRef.current = true;
        if (total > totalVaultNotesRef.current) {
          totalVaultNotesRef.current = total;
          setTotalVaultNotes(total);
        }
      }
      if (Array.isArray(payload.folders) && !massiveVaultRef.current) {
        const listed = payload.folders;
        setFolders(previous => previous.length === listed.length && listed.every((folder, i) => folder === previous[i]) ? previous : listed);
      }
      if (payload.phase === 'error') {
        setVaultIndexing({
          active: false,
          phase: 'error',
          processed: 0,
          total: 0,
          error: payload.error || 'The vault could not be indexed.',
        });
        return;
      }
      if (payload.phase === 'complete') {
        // A first index ends when its size arrives with the re-read that follows.
        if (sizePendingRef.current) return;
        setVaultIndexing(previous => ({
          ...previous,
          active: false,
          phase: 'complete',
          processed: Number(payload.processed) || 0,
          total,
          error: null,
        }));
        return;
      }
      setVaultIndexing({
        active: true,
        phase: payload.phase || 'indexing',
        processed: Number(payload.processed) || 0,
        total,
        error: null,
      });
    }).then(off => {
      if (disposed) off();
      else offProgress = off;
    }).catch(() => {});
    listen<VaultIndexBatchPayload>('vault-index-batch', ({ payload }) => {
      if (disposed || !payload || !matchesVault(payload.vaultPath) || !Array.isArray(payload.files)) return;
      // Large vaults stay paged: loading streamed batches would pull every
      // note into JS memory. They update through snapshot pages + deltas.
      if (
        massiveVaultRef.current ||
        (Number(payload.total) || 0) > MASSIVE_VAULT_THRESHOLD ||
        totalVaultNotesRef.current > MASSIVE_VAULT_THRESHOLD
      ) {
        return;
      }
      let map = streamNotesRef.current;
      if (!map) {
        map = new Map(notesRef.current.map(note => [note.path, note]));
        streamNotesRef.current = map;
      }
      for (const incoming of payload.files) {
        const previous = map.get(incoming.path);
        map.set(
          incoming.path,
          previous && typeof previous.content === 'string' && previous.updatedAt === incoming.updatedAt
            ? { ...incoming, content: previous.content }
            : incoming,
        );
      }
      scheduleFlush();
    }).then(off => {
      if (disposed) off();
      else offBatch = off;
    }).catch(() => {});
    return () => {
      disposed = true;
      offProgress?.();
      offBatch?.();
      if (streamFlushTimerRef.current !== null) {
        window.clearTimeout(streamFlushTimerRef.current);
        streamFlushTimerRef.current = null;
      }
      streamNotesRef.current = null;
    };
  }, [settings.vaultPath]);

  // 3. Fetch files from designated Notes Directory when vaultPath or settings change
  // `rescan` is the user's Refresh: check the files even of a very large vault.
  const fetchNotes = async (customPath?: string, options: { preferIndexVault?: boolean; rescan?: boolean } = {}) => {
    const path = customPath !== undefined ? customPath : settings.vaultPath;
    const generation = vaultGenerationRef.current;
    const isStale = () =>
      generation !== vaultGenerationRef.current ||
      (!!path && !vaultPathsEqual(path, vaultPathRef.current));
    if (!path) {
      notesByPathRef.current.clear();
      noteArrayKeysRef.current.clear();
      notesRef.current = [];
      setNotes([]);
      setFolders([]);
      folderEntriesRef.current.clear();
      setFolderEntries([]);
      setVaultIndexing({ active: false, phase: 'idle', processed: 0, total: 0, error: null });
      confirmGraphVault('');
      vaultReadyRef.current = true;
      setVaultReady(true);
      markBootReady();
      if (watcherStartedRef.current !== null) {
        try {
          await linkerService.stopWatchingVault();
        } catch (err) {
          console.error('Failed to stop vault watcher:', err);
        }
        watcherStartedRef.current = null;
      }
      return;
    }
    
    streamNotesRef.current = null;
    if (streamFlushTimerRef.current !== null) {
      window.clearTimeout(streamFlushTimerRef.current);
      streamFlushTimerRef.current = null;
    }
    setVaultIndexing({ active: true, phase: 'scanning', processed: 0, total: 0, error: null });
    try {
      if (lastDeltaVaultRef.current !== path) {
        lastDeltaVaultRef.current = path;
        lastDeltaRevisionRef.current = 0;
      }
      const isNewVault = lastLoadedVaultRef.current !== path;
      if (isNewVault) {
        const previous = lastLoadedVaultRef.current;
        const open = activeNoteRef.current;
        const deleted = deletedActiveNoteRef.current;
        // Close the old vault's note now: its text can only be written while the
        // backend still has that vault open.
        if (previous && !vaultPathsEqual(previous, path) && open && pathToNoteKey(deleted?.path ?? '') !== pathToNoteKey(open.path)) {
          window.dispatchEvent(new Event('prism-editor-flush'));
          activeNoteRef.current = null;
          setActiveNote(null);
          setScrollRequest(null);
        }
        lastLoadedVaultRef.current = path;
        notesByPathRef.current.clear();
        noteArrayKeysRef.current.clear();
        notesRef.current = [];
        setNotes([]);
        folderEntriesRef.current.clear();
        setFolderEntries([]);
        foldersRef.current = [];
        setFolders([]);
        folderLoadedRef.current.clear();
        folderPagesLoadedRef.current.clear();
        folderNextCursorsRef.current.clear();
        folderNextOffsetsRef.current = new Map();
        setFolderNextOffsets(new Map());
        folderSeenRef.current.clear();
        setTotalVaultNotes(0);
        totalVaultNotesRef.current = 0;
        massiveVaultRef.current = false;
        sizePendingRef.current = false;
        // Drop the previous vault's graph until this one is activated.
        confirmGraphVault(null);
        setListedVaultPath(null);
        loadedGraphVersionRef.current = null;
        setGraphData((prev) => (prev.nodes.length || prev.links.length ? { nodes: [], links: [] } : prev));
      }
      let usedSnapshot = false;
      // Persists the canonical spelling of a legacy/mapped/symlinked selection,
      // so every later command and event uses the identity of the index.
      const saveCanonicalVaultPath = (resolvedVaultPath: string) => {
        const migrated = { ...settings, vaultPath: resolvedVaultPath };
        setSettings(migrated);
        void tauriAPI.saveRuntimeConfig(migrated).catch((e) => {
          console.error('Failed to persist canonical vault path:', e);
          appLogger.error('Failed to persist canonical vault path', e);
        });
      };
      // Activate the vault; this reads no notes. `null` means a backend without
      // the command (browser mocks). Any other failure is shown as it is.
      // Saves of the vault that is open now go first: the backend refuses them after.
      await settleSaves();
      if (isStale()) return;
      openSequenceRef.current = Math.max(Date.now(), openSequenceRef.current + 1);
      let opened: OpenedVault | null = null;
      try {
        opened = await tauriAPI.openVault(path, openSequenceRef.current);
      } catch (err) {
        // A newer call opens the vault and finishes the load.
        if (isStale() || String(err).includes('SUPERSEDED')) return;
        if (!/unknown command|command \S+ not found/i.test(String(err))) throw err;
      }
      if (isStale()) return;
      if (opened?.vaultPath && opened.vaultPath !== path) {
        // The settings change runs this again with the canonical path.
        saveCanonicalVaultPath(opened.vaultPath);
        return;
      }
      vaultGate.open(path);
      // The paged SQLite tree snapshot: folder summaries and one page of notes.
      let snapshot: VaultTreeSnapshot | null = null;
      try {
        const candidate = await tauriAPI.getVaultTreeSnapshot({
          vaultPath: path,
          parentRelativePath: '',
          offset: 0,
          limit: VAULT_PAGE_SIZE,
          cursor: null,
          rescan: options.rescan,
        });
        if (isStale()) return;
        flushPendingVaultDeltas();
        if (snapshotIsValid(candidate)) snapshot = candidate;
        else if (opened) throw new Error('The vault tree could not be read.');
      } catch (err) {
        if (isStale()) return;
        // Only a backend without these commands falls back to index_vault.
        if (opened) throw err;
      }
      if (isStale()) return;
      const currentActive = activeNoteRef.current;
      let finalNotes: NoteFile[] = [];
      // The full list is only for backends without a snapshot and for watcher
      // refreshes of a vault known to be small.
      const preferSnapshot =
        !!snapshot &&
        !(
          options.preferIndexVault === true &&
          snapshot.indexedFromCache !== false &&
          snapshot.totalNotes <= MASSIVE_VAULT_THRESHOLD
        );
      let indexed: IndexedVault | null = null;
      if (!preferSnapshot) {
        indexed = await tauriAPI.indexVault(path);
        if (isStale()) return;
        if (indexed.truncated) {
          if (!snapshot) throw new Error('This vault is too large to load as one list.');
          snapshot = { ...snapshot, totalNotes: indexed.totalNotes ?? snapshot.totalNotes };
          indexed = null;
        }
      }

      if (snapshot && !indexed) {
        usedSnapshot = true;
        snapshotFetchedAtRef.current = performance.now();
        applyVaultSize(snapshot);
        if (typeof snapshot.graphVersion === 'number') {
          if (graphVersionRef.current !== snapshot.graphVersion) loadedGraphVersionRef.current = null;
          graphVersionRef.current = snapshot.graphVersion;
          setGraphVersion(snapshot.graphVersion);
        }
        applySnapshotFolderList(snapshot.folders);
        folderLoadedRef.current.add('');
        folderPagesLoadedRef.current.set('', 1);
        folderNextOffsetsRef.current.set(
          '',
          snapshot.nextOffset ?? (snapshot.nextCursor != null ? snapshot.notes?.length ?? VAULT_PAGE_SIZE : null),
        );
        folderNextCursorsRef.current.set('', snapshot.nextCursor ?? null);
        setFolderOffsetsState(new Map(folderNextOffsetsRef.current));
        const changedKeys = new Set<string>();
        const addedKeys = new Set<string>();
        const removedKeys = new Set<string>();
        const fetchedRootKeys = new Set<string>();
        for (const entry of snapshot.notes ?? []) {
          if (!entry?.path) continue;
          const key = pathToNoteKey(entry.path);
          fetchedRootKeys.add(key);
          const prev = notesByPathRef.current.get(key);
          const merged = mergeSnapshotNote(entry, prev);
          if (prev === merged) continue;
          notesByPathRef.current.set(key, merged);
          if (prev) changedKeys.add(key); else addedKeys.add(key);
        }
        for (const [key, note] of Array.from(notesByPathRef.current)) {
          if (noteFolderLower(note) !== '' || fetchedRootKeys.has(key)) continue;
          if (isProtectedNote(note)) continue;
          notesByPathRef.current.delete(key);
          removedKeys.add(key);
        }
        if (changedKeys.size || addedKeys.size || removedKeys.size) {
          patchNotesFromMap(changedKeys, addedKeys, removedKeys);
        }
        trimLoadedNotePages();
        const savedOrder = readStoredVaultOrder(typeof localStorage !== 'undefined' ? localStorage : undefined, path);
        if (savedOrder.length && notesRef.current.length) {
          const ordered = applyStoredVaultOrder(notesRef.current, savedOrder);
          notesRef.current = ordered;
          setNotes(ordered);
        }
        finalNotes = notesRef.current;
        if (snapshot.indexedFromCache !== false) confirmGraphVault(path);
        appLogger.info(`Vault snapshot: ${snapshot.totalNotes} notes (${path})`);
      } else if (indexed) {
        massiveVaultRef.current = false;
        sizePendingRef.current = false;
        // Lightweight metadata (no contents); note contents are lazy-loaded.
        const { files, folders: vaultFolders, vaultPath: resolvedVaultPath } = indexed;
        if (resolvedVaultPath && resolvedVaultPath !== settings.vaultPath) {
          saveCanonicalVaultPath(resolvedVaultPath);
        }
        const cleanFolders = sanitizeVaultFolders(vaultFolders ?? []);
        foldersRef.current = cleanFolders;
        setFolders(cleanFolders);
        totalVaultNotesRef.current = files.length;
        setTotalVaultNotes(files.length);
        confirmGraphVault(resolvedVaultPath || path);
        folderEntriesRef.current.clear();
        setFolderEntries([]);
        folderNextOffsetsRef.current = new Map();
        setFolderNextOffsets(new Map());
        folderNextCursorsRef.current.clear();
        folderPagesLoadedRef.current.clear();
        folderLoadedRef.current = new Set();
        // Sort notes alphabetically by title
        const sorted = [...files].sort((a, b) => a.title.localeCompare(b.title));
        // Index refreshes return metadata only (no content). Merge against the
        // previously loaded notes so an unchanged note keeps its already-loaded
        // content instead of being wiped to `undefined` (which blanked the editor
        // whenever a background refresh raced with note selection).
        const mergeLoadedContent = (file: NoteFile): NoteFile => {
          if (typeof file.content === 'string') return file;
          const prev = notesByPathRef.current.get(pathToNoteKey(file.path));
          if (!prev || typeof prev.content !== 'string') return file;
          if (prev.updatedAt === file.updatedAt) return { ...file, content: prev.content };
          // External edit: never clobber local unsaved edits in the open note;
          // otherwise drop stale content so the lazy loader re-reads from disk.
          if (currentActive?.path === file.path && unsavedPathsRef.current.has(file.path)) {
            return { ...file, content: prev.content };
          }
          return file;
        };
        const reconciled = sorted.map(mergeLoadedContent);

        // Apply custom order if it exists, otherwise alphabetical
        const savedOrder = readStoredVaultOrder(typeof localStorage !== 'undefined' ? localStorage : undefined, path);
        finalNotes = savedOrder.length ? applyStoredVaultOrder(reconciled, savedOrder) : reconciled;

        appLogger.info(`Vault indexed: ${sorted.length} notes (${path})`);
      }

      if (isStale()) return;
      // Final result is authoritative: drop any pending streamed batch timer so
      // it cannot overwrite the sorted/reconciled list.
      streamNotesRef.current = null;
      if (streamFlushTimerRef.current !== null) {
        window.clearTimeout(streamFlushTimerRef.current);
        streamFlushTimerRef.current = null;
      }
      if (!usedSnapshot) commitNoteList(finalNotes);
      const loadedCount = notesRef.current.length;
      const totalCount = totalVaultNotesRef.current || loadedCount;
      // A running first index keeps reporting through its events, and a failure
      // reported meanwhile stays visible.
      if (!sizePendingRef.current) {
        setVaultIndexing((previous) =>
          previous.phase === 'error'
            ? previous
            : { active: false, phase: 'complete', processed: loadedCount, total: totalCount, error: null },
        );
      }
      // Settings + the first sidebar page are in: release the splash now;
      // watcher setup / indexing / embedding continue in the background.
      vaultReadyRef.current = true;
      setVaultReady(true);
      setListedVaultPath(path);
      markBootReady();

      // Keep the index in sync reactively as files change on disk (gated by
      // the System setting `watchVault`). The command replaces an existing
      // watcher, so toggling the setting can take effect without a restart.
      if (settings.system.watchVault) {
        if (watcherStartedRef.current !== path) {
          try {
            await linkerService.startWatchingVault(path);
            if (isStale()) return;
            watcherStartedRef.current = path;
          } catch (err) {
            console.error('Failed to start vault watcher:', err);
          }
        }
      } else {
        try {
          await linkerService.stopWatchingVault();
          if (isStale()) return;
          watcherStartedRef.current = null;
        } catch (err) {
          console.error('Failed to stop vault watcher:', err);
        }
      }
      if (isStale()) return;

      // Keep activeNote updated with refreshed files without ever downgrading
      // its loaded content to undefined for an unchanged note.
      if (currentActive) {
        const refreshed = notesByPathRef.current.get(pathToNoteKey(currentActive.path));
        if (refreshed) {
          let nextActive = refreshed;
          if (
            typeof refreshed.content !== 'string' &&
            typeof currentActive.content === 'string' &&
            (refreshed.updatedAt === currentActive.updatedAt || unsavedPathsRef.current.has(currentActive.path))
          ) {
            nextActive = { ...refreshed, content: currentActive.content };
          }
          if (nextActive !== currentActive) {
            activeNoteRef.current = nextActive;
            setActiveNote(nextActive);
          }
        } else if (isUnsavedPath(currentActive.path)) {
          const liveDraft = currentEditorDraft();
          const content =
            liveDraft && pathToNoteKey(liveDraft.path) === pathToNoteKey(currentActive.path)
              ? liveDraft.content
              : typeof currentActive.content === 'string'
                ? currentActive.content
                : undefined;
          rememberDeletedDraft(
            { path: currentActive.path, title: currentActive.title, relativePath: currentActive.relativePath },
            content,
          );
          if (typeof content === 'string' && currentActive.content !== content) {
            const nextActive = { ...currentActive, content };
            activeNoteRef.current = nextActive;
            setActiveNote(nextActive);
          }
        } else {
          activeNoteRef.current = null;
          setActiveNote(null);
        }
      }
    } catch (err) {
      if (isStale()) return;
      console.error('Error reading vault files:', err);
      streamNotesRef.current = null;
      if (streamFlushTimerRef.current !== null) {
        window.clearTimeout(streamFlushTimerRef.current);
        streamFlushTimerRef.current = null;
      }
      setVaultIndexing({
        active: false,
        phase: 'error',
        processed: 0,
        total: 0,
        error: String(err instanceof Error ? err.message : err),
      });
    } finally {
      // First sidebar page (success or failure) unblocks the splash screen.
      if (generation === vaultGenerationRef.current) {
        vaultReadyRef.current = true;
        setVaultReady(true);
        markBootReady();
      }
    }
  };

  useEffect(() => {
    fetchNotes();
  }, [settings.vaultPath, settings.system.watchVault, settings.system.syncH1OnStartup, settings.linking.backfillOnVaultOpen]);

  // React to watcher events for OTHER notes (self-writes are masked in Rust,
  // so these are external edits/deletes). Refresh the list (debounced) so a
  // note deleted on disk disappears from the sidebar instead of lingering as
  // a ghost, and externally created/edited notes appear.
  const vaultRefreshDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    if (!settings.vaultPath) return;
    let disposed = false;
    let stopVaultChanged: (() => void) | undefined;
    let stopTreeDelta: (() => void) | undefined;
    let stopTreeResync: (() => void) | undefined;
    listen('vault-changed', (event) => {
      const payload = (event.payload ?? {}) as { path?: string; kind?: string };
      // Batch events (contract additive change) carry kind "batch" with an
      // empty path and should trigger one debounced refresh, not be ignored.
      if (!payload.path && payload.kind !== 'batch') return;
      if (vaultRefreshDebounceRef.current) clearTimeout(vaultRefreshDebounceRef.current);
      vaultRefreshDebounceRef.current = setTimeout(() => {
        vaultRefreshDebounceRef.current = null;
        void (async () => {
          // Small vaults keep the legacy watcher refresh (index_vault). Large
          // vaults use the paged snapshot and never index_vault.
          if (
            !massiveVaultRef.current &&
            !sizePendingRef.current &&
            totalVaultNotesRef.current > 0 &&
            totalVaultNotesRef.current <= MASSIVE_VAULT_THRESHOLD &&
            settings.vaultPath
          ) {
            await fetchNotes(undefined, { preferIndexVault: true });
            return;
          }
          // Prefer the paged snapshot (O(folders + one page)); only fall back
          // to index_vault in browser mocks that return null for the command.
          const applied = await refreshVaultFromSnapshot();
          if (!applied && !massiveVaultRef.current) await fetchNotes();
        })();
      }, 400);
    })
      .then((fn) => {
        if (disposed) fn();
        else stopVaultChanged = fn;
      })
      .catch(() => {});
    listen<VaultTreeDelta>('vault-tree-delta', (event) => {
      const payload = event.payload as VaultTreeDelta;
      if (!payload) return;
      const moves = vaultPathsEqual(payload.vaultPath, vaultPathRef.current) ? payload.movedEntries ?? [] : [];
      // Saves follow a move at once: one that ran meanwhile would recreate the old name.
      for (const move of moves) {
        if (move?.oldRelativePath && move?.newRelativePath) {
          redirectPending(absoluteVaultPath(move.oldRelativePath), absoluteVaultPath(move.newRelativePath));
        }
      }
      applyVaultDelta(payload);
      if (moves.length) flushPendingVaultDeltas();
    })
      .then((fn) => {
        if (disposed) fn();
        else stopTreeDelta = fn;
      })
      .catch(() => {});
    listen<VaultTreeResync>('vault-tree-resync', (event) => {
      const payload = event.payload as VaultTreeResync;
      if (!payload) return;
      scheduleVaultResync(payload);
    })
      .then((fn) => {
        if (disposed) fn();
        else stopTreeResync = fn;
      })
      .catch(() => {});
    const onRelocationFailed = (event: Event) => {
      flushPendingVaultDeltas();
      void followUnmoved((event as CustomEvent<VaultRelocationProgress>).detail)
        .catch((e) => appLogger.error('Could not follow a move that failed', e))
        .then(() => refreshVaultFromSnapshot())
        .then((applied) => {
          if (!applied && !massiveVaultRef.current) void fetchNotes();
        });
    };
    window.addEventListener('prism-vault-relocation-failed', onRelocationFailed);
    return () => {
      disposed = true;
      window.removeEventListener('prism-vault-relocation-failed', onRelocationFailed);
      stopVaultChanged?.();
      stopTreeDelta?.();
      stopTreeResync?.();
      if (vaultRefreshDebounceRef.current) clearTimeout(vaultRefreshDebounceRef.current);
      if (vaultResyncTimerRef.current !== null) {
        window.clearTimeout(vaultResyncTimerRef.current);
        vaultResyncTimerRef.current = null;
      }
      vaultResyncQueuedRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings.vaultPath]);

  // Lazy-load the active note's contents (index_vault returns metadata only,
  // so `content` is undefined until loaded — an empty note loads as `""`).
  // Guard on `typeof content === 'string'` (NOT truthiness) so genuinely
  // empty notes don't re-trigger reads forever: `""` is a string, undefined
  // is not. A monotonic request id prevents out-of-order responses from a
  // previously selected note from overwriting the current one; a transient
  // failure is retried once after 120 ms before surfacing a Retry banner.
  useEffect(() => {
    if (!activeNote || typeof activeNote.content === 'string') {
      setNoteLoadingPath(null);
      setNoteLoadError(null);
      setNoteLoadErrorPath(null);
      return;
    }
    const path = activeNote.path;
    const requestId = ++noteLoadRequestRef.current;
    setNoteLoadingPath(path);
    setNoteLoadError(null);
    setNoteLoadErrorPath(null);
    let cancelled = false;
    let retryTimer: number | null = null;
    const applyContent = (content: string) => {
      if (cancelled || requestId !== noteLoadRequestRef.current || activeNoteRef.current?.path !== path) return;
      setActiveNote((prev) => {
        if (!prev || prev.path !== path) return prev;
        const next = { ...prev, content };
        activeNoteRef.current = next;
        return next;
      });
      // O(1) cache update; never clone a giant notes array to attach content.
      const key = pathToNoteKey(path);
      const cached = notesByPathRef.current.get(key);
      if (cached) {
        const updated = { ...cached, content };
        notesByPathRef.current.set(key, updated);
        if (notesRef.current.length <= 500) {
          const idx = notesRef.current.findIndex((n) => pathToNoteKey(n.path) === key);
          if (idx >= 0) {
            const next = notesRef.current.slice();
            next[idx] = updated;
            notesRef.current = next;
            setNotes(next);
          }
        }
      }
      setNoteLoadingPath((current) => (current === path ? null : current));
      setNoteLoadError(null);
      setNoteLoadErrorPath(null);
    };
    const attempt = (isRetry: boolean) => {
      tauriAPI
        .readFile(path)
        .then(applyContent)
        .catch((e) => {
          if (cancelled || requestId !== noteLoadRequestRef.current) return;
          if (!isRetry) {
            retryTimer = window.setTimeout(() => {
              retryTimer = null;
              if (!cancelled && requestId === noteLoadRequestRef.current) attempt(true);
            }, 120);
            return;
          }
          console.error('Failed to load note content:', e);
          appLogger.error(`Failed to load note content: ${path}`, e);
          const message = String((e as Error)?.message ?? e).trim() || 'Could not load this note.';
          setNoteLoadingPath((current) => (current === path ? null : current));
          setNoteLoadError(message);
          setNoteLoadErrorPath(path);
        });
    };
    attempt(false);
    return () => {
      cancelled = true;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
    };
  }, [activeNote?.path, activeNote?.content, noteLoadNonce]);

  const retryLoadNote = useCallback(() => {
    setNoteLoadError(null);
    setNoteLoadErrorPath(null);
    setNoteLoadNonce((value) => value + 1);
  }, []);

  // 3. Save Settings Handler — persists to Rust (~/.prism/settings.json) as
  // the source of truth, keeping localStorage as a lightweight cache.
  const handleSaveSettings = async (newSettings: AppSettings): Promise<AppSettings> => {
    let prepared = newSettings;
    // Downloaded Qwen 3.5 tiers are first-class `prism-local` providers: keep
    // omniRoute canonical and register the tier in the saved provider registry
    // so it is pickable in every model selector and per-task route dropdown.
    if (prepared.omniRoute?.provider === PRISM_LOCAL_PROVIDER) {
      const tiers = await refreshInstalledLocalTiers();
      const tierId = String(prepared.omniRoute.model || 'qwen3.5-4b');
      const tier =
        tiers.find((entry) => entry.id === tierId) ??
        installedLocalTiers.find((entry) => entry.id === tierId);
      const entry = prismLocalProviderEntry(prepared.omniRoute, tierId, tier);
      const models = {
        privacy: 'ask_before_cloud',
        idleSeconds: 300,
        routes: {},
        ...prepared.models,
      } as NonNullable<AppSettings['models']>;
      prepared = {
        ...prepared,
        omniRoute: entry.config,
        models: { ...models, providers: upsertConfiguredProvider(models.providers, entry) },
      };
    }
    const { settings: rawSaved, runtimeWarning } = await tauriAPI.saveRuntimeConfig(prepared);
    // Older backends did not serialize the Gloss effects field. Keep the
    // in-memory value so switching effects does not silently snap back.
    const rawAppearance = rawSaved.appearance as Partial<AppSettings['appearance']>;
    const rawSavedVariant =
      rawAppearance.darkVariant ?? newSettings.appearance.darkVariant ?? 'default';
    const savedStudyMin = Math.min(8, Math.max(1, Math.round(rawSaved.study?.minWorkers ?? newSettings.study?.minWorkers ?? 1)));
    const savedStudyMax = Math.min(8, Math.max(savedStudyMin, Math.round(rawSaved.study?.maxWorkers ?? newSettings.study?.maxWorkers ?? 4)));
    const saved: AppSettings = {
      ...rawSaved,
      study: { minWorkers: savedStudyMin, maxWorkers: savedStudyMax },
      appearance: {
        ...rawSaved.appearance,
        glossEffects: rawAppearance.glossEffects ?? newSettings.appearance.glossEffects ?? 'balanced',
        darkVariant: rawSavedVariant === 'pure-black' ? 'pure-black' : 'default',
        graphBioluminescence:
          rawAppearance.graphBioluminescence ??
          newSettings.appearance.graphBioluminescence ??
          true,
      },
    };
    setSettings(saved);
    // These are caches/overrides, not part of durable persistence.
    try {
      localStorage.removeItem(LOCAL_STORAGE_KEY);
      if (saved.appearance.linkHubVisibleByDefault !== settings.appearance.linkHubVisibleByDefault) {
        localStorage.removeItem('prism_linkhub_visible');
      }
      if (saved.appearance.linkHubDefaultHeight !== settings.appearance.linkHubDefaultHeight) {
        localStorage.removeItem('prism_linkhub_height');
      }
    } catch (e) {
      appLogger.error('Settings saved, but local overrides could not be updated', e);
    }
    if (saved.system.versionRetentionDays > 0) {
      void tauriAPI.purgeExpiredHistory(saved.system.versionRetentionDays).catch((e) => {
        appLogger.error('Settings saved, but history cleanup failed', e);
      });
    }
    if (runtimeWarning) throw new SettingsApplyError(runtimeWarning, saved);
    return saved;
  };

  const handleProviderConfigChange = async (patch: Partial<AppSettings['omniRoute']>) => {
    const nextRoute: AppSettings['omniRoute'] = { ...settings.omniRoute, ...patch };
    // Explicitly allow clearing credentialRef when disconnecting OAuth.
    if (Object.prototype.hasOwnProperty.call(patch, 'credentialRef') && patch.credentialRef === undefined) {
      delete (nextRoute as Partial<AppSettings['omniRoute']>).credentialRef;
    }
    await handleSaveSettings({ ...settings, omniRoute: nextRoute });
  };

  // Model chooser shared by the notebook and AI sidebar prompt bars. It edits
  // the existing per-task route (models.routes.CHAT) over the saved provider
  // registry — no separate model store — so the selection persists through the
  // runtime config and drives every subsequent AI request. Empty value =
  // inherit the default omniRoute provider/model.
  const handleSetChatModel = async (providerId: string | null) => {
    const models = { privacy: 'ask_before_cloud', idleSeconds: 300, routes: {}, ...settings.models } as NonNullable<AppSettings['models']>;
    const routes = { ...models.routes };
    if (providerId) routes.CHAT = providerId; else delete routes.CHAT;
    let nextModels: NonNullable<AppSettings['models']> = { ...models, routes };
    let nextRoute: AppSettings['omniRoute'] | null = null;
    if (providerId && providerId.startsWith(`${PRISM_LOCAL_PROVIDER}:`)) {
      const tierId = providerId.slice(`${PRISM_LOCAL_PROVIDER}:`.length);
      if (tierId) {
        const tier = installedLocalTiers.find((entry) => entry.id === tierId);
        const entry = prismLocalProviderEntry(settings.omniRoute, tierId, tier);
        nextModels = {
          ...nextModels,
          providers: upsertConfiguredProvider(models.providers, entry),
        };
        // Fresh install with no default provider: point the default route at
        // this tier so every AI tool (formatting, splitting, link suggest,
        // scan, summarize, Notebook Studio) works out of the box right away.
        if (!settings.omniRoute.provider || !settings.omniRoute.model) {
          nextRoute = entry.config;
        }
      }
    }
    await handleSaveSettings({
      ...settings,
      ...(nextRoute ? { omniRoute: nextRoute } : {}),
      models: nextModels,
    });
  };
  const chatModelPicker = useMemo<ChatModelPicker>(() => {
    const routes = settings.models?.routes ?? {};
    const providers = settings.models?.providers ?? [];
    const inherited = [settings.omniRoute.provider, settings.omniRoute.model].filter(Boolean).join(' · ');
    // No default provider is configured (fresh install, or the user cleared
    // it): the empty route means "no AI selected", not a hidden default.
    const hasDefault = !!(settings.omniRoute.provider && settings.omniRoute.model);
    // Every downloaded Qwen 3.5 tier is selectable as Prism Local, deduped
    // against already-registered provider entries.
    const localOptions: ModelPickerOption[] = installedLocalTiers
      .filter((tier) => !providers.some((provider) => provider.id === `${PRISM_LOCAL_PROVIDER}:${tier.id}`))
      .map((tier) => ({
        value: `${PRISM_LOCAL_PROVIDER}:${tier.id}`,
        label: `${tier.label} (Local)`,
        description: 'Offline · Qwen 3.5',
        tag: 'Local',
      }));
    const options: ModelPickerOption[] = [
      {
        value: '',
        label: hasDefault ? 'Default model' : 'None',
        description: hasDefault ? inherited : 'No model selected',
      },
      ...localOptions,
      ...providers.filter(p => p.capabilities.includes('generation')).map((p) => ({
        value: p.id,
        label: p.name,
        description: p.config.model,
        tag: p.capabilities.includes('generation') ? 'Chat' : undefined,
      })),
    ];
    return { value: routes.CHAT ?? '', options, onChange: (next) => handleSetChatModel(next || null) };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings, installedLocalTiers]);

  // 4. Folder Select Trigger
  const handleSelectVault = async () => {
    captureDeletedDraft();
    const path = await tauriAPI.selectFolder();
    if (path) {
      const updated = { ...settings, vaultPath: path };
      try {
        await handleSaveSettings(updated);
      } catch (e) {
        const committed = e instanceof SettingsApplyError;
        await alert((committed ? 'Settings were saved, but could not be fully applied. ' : 'Settings were not saved. ') + String(e), {
          title: committed ? 'Settings saved with a warning' : 'Settings save failed',
        });
      }
    }
  };

  // 5. Native Ingest Engine Action
  const handleRunIngest = async (request: IngestRequest, folder = '') => {
    if (!settings.vaultPath) {
      await alert('Please connect a notes vault folder in settings first.', {
        title: 'No vault connected',
      });
      return;
    }

    setIsIngesting(true);
    setBatchReview(null);
    const label =
      request.type === 'url'
        ? `url (${request.value.slice(0, 120)})`
        : request.type === 'urls'
          ? `${request.urls.length} link${request.urls.length === 1 ? '' : 's'}`
          : `${request.files.length} file${request.files.length === 1 ? '' : 's'}, ${request.folders.length} folder${request.folders.length === 1 ? '' : 's'}`;
    appLogger.info(`Ingestion started: ${label}`);
    addLog({ level: 'info', message: 'Initializing ingestion pipeline...' });
    updateProgress({ status: 'ingesting', current: 0, total: 0, currentFileName: '' });
    // User-initiated ingestion always surfaces the collapsed status badge so
    // progress is visible without blocking the workspace.
    setIngestionHidden(false);
    setIngestionMinimized(true);

    try {
      if (request.type === 'url') {
        // Background output is collected by the IngestionProvider listeners
        // (ingestion-progress / ingestion-error) while the panel is minimized.
        const prepared = await documents.prepare('url', request.value, request.method, null, folder, {
          ocrMode: request.ocrMode,
          videoVisualAnalysis: request.videoVisualAnalysis,
          webCrawlScope: request.webCrawlScope,
          maxSublinks: request.maxSublinks,
        });
        setDocumentReviewRequest({ id: prepared.id, ts: Date.now(), vault: settings.vaultPath });
        addLog({
          level: 'success',
          message: 'DONE: Extraction ready for review. No notes have been published.',
        });
        addLog({
          level: 'info',
          message: 'Open Jobs → Review import to preview and confirm your notes.',
        });
        appLogger.info(`Extraction ready for review: ${label}`);
      } else {
        const prepared = await documents.prepareBatch(
          request.type === 'urls'
            ? {
                files: [],
                folders: [],
                urls: request.urls,
                includeSubfolders: true,
                ocrMode: request.ocrMode,
                videoVisualAnalysis: request.videoVisualAnalysis,
                method: request.method,
                folder,
                webCrawlScope: request.webCrawlScope,
                maxSublinks: request.maxSublinks,
              }
            : {
                files: request.files,
                folders: request.folders,
                includeSubfolders: request.includeSubfolders,
                ocrMode: request.ocrMode,
                videoVisualAnalysis: request.videoVisualAnalysis,
                method: 'yt-dlp',
                folder,
              },
        );
        setBatchReview(prepared);
        const failed = prepared.failures.slice(0, 5).map((failure) => `- ${failure.source}: ${failure.error}`).join('\n');
        addLog({
          level: prepared.failures.length ? 'warn' : 'success',
          message:
            `DONE: ${prepared.imports.length} ${prepared.imports.length === 1 ? 'import' : 'imports'} ready for review.` +
            (prepared.failures.length
              ? `\n${prepared.failures.length} file${prepared.failures.length === 1 ? '' : 's'} failed${failed ? `:\n${failed}` : '.'}`
              : ''),
        });
        addLog({
          level: 'info',
          message: 'Open the batch review dialog to review each file or commit all clean imports.',
        });
        appLogger.info(`Batch extraction ready for review: ${prepared.imports.length} ${prepared.imports.length === 1 ? 'import' : 'imports'}`);
      }
      updateProgress({ status: 'completed' });
      setIsIngestModalOpen(false);
    } catch (err) {
      const details = createErrorDetails(err, 'The extractor encountered an unexpected error.');
      addLog({ level: 'error', message: `${details.human}\nRaw error:\n${details.raw}` });
      updateProgress({ status: 'error' });
      appLogger.error(`Ingestion critical error: ${label}`, details.raw);
    } finally {
      setIsIngesting(false);
      // Small delay to allow OS filesystem to finalize writes before refreshing notes
      setTimeout(async () => {
        await fetchNotes();
      }, 500);
    }
  };

  // Saves that found the database busy and are tried again, by note.
  const retriesRef = useRef(new Map<string, BusySave>());
  // Text on its way to a conflict copy, by note: nothing may save it over the disk.
  const conflictsRef = useRef(new Map<string, { latest: string; done: Promise<void> }>());
  const closingRef = useRef(false);
  // Takes down the notices of failed saves when a close starts.
  const saveNoticesRef = useRef(new AbortController());

  // Closing the window waits until typed text is on disk. If it cannot get
  // there, one dialog offers to close anyway; a later save closes the window by
  // itself. Any repeated attempt closes after at most two seconds, so the window
  // is never trapped.
  useEffect(() => {
    let underWay = false;
    let disposed = false;
    let stop: (() => void) | undefined;
    const wait = (ms: number) => new Promise<void>((resolve) => window.setTimeout(resolve, ms));
    const flush = () => {
      window.dispatchEvent(new Event('prism-editor-flush'));
      retryNowRef.current();
    };
    const onDisk = async (signal?: AbortSignal) => {
      while (!signal?.aborted && !(await settleSaves())) await wait(250);
    };
    getCurrentWindow()
      .onCloseRequested(async (event) => {
        // A fault here must not keep the window open: without preventDefault it closes.
        try {
          // Also a double click: the save that just started gets its time.
          if (underWay) {
            flush();
            await Promise.race([onDisk(), wait(2000)]);
            return;
          }
          underWay = true;
          closingRef.current = true;
          saveNoticesRef.current.abort();
          saveNoticesRef.current = new AbortController();
          const saving = window.setTimeout(() => toast.info('Saving...', { key: 'closing', durationMs: 0 }), 1000);
          const over = new AbortController();
          try {
            flush();
            if (await Promise.race([settleSaves(), wait(10000).then(() => false)])) {
              if (!hasUnsavedMaterials()) return;
              window.clearTimeout(saving);
              toast.dismissKey('closing');
              const anyway = await confirm(
                'Edits to study materials are not saved. Closing Prism discards them.',
                { title: 'Not saved', confirmLabel: 'Close anyway', cancelLabel: 'Keep Prism open', danger: true, urgent: true },
              );
              if (!anyway) event.preventDefault();
              return;
            }
            window.clearTimeout(saving);
            toast.dismissKey('closing');
            const landed = onDisk(over.signal).then(() => 'close');
            const chosen = confirm(
              'Some text is not saved yet. Prism keeps trying and closes as soon as it is saved.',
              { title: 'Not saved', confirmLabel: 'Close anyway', cancelLabel: 'Keep Prism open', danger: true, urgent: true, signal: over.signal },
            ).then((anyway) => (anyway ? 'close' : 'keep'));
            if ((await Promise.race([landed, chosen])) === 'keep') event.preventDefault();
          } finally {
            window.clearTimeout(saving);
            toast.dismissKey('closing');
            over.abort();
            underWay = closingRef.current = false;
          }
        } catch (error) {
          appLogger.error('Closing the window: saving failed', error);
        }
      })
      .then((unlisten) => {
        if (disposed) unlisten();
        else stop = unlisten;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      stop?.();
    };
  }, [confirm]);

  // 6. Save Note content (autosave blurs or keys)
  /** Brings the app up to date with text that is now on disk. */
  const noteWritten = (filePath: string, content: string) => {
    // O(1) update in the path index + targeted active-note content state so
    // autosave never clones a giant notes array (1M-vault typing stays smooth).
    const key = pathToNoteKey(filePath);
    const cached = notesByPathRef.current.get(key);
    if (cached) {
      const updated = { ...cached, content };
      notesByPathRef.current.set(key, updated);
      if (notesRef.current.length <= 500) {
        const idx = notesRef.current.findIndex((n) => pathToNoteKey(n.path) === key);
        if (idx >= 0) {
          const next = notesRef.current.slice();
          next[idx] = updated;
          notesRef.current = next;
          setNotes(next);
        }
      }
    }
    // The open note may have changed while the save ran.
    setActiveNote((prev) => (prev && pathToNoteKey(prev.path) === key ? { ...prev, content } : prev));

    // Keep the semantic index warm on save (debounced + coalesced so
    // rapid autosaves collapse into a single embedding job per note)
    scheduleEmbedding(filePath, content);
    appLogger.info(`Note saved: ${filePath}`);
  };

  const scheduleRetry = (path: string, attempt: number, error: string): BusySave => {
    const key = pathToNoteKey(path);
    const previous = retriesRef.current.get(key);
    window.clearTimeout(previous?.timer);
    const delay = BUSY_RETRY_MS[Math.max(0, Math.min(attempt, BUSY_RETRY_MS.length - 1))];
    const entry: BusySave = {
      path,
      attempt,
      error,
      timer: window.setTimeout(() => void retrySaveRef.current(key), delay),
      warning: previous?.warning ?? window.setTimeout(() => warnBusyRef.current(key), BUSY_WARN_MS),
      warned: previous?.warned ?? false,
    };
    retriesRef.current.set(key, entry);
    return entry;
  };

  const forgetRetry = (key: string) => {
    const entry = retriesRef.current.get(key);
    window.clearTimeout(entry?.timer);
    window.clearTimeout(entry?.warning);
    retriesRef.current.delete(key);
    if (retriesRef.current.size === 0) toast.dismissKey('busy-save');
  };

  // Half a minute without success is no longer "a moment".
  const warnBusyRef = useRef((_key: string) => {});
  warnBusyRef.current = (key) => {
    const entry = retriesRef.current.get(key);
    if (!entry || unsavedText(entry.path) === undefined) return;
    entry.warned = true;
    toast.dismissKey('busy-save');
    if (closingRef.current) return;
    void alert(`${entry.error}\n\nYour text is kept, and Prism keeps trying to save it.`, {
      title: 'Save failed',
      signal: saveNoticesRef.current.signal,
    });
  };

  // Writes the newest unsaved text again, without a dialog, open note or not.
  const retrySave = async (key: string) => {
    const entry = retriesRef.current.get(key);
    if (!entry) return;
    const { path, attempt } = entry;
    const text = unsavedText(path);
    const deleted = deletedActiveNoteRef.current;
    if (text === undefined || (deleted && pathToNoteKey(deleted.path) === key)) return forgetRetry(key);
    // Another vault is open: the backend would refuse the path until this one is back.
    if (!key.startsWith(`${pathToNoteKey(vaultPathRef.current)}/`)) return void scheduleRetry(path, attempt + 1, entry.error);
    const result = await tauriAPI.writeFile({ filePath: path, content: text });
    // A newer save of the note has taken over.
    if (retriesRef.current.get(key) !== entry) return;
    if (result.success) {
      forgetRetry(key);
      noteWritten(path, text);
      window.dispatchEvent(new CustomEvent('prism-note-saved', { detail: { path, content: text } }));
    } else if (isBusyError(result.error ?? '')) {
      scheduleRetry(path, attempt + 1, result.error ?? '');
    } else {
      forgetRetry(key);
      if (isOutsideChange(result.error ?? '')) await keepAsConflictCopy(path, text).catch((copyError) => {
        appLogger.error(`Failed to write a conflict copy of: ${path}`, copyError);
        const name = path.split(/[\\/]/).pop()?.replace(/\.(md|markdown)$/i, '');
        toast.error(`“${name}” was changed outside Prism, and a copy of your text could not be written. Your text is kept in Prism, not saved: open the note to see it.`, { title: 'Not saved', key: `unsaved-${key}` });
      });
    }
  };
  const retrySaveRef = useRef(retrySave);
  retrySaveRef.current = retrySave;
  const retryNowRef = useRef(() => {});
  retryNowRef.current = () => {
    for (const [key, entry] of retriesRef.current) {
      window.clearTimeout(entry.timer);
      // The pauses start over after this.
      entry.attempt = -1;
      void retrySaveRef.current(key);
    }
  };
  useEffect(() => () => {
    for (const entry of retriesRef.current.values()) {
      window.clearTimeout(entry.timer);
      window.clearTimeout(entry.warning);
    }
  }, []);

  // The note changed outside the app: the typed text goes to a new note beside
  // it, the note shows the disk's version, and neither is lost.
  const keepAsConflictCopy = (filePath: string, content: string): Promise<void> => {
    const key = pathToNoteKey(filePath);
    const entry = { latest: unsavedText(filePath) ?? content, done: Promise.resolve() };
    entry.done = (async () => {
      const copy = await copyConflictingText(
        { path: filePath, relativePath: toVaultRelative(filePath), vaultPath: vaultPathRef.current },
        () => newestText(filePath, entry.latest),
      );
      // No await from here on, so no keystroke falls between the copy and the swap.
      window.dispatchEvent(new CustomEvent('prism-editor-replace', { detail: { path: filePath, content: copy.disk } }));
      noteWritten(filePath, copy.disk);
      const name = baseNameOf(copy.relativePath);
      addLocalNoteEntry({
        path: copy.path,
        relativePath: copy.relativePath,
        name,
        title: name.replace(/\.(md|markdown)$/i, ''),
        updatedAt: Math.floor(Date.now() / 1000),
      });
      void alert(
        `This note was changed outside Prism, so your text was not written over it.\n\nYour text is in "${copy.relativePath}". The note now shows the version from disk.`,
        { title: 'Saved as a conflict copy' },
      );
    })().finally(() => conflictsRef.current.delete(key));
    conflictsRef.current.set(key, entry);
    settleAlso(entry.done);
    return entry.done;
  };

  const handleSaveContent = async (filePath: string, content: string) => {
    const key = pathToNoteKey(filePath);
    const conflict = conflictsRef.current.get(key);
    if (conflict) {
      conflict.latest = content;
      await conflict.done;
      throw new SavedAsConflictCopy();
    }
    // Never resurrect a note deleted on disk while Restore / Discard is
    // pending; the editor keeps its draft and stays dirty until the user picks.
    const deletedPending = deletedActiveNoteRef.current;
    if (deletedPending && pathToNoteKey(deletedPending.path) === pathToNoteKey(filePath)) {
      captureDeletedDraft(filePath, content);
      throw new Error('Note was deleted on disk. Restore or discard it before saving.');
    }
    window.clearTimeout(retriesRef.current.get(key)?.timer);
    const result = await tauriAPI.writeFile({ filePath, content });
    if (result.success) {
      forgetRetry(key);
      noteWritten(filePath, content);
      return;
    }
    console.error('Failed to write file:', result.error);
    appLogger.error(`Failed to write note: ${filePath}`, new Error(result.error));
    const error = result.error ?? '';
    if (isOutsideChange(error)) {
      try {
        await keepAsConflictCopy(filePath, content);
      } catch (copyError) {
        // The copy could not be written: the note stays unsaved, as for any failure.
        appLogger.error(`Failed to write a conflict copy of: ${filePath}`, copyError);
      }
      if (unsavedText(filePath) === undefined) throw new SavedAsConflictCopy();
    }
    if (isBusyError(error)) {
      const retrying = retriesRef.current.get(key);
      const entry = scheduleRetry(filePath, retrying ? retrying.attempt + 1 : 0, error);
      // No dialog: it would take the keyboard from someone who is typing.
      if (!closingRef.current && !entry.warned) {
        toast.info('Prism is busy. Your text is kept and will be saved in a moment.', { key: 'busy-save', durationMs: 0 });
      }
    } else if (!closingRef.current) {
      // While a close is under way its own dialog is the only one.
      const gone = 'This note no longer exists at that place: it was deleted or moved outside Prism. Your text is kept in the editor.';
      await alert(/outside the active vault/i.test(error) ? gone : error || 'The note could not be saved. Your edits are still in the editor.', {
        title: 'Save failed',
        signal: saveNoticesRef.current.signal,
      });
    }
    throw new Error(result.error || 'Save failed');
  };

  // 7. Create New Note
  const handleNewNote = async (folder: string = '') => {
    if (!settings.vaultPath) return;

    const titleInput = await prompt('Enter new note title:', {
      initialValue: 'Untitled Note',
      title: 'New note',
    });
    if (titleInput === null) return; // cancelled

    const formattedTitle = titleInput.trim() || 'Untitled Note';
    const relativePath = `${folder ? folder+'/' : ''}${formattedTitle}.md`;

    // Prevent duplicate files (local index only; backend remains authoritative)
    const targetRel = normalizeVaultRelativePath(relativePath);
    const alreadyExists =
      notesByPathRef.current.has(pathToNoteKey(absoluteVaultPath(targetRel))) ||
      notesRef.current.some(
        (n) => normalizeVaultRelativePath(n.relativePath).toLowerCase() === targetRel.toLowerCase(),
      );
    if (alreadyExists) {
      await alert(`A note named "${formattedTitle}" already exists!`, {
        title: 'Duplicate note',
      });
      return;
    }

    const initialContent = `# ${formattedTitle}\n\nStart writing here...`;
    const result = await tauriAPI.createFile({
      vaultPath: settings.vaultPath,
      relativePath: targetRel,
      content: initialContent,
    });

    if (result.success && result.fullPath) {
      const newPath = result.fullPath;
      const newNote: NoteFile = {
        path: newPath,
        relativePath: targetRel,
        name: baseNameOf(targetRel),
        title: formattedTitle,
        content: initialContent,
        updatedAt: Math.floor(Date.now() / 1000),
      };
      addLocalNoteEntry(newNote);
      appLogger.info(`Note created: ${formattedTitle} (${newPath})`);
      revealFolder(folder);
      handleSelectNote(newNote);
    } else {
      await alert(errorDialogMessage(createRawErrorDetails(result.error, 'Could not create the note.')), { title: 'Could not create note' });
      appLogger.error(`Failed to create note: ${formattedTitle}`, new Error(result.error));
    }
  };

  // Create a folder in the vault. Nested paths are supported up to 32 folder
  // levels to match the backend MAX_VAULT_FOLDER_DEPTH (raised from 5).
  const handleNewFolder = async (parent = '') => {
    if (!settings.vaultPath) return;
    const parentPath = parent.trim().replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    const name = await prompt(
      parentPath
        ? `New folder in ${parentPath}:`
        : `Enter folder path (up to ${MAX_VAULT_FOLDER_DEPTH} nested levels, e.g. Projects/Books/2026):`,
      { title: 'New folder', initialValue: parentPath ? `${parentPath}/` : undefined }
    );
    if (!name?.trim()) return;

    let relativePath = name.trim().replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    if (parentPath && relativePath !== parentPath && !relativePath.startsWith(`${parentPath}/`)) {
      relativePath = `${parentPath}/${relativePath}`;
    }
    const parts = relativePath.split('/').filter(Boolean);
    if (
      parts.length === 0 ||
      parts.some((part) => part === '.' || part === '..')
    ) {
      await alert('Please enter a valid folder path.', { title: 'Invalid folder path' });
      return;
    }
    if (parts.length > MAX_VAULT_FOLDER_DEPTH) {
      await alert(`Folders can be nested up to ${MAX_VAULT_FOLDER_DEPTH} levels deep.`, {
        title: 'Folder nesting limit',
      });
      return;
    }

    const res = await tauriAPI.createFolder({
      vaultPath: settings.vaultPath,
      relativePath,
    });
    if (!res.success) {
      await alert(errorDialogMessage(createRawErrorDetails(res.error ?? 'unknown error', 'Could not create the folder.')), {
        title: 'Could not create folder',
      });
    } else {
      addLocalFolderEntry(relativePath);
    }
  };

  // Keep menu-event refs current so native menu handlers call the latest code.
  menuHandlersRef.current.handleNewNote = handleNewNote;
  menuHandlersRef.current.handleNewFolder = handleNewFolder;
  menuHandlersRef.current.handleSelectVault = handleSelectVault;
  menuHandlersRef.current.toggleSidebar = toggleSidebar;
  menuHandlersRef.current.navigate = navigateWorkspace;
  shortcutHandlersRef.current.focusSearch = focusOmnisearch;
  shortcutHandlersRef.current.newNote = handleNewNote;

  // Delete a folder and EVERYTHING inside it. Double-gated: a name prompt
  // (so typos can't nuke a folder by accident) followed by a warning that
  // lists how many notes live inside. When called from a folder pill in the
  // sidebar, `folderPath` is already known, so the name prompt is skipped and
  // only the confirmation warning shows.
  const handleDeleteFolder = async (folderPath?: string) => {
    if (!settings.vaultPath) return;
    let rel = folderPath?.trim().replace(/^[\\/]+|[\\/]+$/g, '');
    if (!rel) {
      const name = await prompt('Enter the folder to delete (relative to the vault, e.g. Projects/Book):', {
        title: 'Delete folder',
      });
      if (!name?.trim()) return;
      rel = name.trim().replace(/^[\\/]+|[\\/]+$/g, '');
    }
    if (!rel) return;
    let noteCount = notesRef.current.filter((n) =>
      normalizeVaultRelativePath(n.relativePath).toLowerCase().startsWith(`${rel.toLowerCase()}/`)
    ).length;
    if (folderEntriesRef.current.size > 0) {
      const relLower = rel.toLowerCase();
      let total = 0;
      for (const entry of folderEntriesRef.current.values()) {
        const pathLower = entry.relativePath.toLowerCase();
        if (pathLower === relLower || pathLower.startsWith(`${relLower}/`)) {
          total += entry.directNoteCount;
        }
      }
      if (total > noteCount) noteCount = total;
    }
    const ok = await confirm(
      `Delete the folder \"${rel}\" and everything in it ` +
        `(${noteCount} note${noteCount === 1 ? '' : 's'} and any other files)?\n\n` +
        `You can restore it from Recently deleted for 30 days.`,
      { title: 'Delete folder', confirmLabel: 'Delete', danger: true }
    );
    if (!ok) return;
    if (!(await saveBeforeDelete(absoluteVaultPath(rel)))) {
      await alert('Some text in this folder could not be saved yet. Nothing was deleted.', {
        title: 'Could not delete folder',
      });
      return;
    }
    const res = await tauriAPI.deleteFolder({ vaultPath: settings.vaultPath, relativePath: rel });
    if (!res.success) {
      await alert(errorDialogMessage(createRawErrorDetails(res.error ?? 'unknown error', 'Could not delete the folder.')), {
        title: 'Could not delete folder',
      });
    } else {
      removeLocalFolderEntry(rel);
      if (res.item) offerUndo(res.item, false);
    }
  };

  // Rename a folder (and everything inside it). The folder path is passed
  // from the sidebar pill/context menu; only the leaf name is prompted.
  const handleRenameFolder = async (folderPath?: string) => {
    if (!settings.vaultPath || !folderPath) return;
    const rel = folderPath.trim().replace(/^[\\/]+|[\\/]+$/g, '');
    if (!rel) return;
    const leaf = rel.split(/[\\/]/).pop() || rel;
    const newNameInput = await prompt(`Rename folder \"${leaf}\" to:`, {
      initialValue: leaf,
      title: 'Rename folder',
    });
    if (newNameInput === null) return;
    const formatted = newNameInput.trim();
    if (!formatted || formatted === leaf) return;
    if (/[\\/]/.test(formatted)) {
      await alert('Folder names cannot contain path separators.', { title: 'Invalid folder name' });
      return;
    }
    const parentRel = parentRelativePathOf(rel);
    const newRel = normalizeVaultRelativePath(parentRel ? `${parentRel}/${formatted}` : formatted);
    if (vaultFolderDepth(newRel) > MAX_VAULT_FOLDER_DEPTH) {
      await alert(`Folders can be nested up to ${MAX_VAULT_FOLDER_DEPTH} levels deep.`, {
        title: 'Folder nesting limit',
      });
      return;
    }

    const activeBefore = activeNoteRef.current;
    const relLower = rel.toLowerCase();
    const activeRelLower = normalizeVaultRelativePath(activeBefore?.relativePath ?? '').toLowerCase();
    const activeAbsLower = pathToNoteKey(absoluteVaultPath(rel));
    const activeWasInside =
      !!activeBefore &&
      (pathToNoteKey(activeBefore.path).startsWith(`${activeAbsLower}/`) ||
        activeRelLower.startsWith(`${relLower}/`));

    let applied = false;
    let failure: string | null = null;
    let finalRel = newRel;
    try {
      const response = await tauriAPI.relocateVaultEntry({
        vaultPath: settings.vaultPath,
        kind: 'folder',
        oldRelativePath: rel,
        newRelativePath: newRel,
      });
      if (response && typeof response === 'object' && typeof response.success === 'boolean') {
        if (!response.success) {
          failure = response.error ?? 'Could not rename the folder.';
        } else {
          finalRel = normalizeVaultRelativePath(response.newRelativePath || newRel);
          applied = true;
        }
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error ?? '');
      if (/^[A-Z_]+:/.test(message)) failure = message;
    }
    if (!applied && !failure) {
      // Browser/mock fallback where relocate_vault_entry is not registered.
      const res = await tauriAPI.renameFolder({
        vaultPath: settings.vaultPath,
        oldRelativePath: rel,
        newRelativePath: newRel,
      });
      if (!res.success) failure = res.error ?? 'unknown error';
      else applied = true;
    }
    if (applied) {
      // Instant UI update: overlay is active before background disk/index work.
      applyLocalFolderRelocation(rel, finalRel);
      if (activeWasInside && activeBefore && activeNoteRef.current) {
        await relocateNote(activeBefore.path, activeNoteRef.current.path, async () => {}, true).catch(() => {});
      }
    } else {
      await alert(errorDialogMessage(createRawErrorDetails(failure ?? 'unknown error', 'Could not rename the folder.')), {
        title: 'Could not rename folder',
      });
    }
  };

  const undoDelete = async (item: TrashItem, reopen: boolean) => {
    try {
      const back = await restoreTrashItem(item.id);
      if (back.kind === 'folder') {
        addLocalFolderEntry(back.relativePath);
      } else {
        const note = addLocalNoteEntry({
          path: back.path,
          relativePath: back.relativePath,
          name: baseNameOf(back.relativePath),
          title: back.title,
          updatedAt: Math.floor(Date.now() / 1000),
        });
        if (reopen && !activeNoteRef.current) handleSelectNote(note);
      }
      if (back.title !== item.title) toast.success(`Restored as “${back.title}”.`, { key: 'trash-restored' });
    } catch (error) {
      toast.error(createErrorDetails(error, 'Could not restore it.').human, { title: 'Could not restore' });
      appLogger.error(`Failed to restore: ${item.originalPath}`, error);
    }
  };

  const offerUndo = (item: TrashItem, reopen: boolean) => {
    toast.info(`Deleted “${item.title}”.`, {
      key: `deleted-${item.id}`,
      durationMs: 10_000,
      action: { label: 'Undo', onClick: () => undoDelete(item, reopen) },
    });
  };

  // 8. Delete note file
  const handleDeleteNote = async (note: NoteFile) => {
    const confirmDelete = await confirm(
      `Delete "${note.title}"?\n\nYou can restore it from Recently deleted for 30 days.`,
      { title: 'Delete note', confirmLabel: 'Delete', danger: true }
    );
    if (!confirmDelete) return;
    if (!(await saveBeforeDelete(note.path))) {
      await alert('This note has text that could not be saved yet. Nothing was deleted.', {
        title: 'Could not delete note',
      });
      return;
    }
    const wasOpen = !!activeNoteRef.current && pathToNoteKey(activeNoteRef.current.path) === pathToNoteKey(note.path);

    const result = await tauriAPI.deleteFile(note.path);
    if (result.success) {
      const removed = removeLocalNoteEntry(note.path);
      if (activeNoteRef.current && pathToNoteKey(activeNoteRef.current.path) === pathToNoteKey(note.path)) {
        discardEditorDraft(activeNoteRef.current.path);
        setScrollRequest(null);
        activeNoteRef.current = null;
        setActiveNote(null);
      }
      if (result.item) offerUndo(result.item, wasOpen);
      appLogger.info(`Note deleted: ${removed?.title ?? note.title} (${note.path})`);
    } else {
      await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not delete the note.')), { title: 'Could not delete note' });
      appLogger.error(`Failed to delete note: ${note.title}`, new Error(result.error));
    }
  };

  /** Puts the new title into the heading. A note that cannot be read is left alone. */
  const syncHeading = async (path: string, title: string) => {
    // The open editor changes its own text, typing included, and saves it.
    const open = { path, change: (text: string) => syncNoteTitle(text, title), handled: false };
    window.dispatchEvent(new CustomEvent('prism-editor-heading', { detail: open }));
    if (open.handled) return;
    const text = await tauriAPI.readFile(path);
    // Renamed again or deleted while it was read.
    if (!notesByPathRef.current.has(pathToNoteKey(path))) return;
    const formatted = syncNoteTitle(text, title);
    if (formatted === text) return;
    const result = await tauriAPI.writeFile({ filePath: path, content: formatted });
    if (!result.success) throw new Error(result.error);
    noteWritten(path, formatted);
  };

  // 9. Rename note file
  const handleRenameNote = async (note: NoteFile) => {
    const newTitleInput = await prompt(`Rename "${note.title}" to:`, {
      initialValue: note.title,
      title: 'Rename note',
    });
    if (newTitleInput === null) return;

    const formattedNewTitle = newTitleInput.trim();
    if (!formattedNewTitle || formattedNewTitle === note.title) return;

    const oldRel = normalizeVaultRelativePath(note.relativePath || toVaultRelative(note.path));
    const parentRel = parentRelativePathOf(oldRel);
    const newRel = normalizeVaultRelativePath(
      parentRel ? `${parentRel}/${formattedNewTitle}.md` : `${formattedNewTitle}.md`,
    );
    const newPath = absoluteVaultPath(newRel);
    if (newRel === oldRel) return;
    if (newRel.toLowerCase() !== oldRel.toLowerCase() && notesByPathRef.current.has(pathToNoteKey(newPath))) {
      await alert(`A note named "${formattedNewTitle}" already exists in that folder.`, {
        title: 'Could not rename note',
      });
      return;
    }

    let applied = false;
    let failure: string | null = null;
    // Set while the backend is still moving the file.
    let relocationId = '';
    try {
      const response = await tauriAPI.relocateVaultEntry({
        vaultPath: settings.vaultPath,
        kind: 'note',
        oldRelativePath: oldRel,
        newRelativePath: newRel,
      });
      if (response && typeof response === 'object' && typeof response.success === 'boolean') {
        if (!response.success) {
          failure = response.error ?? 'Could not rename the note.';
        } else {
          applied = true;
          relocationId = response.relocationId;
        }
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error ?? '');
      if (/^[A-Z_]+:/.test(message)) failure = message;
    }

    if (!applied && !failure) {
      const result = await tauriAPI.renameFile({ oldPath: note.path, newPath });
      if (result.success) applied = true;
      else failure = result.error ?? 'unknown error';
    }

    if (applied) {
      // Optimistic O(1) UI update immediately after overlay acknowledgement.
      applyLocalNoteRelocation(note.path, newRel, formattedNewTitle);
      // Retarget the mounted editor's delayed saves to the new path now
      // (alreadyMoved = backend overlay accepts writes at newPath).
      await relocateNote(note.path, newPath, async () => {}, true).catch(() => {});
      // Keep the H1 title in sync with the new filename, but only once the file
      // is there: a write during a move that fails would leave a second file.
      void (relocationId ? relocationOutcome(relocationId) : Promise.resolve('done'))
        .then(async (outcome) => {
          if (outcome === 'done') await syncHeading(newPath, formattedNewTitle);
        })
        .catch((e) => appLogger.error(`Failed to sync H1 after rename: ${note.title}`, e));
      // Keep the note's position in the persisted custom order (the path
      // changed, so swap the old path for the new one).
      const orderKey = `prism_order_${settings.vaultPath}`;
      const orderRaw = localStorage.getItem(orderKey);
      if (orderRaw) {
        try {
          const order: string[] = JSON.parse(orderRaw);
          const idx = order.findIndex((p) => pathToNoteKey(p) === pathToNoteKey(note.path));
          if (idx !== -1) {
            order[idx] = newPath;
            localStorage.setItem(orderKey, JSON.stringify(order));
          }
        } catch (e) {
          // ignore malformed order
        }
      }
      appLogger.info(`Note renamed: ${note.title} -> ${formattedNewTitle} (${newPath})`);
    } else {
      await alert(errorDialogMessage(createRawErrorDetails(failure ?? 'unknown error', 'Could not rename the note.')), { title: 'Could not rename note' });
      appLogger.error(`Failed to rename note: ${note.title}`, new Error(failure ?? 'unknown error'));
    }
  };

  // 10. Reorder note file
  const handleMoveNote = async (note: NoteFile, direction: 'up' | 'down') => {
    const vaultPath = settings.vaultPath;
    if (!vaultPath) return;
    const currentNotes = notesRef.current;
    const result = reorderNoteWithinFolder(currentNotes, vaultPath, note.path, direction);
    if (!result) return;
    notesRef.current = result.notes;
    setNotes(result.notes);
    // Save only this folder's loaded ordering merged over the stored order so
    // notes on unloaded pages (or other folders) are never overwritten.
    const stored = readStoredVaultOrder(typeof localStorage !== 'undefined' ? localStorage : undefined, vaultPath);
    const merged = mergeFolderOrderIntoStoredOrder(stored, vaultPath, result.folder, result.folderOrder);
    writeStoredVaultOrder(typeof localStorage !== 'undefined' ? localStorage : undefined, vaultPath, merged);
  };

  // A note deleted on disk while it had unsaved text stays open in the editor
  // with a banner offering Restore (write the draft back) or Discard (close
  // without letting the editor's delayed save recreate the file).
  const handleRestoreDeletedNote = async () => {
    const deleted = deletedActiveNoteRef.current;
    if (!deleted) return;
    const active = activeNoteRef.current;
    const activeMatches = !!active && pathToNoteKey(deleted.path) === pathToNoteKey(active.path);
    try {
      const draft = currentEditorDraft();
      let content: string | undefined =
        draft && pathToNoteKey(draft.path) === pathToNoteKey(deleted.path)
          ? draft.content
          : deleted.content;
      if (typeof content !== 'string' && activeMatches && typeof active?.content === 'string') {
        content = active.content;
      }
      if (typeof content !== 'string') content = '';
      const result = await tauriAPI.writeFile({ filePath: deleted.path, content });
      if (!result.success) {
        await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not restore the note.')), {
          title: 'Could not restore note',
        });
        return;
      }
      const rel = normalizeVaultRelativePath(deleted.relativePath || toVaultRelative(deleted.path));
      const updatedAt = Math.floor(Date.now() / 1000);
      const restored: NoteFile = activeMatches && active
        ? {
            ...active,
            path: deleted.path,
            relativePath: rel,
            name: baseNameOf(rel),
            title: deleted.title,
            content,
            updatedAt,
          }
        : {
            path: deleted.path,
            relativePath: rel,
            name: baseNameOf(rel),
            title: deleted.title,
            content,
            updatedAt,
          };
      if (activeMatches) {
        activeNoteRef.current = restored;
        setActiveNote(restored);
      }
      addLocalNoteEntry(restored);
      setDeletedDraftState(null);
      // Disk now matches the editor draft; clear the dirty flag without a
      // second save or a stale version snapshot.
      discardEditorDraft(restored.path);
      toast.dismissKey(`deleted-draft-${deleted.path}`);
      toast.success(`Restored “${deleted.title}”.`, { key: 'deleted-note-restored' });
      appLogger.info(`Note restored: ${restored.title} (${restored.path})`);
    } catch (error) {
      await alert(errorDialogMessage(createRawErrorDetails(error, 'Could not restore the note.')), {
        title: 'Could not restore note',
      });
    }
  };
  handleRestoreDeletedNoteRef.current = handleRestoreDeletedNote;

  const handleDiscardDeletedNote = () => {
    const deleted = deletedActiveNoteRef.current;
    const active = activeNoteRef.current;
    const path = deleted?.path ?? active?.path ?? '';
    if (!path) return;
    discardEditorDraft(path);
    unsavedPathsRef.current.delete(path);
    setStudyUnsavedPaths((paths) => paths.filter((candidate) => pathToNoteKey(candidate) !== pathToNoteKey(path)));
    if (active && pathToNoteKey(active.path) === pathToNoteKey(path)) {
      setScrollRequest(null);
      activeNoteRef.current = null;
      setActiveNote(null);
    }
    setDeletedDraftState(null);
    toast.dismissKey(`deleted-draft-${path}`);
    appLogger.info(`Discarded unsaved text for deleted note: ${path}`);
  };

  useEffect(() => {
    const previous = previousActivePathRef.current;
    const currentPath = activeNote?.path ?? '';
    previousActivePathRef.current = currentPath;
    const pending = deletedActiveNoteRef.current;
    if (!pending) return;
    const pendingKey = pathToNoteKey(pending.path);
    const previousWasPending = !!previous && pathToNoteKey(previous) === pendingKey;
    const currentIsPending = !!currentPath && pathToNoteKey(currentPath) === pendingKey;
    if (previousWasPending && !currentIsPending) {
      // The user left the deleted note: keep the captured draft and offer it
      // again via a persistent toast (the banner also stays available).
      const captured = captureDeletedDraft(pending.path);
      const title = captured?.title ?? pending.title;
      toast.show(`“${title}” was deleted on disk. Your unsaved draft is kept.`, {
        key: `deleted-draft-${pending.path}`,
        title: 'Unsaved draft kept',
        tone: 'warning',
        action: {
          label: 'Restore',
          onClick: () => { void handleRestoreDeletedNoteRef.current?.(); },
        },
      });
    }
    if (currentIsPending && typeof pending.content === 'string' && activeNote && activeNote.content !== pending.content) {
      const nextActive = { ...activeNote, content: pending.content };
      activeNoteRef.current = nextActive;
      setActiveNote(nextActive);
    }
  }, [activeNote?.path]);

  // Move a note by dragging it onto a folder or the vault root.
  // `quiet` callers (the move dialog) show the thrown message inline; the
  // drag-and-drop path has no error surface, so it gets the blocking alert.
  const handleMoveNoteToFolder = async (note: NoteFile, targetFolder: string, quiet = false) => {
    if (!settings.vaultPath) return;
    const normalizedTarget = normalizeVaultRelativePath(targetFolder);
    if (vaultFolderDepth(normalizedTarget) > MAX_VAULT_FOLDER_DEPTH) {
      const message = `Folders can be nested up to ${MAX_VAULT_FOLDER_DEPTH} levels deep.`;
      if (quiet) throw new Error(message);
      await alert(message, { title: 'Folder nesting limit' });
      return;
    }
    const oldRel = normalizeVaultRelativePath(note.relativePath || toVaultRelative(note.path));
    const fileName = baseNameOf(oldRel);
    if (!fileName) return;
    const newRelativePath = normalizedTarget ? `${normalizedTarget}/${fileName}` : fileName;
    const newPath = absoluteVaultPath(newRelativePath);
    if (normalizeVaultRelativePath(oldRel).toLowerCase() === newRelativePath.toLowerCase()) return;

    const existingAtTarget = notesByPathRef.current.get(pathToNoteKey(newPath));
    if (existingAtTarget && pathToNoteKey(existingAtTarget.path) !== pathToNoteKey(note.path)) {
      const message = `A note named "${fileName}" already exists in that folder.`;
      if (!quiet) await alert(message, { title: 'Could not move note' });
      throw new Error(message);
    }

    let applied = false;
    let failure: string | null = null;
    let targetRel = newRelativePath;
    let targetAbs = newPath;
    try {
      const response = await tauriAPI.relocateVaultEntry({
        vaultPath: settings.vaultPath,
        kind: 'note',
        oldRelativePath: oldRel,
        newRelativePath,
      });
      if (response && typeof response === 'object' && typeof response.success === 'boolean') {
        if (!response.success) {
          failure = response.error ?? 'Could not move the note.';
        } else {
          targetRel = normalizeVaultRelativePath(response.newRelativePath || newRelativePath);
          targetAbs = response.newPath || absoluteVaultPath(targetRel);
          applied = true;
        }
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error ?? '');
      if (/^[A-Z_]+:/.test(message)) failure = message;
    }

    if (!applied && !failure) {
      // Browser/mock fallback (relocate_vault_entry unavailable) - keeps the
      // editor flush + rename_file ordering of the legacy flow.
      await relocateNote(note.path, targetAbs, async () => {
        const result = await tauriAPI.renameFile({ oldPath: note.path, newPath: targetAbs });
        if (!result.success) {
          if (!quiet) {
            await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not move the note.')), {
              title: 'Could not move note',
            });
          }
          throw new Error(result.error || 'Could not move note');
        }
      });
      applied = true;
    }

    if (!applied) {
      const message = failure ?? 'Could not move the note.';
      if (!quiet) {
        await alert(errorDialogMessage(createRawErrorDetails(message, 'Could not move the note.')), {
          title: 'Could not move note',
        });
      }
      throw new Error(message);
    }

    // Instant optimistic UI relocation: note path, active note, folder
    // "items" counts and editor save target all update before background work.
    applyLocalNoteRelocation(note.path, targetRel, note.title);
    await relocateNote(note.path, targetAbs, async () => {}, true).catch(() => {});
    revealFolder(normalizedTarget);

    const orderKey = `prism_order_${settings.vaultPath}`;
    const orderRaw = localStorage.getItem(orderKey);
    if (orderRaw) {
      try {
        const order: string[] = JSON.parse(orderRaw);
        const index = order.findIndex((p) => pathToNoteKey(p) === pathToNoteKey(note.path));
        if (index !== -1) {
          order[index] = targetAbs;
          localStorage.setItem(orderKey, JSON.stringify(order));
        }
      } catch {
        // Ignore malformed custom ordering data.
      }
    }
    appLogger.info(`Note moved: ${oldRel} -> ${targetRel}`);
  };

  // Move a folder by dragging it onto another folder or the vault root.
  const handleMoveFolderToFolder = async (folderPath: string, targetFolder: string) => {
    if (!settings.vaultPath) return;
    const source = normalizeVaultRelativePath(folderPath);
    const target = normalizeVaultRelativePath(targetFolder);
    if (!source || source === target || target.toLowerCase().startsWith(`${source.toLowerCase()}/`)) return;
    if (source.toLowerCase() === target.toLowerCase()) return;

    const leaf = baseNameOf(source);
    if (!leaf) return;
    const newRelativePath = target ? `${target}/${leaf}` : leaf;
    const newDepth = vaultFolderDepth(newRelativePath);
    if (newDepth > MAX_VAULT_FOLDER_DEPTH) {
      await alert(`Folders can be nested up to ${MAX_VAULT_FOLDER_DEPTH} levels deep.`, {
        title: 'Folder nesting limit',
      });
      return;
    }
    const knownFolders = folderEntriesRef.current.size
      ? Array.from(folderEntriesRef.current.keys())
      : foldersRef.current;
    if (knownFolders.some((f) => normalizeVaultRelativePath(f).toLowerCase() === newRelativePath.toLowerCase())) {
      await alert(`A folder named "${leaf}" already exists in that location.`, {
        title: 'Could not move folder',
      });
      return;
    }

    // Snapshot the active note's path before the optimistic folder move so we
    // can retarget the editor's delayed saves right after acknowledgement.
    const activeBefore = activeNoteRef.current;
    let activeRelocation: { oldPath: string; newPath: string } | null = null;
    if (activeBefore) {
      const activeAbsLower = pathToNoteKey(absoluteVaultPath(source));
      const activeRelLower = normalizeVaultRelativePath(activeBefore.relativePath || '').toLowerCase();
      const sourceLower = source.toLowerCase();
      if (
        pathToNoteKey(activeBefore.path).startsWith(`${activeAbsLower}/`) ||
        activeRelLower.startsWith(`${sourceLower}/`)
      ) {
        const suffixRel = activeRelLower.startsWith(`${sourceLower}/`)
          ? activeRelLower.slice(source.length + 1)
          : pathToNoteKey(activeBefore.path).slice(activeAbsLower.length + 1);
        const nextRel = suffixRel ? `${newRelativePath}/${suffixRel}` : newRelativePath;
        activeRelocation = { oldPath: activeBefore.path, newPath: absoluteVaultPath(nextRel) };
      }
    }

    let applied = false;
    let failure: string | null = null;
    let finalRel = newRelativePath;
    try {
      const response = await tauriAPI.relocateVaultEntry({
        vaultPath: settings.vaultPath,
        kind: 'folder',
        oldRelativePath: source,
        newRelativePath,
      });
      if (response && typeof response === 'object' && typeof response.success === 'boolean') {
        if (!response.success) failure = response.error ?? 'Could not move the folder.';
        else {
          finalRel = normalizeVaultRelativePath(response.newRelativePath || newRelativePath);
          applied = true;
        }
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error ?? '');
      if (/^[A-Z_]+:/.test(message)) failure = message;
    }

    if (!applied && !failure) {
      const result = await tauriAPI.renameFolder({
        vaultPath: settings.vaultPath,
        oldRelativePath: source,
        newRelativePath,
      });
      if (!result.success) failure = result.error ?? 'unknown error';
      else applied = true;
    }

    if (!applied) {
      await alert(errorDialogMessage(createRawErrorDetails(failure ?? 'unknown error', 'Could not move the folder.')), {
        title: 'Could not move folder',
      });
      return;
    }

    applyLocalFolderRelocation(source, finalRel);
    if (activeRelocation && activeNoteRef.current) {
      await relocateNote(activeRelocation.oldPath, activeNoteRef.current.path, async () => {}, true).catch(() => {});
    }
    appLogger.info(`Folder moved: ${source} -> ${finalRel}`);
  };

  // Plain note selection (sidebar/new/delete): never a block jump, so clear
  // any stale scrollRequest from a previous wiki-link traversal — otherwise
  // the Editor's jump effect would re-fire against the newly opened note.
  // Search results pass a blockId to jump directly to the matching block.
  const handleSelectNote = (note: NoteFile, blockId?: string | null) => {
    setScrollRequest(null);
    captureDeletedDraft();
    let live = notesByPathRef.current.get(pathToNoteKey(note.path)) ?? note;
    const pendingDraft = deletedActiveNoteRef.current;
    if (
      pendingDraft &&
      pathToNoteKey(pendingDraft.path) === pathToNoteKey(live.path) &&
      typeof pendingDraft.content === 'string' &&
      live.content !== pendingDraft.content
    ) {
      live = { ...live, content: pendingDraft.content };
    }
    activeNoteRef.current = live;
    setActiveNote(live);
    navigateWorkspace('editor', true);
    if (blockId) {
      setScrollRequest({ blockId, ts: Date.now() });
      appLogger.info(`Search result jump: ${note.title} #${blockId}`);
    }
    // At narrow widths the AI panel auto-expands and fills the workspace. Opening
    // a note should reveal it, not leave a 24px editor strip behind the chat.
    if (windowWidth < 1000 && showAICoPilot) {
      animatePanels();
      setPanelOverrides(null);
      setShowAICoPilot(false);
    }
    appLogger.info(`Note opened: ${note.title}`);
  };

  // Both single and double clicks preserve an open graph.
  const handleOpenNote = (note: NoteFile) => {
    handleSelectNote(note);
  };

  const handleOpenNoteInSplit = (note: NoteFile) => {
    setScrollRequest(null);
    captureDeletedDraft();
    let live = notesByPathRef.current.get(pathToNoteKey(note.path)) ?? note;
    const pendingDraft = deletedActiveNoteRef.current;
    if (
      pendingDraft &&
      pathToNoteKey(pendingDraft.path) === pathToNoteKey(live.path) &&
      typeof pendingDraft.content === 'string' &&
      live.content !== pendingDraft.content
    ) {
      live = { ...live, content: pendingDraft.content };
    }
    activeNoteRef.current = live;
    setActiveNote(live);
    syncWorkspaceState('split', 'editor+graph');
    focusPane('editor');
    appLogger.info(`Note opened in split view: ${note.title}`);
  };

  const findNoteByRef = (ref: string): NoteFile | null => {
    const raw = ref.trim();
    const wanted = raw.replace(/\.md$/i, '');
    if (!wanted) return null;
    const lower = wanted.toLowerCase();
    const normalized = lower.replace(/\\/g, '/');
    const byPath = notesByPathRef.current;
    const direct =
      byPath.get(pathToNoteKey(raw)) ??
      byPath.get(pathToNoteKey(`${raw}.md`)) ??
      byPath.get(pathToNoteKey(absoluteVaultPath(raw.replace(/\\/g, '/'))) ) ??
      byPath.get(pathToNoteKey(absoluteVaultPath(`${raw.replace(/\\/g, '/')}.md`)));
    if (direct) return direct;
    const loaded = notesRef.current;
    return (
      loaded.find((note) => pathToNoteKey(note.path) === pathToNoteKey(wanted)) ??
      loaded.find((note) => note.relativePath.toLowerCase() === lower) ??
      loaded.find((note) => note.relativePath.replace(/\\/g, '/').replace(/\.md$/i, '').toLowerCase() === normalized) ??
      loaded.find((note) => note.title.toLowerCase() === lower) ??
      loaded.find((note) => note.relativePath.replace(/\\/g, '/').split('/').pop()?.replace(/\.md$/i, '').toLowerCase() === normalized) ??
      null
    );
  };

  const handleOpenTitleInSplit = (ref: string) => {
    const note = findNoteByRef(ref);
    if (note) {
      handleOpenNoteInSplit(note);
      return;
    }
    void handleWikiLinkClick(ref);
  };

  const handleDuplicateNote = async (note: NoteFile) => {
    if (!settings.vaultPath) return;
    try {
      // The backend owns copy naming + exclusive creation. When this note is
      // open in the editor, send the live editor draft (not the last saved
      // text); otherwise let the backend copy the source file on disk.
      const active = activeNoteRef.current;
      let content: string | undefined;
      if (active && pathToNoteKey(active.path) === pathToNoteKey(note.path)) {
        const draft = currentEditorDraft();
        if (draft && pathToNoteKey(draft.path) === pathToNoteKey(note.path)) {
          content = draft.content;
        } else if (typeof active.content === 'string') {
          content = active.content;
        } else {
          content = notesByPathRef.current.get(pathToNoteKey(note.path))?.content ?? note.content;
        }
      }
      const entry = await tauriAPI.duplicateNote({
        vaultPath: settings.vaultPath,
        sourcePath: note.path,
        content: content ?? null,
      });
      if (!entry || typeof entry.path !== 'string' || !entry.path) {
        throw new Error('The backend did not return the duplicated note.');
      }
      const relativePath = normalizeVaultRelativePath(entry.relativePath || toVaultRelative(entry.path));
      const duplicated = snapshotNoteToNoteFile({ ...entry, relativePath });
      addLocalNoteEntry({
        ...duplicated,
        content: content ?? duplicated.content,
      });
      appLogger.info(`Note duplicated: ${note.title} -> ${relativePath}`);
    } catch (error) {
      await alert(errorDialogMessage(createRawErrorDetails(error, 'Could not duplicate the note.')), { title: 'Could not duplicate note' });
    }
  };

  // 10. Wiki link traversal & automatic connection note creation
  const handleWikiLinkClick = async (targetTitle: string, blockId?: string, line?: number) => {
    // Trim a trailing .md extension so [label](Note.md) resolves like [[Note]]
    const resolvedTitle = targetTitle.trim().replace(/\.md$/i, '');

    // Look for matching note (case-insensitive). An empty target means a
    // same-note link (e.g. [[#^block-id]] / [label](#^block-id)): resolve it
    // against the note that is currently open.
    let matched: NoteFile | null = null;
    if (resolvedTitle) {
      matched = findNoteByRef(targetTitle);
    } else if (activeNoteRef.current) {
      matched = activeNoteRef.current;
    }

    // Paged 1M-note mode: canonical backend reference resolution (also handles
    // duplicate titles and links to notes not loaded in the current page).
    if (!matched && resolvedTitle && settings.vaultPath) {
      let authoritative = false;
      try {
        const rawQuery = resolvedTitle.replace(/\\/g, '/');
        const relativeQuery = normalizeVaultRelativePath(toVaultRelative(rawQuery));
        const query = rawQuery.startsWith('/') || /^[A-Za-z]:\//.test(rawQuery)
          ? relativeQuery || rawQuery
          : resolvedTitle;
        const refs = await tauriAPI.resolveNoteRefs({
          vaultPath: settings.vaultPath,
          fromPath: activeNoteRef.current?.path ?? null,
          targets: [query],
        });
        if (Array.isArray(refs)) {
          authoritative = true;
          const ref = refs.find((entry) => entry && typeof entry.query === 'string') ?? refs[0];
          if (ref?.exists && ref.path) {
            const rel = normalizeVaultRelativePath(ref.relativePath || toVaultRelative(ref.path));
            matched =
              notesByPathRef.current.get(pathToNoteKey(ref.path)) ?? {
                path: ref.path,
                relativePath: rel,
                name: baseNameOf(rel),
                title: ref.title || resolvedTitle,
                updatedAt: 0,
              };
          }
        }
      } catch {
        // Command unavailable in browser mocks; fall through to local lookup.
      }
      // Legacy dictionary fallback only for small vaults (never pull the 1M
      // tuple dictionary just to navigate a link in a massive vault).
      if (!matched && !authoritative && totalVaultNotesRef.current <= 25_000) {
        try {
          const entries = await linkerService.getVaultDictionary();
          const wanted = resolvedTitle.toLowerCase();
          const paths = new Set<string>();
          for (const [path, label] of entries ?? []) {
            const pathLower = String(path ?? '').toLowerCase();
            const samePath = pathToNoteKey(String(path ?? '')) === pathToNoteKey(wanted);
            const labelLower = String(label ?? '').toLowerCase();
            const basename = pathLower.replace(/\\/g, '/').split('/').pop()?.replace(/\.md$/i, '') ?? '';
            if (!pathLower) continue;
            if (labelLower === wanted || samePath || basename === wanted) paths.add(path);
          }
          for (const path of paths) {
            const found = findNoteByRef(path);
            if (found) {
              matched = found;
              break;
            }
          }
        } catch { /* Title/path navigation still works while indexing is unavailable. */ }
      }
    }

    if (matched) {
      captureDeletedDraft();
      const live = notesByPathRef.current.get(pathToNoteKey(matched.path)) ?? matched;
      activeNoteRef.current = live;
      setActiveNote(live);
      navigateWorkspace('editor', true);
      if (blockId || line) {
        setScrollRequest({ blockId, line, ts: Date.now() });
        console.log('[nav] scrollRequest set', { blockId, line, note: live.title });
        appLogger.info(`Link navigation (block jump): ${live.title}${blockId ? ` #${blockId}` : ` line ${line}`}`);
      } else {
        console.log('[nav] plain note navigation (no block) ->', live.title);
        appLogger.info(`Link navigation: ${live.title}`);
      }
    } else {
      // Note doesn't exist yet! Ask user to create it (Obsidian connection model!)
      const confirmCreate = await confirm(
        `Note "${targetTitle}" does not exist yet.\nWould you like to create it and connect them?`,
        { title: 'Create connected note', confirmLabel: 'Create & connect' }
      );

      if (confirmCreate && settings.vaultPath) {
        const relativePath = normalizeVaultRelativePath(`${resolvedTitle || targetTitle}.md`);
        const initialContent = `# ${targetTitle}\n\nConnected from other notes...`;
        const result = await tauriAPI.createFile({
          vaultPath: settings.vaultPath,
          relativePath,
          content: initialContent,
        });

        if (result.success && result.fullPath) {
          const newPath = result.fullPath;
          const newNote: NoteFile = {
            path: newPath,
            relativePath,
            name: baseNameOf(relativePath),
            title: resolvedTitle || targetTitle,
            content: initialContent,
            updatedAt: Math.floor(Date.now() / 1000),
          };
          addLocalNoteEntry(newNote);
          appLogger.info(`Connected note created via link: ${targetTitle} (${newPath})`);
          activeNoteRef.current = newNote;
          setActiveNote(newNote);
          navigateWorkspace('editor', true);
        } else {
          await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not create the connected note.')), {
            title: 'Could not create connected note',
          });
          appLogger.error(`Failed to create connected note: ${targetTitle}`, new Error(result.error));
        }
      }
    }
  };

  // A citation clicked in a chat answer.
  const openCitationRef = useRef(handleWikiLinkClick);
  openCitationRef.current = handleWikiLinkClick;
  useEffect(() => {
    const open = (event: Event) => {
      const { path, blockId, line } = (event as CustomEvent<{ path: string; blockId?: string; line?: number }>).detail;
      void openCitationRef.current(path, blockId, line);
    };
    window.addEventListener('prism-open-citation', open);
    return () => window.removeEventListener('prism-open-citation', open);
  }, []);

  // Open any note by path/title/reference, including notes whose sidebar page
  // has not been loaded into the local `notes` array (paged vaults).
  const openNoteByRef = async (rawRef: string): Promise<NoteFile | null> => {
    const clean = String(rawRef ?? '').trim();
    if (!clean) return null;
    let note = findNoteByRef(clean);
    if (!note && settings.vaultPath) {
      try {
        const rawQuery = clean.replace(/\\/g, '/');
        const relativeQuery = normalizeVaultRelativePath(toVaultRelative(rawQuery));
        const query = rawQuery.startsWith('/') || /^[A-Za-z]:\//.test(rawQuery)
          ? relativeQuery || rawQuery
          : clean.replace(/\.md$/i, '');
        const refs = await tauriAPI.resolveNoteRefs({
          vaultPath: settings.vaultPath,
          fromPath: activeNoteRef.current?.path ?? null,
          targets: [query],
        });
        const ref = Array.isArray(refs)
          ? (refs.find((entry) => entry && typeof entry.query === 'string') ?? refs[0])
          : null;
        if (ref?.exists && ref.path) {
          const rel = normalizeVaultRelativePath(ref.relativePath || toVaultRelative(ref.path));
          note =
            notesByPathRef.current.get(pathToNoteKey(ref.path)) ?? {
              path: ref.path,
              relativePath: rel,
              name: baseNameOf(rel),
              title: ref.title || clean.replace(/\.md$/i, ''),
              updatedAt: 0,
            };
        }
      } catch {
        // Command unavailable or failed: fall through to "not found".
      }
    }
    if (!note) return null;
    handleSelectNote(note);
    return note;
  };

  // Cross-surface chat navigation for the shared library. Either side drops a
  // request here; the target consumes it once (then clears it via callback).
  const [copilotOpenRequest, setCopilotOpenRequest] = useState<{ sessionId: string; ts: number } | null>(null);
  // An approved (or undone) agent edit mutated the vault outside the normal
  // save flow: refresh from the paged snapshot (incremental deltas also arrive
  // on vault-tree-delta) and reload the graph. Never calls index_vault on a
  // massive vault.
  const handleAgentVaultChanged = async (_affectedPath?: string) => {
    const applied = await refreshVaultFromSnapshot();
    if (!applied && !massiveVaultRef.current) await fetchNotes();
    await loadGraph();
  };

  useEffect(()=>{sharedStudy.setContext(settings.vaultPath,activeNote?.relativePath??null,selectedFolder);},[settings.vaultPath,activeNote?.relativePath,selectedFolder]);
  useEffect(()=>{const refresh=()=>{void handleAgentVaultChanged();};window.addEventListener('agent-vault-changed',refresh);return()=>window.removeEventListener('agent-vault-changed',refresh);},[settings.vaultPath]);

  // Full-app agent controller bridge: navigation, note open/close, panels and
  // modals are scriptable by the agent's ui_* tools. The live ref always points
  // at the latest render's handlers/state.
  const appBridgeLiveRef = useRef<Record<string, any>>({});
  appBridgeLiveRef.current = {
    layout,
    activeNote,
    notes,
    note: activeNote,
    selectedFolder,
    sidebarCollapsed,
    showAICoPilot,
    isIngestionHidden,
    isSettingsOpen,
    isIngestModalOpen,
    settingsInitialSection,
    setLayout,
    setSplitPair,
    setActiveNote,
    setScrollRequest,
    setSidebarCollapsed,
    setShowAICoPilot,
    setIngestionHidden,
    navigateWorkspace,
    handleSelectNote,
    openNoteByRef,
    handleNewNote,
    handleNewFolder,
    openSettings,
    setIsSettingsOpen,
    setIsIngestModalOpen,
    setGraphModeRequest,
  };
  useEffect(() => appController.registerAppBridge({
    navigate: async (page, options) => {
      const live = appBridgeLiveRef.current;
      await loadViewsFor(page);
      if (page === 'settings') {
        const tab = options?.settingsTab;
        const valid: SectionId[] = ['general', 'ai', 'appearance', 'graph', 'editor', 'linking', 'system'];
        live.openSettings(valid.includes(tab as SectionId) ? tab as SectionId : 'general');
        return;
      }
      if (page === 'notes') live.setLayout('editor');
      else if (page === 'graph') live.setLayout('graph');
      else if (page === 'graph3d') { live.setLayout('graph'); live.setGraphModeRequest({ mode: '3d', ts: Date.now() }); }
      else if (page === 'split') { live.setSplitPair('editor+graph'); live.setLayout('split'); }
      else if (page === 'notebook') live.setLayout('notebook');
      else if (page === 'topics') live.setLayout('topics');
    },
    openNote: async (ref) => {
      const live = appBridgeLiveRef.current;
      const candidates = [ref.path, ref.relativePath, ref.title, ref.note]
        .filter((value): value is string => typeof value === 'string' && value.trim().length > 0)
        .map((value) => value.trim());
      if (!candidates.length) throw new Error('A note title or path is required.');
      const wanted = candidates.map((value) => value.toLowerCase());
      const list = live.notes as NoteFile[];
      const find = (matcher: (note: NoteFile) => boolean) => list.find(matcher);
      const normalize = (value: string) => value.replace(/\\/g, '/').replace(/\.md$/i, '').toLowerCase();
      let note: NoteFile | undefined;
      for (const needle of wanted) {
        note = find((candidate) =>
          pathToNoteKey(candidate.path) === pathToNoteKey(needle) ||
          candidate.relativePath.toLowerCase() === needle ||
          candidate.title.toLowerCase() === needle ||
          candidate.title.toLowerCase() === needle.replace(/\.md$/i, '') ||
          normalize(candidate.relativePath) === normalize(needle)
        );
        if (note) break;
      }
      if (note) {
        live.handleSelectNote(note);
        return { note: { path: note.path, title: note.title } };
      }
      for (const candidate of candidates) {
        const opened = await live.openNoteByRef(candidate) as NoteFile | null;
        if (opened) return { note: { path: opened.path, title: opened.title } };
      }
      throw new Error(`Note "${ref.title ?? ref.path ?? ref.relativePath ?? ref.note}" was not found.`);
    },
    closeNote: async () => {
      const live = appBridgeLiveRef.current;
      live.setActiveNote(null);
      live.setScrollRequest(null);
    },
    setSidebarOpen: async (open) => {
      const live = appBridgeLiveRef.current;
      live.setSidebarCollapsed(!open);
    },
    setPanel: async (panel, open) => {
      const live = appBridgeLiveRef.current;
      if (panel === 'sidebar') live.setSidebarCollapsed(!open);
      else if (panel === 'aiAssistant') {
        if (open) await AssistantWorkspace.preload().catch(() => {});
        live.setShowAICoPilot(open);
      }
      else if (panel === 'ingestionLogs') live.setIngestionHidden(!open);
      else throw new Error(`Panel "${panel}" is handled by another surface.`);
    },
    openModal: async (modal, payload = {}) => {
      const live = appBridgeLiveRef.current;
      await loadViewsFor(modal === 'new_notebook' ? 'notebook' : modal);
      if (modal === 'ingest') live.setIsIngestModalOpen(true);
      else if (modal === 'settings') {
        const tab = String(payload.section ?? payload.tab ?? payload.settingsTab ?? 'general');
        const valid: SectionId[] = ['general', 'ai', 'appearance', 'graph', 'editor', 'linking', 'system'];
        live.openSettings(valid.includes(tab as SectionId) ? tab as SectionId : 'general');
      } else if (modal === 'new_note') {
        await live.handleNewNote(typeof payload.folder === 'string' ? payload.folder : live.selectedFolder);
      } else if (modal === 'new_folder') {
        await live.handleNewFolder();
      } else if (modal === 'new_notebook') {
        live.setLayout('notebook');
        await new Promise<void>((resolve) => window.setTimeout(resolve, 80));
        return appController.executeTool('ui_notebook_action', { action: 'create', ...payload });
      } else {
        throw new Error(`Modal "${modal}" is handled by the editor.`);
      }
    },
    closeModal: async (modal) => {
      const live = appBridgeLiveRef.current;
      if (!modal || modal === 'settings') live.setIsSettingsOpen(false);
      if (!modal || modal === 'ingest') live.setIsIngestModalOpen(false);
    },
    getState: () => {
      const live = appBridgeLiveRef.current;
      const active = live.activeNote as NoteFile | null;
      const openModals: string[] = [];
      if (live.isSettingsOpen) openModals.push('settings');
      if (live.isIngestModalOpen) openModals.push('ingest');
      return {
        layout: live.layout,
        activeLayout: live.layout,
        activeNote: active ? { path: active.path, title: active.title, relativePath: active.relativePath } : null,
        openModals,
        panels: {
          sidebar: !live.sidebarCollapsed,
          aiAssistant: live.showAICoPilot && live.layout !== 'notebook',
          ingestionLogs: !live.isIngestionHidden,
        },
        activeSettingsTab: live.isSettingsOpen ? live.settingsInitialSection : null,
      };
    },
  }), []);

  // Nothing to show under the splash yet. The 15s limit above still reveals the
  // app if the settings never arrive.
  if (!settingsLoaded && isBooting) return null;

  return (
    <DocumentImports folders={folders} vaultPath={settings.vaultPath} key={settings.vaultPath} request={documentReviewRequest?.vault === settings.vaultPath ? documentReviewRequest : null} onPublished={() => { void handleAgentVaultChanged(); }} onRequestHandled={() => setDocumentReviewRequest(null)}>
    <RuntimeActivity>
    <ModelServiceRecovery key={settings.vaultPath} />
    <TraceProvider notes={notes} activeNote={activeNote} layout={layout} onAutoOpen={(target) => navigateWorkspace(target)}>
    <div className="liquid-gloss-app flex flex-col h-screen w-screen bg-base text-slate-100 font-sans overflow-hidden">
      {settings.appearance.backgroundEnvironment !== 'none' && (
        <Suspense fallback={null}>
          <AppBackdrop
            scene={settings.appearance.backgroundEnvironment}
            dark={settings.appearance.themeMode !== 'light'}
            pureBlack={settings.appearance.themeMode !== 'light' && settings.appearance.darkVariant === 'pure-black'}
            accent={settings.appearance.accentColor}
          />
        </Suspense>
      )}
      {/* The live app shell mounts behind the splash as soon as boot completes
          (or the reveal starts), while the splash stays overlaid on top.
          This lets the shell crossfade in from blur + scale instead of cutting
          abruptly from a dead black frame. */}
      {(!isBooting || splashReveal) && (
        <div
          className="app-shell-reveal flex flex-col flex-1 min-h-0"
          data-revealed={splashSettled ? 'settled' : splashReveal ? 'true' : 'false'}
          // Hidden behind the splash until the reveal starts: no focus, no
          // keyboard input and no screen-reader access to the shell meanwhile.
          inert={!splashReveal ? true : undefined}
        >
          {/* Custom frameless-window titlebar: drag region + view tabs + window controls */}
          <TitleBar
            appIcon={settings.appearance.appIcon}
            themeMode={settings.appearance.themeMode}
            layout={layout}
            onLayoutChange={navigateWorkspace}
            showAI={showAICoPilot && layout !== 'notebook'}
            onToggleAI={() => { animatePanels(); setPanelOverrides(null); setShowAICoPilot(!showAICoPilot); }}
            onNewNote={handleNewNote}
            onNewFolder={handleNewFolder}
            onOpenPrism={handleSelectVault}
            onIngestContent={() => setIsIngestModalOpen(true)}
            onSettings={() => openSettings()}
            onReload={() => tauriAPI.relaunchApp()}
            onToggleIngestionLogs={() => {
              setIngestionHidden(!isIngestionHidden);
            }}
            onToggleSidebar={toggleSidebar}
            sidebarVisible={!panels.rail}
          />

      <div ref={setLayoutElement} data-dragging={panelDragging || undefined} data-animate={panelAnimating || undefined} className={`liquid-gloss-layout sidebar-layout flex flex-1 min-h-0 overflow-hidden ${isRounded ? 'p-2' : ''}`}>
      {/* Sidebar navigation (collapsible) */}
      <div className="sidebar-shell vault-shell" style={{ width: panels.vaultWidth }}>
      <div hidden={!panels.rail}>
        <div
          data-region="sidebar"
          className="sidebar-collapsed-rail shrink-0 h-full w-11 border-r border-slate-900 bg-panel flex flex-col items-center py-3 gap-2 select-none"
        >
          <button
            onClick={toggleSidebar}
            className="p-2 rounded-md text-slate-400 hover:text-brand-400 hover:bg-slate-900 transition-colors"
            title={!sidebarCollapsed && panels.rail ? "Vault expands when the window has more space" : "Expand sidebar"}
            disabled={!sidebarCollapsed && panels.rail}
          >
            <PanelLeftOpen className="w-5 h-5" />
          </button>
          {settings.vaultPath && (
            <ResearchMenuButton
              onResearch={handleSidebarResearch}
              className="p-2 rounded-md text-slate-400 hover:text-brand-400 hover:bg-slate-900 transition-colors"
            />
          )}
          <JobsButton />
        </div>
      </div>
        <div className="vault-expanded" inert={panels.rail} aria-hidden={panels.rail} style={{ visibility: panels.rail ? 'hidden' : undefined }}>
          <MaterialSurface className="liquid-gloss-sidebar sidebar-content h-full">
          <Sidebar
            notes={notes}
            folders={folders}
            reveal={folderReveal} onSelectFolder={setSelectedFolder}
            activeNote={activeNote}
            onSelectNote={handleSelectNote}
            onNewNote={handleNewNote}
            onNewFolder={handleNewFolder}
            onDeleteFolder={handleDeleteFolder}
            onRenameFolder={handleRenameFolder}
            onDeleteNote={handleDeleteNote}
            onRenameNote={handleRenameNote}
            onMoveNote={handleMoveNote}
            onMoveNoteToFolder={handleMoveNoteToFolder}
            onMoveFolderToFolder={handleMoveFolderToFolder}
            vaultPath={settings.vaultPath}
            onSelectVault={handleSelectVault}
            onRefresh={() => fetchNotes(undefined, { rescan: true })}
            onRunIngest={() => setIsIngestModalOpen(true)}
            isIngesting={isIngesting}
            onOpenSettings={() => openSettings()}
            onCollapse={toggleSidebar}
            onOpenNote={handleOpenNote}
            onOpenNoteInSplit={handleOpenNoteInSplit}
            notebooks={notebooks}
            isNoteInNotebook={isNoteInNotebook}
            onToggleNoteInNotebook={handleToggleNoteInNotebook}
            onCreateNotebookWithNote={handleCreateNotebookWithNote}
            onResearch={handleSidebarResearch}
            onDuplicateNote={handleDuplicateNote}
            onMoveNoteDialog={setMoveTarget}
            statusText={settings.appearance.sidebarStatusText}
            appIcon={settings.appearance.appIcon}
            themeMode={settings.appearance.themeMode}
            themeStyle={settings.appearance.themeStyle}
            searchRequest={sidebarSearchRequest}
            onShowTagInGraph={showTopicInGraph}
            onShowSearchInGraph={() => { setSelectedFolder(''); setLayout('graph'); }}
            sourceChooserMode={layout === 'notebook' && notebookSourceChooser.enabled}
            notebookId={notebookSourceChooser.notebookId}
            notebookTitle={notebookSourceChooser.notebookTitle}
            notebookSourceCount={notebookSourceChooser.selectedSourceIds.size}
            selectedSourceIds={notebookSourceChooser.selectedSourceIds}
            sourceIdByPath={notebookSourceChooser.sourceIdByPath}
            selectedSourcePaths={notebookSourceChooser.selectedSourcePaths}
            onToggleNoteSource={handleToggleNoteSource}
            webSources={notebookSourceChooser.webSources}
            onPreviewNotebookSource={previewNotebookSource}
            onRemoveNotebookSource={removeNotebookSource}
            highlightedSourcePaths={activeHighlightedPaths}
            folderEntries={folderEntries}
            folderNextOffsets={folderNextOffsets}
            folderLoading={folderLoading}
            onExpandFolder={handleExpandFolder}
            onLoadMoreNotes={handleLoadMoreFolderNotes}
            sourcesReveal={sourcesReveal}
            onRequestSourceIdsForPaths={requestSourceIdsForPaths}
            resolveFolderSourceIds={resolveFolderSourceIds}
            onToggleFolderSource={toggleFolderSource}
            onVisibleFoldersChange={handleVisibleFoldersChange}
            sourceInvalidation={sourceInvalidation}
          />
          </MaterialSurface>
        </div>
        {!panels.rail && <ResizeHandle direction="horizontal" label="Resize Vault sidebar" value={panels.vaultWidth} min={180} max={panels.vaultMax}
          onResize={() => {}} onValueChange={w => changePanelWidth('vault', w)}
          onResizeStart={() => { setPanelDragging(true); setPanelAnimating(false); }} onResizeEnd={(w, changed) => finishPanelResize('vault', w, changed)} className="sidebar-resizer-right" />}
      </div>

      {/* Primary Workspace Panel */}
      <div className="workspace-shell" inert={expandedAI} aria-hidden={expandedAI} style={{ width: panels.workspaceWidth, marginLeft: expandedAI ? 0 : layoutSize.gap }}>
      <MaterialSurface className="min-w-0 flex flex-col h-full overflow-hidden" as="div">
      <div data-region="workspace" className="flex-1 min-w-0 flex flex-col h-full overflow-hidden">
        {deletedActiveNote && (
          <div
            role="alert"
            data-note-deleted-banner=""
            className="flex items-center gap-2 border-b border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-100"
          >
            <span className="min-w-0 flex-1 truncate">
              {activeNote && pathToNoteKey(deletedActiveNote.path) === pathToNoteKey(activeNote.path)
                ? `“${deletedActiveNote.title}” was deleted on disk. Your unsaved text is still here.`
                : `“${deletedActiveNote.title}” was deleted on disk. Your unsaved draft is kept.`}
            </span>
            <button
              type="button"
              className="rounded border border-amber-400/50 px-2 py-1 font-medium hover:bg-amber-400/20"
              onClick={() => { void handleRestoreDeletedNote(); }}
            >
              Restore
            </button>
            <button
              type="button"
              className="rounded border border-amber-400/30 px-2 py-1 hover:bg-amber-400/10"
              onClick={handleDiscardDeletedNote}
            >
              Discard
            </button>
          </div>
        )}

        {/* Workspace Main Panels */}
        <div className="workspace-panels relative flex-1 flex min-w-0 min-h-0 overflow-hidden">
          <PdfWorkspace vaultPath={settings.vaultPath} notePath={activeNote?.path} />
          
          <NoteGraphWorkspace
            showEditor={showEditorPane}
            showGraph={showGraphPane}
            showTopics={showTopicsPane}
            onClose={handleClosePane}
            editor={paneControls => showEditorPane && (
            <ErrorBoundary fallbackTitle="Editor Component Crashed">
              <Editor
                note={activeNote}
                allNotes={notes}
                vaultPath={settings.vaultPath}
                settings={settings}
                onSaveContent={handleSaveContent}
                paneControls={paneControls}
                onEditorModeChange={mode => {
                  void handleSaveSettings({ ...settings, editor: { ...settings.editor, defaultMode: mode } }).catch(e => {
                    if (e instanceof SettingsApplyError) {
                      toast.error('Editor preference saved. Semantic search is unavailable.', {
                        key: 'embedding-error',
                        title: 'Semantic search unavailable',
                      });
                      return;
                    }
                    return alert(String(e), { title: 'Could not save editor preference' });
                  });
                }}
                onWikiLinkClick={handleWikiLinkClick}
                onContentSynced={handleContentSynced}
                vaultNoteCount={totalVaultNotes}
                scrollRequest={scrollRequest}
                semanticRefreshToken={semanticTick}
                isLoadingContent={Boolean(
                  activeNote &&
                    typeof activeNote.content !== 'string' &&
                    !(noteLoadError && noteLoadErrorPath === activeNote.path),
                )}
                loadError={
                  activeNote && noteLoadError && noteLoadErrorPath === activeNote.path
                    ? noteLoadError
                    : null
                }
                onRetryLoad={retryLoadNote}
                onVaultChanged={() => {
                  void refreshVaultFromSnapshot().then((applied) => {
                    if (!applied && !massiveVaultRef.current) void fetchNotes();
                  });
                  loadGraph();
                }}
              />
            </ErrorBoundary>
            )}
            // The graph view loads topic groups on mount, so it waits for the splash.
            graph={paneControls => showGraphPane && splashGone && (
            <GraphViewContainer
              key={`${settings.appearance.themeStyle}|${settings.appearance.themeMode}|${settings.appearance.darkVariant ?? 'default'}`}
              graphData={graphData} notes={notes} folders={folders} onSelectFolder={revealFolder}
              vaultPath={settings.vaultPath} graphVersion={graphVersion}
              vaultNoteCount={graphVaultPath !== null && vaultPathsEqual(graphVaultPath, settings.vaultPath) ? totalVaultNotes : 0}
              onSelectTopic={handleGraphSelectTopic}
              onViewTopicView={showTopicView}
              onSearchTag={searchTopicInSidebar}
              onSearchSidebar={searchSidebar}
              onOpenNoteInSplit={handleOpenTitleInSplit}
              onFindRelatedNotesInAI={findRelatedNotesInAI}
              notebooks={notebooks}
              isNoteInNotebook={isNoteInNotebook}
              onToggleNoteInNotebook={handleToggleNoteInNotebook}
              onCreateNotebookWithNote={handleCreateNotebookWithNote}
              notebookActive={!!notebookSourceChooser.notebookId}
              focusTopic={graphTopicFocus}
              modeRequest={graphModeRequest}
              activeNote={graphActiveNote}
              onSelectNoteByTitle={handleWikiLinkClick}
              onClose={paneControls.split ? paneControls.close : undefined}
              backgroundPattern={settings.appearance.backgroundPattern}
              defaultGraphMode={settings.appearance.defaultGraphMode}
              persistNodePositions={settings.linking.persistNodePositions}
              autoRotateOnLoad={settings.appearance.autoRotateOnLoad}
              autoRotateSpeed={settings.appearance.autoRotateSpeed}
              labelQuality={settings.appearance.labelQuality}
              nodeColor={settings.appearance.graphNodeColor}
              accentColor={settings.appearance.accentColor}
              graphBackdrop={resolveGraphBackdrop(settings.appearance)}
              themeStyle={settings.appearance.themeStyle}
              themeMode={settings.appearance.themeMode}
              darkVariant={settings.appearance.darkVariant ?? 'default'}
              graph3dStyle={settings.appearance.graph3dStyle}
              brainDisplay={settings.appearance.brainDisplay}
              brainNodeSize={settings.appearance.brainNodeSize ?? 1}
              onSelectGraph3dStyle={handleSelectGraph3dStyle}
              neuralShowBlocks={settings.appearance.neuralShowBlocks ?? false}
              neuralGlow={settings.appearance.neuralGlow ?? false}
              neuralPalette={settings.appearance.neuralPalette ?? 'prism-cyan'}
              onNeuralShowBlocksChange={handleNeuralShowBlocksChange}
              onNeuralGlowChange={handleNeuralGlowChange}
              onNeuralPaletteChange={handleNeuralPaletteChange}
              onRequestBrain3D={handleRequestBrain3D}
              graphBioluminescence={settings.appearance.graphBioluminescence ?? true}
            />
            )}
            topics={paneControls => showTopicsPane && (
              <TopicsView
                vaultPath={settings.vaultPath}
                onWikiLinkClick={handleWikiLinkClick}
                onViewInGraph={showTopicInGraph}
                onSearchTag={searchTopicInSidebar}
                onOpenNoteInSplit={handleOpenTitleInSplit}
                onVaultChanged={() => {
                  void refreshVaultFromSnapshot().then((applied) => {
                    if (!applied && !massiveVaultRef.current) void fetchNotes();
                  });
                  void loadGraph();
                }}
                focusTag={topicsFocusTag}
                splitControls={paneControls}
              />
            )}
          />

          {(notebookVisited || layout === 'notebook') && (
            <div className="flex-1 min-w-0 h-full" style={{ display: layout === 'notebook' ? undefined : 'none' }}>
              <ErrorBoundary fallbackTitle="Notebook encountered an error">
                <StudyWorkspace config={settings.omniRoute} modelPicker={chatModelPicker} onVaultChanged={handleAgentVaultChanged} onConfigChange={handleProviderConfigChange} unsavedPaths={studyUnsavedPaths} key={settings.vaultPath} vaultPath={settings.vaultPath}
                  workspaceOpen={layout === 'notebook'}
                  sourceInvalidation={sourceInvalidation}
                  onImport={() => setIsIngestModalOpen(true)} onOpenSettings={() => openSettings('ai')}
                  onSourceChooserStateChange={handleSourceChooserState}
                  registerSourceChooserActions={registerSourceChooserActions}
                  onRevealSourcesSidebar={revealSourcesSidebar}
                  researchRequest={notebookResearchRequest}
                  onResearchRequestHandled={clearNotebookResearchRequest}
                  onNotebookOpenChange={setNotebookIsOpen}
                  onOpenNote={path => { void openNoteByRef(path); }} />
              </ErrorBoundary>
            </div>
          )}
        </div>
      </div>
      </MaterialSurface>

      </div>
      {/* AI Co-Pilot chat bar right sidebar (separate floating card) */}
      {layout !== 'notebook' && (
        <div className="sidebar-shell ai-shell" inert={!showAICoPilot} aria-hidden={!showAICoPilot} style={{ width: panels.aiWidth, marginLeft: showAICoPilot ? layoutSize.gap : 0, visibility: showAICoPilot || panelAnimating ? undefined : 'hidden' }}>
          {showAICoPilot && !expandedAI && <ResizeHandle direction="horizontal" label="Resize AI sidebar" value={panels.aiWidth} min={280} max={panels.aiMax} sign={-1}
            onResize={() => {}} onValueChange={w => changePanelWidth('ai', w)}
            onResizeStart={() => { setPanelDragging(true); setPanelAnimating(false); }} onResizeEnd={(w, changed) => finishPanelResize('ai', w, changed)} className="sidebar-resizer-left" />}
          <div className="ai-panel-clip">
          <MaterialSurface className="h-full ai-panel sidebar-content">
          <AssistantWorkspace wanted={showAICoPilot} expanded={expandedAI} autoExpanded={windowWidth < 1000} onExpand={toggleAIExpansion} onCollapse={closeAI} config={settings.omniRoute} onConfigChange={handleProviderConfigChange} modelPicker={chatModelPicker} onVaultChanged={handleAgentVaultChanged} key={settings.vaultPath} vaultPath={settings.vaultPath} openRequest={copilotOpenRequest}
            onConsumed={() => setCopilotOpenRequest(null)}
            onOpenSettings={() => openSettings('ai')}
            onViewTraceInGraph={() => {
              navigateWorkspace(activeNote ? 'split' : 'graph');
              requestAnimationFrame(() => requestAnimationFrame(() => {
                document.querySelector<HTMLElement>('[data-workspace-pane="graph"]')?.focus();
              }));
            }} />
        </MaterialSurface>
        </div>
        </div>
      )}

      </div>

      {researchPopup && researchPopup.vault === settings.vaultPath && (
        <ResearchDialog
          key={researchPopup.vault}
          open={researchPopup.open}
          vaultPath={researchPopup.vault}
          request={researchPopup}
          collections={notebooks}
          returnFocus={researchReturnRef.current}
          onClose={closeResearchPopup}
          onOpenNote={path => { void openNoteByRef(path); }}
          onOpenSettings={() => openSettings('ai')}
          onVaultChanged={() => { void handleAgentVaultChanged(); }}
          onAdded={persistNotebookUpdate}
        />
      )}

      {/* Full-screen Settings page */}
      <SettingsPage
        isOpen={isSettingsOpen}
        onClose={() => setIsSettingsOpen(false)}
        settings={settings}
        onSave={handleSaveSettings}
        initialSection={settingsInitialSection}
      />

      {/* Ingest Modal overlay */}
      <IngestModal
        key={settings.vaultPath}
        folders={folders} initialFolder={selectedFolder}
        isOpen={isIngestModalOpen}
        onClose={() => setIsIngestModalOpen(false)}
        onIngest={handleRunIngest}
        visionConfigured={hasConfiguredVisionModel(settings)}
      />

      <BatchImportReview
        batch={batchReview}
        onClose={() => setBatchReview(null)}
        onReview={(id) =>
          setDocumentReviewRequest({ id, ts: Date.now(), vault: settings.vaultPath })
        }
        onPublished={() => {
          void handleAgentVaultChanged();
        }}
      />

      {/* Persistent, reopenable ingestion log (minimizable badge + drawer) */}
      <IngestionLogPanel settingsOpen={isSettingsOpen} />

      {/* Panel-scoped context menus (declarative items on contextMenuBus). */}
      {moveTarget&&<MoveNoteDialog key={settings.vaultPath} folders={folders} initial={moveTarget.relativePath.split('/').slice(0,-1).join('/')} onClose={()=>setMoveTarget(null)} onMove={folder=>handleMoveNoteToFolder(moveTarget,folder,true)}/>}
      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={contextMenu.items}
          ariaLabel={contextMenu.ariaLabel}
          trigger={contextMenu.trigger ?? undefined}
          onClose={closeContextMenu}
        />
      )}
        </div>
      )}

      <UpdateBanner />
      <AgentHud />
      <ToastCenter />
    </div>
    </TraceProvider>
    </RuntimeActivity>
    </DocumentImports>
  );
}
