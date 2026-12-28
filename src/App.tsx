import { PdfWorkspace } from './components/editor/PdfWorkspace';
import { noteGraph } from './services/folderGraph';
import { MoveNoteDialog } from './components/FolderPicker';
import { relocateNote } from './services/editorRelocation';
import { StudyWorkspace } from './components/study/StudyWorkspace';
import { AssistantWorkspace } from './components/study/AssistantWorkspace';
import { activeSharedChat, sharedStudy, study, type Collection } from './services/study';
import { ModelServiceRecovery } from './components/ModelServiceRecovery';
import { TraceProvider } from './components/trace/TraceProvider';
import { traceRuntime } from './services/traceRuntime';
import { AgentHud } from './components/AgentHud';
import { appController } from './services/appController';
import {
  DEFAULT_SETTINGS,
  MIN_LIQUID_GLASS_OPACITY,
  MIN_LIQUID_GLASS_PANEL_OPACITY,
} from './defaultSettings';
import { migrateEditorMode, migrateGlossEffects, migrateLegacyGoogleModel, migrateSimilarityThreshold } from './services/settingsMigration';
import React, { useState, useEffect, useMemo, useRef, useCallback } from 'react';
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
import { Editor } from './components/Editor';
import { ErrorBoundary } from './components/ErrorBoundary';
import { GraphViewContainer } from './components/GraphViewContainer';
import { TopicsView } from './components/TopicsView';
import type { ChatModelPicker } from './components/study/SharedChat';
import type { ModelPickerOption } from './components/ui/ModelPicker';
import { SettingsPage, type SectionId } from './components/SettingsPage';
import { IngestModal, type IngestRequest } from './components/IngestModal';
import { BatchImportReview } from './components/BatchImportReview';
import { IngestionLogPanel } from './components/IngestionLogPanel';
import { useIngestion } from './services/ingestionStore';
import { AppSettings, SettingsApplyError, NoteFile, GraphNode, GraphLink, GraphPayload, tauriAPI } from './types';
import type { CustomFontEntry, LocalLlmTierId, LocalLlmTierStatus } from './types';
import { localLlmStatus } from './services/localLlm';
import { applyTypographySettings, listCustomFonts, loadCustomFontsIntoDocument } from './services/fonts';
import { listen } from '@tauri-apps/api/event';
import { linkerService } from './services/linkerService';
import { knowledge } from './services/knowledge';
import { backfillEmbeddings, generateAndStoreEmbedding, generateAndStoreBlockEmbeddings } from './services/semantic';
import { appLogger } from './services/appLogger';
import { syncNoteTitle, noteTitleMatches } from './utils/formatter';
import { applyAccentColor } from './utils/accentColor';
import { applyWindowIcon } from './services/appIcon';
import { NoteGraphWorkspace } from './components/NoteGraphWorkspace';
import { ResizeHandle } from './components/ResizeHandle';
import { sidebarLayout, savedPanelWidth } from './utils/sidebarLayout';
import './components/sidebar-panels.css';
import { ContextMenu } from './components/ContextMenu';
import { useDialog } from './components/DialogProvider';
import { TitleBar } from './components/TitleBar';
import { MaterialSurface } from './components/MaterialSurface';
import { createErrorDetails, createRawErrorDetails, errorDialogMessage } from './utils/errors';

import { documents, type BatchPrepareResult } from './services/documents';
import { DocumentImports } from './components/DocumentImports';
import { RuntimeActivity, JobsButton } from './components/RuntimeActivity';
import { SplashScreen } from './components/SplashScreen';
import { UpdateBanner } from './components/UpdateBanner';
import { PanelLeftOpen } from './components/icons';
import { ToastCenter } from './components/ui/ToastCenter';
import { toast } from './services/toast';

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
// Applied `[[wikilink]]` signature: saves that leave the link set unchanged
// (ordinary prose edits) must not trigger a graph reload.
function appliedLinksSignature(content: string): string {
  return (content.match(/\[\[[^\]]*\]\]/g) ?? []).sort().join('\u0001');
}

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
}

interface VaultIndexBatchPayload {
  vaultPath: string;
  files: NoteFile[];
  processed: number;
  total: number;
}

interface VaultIndexingState {
  active: boolean;
  phase: string;
  processed: number;
  total: number;
  error: string | null;
}

/** Large vaults skip the sequential read+rewrite startup H1 pass. */
const H1_SYNC_MAX_NOTES = 2000;

/** Above this note count semantic backfill is opt-in/scoped, never automatic. */
const SEMANTIC_AUTO_BACKFILL_MAX_NOTES = 5000;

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

