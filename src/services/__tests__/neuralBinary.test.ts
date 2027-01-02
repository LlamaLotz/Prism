import { describe, expect, it } from 'vitest';
import {
  FLAG_CACHED_READY,
  FLAG_COMPUTING,
  FLAG_GEMMA_AVAILABLE,
  FLAG_GEOMETRIC_FALLBACK,
  FLAG_STALE,
  NEURAL_BINARY_FORMAT_VERSION,
  NEURAL_BINARY_HEADER_BYTES,
  NEURAL_BINARY_MAGIC,
  parseNeuralBinary,
} from '../neuralBinary';
import {
  buildNeuralSpatialGrid,
  pickNeuralPoint,
} from '../../components/graph/neuralSpatialIndex';

interface NeuralInput {
  projectionVersion?: bigint;
  noteCount: number;
  blockCount?: number;
  folderCount: number;
  totalVaultNotes?: number;
  embeddedNoteCount?: number;
  flags?: number;
  matryoshkaDim?: number;
  computedAtSec?: number;
  noteXYZ?: number[];
  noteFolderIdx?: number[];
  noteFolderHash?: number[];
  noteTimestampSec?: number[];
  noteDegree?: number[];
  blockParentIdx?: number[];
  blockDeltaXYZ?: number[];
}

function expectedLength(noteCount: number, folderCount: number, blockCount: number): number {
  return NEURAL_BINARY_HEADER_BYTES + noteCount * 24 + folderCount * 4 + blockCount * 16;
}

function buildNeuralBinary(input: NeuralInput): ArrayBuffer {
  const blockCount = input.blockCount ?? 0;
  const buffer = new ArrayBuffer(expectedLength(input.noteCount, input.folderCount, blockCount));
  const view = new DataView(buffer);
  for (let i = 0; i < NEURAL_BINARY_MAGIC.length; i += 1) {
    view.setUint8(i, NEURAL_BINARY_MAGIC.charCodeAt(i));
  }
  view.setUint32(4, NEURAL_BINARY_FORMAT_VERSION, true);
  view.setBigUint64(8, input.projectionVersion ?? 17n, true);
  view.setUint32(16, input.noteCount, true);
  view.setUint32(20, blockCount, true);
  view.setUint32(24, input.folderCount, true);
  view.setUint32(28, input.totalVaultNotes ?? input.noteCount, true);
  view.setUint32(32, input.embeddedNoteCount ?? input.noteCount, true);
  view.setUint32(36, input.flags ?? 0, true);
  view.setUint32(40, input.matryoshkaDim ?? 256, true);
  view.setUint32(44, input.computedAtSec ?? 1_700_000_000, true);

  let offset = NEURAL_BINARY_HEADER_BYTES;
  new Float32Array(buffer, offset, input.noteCount * 3).set(input.noteXYZ ?? []);
  offset += input.noteCount * 12;
  new Uint32Array(buffer, offset, input.noteCount).set(input.noteFolderIdx ?? []);
  offset += input.noteCount * 4;
  new Uint32Array(buffer, offset, input.folderCount).set(input.noteFolderHash ?? []);
  offset += input.folderCount * 4;
  new Uint32Array(buffer, offset, input.noteCount).set(input.noteTimestampSec ?? []);
  offset += input.noteCount * 4;
  new Uint32Array(buffer, offset, input.noteCount).set(input.noteDegree ?? []);
  offset += input.noteCount * 4;
  new Uint32Array(buffer, offset, blockCount).set(input.blockParentIdx ?? []);
  offset += blockCount * 4;
  new Float32Array(buffer, offset, blockCount * 3).set(input.blockDeltaXYZ ?? []);
  return buffer;
}

