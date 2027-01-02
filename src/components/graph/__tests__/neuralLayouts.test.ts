import { describe, expect, it } from 'vitest';
import {
  buildBrainLayout,
  buildClustersLayout,
  buildFolderTrailIndices,
  buildGalaxyLayout,
  buildLifelinesLayout,
  buildMonthlyActivityBins,
  buildNeuralLayout,
  NEURAL_BRAIN_SCALE,
  NEURAL_POSITION_SCALE,
  NEURAL_WORLD_BOUND,
  type NeuralLayoutInput,
} from '../neuralLayouts';
import { measureCorticalContainment } from '../brainGeometry';

function makeInput(noteCount: number, folderCount: number): NeuralLayoutInput {
  const noteXYZ = new Float32Array(noteCount * 3);
  const noteFolderIdx = new Uint32Array(noteCount);
  const noteTimestampSec = new Uint32Array(noteCount);
  const baseTs = Math.floor(Date.UTC(2025, 0, 5) / 1000);
  for (let i = 0; i < noteCount; i += 1) {
    const a = i * 2.399963229728653;
    const r = ((i * 37) % 100) / 100;
    noteXYZ[i * 3] = Math.cos(a) * r;
    noteXYZ[i * 3 + 1] = Math.sin(a * 0.7) * 0.8;
    noteXYZ[i * 3 + 2] = Math.sin(a) * r;
    noteFolderIdx[i] = i % folderCount;
    // Spread across ~8 months deterministically, with out-of-order timestamps.
    const dayOffset = ((i * 19) % 240);
    noteTimestampSec[i] = baseTs + dayOffset * 86_400;
  }
  return {
    noteCount,
    noteXYZ,
    noteFolderIdx,
    noteTimestampSec,
    folderCount,
  };
}

function assertBoundedAndFinite(positions: Float32Array, expectedNotes: number) {
  expect(positions.length).toBe(expectedNotes * 3);
  for (let i = 0; i < positions.length; i += 1) {
    const v = positions[i];
    expect(Number.isFinite(v)).toBe(true);
    expect(Math.abs(v)).toBeLessThanOrEqual(NEURAL_WORLD_BOUND + 1e-6);
  }
}

