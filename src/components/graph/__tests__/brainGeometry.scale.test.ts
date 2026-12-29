// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import {
  buildBrainSpatialGrid,
  buildSynapticTracts,
  generateBrainScaffold,
  placeNotesInBrain,
  queryBrainSpatialRay,
} from '../brainGeometry';
import {
  clampBrainNodeSize,
  DEFAULT_BRAIN_NODE_SIZE,
  MAX_BRAIN_NODE_SIZE,
  MIN_BRAIN_NODE_SIZE,
} from '../../../defaultSettings';

const nodes = Array.from({ length: 12 }, (_, index) => ({
  id: `Folder/Note ${index}.md`,
  title: `Note ${index}`,
  kind: 'note',
  exists: true,
  linksCount: 2,
}));
const links = Array.from({ length: 10 }, (_, index) => ({
  source: `Folder/Note ${index}.md`,
  target: `Folder/Note ${index + 1}.md`,
  kind: 'link',
}));

describe('brainGeometry ribbon + node size scaling', () => {
  const scaffold = generateBrainScaffold();

  it('generates camera-facing ribbon attributes with analytic tangents and indices', () => {
    const placement = placeNotesInBrain(nodes, links, { nodeColor: '#38bdf8', scaffold });
    const tracts = buildSynapticTracts(placement, links, { maxTracts: 20, segments: 6 });
    expect(tracts.tractCount).toBeGreaterThan(0);
    expect(tracts.ribbonSides.length).toBe(tracts.ribbonVertexCount);
    expect(tracts.ribbonPositions.length).toBe(tracts.ribbonVertexCount * 3);
    expect(tracts.ribbonTangents.length).toBe(tracts.ribbonVertexCount * 3);
    expect(tracts.ribbonIndices.length).toBe(tracts.tractCount * 6 * 6);
    expect(tracts.ribbonIndexCount).toBe(tracts.ribbonIndices.length);

    for (let i = 0; i < tracts.ribbonVertexCount; i += 1) {
      expect(tracts.ribbonSides[i] === -1 || tracts.ribbonSides[i] === 1).toBe(true);
      const tx = tracts.ribbonTangents[i * 3];
      const ty = tracts.ribbonTangents[i * 3 + 1];
      const tz = tracts.ribbonTangents[i * 3 + 2];
      const length = Math.hypot(tx, ty, tz);
      expect(Number.isFinite(length)).toBe(true);
      expect(length).toBeCloseTo(1, 4);
      const px = tracts.ribbonPositions[i * 3];
      const py = tracts.ribbonPositions[i * 3 + 1];
      const pz = tracts.ribbonPositions[i * 3 + 2];
      expect(Number.isFinite(px) && Number.isFinite(py) && Number.isFinite(pz)).toBe(true);
    }
    // Each pair of side vertices sits at the same sample point.
    for (let i = 0; i < tracts.ribbonVertexCount; i += 2) {
      expect(tracts.ribbonPositions[i * 3]).toBeCloseTo(tracts.ribbonPositions[(i + 1) * 3], 6);
      expect(tracts.ribbonPositions[i * 3 + 1]).toBeCloseTo(tracts.ribbonPositions[(i + 1) * 3 + 1], 6);
      expect(tracts.ribbonPositions[i * 3 + 2]).toBeCloseTo(tracts.ribbonPositions[(i + 1) * 3 + 2], 6);
    }
    for (const index of tracts.ribbonIndices) {
      expect(index).toBeLessThan(tracts.ribbonVertexCount);
    }
    // Backwards-compatible line geometry still exists for existing tests.
    expect(tracts.lineVertexCount).toBe(tracts.tractCount * 6 * 2);
  });

  it('clamps brainNodeSize to the contract bounds and falls back to 1 for non-finite values', () => {
    expect(MIN_BRAIN_NODE_SIZE).toBe(0.35);
    expect(MAX_BRAIN_NODE_SIZE).toBe(2.5);
    expect(DEFAULT_BRAIN_NODE_SIZE).toBe(1);
    expect(clampBrainNodeSize(0.1)).toBe(0.35);
    expect(clampBrainNodeSize(0.35)).toBe(0.35);
    expect(clampBrainNodeSize(1)).toBe(1);
    expect(clampBrainNodeSize(1.5)).toBe(1.5);
    expect(clampBrainNodeSize(9)).toBe(2.5);
    expect(clampBrainNodeSize(Number.NaN)).toBe(1);
    expect(clampBrainNodeSize(undefined)).toBe(1);
  });
});

describe('brain spatial voxel grid', () => {
  it('defaults to 24^3 under 100k nodes and adapts to 48^3 at 100k+', () => {
    const small = buildBrainSpatialGrid(new Float32Array(99_999 * 3), 99_999);
    expect(small.dim).toBe(24);
    expect(small.cellOffsets.length).toBe(24 * 24 * 24 + 1);
    const large = buildBrainSpatialGrid(new Float32Array(100_000 * 3), 100_000);
    expect(large.dim).toBe(48);
    expect(large.cellOffsets.length).toBe(48 * 48 * 48 + 1);
    expect(large.cellOffsets[48 * 48 * 48]).toBe(100_000);
    // Explicit dim override is always honored.
    const explicit = buildBrainSpatialGrid(new Float32Array(100_000 * 3), 100_000, { dim: 24 });
    expect(explicit.dim).toBe(24);
  });

  it('builds 24^3 cell offsets covering every node and queries ray candidates', () => {
    const positions = new Float32Array([
      0, 0, 0,
      0.1, 0, 0,
      -0.1, 0, 0,
      0.9, 0.9, 0.9,
    ]);
    const grid = buildBrainSpatialGrid(positions, 4);
    expect(grid.dim).toBe(24);
    expect(grid.cellOffsets.length).toBe(24 * 24 * 24 + 1);
    expect(grid.cellOffsets[24 * 24 * 24]).toBe(4);
    expect(grid.nodeIndices.length).toBe(4);

    const candidates = queryBrainSpatialRay(grid, [0, 0, 2], [0, 0, -1], { neighborRadius: 1 });
    expect(candidates).toContain(0);
    expect(candidates).toContain(1);
    expect(candidates).toContain(2);
    expect(candidates).not.toContain(3);
  });

  it('keeps candidate sets compact for a large placement', () => {
    const count = 20000;
    const positions = new Float32Array(count * 3);
    for (let i = 0; i < count; i += 1) {
      positions[i * 3] = ((i % 97) / 97 - 0.5) * 2.4;
      positions[i * 3 + 1] = (((i * 7) % 89) / 89 - 0.5) * 2.4;
      positions[i * 3 + 2] = (((i * 13) % 83) / 83 - 0.5) * 2.4;
    }
    const grid = buildBrainSpatialGrid(positions, count);
    const candidates = queryBrainSpatialRay(grid, [3.2, 0, 0], [-1, 0, 0], { neighborRadius: 1 });
    expect(candidates.length).toBeGreaterThan(0);
    expect(candidates.length).toBeLessThan(count * 0.5);
    expect(new Set(candidates).size).toBe(candidates.length);
  });
});
