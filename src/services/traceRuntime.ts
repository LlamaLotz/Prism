import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { RetrievalTraceEvent } from '../types';
import { createTraceId } from './retrievalTrace';

export type TraceSource = 'chat' | 'search' | 'agent' | 'preview' | null;

export interface TraceRuntimeSnapshot {
  traceId: string | null;
  source: TraceSource;
  events: RetrievalTraceEvent[];
  /** Canonical `plan.trace`, used by Replay instead of the live event buffer. */
  replayEvents: RetrievalTraceEvent[];
}

const IDLE: TraceRuntimeSnapshot = {
  traceId: null,
  source: null,
  events: [],
  replayEvents: [],
};

function ordered(events: RetrievalTraceEvent[]): RetrievalTraceEvent[] {
  const bySeq = new Map<number, RetrievalTraceEvent>();
  for (const event of events) {
    if (event.version === 1) bySeq.set(event.seq, event);
  }
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}

/**
 * The non-React side of the trace: services that own `plan_retrieval`,
 * `search_knowledge` and `agent_call_tool` need one traceId for the whole
 * request/turn, and the Tauri event channel is independent of React renders.
 * The provider subscribes here; no service imports a component.
 */
class TraceRuntime {
  private snapshot: TraceRuntimeSnapshot = IDLE;
  private listeners = new Set<() => void>();
  private unlisten: UnlistenFn | null = null;
  private attaching: Promise<void> | null = null;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): TraceRuntimeSnapshot => this.snapshot;

  currentId = (): string | null => this.snapshot.traceId;

  getReplayEvents = (): RetrievalTraceEvent[] => this.snapshot.replayEvents;

  /** Starts a new request. Any previous trace is cancelled by contract. */
  begin = (source: Exclude<TraceSource, null>): string => {
    const traceId = createTraceId();
    this.snapshot = { traceId, source, events: [], replayEvents: [] };
    this.notify();
    return traceId;
  };

  /** One best-effort event from `listen('retrieval-trace')`. */
  ingest = (event: RetrievalTraceEvent): void => {
    if (!event || event.version !== 1) return;
    if (!this.snapshot.traceId || event.traceId !== this.snapshot.traceId) return;
    this.snapshot = { ...this.snapshot, events: ordered([...this.snapshot.events, event]) };
    this.notify();
  };

  /**
   * Merges the command response's canonical `trace`. `replay` keeps the array
   * for the HUD's Replay control; live events may already contain the same seq
   * values, so dedupe by seq rather than concatenating blindly.
   */
  ingestAll = (events: RetrievalTraceEvent[] | undefined, options: { replay?: boolean } = {}): void => {
    if (!events?.length || !this.snapshot.traceId) return;
    const matching = events.filter((event) => event.traceId === this.snapshot.traceId);
    if (!matching.length) return;
    this.snapshot = {
      ...this.snapshot,
      events: ordered([...this.snapshot.events, ...matching]),
      replayEvents: options.replay ? ordered(matching) : this.snapshot.replayEvents,
    };
    this.notify();
  };

  clear = (): void => {
    this.snapshot = IDLE;
    this.notify();
  };

  /** Idempotent: the app has one provider, but tests can mount several. */
  attach = (): void => {
    if (this.unlisten || this.attaching) return;
    this.attaching = listen<RetrievalTraceEvent>('retrieval-trace', (event) => {
      this.ingest(event.payload);
    })
      .then((unlisten) => {
        this.unlisten = unlisten;
      })
      .catch((error) => {
        // Browser previews and unit-style mounts have no Tauri bridge.
        console.warn('[trace] retrieval-trace listener unavailable', error);
      })
      .finally(() => {
        this.attaching = null;
      });
  };

  detach = (): void => {
    this.unlisten?.();
    this.unlisten = null;
  };

  private notify(): void {
    for (const listener of this.listeners) listener();
  }
}

export const traceRuntime = new TraceRuntime();