describe('neuralLayouts', () => {
  it('galaxy scales raw UMAP coordinates by 2.2 deterministically and sanitizes NaNs', () => {
    const raw = new Float32Array([0, 0.5, -1, Number.NaN, 2, -0.25]);
    const out = buildGalaxyLayout(raw, 2);
    assertBoundedAndFinite(out, 2);
    expect(out[0]).toBeCloseTo(0);
    expect(out[1]).toBeCloseTo(0.5 * NEURAL_POSITION_SCALE);
    expect(out[2]).toBeCloseTo(-1 * NEURAL_POSITION_SCALE);
    expect(out[3]).toBe(0);
    expect(out[4]).toBeCloseTo(NEURAL_WORLD_BOUND);
    expect(out[5]).toBeCloseTo(-0.25 * NEURAL_POSITION_SCALE);
  });

  it('brain maps folders proportionally across both hemispheres inside the cortical envelope', () => {
    const input = makeInput(240, 6);
    const out = buildBrainLayout(input);
    const outAgain = buildBrainLayout(input);
    expect(out).toEqual(outAgain);
    assertBoundedAndFinite(out, input.noteCount);

    let leftCount = 0;
    let rightCount = 0;
    for (let i = 0; i < input.noteCount; i += 1) {
      const bx = out[i * 3] / NEURAL_BRAIN_SCALE;
      const by = out[i * 3 + 1] / NEURAL_BRAIN_SCALE;
      const bz = out[i * 3 + 2] / NEURAL_BRAIN_SCALE;
      const hemi = bx >= 0 ? 1 : 0;
      if (hemi === 0) leftCount += 1;
      else rightCount += 1;
      const { ratio } = measureCorticalContainment(bx, by, bz, hemi);
      expect(ratio).toBeLessThanOrEqual(0.96);
    }
    expect(leftCount).toBeGreaterThan(0);
    expect(rightCount).toBeGreaterThan(0);
    expect(Math.abs(leftCount - rightCount)).toBeLessThanOrEqual(input.noteCount * 0.25);
  });

  it('clusters separates folder spheres and supports topic grouping when provided', () => {
    const input = makeInput(180, 4);
    const folderPos = buildClustersLayout(input, 'folder');
    assertBoundedAndFinite(folderPos, input.noteCount);

    // Compute centroids per folder and verify clear separation.
    const centroids = Array.from({ length: 4 }, () => [0, 0, 0, 0]);
    for (let i = 0; i < input.noteCount; i += 1) {
      const f = input.noteFolderIdx[i];
      centroids[f][0] += folderPos[i * 3];
      centroids[f][1] += folderPos[i * 3 + 1];
      centroids[f][2] += folderPos[i * 3 + 2];
      centroids[f][3] += 1;
    }
    const pts = centroids.map(([x, y, z, n]) => [x / n, y / n, z / n]);
    for (let a = 0; a < pts.length; a += 1) {
      for (let b = a + 1; b < pts.length; b += 1) {
        const dist = Math.hypot(
          pts[a][0] - pts[b][0],
          pts[a][1] - pts[b][1],
          pts[a][2] - pts[b][2],
        );
        expect(dist).toBeGreaterThan(1.0);
      }
    }

    // Topic grouping produces a different arrangement when topics differ from folders.
    const noteTopicIdx = new Uint32Array(input.noteCount);
    for (let i = 0; i < input.noteCount; i += 1) noteTopicIdx[i] = i % 3;
    const topicPos = buildClustersLayout(
      { ...input, noteTopicIdx, topicCount: 3 },
      'topic',
    );
    assertBoundedAndFinite(topicPos, input.noteCount);
    let maxDiff = 0;
    for (let i = 0; i < folderPos.length; i += 1) {
      maxDiff = Math.max(maxDiff, Math.abs(folderPos[i] - topicPos[i]));
    }
    expect(maxDiff).toBeGreaterThan(0.2);
  });

  it('lifelines orders notes chronologically along the timeline axis', () => {
    const input = makeInput(120, 3);
    const out = buildLifelinesLayout(input);
    assertBoundedAndFinite(out, input.noteCount);

    const indices = Array.from({ length: input.noteCount }, (_, i) => i).sort(
      (a, b) => input.noteTimestampSec[a] - input.noteTimestampSec[b],
    );
    for (let k = 1; k < indices.length; k += 1) {
      const prev = indices[k - 1];
      const curr = indices[k];
      const prevTs = input.noteTimestampSec[prev];
      const currTs = input.noteTimestampSec[curr];
      if (currTs > prevTs) {
        expect(out[curr * 3]).toBeGreaterThan(out[prev * 3]);
      } else {
        expect(out[curr * 3]).toBeCloseTo(out[prev * 3], 6);
      }
    }
  });

  it('buildNeuralLayout dispatches cleanly across all four modes', () => {
    const input = makeInput(48, 3);
    for (const mode of ['galaxy', 'brain', 'clusters', 'lifelines'] as const) {
      const out = buildNeuralLayout(mode, input);
      assertBoundedAndFinite(out, input.noteCount);
    }
  });

  it('buildMonthlyActivityBins aggregates sorted UTC YYYY-MM bins and ignores zero timestamps', () => {
    const ts = new Uint32Array([
      Math.floor(Date.UTC(2025, 2, 10) / 1000), // Mar 2025
      Math.floor(Date.UTC(2025, 0, 2) / 1000), // Jan 2025
      0, // ignored
      Math.floor(Date.UTC(2025, 0, 28) / 1000), // Jan 2025
      Math.floor(Date.UTC(2025, 2, 15) / 1000), // Mar 2025
      Math.floor(Date.UTC(2025, 1, 12) / 1000), // Feb 2025
    ]);
    const bins = buildMonthlyActivityBins(ts);
    expect(bins.map((b) => [b.key, b.count])).toEqual([
      ['2025-01', 2],
      ['2025-02', 1],
      ['2025-03', 2],
    ]);
    expect(bins[0].label).toBe('Jan 2025');
    expect(bins[0].startSec).toBe(Math.floor(Date.UTC(2025, 0, 1) / 1000));
    expect(bins[0].endSec).toBe(Math.floor(Date.UTC(2025, 1, 1) / 1000));
  });

  it('buildFolderTrailIndices returns folder notes sorted by timestamp with index tie-break', () => {
    const folderIdx = new Uint32Array([0, 1, 0, 0, 2, 0]);
    const timestamps = new Uint32Array([300, 100, 200, 200, 50, 100]);
    const trail = buildFolderTrailIndices(folderIdx, timestamps, 0);
    expect(Array.from(trail)).toEqual([5, 2, 3, 0]);
    expect(buildFolderTrailIndices(folderIdx, timestamps, 99).length).toBe(0);
  });
});
