import type { GraphLink, GraphNode, NoteFile } from '../types';
import type { TraceEdgeState, TraceNodeState, TraceViewState } from './retrievalTrace';

export interface TraceGlowNode {
  visited: boolean;
  selected: boolean;
  pruned: boolean;
  pending: boolean;
  /** Retrieval score, used for the real node's trace radius/emissive boost. */
  score?: number;
  /** Real graph node where the search/origin anchor sits. */
  origin?: boolean;
  /** Reached by a firing neuron pulse from the origin. */
  firing?: boolean;
  /** Discovered/matched by the trace. */
  matched?: boolean;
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
  kind: 'block' | 'external' | 'fallback';
}

export interface TraceGlow {
  /** Keyed by the graph's node id (note title), not the trace path. */
  nodes: Map<string, TraceGlowNode>;
  /** Keyed by the canonical, sorted endpoint pair the graph renderer uses. */
  links: Map<string, TraceGlowLink>;
  /** Block satellites and pending/external nodes that have no graph node. */
  overlayNodes: TraceOverlayNode[];
  /**
   * Temporary semantic/pending edges written with graph IDs. The graph link
   * map does not contain these, so the overlay draws them between the real
   * marks instead of inventing a second network.
   */
  overlayEdges: TraceEdgeState[];
  /** Real graph ids the overlay must project for temporary/external edges. */
  projectGraphIds: string[];
  /** Real graph node id anchoring the neuron-firing animation. */
  originId: string | null;
  /** Real graph ids that fire from the origin. */
  firingIds: string[];
  /** Real graph ids discovered/matched by the trace. */
  matchedIds: string[];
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
 * titles). Real notes/links own the glow; block nodes stay satellites; only
 * unresolved nodes and temporary edges go to the overlay.
 *
 * The search origin is anchored at an existing real graph node (the
 * queryAnchor note or highest-scoring seed) — never a synthetic query node.
 */
