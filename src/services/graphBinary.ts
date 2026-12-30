// Parser for the compact `get_graph_binary` IPC payload.
// Layout is defined in docs/IPC_CONTRACT.md: little-endian header plus
// 4-byte-padded typed-array sections. All returned arrays are views over the
// input buffer (no copies).

export const GRAPH_BINARY_MAGIC = 'PRG1';
export const GRAPH_BINARY_FORMAT_VERSION = 1;
export const GRAPH_BINARY_HEADER_BYTES = 32;

export const GRAPH_NODE_KIND = {
  note: 0,
  folder: 1,
  topic: 2,
  missing: 3,
} as const;

export const GRAPH_EDGE_KIND = {
  link: 0,
  contains: 1,
  topic: 2,
} as const;

export interface ParsedGraphBinary {
  formatVersion: number;
  graphVersion: number;
  nodeCount: number;
  edgeCount: number;
  domainCount: number;
  flags: number;
  edgeSource: Uint32Array;
  edgeTarget: Uint32Array;
  degree: Uint32Array;
  domain: Uint32Array;
  domainHash: Uint32Array;
  edgeKind: Uint8Array;
  nodeKind: Uint8Array;
}

const align4 = (offset: number): number => Math.ceil(offset / 4) * 4;

export function parseGraphBinary(buffer: ArrayBuffer): ParsedGraphBinary {
  if (!(buffer instanceof ArrayBuffer)) {
    throw new TypeError('Invalid graph binary: expected an ArrayBuffer');
  }
  if (buffer.byteLength < GRAPH_BINARY_HEADER_BYTES) {
    throw new Error(
      `Invalid graph binary: buffer is ${buffer.byteLength} bytes, shorter than the ${GRAPH_BINARY_HEADER_BYTES}-byte header`,
    );
  }
  const view = new DataView(buffer);
  const magic = String.fromCharCode(
    view.getUint8(0),
    view.getUint8(1),
    view.getUint8(2),
    view.getUint8(3),
  );
  if (magic !== GRAPH_BINARY_MAGIC) {
    throw new Error(
      `Invalid graph binary: bad magic "${magic}" (expected "${GRAPH_BINARY_MAGIC}")`,
    );
  }
  const formatVersion = view.getUint32(4, true);
  if (formatVersion !== GRAPH_BINARY_FORMAT_VERSION) {
    throw new Error(
      `Invalid graph binary: unsupported format version ${formatVersion} (expected ${GRAPH_BINARY_FORMAT_VERSION})`,
    );
  }
  const graphVersion = Number(view.getBigUint64(8, true));
  const nodeCount = view.getUint32(16, true);
  const edgeCount = view.getUint32(20, true);
  const domainCount = view.getUint32(24, true);
  const flags = view.getUint32(28, true);

  let offset = GRAPH_BINARY_HEADER_BYTES;
  const edgeSourceOffset = offset;
  offset = align4(offset + edgeCount * 4);
  const edgeTargetOffset = offset;
  offset = align4(offset + edgeCount * 4);
  const degreeOffset = offset;
  offset = align4(offset + nodeCount * 4);
  const domainOffset = offset;
  offset = align4(offset + nodeCount * 4);
  const domainHashOffset = offset;
  offset = align4(offset + domainCount * 4);
  const edgeKindOffset = offset;
  offset = align4(offset + edgeCount);
  const nodeKindOffset = offset;
  offset = align4(offset + nodeCount);
  const expectedBytes = offset;

  if (buffer.byteLength < expectedBytes) {
    throw new Error(
      `Invalid graph binary: truncated buffer; header declares ${expectedBytes} bytes ` +
        `(${nodeCount} nodes, ${edgeCount} edges, ${domainCount} domains) but got ${buffer.byteLength}`,
    );
  }

  return {
    formatVersion,
    graphVersion,
    nodeCount,
    edgeCount,
    domainCount,
    flags,
    edgeSource: new Uint32Array(buffer, edgeSourceOffset, edgeCount),
    edgeTarget: new Uint32Array(buffer, edgeTargetOffset, edgeCount),
    degree: new Uint32Array(buffer, degreeOffset, nodeCount),
    domain: new Uint32Array(buffer, domainOffset, nodeCount),
    domainHash: new Uint32Array(buffer, domainHashOffset, domainCount),
    edgeKind: new Uint8Array(buffer, edgeKindOffset, edgeCount),
    nodeKind: new Uint8Array(buffer, nodeKindOffset, nodeCount),
  };
}
