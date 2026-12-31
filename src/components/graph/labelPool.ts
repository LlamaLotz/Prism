// Label textures of the 3D graph: a fixed amount of GPU memory, given to the
// labels that matter most.

export const LABEL_TEXTURE_BUDGET_BYTES = 64 * 1024 * 1024;

/** GPU memory of an RGBA canvas texture with its mipmaps. */
export const textureBytes = (width: number, height: number) => Math.ceil((width * height * 4 * 4) / 3);

interface RankNode {
  id: string;
  title?: string;
  linksCount?: number;
}

const endpoint = (value: unknown) =>
  String(value && typeof value === 'object' ? (value as RankNode).id : value);

/**
 * Nodes in the order they should get a label: the open note, the hovered node
 * and its neighbours, the focused hub and its members, then the best connected.
 */
export function rankLabelNodes<T extends RankNode>(
  nodes: T[],
  links: Array<{ source: unknown; target: unknown }>,
  options: {
    activeTitle?: string;
    hoveredId?: string | null;
    focus?: { hubId: string; ids: Set<string> } | null;
  } = {},
): T[] {
  const { activeTitle, hoveredId, focus } = options;
  const near = new Set<string>();
  if (hoveredId) {
    for (const link of links) {
      const source = endpoint(link.source);
      const target = endpoint(link.target);
      if (source === hoveredId) near.add(target);
      else if (target === hoveredId) near.add(source);
    }
  }
  const tier = (node: T) => {
    if (activeTitle && node.title?.toLowerCase() === activeTitle) return 0;
    if (node.id === hoveredId) return 1;
    if (near.has(node.id)) return 2;
    if (focus?.hubId === node.id) return 3;
    if (focus?.ids.has(node.id)) return 4;
    return 5;
  };
  return nodes
    .map((node) => ({ node, tier: tier(node) }))
    .sort((a, b) => a.tier - b.tier || (b.node.linksCount ?? 0) - (a.node.linksCount ?? 0))
    .map((entry) => entry.node);
}

export interface LabelRequest {
  key: string;
  bytes: number;
}

export class LabelPool<T> {
  private entries = new Map<string, { value: T; bytes: number }>();
  private queue: LabelRequest[] = [];
  bytes = 0;

  constructor(
    private destroy: (value: T) => void,
    readonly budget = LABEL_TEXTURE_BUDGET_BYTES,
  ) {}

  get(key: string): T | undefined {
    return this.entries.get(key)?.value;
  }

  get pending(): boolean {
    return this.queue.length > 0;
  }

  /**
   * `requests` in priority order. Entries that are no longer among the ones
   * that fit are destroyed now, so the budget is never exceeded.
   */
  plan(requests: LabelRequest[]): void {
    const wanted = new Map<string, LabelRequest>();
    let total = 0;
    for (const request of requests) {
      if (wanted.has(request.key)) continue;
      if (total + request.bytes > this.budget) break;
      total += request.bytes;
      wanted.set(request.key, request);
    }
    for (const [key, entry] of this.entries) {
      if (wanted.has(key)) continue;
      this.destroy(entry.value);
      this.bytes -= entry.bytes;
      this.entries.delete(key);
    }
    this.queue = [...wanted.values()].filter((request) => !this.entries.has(request.key));
  }

  /** Creates queued entries until `more` says this frame is used up. */
  fill(create: (key: string) => T, more: () => boolean): void {
    let next = 0;
    while (next < this.queue.length && (next === 0 || more())) {
      const { key, bytes } = this.queue[next++];
      this.entries.set(key, { value: create(key), bytes });
      this.bytes += bytes;
    }
    this.queue = this.queue.slice(next);
  }

  clear(): void {
    for (const entry of this.entries.values()) this.destroy(entry.value);
    this.entries.clear();
    this.queue = [];
    this.bytes = 0;
  }
}
