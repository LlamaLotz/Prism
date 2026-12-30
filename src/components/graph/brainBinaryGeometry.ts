// Binary-graph brain placement + fiber tracts for >10,000-note vaults.
//
// Everything here works directly on the compact `get_graph_binary` typed
// arrays: no per-node objects, no string ids, no JSON. That keeps a 1,000,000
// node vault bounded in time and memory and lets the worker transfer only flat
// typed arrays back to the UI thread.
import type { ParsedGraphBinary } from '../../services/graphBinary';
import { hexToHsv, hsvToHex, normalizeAccent } from '../../utils/accentColor';
import {
  CORTICAL_REGIONS,
  clampInsideBrainShell,
  computeBrainPointSize,
  getDefaultBrainScaffold,
  hash01,
  type BrainScaffold,
  type BrainSynapticTracts,
  type BrainTractOptions,
} from './brainGeometry';

const TWO_PI = Math.PI * 2;
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

const NODE_KIND_FOLDER = 1;
const NODE_KIND_TOPIC = 2;
const NODE_KIND_MISSING = 3;

function clamp(value: number, min: number, max: number): number {
  return value < min ? min : value > max ? max : value;
}

function smoothstep(edge0: number, edge1: number, x: number): number {
  if (edge0 === edge1) return x < edge0 ? 0 : 1;
  const t = clamp((x - edge0) / (edge1 - edge0), 0, 1);
  return t * t * (3 - 2 * t);
}

function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

function hexToRgb01(hex: string): [number, number, number] {
  return [
    parseInt(hex.slice(1, 3), 16) / 255,
    parseInt(hex.slice(3, 5), 16) / 255,
    parseInt(hex.slice(5, 7), 16) / 255,
  ];
}

export interface BrainBinaryPlacement {
  count: number;
  /** Binary node kind per index (0 note, 1 folder, 2 topic, 3 missing). */
  nodeKinds: Uint8Array;
  positions: Float32Array;
  colors: Float32Array;
  hdr: Float32Array;
  sizes: Float32Array;
  phases: Float32Array;
  regions: Uint8Array;
  hemispheres: Uint8Array;
  /** Domain ordinal per node (u32: vaults can exceed 65,535 domains). */
  domains: Uint32Array;
  domainCount: number;
  domainRegions: Uint8Array;
  domainHemispheres: Uint8Array;
  pointSize: number;
  accentColor: string;
}

export interface BrainBinaryPlacementOptions {
  nodeColor?: string;
  basePointSize?: number;
  scaffold?: BrainScaffold;
}

/**
 * Deterministically places every binary graph node inside the cortical shell
 * using only the binary typed arrays. O(nodes + domains), no string ids.
 */