export default function App() {
  // Prism's own dialog system (replaces native alert/confirm/prompt).
  const { alert, confirm, prompt } = useDialog();
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [notes, setNotes] = useState<NoteFile[]>([]);
  const notesRef = useRef<NoteFile[]>([]);
  notesRef.current = notes;
  const vaultPathRef = useRef(settings.vaultPath);
  vaultPathRef.current = settings.vaultPath;
  // Large vaults (>5k notes) switch the sidebar to server-paged queries and
  // never load the whole note list into renderer memory.
  const [largeVaultMode, setLargeVaultMode] = useState(false);
  const largeVaultModeRef = useRef(false);
  // Every folder under the vault (incl. empty ones), POSIX-style relative
  // paths, from the indexer — drives the sidebar's folder tree.
  const [selectedFolder,setSelectedFolder]=useState('');
  const [moveTarget,setMoveTarget]=useState<NoteFile|null>(null);
  const [folderReveal,setFolderReveal]=useState<{path:string;ts:number}|null>(null);
  const revealFolder=(path:string)=>{setSelectedFolder(path);setSidebarCollapsed(false);setFolderReveal({path,ts:Date.now()});};
  const [folders, setFolders] = useState<string[]>([]);
  const [vaultIndexing, setVaultIndexing] = useState<VaultIndexingState>({
    active: false,
    phase: 'idle',
    processed: 0,
    total: 0,
    error: null,
  });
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
    const studyNote =
      vaultStudyNotes.find(entry => normalizeSourcePath(entry.path) === relNorm) ??
      vaultStudyNotes.find(entry => normalizeSourcePath(entry.id) === relNorm || normalizeSourcePath(entry.id) === targetRel) ??
      vaultStudyNotes.find(entry => entry.title.toLowerCase() === (file?.title ?? clean).toLowerCase());
    const sourceId = studyNote?.id ?? (targetRel || relativePath);
    return { relativePath, sourceId, sourceKey: normalizeSourceKey(sourceId), title: studyNote?.title ?? file?.title ?? clean };
  }, [notes, vaultStudyNotes, settings.vaultPath]);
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
  useEffect(() => {
    let refreshTimer: ReturnType<typeof setTimeout> | null = null;
    const onChanged = () => {
      if (refreshTimer) clearTimeout(refreshTimer);
      refreshTimer = setTimeout(() => {
        refreshTimer = null;
        void loadNotebookIndex();
      }, 300);
    };
    window.addEventListener('study-collections-changed', onChanged);
    let stop: (() => void) | undefined;
    let disposed = false;
    listen<{ kind?: string }>('knowledge-event', (event) => {
      const kind = event.payload?.kind;
      // Job progress ticks and ordinary note autosaves do not change
      // notebooks/study note membership (external vault edits refresh via
      // vault-changed below; explicit collection edits via the custom event).
      if (!kind || kind === 'job_changed' || kind === 'note_changed') return;
      onChanged();
    }).then(off => {
      if (disposed) off();
      else stop = off;
    }).catch(() => {});
    return () => {
      disposed = true;
      if (refreshTimer) clearTimeout(refreshTimer);
      window.removeEventListener('study-collections-changed', onChanged);
      stop?.();
    };
  }, [loadNotebookIndex]);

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

  useEffect(() => {setSelectedFolder('');setMoveTarget(null);setFolderReveal(null);return()=>sharedStudy.cancelAgents(settings.vaultPath);}, [settings.vaultPath]);
  const isRounded = settings.appearance.themeStyle === 'gloss';


  // Apply the chosen logo as the OS window (taskbar) icon. The theme mode is
  // passed so light mode swaps white logos to their grey counterparts.
  useEffect(() => {
    applyWindowIcon(settings.appearance.appIcon, settings.appearance.themeMode);
  }, [settings.appearance.appIcon, settings.appearance.themeMode]);

  // Startup splash: the Liquid Glass logo entrance plays immediately while
  // boot + first-run backfill run. Once all work is done, `isBooting` flips
  // false and the splash finishes its intro (plus a shine if it was waiting)
  // before fading out.
  const [isBooting, setIsBooting] = useState(true);
  const [splashVisible, setSplashVisible] = useState(true);
  // True once the splash starts fading out: the live app shell beneath it
  // crossfades in from blur + slight scale, then settles to remove the filter
  // and transform containing blocks.
  const [splashReveal, setSplashReveal] = useState(false);
  const [splashSettled, setSplashSettled] = useState(false);
  const settingsReadyRef = useRef(false);
  const vaultReadyRef = useRef(false);
  const backfillDoneRef = useRef(false);
  const bootReadyRef = useRef(false);

  const markBootReady = () => {
    if (bootReadyRef.current) return;
    if (!settingsReadyRef.current || !vaultReadyRef.current || !backfillDoneRef.current) return;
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
  // (regardless of backend state — e.g. model download hangs, Rust backend
  // unresponsive), force it off so the app is never stuck on the splash
  // screen forever. The heavy UI mounts immediately in this fallback path.
  useEffect(() => {
    const timer = setTimeout(() => {
      if (!splashVisible) return;
      console.warn('[splash] Hard timeout — forcing splash dismissal');
      setIsBooting(false);
      setSplashReveal(true);
      setSplashVisible(false);
    }, 15_000);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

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
  const splitPairRef = useRef(splitPair);
  splitPairRef.current = splitPair;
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
      if (hasNote || notes.length > 0) {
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
  useEffect(()=>{const changed=(event:Event)=>{const {path,dirty}=(event as CustomEvent<{path:string;dirty:boolean}>).detail;if(dirty)unsavedPathsRef.current.add(path);else unsavedPathsRef.current.delete(path);setStudyUnsavedPaths(paths=>dirty?[...new Set([...paths,path])]:paths.filter(p=>p!==path));};window.addEventListener('study-note-dirty',changed);return()=>window.removeEventListener('study-note-dirty',changed);},[]);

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
    setNotebookResearchRequest({ key: Date.now(), depth });
    if (layout !== 'notebook') setLayout('notebook');
  }, [layout]);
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
    // Large vaults never queue automatic semantic embedding on save.
    if (largeVaultModeRef.current) return;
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


  useEffect(() => {
    return () => {
      for (const timer of Object.values(embedTimersRef.current)) clearTimeout(timer);
      embedTimersRef.current = {};
      embedInFlightRef.current = {};
      embedContentRef.current = {};
    };
  }, [settings.vaultPath]);

  const { addLog, updateProgress, isHidden: isIngestionHidden, setHidden: setIngestionHidden, setMinimized: setIngestionMinimized } = useIngestion();

  // Prepare the isolated Python extractor once, at first launch (and after an
  // update changes the extractor/requirements), instead of making the first
  // ingestion wait through a multi-minute pip install.
  const extractorSetupStartedRef = useRef(false);
  useEffect(() => {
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
  }, [addLog, updateProgress]);

  // Debounced snapshot of the graph inputs: updates immediately on note switch,
  // but only after a typing pause (1s) when the active note is being edited,
  // so the D3 force simulation is not rebuilt on every keystroke.
  const [graphActiveNote, setGraphActiveNote] = useState<NoteFile | null>(null);
  const graphDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const graphNotePathRef = useRef<string | null>(null);
  const backfillRanRef = useRef(false);
  const h1SyncRanRef = useRef<string | null>(null);
  const watcherStartedRef = useRef<string | null>(null);
  // Content-free graph snapshot served from SQLite (zero-IPC force graph).
  const [graphData, setGraphData] = useState<{ nodes: GraphNode[]; links: GraphLink[] }>({
    nodes: [],
    links: [],
  });
  const [graphMeta, setGraphMeta] = useState<{
    truncated: boolean;
    totalNodes: number;
    totalLinks: number;
  }>({ truncated: false, totalNodes: 0, totalLinks: 0 });
  // Incremented when the once-per-session semantic backfill completes, so the
  // Related Notes panel knows embeddings now exist and refreshes itself.
  const [semanticTick, setSemanticTick] = useState(0);
  const graphRequestSeqRef = useRef(0);
  const graphReloadTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastSavedLinksRef = useRef<Record<string, string>>({});

  const loadGraph = () => {
    const vaultPath = vaultPathRef.current;
    // Never query the graph before a vault is active (startup / vault switch):
    // it used to log repeated "Open a vault first" failures and race a stale
    // vault's snapshot into the new vault.
    if (!vaultPath || !vaultReadyRef.current) return;
    const requestSeq = ++graphRequestSeqRef.current;
    tauriAPI
      .getGraph()
      .then((payload) => {
        if (requestSeq !== graphRequestSeqRef.current) return;
        if (vaultPathRef.current !== vaultPath) return;
        const next = buildGraphFromPayload(payload, vaultPath);
        setGraphMeta((prev) => {
          const meta = {
            truncated: Boolean(payload.truncated),
            totalNodes: payload.totalNodes ?? payload.nodes.length,
            totalLinks: payload.totalLinks ?? payload.links.length,
          };
          return prev.truncated === meta.truncated &&
            prev.totalNodes === meta.totalNodes &&
            prev.totalLinks === meta.totalLinks
            ? prev
            : meta;
        });
        setGraphData((prev) => {
          // Skip identical snapshots: handing the force panes a fresh object
          // reference re-seeds + re-heats the layout even though the structure
          // did not change.
          if (graphSignature(next) === graphSignature(prev)) return prev;
          return next;
        });
      })
      .catch((e) => {
        if (requestSeq !== graphRequestSeqRef.current) return;
        if (vaultPathRef.current !== vaultPath) return;
        const message = String(e ?? '');
        if (message.includes('Open a vault first')) return;
        console.error('Failed to load graph:', e);
        appLogger.error('Failed to load graph', e);
      });
  };
  const scheduleGraphReload = (delay = 600) => {
    if (graphReloadTimerRef.current) clearTimeout(graphReloadTimerRef.current);
    graphReloadTimerRef.current = setTimeout(() => {
      graphReloadTimerRef.current = null;
      loadGraph();
    }, delay);
  };

  // Only update the graph's active-note highlight here. Graph data reloads are
  // driven by vault activation, structural mutations, debounced saves that may
  // change links, and index completion — never by switching notes.
  useEffect(() => {
    if (graphDebounceRef.current) clearTimeout(graphDebounceRef.current);
    if (!activeNote) {
      graphNotePathRef.current = null;
      setGraphActiveNote(null);
      return;
    }
    if (graphNotePathRef.current !== activeNote.path) {
      graphNotePathRef.current = activeNote.path;
      setGraphActiveNote(activeNote);
      return;
    }
    graphDebounceRef.current = setTimeout(() => {
      setGraphActiveNote((prev) => (prev?.path === activeNote.path ? activeNote : prev));
    }, 1000);
    return () => {
      if (graphDebounceRef.current) clearTimeout(graphDebounceRef.current);
    };
  }, [activeNote]);

  useEffect(() => {
    // Vault switches invalidate in-flight graph requests and timers.
    if (graphReloadTimerRef.current) {
      clearTimeout(graphReloadTimerRef.current);
      graphReloadTimerRef.current = null;
    }
    graphRequestSeqRef.current += 1;
    lastSavedLinksRef.current = {};
    setGraphData({ nodes: [], links: [] });
    setGraphMeta({ truncated: false, totalNodes: 0, totalLinks: 0 });
    return () => {
      if (graphReloadTimerRef.current) {
        clearTimeout(graphReloadTimerRef.current);
        graphReloadTimerRef.current = null;
      }
    };
  }, [settings.vaultPath]);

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
  const menuHandlersRef = useRef({
    handleNewNote: null as (() => void) | null,
    handleNewFolder: null as (() => void) | null,
    handleSelectVault: null as (() => void) | null,
    toggleSidebar: null as (() => void) | null,
    navigate: null as ((view: AppPage) => void) | null,
  });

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
        window.open(event.payload, '_blank');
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
      // Normalize retired 3D-graph style labels: 'neural' folds into 'brain',
      // 'classic' into 'regular'; the retired 'static' brain display maps to
      // the explicit 'nodes' display.
      const rawGraph3dStyle = cleanAppearance.graph3dStyle as string | undefined;
      const rawBrainDisplay = cleanAppearance.brainDisplay as string | undefined;
      const graph3dStyle: AppSettings['appearance']['graph3dStyle'] =
        rawGraph3dStyle === 'brain' || rawGraph3dStyle === 'neural' ? 'brain' : 'regular';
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

      // Settings own the vault path; once loaded the splash can proceed if
      // there's no vault to index (otherwise it waits for the first fetchNotes).
      settingsReadyRef.current = true;
      if (!merged.vaultPath) {
        vaultReadyRef.current = true;
        backfillDoneRef.current = true; // no vault → nothing to embed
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
        const merged = Array.from(map.values());
        notesRef.current = merged;
        setNotes(merged);
      }, 250);
    };
    listen<VaultIndexProgressPayload>('vault-index-progress', ({ payload }) => {
      if (disposed || !payload || !matchesVault(payload.vaultPath)) return;
      // In large-vault mode the Sidebar subscribes to progress directly and
      // owns its paged reload revision, so the App (and the graph panes) don't
      // re-render every 500 ms while a background index runs.
      if (largeVaultModeRef.current) {
        if (payload.phase === 'complete') {
          setVaultIndexing(previous => ({
            ...previous,
            active: false,
            phase: 'complete',
            processed: Number(payload.processed) || 0,
            total: Number(payload.total) || 0,
            error: null,
          }));
          scheduleGraphReload(250);
        }
        return;
      }
      if (Array.isArray(payload.folders)) setFolders(payload.folders);
      if (payload.phase === 'complete') {
        setVaultIndexing(previous => ({
          ...previous,
          active: false,
          phase: 'complete',
          processed: Number(payload.processed) || 0,
          total: Number(payload.total) || 0,
          error: null,
        }));
        scheduleGraphReload(250);
        return;
      }
      setVaultIndexing({
        active: true,
        phase: payload.phase || 'indexing',
        processed: Number(payload.processed) || 0,
        total: Number(payload.total) || 0,
        error: null,
      });
    }).then(off => {
      if (disposed) off();
      else offProgress = off;
    }).catch(() => {});
    listen<VaultIndexBatchPayload>('vault-index-batch', ({ payload }) => {
      if (disposed || !payload || !matchesVault(payload.vaultPath) || !Array.isArray(payload.files)) return;
      if (largeVaultModeRef.current) return;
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
  const fetchNotes = async (customPath?: string) => {
    const path = customPath !== undefined ? customPath : settings.vaultPath;
    if (!path) {
      setNotes([]);
      setFolders([]);
      setVaultIndexing({ active: false, phase: 'idle', processed: 0, total: 0, error: null });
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
    let loadedOk = false;
    try {
      // Rust streams the vault through a bounded worker pool and returns
      // lightweight metadata (no contents) — no IPC flood, no full-vault
      // buffering. Note contents are lazy-loaded when opened. Folders (incl.
      // empty ones) come along so the sidebar renders the real tree.
      const {
        files,
        folders: vaultFolders,
        vaultPath: resolvedVaultPath,
        truncated,
        totalNotes,
        indexing: stillIndexing,
      } = await tauriAPI.indexVault(path);
      loadedOk = true;
      if (resolvedVaultPath) vaultPathRef.current = resolvedVaultPath;
      if (resolvedVaultPath && resolvedVaultPath !== settings.vaultPath) {
        // Canonicalize legacy/mapped/symlinked selections once so every later
        // command and event uses the same vault identity as the index.
        const migrated = { ...settings, vaultPath: resolvedVaultPath };
        setSettings(migrated);
        void tauriAPI.saveRuntimeConfig(migrated).catch((e) => {
          console.error('Failed to persist canonical vault path:', e);
          appLogger.error('Failed to persist canonical vault path', e);
        });
      }
      if (truncated) {
        // Large-vault mode: no full note list in renderer memory. The sidebar
        // loads pages through list_notes/list_folders; lookups go through
        // resolve_notes. Reconciliation continues in the background.
        largeVaultModeRef.current = true;
        setLargeVaultMode(true);
        setFolders([]);
        setNotes([]);
        notesRef.current = [];
        streamNotesRef.current = null;
        if (streamFlushTimerRef.current !== null) {
          window.clearTimeout(streamFlushTimerRef.current);
          streamFlushTimerRef.current = null;
        }
        setVaultIndexing({
          active: Boolean(stillIndexing),
          phase: stillIndexing ? 'indexing' : 'complete',
          processed: 0,
          total: Number(totalNotes) || 0,
          error: null,
        });
        backfillDoneRef.current = true;
        appLogger.info(`Vault opened in paged mode: ${Number(totalNotes) || 0} notes (${path})`);
        if (settings.system.watchVault) {
          if (watcherStartedRef.current !== path) {
            try {
              await linkerService.startWatchingVault(path);
              watcherStartedRef.current = path;
            } catch (err) {
              console.error('Failed to start vault watcher:', err);
            }
          }
        } else {
          try {
            await linkerService.stopWatchingVault();
            watcherStartedRef.current = null;
          } catch (err) {
            console.error('Failed to stop vault watcher:', err);
          }
        }
        try { window.dispatchEvent(new CustomEvent('prism-vault-changed')); } catch { /* ignore */ }
        return;
      }
      largeVaultModeRef.current = false;
      setLargeVaultMode(false);
      setFolders(vaultFolders);
      // Sort notes alphabetically by title
      const sorted = [...files].sort((a, b) => a.title.localeCompare(b.title));
      // Index refreshes return metadata only (no content). Merge against the
      // previously loaded notes so an unchanged note keeps its already-loaded
      // content instead of being wiped to `undefined` (which blanked the editor
      // whenever a background refresh raced with note selection).
      const previousByPath = new Map(notesRef.current.map(note => [note.path, note]));
      const currentActive = activeNoteRef.current;
      const mergeLoadedContent = (file: NoteFile): NoteFile => {
        if (typeof file.content === 'string') return file;
        const prev = previousByPath.get(file.path);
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
      const savedOrderRaw = localStorage.getItem(`prism_order_${path}`);
      let finalNotes: NoteFile[] = reconciled;
      if (savedOrderRaw) {
        try {
          const savedOrder: string[] = JSON.parse(savedOrderRaw);
          const orderedNotes: NoteFile[] = [];
          const remainingNotes = [...reconciled];
          for (const p of savedOrder) {
            const idx = remainingNotes.findIndex(n => n.path === p);
            if (idx !== -1) {
              orderedNotes.push(remainingNotes[idx]);
              remainingNotes.splice(idx, 1);
            }
          }
          finalNotes = [...orderedNotes, ...remainingNotes];
        } catch (e) {
          finalNotes = reconciled;
        }
      }
      
      appLogger.info(`Vault indexed: ${sorted.length} notes (${path})`);

      // Final result is authoritative: drop any pending streamed batch timer so
      // it cannot overwrite the sorted/reconciled list.
      streamNotesRef.current = null;
      if (streamFlushTimerRef.current !== null) {
        window.clearTimeout(streamFlushTimerRef.current);
        streamFlushTimerRef.current = null;
      }
      setNotes(finalNotes);
      notesRef.current = finalNotes;
      setVaultIndexing({
        active: false,
        phase: 'complete',
        processed: finalNotes.length,
        total: finalNotes.length,
        error: null,
      });

      // Startup sync: if a note's H1 doesn't match its filename (e.g. it was
      // renamed outside Prism), rewrite the H1 to match. Runs once per vault
      // after notes are already visible; large vaults skip this sequential
      // full-vault read/write pass so initial rendering stays responsive.
      if (settings.system.syncH1OnStartup && h1SyncRanRef.current !== path) {
        h1SyncRanRef.current = path;
        if (sorted.length <= H1_SYNC_MAX_NOTES) {
          void (async () => {
            await new Promise<void>(resolve => window.setTimeout(resolve, 0));
            for (const n of sorted) {
              if (!n.title) continue;
              const c = await tauriAPI.readFile(n.path).catch(() => '');
              if (c && !noteTitleMatches(c, n.title)) {
                const formatted = syncNoteTitle(c, n.title);
                if (formatted !== c) {
                  try {
                    await tauriAPI.writeFile({ filePath: n.path, content: formatted });
                  } catch (e) {
                    console.error(`Failed to sync H1 for "${n.title}":`, e);
                  }
                }
              }
            }
          })().catch(e => console.error('Startup H1 sync failed:', e));
        } else {
          appLogger.info(`Skipped startup H1 sync for large vault (${sorted.length} notes)`);
        }
      }

      // First-run semantic backfill runs during the static splash phase (not
      // after): the static logo renders cheaply under CPU load, and doing the
      // embedding now means the app opens fully responsive. On later launches
      // this is a no-op (embeddings already persisted in SQLite). Large vaults
      // skip the automatic pass; semantic search becomes opt-in/scoped instead
      // of embedding millions of notes before the UI can open.
      const semanticBackfillAllowed = sorted.length <= SEMANTIC_AUTO_BACKFILL_MAX_NOTES;
      if (settings.linking.backfillOnVaultOpen && !backfillRanRef.current && semanticBackfillAllowed) {
        backfillRanRef.current = true;
        backfillEmbeddings()
          .then((count) => {
            console.log(`Semantic backfill complete: ${count} notes embedded.`);
            backfillDoneRef.current = true;
            setSemanticTick((t) => t + 1);
            markBootReady();
          })
          .catch((e) => {
            console.error('Embedding backfill failed:', e);
            toast.error(createErrorDetails(e, 'Semantic search is unavailable.').human, {
              key: 'embedding-error',
              title: 'Semantic search unavailable',
            });
            backfillDoneRef.current = true;
            markBootReady();
          });
      } else {
        backfillDoneRef.current = true;
        markBootReady();
      }

      // Keep the index in sync reactively as files change on disk (gated by
      // the System setting `watchVault`). The command replaces an existing
      // watcher, so toggling the setting can take effect without a restart.
      if (settings.system.watchVault) {
        if (watcherStartedRef.current !== path) {
          try {
            await linkerService.startWatchingVault(path);
            watcherStartedRef.current = path;
          } catch (err) {
            console.error('Failed to start vault watcher:', err);
          }
        }
      } else {
        try {
          await linkerService.stopWatchingVault();
          watcherStartedRef.current = null;
        } catch (err) {
          console.error('Failed to stop vault watcher:', err);
        }
      }

      // Keep activeNote updated with refreshed files without ever downgrading
      // its loaded content to undefined for an unchanged note.
      if (currentActive) {
        const refreshed = finalNotes.find((n) => n.path === currentActive.path);
        if (refreshed) {
          let nextActive = refreshed;
          if (
            typeof refreshed.content !== 'string' &&
            typeof currentActive.content === 'string' &&
            (refreshed.updatedAt === currentActive.updatedAt || unsavedPathsRef.current.has(currentActive.path))
          ) {
            nextActive = { ...refreshed, content: currentActive.content };
          }
          activeNoteRef.current = nextActive;
          setActiveNote(nextActive);
        } else {
          activeNoteRef.current = null;
          setActiveNote(null);
        }
      }
      try { window.dispatchEvent(new CustomEvent('prism-vault-changed')); } catch { /* ignore */ }
    } catch (err) {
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
      // First vault index (success or failure) unblocks the splash screen.
      vaultReadyRef.current = true;
      markBootReady();
      if (loadedOk) scheduleGraphReload(0);
    }
  };

  useEffect(() => {
    fetchNotes();
  }, [settings.vaultPath, settings.system.watchVault, settings.system.syncH1OnStartup, settings.linking.backfillOnVaultOpen]);

  // React to watcher events for OTHER notes (self-writes are masked in Rust,
  // so these are external edits/deletes). Refresh only the touched paths
  // (debounced) instead of re-indexing the whole vault: a deleted note leaves
  // the sidebar immediately, while created/edited notes patch in place.
  useEffect(() => {
    if (!settings.vaultPath) return;
    const pending = new Map<string, 'removed' | 'upsert'>();
    let timer: ReturnType<typeof setTimeout> | null = null;
    let disposed = false;

    const flush = async () => {
      timer = null;
      if (disposed || pending.size === 0) return;
      const batch = new Map(pending);
      pending.clear();
      const upsertPaths: string[] = [];
      const removedPaths = new Set<string>();
      for (const [path, kind] of batch) {
        if (kind === 'removed') removedPaths.add(path);
        else upsertPaths.push(path);
      }
      let metas: NoteFile[] = [];
      if (upsertPaths.length > 0) {
        try {
          metas = await tauriAPI.getNotesMetadata(upsertPaths);
        } catch (err) {
          console.error('Failed to refresh changed note metadata:', err);
          return;
        }
      }
      if (disposed) return;
      const livePaths = new Set(metas.map((m) => m.path));
      for (const path of upsertPaths) {
        if (!livePaths.has(path)) removedPaths.add(path);
      }
      if (removedPaths.size === 0 && metas.length === 0) return;
      if (largeVaultModeRef.current) {
        const active = activeNoteRef.current;
        if (active) {
          if (removedPaths.has(active.path)) {
            activeNoteRef.current = null;
            setActiveNote(null);
          } else {
            const meta = metas.find((m) => m.path === active.path);
            if (meta) {
              const merged: NoteFile = typeof active.content === 'string'
                ? { ...meta, content: active.content }
                : meta;
              activeNoteRef.current = merged;
              setActiveNote(merged);
            }
          }
        }
        try { window.dispatchEvent(new CustomEvent('prism-vault-changed')); } catch { /* ignore */ }
        void loadNotebookIndex();
        scheduleGraphReload(600);
        return;
      }
      const prev = notesRef.current;
      const prevByPath = new Map(prev.map((n) => [n.path, n]));
      const active = activeNoteRef.current;
      let next = prev.filter((n) => !removedPaths.has(n.path));
      for (const meta of metas) {
        const old = prevByPath.get(meta.path);
        let merged: NoteFile = meta;
        if (old && typeof old.content === 'string') {
          if (old.updatedAt === meta.updatedAt) {
            merged = { ...meta, content: old.content };
          } else if (active?.path === meta.path && unsavedPathsRef.current.has(meta.path)) {
            merged = { ...meta, content: old.content };
          }
        }
        const index = next.findIndex((n) => n.path === meta.path);
        if (index >= 0) next[index] = merged;
        else next.push(merged);
      }
      if (metas.length > 0 && !localStorage.getItem(`prism_order_${settings.vaultPath}`)) {
        next = [...next].sort((a, b) => a.title.localeCompare(b.title));
      }
      notesRef.current = next;
      setNotes(next);
      void loadNotebookIndex();
      scheduleGraphReload(600);
    };

    const unlisten = listen('vault-changed', (event) => {
      const payload = (event.payload ?? {}) as { path?: string; kind?: string };
      if (!payload.path) return;
      pending.set(payload.path, payload.kind === 'removed' ? 'removed' : 'upsert');
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        void flush();
      }, 300);
    });
    return () => {
      disposed = true;
      unlisten.then((fn) => fn());
      if (timer) clearTimeout(timer);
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
      setNotes((prev) => {
        const next = prev.map((n) => (n.path === path ? { ...n, content } : n));
        notesRef.current = next;
        return next;
      });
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

  // 6. Save Note content (autosave blurs or keys)
  const handleSaveContent = async (filePath: string, content: string) => {
    const previousContent =
      activeNoteRef.current?.path === filePath && typeof activeNoteRef.current.content === 'string'
        ? activeNoteRef.current.content
        : null;
    const nextLinksSignature = appliedLinksSignature(content);
    const previousLinksSignature =
      lastSavedLinksRef.current[filePath] ??
      (previousContent !== null ? appliedLinksSignature(previousContent) : null);
    lastSavedLinksRef.current[filePath] = nextLinksSignature;
    const result = await tauriAPI.writeFile({ filePath, content });
    if (result.success) {
      // In large-vault mode never trigger an App-wide render on autosave:
      // the Editor already holds the live document and switching notes
      // reloads content from disk. Small vaults keep the in-memory note cache
      // warm for instant switching.
      if (!largeVaultModeRef.current) {
        setNotes((prevNotes) =>
          prevNotes.map((note) =>
            note.path === filePath ? { ...note, content } : note
          )
        );
      }
      if (activeNoteRef.current?.path === filePath && !largeVaultModeRef.current) {
        activeNoteRef.current = { ...activeNoteRef.current, content };
      }

      // Keep the semantic index warm on save (debounced + coalesced so
      // rapid autosaves collapse into a single embedding job per note)
      scheduleEmbedding(filePath, content);
      // Only link edits change the SQLite edge graph; ordinary prose saves
      // never trigger a graph reload.
      if (previousLinksSignature !== nextLinksSignature) scheduleGraphReload(1500);
      appLogger.info(`Note saved: ${filePath}`);
    } else {
      console.error('Failed to write file:', result.error);
      appLogger.error(`Failed to write note: ${filePath}`, new Error(result.error));
      await alert(result.error || 'The note could not be saved. Your edits are still in the editor.', { title: 'Save failed' });
      throw new Error(result.error || 'Save failed');
    }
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

    // Prevent duplicate files
    let alreadyExists = notes.some((n) => n.title.toLowerCase() === formattedTitle.toLowerCase());
    if (!alreadyExists && largeVaultModeRef.current) {
      try {
        alreadyExists = (await tauriAPI.resolveNotes([formattedTitle])).length > 0;
      } catch {
        // resolution failure leaves create_file's own collision handling in charge
      }
    }
    if (alreadyExists) {
      await alert(`A note named "${formattedTitle}" already exists!`, {
        title: 'Duplicate note',
      });
      return;
    }

    const result = await tauriAPI.createFile({
      vaultPath: settings.vaultPath,
      relativePath,
      content: `# ${formattedTitle}\n\nStart writing here...`,
    });

    if (result.success && result.fullPath) {
      let newNote: NoteFile | undefined;
      try {
        newNote = (await tauriAPI.getNotesMetadata([result.fullPath]))[0];
      } catch {
        // fall through to list refresh
      }
      await fetchNotes();
      appLogger.info(`Note created: ${formattedTitle} (${result.fullPath})`);
      if (!newNote) newNote = notesRef.current.find((n) => n.path === result.fullPath);
      if (newNote) {
        revealFolder(folder);
        handleSelectNote(newNote);
      }
    } else {
      await alert(errorDialogMessage(createRawErrorDetails(result.error, 'Could not create the note.')), { title: 'Could not create note' });
      appLogger.error(`Failed to create note: ${formattedTitle}`, new Error(result.error));
    }
  };

  // Create a folder in the vault. Nested paths are supported up to five
  // folder levels (for example: Projects/Books/2026/Research/Archive).
  const handleNewFolder = async (parent = '') => {
    if (!settings.vaultPath) return;
    const parentPath = parent.trim().replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    const name = await prompt(
      parentPath
        ? `New folder in ${parentPath}:`
        : 'Enter folder path (up to 5 nested levels, e.g. Projects/Books/2026):',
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
    if (parts.length > 5) {
      await alert('Folders can be nested up to 5 levels deep.', {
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
      fetchNotes();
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
    let noteCount = notes.filter((n) =>
      n.relativePath.replace(/\\/g, '/').startsWith(`${rel}/`)
    ).length;
    if (largeVaultModeRef.current) {
      try {
        noteCount = await tauriAPI.countNotes(rel);
      } catch {
        // keep local estimate
      }
    }
    const ok = await confirm(
      `Delete the folder \"${rel}\"?\n\n` +
        `This will permanently delete the folder and ALL its contents ` +
        `(${noteCount} note${noteCount === 1 ? '' : 's'} and any other files).\n` +
        `This cannot be undone.`,
      { title: 'Delete folder', confirmLabel: 'Delete', danger: true }
    );
    if (!ok) return;
    const res = await tauriAPI.deleteFolder({ vaultPath: settings.vaultPath, relativePath: rel });
    if (!res.success) {
      await alert(errorDialogMessage(createRawErrorDetails(res.error ?? 'unknown error', 'Could not delete the folder.')), {
        title: 'Could not delete folder',
      });
    } else {
      fetchNotes();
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
    const newRel = rel.slice(0, rel.length - leaf.length) + formatted;
    const res = await tauriAPI.renameFolder({
      vaultPath: settings.vaultPath,
      oldRelativePath: rel,
      newRelativePath: newRel,
    });
    if (!res.success) {
      await alert(errorDialogMessage(createRawErrorDetails(res.error ?? 'unknown error', 'Could not rename the folder.')), {
        title: 'Could not rename folder',
      });
    } else {
      fetchNotes();
    }
  };

  // 8. Delete note file
  const handleDeleteNote = async (note: NoteFile) => {
    const confirmDelete = await confirm(
      `Are you sure you want to delete "${note.title}"? This cannot be undone.`,
      { title: 'Delete note', confirmLabel: 'Delete', danger: true }
    );
    if (!confirmDelete) return;

    const result = await tauriAPI.deleteFile(note.path);
    if (result.success) {
      if (activeNote?.path === note.path) {
        setScrollRequest(null);
        setActiveNote(null);
      }
      await fetchNotes();
      appLogger.info(`Note deleted: ${note.title} (${note.path})`);
    } else {
      await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not delete the note.')), { title: 'Could not delete note' });
      appLogger.error(`Failed to delete note: ${note.title}`, new Error(result.error));
    }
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

    // Split on the last separator (works for both Windows '\' and POSIX '/' paths)
    const sepIndex = Math.max(note.path.lastIndexOf('/'), note.path.lastIndexOf('\\'));
    const folder = sepIndex >= 0 ? note.path.substring(0, sepIndex) : '';
    const newPath = folder ? `${folder}/${formattedNewTitle}.md` : `${formattedNewTitle}.md`;

    const result = await tauriAPI.renameFile({
      oldPath: note.path,
      newPath,
    });

    if (result.success) {
      // Keep the H1 title in sync with the new filename. Content is
      // lazy-loaded (metadata-only) so fetch the real body if it's not
      // already in memory, otherwise the rewrite would clobber the file.
      let currentContent = note.content;
      if (!currentContent) {
        currentContent = await tauriAPI.readFile(newPath).catch(() => '');
      }
      const formatted = syncNoteTitle(currentContent, formattedNewTitle);
      if (formatted !== currentContent) {
        try {
          await tauriAPI.writeFile({ filePath: newPath, content: formatted });
        } catch (e) {
          console.error('Failed to sync H1 after rename:', e);
          appLogger.error(`Failed to sync H1 after rename: ${note.title}`, e);
        }
      }
      await fetchNotes();
      if (largeVaultModeRef.current && activeNoteRef.current?.path === note.path) {
        try {
          const [meta] = await tauriAPI.getNotesMetadata([newPath]);
          if (meta) {
            const content = activeNoteRef.current.content;
            const next: NoteFile = typeof content === 'string' ? { ...meta, content } : meta;
            activeNoteRef.current = next;
            setActiveNote(next);
          }
        } catch {
          // active note refresh is best-effort after rename
        }
      }
      // Keep the note's position in the persisted custom order (the path
      // changed, so swap the old path for the new one).
      const orderKey = `prism_order_${settings.vaultPath}`;
      const orderRaw = localStorage.getItem(orderKey);
      if (orderRaw) {
        try {
          const order: string[] = JSON.parse(orderRaw);
          const idx = order.findIndex((p) => p === note.path);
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
      await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not rename the note.')), { title: 'Could not rename note' });
      appLogger.error(`Failed to rename note: ${note.title}`, new Error(result.error));
    }
  };

  // 10. Reorder note file
  const handleMoveNote = async (note: NoteFile, direction: 'up' | 'down') => {
    const currentIndex = notes.findIndex((n) => n.path === note.path);
    if (currentIndex === -1) return;
    
    const newIndex = direction === 'up' ? currentIndex - 1 : currentIndex + 1;
    if (newIndex < 0 || newIndex >= notes.length) return;

    const newNotes = [...notes];
    const temp = newNotes[currentIndex];
    newNotes[currentIndex] = newNotes[newIndex];
    newNotes[newIndex] = temp;

    setNotes(newNotes);
    // Persist order
    localStorage.setItem(`prism_order_${settings.vaultPath}`, JSON.stringify(newNotes.map(n => n.path)));
  };

  // Move a note by dragging it onto a folder or the vault root.
  // `quiet` callers (the move dialog) show the thrown message inline; the
  // drag-and-drop path has no error surface, so it gets the blocking alert.
  const handleMoveNoteToFolder = async (note: NoteFile, targetFolder: string, quiet = false) => {
    if (!settings.vaultPath) return;
    const normalizedTarget = targetFolder.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    if (normalizedTarget.split('/').filter(Boolean).length > 5) {
      if (quiet) throw new Error('Folders can be nested up to 5 levels deep.');
      await alert('Folders can be nested up to 5 levels deep.', {
        title: 'Folder nesting limit',
      });
      return;
    }
    const fileName = note.relativePath.replace(/\\/g, '/').split('/').pop();
    if (!fileName) return;
    const newRelativePath = normalizedTarget ? `${normalizedTarget}/${fileName}` : fileName;
    const vaultRoot = settings.vaultPath.replace(/[\\/]+$/, '');
    const newPath = `${vaultRoot}/${newRelativePath}`;
    if (note.path.replace(/\\/g, '/') === newPath.replace(/\\/g, '/')) return;

    const collision = notes.some(
      (n) => n.path !== note.path && n.path.replace(/\\/g, '/').toLowerCase() === newPath.replace(/\\/g, '/').toLowerCase()
    );
    if (collision) {
      const message = `A note named "${fileName}" already exists in that folder.`;
      if (!quiet) await alert(message, { title: 'Could not move note' });
      throw new Error(message);
    }

    const content = await relocateNote(note.path,newPath,async()=>{
    const result = await tauriAPI.renameFile({ oldPath: note.path, newPath });
    if (!result.success) {
      if (!quiet) await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not move the note.')), {
        title: 'Could not move note',
      });
      throw new Error(result.error || 'Could not move note');
    }
    });
    revealFolder(normalizedTarget);

    if (activeNote?.path === note.path) {
      setActiveNote((prev) => (prev ? { ...prev, path: newPath, relativePath: newRelativePath, content: content ?? prev.content } : prev));
    }
    const orderKey = `prism_order_${settings.vaultPath}`;
    const orderRaw = localStorage.getItem(orderKey);
    if (orderRaw) {
      try {
        const order: string[] = JSON.parse(orderRaw);
        const index = order.indexOf(note.path);
        if (index !== -1) {
          order[index] = newPath;
          localStorage.setItem(orderKey, JSON.stringify(order));
        }
      } catch {
        // Ignore malformed custom ordering data.
      }
    }
    await fetchNotes();
    appLogger.info(`Note moved: ${note.relativePath} -> ${newRelativePath}`);
  };

  // Move a folder by dragging it onto another folder or the vault root.
  const handleMoveFolderToFolder = async (folderPath: string, targetFolder: string) => {
    if (!settings.vaultPath) return;
    const source = folderPath.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    const target = targetFolder.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    if (!source || source === target || target.startsWith(`${source}/`)) return;

    const leaf = source.split('/').pop();
    if (!leaf) return;
    const newRelativePath = target ? `${target}/${leaf}` : leaf;
    const newDepth = newRelativePath.split('/').filter(Boolean).length;
    if (newDepth > 5) {
      await alert('Folders can be nested up to 5 levels deep.', {
        title: 'Folder nesting limit',
      });
      return;
    }
    if (folders.some((f) => f.replace(/\\/g, '/') === newRelativePath)) {
      await alert(`A folder named "${leaf}" already exists in that location.`, {
        title: 'Could not move folder',
      });
      return;
    }

    const result = await tauriAPI.renameFolder({
      vaultPath: settings.vaultPath,
      oldRelativePath: source,
      newRelativePath,
    });
    if (!result.success) {
      await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not move the folder.')), {
        title: 'Could not move folder',
      });
      return;
    }

    const oldAbsolute = `${settings.vaultPath.replace(/[\\/]+$/, '')}/${source}`.toLowerCase();
    const newAbsolute = `${settings.vaultPath.replace(/[\\/]+$/, '')}/${newRelativePath}`;
    if (activeNote) {
      const activePath = activeNote.path.replace(/\\/g, '/');
      if (activePath.toLowerCase().startsWith(`${oldAbsolute}/`)) {
        setActiveNote((prev) => prev ? {
          ...prev,
          path: `${newAbsolute}/${activePath.slice(oldAbsolute.length + 1)}`,
          relativePath: `${newRelativePath}/${activeNote.relativePath.replace(/\\/g, '/').slice(source.length + 1)}`,
        } : prev);
      }
    }
    await fetchNotes();
    appLogger.info(`Folder moved: ${source} -> ${newRelativePath}`);
  };

  // Plain note selection (sidebar/new/delete): never a block jump, so clear
  // any stale scrollRequest from a previous wiki-link traversal — otherwise
  // the Editor's jump effect would re-fire against the newly opened note.
  // Search results pass a blockId to jump directly to the matching block.
  const handleSelectNote = (note: NoteFile, blockId?: string | null) => {
    setScrollRequest(null);
    setActiveNote(note);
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
    setActiveNote(note);
    syncWorkspaceState('split', 'editor+graph');
    focusPane('editor');
    appLogger.info(`Note opened in split view: ${note.title}`);
  };

  const findNoteByRef = async (ref: string): Promise<NoteFile | null> => {
    const wanted = ref.trim().replace(/\.md$/i, '');
    if (!wanted) return null;
    const lower = wanted.toLowerCase();
    const normalized = lower.replace(/\\/g, '/');
    const local =
      notes.find((note) => note.path.toLowerCase() === lower) ??
      notes.find((note) => note.relativePath.toLowerCase() === lower) ??
      notes.find((note) => note.relativePath.replace(/\\/g, '/').replace(/\.md$/i, '').toLowerCase() === normalized) ??
      notes.find((note) => note.title.toLowerCase() === lower) ??
      notes.find((note) => note.relativePath.replace(/\\/g, '/').split('/').pop()?.replace(/\.md$/i, '').toLowerCase() === normalized) ??
      null;
    if (local) return local;
    try {
      const [resolved] = await tauriAPI.resolveNotes([ref.trim()]);
      return resolved ?? null;
    } catch {
      return null;
    }
  };

  const handleOpenTitleInSplit = async (ref: string) => {
    const note = await findNoteByRef(ref);
    if (note) {
      handleOpenNoteInSplit(note);
      return;
    }
    await handleWikiLinkClick(ref);
  };

  const handleDuplicateNote = async (note: NoteFile) => {
    if (!settings.vaultPath) return;
    try {
      const content = note.content ?? (await tauriAPI.readFile(note.path));
      const folder = note.relativePath.replace(/\\/g, '/').split('/').slice(0, -1).join('/');
      const baseTitle = note.title.replace(/\.md$/i, '');
      let candidate = `${baseTitle} copy`;
      let suffix = 2;
      const pathTaken = (title: string) => {
        const relative = `${folder ? `${folder}/` : ''}${title}.md`.toLowerCase();
        return notes.some((entry) => entry.relativePath.replace(/\\/g, '/').toLowerCase() === relative);
      };
      if (largeVaultModeRef.current) {
        // Paged mode has no complete in-memory note list; ask the index.
        // eslint-disable-next-line no-constant-condition
        while (true) {
          const relative = `${folder ? `${folder}/` : ''}${candidate}.md`;
          let taken = false;
          try {
            taken = (await tauriAPI.resolveNotes([relative])).length > 0;
          } catch {
            break;
          }
          if (!taken) break;
          candidate = `${baseTitle} copy ${suffix++}`;
        }
      } else {
        while (pathTaken(candidate)) candidate = `${baseTitle} copy ${suffix++}`;
      }
      const relativePath = `${folder ? `${folder}/` : ''}${candidate}.md`;
      const result = await tauriAPI.createFile({
        vaultPath: settings.vaultPath,
        relativePath,
        content,
      });
      if (!result.success) {
        await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not duplicate the note.')), { title: 'Could not duplicate note' });
        return;
      }
      await fetchNotes();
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
      matched = notes.find(n=>n.relativePath.toLowerCase()===targetTitle.toLowerCase()||n.path.toLowerCase()===targetTitle.toLowerCase()) ?? notes.find((n) => n.title.toLowerCase() === resolvedTitle.toLowerCase()) ?? null;
    } else if (activeNote) {
      matched = activeNote;
    }

    if (!matched && resolvedTitle) {
      try {
        const [resolved] = await tauriAPI.resolveNotes([targetTitle]);
        if (resolved) matched = resolved;
      } catch {
        // fall through to dictionary matching
      }
    }

    if (!matched && resolvedTitle && !largeVaultModeRef.current) {
      try {
        const entries = await linkerService.getVaultDictionary();
        const wanted = resolvedTitle.toLowerCase();
        // Dictionary entries are [path, titleOrAlias]; match on either side and
        // resolve the canonical note from the live vault index (allNotes).
        const paths = new Set<string>();
        for (const [path, label] of entries ?? []) {
          const pathLower = String(path ?? '').toLowerCase();
          const labelLower = String(label ?? '').toLowerCase();
          const basename = pathLower.replace(/\\/g, '/').split('/').pop()?.replace(/\.md$/i, '') ?? '';
          if (!pathLower) continue;
          if (labelLower === wanted || pathLower === wanted || basename === wanted) paths.add(path);
        }
        for (const path of paths) {
          const pathLower = path.toLowerCase();
          const found = notes.find((n) =>
            n.path.toLowerCase() === pathLower ||
            n.relativePath.toLowerCase() === pathLower ||
            n.title.toLowerCase() === pathLower
          );
          if (found) {
            matched = found;
            break;
          }
        }
      } catch { /* Title/path navigation still works while indexing is unavailable. */ }
    }

    if (matched) {
      setActiveNote(matched);
      navigateWorkspace('editor', true);
      if (blockId || line) {
        setScrollRequest({ blockId, line, ts: Date.now() });
        console.log('[nav] scrollRequest set', { blockId, line, note: matched.title });
        appLogger.info(`Link navigation (block jump): ${matched.title}${blockId ? ` #${blockId}` : ` line ${line}`}`);
      } else {
        console.log('[nav] plain note navigation (no block) ->', matched.title);
        appLogger.info(`Link navigation: ${matched.title}`);
      }
    } else {
      // Note doesn't exist yet! Ask user to create it (Obsidian connection model!)
      const confirmCreate = await confirm(
        `Note "${targetTitle}" does not exist yet.\nWould you like to create it and connect them?`,
        { title: 'Create connected note', confirmLabel: 'Create & connect' }
      );

      if (confirmCreate && settings.vaultPath) {
        const relativePath = `${targetTitle}.md`;
        const result = await tauriAPI.createFile({
          vaultPath: settings.vaultPath,
          relativePath,
          content: `# ${targetTitle}\n\nConnected from other notes...`,
        });

        if (result.success && result.fullPath) {
          let newNote: NoteFile | undefined;
          try {
            newNote = (await tauriAPI.getNotesMetadata([result.fullPath]))[0];
          } catch {
            // fall through to list refresh
          }
          await fetchNotes();
          appLogger.info(`Connected note created via link: ${targetTitle} (${result.fullPath})`);
          if (!newNote) newNote = notesRef.current.find((n) => n.path === result.fullPath);
          if (newNote) {
            setActiveNote(newNote);
            navigateWorkspace('editor', true);
          }
        } else {
          await alert(errorDialogMessage(createRawErrorDetails(result.error ?? 'unknown error', 'Could not create the connected note.')), {
            title: 'Could not create connected note',
          });
          appLogger.error(`Failed to create connected note: ${targetTitle}`, new Error(result.error));
        }
      }
    }
  };

  // Cross-surface chat navigation for the shared library. Either side drops a
  // request here; the target consumes it once (then clears it via callback).
  const [copilotOpenRequest, setCopilotOpenRequest] = useState<{ sessionId: string; ts: number } | null>(null);
  // An approved (or undone) agent edit mutated the vault outside the normal
  // save flow: re-index the sidebar list and reload the graph, mirroring the
  // vault-export refresh. fetchNotes reconciles the open note to a
  // metadata-only entry, so the lazy content loader re-reads fresh text.
  const handleAgentVaultChanged = async (_affectedPath?: string) => {
    await fetchNotes();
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
      const wanted = [ref.path, ref.relativePath, ref.title, ref.note]
        .filter((value): value is string => typeof value === 'string' && value.trim().length > 0)
        .map((value) => value.trim().toLowerCase());
      if (!wanted.length) throw new Error('A note title or path is required.');
      const list = live.notes as NoteFile[];
      const find = (matcher: (note: NoteFile) => boolean) => list.find(matcher);
      const normalize = (value: string) => value.replace(/\\/g, '/').replace(/\.md$/i, '').toLowerCase();
      let note: NoteFile | undefined;
      for (const needle of wanted) {
        note = find((candidate) =>
          candidate.path.toLowerCase() === needle ||
          candidate.relativePath.toLowerCase() === needle ||
          candidate.title.toLowerCase() === needle ||
          candidate.title.toLowerCase() === needle.replace(/\.md$/i, '') ||
          normalize(candidate.relativePath) === normalize(needle)
        );
        if (note) break;
      }
      if (!note) {
        try {
          const refs = [ref.path, ref.relativePath, ref.title, ref.note]
            .filter((value): value is string => typeof value === 'string' && value.trim().length > 0);
          const resolved = await tauriAPI.resolveNotes(refs);
          if (resolved.length > 0) note = resolved[0];
        } catch {
          // fall through to the not-found error below
        }
      }
      if (!note) throw new Error(`Note "${ref.title ?? ref.path ?? ref.relativePath ?? ref.note}" was not found.`);
      live.handleSelectNote(note);
      return { note: { path: note.path, title: note.title } };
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
      else if (panel === 'aiAssistant') live.setShowAICoPilot(open);
      else if (panel === 'ingestionLogs') live.setIngestionHidden(!open);
      else throw new Error(`Panel "${panel}" is handled by another surface.`);
    },
    openModal: async (modal, payload = {}) => {
      const live = appBridgeLiveRef.current;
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

  return (
    <DocumentImports folders={folders} vaultPath={settings.vaultPath} key={settings.vaultPath} request={documentReviewRequest?.vault === settings.vaultPath ? documentReviewRequest : null} onPublished={() => { void handleAgentVaultChanged(); }} onRequestHandled={() => setDocumentReviewRequest(null)}>
    <RuntimeActivity>
    <ModelServiceRecovery key={settings.vaultPath} />
      {/* Background environment layer (behind the app, viewport-level) */}
      {settings.appearance.backgroundEnvironment !== 'none' && (
        <div
          aria-hidden="true"
          className={`prism-bg-environment prism-bg-${settings.appearance.backgroundEnvironment === 'solar-system' ? 'solar' : settings.appearance.backgroundEnvironment}`}
        />
      )}
    <TraceProvider notes={notes} activeNote={activeNote} layout={layout} onAutoOpen={(target) => navigateWorkspace(target)}>
    <div className="liquid-gloss-app flex flex-col h-screen w-screen bg-base text-slate-100 font-sans overflow-hidden">
      {/* The live app shell mounts behind the splash as soon as boot completes
          (or the reveal starts), while <SplashScreen /> stays overlaid on top.
          This lets the shell crossfade in from blur + scale instead of cutting
          abruptly from a dead black frame. */}
      {(!isBooting || splashReveal) && (
        <div
          className="app-shell-reveal flex flex-col flex-1 min-h-0"
          data-revealed={splashSettled ? 'settled' : splashReveal ? 'true' : 'false'}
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
          <JobsButton />
        </div>
      </div>
        <div className="vault-expanded" inert={panels.rail} aria-hidden={panels.rail} style={{ visibility: panels.rail ? 'hidden' : undefined }}>
          <MaterialSurface className="liquid-gloss-sidebar sidebar-content h-full">
          <Sidebar
            notes={notes}
            folders={folders}
            largeVaultMode={largeVaultMode}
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
            indexing={vaultIndexing}
            onSelectVault={handleSelectVault}
            onRefresh={() => fetchNotes()}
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
            sourcesReveal={sourcesReveal}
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
                pagedVault={largeVaultMode}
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
                  fetchNotes();
                  loadGraph();
                }}
              />
            </ErrorBoundary>
            )}
            graph={paneControls => showGraphPane && (
            <GraphViewContainer
              key={`${settings.appearance.themeStyle}|${settings.appearance.themeMode}|${settings.appearance.darkVariant ?? 'default'}`}
              graphData={graphData} graphMeta={graphMeta} largeVaultMode={largeVaultMode} vaultPath={settings.vaultPath} notes={notes} folders={folders} onSelectFolder={revealFolder}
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
              themeStyle={settings.appearance.themeStyle}
              themeMode={settings.appearance.themeMode}
              darkVariant={settings.appearance.darkVariant ?? 'default'}
              graph3dStyle={settings.appearance.graph3dStyle}
              brainDisplay={settings.appearance.brainDisplay}
              graphBioluminescence={settings.appearance.graphBioluminescence ?? true}
            />
            )}
            topics={paneControls => showTopicsPane && (
              <TopicsView
                largeVaultMode={largeVaultMode}
                onWikiLinkClick={handleWikiLinkClick}
                onViewInGraph={showTopicInGraph}
                onSearchTag={searchTopicInSidebar}
                onOpenNoteInSplit={handleOpenTitleInSplit}
                onVaultChanged={() => { void fetchNotes(); void loadGraph(); }}
                focusTag={topicsFocusTag}
                splitControls={paneControls}
              />
            )}
          />

          {(notebookVisited || layout === 'notebook') && (
            <div className="flex-1 min-w-0 h-full" style={{ display: layout === 'notebook' ? undefined : 'none' }}>
              <ErrorBoundary fallbackTitle="Notebook encountered an error">
                <StudyWorkspace config={settings.omniRoute} modelPicker={chatModelPicker} onVaultChanged={handleAgentVaultChanged} onConfigChange={handleProviderConfigChange} unsavedPaths={studyUnsavedPaths} key={settings.vaultPath} vaultPath={settings.vaultPath}
                  onImport={() => setIsIngestModalOpen(true)} onOpenSettings={() => openSettings('ai')}
                  onSourceChooserStateChange={handleSourceChooserState}
                  registerSourceChooserActions={registerSourceChooserActions}
                  onRevealSourcesSidebar={revealSourcesSidebar}
                  researchRequest={notebookResearchRequest}
                  onResearchRequestHandled={clearNotebookResearchRequest}
                  onOpenNote={async path => {
                    let found = notes.find(n => n.relativePath === path);
                    if (!found) {
                      try { found = (await tauriAPI.resolveNotes([path]))[0]; } catch { /* ignore */ }
                    }
                    if (found) handleSelectNote(found);
                  }} />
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
          <AssistantWorkspace expanded={expandedAI} autoExpanded={windowWidth < 1000} onExpand={toggleAIExpansion} onCollapse={closeAI} config={settings.omniRoute} onConfigChange={handleProviderConfigChange} modelPicker={chatModelPicker} onVaultChanged={handleAgentVaultChanged} key={settings.vaultPath} vaultPath={settings.vaultPath} openRequest={copilotOpenRequest}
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

      {/* Startup splash overlay (fades out once boot completes) */}
      {splashVisible && (
        <SplashScreen
          isLoading={isBooting}
          onFadeStart={() => setSplashReveal(true)}
          onFinish={() => setSplashVisible(false)}
          logo={settings.appearance.appIcon || undefined}
        />
      )}
    </div>
    </TraceProvider>
    </RuntimeActivity>
    </DocumentImports>
  );
}
