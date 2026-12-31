import type { GraphLink, GraphNode, NoteFile } from '../types';
import type { GraphFocus } from '../services/graphFocus';
import { withFolders } from '../services/folderGraph';

/** Force layouts (2D SVG / regular 3D) stay interactive only up to this count. */
export const MAX_INTERACTIVE_FORCE_NODES = 2500;

/**
 * Above the high-scale threshold the force views draw about this many notes,
 * and never more than this many nodes with folder and topic hubs included.
 */
export const HIGH_SCALE_NOTE_BUDGET = 500;
export const HIGH_SCALE_NODE_BUDGET = 1000;

/** Worker layouts start above this many nodes (current small/medium path). */
export const BRAIN_WORKER_THRESHOLD = 5000;

/**
 * Above 10,000 notes the Brain loads the compact binary graph and lays it out
 * only in the worker; the main-thread object path is kept below this limit.
 */
export const BRAIN_BINARY_NOTE_THRESHOLD = 10_000;

/** Backend neighborhood summary rendered by the 2D / regular 3D banner. */
export interface GraphHighScaleInfo {
  totalNotes: number;
  hiddenTopics: number;
  truncated: boolean;
}

const normalizeNodeId = (value: unknown): string => {
  if (value && typeof value === 'object') {
    const record = value as { id?: unknown; title?: unknown };
    return String(record.id ?? record.title ?? '').replace(/\\/g, '/').toLowerCase();
  }
  return String(value ?? '').replace(/\\/g, '/').toLowerCase();
};

const stripMd = (value: string) => value.replace(/\.md$/i, '');

export interface HighScaleGraphSubset {
  nodes: GraphNode[];
  links: GraphLink[];
  totalNodes: number;
  renderedNodes: number;
  truncated: boolean;
}

/**
 * For >2,500-node vaults, derives an interactive force-graph subset: active
 * note + focused hub/cluster + 2-hop neighborhood + top-degree hubs, capped at
 * `maxNodes`. Node objects are reused so their `linksCount` degrees remain the
 * exact full-vault degrees.
 */
export function limitInteractiveGraph(
  graphData: { nodes: GraphNode[]; links: GraphLink[] },
  options: {
    activeNote?: NoteFile | null;
    focus?: (GraphFocus & { pinned?: boolean }) | null;
    maxNodes?: number;
  } = {},
): HighScaleGraphSubset {
  const maxNodes = Math.max(1, Math.floor(options.maxNodes ?? MAX_INTERACTIVE_FORCE_NODES));
  const totalNodes = graphData.nodes.length;
  if (totalNodes <= maxNodes) {
    return {
      nodes: graphData.nodes,
      links: graphData.links,
      totalNodes,
      renderedNodes: totalNodes,
      truncated: false,
    };
  }

  const nodesById = new Map<string, GraphNode>();
  for (const node of graphData.nodes) {
    nodesById.set(normalizeNodeId(node.id), node);
  }
  const adjacency = new Map<string, Set<string>>();
  const ensureAdj = (id: string) => {
    let set = adjacency.get(id);
    if (!set) {
      set = new Set();
      adjacency.set(id, set);
    }
    return set;
  };
  for (const link of graphData.links) {
    const source = normalizeNodeId(link.source);
    const target = normalizeNodeId(link.target);
    if (!source || !target || source === target) continue;
    if (!nodesById.has(source) || !nodesById.has(target)) continue;
    ensureAdj(source).add(target);
    ensureAdj(target).add(source);
  }

  const selected = new Set<string>();
  const queue: Array<{ id: string; depth: number }> = [];
  const addSeed = (id: string, depth = 0) => {
    if (!id || !nodesById.has(id) || selected.has(id) || selected.size >= maxNodes) return;
    selected.add(id);
    queue.push({ id, depth });
  };

  const active = options.activeNote;
  if (active) {
    const abs = normalizeNodeId(active.path);
    const rel = normalizeNodeId(active.relativePath);
    const candidates = [abs, stripMd(abs), rel, stripMd(rel)];
    const activeId = candidates.find((candidate) => nodesById.has(candidate));
    if (activeId) addSeed(activeId, 0);
  }
  const focus = options.focus;
  if (focus) {
    addSeed(normalizeNodeId(focus.hubId), 0);
    for (const id of focus.ids ?? []) addSeed(normalizeNodeId(id), 0);
  }

  // 2-hop neighborhood around the active note and focused cluster.
  let cursor = 0;
  while (cursor < queue.length && selected.size < maxNodes) {
    const { id, depth } = queue[cursor++];
    if (depth >= 2) continue;
    const neighbors = Array.from(adjacency.get(id) ?? []);
    neighbors.sort((a, b) => {
      const na = nodesById.get(a);
      const nb = nodesById.get(b);
      const da = na?.linksCount ?? 0;
      const db = nb?.linksCount ?? 0;
      return db - da || a.localeCompare(b);
    });
    for (const neighbor of neighbors) {
      if (selected.size >= maxNodes) break;
      addSeed(neighbor, depth + 1);
    }
  }

  // Fill remaining slots with top-degree hubs across the full vault graph.
  if (selected.size < maxNodes) {
    const byDegree = [...graphData.nodes].sort((a, b) => {
      const da = a.linksCount ?? adjacency.get(normalizeNodeId(a.id))?.size ?? 0;
      const db = b.linksCount ?? adjacency.get(normalizeNodeId(b.id))?.size ?? 0;
      return db - da || String(a.id).localeCompare(String(b.id));
    });
    for (const node of byDegree) {
      if (selected.size >= maxNodes) break;
      const id = normalizeNodeId(node.id);
      if (!id || selected.has(id)) continue;
      selected.add(id);
      queue.push({ id, depth: 2 });
    }
  }

  const nodes: GraphNode[] = [];
  for (const id of selected) {
    const node = nodesById.get(id);
    if (node) nodes.push(node);
  }
  const links = graphData.links.filter(
    (link) => selected.has(normalizeNodeId(link.source)) && selected.has(normalizeNodeId(link.target)),
  );
  return {
    nodes,
    links,
    totalNodes,
    renderedNodes: nodes.length,
    truncated: true,
  };
}

