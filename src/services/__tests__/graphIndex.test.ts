// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it, vi } from 'vitest';
import {
  GRAPH_FIND_ID_LIMIT,
  GRAPH_NODE_INDEX_LIMIT,
  GraphIndexResolver,
} from '../graphIndex';

const record = (index: number, overrides: Record<string, unknown> = {}) => ({
  index,
  id: `Folder/Note ${index}.md`,
  path: `C:/Vault/Folder/Note ${index}.md`,
  title: `Note ${index}`,
  kind: 'note',
  exists: true,
  linksCount: index,
  ...overrides,
});

describe('GraphIndexResolver versioned lookups', () => {
  it('returns cached records without repeated get_graph_nodes calls', async () => {
    const getNodes = vi.fn(async ({ indices }) => ({
      stale: false,
      items: indices.map((index: number) => record(index)),
    }));
    const resolver = new GraphIndexResolver({
      version: 7,
      includeFolders: true,
      includeTopics: false,
      lookup: {
        getNodes,
        findNodes: vi.fn(async () => ({ stale: false, items: [] })),
      },
    });
    const first = await resolver.getNodes([2, 1]);
    expect(first).toMatchObject({ stale: false, version: 7 });
    expect(first.items.map((item: any) => item.index)).toEqual([2, 1]);
    expect(getNodes).toHaveBeenCalledWith({
      graphVersion: 7,
      indices: [2, 1],
      includeFolders: true,
      includeTopics: false,
    });

    const second = await resolver.resolveRecord(1);
    expect(second?.index).toBe(1);
    expect(getNodes).toHaveBeenCalledTimes(1);
  });

  it('chunks indices at the contract limit and ids at the find limit', async () => {
    const getNodes = vi.fn(async ({ indices }) => ({
      stale: false,
      items: indices.map((index: number) => record(index)),
    }));
    const findNodes = vi.fn(async ({ ids }) => ({
      stale: false,
      items: ids.map((id: string, i: number) => ({ id, index: i })),
    }));
    const resolver = new GraphIndexResolver({
      version: 2,
      includeFolders: false,
      includeTopics: true,
      lookup: { getNodes, findNodes },
    });

    const indices = Array.from({ length: GRAPH_NODE_INDEX_LIMIT * 2 + 5 }, (_, i) => i);
    const nodes = await resolver.getNodes(indices);
    expect(getNodes).toHaveBeenCalledTimes(3);
    expect(nodes.items).toHaveLength(indices.length);
    expect(getNodes.mock.calls[0][0].indices).toHaveLength(GRAPH_NODE_INDEX_LIMIT);
    expect(getNodes.mock.calls[1][0].indices).toHaveLength(GRAPH_NODE_INDEX_LIMIT);
    expect(getNodes.mock.calls[2][0].indices).toHaveLength(5);

    const ids = Array.from({ length: GRAPH_FIND_ID_LIMIT + 3 }, (_, i) => `Folder/N${i}.md`);
    const matches = await resolver.findNodes(ids);
    expect(findNodes).toHaveBeenCalledTimes(2);
    expect(matches.items).toHaveLength(ids.length);
  });

  it('reloads once on stale: true and never replays an index against the new version', async () => {
    const getNodes = vi.fn(async () => ({ stale: true, items: [] }));
    const onStale = vi.fn(async () => 11);
    const resolver = new GraphIndexResolver({
      version: 10,
      includeFolders: true,
      includeTopics: false,
      lookup: { getNodes, findNodes: vi.fn(async () => ({ stale: false, items: [] })) },
      onStale,
    });
    await expect(resolver.getNodes([4])).resolves.toEqual({ stale: true, items: [], version: 11 });
    expect(onStale).toHaveBeenCalledTimes(1);
    expect(getNodes.mock.calls.map((call: any[]) => call[0].graphVersion)).toEqual([10]);
  });

  it('coalesces concurrent stale reloads into a single reload', async () => {
    let resolveReload: (value: number) => void = () => {};
    const onStale = vi.fn(() => new Promise<number>((resolve) => { resolveReload = resolve; }));
    const resolver = new GraphIndexResolver({
      version: 1,
      includeFolders: true,
      includeTopics: false,
      lookup: {
        getNodes: vi.fn(async () => ({ stale: true, items: [] })),
        findNodes: vi.fn(async () => ({ stale: false, items: [] })),
      },
      onStale,
    });
    const pending = Promise.all([resolver.getNodes([1]), resolver.getNodes([2])]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    resolveReload(2);
    const [a, b] = await pending;
    expect(onStale).toHaveBeenCalledTimes(1);
    expect([a.stale, b.stale]).toEqual([true, true]);
  });

  it('resolveIds looks the ids up again when the records go stale in between', async () => {
    const findNodes = vi.fn(async ({ graphVersion }: any) => ({
      stale: false,
      items: [{ id: 'A.md', index: graphVersion === 1 ? 3 : 8 }],
    }));
    const getNodes = vi.fn(async ({ graphVersion, indices }: any) =>
      graphVersion === 1
        ? { stale: true, items: [] }
        : { stale: false, items: indices.map((index: number) => record(index)) },
    );
    const resolver = new GraphIndexResolver({
      version: 1,
      includeFolders: true,
      includeTopics: false,
      lookup: { getNodes, findNodes },
      onStale: vi.fn(async () => 2),
    });
    const result = await resolver.resolveIds(['A.md']);
    expect(result.stale).toBe(false);
    expect(result.version).toBe(2);
    expect(result.records.map((item: any) => item.index)).toEqual([8]);
  });

  it('findNodes resolves ids with graph version and retries stale searches', async () => {
    let version = 4;
    const findNodes = vi.fn(async ({ graphVersion, ids }) => {
      if (graphVersion === 4) return { stale: true, items: [] };
      return { stale: false, items: ids.map((id: string) => ({ id, index: 9 })) };
    });
    const resolver = new GraphIndexResolver({
      version: 4,
      includeFolders: true,
      includeTopics: true,
      lookup: {
        getNodes: vi.fn(async () => ({ stale: false, items: [] })),
        findNodes,
      },
      onStale: vi.fn(async () => {
        version = 12;
        return version;
      }),
    });
    const result = await resolver.findNodes(['Folder/Intro.md', 'topic:biology']);
    expect(result.stale).toBe(false);
    expect(result.version).toBe(12);
    expect(result.items).toHaveLength(2);
    expect(findNodes.mock.calls.map((call: any[]) => call[0].graphVersion)).toEqual([4, 12]);
  });
});
