import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import type { NoteFile, RetrievalTraceCounts, RetrievalTraceEvent } from '../../types';
import {
  buildMockTrace,
  createTraceId,
  reduceTraceEvents,
  tracePhaseIndex,
  tracePhaseLabel,
  type TraceEdgeState,
  type TraceNodeState,
} from '../../services/retrievalTrace';
import { usePrefersReducedMotion } from '../../utils/usePrefersReducedMotion';

export interface TraceContextValue {
  /** False when a component is rendered outside the app shell (test harness). */
  available: boolean;
  active: boolean;
  playing: boolean;
  traceId: string;
  events: RetrievalTraceEvent[];
  phase: RetrievalTraceEvent['phase'];
  phaseLabel: string;
  phaseIndex: number;
  summary: string;
  counts: RetrievalTraceCounts;
  nodes: Map<string, TraceNodeState>;
  edges: TraceEdgeState[];
  selected: Set<string>;
  queryAnchor: string | null;
  queryTitle: string;
  done: boolean;
  error: string | null;
  progress: number;
  reducedMotion: boolean;
  startDemo: () => void;
  skip: () => void;
  replay: () => void;
  clear: () => void;
  viewInGraph: () => void;
}

const EMPTY: TraceContextValue = {
  available: false,
  active: false,
  playing: false,
  traceId: '',
  events: [],
  phase: 'query',
  phaseLabel: tracePhaseLabel('query'),
  phaseIndex: 0,
  summary: '',
  counts: {},
  nodes: new Map(),
  edges: [],
  selected: new Set(),
  queryAnchor: null,
  queryTitle: 'Query',
  done: false,
  error: null,
  progress: 0,
  reducedMotion: false,
  startDemo: () => {},
  skip: () => {},
  replay: () => {},
  clear: () => {},
  viewInGraph: () => {},
};

const TraceContext = createContext<TraceContextValue>(EMPTY);

export function useTrace(): TraceContextValue {
  return useContext(TraceContext);
}

interface TraceProviderProps {
  children: ReactNode;
  notes: NoteFile[];
  activeNote: NoteFile | null;
  /** Selects where the trace should be visible: split with a note, graph otherwise. */
  onAutoOpen: (target: 'split' | 'graph') => void;
}

/**
 * Owns the retrieval trace lifecycle and playback clock. It sits above the app
 * layout so the graph overlay and the AI-sidebar summary read one state.
 *
 * The stream is mocked on purpose: docs/IPC_CONTRACT.md defines the
 * `retrieval-trace` payload, but the Rust emitter is a separate backend lane.
 * Swapping `buildMockTrace` for `listen('retrieval-trace', ...)` later should
 * not change any of the consumers below.
 */