const isHubKind = (node: GraphNode) => node.kind === 'folder' || node.kind === 'topic';

/**
 * Cuts a large neighbourhood down to the node budget. Kept in this order: the
 * active note, the pinned cluster, their neighbourhood, the best connected.
 * Over the total, folders holding a single drawn note go before notes do.
 */
export function budgetHighScaleGraph(
  graph: { nodes: GraphNode[]; links: GraphLink[] },
  options: { activeNote?: NoteFile | null; pinnedId?: string | null; folders?: boolean } = {},
) {
  const pinnedId = options.pinnedId ?? null;
  const pinnedFolder = pinnedId?.startsWith('folder:') ? pinnedId.slice('folder:'.length) : null;
  const focus = pinnedId
    ? {
        hubId: pinnedId,
        kind: 'folder' as const,
        label: '',
        ids: new Set(
          pinnedFolder === null
            ? []
            : graph.nodes.filter((node) => node.id.startsWith(`${pinnedFolder}/`)).map((node) => node.id),
        ),
      }
    : null;
  // In priority order, so the end of the list is what goes first.
  let kept = limitInteractiveGraph(graph, {
    activeNote: options.activeNote,
    focus,
    maxNodes: HIGH_SCALE_NOTE_BUDGET,
  }).nodes;
  const linksAmong = (nodes: GraphNode[]) => {
    const ids = new Set(nodes.map((node) => node.id));
    const endpoint = (value: unknown) => String(value && typeof value === 'object' ? (value as GraphNode).id : value);
    return graph.links.filter((link) => ids.has(endpoint(link.source)) && ids.has(endpoint(link.target)));
  };
  if (!options.folders) return { nodes: kept, links: linksAmong(kept) };
  for (;;) {
    // Drawn notes below each folder.
    const held = new Map<string, number>();
    for (const node of kept) {
      if (!node.exists || isHubKind(node)) continue;
      const parts = node.id.split('/').slice(0, -1);
      for (; parts.length; parts.pop()) {
        const path = parts.join('/');
        held.set(path, (held.get(path) ?? 0) + 1);
      }
    }
    const crowded = kept.length + held.size > HIGH_SCALE_NODE_BUDGET;
    const keep = (path: string) => !crowded || path === pinnedFolder || (held.get(path) ?? 0) > 1;
    let hubs = 0;
    for (const path of held.keys()) if (keep(path)) hubs += 1;
    const excess = kept.length + hubs - HIGH_SCALE_NODE_BUDGET;
    if (excess <= 0) return withFolders({ nodes: kept, links: linksAmong(kept) }, [], keep);
    kept = kept.slice(0, Math.max(1, kept.length - excess));
  }
}
