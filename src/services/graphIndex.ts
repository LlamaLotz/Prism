// Versioned graph node lookups for the binary/indexed graph path.
//
// The compact `get_graph_binary` payload only carries node indices; titles,
// paths and degrees are resolved lazily through `get_graph_nodes` and
// `find_graph_nodes` using the exact `graphVersion` the binary was loaded for.
// A lookup made against a stale version must never be acted on: the resolver
// reloads the graph once and retries the lookup against the new version.
import type {
  FindGraphNodesRequest,
  GetGraphNodesRequest,
  GraphNodeMatch,
  GraphNodeMatchesPage,
  GraphNodeRecord,
  GraphNodesPage,
} from '../types';
import { tauriAPI } from '../types';

export const GRAPH_NODE_INDEX_LIMIT = 2000;
export const GRAPH_FIND_ID_LIMIT = 5000;

export interface GraphIndexLookup {
  getNodes(request: GetGraphNodesRequest): Promise<GraphNodesPage>;
  findNodes(request: FindGraphNodesRequest): Promise<GraphNodeMatchesPage>;
}

export interface GraphIndexOptions {
  version: number;
  includeFolders: boolean;
  includeTopics: boolean;
  /** Injectable command layer for unit tests (defaults to tauriAPI). */
  lookup?: GraphIndexLookup;
  /**
   * Reloads the graph snapshot and returns the new graph version, or `null`
   * when the reload failed. Called at most once per lookup invocation.
   */
  onStale?: () => Promise<number | null>;
}

export interface GraphIndexResult<T> {
  stale: boolean;
  items: T[];
  version: number;
}

const defaultLookup: GraphIndexLookup = {
  getNodes: (request) => tauriAPI.getGraphNodes(request),
  findNodes: (request) => tauriAPI.findGraphNodes(request),
};

const chunk = <T,>(items: T[], size: number): T[][] => {
  const chunks: T[][] = [];
  for (let i = 0; i < items.length; i += size) chunks.push(items.slice(i, i + size));
  return chunks;
};

const unique = <T,>(items: T[]): T[] => {
  const seen = new Set<T>();
  const result: T[] = [];
  for (const item of items) {
    if (seen.has(item)) continue;
    seen.add(item);
    result.push(item);
  }
  return result;
};

export interface TraceQuerySource {
  nodes: Map<string, { node: { kind?: string; id?: string; notePath?: string | null; parentId?: string | null } }>;
  edges: Array<{ source: string; target: string }>;
  queryAnchor?: string | null;
}

/** Candidate note/hub ids a retrieval trace may resolve against the graph. */
export function collectTraceQueryIds(trace: TraceQuerySource | null | undefined): string[] {
  if (!trace) return [];
  const ids = new Set<string>();
  const add = (value: unknown) => {
    if (value === null || value === undefined) return;
    const raw = String(value).trim();
    if (!raw || raw.startsWith('query:')) return;
    const hash = raw.indexOf('#');
    const base = hash >= 0 ? raw.slice(0, hash) : raw;
    if (base && !base.startsWith('query:')) ids.add(base);
    if (hash >= 0) ids.add(raw);
  };
  for (const [traceId, state] of trace.nodes ?? []) {
    if (!state?.node || state.node.kind === 'query') continue;
    add(traceId);
    add(state.node.id);
    add(state.node.notePath);
    add(state.node.parentId);
  }
  for (const edge of trace.edges ?? []) {
    add(edge?.source);
    add(edge?.target);
  }
  add(trace.queryAnchor);
  return [...ids];
}

export class GraphIndexResolver {
  version: number;
  readonly includeFolders: boolean;
  readonly includeTopics: boolean;
  private readonly lookup: GraphIndexLookup;
  private readonly onStale?: () => Promise<number | null>;
  private records = new Map<number, GraphNodeRecord>();
  private reloadPromise: Promise<number | null> | null = null;

  constructor(options: GraphIndexOptions) {
    this.version = options.version;
    this.includeFolders = options.includeFolders;
    this.includeTopics = options.includeTopics;
    this.lookup = options.lookup ?? defaultLookup;
    this.onStale = options.onStale;
  }

  /** Installs a freshly loaded graph version and discards all cached records. */
  setVersion(version: number): void {
    if (this.version === version) return;
    this.version = version;
    this.records.clear();
  }

  getCachedRecord(index: number): GraphNodeRecord | undefined {
    return this.records.get(index);
  }

