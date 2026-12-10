import type { GraphLink, GraphNode, NoteFile } from '../types';
import type { TraceEdgeState, TraceNodeState, TraceViewState } from './retrievalTrace';

export interface TraceGlowNode {
  visited: boolean;
  selected: boolean;
  pruned: boolean;
  pending: boolean;
}

export interface TraceGlowLink {
  visited: boolean;
  selectedPath: boolean;
  pending: boolean;
}

export interface TraceOverlayNode {
  state: TraceNodeState;
  /** Graph id of the parent note for a block node, or null when external. */
  parentGraphId: string | null;
  kind: 'block' | 'external';
}

export interface TraceGlow {
  /** Keyed by the graph's node id (note title), not the trace path. */
  nodes: Map<string, TraceGlowNode>;
  /** Keyed by the canonical, sorted endpoint pair the graph renderer uses. */
  links: Map<string, TraceGlowLink>;
  /** Block satellites and pending/external nodes that have no graph node. */
  overlayNodes: TraceOverlayNode[];
  /** Trace edges that touch a block or external node. */
  overlayEdges: TraceEdgeState[];
}

function normalize(value: unknown): string {
  if (value && typeof value === 'object') {
    const record = value as { id?: unknown; title?: unknown; path?: unknown };
    return normalize(record.id ?? record.title ?? record.path ?? '');
  }
  return String(value ?? '')
    .toLowerCase()
    .replace(/\\/g, '/')
    .replace(/\.md$/, '')
    .trim();
}

function pair(a: string, b: string): string {
  return [a, b].sort().join('|');
}

function isBlockNode(state: TraceNodeState | undefined, traceId: string): boolean {
  return state?.node.kind === 'block' || traceId.includes('#');
}

/**
 * Translates trace IDs (note paths / block ids) onto the graph's IDs (note
 * titles). Block nodes resolve through parentId/notePath and stay in the
 * overlay as satellites; everything the graph can own glows on the real graph.
 */
export function buildTraceGlow(
  trace: Pick<TraceViewState, 'nodes' | 'edges' | 'selected'>,
  graph: { nodes: GraphNode[]; links: GraphLink[] },
  notes: NoteFile[] = [],
): TraceGlow | null {
  if (!trace.nodes.size) return null;

  const graphIds = new Set(graph.nodes.map((node) => normalize(node.id)));
  const byTitle = new Map<string, string>();
  for (const node of graph.nodes) {
    byTitle.set(normalize(node.title), node.id);
    byTitle.set(normalize(node.id), node.id);
  }
  const byPath = new Map<string, string>();
  for (const note of notes) {
    byPath.set(normalize(note.path), note.title);
    byPath.set(normalize(note.relativePath), note.title);
  }
  const graphLinkKeys = new Set<string>();
  for (const link of graph.links) {
    const source = normalize(link.source);
    const target = normalize(link.target);
    if (source && target) graphLinkKeys.add(pair(source, target));
  }

  const resolveTitle = (title: string | undefined | null): string | null => {
    if (!title) return null;
    const stripped = title.replace(/\s+·\s+[^·]+$/, '');
    return byTitle.get(normalize(stripped)) ?? byTitle.get(normalize(title)) ?? null;
  };

  const resolve = (traceId: string): string | null => {
    const state = trace.nodes.get(traceId);
    if (state?.node.kind === 'query') return null;
    if (graphIds.has(normalize(traceId))) return byTitle.get(normalize(traceId)) ?? null;
    if (state?.node.notePath) {
      const title = byPath.get(normalize(state.node.notePath));
      const resolved = resolveTitle(title);
      if (resolved) return resolved;
    }
    if (traceId.includes('#')) {
      const parent = traceId.split('#')[0];
      const title = byPath.get(normalize(parent));
      const resolved = resolveTitle(title);
      if (resolved) return resolved;
    }
    if (state?.node.parentId) {
      const title = byPath.get(normalize(state.node.parentId));
      const resolved = resolveTitle(title);
      if (resolved) return resolved;
    }
    return resolveTitle(state?.node.title);
  };

  const nodes = new Map<string, TraceGlowNode>();
  const links = new Map<string, TraceGlowLink>();
  const overlayNodes = new Map<string, TraceOverlayNode>();
  const overlayEdges: TraceEdgeState[] = [];
  const parentOf = new Map<string, string | null>();

  const mark = (graphId: string, state: TraceNodeState) => {
    const previous = nodes.get(graphId);
    nodes.set(graphId, {
      visited: true,
      selected: !!previous?.selected || state.selected,
      pruned: !!previous?.pruned && !state.selected,
      pending: !!previous?.pending || state.pending,
    });
  };

  for (const state of trace.nodes.values()) {
    if (state.node.kind === 'query') continue;
    const traceId = state.node.id;
    const block = isBlockNode(state, traceId);
    if (block) {
      const parentTraceId = state.node.parentId ?? state.node.notePath ?? traceId.split('#')[0];
      const parentGraphId = resolve(parentTraceId);
      parentOf.set(traceId, parentGraphId);
      if (parentGraphId) mark(parentGraphId, state);
      overlayNodes.set(traceId, {
        state,
        parentGraphId,
        kind: 'block',
      });
      continue;
    }
    const graphId = resolve(traceId);
    if (graphId) {
      mark(graphId, state);
      continue;
    }
    if (state.pending) {
      overlayNodes.set(traceId, { state, parentGraphId: null, kind: 'external' });
    }
  }

  for (const edge of trace.edges) {
    const sourceBlock = isBlockNode(trace.nodes.get(edge.source), edge.source);
    const targetBlock = isBlockNode(trace.nodes.get(edge.target), edge.target);
    const source = sourceBlock ? parentOf.get(edge.source) ?? null : resolve(edge.source);
    const target = targetBlock ? parentOf.get(edge.target) ?? null : resolve(edge.target);

    if (source && target && !sourceBlock && !targetBlock) {
      const key = pair(normalize(source), normalize(target));
      if (graphLinkKeys.has(key) || edge.selectedPath || edge.kind === 'pending-link') {
        const previous = links.get(key);
        links.set(key, {
          visited: true,
          selectedPath: !!previous?.selectedPath || edge.selectedPath,
          pending: !!previous?.pending || edge.kind === 'pending-link',
        });
      }
      continue;
    }

    // Block and external edges belong to the overlay: the graph has no mark
    // for the paragraph and no link for a pending external node.
    if (edge.kind === 'contains' || edge.kind === 'pending-link' || edge.kind === 'semantic' || edge.kind === 'lexical' || sourceBlock || targetBlock) {
      overlayEdges.push(edge);
      for (const id of [edge.source, edge.target]) {
        const state = trace.nodes.get(id);
        if (!state || state.node.kind === 'query') continue;
        if (!overlayNodes.has(id)) {
          overlayNodes.set(id, {
            state,
            parentGraphId: parentOf.get(id) ?? (isBlockNode(state, id) ? resolve(state.node.parentId ?? '') : null),
            kind: isBlockNode(state, id) ? 'block' : 'external',
          });
        }
      }
    }
  }

  return {
    nodes,
    links,
    overlayNodes: [...overlayNodes.values()],
    overlayEdges,
  };
}
