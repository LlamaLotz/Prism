import { withFolders } from '../services/folderGraph';
import { withTopics, topicId, type TopicGroup } from '../services/topicGraph';
import { buildGraphFocus, focusColor, type GraphFocus } from '../services/graphFocus';
import { linkerService } from '../services/linkerService';
import { listen } from '@tauri-apps/api/event';
import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { Box, ChevronDown, Layers, Square, X, FileText, Columns2, Sparkles, BookOpen, Plus, Tags, Search, Home, FolderOpen, Orbit, Network } from './icons';
import type { ContextMenuEntry } from '../services/contextMenuBus';
import type { Collection } from '../services/study';
import { GraphView, setGraphPalette as setPalette2D } from './GraphView';
import { GraphView3D, setGraphPalette as setPalette3D } from './GraphView3D';
import { GraphBrain3D, type BrainDisplay } from './graph/GraphBrain3D';
import { RetrievalTraceOverlay } from './trace/RetrievalTraceOverlay';
import { buildTraceGlow, type TraceGlow } from '../services/traceGlow';
import { useTrace } from './trace/TraceProvider';
import { GraphNode, GraphLink, NoteFile, GraphNeighborhoodPayload, tauriAPI } from '../types';
import { clampBrainNodeSize } from '../defaultSettings';
import {
  graphFromNeighborhood,
  graphNodeFromRecord,
  isTauriRuntime,
  type GraphNeighborhoodInfo,
} from '../services/graphNeighborhood';
import { GraphIndexResolver } from '../services/graphIndex';
import {
  MAX_INTERACTIVE_FORCE_NODES,
  BRAIN_BINARY_NOTE_THRESHOLD,
  type GraphHighScaleInfo,
} from '../utils/graphScale';

const GRAPH_MODE_KEY = 'prism_graph_mode';
const GRAPH_FOLDERS_KEY = 'prism_graph_folders';
const GRAPH_TOPICS_KEY = 'prism_graph_topics';

type ThemeStyle = 'industrial' | 'gloss';
type ThemeMode = 'dark' | 'light';

interface GraphViewContainerProps {
  graphData: { nodes: GraphNode[]; links: GraphLink[] };
  /** Vault metadata used to resolve trace block paths to parent note titles. */
  notes?: NoteFile[];
  folders?:string[];
  onSelectFolder?:(path:string)=>void;
  /** Optional hook for topic-node activation (FE-6 focus wiring). */
  onSelectTopic?:(tag:string)=>void;
  /** Quick jump from a focused topic to the Topics view. */
  onViewTopicView?:(tag:string)=>void;
  /** Quick jump from a focused topic to Sidebar tag search. */
  onSearchTag?:(tag:string)=>void;
  /** Generic sidebar search request (folder hub "Search in Sidebar"). */
  onSearchSidebar?:(query:string)=>void;
  /** Open a graph note in split view. */
  onOpenNoteInSplit?:(ref:string)=>void;
  /** Find notes related to this graph note in the AI sidebar. */
  onFindRelatedNotesInAI?:(ref:string)=>void;
  /** Every notebook in the vault, listed in the right-click Add to Notebook submenu. */
  notebooks?: Collection[];
  /** True while a notebook is open (legacy flag; Add to Notebook is always offered). */
  notebookActive?: boolean;
  /** True when the note already belongs to the notebook's sources. */
  isNoteInNotebook?: (noteRef: string, notebookId: string) => boolean;
  /** Toggle a note's membership in any notebook from its context menu. */
  onToggleNoteInNotebook?: (noteRef: string, notebookId: string) => void;
  /** Create a new notebook seeded with the right-clicked note. */
  onCreateNotebookWithNote?: (noteRef: string) => void;
  /** External request to focus a topic in the graph (enables Topics layer). */
  focusTopic?:{tag:string;ts:number}|null;
  /** External request to switch 2D/3D mode. */
  modeRequest?:{mode:'2d'|'3d';ts:number}|null;
  activeNote: NoteFile | null;
  onSelectNoteByTitle: (title: string) => void;
  /** Close the graph pane when the workspace is split. */
  onClose?: () => void;
  backgroundPattern: 'grid' | 'mesh' | 'solid';
  defaultGraphMode: '2d' | '3d';
  persistNodePositions: boolean;
  autoRotateOnLoad: boolean;
  autoRotateSpeed: number;
  labelQuality: 'standard' | 'high';
  nodeColor: string;
  /** App-wide accent color; Brain Graph notes/links follow it unless graphNodeColor is customized. */
  accentColor?: string;
  themeStyle: ThemeStyle;
  themeMode: ThemeMode;
  /** Dark-only palette variant (Default Dark / Pure Black) for the 3D brain. */
  darkVariant?: 'default' | 'pure-black';
  /** 3D graph style configured in Settings -> Graph. */
  graph3dStyle?: 'regular' | 'brain';
  /** Brain display mode configured in Settings -> Graph (only used when graph3dStyle === 'brain'). */
  brainDisplay?: BrainDisplay;
  /** Brain note/link size multiplier (0.35..2.5, default 1). */
  brainNodeSize?: number;
  /** Live persistence callback when the user drags the Brain Node Size slider. */
  onBrainNodeSizeChange?: (size: number) => void;
  /** Persist graph3dStyle='brain' when the high-scale banner switches styles. */
  onRequestBrain3D?: () => void;
  /** Subtle bloom and luminous glow toggle shared by Regular 3D and Brain. */
  graphBioluminescence?: boolean;
}

