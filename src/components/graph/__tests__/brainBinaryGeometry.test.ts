// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { parseGraphBinary } from '../../../services/graphBinary';
import { generateBrainScaffold, measureCorticalContainment } from '../brainGeometry';
import { binaryFocusSet, buildBinarySynapticTracts, placeBinaryGraphInBrain } from '../brainBinaryGeometry';

interface BuildInput {
  nodeCount: number;
  edgeCount: number;
  domainCount: number;
  graphVersion?: bigint;
  edgeSource?: (index: number) => number;
  edgeTarget?: (index: number) => number;
  degree?: (index: number) => number;
  domain?: (index: number) => number;
  domainHash?: (index: number) => number;
  edgeKind?: (index: number) => number;
  nodeKind?: (index: number) => number;
}

const align4 = (offset: number) => Math.ceil(offset / 4) * 4;

function buildGraphBinary(input: BuildInput): ArrayBuffer {
  let offset = 32;
  const edgeSource = offset;
  offset = align4(offset + input.edgeCount * 4);
  const edgeTarget = offset;
  offset = align4(offset + input.edgeCount * 4);
  const degree = offset;
  offset = align4(offset + input.nodeCount * 4);
  const domain = offset;
  offset = align4(offset + input.nodeCount * 4);
  const domainHash = offset;
  offset = align4(offset + input.domainCount * 4);
  const edgeKind = offset;
  offset = align4(offset + input.edgeCount);
  const nodeKind = offset;
  offset = align4(offset + input.nodeCount);

  const buffer = new ArrayBuffer(offset);
  const view = new DataView(buffer);
  for (let i = 0; i < 4; i += 1) view.setUint8(i, 'PRG1'.charCodeAt(i));
  view.setUint32(4, 1, true);
  view.setBigUint64(8, input.graphVersion ?? 31n, true);
  view.setUint32(16, input.nodeCount, true);
  view.setUint32(20, input.edgeCount, true);
  view.setUint32(24, input.domainCount, true);
  view.setUint32(28, 0, true);

  const src = new Uint32Array(buffer, edgeSource, input.edgeCount);
  const dst = new Uint32Array(buffer, edgeTarget, input.edgeCount);
  for (let i = 0; i < input.edgeCount; i += 1) {
    src[i] = input.edgeSource ? input.edgeSource(i) : (i + 1) % input.nodeCount;
    dst[i] = input.edgeTarget ? input.edgeTarget(i) : (i * 7 + 3) % input.nodeCount;
  }
  const deg = new Uint32Array(buffer, degree, input.nodeCount);
  for (let i = 0; i < input.nodeCount; i += 1) {
    deg[i] = input.degree ? input.degree(i) : (i % 17);
  }
  const dom = new Uint32Array(buffer, domain, input.nodeCount);
  for (let i = 0; i < input.nodeCount; i += 1) {
    dom[i] = input.domain ? input.domain(i) : i % Math.max(1, input.domainCount);
  }
  if (input.domainHash) {
    const hashes = new Uint32Array(buffer, domainHash, input.domainCount);
    for (let i = 0; i < input.domainCount; i += 1) hashes[i] = input.domainHash(i);
  }
  if (input.edgeKind) {
    const kinds = new Uint8Array(buffer, edgeKind, input.edgeCount);
    for (let i = 0; i < input.edgeCount; i += 1) kinds[i] = input.edgeKind(i);
  }
  if (input.nodeKind) {
    const kinds = new Uint8Array(buffer, nodeKind, input.nodeCount);
    for (let i = 0; i < input.nodeCount; i += 1) kinds[i] = input.nodeKind(i);
  }
  return buffer;
}