export function placeBinaryGraphInBrain(
  parsed: ParsedGraphBinary,
  options: BrainBinaryPlacementOptions = {},
): BrainBinaryPlacement {
  const scaffold = options.scaffold ?? getDefaultBrainScaffold();
  const count = Math.max(0, parsed.nodeCount | 0);
  const domainCount = Math.max(0, parsed.domainCount | 0);
  const accent = normalizeAccent(options.nodeColor ?? '#38BDF8');
  const baseHsv = hexToHsv(accent);
  const pointSize = computeBrainPointSize(count, options.basePointSize);

  const nodeKinds = new Uint8Array(count);
  const positions = new Float32Array(count * 3);
  const colors = new Float32Array(count * 3);
  const hdr = new Float32Array(count);
  const sizes = new Float32Array(count);
  const phases = new Float32Array(count);
  const regions = new Uint8Array(count);
  const hemispheres = new Uint8Array(count);
  const domains = new Uint32Array(count);

  const domainRegions = new Uint8Array(domainCount);
  const domainHemispheres = new Uint8Array(domainCount);
  const domainSeeds = new Float32Array(domainCount);
  const domainColors = new Float32Array(domainCount * 3);
  const domainTotals = new Uint32Array(domainCount);

  if (count === 0) {
    return {
      count: 0,
      nodeKinds,
      positions,
      colors,
      hdr,
      sizes,
      phases,
      regions,
      hemispheres,
      domains,
      domainCount,
      domainRegions,
      domainHemispheres,
      pointSize,
      accentColor: accent,
    };
  }

  const parsedDomain = parsed.domain;
  const parsedDomainHash = parsed.domainHash;
  const parsedNodeKind = parsed.nodeKind;
  const parsedDegree = parsed.degree;

  // Domain ordinals are u32. A vault can have more than 65,535 domains; never
  // narrow them into a 16-bit array.
  for (let i = 0; i < count; i += 1) {
    let dIdx = parsedDomain && i < parsedDomain.length ? parsedDomain[i] : 0;
    if (!Number.isFinite(dIdx) || dIdx < 0 || dIdx >= domainCount) dIdx = 0;
    domains[i] = dIdx;
    if (domainCount > 0) domainTotals[dIdx] += 1;
  }

  for (let d = 0; d < domainCount; d += 1) {
    const slot = (d * 3) % 8;
    domainRegions[d] = slot >> 1;
    domainHemispheres[d] = slot & 1;
    // A 32-bit domain hash keeps domain colours stable for the same domain
    // across graph versions without carrying any strings.
    const hash =
      parsedDomainHash && d < parsedDomainHash.length
        ? parsedDomainHash[d] >>> 0
        : Math.floor(hash01(d + 1, 17) * 0xffffffff) >>> 0;
    domainSeeds[d] = hash01(hash, 9);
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

  const domainCounters = new Uint32Array(domainCount);
  const density = clamp(count / 6000, 0, 1);
  const jitterAmp = 0.022 + 0.055 * density;
  const depthAmp = 0.045 + 0.085 * density;
  const sPos = scaffold.positions;
  const sNormals = scaffold.normals;
  const minSide = scaffold.fissureWidth * 0.85;

  const violetTint = hexToRgb01('#a855f7');
  const indigoTint = hexToRgb01('#8b5cf6');
  const emeraldTint = hexToRgb01('#10b981');
  const tealTint = hexToRgb01('#2dd4bf');

  for (let i = 0; i < count; i += 1) {
    const kind =
      parsedNodeKind && i < parsedNodeKind.length ? parsedNodeKind[i] : 0;
    nodeKinds[i] = kind;
    const dIdx = domains[i];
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
      const domainSize = Math.max(1, domainTotals[dIdx]);
      const sequence = (domainSeeds[dIdx] + (localSeq + 0.5) / domainSize + 0.5) % 1;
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
    let boost = 1.45;
    if (kind === NODE_KIND_FOLDER) {
      const tint = hash01(domainSeeds[dIdx] * 0xffffffff, 17) >= 0.5 ? violetTint : indigoTint;
      cr = tint[0];
      cg = tint[1];
      cb = tint[2];
      boost = 1.85;
    } else if (kind === NODE_KIND_TOPIC) {
      const tint = hash01(domainSeeds[dIdx] * 0xffffffff, 23) >= 0.5 ? emeraldTint : tealTint;
      cr = tint[0];
      cg = tint[1];
      cb = tint[2];
      boost = 1.75;
    }
    if (kind === NODE_KIND_MISSING) {
      cr *= 0.62;
      cg *= 0.62;
      cb *= 0.62;
      boost *= 0.62;
    }
    colors[i * 3] = clamp(cr, 0, 1);
    colors[i * 3 + 1] = clamp(cg, 0, 1);
    colors[i * 3 + 2] = clamp(cb, 0, 1);
    hdr[i] = boost;

    const degree = parsedDegree && i < parsedDegree.length ? parsedDegree[i] : 0;
    const weight =
      kind === NODE_KIND_FOLDER
        ? 1.55
        : kind === NODE_KIND_TOPIC
          ? 1.38
          : 1 + Math.min(degree, 16) * 0.045;
    sizes[i] = pointSize * weight * (kind === NODE_KIND_MISSING ? 0.85 : 1);
    phases[i] = hash01(i, 991) * TWO_PI;
    regions[i] = region;
    hemispheres[i] = hemi;
  }

  return {
    count,
    nodeKinds,
    positions,
    colors,
    hdr,
    sizes,
    phases,
    regions,
    hemispheres,
    domains,
    domainCount,
    domainRegions,
    domainHemispheres,
    pointSize,
    accentColor: accent,
  };
}

// ---------------------------------------------------------------------------
// Index-only synaptic tracts from binary edge arrays
// ---------------------------------------------------------------------------

export interface BrainBinaryTractOptions extends BrainTractOptions {
  /** Node indices whose links are promoted ahead of ambient tracts. */
  priorityIndices?: Iterable<number> | null;
  activeIndex?: number | null;
}

type TractKind = 'wiki' | 'contains' | 'topic';

interface BinaryTractCandidate {
  a: number;
  b: number;
  priority: boolean;
  active: boolean;
  both: boolean;
  hash: number;
  kind: TractKind;
}

const FOLDER_TINTS = [hexToRgb01('#a855f7'), hexToRgb01('#8b5cf6')] as const;
const TOPIC_TINTS = [hexToRgb01('#2dd4bf'), hexToRgb01('#10b981')] as const;

function emptyBinaryTracts(segmentCount: number): BrainSynapticTracts {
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
 * Builds tract geometry straight from binary edge endpoints/kind arrays. No
 * per-node strings or object maps are created, so edge scans stay linear and
 * bounded for multi-million-edge vaults.
 */
export type BinaryTractPlacement = Pick<
  BrainBinaryPlacement,
  'count' | 'nodeKinds' | 'positions' | 'colors' | 'accentColor'
>;

export function buildBinarySynapticTracts(
  placement: BinaryTractPlacement,
  edgeSource: Uint32Array,
  edgeTarget: Uint32Array,
  edgeKind: Uint8Array | null | undefined,
  options: BrainBinaryTractOptions = {},
): BrainSynapticTracts {
  const segments = clamp(Math.floor(options.segments ?? 14), 1, 64);
  const maxTracts = Math.max(0, Math.floor(options.maxTracts ?? 1100));
  const edgeCount = Math.min(edgeSource?.length ?? 0, edgeTarget?.length ?? 0);
  if (
    !placement ||
    placement.count < 2 ||
    edgeCount === 0 ||
    maxTracts === 0
  ) {
    return emptyBinaryTracts(segments);
  }

  const count = placement.count;
  const nodeKinds = placement.nodeKinds;
  const prioritySet = new Set<number>();
  if (options.priorityIndices) {
    for (const index of options.priorityIndices) {
      if (Number.isInteger(index) && index >= 0 && index < count) prioritySet.add(index);
    }
  }
  const activeIndex =
    typeof options.activeIndex === 'number' &&
    Number.isInteger(options.activeIndex) &&
    options.activeIndex >= 0 &&
    options.activeIndex < count
      ? options.activeIndex
      : -1;

  const kindOf = (linkKind: number, lo: number, hi: number): TractKind => {
    const ka = nodeKinds[lo];
    const kb = nodeKinds[hi];
    if (linkKind === 1 || ka === NODE_KIND_FOLDER || kb === NODE_KIND_FOLDER) return 'contains';
    if (linkKind === 2 || ka === NODE_KIND_TOPIC || kb === NODE_KIND_TOPIC) return 'topic';
    return 'wiki';
  };
  const pairHash = (a: number, b: number): number =>
    hash01(Math.min(a, b) + 1, Math.max(a, b) * 31 + 7);
  const prioritize = (lo: number, hi: number) => {
    const pa = prioritySet.has(lo);
    const pb = prioritySet.has(hi);
    const active = activeIndex >= 0 && (activeIndex === lo || activeIndex === hi);
    return { priority: pa || pb || active, active, both: pa && pb };
  };

  // Numeric pair key: hi < count, so lo * count + hi is collision-free for
  // vaults up to a million nodes. Only the few chosen tracts are deduplicated: a
  // per-edge Set would cost hundreds of MB on a multi-million-edge vault.
  const chosenKeys = new Set<number>();
  const priorityCandidates: BinaryTractCandidate[] = [];
  const priorityCap = maxTracts * 4;
  const ambientCounts: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
  for (let l = 0; l < edgeCount; l += 1) {
    const rawA = edgeSource[l];
    const rawB = edgeTarget[l];
    if (rawA === rawB || rawA >= count || rawB >= count) continue;
    const lo = rawA < rawB ? rawA : rawB;
    const hi = rawA < rawB ? rawB : rawA;
    const kind = kindOf(edgeKind && l < edgeKind.length ? edgeKind[l] : 0, lo, hi);
    const state = prioritize(lo, hi);
    if (!state.priority) {
      ambientCounts[kind] += 1;
      continue;
    }
    const key = lo * count + hi;
    if (priorityCandidates.length >= priorityCap || chosenKeys.has(key)) continue;
    chosenKeys.add(key);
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

  priorityCandidates.sort(
    (x, y) =>
      Number(y.active) - Number(x.active) ||
      Number(y.both) - Number(x.both) ||
      x.hash - y.hash,
  );
  const chosen: BinaryTractCandidate[] = priorityCandidates.slice(0, maxTracts);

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
    const ambientSeenByKind: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
    const targetIdxByKind: Record<TractKind, number> = { wiki: 0, contains: 0, topic: 0 };
    let targetsLeft = Math.min(
      remainingSlots,
      targetsByKind.wiki.length + targetsByKind.contains.length + targetsByKind.topic.length,
    );
    for (let l = 0; l < edgeCount && targetsLeft > 0; l += 1) {
      const rawA = edgeSource[l];
      const rawB = edgeTarget[l];
      if (rawA === rawB || rawA >= count || rawB >= count) continue;
      const lo = rawA < rawB ? rawA : rawB;
      const hi = rawA < rawB ? rawB : rawA;
      if (prioritize(lo, hi).priority) continue;
      const kind = kindOf(edgeKind && l < edgeKind.length ? edgeKind[l] : 0, lo, hi);
      const seenCount = ambientSeenByKind[kind];
      const targets = targetsByKind[kind];
      let targetIdx = targetIdxByKind[kind];
      while (targetIdx < targets.length && targets[targetIdx] === seenCount) {
        const key = lo * count + hi;
        if (!chosenKeys.has(key)) {
          chosenKeys.add(key);
          chosen.push({
            a: lo,
            b: hi,
            priority: false,
            active: false,
            both: false,
            hash: pairHash(lo, hi),
            kind,
          });
        }
        targetIdx += 1;
        targetsLeft -= 1;
      }
      targetIdxByKind[kind] = targetIdx;
      ambientSeenByKind[kind] = seenCount + 1;
    }
  }

  const tractCount = chosen.length;
  if (tractCount === 0) return emptyBinaryTracts(segments);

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
    const arch = clamp(0.26 + dist * 0.17, 0.26, 0.56) * smoothstep(0.03, 0.42, dist);
    const wobble = 0.06 * arch;
    const cx = mx + (0 - mx) * arch + (hash01(t, 571) - 0.5) * wobble;
    const cy = my + (-0.1 - my) * arch + (hash01(t, 577) - 0.5) * wobble;
    const cz = mz + (0 - mz) * arch + (hash01(t, 587) - 0.5) * wobble;

    const phase = hash01(tract.a + 17, tract.b * 3 + 11);
    let intensity: number;
    if (tract.priority) intensity = 1.0;
    else if (tract.kind === 'contains') intensity = 0.48 + 0.08 * hash01(tract.a, tract.b + 29);
    else if (tract.kind === 'topic') intensity = 0.54 + 0.08 * hash01(tract.a, tract.b + 29);
    else intensity = 0.44 + 0.08 * hash01(tract.a, tract.b + 29);

    let ar = c[ai];
    let ag = c[ai + 1];
    let ab = c[ai + 2];
    let br = c[bi];
    let bg = c[bi + 1];
    let bb = c[bi + 2];
    if (tract.kind === 'contains') {
      const folderIdx = nodeKinds[tract.a] === NODE_KIND_FOLDER ? tract.a : nodeKinds[tract.b] === NODE_KIND_FOLDER ? tract.b : -1;
      if (folderIdx >= 0) {
        const fi = folderIdx * 3;
        ar = br = c[fi];
        ag = bg = c[fi + 1];
        ab = bb = c[fi + 2];
      } else {
        const tint = FOLDER_TINTS[hash01(tract.a, tract.b + 41) < 0.5 ? 0 : 1];
        ar = br = tint[0];
        ag = bg = tint[1];
        ab = bb = tint[2];
      }
    } else if (tract.kind === 'topic') {
      const topicIdx = nodeKinds[tract.a] === NODE_KIND_TOPIC ? tract.a : nodeKinds[tract.b] === NODE_KIND_TOPIC ? tract.b : -1;
      if (topicIdx >= 0) {
        const ti = topicIdx * 3;
        ar = br = c[ti];
        ag = bg = c[ti + 1];
        ab = bb = c[ti + 2];
      } else {
        const tint = TOPIC_TINTS[hash01(tract.a, tract.b + 43) < 0.5 ? 0 : 1];
        ar = br = tint[0];
        ag = bg = tint[1];
        ab = bb = tint[2];
      }
    } else {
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

/**
 * Indices a hub or note spotlights, matching `buildGraphFocus`: a folder covers
 * its whole subtree, a topic its tagged notes, a note its direct links.
 */
export function binaryFocusSet(
  parsed: Pick<ParsedGraphBinary, 'nodeCount' | 'edgeSource' | 'edgeTarget' | 'edgeKind' | 'nodeKind'>,
  hub: number,
): Uint32Array {
  const { nodeCount, edgeSource, edgeTarget, edgeKind, nodeKind } = parsed;
  if (!Number.isInteger(hub) || hub < 0 || hub >= nodeCount) return new Uint32Array(0);
  const seen = new Uint8Array(nodeCount);
  seen[hub] = 1;
  const members = [hub];
  const add = (index: number) => {
    if (index >= nodeCount || seen[index]) return;
    seen[index] = 1;
    members.push(index);
  };
  const edgeCount = edgeSource.length;
  if (nodeKind[hub] === NODE_KIND_FOLDER) {
    // Compressed adjacency over `contains` edges, then a walk down the subtree.
    const starts = new Uint32Array(nodeCount + 1);
    for (let l = 0; l < edgeCount; l += 1) {
      if (edgeKind[l] === 1 && edgeSource[l] < nodeCount) starts[edgeSource[l] + 1] += 1;
    }
    for (let i = 0; i < nodeCount; i += 1) starts[i + 1] += starts[i];
    const cursor = starts.slice(0, nodeCount);
    const children = new Uint32Array(starts[nodeCount]);
    for (let l = 0; l < edgeCount; l += 1) {
      if (edgeKind[l] === 1 && edgeSource[l] < nodeCount) children[cursor[edgeSource[l]]++] = edgeTarget[l];
    }
    for (let next = 0; next < members.length; next += 1) {
      const node = members[next];
      for (let c = starts[node]; c < starts[node + 1]; c += 1) add(children[c]);
    }
  } else {
    const wanted = nodeKind[hub] === NODE_KIND_TOPIC ? 2 : 0;
    for (let l = 0; l < edgeCount; l += 1) {
      if (edgeKind[l] !== wanted) continue;
      const other = edgeSource[l] === hub ? edgeTarget[l] : edgeTarget[l] === hub ? edgeSource[l] : -1;
      if (other >= 0 && other < nodeCount && nodeKind[other] !== NODE_KIND_FOLDER) add(other);
    }
  }
  return Uint32Array.from(members);
}
