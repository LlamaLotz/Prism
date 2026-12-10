import { useRef } from 'react';
import { ExternalLink, RotateCcw, Route, SkipForward, X } from 'lucide-react';
import { useTrace } from './TraceProvider';
import './trace.css';

/**
 * The AI-sidebar counterpart to the graph overlay: one quiet strip that shows
 * the live phase and gives the same controls without duplicating the canvas.
 */
export function RetrievalTraceCompact({ onViewInGraph }: { onViewInGraph?: () => void }) {
  const trace = useTrace();
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  if (!trace.available) return null;

  const view = () => {
    if (onViewInGraph) onViewInGraph();
    else trace.viewInGraph();
  };

  const clear = () => {
    // TraceProvider restores focus to the control that started the trace.
    trace.clear();
  };

  if (!trace.active) {
    return (
      <button
        ref={triggerRef}
        type="button"
        className="trace-compact-trigger"
        data-trace-trigger="compact"
        data-trace-compact-trigger
        onClick={trace.startDemo}
      >
        <Route size={13} aria-hidden="true" />
        <span>Trace retrieval</span>
        <span className="trace-compact-trigger__hint">Demo</span>
      </button>
    );
  }

  return (
    <section className="trace-compact" data-trace-compact aria-label="Retrieval trace">
      <div className="trace-compact__head">
        <span className="trace-compact__title">
          <Route size={12} aria-hidden="true" />
          Retrieval trace
        </span>
        <span className="trace-compact__phase">{trace.phaseLabel}</span>
        <button
          type="button"
          className="trace-compact__icon"
          aria-label="Clear retrieval trace"
          title="Clear trace"
          onClick={clear}
        >
          <X size={13} aria-hidden="true" />
        </button>
      </div>
      <p className="trace-compact__summary">
        {trace.error ? trace.error : trace.summary || 'Starting retrieval'}
      </p>
      <div className="trace-compact__progress" aria-hidden="true">
        <span style={{ width: `${Math.round(trace.progress * 100)}%` }} />
      </div>
      <div className="trace-compact__meta">
        <span><b>{trace.selected.size}</b> selected</span>
        {trace.counts.semantic !== undefined && <span><b>{trace.counts.semantic}</b> semantic</span>}
        {trace.counts.pruned !== undefined && <span><b>{trace.counts.pruned}</b> pruned</span>}
      </div>
      <div className="trace-compact__actions">
        {trace.playing && (
          <button type="button" className="trace-compact__button" onClick={trace.skip}>
            <SkipForward size={12} aria-hidden="true" />
            Skip
          </button>
        )}
        <button type="button" className="trace-compact__button" onClick={trace.replay}>
          <RotateCcw size={12} aria-hidden="true" />
          Replay
        </button>
        <button type="button" className="trace-compact__button trace-compact__button--view" onClick={view}>
          <ExternalLink size={12} aria-hidden="true" />
          View in graph
        </button>
      </div>
    </section>
  );
}
