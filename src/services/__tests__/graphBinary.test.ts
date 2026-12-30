import { describe, expect, it } from 'vitest';
import {
  GRAPH_BINARY_FORMAT_VERSION,
  GRAPH_BINARY_HEADER_BYTES,
  GRAPH_BINARY_MAGIC,
  parseGraphBinary,
} from '../graphBinary';

interface BuildInput {
  graphVersion?: bigint;
  nodeCount: number;
  edgeCount: number;
  domainCount: number;
  edgeSource?: number[];
  edgeTarget?: number[];
  degree?: number[];
  domain?: number[];
  domainHash?: number[];
  edgeKind?: number[];
  nodeKind?: number[];
}

const align4 = (offset: number) => Math.ceil(offset / 4) * 4;

function offsetsFor(nodeCount: number, edgeCount: number, domainCount: number) {
  let offset = GRAPH_BINARY_HEADER_BYTES;
  const edgeSource = offset;
  offset = align4(offset + edgeCount * 4);
  const edgeTarget = offset;
  offset = align4(offset + edgeCount * 4);
  const degree = offset;
  offset = align4(offset + nodeCount * 4);
  const domain = offset;
  offset = align4(offset + nodeCount * 4);
  const domainHash = offset;
  offset = align4(offset + domainCount * 4);
  const edgeKind = offset;
  offset = align4(offset + edgeCount);
  const nodeKind = offset;
  offset = align4(offset + nodeCount);
  return {
    edgeSource,
    edgeTarget,
    degree,
    domain,
    domainHash,
    edgeKind,
    nodeKind,
    totalBytes: offset,
  };
}

function buildGraphBinary(input: BuildInput): ArrayBuffer {
  const offsets = offsetsFor(input.nodeCount, input.edgeCount, input.domainCount);
  const buffer = new ArrayBuffer(offsets.totalBytes);
  const view = new DataView(buffer);
  for (let i = 0; i < GRAPH_BINARY_MAGIC.length; i += 1) {
    view.setUint8(i, GRAPH_BINARY_MAGIC.charCodeAt(i));
  }
  view.setUint32(4, GRAPH_BINARY_FORMAT_VERSION, true);
  view.setBigUint64(8, input.graphVersion ?? 17n, true);
  view.setUint32(16, input.nodeCount, true);
  view.setUint32(20, input.edgeCount, true);
  view.setUint32(24, input.domainCount, true);
  view.setUint32(28, 0, true);

  new Uint32Array(buffer, offsets.edgeSource, input.edgeCount).set(input.edgeSource ?? []);
  new Uint32Array(buffer, offsets.edgeTarget, input.edgeCount).set(input.edgeTarget ?? []);
  new Uint32Array(buffer, offsets.degree, input.nodeCount).set(input.degree ?? []);
  new Uint32Array(buffer, offsets.domain, input.nodeCount).set(input.domain ?? []);
  new Uint32Array(buffer, offsets.domainHash, input.domainCount).set(input.domainHash ?? []);
  new Uint8Array(buffer, offsets.edgeKind, input.edgeCount).set(input.edgeKind ?? []);
  new Uint8Array(buffer, offsets.nodeKind, input.nodeCount).set(input.nodeKind ?? []);
  return buffer;
}

