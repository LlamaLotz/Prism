/**
 * Pure, deterministic, single-pass 3D layout builders and temporal helpers for
 * the Neural View point cloud. All coordinate buffers are flat Float32Arrays
 * bounded inside roughly [-2.2, 2.2]^3 with zero per-node object allocations so
 * 10k+ notes stay instant.
 */
import { clampInsideBrainShell, corticalEnvelopePoint } from './brainGeometry';

export type NeuralLayoutMode = 'galaxy' | 'brain' | 'clusters' | 'lifelines';
export type ClusterGroupBy = 'folder' | 'topic';

export const NEURAL_LAYOUT_MODES: readonly NeuralLayoutMode[] = [
  'galaxy',
  'brain',
  'clusters',
  'lifelines',
] as const;

export const NEURAL_POSITION_SCALE = 2.2;
export const NEURAL_BLOCK_DELTA_SCALE = 0.5;
export const NEURAL_BRAIN_SCALE = 1.65;
export const NEURAL_WORLD_BOUND = 2.2;

const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));
const BRAIN_FISSURE_CLEARANCE = 0.055;
const MONTH_NAMES = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
] as const;

export interface NeuralLayoutInput {
  noteCount: number;
  noteXYZ: Float32Array;
  noteFolderIdx: Uint32Array;
  noteTimestampSec: Uint32Array;
  folderCount: number;
  /** Optional per-note topic index when `clusterGroupBy === 'topic'`. */
  noteTopicIdx?: Uint32Array;
  topicCount?: number;
}

export interface MonthlyActivityBin {
  /** Sortable UTC month key (`YYYY-MM`). */
  key: string;
  /** Human label (`Jan 2024`). */
  label: string;
  /** Inclusive UTC start timestamp in seconds. */
  startSec: number;
  /** Exclusive UTC end timestamp in seconds. */
  endSec: number;
  /** Number of notes whose timestamp falls inside this month. */
  count: number;
}

export interface NeuralTimeBounds {
  minSec: number;
  maxSec: number;
  spanSec: number;
  validCount: number;
}

const clamp = (value: number, lo: number, hi: number): number =>
  value < lo ? lo : value > hi ? hi : value;

const finiteOrZero = (value: number): number => (Number.isFinite(value) ? value : 0);

/**
 * Scales raw normalized UMAP coordinates (`[-1, 1]`) into world space.
 */
export function buildGalaxyLayout(noteXYZ: Float32Array, noteCount: number): Float32Array {
  const count = Math.max(0, noteCount | 0);
  const out = new Float32Array(count * 3);
  const maxLen = Math.min(noteXYZ.length, count * 3);
  for (let i = 0; i < maxLen; i += 1) {
    const v = noteXYZ[i];
    out[i] = Number.isFinite(v)
      ? clamp(v * NEURAL_POSITION_SCALE, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND)
      : 0;
  }
  return out;
}

/**
 * Maps folders proportionally across left/right cortical hemispheres using
 * `corticalEnvelopePoint` and `clampInsideBrainShell`, preserving each note's
 * local UMAP semantic offset inside its folder's cortical parcel.
 */