/** Compact accessible popover for live Brain node + link size scaling. */
const BrainNodeSizeControl: React.FC<{
  value: number;
  onChange: (value: number) => void;
}> = ({ value, onChange }) => {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const clamped = clampBrainNodeSize(value);
  const percent = Math.round(clamped * 100);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  return (
    <div className="graph-show-menu brain-node-size-control" ref={rootRef} data-brain-node-size={clamped}>
      <button
        ref={triggerRef}
        type="button"
        className="graph-show-trigger"
        aria-label="Brain node size controls"
        title="Brain node & link size"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
      >
        <span className="graph-show-label">Size</span>
        <span className="tabular-nums">{percent}%</span>
      </button>
      {open && (
        <div
          className="graph-show-menu-popup"
          role="dialog"
          aria-label="Brain node & link size"
          style={{ padding: 12, minWidth: 220, display: 'flex', flexDirection: 'column', gap: 8 }}
        >
          <label style={{ display: 'flex', flexDirection: 'column', gap: 6, fontSize: 11 }}>
            <span>Node &amp; link size</span>
            <input
              type="range"
              min={0.35}
              max={2.5}
              step={0.05}
              value={clamped}
              aria-label="Brain node size"
              onChange={(event) => onChange(Number(event.target.value))}
              className="w-full accent-brand-500"
            />
          </label>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', fontSize: 11 }}>
            <span className="tabular-nums">{percent}%</span>
            <button
              type="button"
              className="rounded px-2 py-1 text-[11px] font-medium text-brand-300 hover:bg-brand-500/10"
              onClick={() => onChange(1)}
            >
              Reset 100%
            </button>
          </div>
        </div>
      )}
    </div>
  );
};

/** Layers dropdown in the graph toolbar. Rows use native checkboxes so the
 *  menu can stay open while layers are toggled; outside pointerdown and Escape
 *  close it, and Escape returns focus to the trigger. */
const GraphShowMenu: React.FC<{
  showFolders: boolean;
  showTopics: boolean;
  onToggleFolders: (checked: boolean) => void;
  onToggleTopics: (checked: boolean) => void;
}> = ({ showFolders, showTopics, onToggleFolders, onToggleTopics }) => {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuId = useId();
  const nonDefault = showTopics || !showFolders;

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  return (
    <div className="graph-show-menu" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className="graph-show-trigger"
        title="Show graph layers"
        aria-label="Show graph layers"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        onClick={() => setOpen((value) => !value)}
      >
        <Layers className="w-3.5 h-3.5 shrink-0" aria-hidden="true" filled={open || nonDefault} />
        <span className="graph-show-label">Show</span>
        <ChevronDown className="graph-show-chevron w-3 h-3 shrink-0" aria-hidden="true" filled={open} />
        {nonDefault && <span className="graph-show-dot" aria-hidden="true" />}
      </button>
      {open && (
        <div id={menuId} className="graph-show-menu-popup" role="menu" aria-label="Show graph layers">
          <label className="graph-show-row" role="menuitemcheckbox" aria-checked={showFolders}>
            <input
              type="checkbox"
              checked={showFolders}
              onChange={(event) => onToggleFolders(event.target.checked)}
            />
            <span>Folders</span>
          </label>
          <label className="graph-show-row" role="menuitemcheckbox" aria-checked={showTopics}>
            <input
              type="checkbox"
              checked={showTopics}
              onChange={(event) => onToggleTopics(event.target.checked)}
            />
            <span>Topics</span>
          </label>
        </div>
      )}
    </div>
  );
};

/**
 * Hosts the knowledge graph pane and its layer/mode controls. The 2D/3D
 * choice is persisted (prism_graph_mode) so the graph reopens in the same
 * mode. The controls live here so they can be injected into either graph
 * component's toolbar header (toolbarExtra) while the graph bodies stay
 * self-contained.
 */