describe('parseNeuralBinary', () => {
  it('parses a header and all note sections without blocks', () => {
    const buffer = buildNeuralBinary({
      projectionVersion: 42n,
      noteCount: 2,
      folderCount: 3,
      totalVaultNotes: 900,
      embeddedNoteCount: 2,
      flags: FLAG_CACHED_READY | FLAG_GEMMA_AVAILABLE,
      matryoshkaDim: 128,
      computedAtSec: 1_700_000_123,
      noteXYZ: [0.5, -0.25, 0.125, -0.5, 0.75, -0.125],
      noteFolderIdx: [0, 2],
      noteFolderHash: [11, 22, 33],
      noteTimestampSec: [1_600_000_000, 1_600_000_100],
      noteDegree: [5, 9],
    });

    const parsed = parseNeuralBinary(buffer);
    expect(parsed.formatVersion).toBe(NEURAL_BINARY_FORMAT_VERSION);
    expect(parsed.projectionVersion).toBe(42);
    expect(parsed.noteCount).toBe(2);
    expect(parsed.blockCount).toBe(0);
    expect(parsed.folderCount).toBe(3);
    expect(parsed.totalVaultNotes).toBe(900);
    expect(parsed.embeddedNoteCount).toBe(2);
    expect(parsed.flags).toBe(FLAG_CACHED_READY | FLAG_GEMMA_AVAILABLE);
    expect(parsed.matryoshkaDim).toBe(128);
    expect(parsed.computedAtSec).toBe(1_700_000_123);

    expect(parsed.cachedReady).toBe(true);
    expect(parsed.computing).toBe(false);
    expect(parsed.stale).toBe(false);
    expect(parsed.geometricFallback).toBe(false);
    expect(parsed.gemmaAvailable).toBe(true);

    expect(Array.from(parsed.noteXYZ)).toEqual([0.5, -0.25, 0.125, -0.5, 0.75, -0.125]);
    expect(Array.from(parsed.noteFolderIdx)).toEqual([0, 2]);
    expect(Array.from(parsed.noteFolderHash)).toEqual([11, 22, 33]);
    expect(Array.from(parsed.noteTimestampSec)).toEqual([1_600_000_000, 1_600_000_100]);
    expect(Array.from(parsed.noteDegree)).toEqual([5, 9]);
    expect(parsed.blockParentIdx.length).toBe(0);
    expect(parsed.blockDeltaXYZ.length).toBe(0);

    // Zero-copy views over the original buffer.
    expect(parsed.noteXYZ.buffer).toBe(buffer);
    expect(parsed.noteFolderIdx.buffer).toBe(buffer);
    expect(parsed.noteFolderHash.buffer).toBe(buffer);
    expect(parsed.noteTimestampSec.buffer).toBe(buffer);
    expect(parsed.noteDegree.buffer).toBe(buffer);
    expect(parsed.blockParentIdx.buffer).toBe(buffer);
    expect(parsed.blockDeltaXYZ.buffer).toBe(buffer);
  });

  it('parses block sections and derives every flag bit', () => {
    const allFlags =
      FLAG_CACHED_READY |
      FLAG_COMPUTING |
      FLAG_STALE |
      FLAG_GEOMETRIC_FALLBACK |
      FLAG_GEMMA_AVAILABLE;
    const buffer = buildNeuralBinary({
      noteCount: 1,
      folderCount: 1,
      blockCount: 2,
      flags: allFlags,
      noteXYZ: [0.1, 0.2, 0.3],
      noteFolderIdx: [0],
      noteFolderHash: [7],
      noteTimestampSec: [1234],
      noteDegree: [3],
      blockParentIdx: [0, 0],
      blockDeltaXYZ: [0.01, 0.02, 0.03, -0.04, 0.05, -0.06],
    });

    const parsed = parseNeuralBinary(buffer);
    expect(parsed.noteCount).toBe(1);
    expect(parsed.blockCount).toBe(2);
    expect(parsed.cachedReady).toBe(true);
    expect(parsed.computing).toBe(true);
    expect(parsed.stale).toBe(true);
    expect(parsed.geometricFallback).toBe(true);
    expect(parsed.gemmaAvailable).toBe(true);
    expect(Array.from(parsed.blockParentIdx)).toEqual([0, 0]);
    const delta = Array.from(parsed.blockDeltaXYZ);
    expect(delta).toHaveLength(6);
    expect(delta[0]).toBeCloseTo(0.01, 5);
    expect(delta[3]).toBeCloseTo(-0.04, 5);
    expect(delta[5]).toBeCloseTo(-0.06, 5);
  });

  it('rejects non-ArrayBuffer input with a TypeError', () => {
    expect(() => parseNeuralBinary(new Uint8Array(64) as unknown as ArrayBuffer)).toThrow(TypeError);
    expect(() => parseNeuralBinary(null as unknown as ArrayBuffer)).toThrow(TypeError);
  });

  it('rejects bad magic, unsupported versions, and wrong lengths', () => {
    const buffer = buildNeuralBinary({ noteCount: 2, folderCount: 1 });
    new DataView(buffer).setUint8(0, 'X'.charCodeAt(0));
    expect(() => parseNeuralBinary(buffer)).toThrow(/bad magic/i);

    const versioned = buildNeuralBinary({ noteCount: 1, folderCount: 1 });
    new DataView(versioned).setUint32(4, 2, true);
    expect(() => parseNeuralBinary(versioned)).toThrow(/format version/i);

    expect(() => parseNeuralBinary(new ArrayBuffer(16))).toThrow(/48-byte header/i);

    const truncated = buildNeuralBinary({ noteCount: 4, folderCount: 2 }).slice(0, 40);
    expect(() => parseNeuralBinary(truncated)).toThrow();
    const short = buildNeuralBinary({ noteCount: 4, folderCount: 2 }).slice(0, 100);
    expect(() => parseNeuralBinary(short)).toThrow(/header declares/i);
  });
});

