// Pure-TS 3D spatial grid ray picker for the Neural View point cloud.
// Positions are interleaved xyz floats (normalized to [-1, 1] by the binary),
// with one optional radius per point (or one shared radius). The picker walks
// the voxel cells crossed by a ray and returns the nearest hit along the ray.

export type NeuralVec3 =
  | { x: number; y: number; z: number }
  | ArrayLike<number>;

export interface NeuralSpatialGrid {
  count: number;
  positions: Float32Array;
  radii: Float32Array;
  /** Cells per axis. */
  dim: number;
  boundsMin: [number, number, number];
  cellSize: number;
  /** Prefix offsets into `nodeIndices`; length dim^3 + 1. */
  cellOffsets: Uint32Array;
  /** Point indices grouped by cell. */
  nodeIndices: Uint32Array;
  maxRadius: number;
}

export interface NeuralPickResult {
  index: number;
  /** Squared distance from the ray origin to the hit along the ray. */
  distanceSq: number;
}

export const DEFAULT_NEURAL_POINT_RADIUS = 0.055;

const clampInt = (value: number, lo: number, hi: number): number =>
  Math.max(lo, Math.min(hi, value));

const readVec = (v: NeuralVec3): [number, number, number] => {
  if (v && typeof (v as { x?: unknown }).x === 'number') {
    const o = v as { x: number; y: number; z: number };
    return [o.x, o.y, o.z];
  }
  const a = v as ArrayLike<number>;
  return [Number(a[0]), Number(a[1]), Number(a[2])];
};

const cellCoord = (
  grid: Pick<NeuralSpatialGrid, 'dim' | 'boundsMin' | 'cellSize'>,
  axis: 0 | 1 | 2,
  value: number,
): number =>
  clampInt(Math.floor((value - grid.boundsMin[axis]) / grid.cellSize), 0, grid.dim - 1);

export function buildNeuralSpatialGrid(
  positions: Float32Array,
  radii?: Float32Array | number,
): NeuralSpatialGrid {
  const count = Math.max(0, Math.floor(positions.length / 3));
  const radiusValues = new Float32Array(count);
  let maxRadius = 0;
  if (radii instanceof Float32Array) {
    for (let i = 0; i < count; i += 1) {
      const r = radii.length > i && Number.isFinite(radii[i]) && radii[i] > 0
        ? radii[i]
        : DEFAULT_NEURAL_POINT_RADIUS;
      radiusValues[i] = r;
      if (r > maxRadius) maxRadius = r;
    }
  } else {
    const uniform =
      typeof radii === 'number' && Number.isFinite(radii) && radii > 0
        ? radii
        : DEFAULT_NEURAL_POINT_RADIUS;
    radiusValues.fill(uniform);
    maxRadius = uniform;
  }
  if (count === 0) {
    return {
      count: 0,
      positions,
      radii: radiusValues,
      dim: 1,
      boundsMin: [0, 0, 0],
      cellSize: 1,
      cellOffsets: new Uint32Array(2),
      nodeIndices: new Uint32Array(0),
      maxRadius: maxRadius || DEFAULT_NEURAL_POINT_RADIUS,
    };
  }

  let minX = Infinity;
  let minY = Infinity;
  let minZ = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  let maxZ = -Infinity;
  for (let i = 0; i < count; i += 1) {
    const x = positions[i * 3];
    const y = positions[i * 3 + 1];
    const z = positions[i * 3 + 2];
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (z < minZ) minZ = z;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
    if (z > maxZ) maxZ = z;
  }
  // Pad the bounds by one radius so any sphere touching a point stays in grid.
  const pad = maxRadius;
  const boundsMin: [number, number, number] = [minX - pad, minY - pad, minZ - pad];
  const extent = Math.max(maxX - minX, maxY - minY, maxZ - minZ) + pad * 2;
  const dim = clampInt(Math.round(Math.cbrt(count) * 2), 4, 32);
  const cellSize = extent > 1e-6 ? extent / dim : Math.max(maxRadius * 2, 1e-3);
  const cellCount = dim * dim * dim;
  const base = { dim, boundsMin, cellSize };

  const counts = new Uint32Array(cellCount);
  const keys = new Uint32Array(count);
  for (let i = 0; i < count; i += 1) {
    const ix = cellCoord(base, 0, positions[i * 3]);
    const iy = cellCoord(base, 1, positions[i * 3 + 1]);
    const iz = cellCoord(base, 2, positions[i * 3 + 2]);
    const cell = (iz * dim + iy) * dim + ix;
    keys[i] = cell;
    counts[cell] += 1;
  }
  const cellOffsets = new Uint32Array(cellCount + 1);
  for (let c = 0; c < cellCount; c += 1) cellOffsets[c + 1] = cellOffsets[c] + counts[c];
  const cursor = new Uint32Array(cellCount);
  for (let c = 0; c < cellCount; c += 1) cursor[c] = cellOffsets[c];
  const nodeIndices = new Uint32Array(count);
  for (let i = 0; i < count; i += 1) {
    const cell = keys[i];
    nodeIndices[cursor[cell]] = i;
    cursor[cell] += 1;
  }
  return {
    count,
    positions,
    radii: radiusValues,
    dim,
    boundsMin,
    cellSize,
    cellOffsets,
    nodeIndices,
    maxRadius,
  };
}

