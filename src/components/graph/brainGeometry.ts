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

export const MIN_BRAIN_POINT_SIZE = 1.15;
export const MAX_BRAIN_POINT_SIZE = 10.5;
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

/**
 * Pure anatomical lobe envelope for one hemisphere-local unit direction.
 * Returns the signed cortical surface point `[x, y, z]` (x already includes
 * the longitudinal fissure medial wall) without gyri/sulci displacement or
 * micro-jitter. Shared by scaffold generation and the containment clamp so
 * notes and hubs always stay inside the exact cortical silhouette.
 */
export function corticalEnvelopePoint(
  ux: number,
  uy: number,
  uz: number,
): [number, number, number] {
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

  // Longitudinal fissure with organic medial curvature.
  const medial = FISSURE_HALF + medialCurve(py, pz);
  let x = sx * (medial + Math.max(0, px));
  x = sx > 0 ? Math.max(x, FISSURE_HALF) : Math.min(x, -FISSURE_HALF);
  return [x, py, pz];
}

/** Medial-wall half-width at (y, z): fissure minimum + organic curvature. */
export function corticalMedialWall(y: number, z: number): number {
  return FISSURE_HALF + medialCurve(y, z);
}

/**
 * Measures how far a coordinate sits from the local medial wall relative to
 * the anatomical cortical envelope. A contained note/hub has `radialDist` at
 * or below `maxRadialScale * envelopeDist` (0.95 notes, 0.90 hubs).
 */
export function measureCorticalContainment(
  x: number,
  y: number,
  z: number,
  hemisphere: number,
): { radialDist: number; envelopeDist: number; ratio: number } {
  const sx = hemisphere === 1 ? 1 : -1;
  const medial = corticalMedialWall(y, z);
  const lx = Math.max(0, Math.abs(x) - medial);
  const dx = (sx * lx) / RX;
  const dy = y / RY;
  const dz = z / RZ;
  const dirLength = Math.hypot(dx, dy, dz) || 1;
  const [ex, ey, ez] = corticalEnvelopePoint(dx / dirLength, dy / dirLength, dz / dirLength);
  const radialDist = Math.hypot(lx, y, z);
  const envelopeDist = Math.hypot(Math.abs(ex) - medial, ey, ez);
  return {
    radialDist,
    envelopeDist,
    ratio: envelopeDist > 0 ? radialDist / envelopeDist : Infinity,
  };
}

/**
 * Clamps an arbitrary note/hub coordinate inside the anatomical cortical
 * shell (hemisphere side + medial fissure clearance + radial envelope). The
 * radial vector is measured from the local medial wall origin `(sx*medial,0,0)`
 * and smoothly scaled to `maxRadialScale` of the cortical envelope.
 */
