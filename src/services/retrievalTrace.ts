import type {
  NoteFile,
  RetrievalTraceEdge,
  RetrievalTraceEdgeKind,
  RetrievalTraceEvent,
  RetrievalTraceCounts,
  RetrievalTraceNode,
  RetrievalTracePhase,
  RetrievalTraceReason,
} from '../types';

/**
 * Frontend-only trace model for the retrieval-trace UI. The authoritative
 * payload lives in docs/IPC_CONTRACT.md; this file mirrors its shape and keeps
 * playback/aggregation deterministic until the Rust emitter lands.
 */

export const TRACE_PHASES: RetrievalTracePhase[] = [
  'query',
  'lexical',
  'semantic',
  'graph',
  'rank',
  'select',
  'done',
];

const PHASE_LABELS: Record<RetrievalTracePhase, string> = {
  query: 'Reading the request',
  lexical: 'Scanning terms',
  semantic: 'Matching meaning',
  graph: 'Following connections',
  rank: 'Ranking evidence',
  select: 'Choosing the path',
  done: 'Trace complete',
  error: 'Trace failed',
  tool_search: 'Searching the vault',
  tool_related: 'Finding related notes',
  tool_read: 'Reading a source',
};

export function tracePhaseLabel(phase: RetrievalTracePhase): string {
  return PHASE_LABELS[phase] ?? phase;
}

export function tracePhaseIndex(phase: RetrievalTracePhase): number {
  const index = TRACE_PHASES.indexOf(phase);
  if (index >= 0) return index;
  // Tool phases are alternate retrieval steps; show them on the closest core
  // phase rather than dropping the indicator back to the start.
  if (phase === 'tool_search') return 1;
  if (phase === 'tool_related') return 3;
  if (phase === 'tool_read') return 2;
  return TRACE_PHASES.length - 1;
}