export function buildTraceGlow(
  trace: Pick<TraceViewState, 'nodes' | 'edges' | 'selected'> & { queryAnchor?: string | null },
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
    // Absolute vault paths end with the vault-relative path.
    const rel = normalize(note.relativePath);
    if (rel) byPath.set(`__basename__/${rel.split('/').pop() ?? ''}`, note.title);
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

  /** Resolves a note path / relative path to a real graph node id. */
  const resolvePath = (path: string | null | undefined): string | null => {
    if (!path) return null;
    const normalized = normalize(path);
    if (!normalized) return null;
    const exactGraph = byTitle.get(normalized);
    if (exactGraph) return exactGraph;
    const title = byPath.get(normalized);
    if (title) {
      const resolved = resolveTitle(title);
      if (resolved) return resolved;
    }
    // Suffix/basename resolution: full vault paths vs relative note titles.
    const basename = normalized.split('/').pop() ?? '';
    for (const note of notes) {
      const notePath = normalize(note.path);
      const noteRelative = normalize(note.relativePath);
      if (
        notePath === normalized ||
        noteRelative === normalized ||
        notePath.endsWith(`/${normalized}`) ||
        normalized.endsWith(`/${noteRelative}`) ||
        normalize(note.relativePath.split('/').pop() ?? '') === basename && normalize(note.relativePath) === normalized
      ) {
        const resolved = resolveTitle(note.title);
        if (resolved) return resolved;
      }
    }
    // Last resort: unique title match on basename.
    const matches = graph.nodes.filter((node) => normalize(node.title) === basename || normalize(node.id).split('/').pop() === basename);
    if (matches.length === 1) return matches[0].id;
    return null;
  };

  const resolve = (traceId: string): string | null => {
    const state = trace.nodes.get(traceId);
    if (state?.node.kind === 'query') return null;
    if (graphIds.has(normalize(traceId))) return byTitle.get(normalize(traceId)) ?? null;
    if (state?.node.notePath) {
      const resolved = resolvePath(state.node.notePath);
      if (resolved) return resolved;
    }
    if (traceId.includes('#')) {
      const parent = traceId.split('#')[0];
      const resolved = resolvePath(parent);
      if (resolved) return resolved;
    }
    if (state?.node.parentId) {
      const resolved = resolvePath(state.node.parentId);
      if (resolved) return resolved;
    }
    const directPath = resolvePath(traceId);
    if (directPath) return directPath;
    return resolveTitle(state?.node.title);
  };

  const nodes = new Map<string, TraceGlowNode>();
  const links = new Map<string, TraceGlowLink>();
  const overlayNodes = new Map<string, TraceOverlayNode>();
  const overlayEdges: TraceEdgeState[] = [];
  const projectIds = new Set<string>();
  const parentOf = new Map<string, string | null>();
  const resolvedEdges: Array<[string, string]> = [];

  const mark = (graphId: string, state: TraceNodeState) => {
    const previous = nodes.get(graphId);
    nodes.set(graphId, {
      visited: true,
      selected: !!previous?.selected || state.selected,
      pruned: !!previous?.pruned && !state.selected,
      pending: !!previous?.pending || state.pending,
      score: Math.max(previous?.score ?? 0, state.node.score ?? 0),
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
      if (parentGraphId) {
        mark(parentGraphId, state);
        projectIds.add(parentGraphId);
      }
      overlayNodes.set(traceId, { state, parentGraphId, kind: 'block' });
      continue;
    }
    const graphId = resolve(traceId);
    if (graphId) {
      mark(graphId, state);
      continue;
    }
    // Folders/Topics can remove a hub from the filtered graph, and backend
    // IDs can occasionally miss the graph path. Keep the trace node, but as
    // the deterministic fallback rather than as a second full graph.
    overlayNodes.set(traceId, {
      state,
      parentGraphId: null,
      kind: state.pending ? 'external' : 'fallback',
    });
  }

  for (const edge of trace.edges) {
    const sourceBlock = isBlockNode(trace.nodes.get(edge.source), edge.source);
    const targetBlock = isBlockNode(trace.nodes.get(edge.target), edge.target);
    const source = sourceBlock ? parentOf.get(edge.source) ?? null : resolve(edge.source);
    const target = targetBlock ? parentOf.get(edge.target) ?? null : resolve(edge.target);
    const temporary = edge.kind === 'semantic' || edge.kind === 'lexical' || edge.kind === 'pending-link';
    if (source && target) resolvedEdges.push([source, target]);

    if (source && target && !sourceBlock && !targetBlock) {
      const key = pair(normalize(source), normalize(target));
      if (graphLinkKeys.has(key) || edge.selectedPath || edge.kind === 'pending-link') {
        const previous = links.get(key);
        links.set(key, {
          visited: true,
          selectedPath: !!previous?.selectedPath || edge.selectedPath,
          pending: !!previous?.pending || edge.kind === 'pending-link',
        });
      } else if (temporary) {
        // Temporary semantic link between two real notes. The graph has no
        // link for it, so the overlay draws it between the projected marks.
        overlayEdges.push({ ...edge, source, target });
        projectIds.add(source);
        projectIds.add(target);
      }
      continue;
    }

    // `contains` block edges are drawn by the block satellite itself.
    if (edge.kind === 'contains') {
      if (sourceBlock || targetBlock) {
        if (source) projectIds.add(source);
        if (target) projectIds.add(target);
      }
      continue;
    }
    if (!temporary && !sourceBlock && !targetBlock) continue;

    // Pending/external and block-adjacent edges belong to the overlay. If an
    // endpoint is an unresolved foreign id, the trace remains intact; the
    // overlay simply skips a line it cannot project.
    overlayEdges.push({
      ...edge,
      source: source ?? edge.source,
      target: target ?? edge.target,
    });
    if (source) projectIds.add(source);
    if (target) projectIds.add(target);
    for (const id of [edge.source, edge.target]) {
      const state = trace.nodes.get(id);
      if (!state || state.node.kind === 'query') continue;
      if (!overlayNodes.has(id)) {
        overlayNodes.set(id, {
          state,
          parentGraphId: parentOf.get(id) ?? (isBlockNode(state, id) ? resolve(state.node.parentId ?? '') : null),
          kind: isBlockNode(state, id) ? 'block' : state.pending ? 'external' : 'fallback',
        });
      }
    }
  }

  // Anchor the neuron origin on an existing real graph node: queryAnchor note
  // first, then the highest-scoring visited seed node in the graph.
  let originId = resolvePath(trace.queryAnchor);
  const visitedGraphIds = [...nodes.entries()].filter(([, state]) => state.visited && !state.pruned);
  if (!originId) {
    const sorted = [...visitedGraphIds].sort((a, b) => (b[1].score ?? 0) - (a[1].score ?? 0));
    originId = sorted[0]?.[0] ?? [...nodes.keys()][0] ?? null;
  }
  if (originId && !nodes.has(originId)) {
    // The anchor may not have appeared in a reduced trace payload yet; keep
    // the real graph node as the origin anyway.
    nodes.set(originId, { visited: true, selected: false, pruned: false, pending: false, score: 0 });
  }

  const firingSet = new Set<string>();
  if (originId) {
    const adjacency = new Map<string, Set<string>>();
    for (const [source, target] of resolvedEdges) {
      if (!source || !target || source === target) continue;
      const sourceState = nodes.get(source);
      const targetState = nodes.get(target);
      if (sourceState?.pruned || targetState?.pruned) continue;
      if (!adjacency.has(source)) adjacency.set(source, new Set());
      if (!adjacency.has(target)) adjacency.set(target, new Set());
      adjacency.get(source)!.add(target);
      adjacency.get(target)!.add(source);
    }
    const queue = [originId];
    const seen = new Set([originId]);
    while (queue.length) {
      const current = queue.shift()!;
      for (const neighbor of adjacency.get(current) ?? []) {
        if (seen.has(neighbor)) continue;
        seen.add(neighbor);
        if (nodes.has(neighbor) && !nodes.get(neighbor)?.pruned) {
          firingSet.add(neighbor);
          queue.push(neighbor);
        }
      }
    }
    // Nodes discovered without a graph edge still fire (direct retrieval hit).
    if (firingSet.size === 0) {
      for (const [id, state] of nodes) {
        if (id !== originId && state.visited && !state.pruned) firingSet.add(id);
      }
    }
  }

  const matchedIds: string[] = [];
  const firingIds: string[] = [];
  for (const [id, state] of nodes) {
    const matched = state.visited && !state.pruned;
    const isOrigin = id === originId;
    const firing = !isOrigin && matched && firingSet.has(id);
    nodes.set(id, { ...state, origin: isOrigin, firing, matched });
    if (isOrigin || firing || matched) projectIds.add(id);
    if (matched) matchedIds.push(id);
    if (firing) firingIds.push(id);
  }
  if (originId) {
    projectIds.add(originId);
    if (!matchedIds.includes(originId)) matchedIds.unshift(originId);
  }

  return {
    nodes,
    links,
    overlayNodes: [...overlayNodes.values()],
    overlayEdges,
    projectGraphIds: [...projectIds],
    originId,
    firingIds,
    matchedIds,
  };
}