export function TraceProvider({ children, notes, activeNote, onAutoOpen }: TraceProviderProps) {
  const [traceId, setTraceId] = useState('');
  const [events, setEvents] = useState<RetrievalTraceEvent[]>([]);
  const [cursor, setCursor] = useState(0);
  const [active, setActive] = useState(false);
  const [playing, setPlaying] = useState(false);
  const reducedMotion = usePrefersReducedMotion();

  const notesRef = useRef(notes);
  const activeNoteRef = useRef(activeNote);
  const onAutoOpenRef = useRef(onAutoOpen);
  const reducedRef = useRef(reducedMotion);
  const returnFocusRef = useRef<HTMLElement | null>(null);
  const returnFocusSelectorRef = useRef<string | null>(null);
  notesRef.current = notes;
  activeNoteRef.current = activeNote;
  onAutoOpenRef.current = onAutoOpen;
  reducedRef.current = reducedMotion;

  const visibleEvents = useMemo(
    () => events.slice(0, Math.max(0, Math.min(cursor + 1, events.length))),
    [events, cursor],
  );
  const state = useMemo(() => reduceTraceEvents(visibleEvents), [visibleEvents]);

  // Live playback. Every event has an atMs offset from the contract; we clamp
  // the gap so a fast backend trace still reads as a sequence, and a slow one
  // does not leave the UI stalled.
  useEffect(() => {
    if (!active || !playing || reducedMotion) return;
    if (cursor >= events.length - 1) {
      setPlaying(false);
      return;
    }
    const current = events[cursor];
    const next = events[cursor + 1];
    const gap = (next?.atMs ?? 0) - (current?.atMs ?? 0);
    const delay = Math.max(260, Math.min(900, gap));
    const timer = window.setTimeout(() => {
      setCursor((value) => Math.min(value + 1, events.length - 1));
    }, delay);
    return () => window.clearTimeout(timer);
  }, [active, playing, reducedMotion, cursor, events]);

  // Reduced motion is a static path: show the complete sequence as soon as it
  // is available instead of animating through it.
  useEffect(() => {
    if (!reducedMotion || !active) return;
    if (events.length > 0 && cursor < events.length - 1) {
      setCursor(events.length - 1);
    }
    setPlaying(false);
  }, [reducedMotion, active, events.length, cursor]);

  const startDemo = useCallback(() => {
    const focused = document.activeElement;
    const trigger = focused instanceof HTMLElement
      ? focused.closest<HTMLElement>('[data-trace-trigger]')
      : null;
    returnFocusRef.current = trigger;
    returnFocusSelectorRef.current = trigger?.getAttribute('data-trace-trigger') ?? null;
    const id = createTraceId();
    const next = buildMockTrace({
      traceId: id,
      notes: notesRef.current,
      activeNote: activeNoteRef.current,
    });
    setTraceId(id);
    setEvents(next);
    setCursor(reducedRef.current ? Math.max(0, next.length - 1) : 0);
    setActive(true);
    setPlaying(!reducedRef.current);
    onAutoOpenRef.current(activeNoteRef.current ? 'split' : 'graph');
  }, []);

  const skip = useCallback(() => {
    if (!events.length) return;
    setCursor(events.length - 1);
    setPlaying(false);
  }, [events.length]);

  const replay = useCallback(() => {
    if (!events.length) {
      startDemo();
      return;
    }
    setCursor(0);
    setActive(true);
    setPlaying(!reducedRef.current);
  }, [events.length, startDemo]);

  const clear = useCallback(() => {
    const target = returnFocusRef.current;
    const selector = returnFocusSelectorRef.current;
    returnFocusRef.current = null;
    returnFocusSelectorRef.current = null;
    setActive(false);
    setPlaying(false);
    setEvents([]);
    setCursor(0);
    setTraceId('');
    // Return focus to the control that started the trace. The compact trigger
    // unmounts while the trace is active, so fall back to its stable data
    // attribute after the list has re-rendered.
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        const next = target && document.contains(target)
          ? target
          : selector
            ? document.querySelector<HTMLElement>(`[data-trace-trigger="${selector}"]`)
            : null;
        next?.focus();
      });
    });
  }, []);

  const viewInGraph = useCallback(() => {
    onAutoOpenRef.current(activeNoteRef.current ? 'split' : 'graph');
  }, []);

  const value = useMemo<TraceContextValue>(() => {
    const lastIndex = Math.max(0, events.length - 1);
    return {
      available: true,
      active,
      playing,
      traceId,
      events,
      phase: state.phase,
      phaseLabel: tracePhaseLabel(state.phase),
      phaseIndex: tracePhaseIndex(state.phase),
      summary: state.summary,
      counts: state.counts,
      nodes: state.nodes,
      edges: state.edges,
      selected: state.selected,
      queryAnchor: state.queryAnchor,
      queryTitle: state.queryTitle,
      done: state.done,
      error: state.error,
      progress: active && lastIndex > 0 ? Math.min(1, cursor / lastIndex) : 0,
      reducedMotion,
      startDemo,
      skip,
      replay,
      clear,
      viewInGraph,
    };
  }, [
    active,
    playing,
    traceId,
    events,
    state,
    cursor,
    reducedMotion,
    startDemo,
    skip,
    replay,
    clear,
    viewInGraph,
  ]);

  // Clicking a compact trace's "View in graph" should work even if the graph
  // pane is already mounted; viewInGraph is a layout request, not a mount.
  return (
    <TraceContext.Provider value={value}>
      {children}
      {/* One live region owns phase announcements; the graph HUD and the
          compact AI card are both visible, so duplicating aria-live there would
          read every phase twice. */}
      <span className="sr-only" role="status" aria-live="polite" data-trace-announcement>
        {value.active ? `Retrieval trace: ${value.phaseLabel}. ${value.summary}` : ''}
      </span>
    </TraceContext.Provider>
  );
}