describe('neuralSpatialIndex', () => {
  it('picks the nearest point along a ray', () => {
    const positions = new Float32Array([
      0, 0, 0, // index 0 (far)
      2, 0, 0, // index 1 (near)
      0, 1, 0, // index 2 (off ray)
    ]);
    const grid = buildNeuralSpatialGrid(positions, 0.1);
    const hit = pickNeuralPoint(grid, [5, 0, 0], [-1, 0, 0], 100);
    expect(hit).not.toBeNull();
    expect(hit!.index).toBe(1);
    // Origin at x=5; point center at x=2 with radius 0.1 -> entry 2.9.
    expect(Math.sqrt(hit!.distanceSq)).toBeCloseTo(2.9, 4);
  });

  it('returns null when the ray misses every point', () => {
    const grid = buildNeuralSpatialGrid(new Float32Array([1, 1, 1, -1, -1, -1]), 0.08);
    expect(pickNeuralPoint(grid, [5, -5, 5], [0, 1, 0], 100)).toBeNull();
    expect(pickNeuralPoint(grid, [-3, 0, 0], [-1, 0, 0], 100)).toBeNull();
    expect(pickNeuralPoint(grid, [3, 0, 0], [1, 0, 0], 1)).toBeNull();
  });

  it('ignores points behind the ray origin and handles composed block positions', () => {
    const notePositions = new Float32Array([0, 0, 0]);
    const delta = [0.6, 0, 0];
    const blockPositions = new Float32Array([
      notePositions[0] + delta[0],
      notePositions[1] + delta[1],
      notePositions[2] + delta[2],
    ]);
    const noteGrid = buildNeuralSpatialGrid(notePositions, 0.05);
    const blockGrid = buildNeuralSpatialGrid(blockPositions, 0.05);

    // Looking from x=+3 toward -x: block at 0.6 is nearer than note 0 at 0.
    const origin = [3, 0, 0];
    const direction = [-1, 0, 0];
    const noteHit = pickNeuralPoint(noteGrid, origin, direction, 100);
    const blockHit = pickNeuralPoint(blockGrid, origin, direction, 100);
    expect(noteHit?.index).toBe(0);
    expect(blockHit?.index).toBe(0);
    expect(blockHit!.distanceSq).toBeLessThan(noteHit!.distanceSq);

    // Points behind the origin are not picked when looking away.
    expect(pickNeuralPoint(noteGrid, [2, 0, 0], [1, 0, 0], 100)).toBeNull();
  });

  it('requires every index in a grid of many points to be reachable', () => {
    const count = 64;
    const positions = new Float32Array(count * 3);
    for (let i = 0; i < count; i += 1) {
      positions[i * 3] = (i % 4) * 0.4 - 0.6;
      positions[i * 3 + 1] = (Math.floor(i / 4) % 4) * 0.4 - 0.6;
      positions[i * 3 + 2] = Math.floor(i / 16) * 0.4 - 0.4;
    }
    const grid = buildNeuralSpatialGrid(positions, 0.04);
    for (let i = 0; i < count; i += 1) {
      const px = positions[i * 3];
      const py = positions[i * 3 + 1];
      const pz = positions[i * 3 + 2];
      const hit = pickNeuralPoint(grid, [px, py, pz + 1], [0, 0, -1], 1.5);
      expect(hit).not.toBeNull();
    }
  });
});