describe('binary-to-brain geometry', () => {
  const scaffold = generateBrainScaffold();

  it('places 1,000,000 synthetic nodes with bounded time, memory and typed arrays only', () => {
    const nodeCount = 1_000_000;
    const edgeCount = 400_000;
    const domainCount = 70_000;
    const buffer = buildGraphBinary({
      nodeCount,
      edgeCount,
      domainCount,
      domain: (i) => (i * 37) % domainCount,
      domainHash: (i) => (i * 2654435761) >>> 0,
      degree: (i) => i % 29,
      nodeKind: (i) => (i % 1000 === 0 ? 1 : i % 1000 === 1 ? 2 : 0),
      edgeKind: (i) => i % 3,
    });
    const parsed = parseGraphBinary(buffer);
    const before = process.memoryUsage().heapUsed;
    const started = performance.now();
    const placement = placeBinaryGraphInBrain(parsed, { nodeColor: '#38bdf8', scaffold });
    const durationMs = performance.now() - started;
    const heapDeltaMb = (process.memoryUsage().heapUsed - before) / (1024 * 1024);

    expect(placement.count).toBe(nodeCount);
    expect(placement.positions.length).toBe(nodeCount * 3);
    expect(durationMs).toBeLessThan(8000);
    const tractStarted = performance.now();
    const tracts = buildBinarySynapticTracts(placement, parsed.edgeSource, parsed.edgeTarget, parsed.edgeKind, {
      maxTracts: 1100,
      segments: 14,
    });
    const tractMs = performance.now() - tractStarted;
    expect(tracts.tractCount).toBeGreaterThan(1000);
    expect(tractMs).toBeLessThan(8000);
    console.log(
      `1M nodes: placement ${durationMs.toFixed(0)} ms, tracts ${tractMs.toFixed(0)} ms, ` +
        `placement arrays ${(Object.values(placement).reduce((n: number, v: any) => n + (ArrayBuffer.isView(v) ? v.byteLength : 0), 0) / 1048576).toFixed(1)} MB, ` +
        `heap delta ${heapDeltaMb.toFixed(1)} MB, input ${(buffer.byteLength / 1048576).toFixed(1)} MB`,
    );
    // Typed arrays only: no per-node ids/kinds string arrays, no JSON objects.
    expect('ids' in placement).toBe(false);
    expect('kinds' in placement).toBe(false);
    expect('indexById' in placement).toBe(false);
    expect(placement.domains).toBeInstanceOf(Uint32Array);
    let bytes = 0;
    for (const value of Object.values(placement)) {
      if (ArrayBuffer.isView(value)) bytes += value.byteLength;
    }
    expect(bytes).toBeLessThan(96 * 1024 * 1024);
    expect(heapDeltaMb).toBeLessThan(300);

    // u32 domains above 65,535 survive unchanged.
    expect(placement.domainCount).toBe(domainCount);
    expect(placement.domainRegions.length).toBe(domainCount);
    expect(placement.domains[2]).toBe((2 * 37) % domainCount);
    let maxDomain = 0;
    for (let i = 0; i < placement.domains.length; i += 997) {
      if (placement.domains[i] > maxDomain) maxDomain = placement.domains[i];
    }
    expect(maxDomain).toBeGreaterThan(65_535);

    // Sample containment / finiteness.
    const minSide = scaffold.fissureWidth * 0.85;
    for (let i = 0; i < nodeCount; i += 10_003) {
      const x = placement.positions[i * 3];
      const y = placement.positions[i * 3 + 1];
      const z = placement.positions[i * 3 + 2];
      expect(Number.isFinite(x) && Number.isFinite(y) && Number.isFinite(z)).toBe(true);
      expect(Math.abs(x)).toBeGreaterThanOrEqual(minSide - 1e-5);
      const hemi = placement.hemispheres[i];
      expect(Math.sign(x)).toBe(hemi === 1 ? 1 : -1);
      const { radialDist, envelopeDist } = measureCorticalContainment(x, y, z, hemi);
      expect(radialDist).toBeLessThanOrEqual(envelopeDist * 0.96 + 1e-4);
    }
  }, 45_000);

  it('builds index-only tracts from binary edges without string ids', () => {
    const nodeCount = 5000;
    const edgeCount = 20_000;
    const buffer = buildGraphBinary({
      nodeCount,
      edgeCount,
      domainCount: 900,
      edgeSource: (i) => i % nodeCount,
      edgeTarget: (i) => (i * 13 + 5) % nodeCount,
      edgeKind: (i) => i % 3,
      nodeKind: (i) => (i % 50 === 0 ? 1 : i % 50 === 1 ? 2 : 0),
    });
    const parsed = parseGraphBinary(buffer);
    const placement = placeBinaryGraphInBrain(parsed, { scaffold });
    const tracts = buildBinarySynapticTracts(
      placement,
      parsed.edgeSource,
      parsed.edgeTarget,
      parsed.edgeKind,
      { maxTracts: 200, segments: 8, priorityIndices: [0, 1, 2], activeIndex: 3 },
    );
    expect(tracts.tractCount).toBeGreaterThan(0);
    expect(tracts.tractCount).toBeLessThanOrEqual(200);
    expect(tracts.ribbonIndices.length).toBe(tracts.ribbonIndexCount);
    for (let i = 0; i < tracts.positions.length; i += 997) {
      expect(Number.isFinite(tracts.positions[i])).toBe(true);
    }
  });

  it('spotlights the same members as the object graph: subtree, tagged notes, neighbours', () => {
    // 0 folder A, 1 folder A/B, 2 note in A, 3 note in A/B, 4 topic, 5 loose note
    const edges: Array<[number, number, number]> = [
      [0, 1, 1], [0, 2, 1], [1, 3, 1], [4, 3, 2], [4, 5, 2], [2, 5, 0],
    ];
    const parsed = parseGraphBinary(buildGraphBinary({
      nodeCount: 6,
      edgeCount: edges.length,
      domainCount: 1,
      edgeSource: (i) => edges[i][0],
      edgeTarget: (i) => edges[i][1],
      edgeKind: (i) => edges[i][2],
      nodeKind: (i) => (i < 2 ? 1 : i === 4 ? 2 : 0),
    }));
    const members = (hub: number) => [...binaryFocusSet(parsed, hub)].sort((a, b) => a - b);
    expect(members(0)).toEqual([0, 1, 2, 3]);
    expect(members(4)).toEqual([3, 4, 5]);
    expect(members(2)).toEqual([2, 5]);
    expect(members(99)).toEqual([]);
  });
});
