/**
 * Procedural anatomical 3D brain geometry for the Living Brain particle graph.
 *
 * Everything here is pure TypeScript + flat Float32Arrays: no external models,
 * no random state, no DOM. The same vault input always maps to the same brain.
 *
 * Coordinate convention (matches Three.js):
 *   +X = right hemisphere, -X = left hemisphere
 *   +Y = superior (top), -Y = inferior (brainstem bottom)
 *   +Z = anterior (frontal lobe), -Z = posterior (occipital / cerebellum)
 */
import { hexToHsv, hsvToHex, normalizeAccent } from '../../utils/accentColor';

export const BRAIN_REGIONS = [
  'frontal',
  'parietal',
  'temporal',
  'occipital',
  'cerebellum',
  'brainstem',
] as const;
export type BrainRegion = (typeof BRAIN_REGIONS)[number];

/** Lobe regions notes and hubs are placed in (cerebellum/brainstem stay structural). */
export const CORTICAL_REGIONS = ['frontal', 'parietal', 'temporal', 'occipital'] as const;

export const MIN_BRAIN_POINT_SIZE = 1.6;
export const MAX_BRAIN_POINT_SIZE = 11.0;
export const DEFAULT_BRAIN_BASE_POINT_SIZE = 10;

// Radial base dimensions (world units). Length ≈ 2.45, width ≈ 1.85, height ≈ 1.75.
const RX = 0.84;
const RY = 0.76;
const RZ = 1.1;
/** Minimum half-gap of the longitudinal fissure (`|x| >= fissureWidth`). */
const FISSURE_HALF = 0.045;
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));
const GOLDEN_CONJUGATE = 0.6180339887498949;
const TWO_PI = Math.PI * 2;

// ---------------------------------------------------------------------------
// Small deterministic math helpers
// ---------------------------------------------------------------------------

function clamp(value: number, min: number, max: number): number {
  return value < min ? min : value > max ? max : value;
}

function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

/** Works with descending edges too (edge0 > edge1), e.g. smoothstep(0, -1, x). */
function smoothstep(edge0: number, edge1: number, x: number): number {
  if (edge0 === edge1) return x < edge0 ? 0 : 1;
  const t = clamp((x - edge0) / (edge1 - edge0), 0, 1);
  return t * t * (3 - 2 * t);
}

/** Deterministic hash of two integers to [0, 1). */
export function hash01(a: number, b = 0): number {
  let h =
    (Math.imul(a | 0, 0x9e3779b1) ^ Math.imul(b | 0, 0x85ebca6b) ^ 0x27d4eb2d) >>> 0;
  h = Math.imul(h ^ (h >>> 15), 0x2c1b3c6d) >>> 0;
  h = Math.imul(h ^ (h >>> 12), 0x297a2d39) >>> 0;
  h ^= h >>> 15;
  return (h >>> 0) / 4294967296;
}

