// Label textures of the 3D graph: a fixed amount of GPU memory. Labels get
// smaller before any of them is left out.

export const LABEL_TEXTURE_BUDGET_BYTES = 128 * 1024 * 1024;

/** Smallest canvas pixels per label unit: a label is still 77px tall. */
export const LABEL_SCALE_FLOOR = 0.29;

/** Room kept for the full-quality labels: open note, hovered node, focused hub. */
const SHARP_LABELS = 3;

/** GPU memory of an RGBA canvas texture with its mipmaps. */
export const textureBytes = (width: number, height: number) => Math.ceil((width * height * 4 * 4) / 3);

/** The scales tried in turn: quality, the renderer's 1.5 cap, then steps down. */
export function labelScales(quality: number): number[] {
  const scales = [quality];
  for (let scale = Math.min(quality, 1.5); scale > LABEL_SCALE_FLOOR; scale *= 0.8) {
    if (scale < quality) scales.push(scale);
  }
  if (quality > LABEL_SCALE_FLOOR) scales.push(LABEL_SCALE_FLOOR);
  return scales;
}

/**
 * The largest scale at which every title's texture fits the budget. Only when
 * none does are titles left out, from the end of the list.
 */
export function chooseLabels(
  ranked: string[],
  bytesOf: (title: string, scale: number) => number,
  quality: number,
  budget = LABEL_TEXTURE_BUDGET_BYTES,
): { scale: number; titles: string[] } {
  const titles = [...new Set(ranked)];
  const total = (scale: number) => titles.reduce((sum, title) => sum + bytesOf(title, scale), 0);
  if (total(quality) <= budget) return { scale: quality, titles };
  const room = budget - SHARP_LABELS * titles.reduce((max, title) => Math.max(max, bytesOf(title, quality)), 0);
  const scales = labelScales(quality);
  for (const scale of scales.slice(1)) {
    if (total(scale) <= room) return { scale, titles };
  }
  const scale = scales[scales.length - 1];
  let used = 0;
  return { scale, titles: titles.filter((title) => (used += bytesOf(title, scale)) <= room) };
}

interface RankNode {
  id: string;
  linksCount?: number;
}

/**
 * Which labels matter when not all fit: the pinned hub and its members, then
 * the best connected. Hovering changes nothing here (see the sharp labels).
 */
export function rankLabelNodes<T extends RankNode>(
  nodes: T[],
  focus?: { hubId: string; ids: Set<string> } | null,
): T[] {
  const tier = (node: T) => (focus?.hubId === node.id ? 0 : focus?.ids.has(node.id) ? 1 : 2);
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