export function clampInsideBrainShell(
  x: number,
  y: number,
  z: number,
  hemisphere: number,
  minSide: number,
  maxRadialScale = 0.95,
): [number, number, number] {
  const sx = hemisphere === 1 ? 1 : -1;
  let px = sx * Math.abs(x);
  let py = y;
  let pz = z;

  // Enforce hemisphere sign and medial fissure clearance up front.
  const startMedial = corticalMedialWall(py, pz);
  const startWall = Math.max(minSide, FISSURE_HALF, startMedial);
  if (Math.abs(px) < startWall) px = sx * startWall;

  for (let pass = 0; pass < 4; pass += 1) {
    const medial = corticalMedialWall(py, pz);
    const wall = Math.max(minSide, FISSURE_HALF, medial);
    let absX = Math.abs(px);
    if (absX < wall) absX = wall;
    let lx = Math.max(0, absX - medial);
    if (lx < 1e-6) {
      lx = 1e-6;
      absX = medial + lx;
    }
    px = sx * absX;

    const dx = (sx * lx) / RX;
    const dy = py / RY;
    const dz = pz / RZ;
    const dirLength = Math.hypot(dx, dy, dz) || 1;
    const [ex, ey, ez] = corticalEnvelopePoint(dx / dirLength, dy / dirLength, dz / dirLength);
    const envelopeRadius = Math.hypot(Math.abs(ex) - medial, ey, ez);
    const radius = Math.hypot(lx, py, pz);
    if (!(envelopeRadius > 0) || radius <= maxRadialScale * envelopeRadius + 1e-9) break;

    const scale = (maxRadialScale * envelopeRadius) / radius;
    const nextLx = lx * scale;
    py *= scale;
    pz *= scale;
    const nextMedial = corticalMedialWall(py, pz);
    const nextWall = Math.max(minSide, FISSURE_HALF, nextMedial);
    px = sx * Math.max(nextMedial + nextLx, nextWall);
  }

  return [px, py, pz];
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

    // Pure anatomical lobe envelope (shared with the containment clamp).
    const [envelopeX, envelopeY, envelopeZ] = corticalEnvelopePoint(ux, uy, uz);
    const envelopeMedial = FISSURE_HALF + medialCurve(envelopeY, envelopeZ);
    let px = Math.max(0, Math.abs(envelopeX) - envelopeMedial);
    let py = envelopeY;
    let pz = envelopeZ;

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

export interface BrainExposure {
  /** 0 at <= 10 notes -> 1 at 1,000,000+ notes. */
  densityLog: number;
  /** 1.0 -> 0.07: scales additive energy down to prevent whiteout. */
  energyScale: number;
  /** 0.48 -> 0.10: keeps domain hues colourful instead of blowing out white. */
  whiteHot: number;
  /** 1.38 hard per-fragment ceiling. */
  hdrPeak: number;
  /** 0.82 -> 0.32 (0 when bioluminescence is off). */
  bloomStrength: number;
  /** 0.52 -> 0.36. */
  bloomRadius: number;
  /** 0.28 -> 0.62. */
  bloomThreshold: number;
  /** 1.0 -> 0.78. */
  toneMappingExposure: number;
}

/**
 * Density-compensated exposure model for the 3D brain (and Regular 3D bloom).
 * Small vaults keep lush HDR glow and bloom; as note counts climb toward
 * 1,000,000 the additive energy, white-hot cores and bloom strength fall so
 * the cortex never washes out into a flat white cloud.
 */
export function computeBrainExposure(
  noteCount: number,
  bioluminescence: boolean,
): BrainExposure {
  const safeCount = Number.isFinite(noteCount) ? Math.max(0, noteCount) : 0;
  const densityLog = clamp(
    Math.log10(Math.max(10, safeCount) / 10) / Math.log10(1_000_000 / 10),
    0,
    1,
  );
  const energyScale = lerp(1.0, 0.07, densityLog);
  const whiteHot = lerp(0.48, 0.1, densityLog);
  const bloomStrength = bioluminescence ? lerp(0.82, 0.32, densityLog) : 0;
  const bloomRadius = lerp(0.52, 0.36, densityLog);
  const bloomThreshold = lerp(0.28, 0.62, densityLog);
  const toneMappingExposure = lerp(1.0, 0.78, densityLog);
  return {
    densityLog,
    energyScale,
    whiteHot,
    hdrPeak: 1.38,
    bloomStrength,
    bloomRadius,
    bloomThreshold,
    toneMappingExposure,
  };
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
  /** Node kind per placement index ('note' | 'folder' | 'topic' | ...). */
  kinds: string[];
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
  /** Normalized effective accent color used for notes, note links and pulses. */
  accentColor: string;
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

function cellKey(ix: number, iy: number, iz: number): number {
  // Cell coordinates stay tiny (roughly -20..20), so offsetting by 1024 gives
  // a collision-free integer key inside the safe JS integer range.
  return (ix + 1024) * 4194304 + (iy + 1024) * 2048 + (iz + 1024);
}

/**
 * Fast deterministic 3D separation relaxation for small vaults. A spatial hash
 * keeps each iteration near O(n) (checking only adjacent cells), capped at 12
 * iterations, while every moved note stays inside its hemisphere, the
 * longitudinal fissure exclusion zone and the brain envelope.
 */
function relaxNoteSpacing(
  positions: Float32Array,
  hemispheres: Uint8Array,
  indices: number[],
  minSep: number,
  minSide: number,
): void {
  const n = indices.length;
  if (n < 2 || !(minSep > 0)) return;
  const minSep2 = minSep * minSep;
  const cellSize = minSep;
  const deltas = new Float32Array(n * 3);
  const maxIterations = 12;

  for (let iter = 0; iter < maxIterations; iter += 1) {
    const grid = new Map<number, number[]>();
    for (let k = 0; k < n; k += 1) {
      const i = indices[k];
      const ix = Math.floor(positions[i * 3] / cellSize);
      const iy = Math.floor(positions[i * 3 + 1] / cellSize);
      const iz = Math.floor(positions[i * 3 + 2] / cellSize);
      const key = cellKey(ix, iy, iz);
      const bucket = grid.get(key);
      if (bucket) bucket.push(k);
      else grid.set(key, [k]);
    }

    deltas.fill(0);
    let overlapped = false;

    for (let k = 0; k < n; k += 1) {
      const i = indices[k];
      const px = positions[i * 3];
      const py = positions[i * 3 + 1];
      const pz = positions[i * 3 + 2];
      const ix = Math.floor(px / cellSize);
      const iy = Math.floor(py / cellSize);
      const iz = Math.floor(pz / cellSize);
      // Visit only the positive half of the 27-cell neighbourhood plus the
      // current cell (so every unordered pair is handled exactly once).
      for (let ox = 0; ox <= 1; ox += 1) {
        for (let oy = ox === 0 ? 0 : -1; oy <= 1; oy += 1) {
          for (let oz = ox === 0 && oy === 0 ? 0 : -1; oz <= 1; oz += 1) {
            const bucket = grid.get(cellKey(ix + ox, iy + oy, iz + oz));
            if (!bucket) continue;
            for (let b = 0; b < bucket.length; b += 1) {
              const jk = bucket[b];
              if (jk === k) continue;
              if (ox === 0 && oy === 0 && oz === 0 && jk < k) continue;
              const j = indices[jk];
              let dx = positions[j * 3] - px;
              let dy = positions[j * 3 + 1] - py;
              let dz = positions[j * 3 + 2] - pz;
              let d2 = dx * dx + dy * dy + dz * dz;
              if (d2 >= minSep2) continue;
              overlapped = true;
              let dist = Math.sqrt(d2);
              if (dist < 1e-5) {
                // Deterministic escape direction for coincident points.
                dx = hash01(i + 1, j + 101) - 0.5;
                dy = hash01(i + 7, j + 211) - 0.5;
                dz = hash01(i + 13, j + 307) - 0.5;
                dist = Math.hypot(dx, dy, dz);
                if (dist < 1e-5) {
                  dx = 1;
                  dy = 0.37;
                  dz = -0.23;
                  dist = Math.hypot(dx, dy, dz);
                }
              }
              const push = (minSep - Math.min(Math.sqrt(d2), minSep)) * 0.5;
              const nx = dx / dist;
              const ny = dy / dist;
              const nz = dz / dist;
              deltas[k * 3] -= nx * push;
              deltas[k * 3 + 1] -= ny * push;
              deltas[k * 3 + 2] -= nz * push;
              deltas[jk * 3] += nx * push;
              deltas[jk * 3 + 1] += ny * push;
              deltas[jk * 3 + 2] += nz * push;
            }
          }
        }
      }
    }

    if (!overlapped) break;

    for (let k = 0; k < n; k += 1) {
      const i = indices[k];
      const [x, y, z] = clampInsideBrainShell(
        positions[i * 3] + deltas[k * 3],
        positions[i * 3 + 1] + deltas[k * 3 + 1],
        positions[i * 3 + 2] + deltas[k * 3 + 2],
        hemispheres[i],
        minSide,
        0.95,
      );
      positions[i * 3] = x;
      positions[i * 3 + 1] = y;
      positions[i * 3 + 2] = z;
    }
  }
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
  const indexByLowerId = new Map<string, number>();
  const titleIndex = new Map<string, number>();
  const duplicateTitles = new Set<string>();
  const kinds: Array<string> = new Array(count);

  for (let i = 0; i < count; i += 1) {
    const node = nodeList[i] ?? ({ id: '' } as BrainNodeInput);
    const id = String(node.id ?? node.title ?? '');
    ids[i] = id;
    kinds[i] = String(node.kind ?? 'note');
    indexById.set(id, i);
    const lowerId = id.toLowerCase();
    if (!indexByLowerId.has(lowerId)) indexByLowerId.set(lowerId, i);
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
    const lower = id.toLowerCase();
    const titleMatch = titleIndex.get(lower);
    if (titleMatch !== undefined) return titleMatch;
    return indexByLowerId.get(lower) ?? -1;
  };

  const emptyResult = (): BrainNotePlacement => ({
    count: 0,
    ids: [],
    kinds: [],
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
    accentColor: accent,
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
    // Keep the domain hue tightly clustered around the effective accent (±18°)
    // so the brain visibly matches the user's chosen accent color.
    const hue = (baseHsv.h + (hash01(hash, 3) - 0.5) * 36 + 360) % 360;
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
  const domainTotals = new Uint32Array(domainCount);
  for (let i = 0; i < count; i += 1) {
    const dIdx = domainIndexByKey.get(domainKeyByIndex[i]) ?? 0;
    domainTotals[dIdx] += 1;
  }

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
      // Stratify each domain's notes across the whole lobe pool (wider
      // coverage instead of a tiny slice), rotated by the domain seed so
      // domains sharing a lobe slot interleave without clumping.
      const domainSize = Math.max(1, domainTotals[dIdx]);
      const sequence = (domainSeeds[dIdx] + (localSeq + 0.5) / domainSize) % 1;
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

    // Never cross the longitudinal fissure or leave the anatomical brain shell.
    const [shellX, shellY, shellZ] = clampInsideBrainShell(x, y, z, hemi, minSide, 0.95);
    x = shellX;
    y = shellY;
    z = shellZ;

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
      const emerald =
        hash01(hashString(ids[i] || String(node.tag ?? node.title ?? 'topic')), 23) >= 0.5;
      const [tr, tg, tb] = hexToRgb01(emerald ? '#10b981' : '#2dd4bf');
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

  // ── Small-vault separation relaxation ─────────────────────────────────────
  // Small/medium vaults get a fast deterministic local 3D separation pass so
  // notes open cleanly spread across their lobes instead of clumping.
  if (count <= 600 && count > 1) {
    const noteIndices: number[] = [];
    for (let i = 0; i < count; i += 1) {
      const kind = kinds[i];
      if (kind !== 'folder' && kind !== 'topic') noteIndices.push(i);
    }
    const minSep = clamp(0.42 / Math.cbrt(Math.max(1, count / 12)), 0.08, 0.42);
    relaxNoteSpacing(positions, hemispheres, noteIndices, minSep, minSide);
  }

  // ── Hub anchoring ─────────────────────────────────────────────────────────
  // Folder hubs belong to their domain cluster; topic hubs belong to the notes
  // they tag (falling back to their domain cluster). Each hub is offset
  // 0.22..0.30 units along the local cortical normal + a deterministic
  // golden-angle tangent so every folder/topic star is visibly distinct from
  // its child notes and every connecting tract arc is legible.
  const domainMembers: number[][] = Array.from({ length: domainCount }, () => []);
  for (let i = 0; i < count; i += 1) {
    if (kinds[i] !== 'note') continue;
    domainMembers[domains[i]].push(i);
  }
  const centroidOf = (members: number[] | undefined) => {
    if (!members || members.length === 0) return null;
    let x = 0;
    let y = 0;
    let z = 0;
    for (let m = 0; m < members.length; m += 1) {
      const idx = members[m];
      x += positions[idx * 3];
      y += positions[idx * 3 + 1];
      z += positions[idx * 3 + 2];
    }
    return { x, y, z, n: members.length };
  };
  const domainCentroids = domainMembers.map((members) => centroidOf(members));
  const topicMembers = new Map<number, number[]>();
  const topicMemberSeen = new Set<string>();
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
    const seenKey = `${topicIdx}:${noteIdx}`;
    if (topicMemberSeen.has(seenKey)) continue;
    topicMemberSeen.add(seenKey);
    const list = topicMembers.get(topicIdx);
    if (list) list.push(noteIdx);
    else topicMembers.set(topicIdx, [noteIdx]);
  }

  const minFissureEdge = scaffold.fissureWidth;
  const clampHubCoords = (
    x: number,
    y: number,
    z: number,
    hemisphere: number,
  ): [number, number, number] =>
    clampInsideBrainShell(x, y, z, hemisphere, minFissureEdge, 0.94);
  const membersMinDistance = (x: number, y: number, z: number, members: number[]): number => {
    let minD = Infinity;
    for (let m = 0; m < members.length; m += 1) {
      const idx = members[m];
      const d = Math.hypot(
        positions[idx * 3] - x,
        positions[idx * 3 + 1] - y,
        positions[idx * 3 + 2] - z,
      );
      if (d < minD) minD = d;
    }
    return minD;
  };
  const placedHubs: Array<{ x: number; y: number; z: number }> = [];
  const previousHubsMinDistance = (x: number, y: number, z: number): number => {
    let minD = Infinity;
    for (let h = 0; h < placedHubs.length; h += 1) {
      const p = placedHubs[h];
      const d = Math.hypot(p.x - x, p.y - y, p.z - z);
      if (d < minD) minD = d;
    }
    return minD;
  };
  const offsetHub = (
    i: number,
    centroid: { x: number; y: number; z: number; n: number },
    members: number[],
  ) => {
    if (!centroid || centroid.n <= 0) return;
    const cx = centroid.x / centroid.n;
    const cy = centroid.y / centroid.n;
    const cz = centroid.z / centroid.n;

    // Local cortical normal: ellipsoid gradient at the cluster centroid.
    let nx = cx / (RX * RX);
    let ny = cy / (RY * RY);
    let nz = cz / (RZ * RZ);
    let nLen = Math.hypot(nx, ny, nz);
    if (nLen < 1e-6) {
      nx = 0;
      ny = 1;
      nz = 0;
      nLen = 1;
    }
    nx /= nLen;
    ny /= nLen;
    nz /= nLen;

    // Orthonormal tangent basis around the normal.
    let ax = 0;
    let ay = 1;
    let az = 0;
    if (Math.abs(ny) > 0.9) {
      ax = 1;
      ay = 0;
      az = 0;
    }
    let t1x = ny * az - nz * ay;
    let t1y = nz * ax - nx * az;
    let t1z = nx * ay - ny * ax;
    let t1Len = Math.hypot(t1x, t1y, t1z);
    if (t1Len < 1e-6) {
      t1x = 1;
      t1y = 0;
      t1z = 0;
      t1Len = 1;
    }
    t1x /= t1Len;
    t1y /= t1Len;
    t1z /= t1Len;
    const t2x = ny * t1z - nz * t1y;
    const t2y = nz * t1x - nx * t1z;
    const t2z = nx * t1y - ny * t1x;

    const offsetDist = 0.22 + 0.08 * hash01(i, 907);
    const baseTheta =
      (hash01(hashString(ids[i] || String(i)), 31) * GOLDEN_CONJUGATE +
        i * GOLDEN_CONJUGATE) *
      TWO_PI;
    const normalShare = 0.62 + 0.18 * hash01(i, 911);
    const minCentroidDistance = 0.185;

    // Offset hubs inward first so folder/topic stars sit inside the
    // sub-cortical white matter instead of floating outside the cortex. The
    // final tangent-dominant pass recovers the centroid offset when an inward
    // radial move is compressed by the fissure wall or cortical shell clamp.
    const passes: Array<{ normalSign: number; share: number; thetaOffset: number; count: number }> = [
      { normalSign: -1, share: normalShare, thetaOffset: 0, count: 5 },
      { normalSign: -0.35, share: normalShare, thetaOffset: Math.PI * 0.37, count: 5 },
      { normalSign: -0.6, share: Math.min(normalShare, 0.3), thetaOffset: Math.PI * 0.61, count: 8 },
    ];

    let chosen: [number, number, number] | null = null;
    let bestCandidate: [number, number, number] | null = null;
    let bestScore = -Infinity;
    for (let passIndex = 0; passIndex < passes.length && !chosen; passIndex += 1) {
      const pass = passes[passIndex];
      const tangentShare = Math.sqrt(Math.max(0, 1 - pass.share * pass.share));
      for (let attempt = 0; attempt < pass.count && !chosen; attempt += 1) {
        const theta = baseTheta + attempt * (TWO_PI / pass.count) + pass.thetaOffset;
        const ct = Math.cos(theta);
        const st = Math.sin(theta);
        let dx = nx * pass.share * pass.normalSign + (t1x * ct + t2x * st) * tangentShare;
        let dy = ny * pass.share * pass.normalSign + (t1y * ct + t2y * st) * tangentShare;
        let dz = nz * pass.share * pass.normalSign + (t1z * ct + t2z * st) * tangentShare;
        const dLen = Math.hypot(dx, dy, dz) || 1;
        dx /= dLen;
        dy /= dLen;
        dz /= dLen;
        const cand = clampHubCoords(
          cx + dx * offsetDist,
          cy + dy * offsetDist,
          cz + dz * offsetDist,
          hemispheres[i],
        );
        const childMin =
          members.length > 0 ? membersMinDistance(cand[0], cand[1], cand[2], members) : Infinity;
        const hubMin = previousHubsMinDistance(cand[0], cand[1], cand[2]);
        const centroidDist = Math.hypot(cand[0] - cx, cand[1] - cy, cand[2] - cz);
        if (centroidDist >= minCentroidDistance && childMin >= 0.18 && hubMin >= 0.1) {
          chosen = cand;
          break;
        }
        // Prefer candidates that meet the hub-centroid offset target, then
        // maximize the smaller of centroid and child clearance so each hub
        // stays distinct from its cluster and its notes.
        const score =
          Math.min(centroidDist, childMin) +
          (centroidDist >= minCentroidDistance ? 1 : 0) +
          Math.min(hubMin, 0.25) * 0.001;
        if (score > bestScore) {
          bestScore = score;
          bestCandidate = cand;
        }
      }
    }
    const finalPos = chosen ?? bestCandidate;
    if (!finalPos) return;
    positions[i * 3] = finalPos[0];
    positions[i * 3 + 1] = finalPos[1];
    positions[i * 3 + 2] = finalPos[2];
    placedHubs.push({ x: finalPos[0], y: finalPos[1], z: finalPos[2] });
  };

  for (let i = 0; i < count; i += 1) {
    const kind = kinds[i];
    if (kind !== 'folder' && kind !== 'topic') continue;
    let members: number[] | undefined;
    if (kind === 'topic') {
      const linked = topicMembers.get(i);
      if (linked && linked.length > 0) members = linked;
    }
    if (!members || members.length === 0) members = domainMembers[domains[i]];
    const centroid = centroidOf(members) ?? domainCentroids[domains[i]];
    if (!centroid) {
      const [x, y, z] = clampHubCoords(
        positions[i * 3],
        positions[i * 3 + 1],
        positions[i * 3 + 2],
        hemispheres[i],
      );
      positions[i * 3] = x;
      positions[i * 3 + 1] = y;
      positions[i * 3 + 2] = z;
      placedHubs.push({ x, y, z });
      continue;
    }
    offsetHub(i, centroid, members ?? []);
  }

  return {
    count,
    ids,
    kinds,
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
    accentColor: accent,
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
  /** Canonical normalized endpoint-pair keys (a|b) for active trace links. */
  priorityPairs?: Iterable<string> | null;
  activeId?: string | null;
}

export interface BrainSynapticTracts {
  /** LineSegments vertices xyz (2 * segments per tract). */
  positions: Float32Array;
  /** 0..1 along each curve per line vertex. */
  progresses: Float32Array;
  /** Per-tract phase (0..1) per line vertex, for travelling GLSL pulses. */
  phases: Float32Array;
  /** 1 = priority; ambient ~0.48 wiki / ~0.52 folder / ~0.58 topic. */
  intensities: Float32Array;
  /** rgb per line vertex: blended domain colors, or folder/topic tints. */
  colors: Float32Array;
  /** Quadratic Bezier control triplets for travelling pulse packets. */
  pulseStarts: Float32Array;
  pulseControls: Float32Array;
  pulseEnds: Float32Array;
  pulsePhases: Float32Array;
  pulseColors: Float32Array;
  pulseIntensities: Float32Array;
  /**
   * Screen-space quad ribbon geometry (2 side vertices per sample point along
   * each Bezier tract) for constant, proportional WebGL2 link thickness.
   */
  ribbonPositions: Float32Array;
  /** Unit 3D tangent per ribbon vertex (used by the vertex shader). */
  ribbonTangents: Float32Array;
  /** `-1` or `+1` across the ribbon width per ribbon vertex. */
  ribbonSides: Float32Array;
  ribbonProgresses: Float32Array;
  ribbonPhases: Float32Array;
  ribbonIntensities: Float32Array;
  ribbonColors: Float32Array;
  /** Indexed triangle list (2 triangles per tessellated segment). */
  ribbonIndices: Uint32Array;
  tractCount: number;
  lineVertexCount: number;
  ribbonVertexCount: number;
  ribbonIndexCount: number;
  pulseCount: number;
  segmentCount: number;
}

type TractKind = 'wiki' | 'contains' | 'topic';

const TRACT_FOLDER_TINTS = [hexToRgb01('#a855f7'), hexToRgb01('#8b5cf6')] as const;
const TRACT_TOPIC_TINTS = [hexToRgb01('#2dd4bf'), hexToRgb01('#10b981')] as const;

/** Canonical normalized pair key matching traceGlow link keys. */
function normalizedPairKey(a: string, b: string): string {
  const left = String(a ?? '').toLowerCase().replace(/\\/g, '/').replace(/\.md$/, '').trim();
  const right = String(b ?? '').toLowerCase().replace(/\\/g, '/').replace(/\.md$/, '').trim();
  return left < right ? `${left}|${right}` : `${right}|${left}`;
}

interface TractCandidate {
  a: number;
  b: number;
  priority: boolean;
  active: boolean;
  both: boolean;
  hash: number;
  kind: TractKind;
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
    ribbonPositions: new Float32Array(0),
    ribbonTangents: new Float32Array(0),
    ribbonSides: new Float32Array(0),
    ribbonProgresses: new Float32Array(0),
    ribbonPhases: new Float32Array(0),
    ribbonIntensities: new Float32Array(0),
    ribbonColors: new Float32Array(0),
    ribbonIndices: new Uint32Array(0),
    tractCount: 0,
    lineVertexCount: 0,
    ribbonVertexCount: 0,
    ribbonIndexCount: 0,
    pulseCount: 0,
    segmentCount,
  };
}

/**
 * Builds curved sub-cortical arcs (quadratic Beziers arched toward the brain
 * center / corpus callosum) between linked nodes, including note wikilinks,
 * folder (contains) edges and topic edges. Tracts are capped for the GPU
 * budget; priority, active and traced links are always considered first, then
 * ambient slots are filled with a balanced sample across all three edge kinds
 * so giant vaults stay well distributed and O(links) in time.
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
  const priorityPairSet = new Set<string>();
  if (options.priorityPairs) {
    for (const pair of options.priorityPairs) priorityPairSet.add(String(pair));
  }
  const activeId = options.activeId ? String(options.activeId) : null;

  const prioritize = (a: number, b: number): { priority: boolean; active: boolean; both: boolean } => {
    const idA = ids[a] ?? '';
    const idB = ids[b] ?? '';
    const pa = prioritySet.has(idA);
    const pb = prioritySet.has(idB);
    const active = activeId !== null && (activeId === idA || activeId === idB);
    const tracedLink =
      priorityPairSet.size > 0 && priorityPairSet.has(normalizedPairKey(idA, idB));
    return { priority: pa || pb || active || tracedLink, active, both: pa && pb };
  };

  const kinds = placement.kinds;
  const tractKindFor = (link: BrainLinkInput, lo: number, hi: number): TractKind => {
    const ka = kinds?.[lo];
    const kb = kinds?.[hi];
    if (link.kind === 'contains' || ka === 'folder' || kb === 'folder') return 'contains';
    if (link.kind === 'topic' || ka === 'topic' || kb === 'topic') return 'topic';
    return 'wiki';
  };

  const pairHash = (a: number, b: number): number =>
    hash01(Math.min(a, b) + 1, Math.max(a, b) * 31 + 7);

  // Pass 1: collect priority links and count ambient links per kind.
  const seenPrimary = new Set<string>();
  const priorityCandidates: TractCandidate[] = [];
  const priorityCap = maxTracts * 4;
  const ambientCounts: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
  for (let l = 0; l < linkList.length; l += 1) {
    const link = linkList[l];
    if (!link) continue;
    const rawA = resolve(link.source);
    const rawB = resolve(link.target);
    if (rawA < 0 || rawB < 0 || rawA === rawB) continue;
    const lo = Math.min(rawA, rawB);
    const hi = Math.max(rawA, rawB);
    const key = `${lo}|${hi}`;
    if (seenPrimary.has(key)) continue;
    seenPrimary.add(key);
    const kind = tractKindFor(link, lo, hi);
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
          kind,
        });
      }
    } else {
      ambientCounts[kind] += 1;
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

  // Pass 2: fill remaining slots with a balanced ambient sample across
  // wikilinks, folder (contains) links and topic links. Each present category
  // gets an equal share (water-filled, redistributing unused quota from small
  // categories), so folder and topic connections always render clearly when
  // those layers are shown.
  const remainingSlots = maxTracts - chosen.length;
  const ambientKinds: TractKind[] = ['wiki', 'contains', 'topic'];
  const quotas: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
  const targetsByKind: Record<TractKind, number[]> = { wiki: [], contains: [], topic: [] };
  if (remainingSlots > 0) {
    let slotsLeft = remainingSlots;
    const pendingKinds = ambientKinds.filter((kind) => ambientCounts[kind] > 0);
    while (slotsLeft > 0 && pendingKinds.length > 0) {
      const share = Math.max(1, Math.floor(slotsLeft / pendingKinds.length));
      let grantedAny = false;
      for (let idx = 0; idx < pendingKinds.length && slotsLeft > 0; idx += 1) {
        const kind = pendingKinds[idx];
        const cap = ambientCounts[kind] - quotas[kind];
        const grant = Math.min(cap, share, slotsLeft);
        if (grant > 0) {
          quotas[kind] += grant;
          slotsLeft -= grant;
          grantedAny = true;
        }
      }
      for (let idx = pendingKinds.length - 1; idx >= 0; idx -= 1) {
        if (quotas[pendingKinds[idx]] >= ambientCounts[pendingKinds[idx]]) {
          pendingKinds.splice(idx, 1);
        }
      }
      if (!grantedAny) break;
    }
    for (const kind of ambientKinds) {
      const total = ambientCounts[kind];
      const take = quotas[kind];
      if (take <= 0 || total <= 0) continue;
      for (let k = 0; k < take; k += 1) {
        targetsByKind[kind].push(Math.floor(((k + 0.5) * total) / take));
      }
    }
  }

  const remainingTargets =
    targetsByKind.wiki.length + targetsByKind.contains.length + targetsByKind.topic.length;
  if (remainingTargets > 0) {
    const seenSecondary = new Set<string>();
    const ambientSeenByKind: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
    const targetIdxByKind: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
    let targetsLeft = remainingTargets;
    for (let l = 0; l < linkList.length && targetsLeft > 0; l += 1) {
      const link = linkList[l];
      if (!link) continue;
      const rawA = resolve(link.source);
      const rawB = resolve(link.target);
      if (rawA < 0 || rawB < 0 || rawA === rawB) continue;
      const lo = Math.min(rawA, rawB);
      const hi = Math.max(rawA, rawB);
      const key = `${lo}|${hi}`;
      if (seenSecondary.has(key)) continue;
      seenSecondary.add(key);
      if (prioritize(lo, hi).priority) continue;
      const kind = tractKindFor(link, lo, hi);
      const seenCount = ambientSeenByKind[kind];
      const targets = targetsByKind[kind];
      let targetIdx = targetIdxByKind[kind];
      while (targetIdx < targets.length && targets[targetIdx] === seenCount) {
        chosen.push({
          a: lo,
          b: hi,
          priority: false,
          active: false,
          both: false,
          hash: pairHash(lo, hi),
          kind,
        });
        targetIdx += 1;
        targetsLeft -= 1;
      }
      targetIdxByKind[kind] = targetIdx;
      ambientSeenByKind[kind] = seenCount + 1;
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
  // Ribbon geometry: one quad strip per tract (segments+1 sample points, each
  // duplicated for side = -1/+1 with an analytic 3D tangent).
  const samplesPerTract = segments + 1;
  const ribbonVertexCount = tractCount * samplesPerTract * 2;
  const ribbonIndexCount = tractCount * segments * 6;
  const ribbonPositions = new Float32Array(ribbonVertexCount * 3);
  const ribbonTangents = new Float32Array(ribbonVertexCount * 3);
  const ribbonSides = new Float32Array(ribbonVertexCount);
  const ribbonProgresses = new Float32Array(ribbonVertexCount);
  const ribbonPhases = new Float32Array(ribbonVertexCount);
  const ribbonIntensities = new Float32Array(ribbonVertexCount);
  const ribbonColors = new Float32Array(ribbonVertexCount * 3);
  const ribbonIndices = new Uint32Array(ribbonIndexCount);

  const p = placement.positions;
  const c = placement.colors;
  const [accentR, accentG, accentB] = hexToRgb01(
    normalizeAccent(placement.accentColor ?? '#38BDF8'),
  );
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
    let intensity: number;
    if (tract.priority) {
      intensity = 1.0;
    } else if (tract.kind === 'contains') {
      intensity = 0.48 + 0.08 * hash01(tract.a, tract.b + 29); // ~0.52
    } else if (tract.kind === 'topic') {
      intensity = 0.54 + 0.08 * hash01(tract.a, tract.b + 29); // ~0.58
    } else {
      intensity = 0.44 + 0.08 * hash01(tract.a, tract.b + 29); // ~0.48
    }

    let ar = c[ai];
    let ag = c[ai + 1];
    let ab = c[ai + 2];
    let br = c[bi];
    let bg = c[bi + 1];
    let bb = c[bi + 2];
    if (tract.kind === 'contains') {
      // Folder (contains) edges carry the violet/indigo folder tint.
      const folderIdx =
        kinds?.[tract.a] === 'folder' ? tract.a : kinds?.[tract.b] === 'folder' ? tract.b : -1;
      if (folderIdx >= 0) {
        const fi = folderIdx * 3;
        ar = br = c[fi];
        ag = bg = c[fi + 1];
        ab = bb = c[fi + 2];
      } else {
        const tint = TRACT_FOLDER_TINTS[hash01(tract.a, tract.b + 41) < 0.5 ? 0 : 1];
        ar = br = tint[0];
        ag = bg = tint[1];
        ab = bb = tint[2];
      }
    } else if (tract.kind === 'topic') {
      // Topic edges carry the teal/emerald topic tint.
      const topicIdx =
        kinds?.[tract.a] === 'topic' ? tract.a : kinds?.[tract.b] === 'topic' ? tract.b : -1;
      if (topicIdx >= 0) {
        const ti = topicIdx * 3;
        ar = br = c[ti];
        ag = bg = c[ti + 1];
        ab = bb = c[ti + 2];
      } else {
        const tint = TRACT_TOPIC_TINTS[hash01(tract.a, tract.b + 43) < 0.5 ? 0 : 1];
        ar = br = tint[0];
        ag = bg = tint[1];
        ab = bb = tint[2];
      }
    } else {
      // Note-to-note synaptic tracts and their pulse sparks follow the
      // effective user accent directly so links read as the chosen hue.
      ar = br = accentR;
      ag = bg = accentG;
      ab = bb = accentB;
    }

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

    const ribbonBase = t * samplesPerTract * 2;
    const indexBase = t * segments * 6;
    for (let j = 0; j <= segments; j += 1) {
      const u = j / segments;
      const inv = 1 - u;
      const w0 = inv * inv;
      const w1 = 2 * inv * u;
      const w2 = u * u;
      const px = w0 * ax + w1 * cx + w2 * bx;
      const py = w0 * ay + w1 * cy + w2 * by;
      const pz = w0 * az + w1 * cz + w2 * bz;
      // Analytic quadratic Bezier derivative: 2(1-u)(C-P0) + 2u(P2-C).
      let tx = 2 * inv * (cx - ax) + 2 * u * (bx - cx);
      let ty = 2 * inv * (cy - ay) + 2 * u * (by - cy);
      let tz = 2 * inv * (cz - az) + 2 * u * (bz - cz);
      const tLen = Math.hypot(tx, ty, tz);
      if (tLen > 1e-8) {
        tx /= tLen;
        ty /= tLen;
        tz /= tLen;
      } else {
        tx = 1;
        ty = 0;
        tz = 0;
      }
      for (let sideIdx = 0; sideIdx < 2; sideIdx += 1) {
        const vi = ribbonBase + j * 2 + sideIdx;
        ribbonPositions[vi * 3] = px;
        ribbonPositions[vi * 3 + 1] = py;
        ribbonPositions[vi * 3 + 2] = pz;
        ribbonTangents[vi * 3] = tx;
        ribbonTangents[vi * 3 + 1] = ty;
        ribbonTangents[vi * 3 + 2] = tz;
        ribbonSides[vi] = sideIdx === 0 ? -1 : 1;
        ribbonProgresses[vi] = u;
        ribbonPhases[vi] = phase;
        ribbonIntensities[vi] = intensity;
        ribbonColors[vi * 3] = ar + (br - ar) * u;
        ribbonColors[vi * 3 + 1] = ag + (bg - ag) * u;
        ribbonColors[vi * 3 + 2] = ab + (bb - ab) * u;
      }
    }
    for (let j = 0; j < segments; j += 1) {
      const a = ribbonBase + j * 2;
      const ib = indexBase + j * 6;
      ribbonIndices[ib] = a;
      ribbonIndices[ib + 1] = a + 1;
      ribbonIndices[ib + 2] = a + 2;
      ribbonIndices[ib + 3] = a + 2;
      ribbonIndices[ib + 4] = a + 1;
      ribbonIndices[ib + 5] = a + 3;
    }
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
    ribbonPositions,
    ribbonTangents,
    ribbonSides,
    ribbonProgresses,
    ribbonPhases,
    ribbonIntensities,
    ribbonColors,
    ribbonIndices,
    tractCount,
    lineVertexCount,
    ribbonVertexCount,
    ribbonIndexCount,
    pulseCount: tractCount,
    segmentCount: segments,
  };
}

// ---------------------------------------------------------------------------
// Coarse 3D spatial voxel grid - O(1)-ish hover picking for 1,000,000 nodes
// ---------------------------------------------------------------------------

export interface BrainSpatialGrid {
  /** Cells per axis (default 24 => 13,824 cells). */
  dim: number;
  /** World-space minimum corner per axis (`-bounds`). */
  boundsMin: number;
  /** World-space cell edge length. */
  cellSize: number;
  /** Prefix offsets into `nodeIndices`; length dim^3 + 1. */
  cellOffsets: Uint32Array;
  /** Node placement indices grouped by cell. */
  nodeIndices: Uint32Array;
  count: number;
}

const gridCellCoord = (grid: Pick<BrainSpatialGrid, 'dim' | 'boundsMin' | 'cellSize'>, value: number): number =>
  clamp(Math.floor((value - grid.boundsMin) / grid.cellSize), 0, grid.dim - 1);

/** Builds the compact voxel grid once per placement (O(N), <15 ms for 1M). */
const DEFAULT_BRAIN_GRID_DIM = 24;
const LARGE_BRAIN_GRID_DIM = 48;
const LARGE_BRAIN_GRID_THRESHOLD = 100_000;

export function buildBrainSpatialGrid(
  positions: Float32Array,
  count: number,
  options: { dim?: number; bounds?: number } = {},
): BrainSpatialGrid {
  // Adaptive resolution: 24^3 for <100k nodes (fast build, small memory) and
  // 48^3 (110,592 cells) for >=100k so 1M-node ray queries check ~8x fewer
  // candidates per pointermove. An explicit options.dim is always honored.
  const defaultDim = count >= LARGE_BRAIN_GRID_THRESHOLD ? LARGE_BRAIN_GRID_DIM : DEFAULT_BRAIN_GRID_DIM;
  const dim = Math.max(1, Math.floor(options.dim ?? defaultDim));
  const bounds = Math.max(0.5, Number(options.bounds ?? 1.5));
  const cellSize = (bounds * 2) / dim;
  const cellCount = dim * dim * dim;
  const base = { dim, boundsMin: -bounds, cellSize };
  const counts = new Uint32Array(cellCount);
  const keys = new Uint32Array(count);
  for (let i = 0; i < count; i += 1) {
    const x = positions[i * 3];
    const y = positions[i * 3 + 1];
    const z = positions[i * 3 + 2];
    const ix = gridCellCoord(base, x);
    const iy = gridCellCoord(base, y);
    const iz = gridCellCoord(base, z);
    const cell = (iz * dim + iy) * dim + ix;
    keys[i] = cell;
    counts[cell] += 1;
  }
  const cellOffsets = new Uint32Array(cellCount + 1);
  for (let c = 0; c < cellCount; c += 1) {
    cellOffsets[c + 1] = cellOffsets[c] + counts[c];
  }
  const cursor = new Uint32Array(cellCount);
  for (let c = 0; c < cellCount; c += 1) cursor[c] = cellOffsets[c];
  const nodeIndices = new Uint32Array(count);
  for (let i = 0; i < count; i += 1) {
    const cell = keys[i];
    nodeIndices[cursor[cell]] = i;
    cursor[cell] += 1;
  }
  return { ...base, cellOffsets, nodeIndices, count };
}

/**
 * Returns the node placement indices in voxel cells intersected by the ray
 * (and optionally a Chebyshev neighborhood of cells around it). Each cell is
 * visited at most once, so indices are unique.
 */
export function queryBrainSpatialRay(
  grid: BrainSpatialGrid,
  origin: ArrayLike<number>,
  direction: ArrayLike<number>,
  options: { neighborRadius?: number } = {},
): number[] {
  if (!grid || grid.count === 0) return [];
  const ox = origin[0];
  const oy = origin[1];
  const oz = origin[2];
  let dx = direction[0];
  let dy = direction[1];
  let dz = direction[2];
  const dirLen = Math.hypot(dx, dy, dz);
  if (!Number.isFinite(dirLen) || dirLen < 1e-9) return [];
  dx /= dirLen;
  dy /= dirLen;
  dz /= dirLen;

  const minX = grid.boundsMin;
  const maxX = grid.boundsMin + grid.dim * grid.cellSize;
  const inv = (component: number) => (Math.abs(component) > 1e-12 ? 1 / component : Infinity);
  const ix = inv(dx);
  const iy = inv(dy);
  const iz = inv(dz);
  let tmin = 0;
  let tmax = Infinity;
  const slab = (o: number, d: number, i: number, lo: number, hi: number): boolean => {
    if (!Number.isFinite(i)) return o >= lo && o <= hi;
    let t1 = (lo - o) * i;
    let t2 = (hi - o) * i;
    if (t1 > t2) {
      const tmp = t1;
      t1 = t2;
      t2 = tmp;
    }
    tmin = Math.max(tmin, t1);
    tmax = Math.min(tmax, t2);
    return tmin <= tmax;
  };
  if (!slab(ox, dx, ix, minX, maxX)) return [];
  if (!slab(oy, dy, iy, minX, maxX)) return [];
  if (!slab(oz, dz, iz, minX, maxX)) return [];
  if (tmax < 0) return [];
  tmin = Math.max(tmin, 0);

  const sx = ox + dx * tmin;
  const sy = oy + dy * tmin;
  const sz = oz + dz * tmin;
  let cx = gridCellCoord(grid, sx);
  let cy = gridCellCoord(grid, sy);
  let cz = gridCellCoord(grid, sz);
  const stepX = dx > 0 ? 1 : dx < 0 ? -1 : 0;
  const stepY = dy > 0 ? 1 : dy < 0 ? -1 : 0;
  const stepZ = dz > 0 ? 1 : dz < 0 ? -1 : 0;
  const tDeltaX = stepX !== 0 ? Math.abs(grid.cellSize / dx) : Infinity;
  const tDeltaY = stepY !== 0 ? Math.abs(grid.cellSize / dy) : Infinity;
  const tDeltaZ = stepZ !== 0 ? Math.abs(grid.cellSize / dz) : Infinity;
  const nextBoundary = (coord: number, c: number, step: number) =>
    grid.boundsMin + (step > 0 ? c + 1 : c) * grid.cellSize;
  let tMaxX =
    stepX !== 0 ? (nextBoundary(minX, cx, stepX) - sx) / dx : Infinity;
  let tMaxY =
    stepY !== 0 ? (nextBoundary(minX, cy, stepY) - sy) / dy : Infinity;
  let tMaxZ =
    stepZ !== 0 ? (nextBoundary(minX, cz, stepZ) - sz) / dz : Infinity;

  const dim = grid.dim;
  const cellCount = dim * dim * dim;
  const visited = new Uint8Array(cellCount);
  const result: number[] = [];
  const radius = Math.max(0, Math.min(2, Math.floor(options.neighborRadius ?? 0)));

  const addCell = (x: number, y: number, z: number) => {
    if (x < 0 || y < 0 || z < 0 || x >= dim || y >= dim || z >= dim) return;
    const cell = (z * dim + y) * dim + x;
    if (visited[cell]) return;
    visited[cell] = 1;
    const start = grid.cellOffsets[cell];
    const end = grid.cellOffsets[cell + 1];
    for (let k = start; k < end; k += 1) result.push(grid.nodeIndices[k]);
  };
  const addCellNeighborhood = (x: number, y: number, z: number) => {
    if (radius <= 0) {
      addCell(x, y, z);
      return;
    }
    for (let oz2 = -radius; oz2 <= radius; oz2 += 1) {
      for (let oy2 = -radius; oy2 <= radius; oy2 += 1) {
        for (let ox2 = -radius; ox2 <= radius; ox2 += 1) {
          addCell(x + ox2, y + oy2, z + oz2);
        }
      }
    }
  };

  let t = tmin;
  let guard = 0;
  while (guard++ < dim * 6 + 8) {
    addCellNeighborhood(cx, cy, cz);
    if (t > tmax) break;
    if (tMaxX <= tMaxY && tMaxX <= tMaxZ) {
      t = tMaxX;
      if (stepX === 0) break;
      cx += stepX;
      tMaxX += tDeltaX;
    } else if (tMaxY <= tMaxZ) {
      t = tMaxY;
      if (stepY === 0) break;
      cy += stepY;
      tMaxY += tDeltaY;
    } else {
      t = tMaxZ;
      if (stepZ === 0) break;
      cz += stepZ;
      tMaxZ += tDeltaZ;
    }
    if (cx < 0 || cy < 0 || cz < 0 || cx >= dim || cy >= dim || cz >= dim) break;
  }
  return result;
}