/** FNV-1a string hash (unsigned 32-bit). */
export function hashString(value: string): number {
  let h = 2166136261;
  for (let i = 0; i < value.length; i += 1) {
    h ^= value.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

function hash3i(ix: number, iy: number, iz: number, seed: number): number {
  let h =
    (Math.imul(ix | 0, 0x27d4eb2d) ^
      Math.imul(iy | 0, 0x165667b1) ^
      Math.imul(iz | 0, 0x9e3779b1) ^
      Math.imul(seed | 0, 0x85ebca6b)) >>>
    0;
  h = Math.imul(h ^ (h >>> 15), 0x2c1b3c6d) >>> 0;
  h = Math.imul(h ^ (h >>> 12), 0x297a2d39) >>> 0;
  h ^= h >>> 15;
  return (h >>> 0) / 4294967296;
}

/** Smooth 3D value noise in [0, 1]. */
function valueNoise3(x: number, y: number, z: number, seed: number): number {
  const ix = Math.floor(x);
  const iy = Math.floor(y);
  const iz = Math.floor(z);
  const fx = x - ix;
  const fy = y - iy;
  const fz = z - iz;
  const ux = fx * fx * (3 - 2 * fx);
  const uy = fy * fy * (3 - 2 * fy);
  const uz = fz * fz * (3 - 2 * fz);
  const c000 = hash3i(ix, iy, iz, seed);
  const c100 = hash3i(ix + 1, iy, iz, seed);
  const c010 = hash3i(ix, iy + 1, iz, seed);
  const c110 = hash3i(ix + 1, iy + 1, iz, seed);
  const c001 = hash3i(ix, iy, iz + 1, seed);
  const c101 = hash3i(ix + 1, iy, iz + 1, seed);
  const c011 = hash3i(ix, iy + 1, iz + 1, seed);
  const c111 = hash3i(ix + 1, iy + 1, iz + 1, seed);
  const x00 = lerp(c000, c100, ux);
  const x10 = lerp(c010, c110, ux);
  const x01 = lerp(c001, c101, ux);
  const x11 = lerp(c011, c111, ux);
  return lerp(lerp(x00, x10, uy), lerp(x01, x11, uy), uz);
}

/** Fractal Brownian motion built on valueNoise3, normalized to roughly [-1, 1]. */
function fbm3(
  x: number,
  y: number,
  z: number,
  seed: number,
  octaves = 3,
): number {
  let sum = 0;
  let amplitude = 0.5;
  let frequency = 1;
  let norm = 0;
  for (let o = 0; o < octaves; o += 1) {
    const n = valueNoise3(x * frequency, y * frequency, z * frequency, seed + o * 1013);
    sum += amplitude * (n * 2 - 1);
    norm += amplitude;
    amplitude *= 0.5;
    frequency *= 2.03;
  }
  return norm > 0 ? sum / norm : 0;
}

// ---------------------------------------------------------------------------
// Anatomical scaffold
// ---------------------------------------------------------------------------

export interface BrainScaffoldOptions {
  seed?: number;
  /** Total cerebral particles across both hemispheres (default 16000). */
  cerebralCount?: number;
  cerebellumPerSide?: number;
  brainstemCount?: number;
  medialPerSide?: number;
}

export interface BrainScaffold {
  /** xyz per particle. */
  positions: Float32Array;
  /** Unit surface normals (xyz per particle). */
  normals: Float32Array;
  /** 0 = sulcus trough, 1 = gyri crest (fine folia for the cerebellum). */
  folding: Float32Array;
  /** Ordinal into BRAIN_REGIONS per particle. */
  regions: Uint8Array;
  /** 0 = left hemisphere, 1 = right hemisphere per particle. */
  hemispheres: Uint8Array;
  /** Sub-pixel micro-dust size factor (0.45..1.05) per particle. */
  scales: Float32Array;
  /** Deterministic 0..1 random per particle for organic twinkle/drift. */
  randoms: Float32Array;
  count: number;
  /** Minimum longitudinal fissure half-width: cortical particles satisfy |x| >= fissureWidth. */
  fissureWidth: number;
  bounds: {
    minX: number;
    maxX: number;
    minY: number;
    maxY: number;
    minZ: number;
    maxZ: number;
  };
}

/**
 * Organic medial-wall curvature shared by both hemispheres. Non-negative, so
 * the fissure never narrows below FISSURE_HALF and both lobes keep
 * `|x| >= fissureWidth` along the whole medial wall.
 */
function medialCurve(y: number, z: number): number {
  const longWave = 0.5 + 0.5 * Math.sin(z * 3.1 + 0.7) * Math.cos(y * 2.4);
  const fineWave = 0.5 + 0.5 * Math.sin(z * 7.3 - y * 2.9 + 1.1);
  return 0.012 * longWave + 0.006 * fineWave;
}

/**
 * Deterministic lobe region from a hemisphere-local unit direction.
 * 0 frontal, 1 parietal, 2 temporal, 3 occipital.
 */
function classifyCortexRegion(ax: number, ay: number, az: number): 0 | 1 | 2 | 3 {
  const sylvian = -0.14 + 0.15 * az;
  const isTemporal = ay < sylvian && az > -0.42 && az < 0.72 && ax > 0.12;
  if (isTemporal) return 2;
  if (az >= 0.24) return 0;
  if (az <= -0.46) return 3;
  return 1;
}

export function generateBrainScaffold(options: BrainScaffoldOptions = {}): BrainScaffold {
  const seed = (options.seed ?? 0x5eed1a7) | 0;
  const cerebralCount = Math.max(0, Math.floor(options.cerebralCount ?? 16000));
  const cerebellumPerSide = Math.max(0, Math.floor(options.cerebellumPerSide ?? 430));
  const brainstemCount = Math.max(0, Math.floor(options.brainstemCount ?? 360));
  const medialPerSide = Math.max(0, Math.floor(options.medialPerSide ?? 110));
  const total = cerebralCount + cerebellumPerSide * 2 + brainstemCount + medialPerSide * 2;

  const positions = new Float32Array(total * 3);
  const normals = new Float32Array(total * 3);
  const folding = new Float32Array(total);
  const regions = new Uint8Array(total);
  const hemispheres = new Uint8Array(total);
  const scales = new Float32Array(total);
  const randoms = new Float32Array(total);
  let cursor = 0;

  const write = (
    x: number,
    y: number,
    z: number,
    nx: number,
    ny: number,
    nz: number,
    fold: number,
    region: number,
    hemisphere: number,
  ) => {
    positions[cursor * 3] = x;
    positions[cursor * 3 + 1] = y;
    positions[cursor * 3 + 2] = z;
    normals[cursor * 3] = nx;
    normals[cursor * 3 + 1] = ny;
    normals[cursor * 3 + 2] = nz;
    folding[cursor] = clamp(fold, 0, 1);
    regions[cursor] = region;
    hemispheres[cursor] = hemisphere;
    // Micro-dust scale: sub-pixel 0.45..1.05, driven into 1.5px..4.2px screen
    // dots by the cortex shader. `randoms` drives twinkle/drift phase.
    scales[cursor] = 0.45 + hash01(cursor, 1301) * 0.6;
    randoms[cursor] = hash01(cursor, 1307);
    cursor += 1;
  };

  // ---- Cerebral hemispheres ------------------------------------------------
  // Fibonacci directions on the full unit sphere are split by sign(ux): each
  // half is an evenly sampled hemisphere whose medial wall sits at the fissure.
  for (let i = 0; i < cerebralCount; i += 1) {
    const uy = 1 - ((i + 0.5) * 2) / cerebralCount;
    const ring = Math.sqrt(Math.max(0, 1 - uy * uy));
    const theta = i * GOLDEN_ANGLE + 0.37;
    const ux = Math.cos(theta) * ring;
    const uz = Math.sin(theta) * ring;

    const sx = ux >= 0 ? 1 : -1;
    const ax = Math.abs(ux);
    const ay = uy;
    const az = uz;

    let px = ax * RX;
    let py = ay * RY;
    let pz = az * RZ;

    // Frontal lobe: extend the anterior lobe, slope the forehead down from the
    // parietal crown, narrow the frontal pole, flatten the orbital underside.
    const frontal = smoothstep(0.18, 0.82, az);
    const superior = smoothstep(-0.2, 0.6, ay);
    pz += 0.11 * frontal * (0.45 + 0.55 * superior);
    py -= 0.09 * smoothstep(0.02, 0.9, az) * smoothstep(0.02, 0.85, ay);
    px *= 1 - 0.17 * smoothstep(0.35, 1.0, az) * (0.6 + 0.4 * superior);
    if (az > 0.05 && ay < -0.2) {
      const orbit = smoothstep(0.05, 0.55, az) * smoothstep(-0.2, -0.75, ay);
      py = lerp(py, Math.max(py, -0.4), 0.55 * orbit);
    }

    // Parietal dome: broad superior-posterior crown (highest point of the brain).
    const parietal =
      smoothstep(0.2, 0.8, ay) *
      (1 - smoothstep(0.18, 0.62, az)) *
      smoothstep(-0.62, -0.25, az);
    px *= 1 + 0.075 * parietal;
    py += 0.075 * parietal;

    // Temporal lobe: inferolateral bulge below the Sylvian line, with a
    // forward-projecting temporal pole.
    const temporal =
      smoothstep(-0.08, -0.55, ay) *
      smoothstep(-0.42, -0.08, az) *
      (1 - smoothstep(0.62, 0.92, az));
    px *= 1 + 0.17 * temporal;
    py -= 0.125 * temporal;
    pz +=
      0.08 * temporal * smoothstep(-0.12, 0.35, az) -
      0.03 * temporal * (1 - smoothstep(-0.12, 0.35, az));

    // Occipital lobe: full rounded posterior pole that overhangs the
    // cerebellum, sloping slightly down.
    const occipital = smoothstep(-0.32, -1.0, az);
    px *= 1 - 0.22 * occipital;
    py = py * (1 - 0.13 * occipital) - 0.055 * occipital;
    pz *= 1 + 0.035 * occipital;

    // Sylvian fissure: lateral crease separating temporal from frontal/parietal.
    const sylvianLine = -0.13 + 0.17 * az;
    const sylvianBand =
      Math.exp(-Math.pow((ay - sylvianLine) / 0.085, 2)) *
      smoothstep(-0.5, -0.22, az) *
      (1 - smoothstep(0.62, 0.86, az)) *
      smoothstep(0.08, 0.4, ax);
    px *= 1 - 0.075 * sylvianBand;
    py *= 1 - 0.03 * sylvianBand;

    // Ellipsoid-facing normal.
    let nx = (sx * ax) / RX;
    let ny = ay / RY;
    let nz = az / RZ;
    const nLength = Math.hypot(nx, ny, nz) || 1;
    nx /= nLength;
    ny /= nLength;
    nz /= nLength;

    // Deterministic multi-octave gyri/sulci folding. Mirrored hemispheres stay
    // bilaterally coherent with a small phase offset so they are not identical.
    const warp = fbm3(ax * 1.9 + sx * 0.23, ay * 1.9, az * 1.9, seed + 3, 3);
    // Zero-crossing contours of the noise become gyri crests (ridge = 1) and
    // the surrounding slopes become sulci troughs (ridge → 0).
    const ridgeA = Math.max(
      0,
      1 -
        Math.min(
          1,
          Math.abs(
            fbm3(
              ax * 4.4 + warp * 0.85 + 7.3 + sx * 0.2,
              ay * 4.4 - warp * 0.6 + 1.7,
              az * 4.4 + warp * 0.5 + 4.1,
              seed + 17,
              3,
            ),
          ) * 1.7,
        ),
    );
    const ridgeB = Math.max(
      0,
      1 -
        Math.min(
          1,
          Math.abs(
            fbm3(
              ax * 8.6 + 13.7 + sx * 0.3,
              ay * 8.6 - warp * 0.35 + 2.9,
              az * 8.6 + 5.3,
              seed + 43,
              2,
            ),
          ) * 1.6,
        ),
    );
    const gyri = clamp(0.7 * ridgeA + 0.3 * ridgeB, 0, 1);
    const fold = Math.pow(gyri, 0.9);
    const displacement = (fold - 0.45) * 0.09 + (ridgeB - 0.5) * 0.014;

    px += nx * displacement;
    py += ny * displacement;
    pz += nz * displacement;

    // Deterministic micro-jitter breaks the Fibonacci lattice's visible spiral
    // rows into organic cortical dust while keeping even surface density.
    px += (hash01(i, 1103) - 0.5) * 0.028;
    py += (hash01(i, 1109) - 0.5) * 0.028;
    pz += (hash01(i, 1117) - 0.5) * 0.028;

    // Longitudinal fissure with organic medial curvature.
    const medial = FISSURE_HALF + medialCurve(py, pz);
    let x = sx * (medial + Math.max(0, px));
    x = sx > 0 ? Math.max(x, FISSURE_HALF) : Math.min(x, -FISSURE_HALF);

    const region = classifyCortexRegion(ax, ay, az);
    write(x, py, pz, nx, ny, nz, fold, region, sx > 0 ? 1 : 0);
  }

  // ---- Medial fissure walls ------------------------------------------------
  // A sparse inner wall so orbiting into the fissure still reads as solid brain.
  for (const sx of [-1, 1] as const) {
    for (let i = 0; i < medialPerSide; i += 1) {
      const frac = (i + 0.5) / Math.max(1, medialPerSide);
      const radial = Math.sqrt(frac);
      const angle = i * GOLDEN_ANGLE + 1.1;
      const ay = Math.cos(angle) * radial;
      const az = Math.sin(angle) * radial;
      const py = ay * RY * 0.84;
      const pz = az * RZ * 0.86;
      const x =
        sx * (FISSURE_HALF + medialCurve(py, pz) + 0.002 + 0.004 * hash01(i, sx > 0 ? 1 : 2));
      const fold = 0.32 + 0.36 * (0.5 + 0.5 * fbm3(ay * 3.4, az * 3.4, 0.7, seed + 7, 2));
      const syLen = Math.hypot(ay, az) || 1;
      const region = classifyCortexRegion(0.25, ay / syLen, az / syLen);
      write(x, py, pz, sx, 0, 0, fold, region, sx > 0 ? 1 : 0);
    }
  }

  // ---- Cerebellum ----------------------------------------------------------
  // Two tucked posterior-inferior lobes with horizontal folia striations and a
  // narrow central vermis groove.
  for (const sx of [-1, 1] as const) {
    for (let i = 0; i < cerebellumPerSide; i += 1) {
      const count = Math.max(1, cerebellumPerSide);
      const uy = 1 - ((i + 0.5) * 2) / count;
      const ring = Math.sqrt(Math.max(0, 1 - uy * uy));
      const theta = i * GOLDEN_ANGLE + 2.1;
      const ux = Math.cos(theta) * ring;
      const uz = Math.sin(theta) * ring;
      const ax = Math.abs(ux);

      let nx = (sx * ax) / 0.35;
      let ny = uy / 0.24;
      let nz = uz / 0.34;
      const nLength = Math.hypot(nx, ny, nz) || 1;
      nx /= nLength;
      ny /= nLength;
      nz /= nLength;

      const folia = Math.sin(
        (uy * 0.24) * 46 + 2.2 * valueNoise3(ax * 3.1, uy * 3.1, uz * 3.1, seed + 91),
      );
      const displacement =
        folia * 0.013 + 0.011 * fbm3(ax * 2.6, uy * 2.6, uz * 2.6, seed + 71, 2);

      const px = 0.028 + ax * 0.35 + nx * displacement + (hash01(i, 1213) - 0.5) * 0.016;
      let x = sx * px;
      x = sx > 0 ? Math.max(x, 0.026) : Math.min(x, -0.026);
      // Tucked beneath the occipital lobe, peeking out posterior-inferiorly.
      const y = -0.57 + uy * 0.24 + ny * displacement + (hash01(i, 1217) - 0.5) * 0.016;
      const z = -0.78 + uz * 0.34 + nz * displacement + (hash01(i, 1223) - 0.5) * 0.016;
      const fold = 0.48 + 0.4 * (0.5 + 0.5 * folia);
      write(x, y, z, nx, ny, nz, fold, 4, sx > 0 ? 1 : 0);
    }
  }

  // ---- Brainstem -----------------------------------------------------------
  // Pons bulge tapering into the medulla, angling slightly posterior on descent.
  for (let i = 0; i < brainstemCount; i += 1) {
    const along = (i + 0.5) / Math.max(1, brainstemCount);
    const y = lerp(-0.38, -1.27, along);
    const theta = i * GOLDEN_ANGLE + 0.9;
    const baseRadius =
      (0.14 +
        0.085 * Math.exp(-Math.pow((y + 0.6) / 0.16, 2)) +
        0.025 * Math.exp(-Math.pow((y + 0.95) / 0.13, 2))) *
      (1 - 0.4 * smoothstep(-0.95, -1.27, y));
    const radius = baseRadius * (1 + 0.05 * Math.sin(along * 17 + 1.2));
    const c = Math.cos(theta);
    const s = Math.sin(theta);
    const x = c * radius * 0.95;
    const axisZ = -0.04 + 0.17 * along;
    const z = axisZ + s * radius * 1.15;

    let nx = c / 0.95;
    let ny = 0.12 * Math.sin(along * Math.PI);
    let nz = s / 1.15;
    const nLength = Math.hypot(nx, ny, nz) || 1;
    nx /= nLength;
    ny /= nLength;
    nz /= nLength;
    const fold = 0.42 + 0.22 * (0.5 + 0.5 * Math.sin(y * 30 + theta * 2));
    write(x, y, z, nx, ny, nz, fold, 5, x >= 0 ? 1 : 0);
  }

  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  let minZ = Infinity;
  let maxZ = -Infinity;
  for (let i = 0; i < cursor; i += 1) {
    const x = positions[i * 3];
    const y = positions[i * 3 + 1];
    const z = positions[i * 3 + 2];
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
    if (z < minZ) minZ = z;
    if (z > maxZ) maxZ = z;
  }

  return {
    positions,
    normals,
    folding,
    regions,
    hemispheres,
    scales,
    randoms,
    count: cursor,
    fissureWidth: FISSURE_HALF,
    bounds: { minX, maxX, minY, maxY, minZ, maxZ },
  };
}

let defaultScaffold: BrainScaffold | null = null;

/** Cached default scaffold (generated once per session). */
export function getDefaultBrainScaffold(): BrainScaffold {
  if (!defaultScaffold) defaultScaffold = generateBrainScaffold();
  return defaultScaffold;
}

/**
 * Ultra-faint neural web threads between nearby cortical dust particles.
 *
 * Deterministically samples up to `sampleLimit` cortical particles and links
 * each to its nearest sampled neighbour within `maxDistSq`, returning xyz
 * line-segment endpoints (two vertices per thread) for a `LineSegments`
 * `LineBasicMaterial`. O(sampleLimit²) with a default cap of 1200 points.
 */
export function buildCortexWebThreads(
  scaffold: BrainScaffold,
  sampleLimit = 1200,
  maxDistSq = 0.012,
): Float32Array {
  if (!scaffold || scaffold.count < 2 || sampleLimit < 2) return new Float32Array(0);
  const cortical: number[] = [];
  for (let i = 0; i < scaffold.count; i += 1) {
    if (scaffold.regions[i] < CORTICAL_REGIONS.length) cortical.push(i);
  }
  if (cortical.length < 2) return new Float32Array(0);

  const limit = Math.max(2, Math.floor(sampleLimit));
  const sampleCount = Math.min(limit, cortical.length);
  const stride = cortical.length / sampleCount;
  const samplePos = new Float32Array(sampleCount * 3);
  const src = scaffold.positions;
  for (let k = 0; k < sampleCount; k += 1) {
    const pick = cortical[Math.min(cortical.length - 1, Math.floor((k + 0.5) * stride))];
    samplePos[k * 3] = src[pick * 3];
    samplePos[k * 3 + 1] = src[pick * 3 + 1];
    samplePos[k * 3 + 2] = src[pick * 3 + 2];
  }

  const maxD2 = Math.max(1e-6, maxDistSq);
  const segments: number[] = [];
  const seen = new Set<number>();
  for (let a = 0; a < sampleCount; a += 1) {
    const ax = samplePos[a * 3];
    const ay = samplePos[a * 3 + 1];
    const az = samplePos[a * 3 + 2];
    let best = -1;
    let bestD2 = maxD2;
    for (let b = 0; b < sampleCount; b += 1) {
      if (b === a) continue;
      const dx = samplePos[b * 3] - ax;
      const dy = samplePos[b * 3 + 1] - ay;
      const dz = samplePos[b * 3 + 2] - az;
      const d2 = dx * dx + dy * dy + dz * dz;
      if (d2 < bestD2) {
        bestD2 = d2;
        best = b;
      }
    }
    if (best < 0) continue;
    const lo = Math.min(a, best);
    const hi = Math.max(a, best);
    const key = lo * sampleCount + hi;
    if (seen.has(key)) continue;
    seen.add(key);
    segments.push(
      ax,
      ay,
      az,
      samplePos[best * 3],
      samplePos[best * 3 + 1],
      samplePos[best * 3 + 2],
    );
  }
  return Float32Array.from(segments);
}

// ---------------------------------------------------------------------------
// Infinite-capacity note placement
// ---------------------------------------------------------------------------

/**
 * Infinite-capacity point-size scaling. Small vaults (10–400 notes) stay lush
 * at `basePx`; as note count grows the size shrinks logarithmically so
 * 100,000+ notes dissolve into a shimmering cortical nebula instead of clutter.
 */
export function computeBrainPointSize(
  noteCount: number,
  basePx: number = DEFAULT_BRAIN_BASE_POINT_SIZE,
): number {
  const safeCount = Number.isFinite(noteCount) ? Math.max(0, noteCount) : 0;
  const safeBase =
    Number.isFinite(basePx) && basePx > 0 ? basePx : DEFAULT_BRAIN_BASE_POINT_SIZE;
  const size = safeBase / Math.pow(Math.max(1, safeCount / 400), 0.28);
  return clamp(size, MIN_BRAIN_POINT_SIZE, MAX_BRAIN_POINT_SIZE);
}

export interface BrainNodeInput {
  id: string;
  title?: string;
  kind?: string;
  folderPath?: string;
  tag?: string;
  linksCount?: number;
  exists?: boolean;
}

export interface BrainLinkInput {
  source: string | { id?: string; title?: string };
  target: string | { id?: string; title?: string };
  kind?: string;
}

export interface BrainPlacementOptions {
  /** Base accent color; domain tints hue-shift around it. */
  nodeColor?: string;
  basePointSize?: number;
  scaffold?: BrainScaffold;
}

export interface BrainNotePlacement {
  count: number;
  /** Node id per placement index. */
  ids: string[];
  /** xyz per note. */
  positions: Float32Array;
  /** Linear rgb (0..1) sRGB base color per note/hub. */
  colors: Float32Array;
  /** HDR intensity boost per node (notes ~1.45, folder/topic hubs 1.75-1.85). */
  hdr: Float32Array;
  /** Base point size (CSS px at reference camera distance) per note. */
  sizes: Float32Array;
  /** Deterministic breathing phase (radians) per note. */
  phases: Float32Array;
  /** Cortical region ordinal per note (0..3, matches CORTICAL_REGIONS). */
  regions: Uint8Array;
  /** 0 = left hemisphere, 1 = right hemisphere per note. */
  hemispheres: Uint8Array;
  /** Domain ordinal per note. */
  domains: Uint32Array;
  domainLabels: string[];
  domainCount: number;
  domainRegions: Uint8Array;
  domainHemispheres: Uint8Array;
  /** Result of computeBrainPointSize(count, basePointSize). */
  pointSize: number;
  indexById: Map<string, number>;
  scaffold: BrainScaffold;
}

function endpointId(value: unknown): string {
  if (value && typeof value === 'object') {
    const record = value as { id?: unknown; title?: unknown };
    return String(record.id ?? record.title ?? '');
  }
  return String(value ?? '');
}

function hexToRgb01(hex: string): [number, number, number] {
  return [
    parseInt(hex.slice(1, 3), 16) / 255,
    parseInt(hex.slice(3, 5), 16) / 255,
    parseInt(hex.slice(5, 7), 16) / 255,
  ];
}

function topFolderOfPath(path: string | undefined | null): string {
  const segments = String(path ?? '')
    .replace(/\\/g, '/')
    .split('/')
    .map((segment) => segment.trim())
    .filter(Boolean);
  if (!segments.length) return '';
  // A note id ends in its filename; a folderPath is already a directory.
  return segments[0].toLowerCase();
}

function folderKeyForNode(node: BrainNodeInput): string {
  if (node.kind === 'folder') {
    const folder = topFolderOfPath(node.folderPath ?? String(node.title ?? '').replace(/^📁\s*/, ''));
    return folder ? `dir:${folder}` : 'dir:root';
  }
  if (node.folderPath) {
    const folder = topFolderOfPath(node.folderPath);
    if (folder) return `dir:${folder}`;
  }
  const raw = String(node.id ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
  const segments = raw.split('/').filter(Boolean);
  if (segments.length >= 2) {
    const first = segments[0].toLowerCase();
    if (first) return `dir:${first}`;
  }
  return '';
}

/** First meaningful word of a title/id as a deterministic fallback domain. */
function firstWordOfNode(node: BrainNodeInput): string {
  const raw = String(node.title ?? node.id ?? '');
  const basename = raw.replace(/\\/g, '/').split('/').pop() ?? '';
  const cleaned = basename
    .replace(/\.md$/i, '')
    .replace(/[^\p{L}\p{N}\s]+/gu, ' ')
    .trim()
    .toLowerCase();
  if (!cleaned) return '';
  const words = cleaned.split(/\s+/).filter(Boolean);
  const significant = words.find((word) => word.length >= 3);
  return significant ?? words[0] ?? '';
}

/**
 * Deterministically places every graph node (notes, folder hubs, topic hubs)
 * inside the cortical lobes.
 *
 * Domain precedence: top-level folder → connected @topic → connected component
 * (voting node is the lexicographically smallest id in the component) → first
 * significant title word. Each domain is mapped to one (lobe, hemisphere) slot
 * and its notes are spread across that lobe's scaffold pool with a low-
 * discrepancy sequence plus deterministic sub-surface jitter, so 100,000+
 * notes stay O(n) and never produce NaN coordinates.
 */
export function placeNotesInBrain(
  nodes: BrainNodeInput[],
  links: BrainLinkInput[] = [],
  options: BrainPlacementOptions = {},
): BrainNotePlacement {
  const scaffold = options.scaffold ?? getDefaultBrainScaffold();
  const nodeList = Array.isArray(nodes) ? nodes : [];
  const count = nodeList.length;
  const accent = normalizeAccent(options.nodeColor ?? '#38BDF8');
  const baseHsv = hexToHsv(accent);
  const pointSize = computeBrainPointSize(count, options.basePointSize);

  const ids: string[] = new Array(count);
  const indexById = new Map<string, number>();
  const titleIndex = new Map<string, number>();
  const duplicateTitles = new Set<string>();
  const kinds: Array<string> = new Array(count);

  for (let i = 0; i < count; i += 1) {
    const node = nodeList[i] ?? ({ id: '' } as BrainNodeInput);
    const id = String(node.id ?? node.title ?? '');
    ids[i] = id;
    kinds[i] = String(node.kind ?? 'note');
    indexById.set(id, i);
    if (kinds[i] === 'note' && node.title) {
      const key = String(node.title).toLowerCase();
      if (titleIndex.has(key) && titleIndex.get(key) !== i) {
        duplicateTitles.add(key);
      } else {
        titleIndex.set(key, i);
      }
    }
  }
  for (const key of duplicateTitles) titleIndex.delete(key);

  const resolveIndex = (value: string | { id?: string; title?: string } | undefined): number => {
    const id = endpointId(value);
    if (!id) return -1;
    const direct = indexById.get(id);
    if (direct !== undefined) return direct;
    const titleMatch = titleIndex.get(id.toLowerCase());
    if (titleMatch !== undefined) return titleMatch;
    return indexById.get(id.toLowerCase()) ?? -1;
  };

  const emptyResult = (): BrainNotePlacement => ({
    count: 0,
    ids: [],
    positions: new Float32Array(0),
    colors: new Float32Array(0),
    hdr: new Float32Array(0),
    sizes: new Float32Array(0),
    phases: new Float32Array(0),
    regions: new Uint8Array(0),
    hemispheres: new Uint8Array(0),
    domains: new Uint32Array(0),
    domainLabels: [],
    domainCount: 0,
    domainRegions: new Uint8Array(0),
    domainHemispheres: new Uint8Array(0),
    pointSize,
    indexById,
    scaffold,
  });
  if (count === 0) return emptyResult();

  // ---- Union-find over note-to-note links + topic majority vote -------------
  const parent = new Int32Array(count);
  const ufSize = new Uint32Array(count);
  for (let i = 0; i < count; i += 1) {
    parent[i] = i;
    ufSize[i] = 1;
  }
  const find = (start: number): number => {
    let x = start;
    while (parent[x] !== x) {
      parent[x] = parent[parent[x]];
      x = parent[x];
    }
    return x;
  };
  const union = (a: number, b: number) => {
    let ra = find(a);
    let rb = find(b);
    if (ra === rb) return;
    if (ufSize[ra] < ufSize[rb]) {
      const tmp = ra;
      ra = rb;
      rb = tmp;
    }
    parent[rb] = ra;
    ufSize[ra] += ufSize[rb];
  };

  const topicVote: Array<string | null> = new Array(count).fill(null);
  const linkList = Array.isArray(links) ? links : [];
  for (let l = 0; l < linkList.length; l += 1) {
    const link = linkList[l];
    if (!link) continue;
    const kind = link.kind;
    if (kind === 'contains') continue;
    const a = resolveIndex(link.source);
    const b = resolveIndex(link.target);
    if (a < 0 || b < 0 || a === b) continue;
    const ka = kinds[a];
    const kb = kinds[b];
    if (kind === 'topic' || ka === 'topic' || kb === 'topic') {
      const topicIdx = ka === 'topic' ? a : kb === 'topic' ? b : -1;
      if (topicIdx < 0) continue;
      const noteIdx = topicIdx === a ? b : a;
      if (kinds[noteIdx] === 'topic' || kinds[noteIdx] === 'folder') continue;
      const rawTag = String(nodeList[topicIdx]?.tag ?? nodeList[topicIdx]?.title ?? '')
        .replace(/^@+/, '')
        .trim()
        .toLowerCase();
      if (!rawTag) continue;
      const previous = topicVote[noteIdx];
      if (previous === null || rawTag < previous) topicVote[noteIdx] = rawTag;
      continue;
    }
    if (ka === 'folder' || kb === 'folder') continue;
    union(a, b);
  }

  // Smallest node id in each connected component = deterministic component key.
  const componentRep = new Map<number, string>();
  for (let i = 0; i < count; i += 1) {
    const root = find(i);
    const previous = componentRep.get(root);
    if (previous === undefined || ids[i] < previous) componentRep.set(root, ids[i]);
  }

  const domainKeyByIndex: string[] = new Array(count);
  const domainSet = new Set<string>();
  for (let i = 0; i < count; i += 1) {
    const node = nodeList[i] ?? ({ id: '' } as BrainNodeInput);
    const kind = kinds[i];
    let key = '';
    if (kind === 'topic') {
      const tag = String(node.tag ?? node.title ?? '').replace(/^@+/, '').trim().toLowerCase();
      key = tag ? `topic:${tag}` : 'topic:untagged';
    } else {
      key = folderKeyForNode(node);
      if (!key && kind !== 'folder') {
        const topic = topicVote[i];
        if (topic) {
          key = `topic:${topic}`;
        } else {
          const root = find(i);
          if (ufSize[root] > 1) {
            key = `comp:${(componentRep.get(root) ?? '').toLowerCase()}`;
          } else {
            const word = firstWordOfNode(node);
            key = word ? `word:${word}` : 'misc';
          }
        }
      }
      if (!key) key = 'misc';
    }
    domainKeyByIndex[i] = key;
    domainSet.add(key);
  }

  const domainLabels = Array.from(domainSet).sort();
  const domainCount = domainLabels.length;
  const domainIndexByKey = new Map<string, number>();
  for (let d = 0; d < domainCount; d += 1) domainIndexByKey.set(domainLabels[d], d);

  // Map domains onto (lobe, hemisphere) slots. Multiplying by 3 (coprime with 8)
  // spreads consecutive domains across lobes and both hemispheres quickly.
  const domainRegions = new Uint8Array(domainCount);
  const domainHemispheres = new Uint8Array(domainCount);
  const domainColors = new Float32Array(domainCount * 3);
  const domainSeeds = new Float32Array(domainCount);
  for (let d = 0; d < domainCount; d += 1) {
    const slot = (d * 3) % 8;
    domainRegions[d] = slot >> 1;
    domainHemispheres[d] = slot & 1;
    const hash = hashString(domainLabels[d]);
    domainSeeds[d] = hash01(hash, 9);
    const hue = (baseHsv.h + (hash01(hash, 3) - 0.5) * 46 + 360) % 360;
    const sat = clamp(baseHsv.s * (0.82 + hash01(hash, 5) * 0.32), 0.42, 1);
    const val = clamp(baseHsv.v * (0.86 + hash01(hash, 7) * 0.24), 0.58, 1);
    const [r, g, b] = hexToRgb01(hsvToHex(hue, sat, val));
    domainColors[d * 3] = r;
    domainColors[d * 3 + 1] = g;
    domainColors[d * 3 + 2] = b;
  }

  // Cortical scaffold pools grouped by (lobe, hemisphere).
  const poolLists: number[][] = Array.from({ length: 8 }, () => []);
  for (let pi = 0; pi < scaffold.count; pi += 1) {
    const region = scaffold.regions[pi];
    if (region >= CORTICAL_REGIONS.length) continue;
    poolLists[region * 2 + scaffold.hemispheres[pi]].push(pi);
  }
  const pools = poolLists.map((list) => Uint32Array.from(list));

  const positions = new Float32Array(count * 3);
  const colors = new Float32Array(count * 3);
  const hdr = new Float32Array(count);
  const sizes = new Float32Array(count);
  const phases = new Float32Array(count);
  const regions = new Uint8Array(count);
  const hemispheres = new Uint8Array(count);
  const domains = new Uint32Array(count);
  const domainCounters = new Uint32Array(domainCount);

  const density = clamp(count / 6000, 0, 1);
  const jitterAmp = 0.022 + 0.055 * density;
  const depthAmp = 0.045 + 0.085 * density;
  const sPos = scaffold.positions;
  const sNormals = scaffold.normals;
  const minSide = scaffold.fissureWidth * 0.85;

  for (let i = 0; i < count; i += 1) {
    const node = nodeList[i] ?? ({ id: '' } as BrainNodeInput);
    const kind = kinds[i];
    const dIdx = domainIndexByKey.get(domainKeyByIndex[i]) ?? 0;
    const region = domainRegions[dIdx];
    const hemi = domainHemispheres[dIdx];
    const localSeq = domainCounters[dIdx];
    domainCounters[dIdx] = localSeq + 1;

    const pool = pools[region * 2 + hemi];
    let bx = 0;
    let by = 0;
    let bz = 0;
    let nx = 0;
    let ny = 0;
    let nz = 0;
    if (pool.length > 0) {
      const sequence = (domainSeeds[dIdx] + localSeq * GOLDEN_CONJUGATE) % 1;
      const pick = pool[Math.min(pool.length - 1, Math.floor(sequence * pool.length))];
      bx = sPos[pick * 3];
      by = sPos[pick * 3 + 1];
      bz = sPos[pick * 3 + 2];
      nx = sNormals[pick * 3];
      ny = sNormals[pick * 3 + 1];
      nz = sNormals[pick * 3 + 2];
    }

    const j1 = hash01(i, 101) - 0.5;
    const j2 = hash01(i, 211) - 0.5;
    const j3 = hash01(i, 307) - 0.5;
    const depth = hash01(i, 401) * depthAmp;
    let x = bx - nx * depth + j1 * jitterAmp;
    let y = by - ny * depth + j2 * jitterAmp;
    let z = bz - nz * depth + j3 * jitterAmp;

    // Never cross the longitudinal fissure or leave the brain envelope.
    x = hemi === 1 ? clamp(x, minSide, 1.12) : clamp(x, -1.12, -minSide);
    y = clamp(y, -1.36, 0.98);
    z = clamp(z, -1.28, 1.28);

    positions[i * 3] = x;
    positions[i * 3 + 1] = y;
    positions[i * 3 + 2] = z;

    let cr = domainColors[dIdx * 3];
    let cg = domainColors[dIdx * 3 + 1];
    let cb = domainColors[dIdx * 3 + 2];
    // Real vault nodes are the ONLY vivid, HDR-bright elements in the brain:
    // notes carry their domain/accent hue, folder hubs glow violet/indigo and
    // topic hubs glow emerald/cyan (the shader applies the HDR boost + bloom).
    let boost = 1.45;
    if (kind === 'folder') {
      const violet =
        hash01(hashString(ids[i] || String(node.title ?? 'folder')), 17) >= 0.5;
      const [fr, fg, fb] = hexToRgb01(violet ? '#a855f7' : '#8b5cf6');
      cr = fr;
      cg = fg;
      cb = fb;
      boost = 1.85;
    } else if (kind === 'topic') {
      const cyan =
        hash01(hashString(ids[i] || String(node.tag ?? node.title ?? 'topic')), 23) >= 0.5;
      const [tr, tg, tb] = hexToRgb01(cyan ? '#00e5ff' : '#2dd4bf');
      cr = tr;
      cg = tg;
      cb = tb;
      boost = 1.75;
    }
    if (node.exists === false) {
      cr *= 0.62;
      cg *= 0.62;
      cb *= 0.62;
      boost *= 0.62;
    }
    colors[i * 3] = clamp(cr, 0, 1);
    colors[i * 3 + 1] = clamp(cg, 0, 1);
    colors[i * 3 + 2] = clamp(cb, 0, 1);
    hdr[i] = boost;

    const weight =
      kind === 'folder'
        ? 1.55
        : kind === 'topic'
          ? 1.38
          : 1 + Math.min(node.linksCount ?? 0, 16) * 0.045;
    sizes[i] = pointSize * weight * (node.exists === false ? 0.85 : 1);
    phases[i] = hash01(i, 991) * TWO_PI;
    regions[i] = region;
    hemispheres[i] = hemi;
    domains[i] = dIdx;
  }

  // ── Hub anchoring ─────────────────────────────────────────────────────────
  // Folder hubs sit at their cortical cluster centroid; topic hubs sit beside
  // the notes they tag. Both stay inside the brain envelope and on their
  // assigned hemisphere side of the longitudinal fissure.
  const centroidByDomain = new Map<number, { x: number; y: number; z: number; n: number }>();
  for (let i = 0; i < count; i += 1) {
    if (kinds[i] !== 'note') continue;
    const d = domains[i];
    const acc = centroidByDomain.get(d);
    if (acc) {
      acc.x += positions[i * 3];
      acc.y += positions[i * 3 + 1];
      acc.z += positions[i * 3 + 2];
      acc.n += 1;
    } else {
      centroidByDomain.set(d, {
        x: positions[i * 3],
        y: positions[i * 3 + 1],
        z: positions[i * 3 + 2],
        n: 1,
      });
    }
  }
  const topicCentroids = new Map<number, { x: number; y: number; z: number; n: number }>();
  for (let l = 0; l < linkList.length; l += 1) {
    const link = linkList[l];
    if (!link) continue;
    const a = resolveIndex(link.source);
    const b = resolveIndex(link.target);
    if (a < 0 || b < 0 || a === b) continue;
    const topicIdx = kinds[a] === 'topic' ? a : kinds[b] === 'topic' ? b : -1;
    if (topicIdx < 0) continue;
    const noteIdx = topicIdx === a ? b : a;
    if (kinds[noteIdx] === 'topic' || kinds[noteIdx] === 'folder') continue;
    const acc = topicCentroids.get(topicIdx);
    if (acc) {
      acc.x += positions[noteIdx * 3];
      acc.y += positions[noteIdx * 3 + 1];
      acc.z += positions[noteIdx * 3 + 2];
      acc.n += 1;
    } else {
      topicCentroids.set(topicIdx, {
        x: positions[noteIdx * 3],
        y: positions[noteIdx * 3 + 1],
        z: positions[noteIdx * 3 + 2],
        n: 1,
      });
    }
  }
  const clampHub = (i: number, centroid: { x: number; y: number; z: number; n: number }) => {
    if (!centroid || centroid.n <= 0) return;
    const minEdge = scaffold.fissureWidth * 0.85;
    let x = centroid.x / centroid.n + (hash01(i, 811) - 0.5) * 0.032;
    let y = centroid.y / centroid.n + (hash01(i, 823) - 0.5) * 0.032;
    let z = centroid.z / centroid.n + (hash01(i, 827) - 0.5) * 0.032;
    // Stay on the centroid's side of the longitudinal fissure, never inside it.
    if (Math.abs(x) < minEdge) x = (x < 0 ? -1 : 1) * minEdge;
    x = clamp(x, -1.12, 1.12);
    y = clamp(y, -1.36, 0.98);
    z = clamp(z, -1.28, 1.28);
    positions[i * 3] = x;
    positions[i * 3 + 1] = y;
    positions[i * 3 + 2] = z;
  };
  for (let i = 0; i < count; i += 1) {
    const kind = kinds[i];
    if (kind === 'folder') {
      const acc = centroidByDomain.get(domains[i]);
      if (acc) clampHub(i, acc);
    } else if (kind === 'topic') {
      const linked = topicCentroids.get(i);
      const acc = linked ?? centroidByDomain.get(domains[i]);
      if (acc) clampHub(i, acc);
    }
  }

  return {
    count,
    ids,
    positions,
    colors,
    hdr,
    sizes,
    phases,
    regions,
    hemispheres,
    domains,
    domainLabels,
    domainCount,
    domainRegions,
    domainHemispheres,
    pointSize,
    indexById,
    scaffold,
  };
}

// ---------------------------------------------------------------------------
// White-matter synaptic fiber tracts
// ---------------------------------------------------------------------------

export interface BrainTractOptions {
  /** Hard GPU budget on fiber curves (default 1100). */
  maxTracts?: number;
  /** Quadratic Bezier tessellation per tract (default 14). */
  segments?: number;
  /** Active/focused/traced node ids whose links must be represented first. */
  priorityIds?: Iterable<string> | null;
  activeId?: string | null;
}

export interface BrainSynapticTracts {
  /** LineSegments vertices xyz (2 * segments per tract). */
  positions: Float32Array;
  /** 0..1 along each curve per line vertex. */
  progresses: Float32Array;
  /** Per-tract phase (0..1) per line vertex, for travelling GLSL pulses. */
  phases: Float32Array;
  /** 1 = priority tract, ~0.45 = ambient tract, per line vertex. */
  intensities: Float32Array;
  /** rgb per line vertex, blended from endpoint domain colors. */
  colors: Float32Array;
  /** Quadratic Bezier control triplets for travelling pulse packets. */
  pulseStarts: Float32Array;
  pulseControls: Float32Array;
  pulseEnds: Float32Array;
  pulsePhases: Float32Array;
  pulseColors: Float32Array;
  pulseIntensities: Float32Array;
  tractCount: number;
  lineVertexCount: number;
  pulseCount: number;
  segmentCount: number;
}

interface TractCandidate {
  a: number;
  b: number;
  priority: boolean;
  active: boolean;
  both: boolean;
  hash: number;
}

function emptyTracts(segmentCount: number): BrainSynapticTracts {
  return {
    positions: new Float32Array(0),
    progresses: new Float32Array(0),
    phases: new Float32Array(0),
    intensities: new Float32Array(0),
    colors: new Float32Array(0),
    pulseStarts: new Float32Array(0),
    pulseControls: new Float32Array(0),
    pulseEnds: new Float32Array(0),
    pulsePhases: new Float32Array(0),
    pulseColors: new Float32Array(0),
    pulseIntensities: new Float32Array(0),
    tractCount: 0,
    lineVertexCount: 0,
    pulseCount: 0,
    segmentCount,
  };
}

/**
 * Builds curved sub-cortical arcs (quadratic Beziers arched toward the brain
 * center / corpus callosum) between linked nodes. Tracts are capped for the
 * GPU budget; priority, active and traced links are always considered first,
 * then ambient links are sampled evenly across the remaining list so giant
 * vaults stay well distributed and O(links) in time.
 */
export function buildSynapticTracts(
  placement: BrainNotePlacement,
  links: BrainLinkInput[] | null | undefined,
  options: BrainTractOptions = {},
): BrainSynapticTracts {
  const segments = clamp(Math.floor(options.segments ?? 14), 1, 64);
  const maxTracts = Math.max(0, Math.floor(options.maxTracts ?? 1100));
  const linkList = Array.isArray(links) ? links : [];
  if (
    !placement ||
    placement.count < 2 ||
    linkList.length === 0 ||
    maxTracts === 0
  ) {
    return emptyTracts(segments);
  }

  const indexById = placement.indexById;
  const ids = placement.ids;
  let lowerIndex: Map<string, number> | null = null;
  const resolve = (value: BrainLinkInput['source'] | BrainLinkInput['target']): number => {
    const raw = endpointId(value);
    if (!raw) return -1;
    const direct = indexById.get(raw);
    if (direct !== undefined) return direct;
    if (!lowerIndex) {
      lowerIndex = new Map();
      for (const [key, idx] of indexById) {
        const lower = key.toLowerCase();
        if (!lowerIndex.has(lower)) lowerIndex.set(lower, idx);
      }
    }
    return lowerIndex.get(raw.toLowerCase()) ?? -1;
  };

  const prioritySet = new Set<string>();
  if (options.priorityIds) {
    for (const id of options.priorityIds) prioritySet.add(String(id));
  }
  const activeId = options.activeId ? String(options.activeId) : null;

  const prioritize = (a: number, b: number): { priority: boolean; active: boolean; both: boolean } => {
    const idA = ids[a] ?? '';
    const idB = ids[b] ?? '';
    const pa = prioritySet.has(idA);
    const pb = prioritySet.has(idB);
    const active = activeId !== null && (activeId === idA || activeId === idB);
    return { priority: pa || pb || active, active, both: pa && pb };
  };

  const pairHash = (a: number, b: number): number =>
    hash01(Math.min(a, b) + 1, Math.max(a, b) * 31 + 7);

  // Pass 1: collect priority links and count ambient links.
  const seenPrimary = new Set<string>();
  const priorityCandidates: TractCandidate[] = [];
  const priorityCap = maxTracts * 4;
  let ambientTotal = 0;
  for (let l = 0; l < linkList.length; l += 1) {
    const link = linkList[l];
    if (!link || link.kind === 'contains') continue;
    const rawA = resolve(link.source);
    const rawB = resolve(link.target);
    if (rawA < 0 || rawB < 0 || rawA === rawB) continue;
    const lo = Math.min(rawA, rawB);
    const hi = Math.max(rawA, rawB);
    const key = `${lo}|${hi}`;
    if (seenPrimary.has(key)) continue;
    seenPrimary.add(key);
    const state = prioritize(lo, hi);
    if (state.priority) {
      if (priorityCandidates.length < priorityCap) {
        priorityCandidates.push({
          a: lo,
          b: hi,
          priority: true,
          active: state.active,
          both: state.both,
          hash: pairHash(lo, hi),
        });
      }
    } else {
      ambientTotal += 1;
    }
  }

  priorityCandidates.sort(
    (x, y) =>
      Number(y.active) - Number(x.active) ||
      Number(y.both) - Number(x.both) ||
      x.hash - y.hash,
  );

  const chosen: TractCandidate[] = priorityCandidates.slice(0, maxTracts);
  // Pass 1 is complete; release its dedupe table before scanning again.
  seenPrimary.clear();

  // Pass 2: fill remaining slots with an evenly strided ambient sample.
  const remainingSlots = maxTracts - chosen.length;
  if (remainingSlots > 0 && ambientTotal > 0) {
    const targets: number[] = [];
    const take = Math.min(remainingSlots, ambientTotal);
    for (let k = 0; k < take; k += 1) {
      targets.push(Math.floor(((k + 0.5) * ambientTotal) / take));
    }
    let targetIdx = 0;
    let ambientSeen = 0;
    const seenSecondary = new Set<string>();
    for (let l = 0; l < linkList.length && targetIdx < targets.length; l += 1) {
      const link = linkList[l];
      if (!link || link.kind === 'contains') continue;
      const rawA = resolve(link.source);
      const rawB = resolve(link.target);
      if (rawA < 0 || rawB < 0 || rawA === rawB) continue;
      const lo = Math.min(rawA, rawB);
      const hi = Math.max(rawA, rawB);
      const key = `${lo}|${hi}`;
      if (seenSecondary.has(key)) continue;
      seenSecondary.add(key);
      if (prioritize(lo, hi).priority) continue;
      while (targetIdx < targets.length && targets[targetIdx] === ambientSeen) {
        chosen.push({
          a: lo,
          b: hi,
          priority: false,
          active: false,
          both: false,
          hash: pairHash(lo, hi),
        });
        targetIdx += 1;
      }
      ambientSeen += 1;
    }
  }

  const tractCount = chosen.length;
  if (tractCount === 0) return emptyTracts(segments);

  const vertsPerTract = segments * 2;
  const lineVertexCount = tractCount * vertsPerTract;
  const positions = new Float32Array(lineVertexCount * 3);
  const progresses = new Float32Array(lineVertexCount);
  const phases = new Float32Array(lineVertexCount);
  const intensities = new Float32Array(lineVertexCount);
  const colors = new Float32Array(lineVertexCount * 3);
  const pulseStarts = new Float32Array(tractCount * 3);
  const pulseControls = new Float32Array(tractCount * 3);
  const pulseEnds = new Float32Array(tractCount * 3);
  const pulsePhases = new Float32Array(tractCount);
  const pulseColors = new Float32Array(tractCount * 3);
  const pulseIntensities = new Float32Array(tractCount);

  const p = placement.positions;
  const c = placement.colors;
  let v = 0;

  for (let t = 0; t < tractCount; t += 1) {
    const tract = chosen[t];
    const ai = tract.a * 3;
    const bi = tract.b * 3;
    const ax = p[ai];
    const ay = p[ai + 1];
    const az = p[ai + 2];
    const bx = p[bi];
    const by = p[bi + 1];
    const bz = p[bi + 2];
    const dist = Math.hypot(bx - ax, by - ay, bz - az) || 1e-4;
    const mx = (ax + bx) * 0.5;
    const my = (ay + by) * 0.5;
    const mz = (az + bz) * 0.5;

    // Arches inward through sub-cortex / corpus callosum toward the center.
    const arch = clamp(0.26 + dist * 0.17, 0.26, 0.56) * smoothstep(0.03, 0.42, dist);
    const wobble = 0.06 * arch;
    const cx = mx + (0 - mx) * arch + (hash01(t, 571) - 0.5) * wobble;
    const cy = my + (-0.1 - my) * arch + (hash01(t, 577) - 0.5) * wobble;
    const cz = mz + (0 - mz) * arch + (hash01(t, 587) - 0.5) * wobble;

    const phase = hash01(tract.a + 17, tract.b * 3 + 11);
    const intensity = tract.priority
      ? 1.0
      : 0.42 + 0.1 * hash01(tract.a, tract.b + 29);

    const ar = c[ai];
    const ag = c[ai + 1];
    const ab = c[ai + 2];
    const br = c[bi];
    const bg = c[bi + 1];
    const bb = c[bi + 2];

    for (let j = 0; j < segments; j += 1) {
      const t0 = j / segments;
      const t1 = (j + 1) / segments;
      for (let end = 0; end < 2; end += 1) {
        const u = end === 0 ? t0 : t1;
        const inv = 1 - u;
        const w0 = inv * inv;
        const w1 = 2 * inv * u;
        const w2 = u * u;
        positions[v * 3] = w0 * ax + w1 * cx + w2 * bx;
        positions[v * 3 + 1] = w0 * ay + w1 * cy + w2 * by;
        positions[v * 3 + 2] = w0 * az + w1 * cz + w2 * bz;
        progresses[v] = u;
        phases[v] = phase;
        intensities[v] = intensity;
        colors[v * 3] = ar + (br - ar) * u;
        colors[v * 3 + 1] = ag + (bg - ag) * u;
        colors[v * 3 + 2] = ab + (bb - ab) * u;
        v += 1;
      }
    }

    pulseStarts[t * 3] = ax;
    pulseStarts[t * 3 + 1] = ay;
    pulseStarts[t * 3 + 2] = az;
    pulseControls[t * 3] = cx;
    pulseControls[t * 3 + 1] = cy;
    pulseControls[t * 3 + 2] = cz;
    pulseEnds[t * 3] = bx;
    pulseEnds[t * 3 + 1] = by;
    pulseEnds[t * 3 + 2] = bz;
    pulsePhases[t] = phase;
    pulseColors[t * 3] = (ar + br) * 0.5;
    pulseColors[t * 3 + 1] = (ag + bg) * 0.5;
    pulseColors[t * 3 + 2] = (ab + bb) * 0.5;
    pulseIntensities[t] = intensity;
  }

  return {
    positions,
    progresses,
    phases,
    intensities,
    colors,
    pulseStarts,
    pulseControls,
    pulseEnds,
    pulsePhases,
    pulseColors,
    pulseIntensities,
    tractCount,
    lineVertexCount,
    pulseCount: tractCount,
    segmentCount: segments,
  };
}
