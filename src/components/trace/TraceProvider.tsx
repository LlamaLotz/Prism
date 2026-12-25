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
import { traceRuntime } from '../../services/traceRuntime';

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
  /** Current workspace layout — gates whether the graph animation may play. */
  layout?: string;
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
export function TraceProvider({ children, notes, activeNote, layout = 'editor', onAutoOpen }: TraceProviderProps) {
  const [traceId, setTraceId] = useState('');
  const [events, setEvents] = useState<RetrievalTraceEvent[]>([]);
  const [cursor, setCursor] = useState(0);
  const [active, setActive] = useState(false);
  const [playing, setPlaying] = useState(false);
  const reducedMotion = usePrefersReducedMotion();

  const notesRef = useRef(notes);
  const activeNoteRef = useRef(activeNote);
  const layoutRef = useRef(layout);
  const onAutoOpenRef = useRef(onAutoOpen);
  const reducedRef = useRef(reducedMotion);
  const returnFocusRef = useRef<HTMLElement | null>(null);
  const returnFocusSelectorRef = useRef<string | null>(null);
  const lastRuntimeTraceRef = useRef<string | null>(null);
  const cursorRef = useRef(0);
  const playingRef = useRef(false);
  const activeRef = useRef(false);
  const eventsRef = useRef<RetrievalTraceEvent[]>([]);
  cursorRef.current = cursor;
  playingRef.current = playing;
  activeRef.current = active;
  eventsRef.current = events;
  notesRef.current = notes;
  activeNoteRef.current = activeNote;
  layoutRef.current = layout;
  onAutoOpenRef.current = onAutoOpen;
  reducedRef.current = reducedMotion;

  /**
   * Strict panel-open rule (docs/IPC_CONTRACT.md § retrieval-trace):
   * The neuron-firing graph animation plays ONLY when the user is in the
   * Graph panel alone (layout === 'graph') OR has no note open. When a note is
   * open in Notes/Split/Topics/Notebook, the trace must neither auto-switch
   * layout nor play the graph animation.
   */
  const canPlayGraphTrace = () =>
    layoutRef.current === 'graph' || activeNoteRef.current === null;
  const autoOpenTargetForTrace = (): 'split' | 'graph' => {
    if (layoutRef.current === 'graph') return 'graph';
    return activeNoteRef.current ? 'split' : 'graph';
  };
  const shouldAutoOpenLayout = () => {
    if (!canPlayGraphTrace()) return false;
    // Already in the graph-only panel: stay there (never switch to split).
    if (layoutRef.current === 'graph') return false;
    return true;
  };

  // The services own the real traceId and the Tauri channel. Mirror their
  // snapshot into React state; live events are already paced by the backend,
  // so the UI reveals each one as it arrives. Replay is the only place the
  // local cursor clock runs.
  useEffect(() => {
    const apply = () => {
      const snapshot = traceRuntime.getSnapshot();
      if (!snapshot.traceId) {
        if (lastRuntimeTraceRef.current) {
          lastRuntimeTraceRef.current = null;
          setActive(false);
          setPlaying(false);
          setEvents([]);
          setCursor(0);
          setTraceId('');
          cursorRef.current = 0;
          playingRef.current = false;
          activeRef.current = false;
        }
        return;
      }
      if (snapshot.traceId !== lastRuntimeTraceRef.current) {
        lastRuntimeTraceRef.current = snapshot.traceId;
        const allowed = canPlayGraphTrace();
        if (!allowed) {
          // A note is open outside the Graph-only panel: never hijack layout
          // or animate the graph. Keep the stream state idle.
          setTraceId(snapshot.traceId);
          setEvents(snapshot.events);
          setCursor(snapshot.events.length ? snapshot.events.length - 1 : 0);
          cursorRef.current = snapshot.events.length ? snapshot.events.length - 1 : 0;
          setActive(false);
          setPlaying(false);
          playingRef.current = false;
          activeRef.current = false;
          return;
        }
        const focused = document.activeElement;
        returnFocusRef.current = focused instanceof HTMLElement ? focused : null;
        returnFocusSelectorRef.current = focused instanceof HTMLElement
          ? focused.closest<HTMLElement>('[data-trace-trigger]')?.getAttribute('data-trace-trigger') ?? null
          : null;
        const last = Math.max(0, snapshot.events.length - 1);
        setTraceId(snapshot.traceId);
        setEvents(snapshot.events);
        setCursor(reducedRef.current ? last : 0);
        setActive(true);
        setPlaying(!reducedRef.current);
        cursorRef.current = reducedRef.current ? last : 0;
        playingRef.current = !reducedRef.current;
        activeRef.current = true;
        if (shouldAutoOpenLayout()) onAutoOpenRef.current(autoOpenTargetForTrace());
      } else {
        if (!canPlayGraphTrace()) {
          if (activeRef.current) {
            setActive(false);
            setPlaying(false);
            playingRef.current = false;
            activeRef.current = false;
          }
          setEvents(snapshot.events);
          return;
        }
        setEvents(snapshot.events);
        // Live events append; the paced queue advances one event at a time.
        // If playback had reached the old end, a newly arrived event restarts
        // it without moving the cursor past anything not yet shown.
        const last = Math.max(0, snapshot.events.length - 1);
        if (!reducedRef.current && cursorRef.current < last && !playingRef.current) {
          setPlaying(true);
          playingRef.current = true;
        }
      }
    };
    apply();
    const unsubscribe = traceRuntime.subscribe(apply);
    traceRuntime.attach();
    return () => {
      unsubscribe();
      traceRuntime.detach();
    };
  }, []);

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
    const list = eventsRef.current;
    if (cursor >= list.length - 1) {
      setPlaying(false);
      playingRef.current = false;
      return;
    }
    const current = list[cursor];
    const next = list[cursor + 1];
    const gap = (next?.atMs ?? 0) - (current?.atMs ?? 0);
    const delay = Math.max(260, Math.min(900, gap));
    const timer = window.setTimeout(() => {
      setCursor((value) => {
        const latest = eventsRef.current;
        const next = Math.min(value + 1, latest.length - 1);
        cursorRef.current = next;
        return next;
      });
    }, delay);
    return () => window.clearTimeout(timer);
    // `events` is intentionally read through a ref: appending a live event
    // must not reset the timer for the event already being shown.
  }, [active, playing, reducedMotion, cursor]);

  // Reduced motion is a static path: show the complete sequence as soon as it
  // is available instead of animating through it.
  useEffect(() => {
    if (!reducedMotion || !active) return;
    if (events.length > 0 && cursor < events.length - 1) {
      setCursor(events.length - 1);
    }
    setPlaying(false);
    playingRef.current = false;
  }, [reducedMotion, active, events.length, cursor]);

  const startDemo = useCallback(() => {
    // Strict panel-open rule: do not generate or play a trace while a note is
    // open outside the Graph-only panel.
    if (!canPlayGraphTrace()) return;
    traceRuntime.clear();
    lastRuntimeTraceRef.current = null;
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
    cursorRef.current = reducedRef.current ? Math.max(0, next.length - 1) : 0;
    playingRef.current = !reducedRef.current;
    activeRef.current = true;
    if (shouldAutoOpenLayout()) onAutoOpenRef.current(autoOpenTargetForTrace());
  }, []);

  const skip = useCallback(() => {
    if (!events.length) return;
    setCursor(events.length - 1);
    setPlaying(false);
    cursorRef.current = events.length - 1;
    playingRef.current = false;
  }, [events.length]);

  const replay = useCallback(() => {
    if (!canPlayGraphTrace()) return;
    const canonical = traceRuntime.getReplayEvents();
    const source = canonical.length ? canonical : events;
    if (!source.length) {
      startDemo();
      return;
    }
    setEvents(source);
    setCursor(reducedRef.current ? Math.max(0, source.length - 1) : 0);
    setActive(true);
    setPlaying(!reducedRef.current);
    cursorRef.current = reducedRef.current ? Math.max(0, source.length - 1) : 0;
    playingRef.current = !reducedRef.current;
    activeRef.current = true;
  }, [events, startDemo]);

  const clear = useCallback(() => {
    traceRuntime.clear();
    const target = returnFocusRef.current;
    const selector = returnFocusSelectorRef.current;
    returnFocusRef.current = null;
    returnFocusSelectorRef.current = null;
    setActive(false);
    setPlaying(false);
    setEvents([]);
    setCursor(0);
    setTraceId('');
    cursorRef.current = 0;
    playingRef.current = false;
    activeRef.current = false;
    // Return focus to the control that started the trace. The graph trigger
    // remains mounted for replay, but an AI-sidebar/composer origin may not, so
    // fall back to its stable data attribute after the list has re-rendered.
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

  // Escape dismisses the visible animation without stealing an Escape that a
  // dialog, menu, or editor already handled. New queries already clear the old
  // trace through traceRuntime.begin() replacing the trace id.
  useEffect(() => {
    if (!active) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      const target = event.target as Element | null;
      if (target?.closest?.('dialog, [role="dialog"], [role="menu"]')) return;
      if (document.querySelector('dialog[open], [role="menu"]')) return;
      clear();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [active, clear]);

  const viewInGraph = useCallback(() => {
    // Explicit user navigation only; automatic trace playback never gets here
    // while a note is open outside the Graph panel.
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
