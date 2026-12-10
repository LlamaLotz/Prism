import { useMemo } from 'react';
import { Check, RotateCcw, Route, SkipForward, X } from 'lucide-react';
import { useTrace } from './TraceProvider';
import { TRACE_PHASES } from '../../services/retrievalTrace';
import type { TraceNodeState } from '../../services/retrievalTrace';
import './trace.css';

const WIDTH = 1000;
const HEIGHT = 620;
const QUERY = { x: 500, y: 98 };
const CENTER = { x: 500, y: 350 };

interface PositionedNode {
  state: TraceNodeState;
  x: number;
  y: number;
  radius: number;
  depth: number;
}

function hashId(id: string): number {
  let hash = 2166136261;
  for (let index = 0; index < id.length; index += 1) {
    hash ^= id.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function unit(hash: number, salt: number): number {
  return ((Math.imul(hash, 1664525) + Math.imul(salt, 1013904223)) >>> 0) / 4294967296;
}

function truncate(value: string, max = 28): string {
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

function nodeRadius(state: TraceNodeState): number {
  if (state.selected) return 10.5;
  if (state.pruned) return 4.2;
  const score = state.node.score ?? 0.5;
  return 6 + Math.max(0, Math.min(1, score)) * 4.2;
}

/**
 * The trace is drawn as a separate layer so it can sit over either graph
 * renderer without changing the underlying force simulation or Three.js scene.
 * Its geometry is deterministic: nodes keep their position as events arrive,
 * which lets the path read as a growing retrieval route rather than a
 * re-shuffling cloud.
 */
export function RetrievalTraceOverlay({ mode }: { mode: '2d' | '3d' }) {
  const trace = useTrace();

  const layout = useMemo(() => {
    const queryNode = [...trace.nodes.values()].find((node) => node.node.kind === 'query');
    const selected = [...trace.nodes.values()]
      .filter((node) => node.selected && node.node.kind !== 'query')
      .sort((a, b) => (b.node.score ?? 0) - (a.node.score ?? 0));
    const rest = [...trace.nodes.values()].filter(
      (node) => node.node.kind !== 'query' && !node.selected,
    );

    const positions = new Map<string, PositionedNode>();
    if (queryNode) {
      positions.set(queryNode.node.id, {
        state: queryNode,
        x: QUERY.x,
        y: QUERY.y,
        radius: 13,
        depth: 0.1,
      });
    }

    selected.forEach((node, index) => {
      const t = (index + 1) / (selected.length + 1);
      const x = 500 + Math.sin(t * Math.PI * 2.2) * 128;
      const y = 158 + t * 348;
      positions.set(node.node.id, {
        state: node,
        x,
        y,
        radius: nodeRadius(node),
        depth: 0.32 + t * 0.5,
      });
    });

    rest.forEach((node, index) => {
      const hash = hashId(node.node.id);
      const pruned = node.pruned;
      const pending = node.pending;
      const angle = unit(hash, 3) * Math.PI * 2 + index * 0.23;
      const radius = pruned
        ? 286 + unit(hash, 7) * 62
        : pending
          ? 128 + unit(hash, 9) * 48
          : 152 + unit(hash, 5) * 108;
      const x = CENTER.x + Math.cos(angle) * radius * 1.26;
      const y = CENTER.y + Math.sin(angle) * radius * 0.68;
      positions.set(node.node.id, {
        state: node,
        x,
        y,
        radius: nodeRadius(node),
        depth: 0.18 + unit(hash, 11) * 0.62,
      });
    });

    return [...positions.values()];
  }, [trace.nodes]);

  const projected = useMemo(() => {
    const map = new Map<string, PositionedNode & { px: number; py: number; scale: number }>();
    for (const node of layout) {
      if (mode === '2d') {
        map.set(node.state.node.id, { ...node, px: node.x, py: node.y, scale: 1 });
      } else {
        const scale = 0.84 + node.depth * 0.26;
        map.set(node.state.node.id, {
          ...node,
          px: CENTER.x + (node.x - CENTER.x) * 0.94 + (node.depth - 0.5) * 30,
          py: CENTER.y + (node.y - CENTER.y) * 0.86 - (node.depth - 0.5) * 26,
          scale,
        });
      }
    }
    return map;
  }, [layout, mode]);

  const queryPosition = projected.get([...trace.nodes.keys()].find((id) => id.startsWith('query:')) ?? '');

  const clearAndRestore = () => {
    // TraceProvider returns focus to the control that started the trace.
    trace.clear();
  };

  return (
    <div className={`trace-layer trace-layer--${mode}`} data-trace-layer={mode} aria-hidden={false}>
      <svg
        className="trace-layer__svg"
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        preserveAspectRatio="xMidYMid slice"
        aria-hidden="true"
        focusable="false"
      >
        {mode === '3d' && (
          <g className="trace-layer__plane">
            <ellipse cx={CENTER.x} cy={CENTER.y + 30} rx="330" ry="82" />
            <ellipse cx={CENTER.x} cy={CENTER.y + 30} rx="240" ry="58" />
            <ellipse cx={CENTER.x} cy={CENTER.y + 30} rx="150" ry="34" />
          </g>
        )}

        <g className="trace-edges">
          {trace.edges.map((edge) => {
            const source = projected.get(edge.source);
            const target = projected.get(edge.target);
            if (!source || !target) return null;
            const pending = edge.kind === 'pending-link';
            return (
              <line
                key={edge.id}
                className={[
                  'trace-edge',
                  `trace-edge--${edge.kind}`,
                  edge.selectedPath ? 'is-selected' : '',
                  pending ? 'is-pending' : '',
                ].filter(Boolean).join(' ')}
                x1={source.px}
                y1={source.py}
                x2={target.px}
                y2={target.py}
              />
            );
          })}
        </g>

        <g className="trace-halos">
          {layout.map((node) => {
            if (node.state.pruned || node.state.node.kind === 'query') return null;
            const point = projected.get(node.state.node.id);
            if (!point) return null;
            return (
              <circle
                key={`halo-${node.state.node.id}`}
                className={`trace-halo ${node.state.selected ? 'is-selected' : ''} ${node.state.pending ? 'is-pending' : ''}`}
                cx={point.px}
                cy={point.py}
                r={(node.radius + 8) * point.scale}
              />
            );
          })}
        </g>

        <g className="trace-nodes">
          {layout.map((node) => {
            const point = projected.get(node.state.node.id);
            if (!point || node.state.node.kind === 'query') return null;
            const { state } = node;
            return (
              <g
                key={state.node.id}
                className={[
                  'trace-node',
                  state.selected ? 'is-selected' : '',
                  state.pruned ? 'is-pruned' : '',
                  state.pending ? 'is-pending' : '',
                  state.selected ? '' : 'is-visited',
                ].filter(Boolean).join(' ')}
                transform={`translate(${point.px} ${point.py}) scale(${point.scale})`}
              >
                <circle className="trace-node__halo" r={node.radius + 3.5} />
                <circle className="trace-node__dot" r={node.radius} />
                {state.pending && <circle className="trace-node__pending-ring" r={node.radius + 6} />}
                <text
                  className="trace-node__label"
                  y={node.radius + 13}
                  textAnchor="middle"
                >
                  {truncate(state.node.title)}
                </text>
              </g>
            );
          })}
        </g>

        <g className="trace-beacon" transform={`translate(${queryPosition?.px ?? QUERY.x} ${queryPosition?.py ?? QUERY.y})`}>
          <circle className="trace-beacon__pulse" r="30" />
          <circle className="trace-beacon__ring" r="18" />
          <circle className="trace-beacon__core" r="7" />
          <circle className="trace-beacon__spark" r="2.2" />
          <text className="trace-beacon__label" y="-34" textAnchor="middle">QUERY</text>
          <text className="trace-beacon__title" y="-21" textAnchor="middle">{truncate(trace.queryTitle, 34)}</text>
        </g>
      </svg>

      <div className="trace-hud" role="group" aria-label="Retrieval trace">
        <div className="trace-hud__head">
          <span className="trace-hud__eyebrow">
            <Route size={13} aria-hidden="true" />
            Retrieval trace
          </span>
          <span className="trace-hud__phase">{trace.phaseLabel}</span>
          <button
            type="button"
            className="trace-hud__icon-button"
            aria-label="Clear retrieval trace"
            title="Clear trace"
            onClick={clearAndRestore}
          >
            <X size={14} aria-hidden="true" />
          </button>
        </div>

        <p className="trace-hud__summary">
          {trace.error ? trace.error : trace.summary || 'Starting retrieval'}
          {trace.done && !trace.error && <Check size={12} aria-hidden="true" className="trace-hud__done" />}
        </p>

        <div className="trace-hud__progress" aria-hidden="true">
          <span style={{ width: `${Math.round(trace.progress * 100)}%` }} />
        </div>

        <div className="trace-hud__steps" aria-hidden="true">
          {TRACE_PHASES.map((phase, index) => (
            <span
              key={phase}
              className={[
                'trace-hud__step',
                index < trace.phaseIndex ? 'is-done' : '',
                index === trace.phaseIndex ? 'is-current' : '',
              ].filter(Boolean).join(' ')}
            />
          ))}
        </div>

        <div className="trace-hud__meta">
          {(['lexical', 'semantic', 'graph', 'pruned'] as const).map((key) => {
            const value = trace.counts[key];
            if (value === undefined) return null;
            return (
              <span key={key} className="trace-hud__count">
                <b>{value}</b> {key}
              </span>
            );
          })}
          <span className="trace-hud__selected">
            <b>{trace.selected.size}</b> selected
          </span>
        </div>

        <div className="trace-hud__actions">
          {trace.playing && (
            <button type="button" className="trace-hud__button" onClick={trace.skip}>
              <SkipForward size={13} aria-hidden="true" />
              Skip
            </button>
          )}
          <button type="button" className="trace-hud__button" onClick={trace.replay}>
            <RotateCcw size={13} aria-hidden="true" />
            Replay
          </button>
          <button type="button" className="trace-hud__button trace-hud__button--quiet" onClick={clearAndRestore}>
            Clear
          </button>
        </div>
      </div>
    </div>
  );
}