export function buildBrainLayout(input: NeuralLayoutInput): Float32Array {
  const count = Math.max(0, input.noteCount | 0);
  const out = new Float32Array(count * 3);
  if (count === 0) return out;

  const { noteXYZ, noteFolderIdx } = input;
  const folderCount = Math.max(1, input.folderCount | 0);

  // Count notes per folder and accumulate per-folder UMAP centroid.
  const folderCounts = new Uint32Array(folderCount);
  const folderSumX = new Float32Array(folderCount);
  const folderSumY = new Float32Array(folderCount);
  const folderSumZ = new Float32Array(folderCount);
  for (let i = 0; i < count; i += 1) {
    const rawF = noteFolderIdx[i] ?? 0;
    const f = rawF < folderCount ? rawF : rawF % folderCount;
    folderCounts[f] += 1;
    const i3 = i * 3;
    folderSumX[f] += finiteOrZero(noteXYZ[i3]);
    folderSumY[f] += finiteOrZero(noteXYZ[i3 + 1]);
    folderSumZ[f] += finiteOrZero(noteXYZ[i3 + 2]);
  }

  // Sort folder indices by descending count (tie-break by index) for balanced
  // proportional hemisphere assignment.
  const order = new Uint32Array(folderCount);
  for (let f = 0; f < folderCount; f += 1) order[f] = f;
  order.sort((a, b) => {
    const diff = folderCounts[b] - folderCounts[a];
    return diff !== 0 ? diff : a - b;
  });

  const folderHemi = new Uint8Array(folderCount); // 0 = left, 1 = right
  const folderSlot = new Uint32Array(folderCount);
  let leftNotes = 0;
  let rightNotes = 0;
  let leftFolders = 0;
  let rightFolders = 0;

  for (let k = 0; k < folderCount; k += 1) {
    const f = order[k];
    const size = folderCounts[f];
    if (size === 0) continue;
    const goRight = rightNotes < leftNotes || (rightNotes === leftNotes && (k & 1) === 1);
    if (goRight) {
      folderHemi[f] = 1;
      folderSlot[f] = rightFolders;
      rightFolders += 1;
      rightNotes += size;
    } else {
      folderHemi[f] = 0;
      folderSlot[f] = leftFolders;
      leftFolders += 1;
      leftNotes += size;
    }
  }

  // Place each folder parcel center inside its assigned cortical hemisphere
  // using a Fibonacci lattice mapped through `corticalEnvelopePoint`.
  const parcelX = new Float32Array(folderCount);
  const parcelY = new Float32Array(folderCount);
  const parcelZ = new Float32Array(folderCount);
  const folderMeanX = new Float32Array(folderCount);
  const folderMeanY = new Float32Array(folderCount);
  const folderMeanZ = new Float32Array(folderCount);

  for (let f = 0; f < folderCount; f += 1) {
    const size = folderCounts[f];
    if (size === 0) continue;
    folderMeanX[f] = folderSumX[f] / size;
    folderMeanY[f] = folderSumY[f] / size;
    folderMeanZ[f] = folderSumZ[f] / size;

    const hemi = folderHemi[f];
    const slot = folderSlot[f];
    const sideTotal = Math.max(1, hemi === 1 ? rightFolders : leftFolders);
    const sx = hemi === 1 ? 1 : -1;

    let ux: number;
    let uy: number;
    let uz: number;
    if (sideTotal === 1) {
      ux = sx * 0.72;
      uy = 0.12;
      uz = 0.18;
    } else {
      const frac = (slot + 0.5) / sideTotal;
      uy = clamp(1 - frac * 2, -0.78, 0.78);
      const ring = Math.sqrt(Math.max(0.04, 1 - uy * uy));
      // Keep theta on the lateral half-circle (-pi/2 .. pi/2) so each side
      // stays cleanly in its hemisphere and away from the poles.
      const theta = ((slot * GOLDEN_ANGLE) % Math.PI) - Math.PI * 0.5;
      ux = sx * Math.max(0.28, Math.cos(theta) * ring);
      uz = Math.sin(theta) * ring * 0.92;
    }
    const len = Math.hypot(ux, uy, uz) || 1;
    const [ex, ey, ez] = corticalEnvelopePoint(ux / len, uy / len, uz / len);
    // Pull parcel center inward so local semantic offsets have room to breathe.
    const [cx, cy, cz] = clampInsideBrainShell(
      ex * 0.62,
      ey * 0.62,
      ez * 0.62,
      hemi,
      BRAIN_FISSURE_CLEARANCE,
      0.88,
    );
    parcelX[f] = cx;
    parcelY[f] = cy;
    parcelZ[f] = cz;
  }

  const localScale = folderCount <= 2 ? 0.38 : clamp(0.42 / Math.pow(folderCount, 0.2), 0.16, 0.34);

  for (let i = 0; i < count; i += 1) {
    const rawF = noteFolderIdx[i] ?? 0;
    const f = rawF < folderCount ? rawF : rawF % folderCount;
    const hemi = folderHemi[f];
    const i3 = i * 3;
    const ox = (finiteOrZero(noteXYZ[i3]) - folderMeanX[f]) * localScale;
    const oy = (finiteOrZero(noteXYZ[i3 + 1]) - folderMeanY[f]) * localScale;
    const oz = (finiteOrZero(noteXYZ[i3 + 2]) - folderMeanZ[f]) * localScale;

    const [bx, by, bz] = clampInsideBrainShell(
      parcelX[f] + ox,
      parcelY[f] + oy,
      parcelZ[f] + oz,
      hemi,
      BRAIN_FISSURE_CLEARANCE,
      0.95,
    );
    out[i3] = clamp(bx * NEURAL_BRAIN_SCALE, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
    out[i3 + 1] = clamp(by * NEURAL_BRAIN_SCALE, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
    out[i3 + 2] = clamp(bz * NEURAL_BRAIN_SCALE, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
  }

  return out;
}

/**
 * Arranges distinct folder spheres (or topic spheres when `clusterGroupBy === 'topic'`
 * and topic membership is provided) on a 3D Fibonacci distribution, packing each
 * group's notes inside its sphere using their local UMAP offset.
 */
export function buildClustersLayout(
  input: NeuralLayoutInput,
  clusterGroupBy: ClusterGroupBy = 'folder',
): Float32Array {
  const count = Math.max(0, input.noteCount | 0);
  const out = new Float32Array(count * 3);
  if (count === 0) return out;

  const { noteXYZ, noteFolderIdx, noteTopicIdx } = input;
  const useTopics =
    clusterGroupBy === 'topic' &&
    noteTopicIdx !== undefined &&
    noteTopicIdx.length >= count &&
    (input.topicCount ?? 0) > 0;

  const groupIds = useTopics ? noteTopicIdx : noteFolderIdx;
  const groupCapacity = Math.max(
    1,
    ((useTopics ? input.topicCount : input.folderCount) ?? 1) | 0,
  );

  // Count members and find non-empty groups so empty folders don't leave holes.
  const groupCounts = new Uint32Array(groupCapacity);
  const groupSumX = new Float32Array(groupCapacity);
  const groupSumY = new Float32Array(groupCapacity);
  const groupSumZ = new Float32Array(groupCapacity);
  for (let i = 0; i < count; i += 1) {
    const rawG = groupIds[i] ?? 0;
    const g = rawG < groupCapacity ? rawG : rawG % groupCapacity;
    groupCounts[g] += 1;
    const i3 = i * 3;
    groupSumX[g] += finiteOrZero(noteXYZ[i3]);
    groupSumY[g] += finiteOrZero(noteXYZ[i3 + 1]);
    groupSumZ[g] += finiteOrZero(noteXYZ[i3 + 2]);
  }

  let activeGroups = 0;
  for (let g = 0; g < groupCapacity; g += 1) {
    if (groupCounts[g] > 0) activeGroups += 1;
  }
  activeGroups = Math.max(1, activeGroups);

  // Place active groups evenly on a 3D Fibonacci sphere.
  const centerX = new Float32Array(groupCapacity);
  const centerY = new Float32Array(groupCapacity);
  const centerZ = new Float32Array(groupCapacity);
  const radius = new Float32Array(groupCapacity);
  const meanX = new Float32Array(groupCapacity);
  const meanY = new Float32Array(groupCapacity);
  const meanZ = new Float32Array(groupCapacity);

  const shellRadius =
    activeGroups === 1
      ? 0
      : activeGroups === 2
        ? 1.05
        : clamp(0.88 + Math.sqrt(activeGroups) * 0.14, 1.15, 1.55);

  const baseMaxSphere =
    activeGroups === 1
      ? 1.45
      : activeGroups === 2
        ? 0.72
        : clamp(1.35 / Math.sqrt(activeGroups), 0.18, 0.58);

  let slot = 0;
  for (let g = 0; g < groupCapacity; g += 1) {
    const size = groupCounts[g];
    if (size === 0) continue;
    meanX[g] = groupSumX[g] / size;
    meanY[g] = groupSumY[g] / size;
    meanZ[g] = groupSumZ[g] / size;

    if (activeGroups === 1) {
      centerX[g] = 0;
      centerY[g] = 0;
      centerZ[g] = 0;
    } else if (activeGroups === 2) {
      centerX[g] = slot === 0 ? -shellRadius : shellRadius;
      centerY[g] = 0;
      centerZ[g] = 0;
    } else {
      const uy = 1 - ((slot + 0.5) * 2) / activeGroups;
      const ring = Math.sqrt(Math.max(0, 1 - uy * uy));
      const theta = slot * GOLDEN_ANGLE;
      centerX[g] = Math.cos(theta) * ring * shellRadius;
      centerY[g] = uy * shellRadius;
      centerZ[g] = Math.sin(theta) * ring * shellRadius;
    }

    const shareScale = clamp(Math.pow(size / Math.max(1, count / activeGroups), 0.25), 0.65, 1.25);
    radius[g] = clamp(baseMaxSphere * shareScale, 0.14, activeGroups === 1 ? 1.65 : 0.78);
    slot += 1;
  }

  // First compute max raw radial deviation per group so notes cleanly fill the
  // sphere without spilling outside or collapsing to a single dot.
  const maxDev = new Float32Array(groupCapacity);
  for (let i = 0; i < count; i += 1) {
    const rawG = groupIds[i] ?? 0;
    const g = rawG < groupCapacity ? rawG : rawG % groupCapacity;
    const i3 = i * 3;
    const d = Math.hypot(
      finiteOrZero(noteXYZ[i3]) - meanX[g],
      finiteOrZero(noteXYZ[i3 + 1]) - meanY[g],
      finiteOrZero(noteXYZ[i3 + 2]) - meanZ[g],
    );
    if (d > maxDev[g]) maxDev[g] = d;
  }

  for (let i = 0; i < count; i += 1) {
    const rawG = groupIds[i] ?? 0;
    const g = rawG < groupCapacity ? rawG : rawG % groupCapacity;
    const i3 = i * 3;
    const r = radius[g];
    const dev = maxDev[g];
    const dx = finiteOrZero(noteXYZ[i3]) - meanX[g];
    const dy = finiteOrZero(noteXYZ[i3 + 1]) - meanY[g];
    const dz = finiteOrZero(noteXYZ[i3 + 2]) - meanZ[g];
    let ox = 0;
    let oy = 0;
    let oz = 0;
    if (dev > 1e-6) {
      const scale = r / dev;
      ox = dx * scale;
      oy = dy * scale;
      oz = dz * scale;
    }
    const dist = Math.hypot(ox, oy, oz);
    if (dist > r && dist > 1e-6) {
      const k = r / dist;
      ox *= k;
      oy *= k;
      oz *= k;
    }
    out[i3] = clamp(centerX[g] + ox, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
    out[i3 + 1] = clamp(centerY[g] + oy, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
    out[i3 + 2] = clamp(centerZ[g] + oz, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
  }

  return out;
}

/**
 * Chronological 3D calendar/lifeline stream ordered by `noteTimestampSec` along
 * the X axis, grouped into `YYYY-MM` lanes with semantic cross-sectional offsets
 * from UMAP.
 */
export function buildLifelinesLayout(input: NeuralLayoutInput): Float32Array {
  const count = Math.max(0, input.noteCount | 0);
  const out = new Float32Array(count * 3);
  if (count === 0) return out;

  const { noteXYZ, noteTimestampSec } = input;
  const bounds = computeNeuralTimeBounds(noteTimestampSec);

  // Build compact month key per note (YYYY * 12 + monthIndex) using UTC so
  // band placement is deterministic across timezones.
  const monthCode = new Int32Array(count);
  const uniqueMonths = new Set<number>();
  for (let i = 0; i < count; i += 1) {
    const ts = noteTimestampSec[i] ?? 0;
    if (!Number.isFinite(ts) || ts <= 0) {
      monthCode[i] = -1;
      continue;
    }
    const d = new Date(ts * 1000);
    const code = d.getUTCFullYear() * 12 + d.getUTCMonth();
    monthCode[i] = code;
    uniqueMonths.add(code);
  }

  const sortedCodes = Array.from(uniqueMonths).sort((a, b) => a - b);
  const codeToBand = new Map<number, number>();
  for (let b = 0; b < sortedCodes.length; b += 1) {
    codeToBand.set(sortedCodes[b], b);
  }
  const bandCount = Math.max(1, sortedCodes.length);

  for (let i = 0; i < count; i += 1) {
    const i3 = i * 3;
    const ts = noteTimestampSec[i] ?? 0;
    const validTs = Number.isFinite(ts) && ts > 0;
    let x = 0;
    if (bounds.spanSec > 0 && validTs) {
      x = ((ts - bounds.minSec) / bounds.spanSec) * 3.9 - 1.95;
    } else if (!validTs) {
      x = -2.05;
    }

    const uy = finiteOrZero(noteXYZ[i3 + 1]);
    const uz = finiteOrZero(noteXYZ[i3 + 2]);
    const band = validTs ? (codeToBand.get(monthCode[i]) ?? 0) : 0;
    // Gentle monthly vertical lane stagger combined with UMAP cross-section.
    const bandOffset =
      bandCount > 1 ? ((band / (bandCount - 1)) - 0.5) * Math.min(1.5, bandCount * 0.16) : 0;
    const y = bandOffset + uy * 0.52;
    const z = (((band & 1) === 0 ? -1 : 1) * (bandCount > 1 ? 0.16 : 0)) + uz * 0.95;

    out[i3] = clamp(x, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
    out[i3 + 1] = clamp(y, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
    out[i3 + 2] = clamp(z, -NEURAL_WORLD_BOUND, NEURAL_WORLD_BOUND);
  }

  return out;
}

/**
 * Dispatcher for all 4 Neural View morphing layouts.
 */
export function buildNeuralLayout(
  mode: NeuralLayoutMode,
  input: NeuralLayoutInput,
  clusterGroupBy: ClusterGroupBy = 'folder',
): Float32Array {
  switch (mode) {
    case 'brain':
      return buildBrainLayout(input);
    case 'clusters':
      return buildClustersLayout(input, clusterGroupBy);
    case 'lifelines':
      return buildLifelinesLayout(input);
    case 'galaxy':
    default:
      return buildGalaxyLayout(input.noteXYZ, input.noteCount);
  }
}

/**
 * Computes min/max/span timestamp bounds (in seconds) across valid (> 0) notes.
 */
export function computeNeuralTimeBounds(noteTimestampSec: Uint32Array): NeuralTimeBounds {
  let minSec = Infinity;
  let maxSec = -Infinity;
  let validCount = 0;
  for (let i = 0; i < noteTimestampSec.length; i += 1) {
    const ts = noteTimestampSec[i];
    if (!Number.isFinite(ts) || ts <= 0) continue;
    if (ts < minSec) minSec = ts;
    if (ts > maxSec) maxSec = ts;
    validCount += 1;
  }
  if (validCount === 0) {
    return { minSec: 0, maxSec: 0, spanSec: 0, validCount: 0 };
  }
  return {
    minSec,
    maxSec,
    spanSec: Math.max(0, maxSec - minSec),
    validCount,
  };
}

/**
 * Computes block satellite world positions from parent note world coordinates
 * and local semantic deltas.
 */
export function buildBlockWorldPositions(
  noteWorld: Float32Array,
  blockParentIdx: Uint32Array,
  blockDeltaXYZ: Float32Array,
  blockSource: Uint32Array,
  out?: Float32Array,
): Float32Array {
  const blockCount = blockSource.length;
  const target = out && out.length === blockCount * 3 ? out : new Float32Array(blockCount * 3);
  for (let j = 0; j < blockCount; j += 1) {
    const b = blockSource[j];
    const parent = blockParentIdx[b];
    const p3 = parent * 3;
    const b3 = b * 3;
    const j3 = j * 3;
    target[j3] = noteWorld[p3] + finiteOrZero(blockDeltaXYZ[b3]) * NEURAL_BLOCK_DELTA_SCALE;
    target[j3 + 1] = noteWorld[p3 + 1] + finiteOrZero(blockDeltaXYZ[b3 + 1]) * NEURAL_BLOCK_DELTA_SCALE;
    target[j3 + 2] = noteWorld[p3 + 2] + finiteOrZero(blockDeltaXYZ[b3 + 2]) * NEURAL_BLOCK_DELTA_SCALE;
  }
  return target;
}

/**
 * Aggregates note timestamps into sorted UTC `YYYY-MM` monthly activity bins.
 */
export function buildMonthlyActivityBins(noteTimestampSec: Uint32Array): MonthlyActivityBin[] {
  const counts = new Map<number, { year: number; month: number; count: number }>();
  for (let i = 0; i < noteTimestampSec.length; i += 1) {
    const ts = noteTimestampSec[i];
    if (!Number.isFinite(ts) || ts <= 0) continue;
    const d = new Date(ts * 1000);
    const year = d.getUTCFullYear();
    const month = d.getUTCMonth();
    const code = year * 12 + month;
    const existing = counts.get(code);
    if (existing) existing.count += 1;
    else counts.set(code, { year, month, count: 1 });
  }
  const sortedCodes = Array.from(counts.keys()).sort((a, b) => a - b);
  return sortedCodes.map((code) => {
    const { year, month, count } = counts.get(code)!;
    const key = `${year}-${String(month + 1).padStart(2, '0')}`;
    const label = `${MONTH_NAMES[month]} ${year}`;
    const startSec = Math.floor(Date.UTC(year, month, 1) / 1000);
    const endSec = Math.floor(Date.UTC(year, month + 1, 1) / 1000);
    return { key, label, startSec, endSec, count };
  });
}

/**
 * Returns note indices belonging to `folderIndex`, sorted ascending by
 * `noteTimestampSec` (tie-break ascending by note index).
 */
export function buildFolderTrailIndices(
  noteFolderIdx: Uint32Array,
  noteTimestampSec: Uint32Array,
  folderIndex: number,
): Uint32Array {
  const target = folderIndex | 0;
  if (target < 0) return new Uint32Array(0);
  let matchCount = 0;
  const len = noteFolderIdx.length;
  for (let i = 0; i < len; i += 1) {
    if (noteFolderIdx[i] === target) matchCount += 1;
  }
  if (matchCount === 0) return new Uint32Array(0);
  const indices = new Uint32Array(matchCount);
  let cursor = 0;
  for (let i = 0; i < len; i += 1) {
    if (noteFolderIdx[i] === target) {
      indices[cursor] = i;
      cursor += 1;
    }
  }
  indices.sort((a, b) => {
    const ta = noteTimestampSec[a] ?? 0;
    const tb = noteTimestampSec[b] ?? 0;
    if (ta !== tb) return ta - tb;
    return a - b;
  });
  return indices;
}
