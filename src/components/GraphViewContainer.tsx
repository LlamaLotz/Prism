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
import { GraphView3D, GraphBrain3D, GraphNeural3D, setGraphPalette3D as setPalette3D } from './graph/lazy3D';
import type { NeuralPalette } from '../services/neuralBinary';
import type { BrainDisplay } from './graph/GraphBrain3D';
import { GraphStatus } from './graph/GraphStatus';
import { RetrievalTraceOverlay } from './trace/RetrievalTraceOverlay';
import type { BackdropLook, BackdropScene } from './backdrop/scenes';
import { buildTraceGlow, type TraceGlow } from '../services/traceGlow';
import { useTrace } from './trace/TraceProvider';
import { GraphNode, GraphLink, NoteFile, GraphNeighborhoodPayload, tauriAPI } from '../types';
import { clampBrainNodeSize } from '../defaultSettings';
import { graphFromNeighborhood, isTauriRuntime } from '../services/graphNeighborhood';
import { createCoalescedRunner, type CoalescedRunner } from '../services/graphCoalesce';
import { MAX_INTERACTIVE_FORCE_NODES, BRAIN_BINARY_NOTE_THRESHOLD, budgetHighScaleGraph } from '../utils/graphScale';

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
  /** Active vault, its size and latest structural graph version (large vaults). */
  vaultPath?: string;
  vaultNoteCount?: number;
  graphVersion?: number;
  /** External request to switch 2D/3D mode. */
  modeRequest?:{mode:'2d'|'3d';ts:number}|null;
  activeNote: NoteFile | null;
  onSelectNoteByTitle: (title: string, blockId?: string, line?: number) => void;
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
  /** Scene drawn behind the graph, or null for none. */
  graphBackdrop?: BackdropScene | null;
  themeStyle: ThemeStyle;
  themeMode: ThemeMode;
  /** Dark-only palette variant (Default Dark / Pure Black) for the 3D brain. */
  darkVariant?: 'default' | 'pure-black';
  /** 3D graph style configured in Settings -> Graph. */
  graph3dStyle?: 'regular' | 'brain' | 'neural';
  /** Brain display mode configured in Settings -> Graph (only used when graph3dStyle === 'brain'). */
  brainDisplay?: BrainDisplay;
  /** Brain note/link size multiplier (0.35..2.5, default 1). */
  brainNodeSize?: number;
  /** Persist the 3D style changed from the Neural View dock / Show menu. */
  onSelectGraph3dStyle?: (style: 'regular' | 'neural') => void;
  /** Neural View: show block satellites (persisted to appearance.neuralShowBlocks). */
  neuralShowBlocks?: boolean;
  /** Neural View: enable glow rendering. */
  neuralGlow?: boolean;
  /** Neural View: folder color palette. */
  neuralPalette?: NeuralPalette;
  /** Persist the Neural View Blocks dock toggle. */
  onNeuralShowBlocksChange?: (value: boolean) => void;
  /** Persist the Neural View Glow dock toggle. */
  onNeuralGlowChange?: (value: boolean) => void;
  /** Persist the Neural View Palette dock selector. */
  onNeuralPaletteChange?: (value: NeuralPalette) => void;
  /** Persist graph3dStyle='brain' when the high-scale banner switches styles. */
  onRequestBrain3D?: () => void;
  /** Subtle bloom and luminous glow toggle shared by Regular 3D and Brain. */
  graphBioluminescence?: boolean;
}

/** Layers dropdown in the graph toolbar. Rows use native checkboxes so the
 *  menu can stay open while layers are toggled; outside pointerdown and Escape
 *  close it, and Escape returns focus to the trigger. */