export const GraphViewContainer: React.FC<GraphViewContainerProps> = ({
  graphData, notes=[], folders=[], onSelectFolder, onSelectTopic, onViewTopicView, onSearchTag, onSearchSidebar, onOpenNoteInSplit, onFindRelatedNotesInAI, notebooks=[], notebookActive=false, isNoteInNotebook, onToggleNoteInNotebook, onCreateNotebookWithNote, focusTopic=null, modeRequest=null,
  activeNote,
  onSelectNoteByTitle,
  onClose,
  backgroundPattern = 'grid',
  defaultGraphMode = '2d',
  persistNodePositions = true,
  autoRotateOnLoad = false,
  autoRotateSpeed = 0.67,
  labelQuality = 'high',
  nodeColor = '#38BDF8',
  accentColor = '#38BDF8',
  themeStyle = 'industrial',
  themeMode = 'dark',
  darkVariant = 'default',
  graph3dStyle = 'regular',
  brainDisplay = 'living',
  brainNodeSize = 1,
  onBrainNodeSizeChange,
  onRequestBrain3D,
  graphBioluminescence = true,
}) => {
  // Re-theme both graph palettes synchronously during every render — the
  // module-level let assignments are cheap and this guarantees that the
  // GraphView/GraphView3D effects (which read COLOR_ACTIVE etc.) always
  // see the correct color before their first D3/Three.js paint.
  //
  // A useRef guard was tried here but it backfired: on initial mount (or
  // remount from a key change) useRef is initialized WITH the current prop,
  // so the guard evaluates to false and the first setPalette call is skipped
  // entirely — the graph would paint in default orange before useEffect fired.
  setPalette2D(nodeColor);
  setPalette3D(nodeColor);
  const trace = useTrace();
  const traceProjectorRef = useRef<((id: string) => { x: number; y: number } | null) | null>(null);
  const projectTraceNode = useCallback((id: string) => traceProjectorRef.current?.(id) ?? null, []);
  // Open in the configured default mode; a user who explicitly picked a mode
  // before (key stored) keeps their choice.
  const [graphMode, setGraphMode] = useState<'2d' | '3d'>(
    () =>
      (localStorage.getItem(GRAPH_MODE_KEY) === '2d' ||
      localStorage.getItem(GRAPH_MODE_KEY) === '3d'
        ? localStorage.getItem(GRAPH_MODE_KEY)
        : defaultGraphMode) as '2d' | '3d'
  );

  const [showFolders, setShowFolders] = useState(
    () => localStorage.getItem(GRAPH_FOLDERS_KEY) !== 'false'
  );
  const [showTopics, setShowTopics] = useState(
    () => localStorage.getItem(GRAPH_TOPICS_KEY) === 'true'
  );
  const [topicGroups, setTopicGroups] = useState<TopicGroup[]>([]);
  const topicRequestRef = useRef(0);

  // Focus lives above the renderers so 2D/3D share it. In the large-graph
  // backend paths the focused hub may sit outside the returned neighborhood;
  // it is resolved lazily with the graph version via find_graph_nodes.
  const [pinnedFocusId, setPinnedFocusId] = useState<string | null>(null);
  const [hoverFocusId, setHoverFocusId] = useState<string | null>(null);
  const [asyncFocus, setAsyncFocus] = useState<{ id: string; focus: GraphFocus } | null>(null);

  const isTauri = useMemo(() => isTauriRuntime(), []);
  const [backendNeighborhood, setBackendNeighborhood] = useState<GraphNeighborhoodPayload | null>(null);
  const [liveGraphVersion, setLiveGraphVersion] = useState<number | null>(null);
  const [graphRefreshTick, setGraphRefreshTick] = useState(0);
  const neighborhoodSeqRef = useRef(0);
  const neighborhoodInFlightRef = useRef<{
    key: string;
    promise: Promise<number | null>;
  } | null>(null);
  const latestNeighborhoodParamsRef = useRef<{
    activeNotePath: string | null;
    focusId: string | null;
    includeTopics: boolean;
  }>({ activeNotePath: null, focusId: null, includeTopics: false });

  const activePath = activeNote?.path ?? activeNote?.relativePath ?? null;
  const focusSeedId = pinnedFocusId ?? hoverFocusId ?? null;

  // Coalesced neighborhood refresh: `get_graph_neighborhood` returns the
  // bounded interactive subset + full-vault totals. Do nothing while hidden;
  // resume on visibility. Browser mocks that do not implement the command
  // return null and keep the existing client-side limitInteractiveGraph path.
  const fetchNeighborhood = useCallback(
    async (
      params: { activeNotePath: string | null; focusId: string | null; includeTopics: boolean },
      options: { force?: boolean } = {},
    ): Promise<number | null> => {
      if (!isTauri) return null;
      if (typeof document !== 'undefined' && document.hidden) return null;
      const key = `${params.activeNotePath ?? ''}|${params.focusId ?? ''}|${params.includeTopics ? 1 : 0}`;
      const inFlight = neighborhoodInFlightRef.current;
      if (!options.force && inFlight && inFlight.key === key) return inFlight.promise;
      if (inFlight) {
        try {
          await inFlight.promise;
        } catch {
          /* ignore the superseded request */
        }
      }
      if (typeof document !== 'undefined' && document.hidden) return null;
      const seq = ++neighborhoodSeqRef.current;
      const promise = (async (): Promise<number | null> => {
        try {
          const payload = await tauriAPI.getGraphNeighborhood({
            activeNotePath: params.activeNotePath,
            focusId: params.focusId,
            maxNodes: MAX_INTERACTIVE_FORCE_NODES,
            includeTopics: params.includeTopics,
          });
          if (seq !== neighborhoodSeqRef.current) return null;
          if (
            !payload ||
            !Array.isArray(payload.nodes) ||
            !Array.isArray(payload.links) ||
            typeof payload.version !== 'number' ||
            typeof payload.totalNodes !== 'number'
          ) {
            setBackendNeighborhood(null);
            return null;
          }
          setBackendNeighborhood(payload);
          setLiveGraphVersion(payload.version);
          return payload.version;
        } catch {
          if (seq === neighborhoodSeqRef.current) {
            // Real branch backend stubs / browser mode: keep the legacy path.
            setBackendNeighborhood(null);
          }
          return null;
        }
      })();
      neighborhoodInFlightRef.current = { key, promise };
      try {
        return await promise;
      } finally {
        if (neighborhoodInFlightRef.current?.promise === promise) {
          neighborhoodInFlightRef.current = null;
        }
      }
    },
    [isTauri],
  );

  const reloadNeighborhoodForStale = useCallback(
    () => fetchNeighborhood(latestNeighborhoodParamsRef.current, { force: true }),
    [fetchNeighborhood],
  );

  const neighborhoodParams = { activeNotePath: activePath, focusId: focusSeedId, includeTopics: showTopics };
  latestNeighborhoodParamsRef.current = neighborhoodParams;
  useEffect(() => {
    if (!isTauri) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let visibilityAttached = false;
    let pending = true;
    const removeVisibility = () => {
      if (!visibilityAttached || typeof document === 'undefined') return;
      document.removeEventListener('visibilitychange', onVisibility);
      visibilityAttached = false;
    };
    const run = () => {
      timer = null;
      if (disposed) return;
      if (typeof document !== 'undefined' && document.hidden) {
        pending = true;
        if (!visibilityAttached) {
          document.addEventListener('visibilitychange', onVisibility);
          visibilityAttached = true;
        }
        return;
      }
      pending = false;
      void fetchNeighborhood(latestNeighborhoodParamsRef.current);
    };
    const onVisibility = () => {
      if (typeof document !== 'undefined' && document.hidden) return;
      removeVisibility();
      if (disposed) return;
      if (pending) run();
    };
    run();
    return () => {
      disposed = true;
      if (timer) clearTimeout(timer);
      removeVisibility();
    };
  }, [isTauri, activePath, focusSeedId, showTopics, graphRefreshTick, graphData, fetchNeighborhood]);

  // Vault deltas coalesce into one refresh; hidden panes wait until visible.
  useEffect(() => {
    if (!isTauri) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let pending = false;
    const flush = () => {
      timer = null;
      if (disposed || pending) return;
      pending = false;
      setGraphRefreshTick((tick) => tick + 1);
    };
    const schedule = () => {
      if (disposed) return;
      if (typeof document !== 'undefined' && document.hidden) {
        pending = true;
        return;
      }
      if (timer) return;
      timer = setTimeout(flush, 120);
    };
    const onVisibility = () => {
      if (typeof document !== 'undefined' && document.hidden) return;
      if (pending) {
        pending = false;
        if (!timer) timer = setTimeout(flush, 0);
      }
    };
    listen('vault-tree-delta', (event: any) => {
      const delta = event?.payload;
      if (!delta || typeof delta.graphVersion !== 'number') return;
      schedule();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {
        /* event bridge unavailable in browser mode */
      });
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', onVisibility);
    }
    return () => {
      disposed = true;
      if (timer) clearTimeout(timer);
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', onVisibility);
      }
      unlisten?.();
    };
  }, [isTauri]);

  const backendConversion = useMemo(
    () => (backendNeighborhood ? graphFromNeighborhood(backendNeighborhood) : null),
    [backendNeighborhood],
  );
  const deferToBackend =
    isTauri &&
    !backendConversion &&
    (graphData.nodes.length > MAX_INTERACTIVE_FORCE_NODES || graphData.nodes.length === 0);
  const useBackendGraph = !!backendConversion || deferToBackend;
  const effectiveGraphVersion = backendConversion?.info.version ?? liveGraphVersion ?? null;
  const totalGraphNodes = Math.max(
    backendConversion?.info.totalNodes ?? 0,
    graphData.nodes.length,
  );
  const binaryBrainActive =
    isTauri &&
    graphMode === '3d' &&
    graph3dStyle === 'brain' &&
    totalGraphNodes > BRAIN_BINARY_NOTE_THRESHOLD;

  // Topic groups are only fetched for the legacy/browser path while the layer
  // is visible. The backend neighborhood supplies topic nodes when requested.
  useEffect(() => {
    if (!showTopics || useBackendGraph) {
      if (!showTopics) {
        topicRequestRef.current += 1;
        setTopicGroups([]);
      }
      return;
    }

    let disposed = false;
    let unlisten: (() => void) | undefined;
    const load = () => {
      const requestId = ++topicRequestRef.current;
      linkerService
        .getTopicGroups()
        .then((groups) => {
          if (disposed || requestId !== topicRequestRef.current) return;
          setTopicGroups(groups);
        })
        .catch((error) => {
          if (disposed || requestId !== topicRequestRef.current) return;
          console.error('Failed to load topic groups for graph:', error);
          setTopicGroups([]);
        });
    };

    load();
    listen('vault-changed', load)
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((error) => console.error('Failed to listen for vault changes:', error));

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [showTopics, graphData, useBackendGraph]);

  const EMPTY_GRAPH_DATA = useMemo<{ nodes: GraphNode[]; links: GraphLink[] }>(
    () => ({ nodes: [], links: [] }),
    [],
  );

  const data = useMemo(() => {
    if (backendConversion) {
      let graph = backendConversion.graph;
      if (showFolders) {
        // Truncated neighborhoods only contain the relevant branches; deriving
        // folders from those notes avoids pulling every vault folder into the
        // small interactive graph. Small/non-truncated payloads keep the full
        // folder layer so they look identical to today.
        graph = withFolders(graph, backendNeighborhood?.truncated ? [] : folders);
      }
      return graph;
    }
    if (deferToBackend) return EMPTY_GRAPH_DATA;
    const base = showFolders ? withFolders(graphData, folders) : graphData;
    return showTopics ? withTopics(base, topicGroups) : base;
  }, [
    backendConversion,
    backendNeighborhood,
    deferToBackend,
    EMPTY_GRAPH_DATA,
    graphData,
    folders,
    showFolders,
    showTopics,
    topicGroups,
  ]);

  // Map trace paths onto the real graph titles so the nodes and links
  // themselves glow; the overlay is reserved for things the graph cannot own.
  const syncTraceGlow = useMemo(
    () => (trace.active ? buildTraceGlow(trace, data, notes) : null),
    [trace.active, trace.nodes, trace.edges, trace.selected, trace.queryAnchor, data, notes],
  );
  const [resolvedTraceGlow, setResolvedTraceGlow] = useState<TraceGlow | null>(null);
  useEffect(() => {
    if (
      !trace.active ||
      !backendConversion ||
      binaryBrainActive ||
      effectiveGraphVersion === null
    ) {
      setResolvedTraceGlow(null);
      return;
    }
    const resolver = new GraphIndexResolver({
      version: effectiveGraphVersion,
      includeFolders: showFolders,
      includeTopics: showTopics,
      onStale: reloadNeighborhoodForStale,
    });
    let cancelled = false;
    const queries = collectTraceQueryIds(trace);
    if (queries.length === 0) {
      setResolvedTraceGlow(syncTraceGlow);
      return () => {
        cancelled = true;
      };
    }
    (async () => {
      const matches = await resolver.findNodes(queries);
      if (cancelled || matches.stale) return;
      const indices = [...new Set(matches.items.map((item) => item.index))];
      if (indices.length === 0) {
        if (!cancelled) setResolvedTraceGlow(syncTraceGlow);
        return;
      }
      const records = await resolver.getNodes(indices);
      if (cancelled || records.stale) return;
      const existingIds = new Set(data.nodes.map((node) => node.id));
      const extraNodes = records.items
        .map(graphNodeFromRecord)
        .filter((node) => !existingIds.has(node.id));
      const extraNotes: NoteFile[] = records.items.map((record) => ({
        path: record.path,
        relativePath: record.id,
        name: record.title,
        title: record.title,
        updatedAt: 0,
      }));
      const augmented = {
        nodes: extraNodes.length ? [...data.nodes, ...extraNodes] : data.nodes,
        links: data.links,
      };
      const glow = buildTraceGlow(trace, augmented, [...notes, ...extraNotes]);
      if (!cancelled) setResolvedTraceGlow(glow);
    })().catch(() => {
      if (!cancelled) setResolvedTraceGlow(syncTraceGlow);
    });
    return () => {
      cancelled = true;
    };
  }, [
    trace.active,
    trace.nodes,
    trace.edges,
    trace.selected,
    trace.queryAnchor,
    backendConversion,
    binaryBrainActive,
    effectiveGraphVersion,
    showFolders,
    showTopics,
    data,
    notes,
    syncTraceGlow,
    reloadNeighborhoodForStale,
  ]);
  const traceGlow = binaryBrainActive
    ? null
    : backendConversion
      ? resolvedTraceGlow ?? syncTraceGlow
      : syncTraceGlow;

  const pinnedBase = useMemo(
    () => (pinnedFocusId ? buildGraphFocus(data, pinnedFocusId) : null),
    [data, pinnedFocusId],
  );
  const hoverBase = useMemo(
    () => (hoverFocusId ? buildGraphFocus(data, hoverFocusId) : null),
    [data, hoverFocusId],
  );
  const pinnedFocus =
    pinnedBase ?? (asyncFocus && asyncFocus.id === pinnedFocusId ? asyncFocus.focus : null);
  const hoverFocus =
    hoverBase ?? (asyncFocus && asyncFocus.id === hoverFocusId ? asyncFocus.focus : null);
  const focus = useMemo(() => {
    const active = hoverFocus ?? pinnedFocus;
    if (!active) return null;
    // A hovered hub takes precedence, but hovering the pinned hub itself is
    // still a pinned focus (the chip keeps its clear action).
    const pinned = !!pinnedFocus && (!hoverFocus || hoverFocus.hubId === pinnedFocus.hubId);
    return { ...active, pinned };
  }, [hoverFocus, pinnedFocus]);

  const focusTargetId = hoverFocusId ?? pinnedFocusId;
  useEffect(() => {
    if (!focusTargetId) {
      setAsyncFocus(null);
      return;
    }
    if (pinnedBase && pinnedBase.hubId === focusTargetId && focusTargetId === pinnedFocusId && !hoverFocusId) {
      setAsyncFocus(null);
      return;
    }
    if (hoverBase && hoverBase.hubId === focusTargetId && focusTargetId === hoverFocusId) {
      setAsyncFocus(null);
      return;
    }
    if (
      !isTauri ||
      effectiveGraphVersion === null ||
      !(backendConversion || binaryBrainActive || deferToBackend)
    ) {
      setAsyncFocus(null);
      return;
    }
    let cancelled = false;
    const resolver = new GraphIndexResolver({
      version: effectiveGraphVersion,
      includeFolders: showFolders,
      includeTopics: showTopics,
      onStale: reloadNeighborhoodForStale,
    });
    (async () => {
      const matches = await resolver.findNodes([focusTargetId]);
      if (cancelled || matches.stale || matches.items.length === 0) {
        if (!cancelled) setAsyncFocus(null);
        return;
      }
      const records = await resolver.getNodes([matches.items[0].index]);
      if (cancelled || records.stale || records.items.length === 0) {
        if (!cancelled) setAsyncFocus(null);
        return;
      }
      const record = records.items[0];
      const kind: GraphFocus['kind'] =
        focusTargetId.startsWith('folder:') || record.kind === 'folder'
          ? 'folder'
          : focusTargetId.startsWith('topic:') || record.kind === 'topic'
            ? 'topic'
            : 'note';
      const label =
        kind === 'folder'
          ? record.title || `📁 ${record.id}`
          : kind === 'topic'
            ? record.title || `@${record.id.replace(/^topic:/, '')}`
            : record.title || record.id;
      const ids = new Set<string>([focusTargetId]);
      if (backendConversion) {
        for (const node of backendConversion.graph.nodes) ids.add(node.id);
      }
      setAsyncFocus({
        id: focusTargetId,
        focus: { hubId: focusTargetId, kind, label, ids },
      });
    })().catch(() => {
      if (!cancelled) setAsyncFocus(null);
    });
    return () => {
      cancelled = true;
    };
  }, [
    focusTargetId,
    pinnedFocusId,
    hoverFocusId,
    pinnedBase,
    hoverBase,
    isTauri,
    effectiveGraphVersion,
    backendConversion,
    binaryBrainActive,
    deferToBackend,
    showFolders,
    showTopics,
    reloadNeighborhoodForStale,
  ]);

  const clearFocus = () => {
    setPinnedFocusId(null);
    setHoverFocusId(null);
  };

  const toggleFocus = (id: string) => {
    if (pinnedFocusId === id) {
      setPinnedFocusId(null);
      setHoverFocusId(null);
    } else {
      setPinnedFocusId(id);
    }
  };

  const handleHoverFocus = (id: string | null) => setHoverFocusId(id);

  // A focused layer/node can disappear when Folders or Topics is switched off
  // (or when a vault change removes it). Drop the stale focus immediately.
  // Skip this for backend-truncated/binary graphs whose subset intentionally
  // omits many nodes; the async resolver owns validity there.
  useEffect(() => {
    if (useBackendGraph || binaryBrainActive) return;
    const ids = new Set(data.nodes.map((node) => node.id));
    if (pinnedFocusId && !ids.has(pinnedFocusId)) setPinnedFocusId(null);
    if (hoverFocusId && !ids.has(hoverFocusId)) setHoverFocusId(null);
  }, [data, pinnedFocusId, hoverFocusId, useBackendGraph, binaryBrainActive]);

  // Opening a note always returns the graph to its neutral state, whether the
  // note was opened from a graph node, the sidebar, or a wiki link.
  const activeNoteKey = activeNote?.path ?? activeNote?.relativePath ?? activeNote?.title ?? '';
  useEffect(() => {
    setPinnedFocusId(null);
    setHoverFocusId(null);
  }, [activeNoteKey]);

  // Escape clears focus without touching the force simulation or the camera.
  useEffect(() => {
    if (!pinnedFocusId && !hoverFocusId) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      if (document.querySelector('dialog[open]')) return;
      setPinnedFocusId(null);
      setHoverFocusId(null);
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [pinnedFocusId, hoverFocusId]);

  const selectNode = useCallback(
    (node: GraphNode) => {
      if (node.kind === 'folder') {
        toggleFocus(node.id);
        onSelectFolder?.(node.folderPath ?? '');
        return;
      }
      if (node.kind === 'topic') {
        toggleFocus(node.id);
        onSelectTopic?.(node.tag ?? node.title.replace(/^@/, ''));
        return;
      }
      clearFocus();
      onSelectNoteByTitle(node.id);
    },
    [pinnedFocusId, onSelectFolder, onSelectTopic, onSelectNoteByTitle],
  );

  const select = (id: string) => {
    const node = data.nodes.find((candidate) => candidate.id === id);
    if (node) {
      selectNode(node);
      return;
    }
    if (id.startsWith('folder:')) {
      toggleFocus(id);
      onSelectFolder?.(id.slice('folder:'.length));
      return;
    }
    if (id.startsWith('topic:')) {
      const tag = id.slice('topic:'.length).replace(/^@+/, '');
      toggleFocus(id);
      onSelectTopic?.(tag);
      return;
    }
    clearFocus();
    onSelectNoteByTitle(id);
  };

  const focusChip = focus ? (
    <div
      className="graph-focus-chip"
      data-graph-focus-chip
      data-graph-focus-kind={focus.kind}
      data-graph-focus-pinned={focus.pinned ? 'true' : 'false'}
    >
      <span
        className="graph-focus-dot"
        style={{ backgroundColor: focusColor(focus.kind) }}
        aria-hidden="true"
      />
      <span className="graph-focus-text">
        <span className="graph-focus-verb">{focus.pinned ? 'Focus' : 'Preview'}:</span>{' '}
        <span className="graph-focus-label" title={focus.label}>{focus.label}</span>
      </span>
      {focus.pinned && (
        <button
          type="button"
          className="graph-focus-clear"
          aria-label="Clear graph focus"
          title="Clear graph focus"
          onClick={clearFocus}
        >
          <X size={12} aria-hidden="true" />
        </button>
      )}
      {focus.kind === 'topic' && (
        <>
          <button
            type="button"
            className="graph-focus-jump"
            title="Open this topic in Topics view"
            onClick={() => onViewTopicView?.(focus.label.replace(/^@+/, ''))}
          >
            Topics view
          </button>
          <button
            type="button"
            className="graph-focus-jump"
            title="Search notes for this tag in the Sidebar"
            onClick={() => onSearchTag?.(focus.label.replace(/^@+/, ''))}
          >
            Search notes
          </button>
        </>
      )}
    </div>
  ) : null;

  const switchMode = (mode: '2d' | '3d') => {
    setGraphMode(mode);
    localStorage.setItem(GRAPH_MODE_KEY, mode);
  };

  // Declarative panel-specific graph menus. Node/hub menus are shared by the
  // 2D SVG graph, the regular 3D graph and the 3D Brain graph; each renderer
  // contributes its own empty-canvas reset + auto-rotate actions.
  const searchSidebarFor = (query: string) => {
    if (onSearchSidebar) onSearchSidebar(query);
    else onSearchTag?.(query.replace(/^@+/, ''));
  };
  const buildNodeMenu = (node: GraphNode | null): ContextMenuEntry[] => {
    if (!node) return [];
    if (node.kind === 'folder' || node.kind === 'topic') {
      const tag = String(node.tag ?? node.title ?? '').replace(/^@+/, '').trim();
      const folder = (node.folderPath ?? node.title.replace(/^[?\s]+/, '')).trim();
      const items: ContextMenuEntry[] = [
        { kind: 'item', id: 'focus-cluster', label: 'Focus Cluster', icon: Network, onSelect: () => { setPinnedFocusId(node.id); setHoverFocusId(null); } },
        { kind: 'item', id: 'search-sidebar', label: 'Search in Sidebar', icon: Search, onSelect: () => { if (node.kind === 'topic') searchSidebarFor(`@${tag}`); else searchSidebarFor(folder); } },
      ];
      if (node.kind === 'topic') {
        items.push({ kind: 'item', id: 'open-topics-view', label: 'Open in Topics View', icon: Tags, onSelect: () => onViewTopicView?.(tag) });
      }
      return items;
    }
    const items: ContextMenuEntry[] = [
      { kind: 'item', id: 'open-note', label: 'Open Note', icon: FileText, onSelect: () => select(node.id) },
      { kind: 'item', id: 'open-split', label: 'Open in Split View', icon: Columns2, onSelect: () => { if (onOpenNoteInSplit) onOpenNoteInSplit(node.id); else select(node.id); } },
      { kind: 'item', id: 'focus-neighbors', label: 'Focus Neighbors', icon: Network, onSelect: () => { setPinnedFocusId(node.id); setHoverFocusId(null); } },
      { kind: 'item', id: 'find-related-ai', label: 'Find Related Notes in AI', icon: Sparkles, onSelect: () => onFindRelatedNotesInAI?.(node.title || node.id) },
    ];
    if (notebookActive) {
      // Legacy callers keep their single active-notebook action.
    }
    const noteRef = node.id || node.title;
    const notebookEntries: ContextMenuEntry[] = notebooks.map(notebook => ({
      kind: 'item',
      id: `notebook-${notebook.id}`,
      label: notebook.title,
      checked: isNoteInNotebook?.(noteRef, notebook.id) ?? false,
      onSelect: () => onToggleNoteInNotebook?.(noteRef, notebook.id),
    }));
    if (notebookEntries.length) notebookEntries.push({ kind: 'separator', id: 'sep-new-notebook' });
    notebookEntries.push({
      kind: 'item',
      id: 'new-notebook',
      label: 'New notebook…',
      icon: Plus,
      onSelect: () => onCreateNotebookWithNote?.(noteRef),
    });
    items.push({
      kind: 'item',
      id: 'add-notebook',
      label: 'Add to Notebook',
      icon: BookOpen,
      submenu: notebookEntries,
      scrollable: true,
    });
    return items;
  };
  const buildEmptyMenu = (options: { onReset: () => void; autoRotate?: boolean; onToggleAutoRotate?: () => void }): ContextMenuEntry[] => {
    const items: ContextMenuEntry[] = [
      { kind: 'item', id: 'reset-camera', label: 'Reset / Fit Camera', icon: Home, onSelect: options.onReset },
      { kind: 'separator', id: 'sep-layers' },
      { kind: 'item', id: 'toggle-folders-layer', label: 'Toggle Folders Layer', icon: FolderOpen, checked: showFolders, onSelect: () => toggleFolders(!showFolders) },
      { kind: 'item', id: 'toggle-topics-layer', label: 'Toggle Topics Layer', icon: Tags, checked: showTopics, onSelect: () => toggleTopics(!showTopics) },
      { kind: 'separator', id: 'sep-mode' },
      { kind: 'item', id: 'switch-mode', label: graphMode === '2d' ? 'Switch to 3D' : 'Switch to 2D', icon: graphMode === '2d' ? Box : Square, onSelect: () => switchMode(graphMode === '2d' ? '3d' : '2d') },
    ];
    if (graphMode === '3d' && options.onToggleAutoRotate) {
      items.push({ kind: 'item', id: 'toggle-auto-rotate', label: 'Toggle Auto-Rotate', icon: Orbit, checked: !!options.autoRotate, onSelect: options.onToggleAutoRotate });
    }
    return items;
  };

  // External mode request from the agent controller (ui_navigate graph3d).
  useEffect(() => {
    if (!modeRequest?.ts) return;
    switchMode(modeRequest.mode);
  }, [modeRequest?.ts, modeRequest?.mode]);

  const [pendingTopicFocus, setPendingTopicFocus] = useState<{ tag: string; ts: number } | null>(null);
  // External focus request (Topics view "View in Graph" / Sidebar shortcut):
  // enable the Topics layer and pin the hub once its group is loaded.
  useEffect(() => {
    if (!focusTopic?.ts) return;
    setShowTopics(true);
    localStorage.setItem(GRAPH_TOPICS_KEY, 'true');
    setHoverFocusId(null);
    setPendingTopicFocus({ tag: String(focusTopic.tag ?? '').replace(/^[@#]+/, ''), ts: focusTopic.ts });
  }, [focusTopic?.ts]);
  useEffect(() => {
    if (!pendingTopicFocus) return;
    const id = topicId(pendingTopicFocus.tag);
    if (data.nodes.some((node) => node.id === id)) {
      setPinnedFocusId(id);
      setPendingTopicFocus(null);
    }
  }, [pendingTopicFocus, data]);

  const toggleFolders = (checked: boolean) => {
    setShowFolders(checked);
    localStorage.setItem(GRAPH_FOLDERS_KEY, String(checked));
  };
  const toggleTopics = (checked: boolean) => {
    setShowTopics(checked);
    localStorage.setItem(GRAPH_TOPICS_KEY, String(checked));
  };

  const switchToBrain3D = () => {
    switchMode('3d');
    onRequestBrain3D?.();
  };

  const toggle = (
    <div className="graph-switcher">
      <GraphShowMenu
        showFolders={showFolders}
        showTopics={showTopics}
        onToggleFolders={toggleFolders}
        onToggleTopics={toggleTopics}
      />
      {graphMode === '3d' && graph3dStyle === 'brain' && (
        <BrainNodeSizeControl
          value={brainNodeSize}
          onChange={(value) => onBrainNodeSizeChange?.(value)}
        />
      )}
      <div className="seg-control graph-mode-group" role="group" aria-label="Graph mode">
        <button
          type="button"
          className="seg-button"
          aria-label="2D Graph"
          title="2D Graph"
          aria-pressed={graphMode === '2d'}
          onClick={() => switchMode('2d')}
        >
          <Square size={16} aria-hidden="true" filled={graphMode === '2d'} />
        </button>
        <button
          type="button"
          className="seg-button"
          aria-label="3D Graph"
          title="3D Graph"
          aria-pressed={graphMode === '3d'}
          onClick={() => switchMode('3d')}
        >
          <Box size={16} aria-hidden="true" filled={graphMode === '3d'} />
        </button>
      </div>
    </div>
  );

  return (
    <>
      {graphMode === '2d' ? (
        <GraphView
          graphData={data}
          activeNote={activeNote}
          onSelectNoteByTitle={select}
          toolbarExtra={toggle}
          onClose={onClose}
          backgroundPattern={backgroundPattern}
          persistNodePositions={persistNodePositions}
          themeMode={themeMode}
          nodeColor={nodeColor}
          focus={focus}
          pinnedFocusId={pinnedFocusId}
          onHoverFocus={handleHoverFocus}
          onClearFocus={clearFocus}
          onClearTrace={trace.clear}
          focusOverlay={focusChip}
          traceGlow={traceGlow}
          traceProjectorRef={traceProjectorRef}
          buildNodeContextMenu={buildNodeMenu}
          buildEmptyContextMenu={buildEmptyMenu}
          traceOverlay={trace.active ? (
            <RetrievalTraceOverlay
              mode="2d"
              overlayNodes={traceGlow?.overlayNodes ?? []}
              overlayEdges={traceGlow?.overlayEdges ?? []}
              projectTraceNode={projectTraceNode}
              projectGraphIds={traceGlow?.projectGraphIds ?? []}
              originId={traceGlow?.originId ?? null}
              firingIds={traceGlow?.firingIds ?? []}
              matchedIds={traceGlow?.matchedIds ?? []}
            />
          ) : null}
          onSwitchToBrain3D={switchToBrain3D}
        />
      ) : graph3dStyle === 'brain' ? (
        <GraphBrain3D
          graphData={data}
          activeNote={activeNote}
          onSelectNoteByTitle={select}
          toolbarExtra={toggle}
          onClose={onClose}
          backgroundPattern={backgroundPattern}
          autoRotateOnLoad={autoRotateOnLoad}
          autoRotateSpeed={autoRotateSpeed}
          labelQuality={labelQuality}
          nodeColor={nodeColor}
          accentColor={accentColor}
          themeStyle={themeStyle}
          themeMode={themeMode}
          darkVariant={darkVariant}
          focus={focus}
          pinnedFocusId={pinnedFocusId}
          onHoverFocus={handleHoverFocus}
          onClearFocus={clearFocus}
          onClearTrace={trace.clear}
          focusOverlay={focusChip}
          traceGlow={traceGlow}
          buildNodeContextMenu={buildNodeMenu}
          buildEmptyContextMenu={buildEmptyMenu}
          brainDisplay={brainDisplay}
          brainNodeSize={clampBrainNodeSize(brainNodeSize)}
          bioluminescence={graphBioluminescence}
        />
      ) : (
        <GraphView3D
          graphData={data}
          activeNote={activeNote}
          onSelectNoteByTitle={select}
          toolbarExtra={toggle}
          onClose={onClose}
          backgroundPattern={backgroundPattern}
          autoRotateOnLoad={autoRotateOnLoad}
          autoRotateSpeed={autoRotateSpeed}
          labelQuality={labelQuality}
          nodeColor={nodeColor}
          themeStyle={themeStyle}
          themeMode={themeMode}
          darkVariant={darkVariant}
          bioluminescence={graphBioluminescence}
          focus={focus}
          pinnedFocusId={pinnedFocusId}
          onHoverFocus={handleHoverFocus}
          onClearFocus={clearFocus}
          onClearTrace={trace.clear}
          focusOverlay={focusChip}
          traceGlow={traceGlow}
          buildNodeContextMenu={buildNodeMenu}
          buildEmptyContextMenu={buildEmptyMenu}
          onSwitchToBrain3D={switchToBrain3D}
        />
      )}
      {/* Persistent live region: hover previews stay silent, while pinning or
          clearing a focus is announced once. Keeping it mounted across 2D/3D
          switches avoids re-announcing an unchanged pinned focus. */}
      <span className="sr-only" role="status" aria-live="polite" data-graph-focus-status>
        {pinnedFocus ? `Graph focus: ${pinnedFocus.label}` : ''}
      </span>
    </>
  );
};