export function createTraceId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `trace-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

interface MockTraceInput {
  traceId: string;
  notes: NoteFile[];
  activeNote: NoteFile | null;
  query?: string;
}

const FALLBACK_NOTES = [
  { path: '/vault/Research/membrane-transport.md', title: 'Membrane Transport' },
  { path: '/vault/Research/osmosis.md', title: 'Osmosis' },
  { path: '/vault/Study/cell-biology.md', title: 'Cell Biology' },
  { path: '/vault/Study/active-transport.md', title: 'Active Transport' },
  { path: '/vault/Reading/diffusion.md', title: 'Diffusion' },
  { path: '/vault/Reading/homeostasis.md', title: 'Homeostasis' },
  { path: '/vault/Projects/lab-notes.md', title: 'Lab Notes' },
  { path: '/vault/Projects/plant-water.md', title: 'Plant Water Relations' },
  { path: '/vault/Archive/transport-lecture.md', title: 'Transport Lecture' },
  { path: '/vault/Archive/reading-list.md', title: 'Reading List' },
];

function noteNode(path: string, title: string, reason?: RetrievalTraceReason, score?: number): RetrievalTraceNode {
  return {
    id: path,
    kind: 'note',
    title,
    notePath: path,
    reason,
    score,
  };
}

function edge(source: string, target: string, kind: RetrievalTraceEdgeKind, score?: number): RetrievalTraceEdge {
  return { source, target, kind, score };
}

/**
 * Builds a realistic, deliberately paced trace from the current vault. It uses
 * note titles and paths only — never note body text, matching the contract's
 * privacy rule for events.
 */
export function buildMockTrace({
  traceId,
  notes,
  activeNote,
  query = 'How does water move across a membrane?',
}: MockTraceInput): RetrievalTraceEvent[] {
  const source = notes
    .filter((note) => note.title && note.path)
    .slice(0, 18)
    .map((note) => ({ path: note.path, title: note.title }));
  const pool = source.length >= 6 ? source : [...source, ...FALLBACK_NOTES].slice(0, 10);
  const unique = new Map(pool.map((note) => [note.path, note]));
  const candidates = [...unique.values()];
  if (candidates.length < 6) {
    for (const fallback of FALLBACK_NOTES) {
      if (!unique.has(fallback.path)) unique.set(fallback.path, fallback);
      if (unique.size >= 8) break;
    }
  }
  const nodes = [...unique.values()];
  // A vault can hold two notes with the same title in different folders. The
  // graph disambiguates by path, but the trace label is human text; append the
  // parent folder only where the title would otherwise repeat.
  const titleCounts = new Map<string, number>();
  for (const note of nodes) titleCounts.set(note.title, (titleCounts.get(note.title) ?? 0) + 1);
  for (const note of nodes) {
    if ((titleCounts.get(note.title) ?? 0) < 2) continue;
    const parent = note.path.split('/').slice(-2, -1)[0] || 'Vault';
    note.title = `${note.title} · ${parent}`;
  }
  const selected = nodes.slice(0, Math.min(4, nodes.length));
  const selectedIds = selected.map((note) => note.path);
  const pending = nodes[Math.min(5, nodes.length - 1)] ?? nodes[0];
  const pruned = nodes.slice(-3);
  const lexical = nodes.slice(0, 5);
  const semantic = nodes.slice(0, 7);
  const graph = nodes.slice(6, 10);
  // Contract: queryAnchor MUST be an existing real note path (active note or
  // top seed). Never emit a synthetic query:<traceId> node when real graph
  // nodes exist.
  const anchorEntry = activeNote?.path
    ? { path: activeNote.path, title: activeNote.title }
    : selected[0] ?? nodes[0] ?? null;
  const anchorPath = anchorEntry?.path ?? null;
  const anchorId = anchorEntry?.path ?? selectedIds[0] ?? nodes[0]?.path ?? '';
  const anchorNodes: RetrievalTraceNode[] = anchorEntry
    ? [noteNode(anchorEntry.path, anchorEntry.title, 'selected', 0.96)]
    : [];

  const asNodes = (
    entries: { path: string; title: string }[],
    reason: RetrievalTraceReason,
    selectedSet = new Set<string>(),
  ): RetrievalTraceNode[] =>
    entries.map((note, index) =>
      noteNode(
        note.path,
        note.title,
        selectedSet.has(note.path) ? 'selected' : reason,
        Number((0.93 - index * 0.045).toFixed(3)),
      ),
    );

  const baseEdges = (kind: RetrievalTraceEdgeKind, entries: { path: string }[]): RetrievalTraceEdge[] =>
    anchorId
      ? entries.filter((note) => note.path !== anchorId).map((note) => edge(anchorId, note.path, kind))
      : [];

  const rankNodes = nodes.map((note, index) => {
    const isSelected = selectedIds.includes(note.path);
    const isPruned = pruned.some((candidate) => candidate.path === note.path) && !isSelected;
    const reason: RetrievalTraceReason = isSelected ? 'selected' : isPruned ? 'pruned' : index < 5 ? 'semantic' : 'backlink';
    return noteNode(note.path, note.title, reason, Number((0.9 - index * 0.04).toFixed(3)));
  });

  const selectedNodes = selected.map((note, index) =>
    noteNode(note.path, note.title, 'selected', Number((0.93 - index * 0.03).toFixed(3))),
  );

  const pendingNode = pending
    ? noteNode(pending.path, pending.title, 'semantic', 0.51)
    : null;

  const selectedEdges: RetrievalTraceEdge[] = [];
  for (let index = 0; index < selectedIds.length - 1; index += 1) {
    selectedEdges.push(edge(selectedIds[index], selectedIds[index + 1], index === 0 ? 'explicit' : 'backlink', 0.7));
  }

  const graphEdges: RetrievalTraceEdge[] = [
    ...selectedEdges,
    ...graph.slice(0, 3).map((note, index) =>
      edge(selectedIds[index % Math.max(1, selectedIds.length)], note.path, index === 0 ? 'backlink' : index === 1 ? 'tag' : 'folder', 0.42),
    ),
  ];

  const events: RetrievalTraceEvent[] = [
    {
      version: 1,
      traceId,
      seq: 0,
      phase: 'query',
      atMs: 0,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: anchorNodes,
      edges: [],
      counts: {},
      summary: 'Reading the request',
      done: false,
      error: null,
    },
    {
      version: 1,
      traceId,
      seq: 1,
      phase: 'lexical',
      atMs: 420,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: asNodes(lexical, 'lexical'),
      edges: baseEdges('lexical', lexical),
      counts: { lexical: 42 },
      summary: phaseLabel('lexical'),
      done: false,
      error: null,
    },
    {
      version: 1,
      traceId,
      seq: 2,
      phase: 'semantic',
      atMs: 900,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: asNodes(semantic, 'semantic').map((node, index) =>
        index === 4 && pendingNode ? pendingNode : node,
      ),
      edges: [
        ...baseEdges('semantic', semantic),
        edge(semantic[0]?.path ?? selectedIds[0], semantic[1]?.path ?? selectedIds[1], 'semantic', 0.82),
      ],
      counts: { lexical: 42, semantic: 18 },
      summary: phaseLabel('semantic'),
      done: false,
      error: null,
    },
    {
      version: 1,
      traceId,
      seq: 3,
      phase: 'graph',
      atMs: 1380,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: [...asNodes(graph, 'backlink'), ...asNodes(selected, 'selected')],
      edges: graphEdges,
      counts: { lexical: 42, semantic: 18, graph: 7 },
      summary: phaseLabel('graph'),
      done: false,
      error: null,
    },
    {
      version: 1,
      traceId,
      seq: 4,
      phase: 'rank',
      atMs: 1860,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: rankNodes,
      edges: [
        ...baseEdges('semantic', semantic),
        ...graphEdges,
        ...pruned
          .filter((note) => note.path !== anchorId)
          .map((note) => edge(anchorId, note.path, 'semantic', 0.12)),
      ],
      counts: { lexical: 42, semantic: 18, graph: 7, pruned: 31 },
      summary: phaseLabel('rank'),
      done: false,
      error: null,
    },
    {
      version: 1,
      traceId,
      seq: 5,
      phase: 'select',
      atMs: 2340,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: pendingNode ? [...selectedNodes, pendingNode] : selectedNodes,
      edges: [
        ...selectedEdges,
        ...(pendingNode && selectedIds[0]
          ? [edge(selectedIds[0], pendingNode.id, 'pending-link', 0.51)]
          : []),
      ],
      selected: selectedIds,
      counts: { lexical: 42, semantic: 18, graph: 7, pruned: 31 },
      summary: phaseLabel('select'),
      done: false,
      error: null,
    },
    {
      version: 1,
      traceId,
      seq: 6,
      phase: 'done',
      atMs: 2820,
      level: 'note',
      queryAnchor: anchorPath,
      nodes: selectedNodes,
      edges: selectedEdges,
      selected: selectedIds,
      counts: { lexical: 42, semantic: 18, graph: 7, pruned: 31 },
      summary: phaseLabel('done'),
      done: true,
      error: null,
    },
  ];

  return events;
}

function phaseLabel(phase: RetrievalTracePhase): string {
  return PHASE_LABELS[phase];
}

export interface TraceNodeState {
  node: RetrievalTraceNode;
  visited: boolean;
  pruned: boolean;
  selected: boolean;
  pending: boolean;
}

export interface TraceEdgeState extends RetrievalTraceEdge {
  id: string;
  selectedPath: boolean;
}

export interface TraceViewState {
  events: RetrievalTraceEvent[];
  phase: RetrievalTracePhase;
  summary: string;
  counts: RetrievalTraceCounts;
  nodes: Map<string, TraceNodeState>;
  edges: TraceEdgeState[];
  selected: Set<string>;
  queryAnchor: string | null;
  queryTitle: string;
  done: boolean;
  error: string | null;
}

/**
 * Folds the ordered event stream into render state. Duplicates are collapsed by
 * `seq` (last event wins), and a later `selected` list replaces the previous
 * one, matching the contract's "new request cancels the previous trace" rule.
 */
export function reduceTraceEvents(events: RetrievalTraceEvent[]): TraceViewState {
  const bySeq = new Map<number, RetrievalTraceEvent>();
  for (const event of events) {
    if (event.version !== 1) continue;
    bySeq.set(event.seq, event);
  }
  const ordered = [...bySeq.values()].sort((a, b) => a.seq - b.seq);

  let phase: RetrievalTracePhase = 'query';
  let summary = '';
  let queryAnchor: string | null = null;
  let done = false;
  let error: string | null = null;
  let counts: RetrievalTraceCounts = {};
  let selected = new Set<string>();
  const nodes = new Map<string, TraceNodeState>();
  const edges = new Map<string, TraceEdgeState>();
  const pendingTargets = new Set<string>();

  for (const event of ordered) {
    phase = event.phase;
    summary = event.summary ?? summary;
    queryAnchor = event.queryAnchor ?? queryAnchor;
    counts = { ...counts, ...(event.counts ?? {}) };
    if (event.done) done = true;
    if (event.error) error = event.error;

    for (const node of event.nodes ?? []) {
      const existing = nodes.get(node.id);
      const merged: RetrievalTraceNode = { ...(existing?.node ?? {}), ...node };
      const isSelected = selected.has(node.id);
      nodes.set(node.id, {
        node: merged,
        visited: true,
        pruned: !isSelected && merged.reason === 'pruned',
        selected: isSelected,
        pending: existing?.pending ?? false,
      });
    }

    for (const item of event.edges ?? []) {
      const id = `${item.source}|${item.target}|${item.kind}`;
      edges.set(id, { ...item, id, selectedPath: false });
      if (item.kind === 'pending-link') pendingTargets.add(item.target);
    }

    if (event.selected) selected = new Set(event.selected);
  }

  for (const target of pendingTargets) {
    const node = nodes.get(target);
    if (node) node.pending = true;
  }
  for (const node of nodes.values()) {
    node.selected = selected.has(node.node.id);
    if (node.selected) node.pruned = false;
  }
  for (const item of edges.values()) {
    item.selectedPath = selected.has(item.source) && selected.has(item.target);
  }

  const queryTitle =
    [...nodes.values()].find((node) => node.node.kind === 'query')?.node.title ??
    (queryAnchor ? nodes.get(queryAnchor)?.node.title : undefined) ??
    'Query';

  return {
    events: ordered,
    phase,
    summary,
    counts,
    nodes,
    edges: [...edges.values()],
    selected,
    queryAnchor,
    queryTitle,
    done,
    error,
  };
}