  private async reloadOnce(): Promise<number | null> {
    if (!this.onStale) return null;
    if (this.reloadPromise) return this.reloadPromise;
    const pending = (async () => {
      try {
        const next = await this.onStale!();
        if (typeof next === 'number' && Number.isFinite(next)) {
          this.version = next;
          this.records.clear();
          return next;
        }
      } catch {
        // A failed reload leaves the caller with a stale result it must not act on.
      }
      return null;
    })();
    this.reloadPromise = pending;
    try {
      return await pending;
    } finally {
      if (this.reloadPromise === pending) this.reloadPromise = null;
    }
  }

  private async fetchNodes(indices: number[]): Promise<{ stale: boolean; items: GraphNodeRecord[] }> {
    const pages = await Promise.all(
      chunk(indices, GRAPH_NODE_INDEX_LIMIT).map((batch) =>
        this.lookup.getNodes({
          graphVersion: this.version,
          indices: batch,
          includeFolders: this.includeFolders,
          includeTopics: this.includeTopics,
        }),
      ),
    );
    const items: GraphNodeRecord[] = [];
    for (const page of pages) {
      if (!page || page.stale) return { stale: true, items: [] };
      if (Array.isArray(page.items)) items.push(...page.items);
    }
    return { stale: false, items };
  }

  /**
   * Resolves node indices to records, cached per graph version. An index is only
   * meaningful for the version it was read from, so on `stale: true` the graph
   * is reloaded once and nothing is returned: replaying the index against the
   * new version could open a different note.
   */
  async getNodes(indices: number[]): Promise<GraphIndexResult<GraphNodeRecord>> {
    const requested = unique(indices.filter((index) => Number.isInteger(index) && index >= 0));
    const version = this.version;
    const missing = requested.filter((index) => !this.records.has(index));
    if (missing.length > 0) {
      const fetched = await this.fetchNodes(missing);
      if (version !== this.version) return { stale: true, items: [], version: this.version };
      if (fetched.stale) {
        await this.reloadOnce();
        return { stale: true, items: [], version: this.version };
      }
      for (const record of fetched.items) {
        if (typeof record?.index === 'number') this.records.set(record.index, record);
      }
    }
    const items = requested
      .map((index) => this.records.get(index))
      .filter((record): record is GraphNodeRecord => !!record);
    return { stale: false, items, version };
  }

  async resolveRecord(index: number): Promise<GraphNodeRecord | null> {
    const result = await this.getNodes([index]);
    return result.stale ? null : result.items.find((item) => item.index === index) ?? null;
  }

  private async fetchIds(ids: string[]): Promise<{ stale: boolean; items: GraphNodeMatch[] }> {
    const pages = await Promise.all(
      chunk(ids, GRAPH_FIND_ID_LIMIT).map((batch) =>
        this.lookup.findNodes({
          graphVersion: this.version,
          ids: batch,
          includeFolders: this.includeFolders,
          includeTopics: this.includeTopics,
        }),
      ),
    );
    const items: GraphNodeMatch[] = [];
    for (const page of pages) {
      if (!page || page.stale) return { stale: true, items: [] };
      if (Array.isArray(page.items)) items.push(...page.items);
    }
    return { stale: false, items };
  }

  /**
   * Resolves vault-relative/absolute paths and hub ids (`folder:`, `topic:`)
   * to binary graph indices. Ids stay meaningful across versions, so a stale
   * answer reloads once and retries against the new version.
   */
  async findNodes(ids: string[]): Promise<GraphIndexResult<GraphNodeMatch>> {
    const requested = unique(ids.map((id) => String(id ?? '')).filter(Boolean));
    if (requested.length === 0) return { stale: false, items: [], version: this.version };
    let result = await this.fetchIds(requested);
    if (result.stale) {
      if ((await this.reloadOnce()) === null) return { stale: true, items: [], version: this.version };
      result = await this.fetchIds(requested);
      if (result.stale) return { stale: true, items: [], version: this.version };
    }
    return { stale: false, items: result.items, version: this.version };
  }

  /** Looks ids up and fetches their records, both under one graph version. */
  async resolveIds(ids: string[]): Promise<{
    stale: boolean;
    matches: GraphNodeMatch[];
    records: GraphNodeRecord[];
    version: number;
  }> {
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const found = await this.findNodes(ids);
      if (found.stale) break;
      const page = await this.getNodes(found.items.map((item) => item.index));
      if (!page.stale && page.version === found.version) {
        return { stale: false, matches: found.items, records: page.items, version: page.version };
      }
    }
    return { stale: true, matches: [], records: [], version: this.version };
  }
}
