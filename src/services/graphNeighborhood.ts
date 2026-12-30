import type {
  GraphLink,
  GraphLinkMeta,
  GraphNeighborhoodPayload,
  GraphNode,
  GraphNodeMeta,
  GraphNodeRecord,
} from '../types';

export interface GraphNeighborhoodInfo {
  version: number;
  totalNodes: number;
  totalLinks: number;
  truncated: boolean;
  hiddenTopics: number;
  /** Returned note/missing nodes (topic/folder hubs excluded). */
  shownNotes: number;
  /** Full-vault notes that are not in the returned subgraph. */
  hiddenNotes: number;
}

export interface GraphNeighborhoodConversion {
  graph: { nodes: GraphNode[]; links: GraphLink[] };
  info: GraphNeighborhoodInfo;
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== 'undefined' &&
    ('__TAURI_INTERNALS__' in window || '__TAURI__' in window)
  );
}

export function graphNodeFromMeta(meta: GraphNodeMeta): GraphNode {
  const id = String(meta.id ?? '');
  const base = {
    id,
    title: String(meta.title ?? id),
    exists: meta.exists !== false,
    linksCount: typeof meta.linksCount === 'number' && Number.isFinite(meta.linksCount)
      ? meta.linksCount
      : 0,
  };
  if (id.startsWith('topic:')) {
    const tag = id.slice('topic:'.length);
    return { ...base, kind: 'topic', tag, title: base.title || `@${tag}` };
  }
  if (id.startsWith('folder:')) {
    const folderPath = id.slice('folder:'.length);
    return {
      ...base,
      kind: 'folder',
      folderPath,
      title: base.title || `📁 ${folderPath}`,
    };
  }
  return base;
}

export function graphNodeFromRecord(record: GraphNodeRecord): GraphNode {
  const id = String(record.id ?? '');
  const base = {
    id,
    title: String(record.title ?? id),
    exists: record.exists !== false,
    linksCount: typeof record.linksCount === 'number' && Number.isFinite(record.linksCount)
      ? record.linksCount
      : 0,
  };
  if (record.kind === 'topic' || id.startsWith('topic:')) {
    const tag = id.startsWith('topic:')
      ? id.slice('topic:'.length)
      : base.title.replace(/^@+/, '');
    return { ...base, kind: 'topic', tag, title: base.title || `@${tag}` };
  }
  if (record.kind === 'folder' || id.startsWith('folder:')) {
    const folderPath = id.startsWith('folder:')
      ? id.slice('folder:'.length)
      : String(record.path ?? id);
    return {
      ...base,
      kind: 'folder',
      folderPath,
      title: base.title || `📁 ${folderPath}`,
    };
  }
  return base;
}

function linkKindFor(source: string, target: string): GraphLink['kind'] {
  if (source.startsWith('topic:') || target.startsWith('topic:')) return 'topic';
  if (source.startsWith('folder:') || target.startsWith('folder:')) return 'contains';
  return undefined;
}

export function graphFromNeighborhood(payload: GraphNeighborhoodPayload): GraphNeighborhoodConversion {
  if (!payload || !Array.isArray(payload.nodes) || !Array.isArray(payload.links)) {
    throw new TypeError('Invalid graph neighborhood payload');
  }
  const nodes = payload.nodes
    .filter((meta): meta is GraphNodeMeta => !!meta && typeof meta.id === 'string')
    .map(graphNodeFromMeta);
  const links: GraphLink[] = [];
  for (const meta of payload.links as GraphLinkMeta[]) {
    if (!meta || typeof meta.source !== 'string' || typeof meta.target !== 'string') continue;
    const kind = linkKindFor(meta.source, meta.target);
    links.push(kind ? { source: meta.source, target: meta.target, kind } : { source: meta.source, target: meta.target });
  }
  const shownTopicNodes = nodes.reduce(
    (count, node) => count + (node.kind === 'topic' ? 1 : 0),
    0,
  );
  const shownNotes = Math.max(0, nodes.length - shownTopicNodes);
  const totalNodes = Number.isFinite(payload.totalNodes) ? Math.max(0, payload.totalNodes) : nodes.length;
  const hiddenTopics = Number.isFinite(payload.hiddenTopics) ? Math.max(0, payload.hiddenTopics) : 0;
  const hiddenNotes = Math.max(0, totalNodes - shownNotes);
  return {
    graph: { nodes, links },
    info: {
      version: Number.isFinite(payload.version) ? payload.version : 0,
      totalNodes,
      totalLinks: Number.isFinite(payload.totalLinks)
        ? Math.max(0, payload.totalLinks)
        : links.length,
      truncated: !!payload.truncated,
      hiddenTopics,
      shownNotes,
      hiddenNotes,
    },
  };
}

/** Merges a backend neighborhood summary with the actually rendered subset. */
export function mergeNeighborhoodInfo(
  info: GraphNeighborhoodInfo,
  renderedNodes: number,
): GraphNeighborhoodInfo {
  const shownNotes = Math.max(0, renderedNodes);
  return {
    ...info,
    shownNotes,
    hiddenNotes: Math.max(0, info.totalNodes - shownNotes),
  };
}
