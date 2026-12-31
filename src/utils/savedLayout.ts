// Saved 2D graph positions that are spread far wider than a settled layout can
// be are not worth seeding from: an earlier build let one hub push the rest tens
// of thousands of pixels away, and a few ticks cannot pull them back.

type Saved = { x: number; y: number } | undefined;

/** A position that the graph would seed a node with. */
export const usablePosition = (p: Saved): p is { x: number; y: number } =>
  !!p && Number.isFinite(p.x) && Number.isFinite(p.y) && p.x !== 0 && p.y !== 0;

const sorted = (values: number[]) => values.sort((a, b) => a - b);
/** The value below which `share` of them lie; never the largest of two or more. */
const quantile = (values: number[], share: number) => sorted(values)[Math.floor((values.length - 1) * share)];

/**
 * Whether the saved positions of a graph of `nodeCount` nodes are close enough
 * together to use. Three quarters of them have to lie within the limit of their
 * middle, so single nodes dragged far out do not count, and a near cluster does
 * not hide a spread-out rest. A settled layout stays within about 35px times the
 * square root of the node count; the limit is some three times that and more.
 */
export function savedLayoutFits(positions: Saved[], nodeCount: number): boolean {
  const points = positions.filter(usablePosition);
  if (points.length === 0) return true;
  const x = quantile(points.map((p) => p.x), 0.5);
  const y = quantile(points.map((p) => p.y), 0.5);
  const away = quantile(points.map((p) => Math.hypot(p.x - x, p.y - y)), 0.75);
  return away <= 1000 + 100 * Math.sqrt(nodeCount);
}
