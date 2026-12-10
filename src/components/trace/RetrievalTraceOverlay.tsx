import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Check, RotateCcw, Route, SkipForward, X } from 'lucide-react';
import { useTrace } from './TraceProvider';
import { TRACE_PHASES } from '../../services/retrievalTrace';
import type { TraceEdgeState, TraceNodeState } from '../../services/retrievalTrace';
import type { TraceOverlayNode } from '../../services/traceGlow';
import './trace.css';

const WIDTH = 1000;
const HEIGHT = 620;
const QUERY = { x: 500, y: 98 };
const CENTER = { x: 500, y: 350 };
const RADIUS = 200;

type Point = { x: number; y: number };

interface PositionedNode {
  state: TraceNodeState;
  parentGraphId: string | null;
  kind: 'block' | 'external' | 'fallback';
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

function truncate(value: string, max = 30): string {
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

function nodeRadius(state: TraceNodeState): number {
  if (state.selected) return 9;
  if (state.pruned) return 3.6;
  if (state.node.kind === 'block') return 4.4;
  const score = state.node.score ?? 0.5;
  return 5 + Math.max(0, Math.min(1, score)) * 3.6;
}

function blockLabel(state: TraceNodeState): string {
  const heading = state.node.headingPath?.at(-1);
  const page = Number.isFinite(state.node.page) ? `p.${state.node.page}` : null;
  if (heading && page) return `¶ ${heading} · ${page}`;
  if (heading) return `¶ ${heading}`;
  if (page) return `¶ ${page}`;
  const title = state.node.title.replace(/^.*#/, '');
  return `¶ ${title}`;
}

function isBlock(state: TraceNodeState): boolean {
  return state.node.kind === 'block' || state.node.id.includes('#');
}

/**
 * The trace is drawn as a separate layer so it can sit over either graph
 * renderer without changing the underlying force simulation or Three.js scene.
 * Real note/path glow now belongs to the graph; this layer only carries the
 * query beacon, block satellites and temporary/external edges.
 */
export function RetrievalTraceOverlay({
  mode,
  overlayNodes,
  overlayEdges,
  projectTraceNode,
  projectGraphIds,
}: {
  mode: '2d' | '3d';
  /** When supplied, only these external/block nodes are drawn. */
  overlayNodes?: TraceOverlayNode[];
  /** When supplied, only these temporary/pending edges are drawn. */
  overlayEdges?: TraceEdgeState[];
  /** Screen-space projection for a real graph node id. */
  projectTraceNode?: (id: string) => Point | null;
  /** Real graph ids needed to anchor temporary/external edges. */
  projectGraphIds?: string[];
}) {
  const trace = useTrace();
  const svgRef = useRef<SVGSVGElement | null>(null);
  const [parents, setParents] = useState<Record<string, Point>>({});

  const parentIds = useMemo(() => {
    const ids = new Set<string>();
    for (const node of overlayNodes ?? []) {
      if (node.parentGraphId) ids.add(node.parentGraphId);
    }
    for (const id of projectGraphIds ?? []) ids.add(id);
    return [...ids].sort();
  }, [overlayNodes, projectGraphIds]);
  const parentKey = parentIds.join('|');

  // The graph projector returns canvas pixels. Convert into the overlay's
  // 1000x620 viewBox using the same xMidYMid slice rule the SVG paints with.
  const toViewBox = useCallback((point: Point): Point => {
    const rect = svgRef.current?.getBoundingClientRect();
    if (!rect || !rect.width || !rect.height) return point;
    const scale = Math.max(rect.width / WIDTH, rect.height / HEIGHT);
    const offsetX = (rect.width - WIDTH * scale) / 2;
    const offsetY = (rect.height - HEIGHT * scale) / 2;
    return { x: (point.x - offsetX) / scale, y: (point.y - offsetY) / scale };
  }, []);

  useEffect(() => {
    if (!projectTraceNode || !parentIds.length) {
      setParents({});
      return;
    }
    let frame = 0;
    let last = 0;
    const tick = (now: number) => {
      if (now - last > 32) {
        last = now;
        const next: Record<string, Point> = {};
        for (const id of parentIds) {
          const point = projectTraceNode(id);
          if (point) {
            const local = toViewBox(point);
            next[id] = { x: Math.round(local.x), y: Math.round(local.y) };
          }
        }
        setParents((previous) => {
          const keys = Object.keys(next);
          if (keys.length === Object.keys(previous).length) {
            let same = true;
            for (const key of keys) {
              if (!previous[key] || previous[key].x !== next[key].x || previous[key].y !== next[key].y) {
                same = false;
                break;
              }
            }
            if (same) return previous;
          }
          return next;
        });
      }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [projectTraceNode, parentKey, parentIds, toViewBox]);

  const layout = useMemo(() => {
    const source: TraceOverlayNode[] = overlayNodes ?? [...trace.nodes.values()].map((state) => ({
      state,
      parentGraphId: null,
      kind: isBlock(state) ? 'block' : 'external',
    }));
    const queryNode = [...trace.nodes.values()].find((node) => node.node.kind === 'query');
    const positions = new Map<string, PositionedNode>();

    if (queryNode) {
      positions.set(queryNode.node.id, {
        state: queryNode,
        parentGraphId: null,
        kind: 'external',
        x: QUERY.x,
        y: QUERY.y,
        radius: 13,
        depth: 0.1,
      });
    }

    const byParent = new Map<string, TraceOverlayNode[]>();
    for (const node of source) {
      if (node.parentGraphId) {
        const group = byParent.get(node.parentGraphId) ?? [];
        group.push(node);
        byParent.set(node.parentGraphId, group);
      }
    }

    for (const node of source) {
      const state = node.state;
      if (state.node.kind === 'query') continue;
      const hash = hashId(state.node.id);
      const parent = node.parentGraphId ? parents[node.parentGraphId] : null;
      if (parent) {
        const siblings = byParent.get(node.parentGraphId!) ?? [node];
        const index = siblings.findIndex((candidate) => candidate.state.node.id === state.node.id);
        const angle = -Math.PI * 0.75 + (index / Math.max(1, siblings.length)) * Math.PI * 1.5;
        const distance = 46 + (index % 3) * 12;
        positions.set(state.node.id, {
          state,
          parentGraphId: node.parentGraphId,
          kind: node.kind,
          x: parent.x + Math.cos(angle) * distance,
          y: parent.y + Math.sin(angle) * distance * 0.8,
          radius: nodeRadius(state),
          depth: 0.3,
        });
        continue;
      }
      const angle = unit(hash, 3) * Math.PI * 2;
      const radius = 120 + unit(hash, 7) * 90;
      positions.set(state.node.id, {
        state,
        parentGraphId: node.parentGraphId,
        kind: node.kind,
        x: CENTER.x + Math.cos(angle) * radius * 1.2,
        y: CENTER.y + Math.sin(angle) * radius * 0.66,
        radius: nodeRadius(state),
        depth: 0.18 + unit(hash, 11) * 0.55,
      });
    }

    return { positions, queryNode };
  }, [overlayNodes, parents, trace.nodes]);

  const projected = useMemo(() => {
    const map = new Map<string, PositionedNode & { px: number; py: number; scale: number }>();
    for (const node of layout.positions.values()) {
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

  const queryId = layout.queryNode?.node.id;
  const queryPosition = queryId ? projected.get(queryId) : null;

  const edgePoint = (id: string) => {
    const point = projected.get(id);
    if (point) return { px: point.px, py: point.py, scale: point.scale };
    const parent = parents[id];
    return parent ? { px: parent.x, py: parent.y, scale: 1 } : null;
  };

  const clearAndRestore = () => {
    // TraceProvider returns focus to the control that started the trace.
    trace.clear();
  };

  return (
    <div className={`trace-layer trace-layer--${mode}`} data-trace-layer={mode}>
      <svg
        ref={svgRef}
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
          {(overlayEdges ?? trace.edges).map((edge) => {
            const source = edgePoint(edge.source);
            const target = edgePoint(edge.target);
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
          {(overlayNodes ?? []).map((node) => {
            if (node.kind !== 'block' || !node.parentGraphId) return null;
            const parent = parents[node.parentGraphId];
            const child = projected.get(node.state.node.id);
            if (!parent || !child) return null;
            return (
              <line
                key={`block-link-${node.state.node.id}`}
                className="trace-edge trace-edge--contains trace-block-link"
                x1={parent.x}
                y1={parent.y}
                x2={child.px}
                y2={child.py}
              />
            );
          })}
        </g>

        <g className="trace-halos">
          {[...layout.positions.values()].map((node) => {
            if (node.state.node.kind === 'query') return null;
            const point = projected.get(node.state.node.id);
            if (!point) return null;
            return (
              <circle
                key={`halo-${node.state.node.id}`}
                className={`trace-halo ${node.state.selected ? 'is-selected' : ''} ${node.state.pending ? 'is-pending' : ''}`}
                cx={point.px}
                cy={point.py}
                r={(node.radius + 7) * point.scale}
              />
            );
          })}
        </g>

        <g className="trace-nodes">
          {[...layout.positions.values()].map((node) => {
            const point = projected.get(node.state.node.id);
            if (!point || node.state.node.kind === 'query') return null;
            const { state } = node;
            return (
              <g
                key={state.node.id}
                className={[
                  'trace-node',
                  state.selected ? 'is-selected' : 'is-visited',
                  state.pruned ? 'is-pruned' : '',
                  state.pending ? 'is-pending' : '',
                  node.kind === 'block' ? 'is-block' : '',
                  node.kind === 'fallback' ? 'is-fallback' : '',
                ].filter(Boolean).join(' ')}
                transform={`translate(${point.px} ${point.py}) scale(${point.scale})`}
              >
                <circle className="trace-node__halo" r={node.radius + 3} />
                <circle className="trace-node__dot" r={node.radius} />
                {state.pending && <circle className="trace-node__pending-ring" r={node.radius + 5} />}
                <text className="trace-node__label" y={node.radius + 12} textAnchor="middle">
                  {node.kind === 'block' ? truncate(blockLabel(state), 36) : truncate(state.node.title)}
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
