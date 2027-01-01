import { registerAmbient } from '../../lib/ambient';
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { useTrace } from './TraceProvider';
import type { TraceEdgeState, TraceNodeState } from '../../services/retrievalTrace';
import type { TraceOverlayNode } from '../../services/traceGlow';
import './trace.css';

const WIDTH = 1000;
const HEIGHT = 620;
const CENTER = { x: 500, y: 350 };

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

const FIRING_EDGE_KINDS = new Set(['semantic', 'explicit', 'backlink', 'tag', 'folder', 'lexical', 'read']);

/**
 * The trace is drawn as a separate layer so it can sit over either graph
 * renderer without changing the underlying force simulation or Three.js scene.
 * Real note/path glow belongs to the graph; this layer carries block
 * satellites, synapse pulses, neuron rings around the real origin/firing nodes
 * and temporary/external edges. There is no synthetic query node or beacon:
 * the origin is an existing real graph node.
 */
export function RetrievalTraceOverlay({
  mode,
  overlayNodes,
  overlayEdges,
  projectTraceNode,
  projectGraphIds,
  originId = null,
  firingIds = [],
  matchedIds = [],
}: {
  mode: '2d' | '3d';
  /** When supplied, only these external/block nodes are drawn. */
  overlayNodes?: TraceOverlayNode[];
  /** When supplied, only these temporary/pending edges are drawn. */
  overlayEdges?: TraceEdgeState[];
  /** Screen-space projection for a real graph node id. */
  projectTraceNode?: (id: string) => Point | null;
  /** Real graph ids needed to anchor temporary/external edges and neuron rings. */
  projectGraphIds?: string[];
  originId?: string | null;
  firingIds?: string[];
  matchedIds?: string[];
}) {
  const trace = useTrace();
  const svgRef = useRef<SVGSVGElement | null>(null);
  const [parents, setParents] = useState<Record<string, Point>>({});

  const firingKey = firingIds.join('|');
  const matchedKey = matchedIds.join('|');
  const parentIds = useMemo(() => {
    const ids = new Set<string>();
    for (const node of overlayNodes ?? []) {
      if (node.parentGraphId) ids.add(node.parentGraphId);
    }
    for (const id of projectGraphIds ?? []) ids.add(id);
    if (originId) ids.add(originId);
    for (const id of firingIds) ids.add(id);
    for (const id of matchedIds) ids.add(id);
    return [...ids].sort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [overlayNodes, projectGraphIds, originId, firingKey, matchedKey]);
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
    const svg = svgRef.current;
    // The graph moves its nodes and its view by their transforms; the marks
    // follow those changes instead of looking every frame.
    const project = () => {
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
    };
    const ambient = registerAmbient({ frame: project, drifts: () => false });
    const region = svg?.closest('[data-region="graph"]') ?? svg?.parentElement;
    const moved = new MutationObserver(() => ambient.invalidate());
    const resized = new ResizeObserver(() => ambient.invalidate());
    if (region) {
      moved.observe(region, { subtree: true, attributes: true, attributeFilter: ['transform'] });
      resized.observe(region);
    }
    return () => {
      moved.disconnect();
      resized.disconnect();
      ambient.dispose();
    };
  }, [projectTraceNode, parentKey, parentIds, toViewBox]);

  const layout = useMemo(() => {
    const source: TraceOverlayNode[] = overlayNodes ?? [...trace.nodes.values()]
      .filter((state) => state.node.kind !== 'query')
      .map((state) => ({
        state,
        parentGraphId: null,
        kind: isBlock(state) ? 'block' as const : 'external' as const,
      }));
    const positions = new Map<string, PositionedNode>();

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

    return { positions };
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

  const edgePoint = (id: string) => {
    const point = projected.get(id);
    if (point) return { px: point.px, py: point.py, scale: point.scale };
    const parent = parents[id];
    return parent ? { px: parent.x, py: parent.y, scale: 1 } : null;
  };

  const edges = (overlayEdges ?? trace.edges).filter((edge) => edge.kind !== 'contains');
  const neuronTargets = useMemo(() => {
    const unique = new Map<string, 'origin' | 'firing' | 'matched'>();
    if (originId) unique.set(originId, 'origin');
    for (const id of firingIds) if (!unique.has(id)) unique.set(id, 'firing');
    for (const id of matchedIds) if (!unique.has(id)) unique.set(id, 'matched');
    return [...unique.entries()].filter(([id]) => !!parents[id]);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [originId, firingKey, matchedKey, parents]);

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
          {edges.map((edge, index) => {
            const source = edgePoint(edge.source);
            const target = edgePoint(edge.target);
            if (!source || !target) return null;
            const pending = edge.kind === 'pending-link';
            const firing = FIRING_EDGE_KINDS.has(edge.kind) && !pending;
            return (
              <g key={edge.id} className="trace-edge-group">
                <line
                  className={[
                    'trace-edge',
                    `trace-edge--${edge.kind}`,
                    edge.selectedPath ? 'is-selected' : '',
                    pending ? 'is-pending' : '',
                    firing ? 'is-firing' : '',
                  ].filter(Boolean).join(' ')}
                  x1={source.px}
                  y1={source.py}
                  x2={target.px}
                  y2={target.py}
                />
                {firing && (
                  <line
                    className="trace-edge-pulse"
                    x1={source.px}
                    y1={source.py}
                    x2={target.px}
                    y2={target.py}
                    style={{ animationDelay: `${(index % 6) * 110}ms` }}
                  />
                )}
              </g>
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

        <g className="trace-synapses">
          {neuronTargets.map(([id, kind], index) => {
            const point = parents[id];
            if (!point) return null;
            const baseRadius = kind === 'origin' ? 18 : kind === 'firing' ? 13 : 10;
            return (
              <g
                key={`neuron-${id}`}
                className={`trace-neuron trace-neuron--${kind}`}
                data-trace-neuron={kind}
                data-trace-node-id={id}
                transform={`translate(${point.x} ${point.y})`}
                style={{ '--trace-delay': `${kind === 'origin' ? 0 : (index % 8) * 120}ms` } as CSSProperties}
              >
                <circle className="trace-neuron__bloom" r={baseRadius + 12} />
                <circle className="trace-neuron__halo" r={baseRadius + 5} />
                <circle className="trace-neuron__ring" r={baseRadius} />
                <circle className="trace-neuron__spark" r={kind === 'origin' ? 3.4 : 2.4} />
              </g>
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
      </svg>
    </div>
  );
}