// Per-grid visit stamps for the cell neighborhood, kept off the public grid.
const stamps = new WeakMap<NeuralSpatialGrid, { visited: Uint32Array; id: number }>();

export function pickNeuralPoint(
  grid: NeuralSpatialGrid,
  rayOrigin: NeuralVec3,
  rayDir: NeuralVec3,
  maxDistance = Infinity,
  accept?: (index: number) => boolean,
): NeuralPickResult | null {
  if (!grid || grid.count === 0) return null;
  const [ox, oy, oz] = readVec(rayOrigin);
  let [dx, dy, dz] = readVec(rayDir);
  if (![ox, oy, oz, dx, dy, dz].every(Number.isFinite)) return null;
  const len = Math.hypot(dx, dy, dz);
  if (len < 1e-12) return null;
  dx /= len;
  dy /= len;
  dz /= len;
  const limit = Number.isFinite(maxDistance) && maxDistance >= 0 ? maxDistance : Infinity;

  const minX = grid.boundsMin[0];
  const minY = grid.boundsMin[1];
  const minZ = grid.boundsMin[2];
  const span = grid.dim * grid.cellSize;
  const maxX = minX + span;
  const maxY = minY + span;
  const maxZ = minZ + span;

  // Slab test against the grid bounds.
  let tmin = 0;
  let tmax = limit;
  const slab = (o: number, d: number, lo: number, hi: number): boolean => {
    if (Math.abs(d) < 1e-12) return o >= lo && o <= hi;
    let t1 = (lo - o) / d;
    let t2 = (hi - o) / d;
    if (t1 > t2) {
      const tmp = t1;
      t1 = t2;
      t2 = tmp;
    }
    if (t1 > tmin) tmin = t1;
    if (t2 < tmax) tmax = t2;
    return tmin <= tmax;
  };
  if (!slab(ox, dx, minX, maxX)) return null;
  if (!slab(oy, dy, minY, maxY)) return null;
  if (!slab(oz, dz, minZ, maxZ)) return null;
  if (tmax < 0 || tmin > tmax) return null;
  if (tmin < 0) tmin = 0;

  const sx = ox + dx * tmin;
  const sy = oy + dy * tmin;
  const sz = oz + dz * tmin;
  let cx = cellCoord(grid, 0, sx);
  let cy = cellCoord(grid, 1, sy);
  let cz = cellCoord(grid, 2, sz);

  const stepX = dx > 0 ? 1 : dx < 0 ? -1 : 0;
  const stepY = dy > 0 ? 1 : dy < 0 ? -1 : 0;
  const stepZ = dz > 0 ? 1 : dz < 0 ? -1 : 0;
  const tDeltaX = stepX !== 0 ? Math.abs(grid.cellSize / dx) : Infinity;
  const tDeltaY = stepY !== 0 ? Math.abs(grid.cellSize / dy) : Infinity;
  const tDeltaZ = stepZ !== 0 ? Math.abs(grid.cellSize / dz) : Infinity;
  const nextBoundary = (axis: 0 | 1 | 2, c: number, step: number) =>
    grid.boundsMin[axis] + (step > 0 ? c + 1 : c) * grid.cellSize;
  let tMaxX = stepX !== 0 ? (nextBoundary(0, cx, stepX) - sx) / dx : Infinity;
  let tMaxY = stepY !== 0 ? (nextBoundary(1, cy, stepY) - sy) / dy : Infinity;
  let tMaxZ = stepZ !== 0 ? (nextBoundary(2, cz, stepZ) - sz) / dz : Infinity;
  const tmaxLocal = tmax - tmin;

  const dim = grid.dim;
  let stamp = stamps.get(grid);
  if (!stamp || stamp.visited.length !== dim * dim * dim) {
    stamp = { visited: new Uint32Array(dim * dim * dim), id: 0 };
    stamps.set(grid, stamp);
  }
  stamp.id = (stamp.id + 1) >>> 0;
  if (stamp.id === 0) {
    stamp.visited.fill(0);
    stamp.id = 1;
  }
  const stampId = stamp.id;
  const visited = stamp.visited;

  // Points whose centers sit in a neighboring cell can still be hit by a
  // radius that crosses the cell boundary, so inspect the adjacent cells too.
  const neighbor = clampInt(Math.ceil(grid.maxRadius / grid.cellSize), 1, 2);

  const positions = grid.positions;
  const radii = grid.radii;
  let bestIndex = -1;
  let bestAlongSq = Infinity;
  let bestPerpSq = Infinity;

  const testPoint = (index: number) => {
    if (accept && !accept(index)) return;
    const ix = index * 3;
    const px = positions[ix];
    const py = positions[ix + 1];
    const pz = positions[ix + 2];
    const r = radii[index];
    // Parameter of the point projected onto the (unit) ray.
    const t = (px - ox) * dx + (py - oy) * dy + (pz - oz) * dz;
    // The sphere is entirely behind the ray origin.
    if (t + r < 0) return;
    // Squared distance from the point to the infinite ray line.
    const ex = px - (ox + dx * t);
    const ey = py - (oy + dy * t);
    const ez = pz - (oz + dz * t);
    const perpSq = ex * ex + ey * ey + ez * ez;
    if (perpSq > r * r) return;
    const half = Math.sqrt(r * r - perpSq);
    const hit = Math.max(0, t - half);
    if (hit > limit) return;
    const alongSq = hit * hit;
    if (alongSq < bestAlongSq - 1e-12 || (Math.abs(alongSq - bestAlongSq) <= 1e-12 && perpSq < bestPerpSq)) {
      bestAlongSq = alongSq;
      bestPerpSq = perpSq;
      bestIndex = index;
    }
  };

  const visitCell = (x: number, y: number, z: number) => {
    if (x < 0 || y < 0 || z < 0 || x >= dim || y >= dim || z >= dim) return;
    const cell = (z * dim + y) * dim + x;
    if (visited[cell] === stampId) return;
    visited[cell] = stampId;
    const start = grid.cellOffsets[cell];
    const end = grid.cellOffsets[cell + 1];
    for (let i = start; i < end; i += 1) testPoint(grid.nodeIndices[i]);
  };

  const visitNeighborhood = (x: number, y: number, z: number) => {
    for (let oz2 = -neighbor; oz2 <= neighbor; oz2 += 1) {
      for (let oy2 = -neighbor; oy2 <= neighbor; oy2 += 1) {
        for (let ox2 = -neighbor; ox2 <= neighbor; ox2 += 1) {
          visitCell(x + ox2, y + oy2, z + oz2);
        }
      }
    }
  };

  // 3D DDA along the ray through the voxel grid.
  let guard = dim * 4 + 16;
  while (guard > 0) {
    guard -= 1;
    visitNeighborhood(cx, cy, cz);
    const nextT = Math.min(tMaxX, tMaxY, tMaxZ);
    if (!(nextT <= tmaxLocal)) break;
    if (tMaxX <= tMaxY && tMaxX <= tMaxZ) {
      cx += stepX;
      tMaxX += tDeltaX;
      if (cx < 0 || cx >= dim) break;
    } else if (tMaxY <= tMaxZ) {
      cy += stepY;
      tMaxY += tDeltaY;
      if (cy < 0 || cy >= dim) break;
    } else {
      cz += stepZ;
      tMaxZ += tDeltaZ;
      if (cz < 0 || cz >= dim) break;
    }
  }

  return bestIndex >= 0 ? { index: bestIndex, distanceSq: bestAlongSq } : null;
}