describe('parseGraphBinary', () => {
  it('parses sections with odd edge and node counts, honoring 4-byte padding', () => {
    const offsets = offsetsFor(3, 5, 2);
    // 32 header + 20 + 20 + 12 + 12 + 8 + pad4(5) + pad4(3) = 116
    expect(offsets.totalBytes).toBe(116);
    const buffer = buildGraphBinary({
      graphVersion: 42n,
      nodeCount: 3,
      edgeCount: 5,
      domainCount: 2,
      edgeSource: [0, 1, 2, 0, 1],
      edgeTarget: [1, 2, 0, 2, 0],
      degree: [2, 4, 3],
      domain: [0, 1, 0],
      domainHash: [0xaaaa_bbbb, 0xcccc_dddd],
      edgeKind: [0, 1, 2, 0, 1],
      nodeKind: [0, 1, 2],
    });
    const parsed = parseGraphBinary(buffer);

    expect(parsed.formatVersion).toBe(1);
    expect(parsed.graphVersion).toBe(42);
    expect(parsed.nodeCount).toBe(3);
    expect(parsed.edgeCount).toBe(5);
    expect(parsed.domainCount).toBe(2);
    expect(parsed.flags).toBe(0);
    expect(Array.from(parsed.edgeSource)).toEqual([0, 1, 2, 0, 1]);
    expect(Array.from(parsed.edgeTarget)).toEqual([1, 2, 0, 2, 0]);
    expect(Array.from(parsed.degree)).toEqual([2, 4, 3]);
    expect(Array.from(parsed.domain)).toEqual([0, 1, 0]);
    expect(Array.from(parsed.domainHash)).toEqual([0xaaaa_bbbb, 0xcccc_dddd]);
    expect(Array.from(parsed.edgeKind)).toEqual([0, 1, 2, 0, 1]);
    expect(Array.from(parsed.nodeKind)).toEqual([0, 1, 2]);

    // Views, not copies: same backing buffer and aligned byte offsets.
    expect(parsed.edgeSource.buffer).toBe(buffer);
    expect(parsed.edgeTarget.byteOffset).toBe(offsets.edgeTarget);
    expect(parsed.degree.byteOffset % 4).toBe(0);
    expect(parsed.domain.byteOffset % 4).toBe(0);
    expect(parsed.domainHash.byteOffset % 4).toBe(0);
    expect(parsed.edgeKind.byteOffset).toBe(offsets.edgeKind);
    expect(parsed.edgeKind.byteLength).toBe(5);
    expect(parsed.nodeKind.byteOffset).toBe(offsets.nodeKind);
    expect(parsed.nodeKind.byteLength).toBe(3);
    // Padding bytes between sections are zero.
    const bytes = new Uint8Array(buffer);
    expect(Array.from(bytes.slice(offsets.edgeKind + 5, offsets.nodeKind))).toEqual([0, 0, 0]);
    expect(Array.from(bytes.slice(offsets.nodeKind + 3, offsets.totalBytes))).toEqual([0]);
  });

  it('supports more than 65,535 domains with u32 domain values', () => {
    const domainCount = 70_000;
    const buffer = buildGraphBinary({
      nodeCount: 2,
      edgeCount: 0,
      domainCount,
      degree: [1, 2],
      domain: [69_999, 65_536],
      domainHash: new Array(domainCount).fill(0),
      nodeKind: [0, 0],
    });
    const parsed = parseGraphBinary(buffer);
    expect(parsed.domainCount).toBe(domainCount);
    expect(parsed.domainHash.length).toBe(domainCount);
    expect(parsed.domain[0]).toBe(69_999);
    expect(parsed.domain[1]).toBe(65_536);
    expect(parsed.domainHash.buffer).toBe(buffer);
  });

  it('handles zero nodes, edges, and domains', () => {
    const buffer = buildGraphBinary({ nodeCount: 0, edgeCount: 0, domainCount: 0 });
    expect(buffer.byteLength).toBe(GRAPH_BINARY_HEADER_BYTES);
    const parsed = parseGraphBinary(buffer);
    expect(parsed.nodeCount).toBe(0);
    expect(parsed.edgeCount).toBe(0);
    expect(parsed.domainCount).toBe(0);
    expect(parsed.edgeSource.length).toBe(0);
    expect(parsed.nodeKind.length).toBe(0);
    expect(parsed.edgeSource.buffer).toBe(buffer);
  });

  it('throws clear errors for bad magic, unknown version, and short buffers', () => {
    const valid = buildGraphBinary({
      nodeCount: 3,
      edgeCount: 5,
      domainCount: 2,
      edgeSource: [0, 1, 2, 0, 1],
      edgeTarget: [1, 2, 0, 2, 0],
      degree: [2, 4, 3],
      domain: [0, 1, 0],
      domainHash: [1, 2],
      edgeKind: [0, 1, 2, 0, 1],
      nodeKind: [0, 1, 2],
    });

    const badMagic = valid.slice(0);
    new Uint8Array(badMagic)[0] = 'X'.charCodeAt(0);
    expect(() => parseGraphBinary(badMagic)).toThrow(/magic/i);

    const badVersion = valid.slice(0);
    new DataView(badVersion).setUint32(4, 2, true);
    expect(() => parseGraphBinary(badVersion)).toThrow(/version/i);

    const shortHeader = new ArrayBuffer(16);
    expect(() => parseGraphBinary(shortHeader)).toThrow(/header/i);

    const truncated = valid.slice(0, valid.byteLength - 1);
    expect(() => parseGraphBinary(truncated)).toThrow(/truncated|shorter/i);
  });
});