const GraphShowMenu: React.FC<{
  showFolders: boolean;
  showTopics: boolean;
  onToggleFolders: (checked: boolean) => void;
  onToggleTopics: (checked: boolean) => void;
  neuralActive?: boolean;
  onSelectGraph3dStyle?: (style: 'regular' | 'neural') => void;
}> = ({ showFolders, showTopics, onToggleFolders, onToggleTopics, neuralActive = false, onSelectGraph3dStyle }) => {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuId = useId();
  const nonDefault = showTopics || !showFolders || neuralActive;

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
          {onSelectGraph3dStyle && (
            <>
              <div className="mx-2 my-1 h-px bg-slate-500/20" role="separator" />
              <button
                type="button"
                className="graph-show-row graph-show-action w-full text-left"
                role="menuitem"
                onClick={() => {
                  setOpen(false);
                  onSelectGraph3dStyle(neuralActive ? 'regular' : 'neural');
                }}
              >
                <span>{neuralActive ? '3D Link Graph' : 'Neural View'}</span>
              </button>
            </>
          )}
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
  vaultPath = '',
  vaultNoteCount = 0,
  graphVersion = 0,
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
  graphBackdrop = null,
  themeStyle = 'industrial',
  themeMode = 'dark',
  darkVariant = 'default',
  graph3dStyle = 'regular',
  brainDisplay = 'living',
  brainNodeSize = 1,
  onSelectGraph3dStyle,
  neuralShowBlocks = false,
  neuralGlow = false,
  neuralPalette = 'prism-cyan',
  onNeuralShowBlocksChange,
  onNeuralGlowChange,
  onNeuralPaletteChange,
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

  // Focus lives above the renderers so 2D/3D share it.
  const [pinnedFocusId, setPinnedFocusId] = useState<string | null>(null);
  const [hoverFocusId, setHoverFocusId] = useState<string | null>(null);

  // Above 10,000 notes the app no longer loads the whole graph: 2D and 3D draw
  // the backend neighbourhood and the Brain draws the binary graph. The Neural
  // View owns its own binary projection and never needs the neighbourhood.
  const highScale = useMemo(() => isTauriRuntime(), []) && vaultNoteCount > BRAIN_BINARY_NOTE_THRESHOLD;
  const neuralActive = graphMode === '3d' && graph3dStyle === 'neural';
  const binaryBrainActive = highScale && graphMode === '3d' && graph3dStyle === 'brain';
  const neighborhoodActive = highScale && !binaryBrainActive && !neuralActive;

  const [neighborhood, setNeighborhood] = useState<{
    vaultPath: string;
    includeTopics: boolean;
    activeNote: NoteFile | null;
    focusId: string | null;
    payload: GraphNeighborhoodPayload;
  } | null>(null);
  const [neighborhoodError, setNeighborhoodError] = useState<string | null>(null);
  const neighborhoodParams = {
    vaultPath,
    activeNote,
    activeNotePath: activeNote?.path ?? activeNote?.relativePath ?? null,
    focusId: pinnedFocusId,
    includeTopics: showTopics,
  };
  const neighborhoodParamsRef = useRef(neighborhoodParams);
  neighborhoodParamsRef.current = neighborhoodParams;
  const neighborhoodRunnerRef = useRef<CoalescedRunner | null>(null);

  useEffect(() => {
    if (!neighborhoodActive) return;
    let disposed = false;
    const runner = createCoalescedRunner(async () => {
      const params = neighborhoodParamsRef.current;
      try {
        const payload = await tauriAPI.getGraphNeighborhood({
          activeNotePath: params.activeNotePath,
          focusId: params.focusId,
          maxNodes: MAX_INTERACTIVE_FORCE_NODES,
          includeTopics: params.includeTopics,
        });
        if (disposed || params.vaultPath !== neighborhoodParamsRef.current.vaultPath) return false;
        // Throws on a malformed payload before it reaches a renderer.
        graphFromNeighborhood(payload);
        setNeighborhoodError(null);
        setNeighborhood({ ...params, payload });
      } catch (error) {
        if (disposed) return;
        console.warn('[graph] Neighbourhood load failed.', error);
        setNeighborhoodError(error instanceof Error ? error.message : String(error));
      }
    }, { minGapMs: 1000, durationFactor: 5 });
    neighborhoodRunnerRef.current = runner;
    return () => {
      disposed = true;
      runner.dispose();
      neighborhoodRunnerRef.current = null;
    };
  }, [neighborhoodActive]);

  useEffect(() => {
    neighborhoodRunnerRef.current?.schedule();
  }, [neighborhoodActive, vaultPath, neighborhoodParams.activeNotePath, pinnedFocusId, showTopics]);

  // Indexing moves the version continuously: those reloads are paced.
  useEffect(() => {
    neighborhoodRunnerRef.current?.scheduleAuto();
  }, [graphVersion]);

  const loadedNeighborhood =
    neighborhoodActive && neighborhood?.vaultPath === vaultPath ? neighborhood : null;
  const backendConversion = useMemo(
    () =>
      loadedNeighborhood
        ? graphFromNeighborhood(loadedNeighborhood.payload, loadedNeighborhood.includeTopics)
        : null,
    [loadedNeighborhood],
  );
  // What the force views draw of it, and what the banner says is missing. A
  // neighbourhood only gets the folders of its own notes: a huge vault has
  // thousands more, whether or not the neighbourhood was cut off.
  const highScaleGraph = useMemo(() => {
    if (!loadedNeighborhood || !backendConversion) return null;
    const { graph, info } = backendConversion;
    const drawn = budgetHighScaleGraph(graph, {
      activeNote: loadedNeighborhood.activeNote,
      pinnedId: loadedNeighborhood.focusId,
      folders: showFolders,
    });
    const count = (nodes: GraphNode[], topic: boolean) =>
      nodes.filter((node) => (topic ? node.kind === 'topic' : node.kind !== 'topic' && node.kind !== 'folder')).length;
    const shownNotes = count(drawn.nodes, false);
    const droppedTopics = count(graph.nodes, true) - count(drawn.nodes, true);
    return {
      graph: drawn,
      info: {
        ...info,
        shownNotes,
        hiddenNotes: Math.max(0, info.totalNotes - shownNotes),
        hiddenTopics: info.hiddenTopics + droppedTopics,
        truncated: info.truncated || shownNotes < info.shownNotes,
      },
    };
  }, [loadedNeighborhood, backendConversion, showFolders]);

  // Topic groups are only fetched for the legacy/browser path while the layer
  // is visible. The backend neighborhood supplies topic nodes when requested.
  useEffect(() => {
    if (!showTopics || highScale) {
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
  }, [showTopics, graphData, highScale]);

  const backdrop = useMemo<BackdropLook | null>(
    () => graphBackdrop
      ? { scene: graphBackdrop, dark: themeMode === 'dark', pureBlack: themeMode === 'dark' && darkVariant === 'pure-black', accent: accentColor }
      : null,
    [graphBackdrop, themeMode, darkVariant, accentColor],
  );

  const EMPTY_GRAPH_DATA = useMemo<{ nodes: GraphNode[]; links: GraphLink[] }>(
    () => ({ nodes: [], links: [] }),
    [],
  );

  const data = useMemo(() => {
    if (highScale) return highScaleGraph?.graph ?? EMPTY_GRAPH_DATA;
    // Past what a force layout draws, empty folders would only crowd out notes
    // (the Brain and Neural View draw points and show them all).
    const emptyFolders =
      (graphMode === '3d' && graph3dStyle === 'brain') ||
      neuralActive ||
      graphData.nodes.length + folders.length <= MAX_INTERACTIVE_FORCE_NODES;
    const base = showFolders ? withFolders(graphData, emptyFolders ? folders : []) : graphData;
    return showTopics ? withTopics(base, topicGroups) : base;
  }, [highScale, highScaleGraph, EMPTY_GRAPH_DATA, graphData, folders, showFolders, showTopics, topicGroups, graphMode, graph3dStyle, neuralActive]);

  // Map trace paths onto the real graph titles so the nodes and links
  // themselves glow; the overlay is reserved for things the graph cannot own.
  // The binary brain resolves its own trace against node indices.
  const traceGlow = useMemo(
    () => (trace.active && !binaryBrainActive && !neuralActive ? buildTraceGlow(trace, data, notes) : null),
    [trace.active, trace.nodes, trace.edges, trace.selected, trace.queryAnchor, data, notes, binaryBrainActive, neuralActive],
  );

  const pinnedBase = useMemo(
    () => (pinnedFocusId ? buildGraphFocus(data, pinnedFocusId) : null),
    [data, pinnedFocusId],
  );
  const hoverBase = useMemo(
    () => (hoverFocusId ? buildGraphFocus(data, hoverFocusId) : null),
    [data, hoverFocusId],
  );
  // The binary brain has no object graph to build a focus from: it gets the hub
  // here and resolves the members itself.
  const hubFocus = (id: string | null): GraphFocus | null => {
    if (!binaryBrainActive || !id) return null;
    const kind = id.startsWith('folder:') ? 'folder' : id.startsWith('topic:') ? 'topic' : 'note';
    const name = id.slice(id.indexOf(':') + 1);
    const label =
      kind === 'folder' ? name : kind === 'topic' ? `@${name}` : (id.split('/').pop() ?? id).replace(/\.md$/i, '');
    return { hubId: id, kind, label, ids: new Set([id]) };
  };
  const pinnedHub = useMemo(() => hubFocus(pinnedFocusId), [binaryBrainActive, pinnedFocusId]);
  const hoverHub = useMemo(() => hubFocus(hoverFocusId), [binaryBrainActive, hoverFocusId]);
  const pinnedFocus = pinnedHub ?? pinnedBase;
  const hoverFocus = hoverHub ?? hoverBase;
  const focus = useMemo(() => {
    const active = hoverFocus ?? pinnedFocus;
    if (!active) return null;
    // A hovered hub takes precedence, but hovering the pinned hub itself is
    // still a pinned focus (the chip keeps its clear action).
    const pinned = !!pinnedFocus && (!hoverFocus || hoverFocus.hubId === pinnedFocus.hubId);
    return { ...active, pinned };
  }, [hoverFocus, pinnedFocus]);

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
  // Very large vaults only hold a subset, so absence there means nothing.
  useEffect(() => {
    if (highScale) return;
    const ids = new Set(data.nodes.map((node) => node.id));
    if (pinnedFocusId && !ids.has(pinnedFocusId)) setPinnedFocusId(null);
    if (hoverFocusId && !ids.has(hoverFocusId)) setHoverFocusId(null);
  }, [data, pinnedFocusId, hoverFocusId, highScale]);
  useEffect(() => {
    setPinnedFocusId(null);
    setHoverFocusId(null);
  }, [vaultPath]);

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
    if (onSelectGraph3dStyle) {
      items.push({
        kind: 'item',
        id: 'toggle-neural-view',
        label: neuralActive ? '3D Link Graph' : 'Neural View',
        icon: Network,
        onSelect: neuralActive ? switchToRegular3D : switchToNeural3D,
      });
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
    if (binaryBrainActive || data.nodes.some((node) => node.id === id)) {
      setPinnedFocusId(id);
      setPendingTopicFocus(null);
    }
  }, [pendingTopicFocus, data, binaryBrainActive]);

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

  const selectGraph3dStyle = (style: 'regular' | 'neural') => {
    switchMode('3d');
    onSelectGraph3dStyle?.(style);
  };

  const switchToNeural3D = () => selectGraph3dStyle('neural');
  const switchToRegular3D = () => selectGraph3dStyle('regular');

  const toggle = (
    <div className="graph-switcher">
      <GraphShowMenu
        showFolders={showFolders}
        showTopics={showTopics}
        onToggleFolders={toggleFolders}
        onToggleTopics={toggleTopics}
        neuralActive={neuralActive}
        onSelectGraph3dStyle={onSelectGraph3dStyle ? selectGraph3dStyle : undefined}
      />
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

  const highScaleInfo = highScaleGraph?.info ?? null;
  const overlay = (
    <>
      {focusChip}
      {neighborhoodActive && !loadedNeighborhood && !neighborhoodError && (
        <GraphStatus data-graph-loading>Loading graph of {vaultNoteCount.toLocaleString()} notes…</GraphStatus>
      )}
      {neighborhoodActive && neighborhoodError && (
        <div
          role="alert"
          data-graph-load-error
          className="absolute left-1/2 top-4 z-20 flex -translate-x-1/2 items-center gap-3 rounded-xl border border-slate-700/70 bg-slate-900/95 px-3.5 py-2 text-[11px] text-slate-300 shadow-lg"
        >
          <span className="max-w-[320px]">Could not load the graph: {neighborhoodError}</span>
          <button
            type="button"
            className="rounded px-2 py-1 text-[11px] font-medium text-brand-300 hover:bg-brand-500/10"
            onClick={() => neighborhoodRunnerRef.current?.schedule()}
          >
            Retry
          </button>
        </div>
      )}
    </>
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
          focusOverlay={overlay}
          traceGlow={traceGlow}
          traceRunning={trace.active && !trace.done}
          traceProjectorRef={traceProjectorRef}
          backdrop={backdrop}
          highScaleInfo={highScaleInfo}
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
      ) : graph3dStyle === 'neural' ? (
        <GraphNeural3D
          activeNote={activeNote}
          onSelectNoteByTitle={onSelectNoteByTitle}
          toolbarExtra={toggle}
          onClose={onClose}
          autoRotateOnLoad={autoRotateOnLoad}
          autoRotateSpeed={autoRotateSpeed}
          themeStyle={themeStyle}
          themeMode={themeMode}
          darkVariant={darkVariant}
          neuralShowBlocks={neuralShowBlocks}
          neuralGlow={neuralGlow}
          neuralPalette={neuralPalette}
          onNeuralShowBlocksChange={onNeuralShowBlocksChange}
          onNeuralGlowChange={onNeuralGlowChange}
          onNeuralPaletteChange={onNeuralPaletteChange}
          onSelectGraph3dStyle={onSelectGraph3dStyle ? selectGraph3dStyle : undefined}
          backdrop={backdrop}
          focusOverlay={overlay}
          vaultPath={vaultPath}
          buildEmptyContextMenu={buildEmptyMenu}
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
          focusOverlay={overlay}
          traceGlow={traceGlow}
          traceRunning={trace.active && !trace.done}
          buildNodeContextMenu={buildNodeMenu}
          buildEmptyContextMenu={buildEmptyMenu}
          brainDisplay={brainDisplay}
          backdrop={backdrop}
          brainNodeSize={clampBrainNodeSize(brainNodeSize)}
          bioluminescence={graphBioluminescence}
          binary={binaryBrainActive ? {
            vaultPath,
            noteCount: vaultNoteCount,
            graphVersion,
            includeFolders: showFolders,
            includeTopics: showTopics,
            activePath: activeNote?.path ?? activeNote?.relativePath ?? null,
            focusId: hoverFocusId ?? pinnedFocusId,
            trace,
            notes,
          } : null}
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
          highScaleInfo={highScaleInfo}
          focus={focus}
          pinnedFocusId={pinnedFocusId}
          onHoverFocus={handleHoverFocus}
          onClearFocus={clearFocus}
          onClearTrace={trace.clear}
          focusOverlay={overlay}
          traceGlow={traceGlow}
          traceRunning={trace.active && !trace.done}
          buildNodeContextMenu={buildNodeMenu}
          buildEmptyContextMenu={buildEmptyMenu}
          onSwitchToBrain3D={switchToBrain3D}
          backdrop={backdrop}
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
