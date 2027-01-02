// Binary parser and typed IPC wrappers for the Neural View
// (`get_neural_projection_binary` and friends). Layout is defined in
// docs/IPC_CONTRACT.md: little-endian 48-byte header followed by naturally
// 4-byte-aligned sections. All returned arrays are views over the input
// buffer (no copies).
import { invoke } from '@tauri-apps/api/core';

export const NEURAL_BINARY_MAGIC = 'PRN1';
export const NEURAL_BINARY_FORMAT_VERSION = 1;
export const NEURAL_BINARY_HEADER_BYTES = 48;

export const FLAG_CACHED_READY = 1 << 0;
export const FLAG_COMPUTING = 1 << 1;
export const FLAG_STALE = 1 << 2;
export const FLAG_GEOMETRIC_FALLBACK = 1 << 3;
export const FLAG_GEMMA_AVAILABLE = 1 << 4;

export type NeuralPalette =
  | 'prism-cyan'
  | 'synapse-violet'
  | 'emerald'
  | 'solar-amber'
  | 'monochrome';

export type NeuralLayoutKind = 'umap' | 'geometric_fallback' | 'none';

export type NeuralProjectionState = 'idle' | 'ready' | 'computing' | 'empty' | 'error';

export interface NeuralFolderEntry {
  index: number;
  path: string;
  name: string;
  count: number;
}

export interface NeuralFoldersPayload {
  stale: boolean;
  projectionVersion: number;
  activeNoteIndex: number | null;
  folders: NeuralFolderEntry[];
}

export interface NeuralHoverMetaItem {
  index: number;
  kind: 'note' | 'block';
  notePath: string;
  title: string;
  folder: string;
  updatedAtSec: number;
  blockHeading: string | null;
  blockAnchor: string | null;
  blockLine: number | null;
}

export interface NeuralHoverMetaPayload {
  stale: boolean;
  items: NeuralHoverMetaItem[];
}

export interface NeuralProjectionStatus {
  state: NeuralProjectionState;
  projectionVersion: number;
  layoutKind: NeuralLayoutKind;
  matryoshkaDim: number;
  modelSignature: string;
  embeddedNotes: number;
  embeddedBlocks: number;
  totalVaultNotes: number;
  computedAtSec: number;
  stale: boolean;
  progress: number;
  message: string | null;
}

export interface NeuralProjectionProgressEvent {
  vaultPath: string;
  state: 'computing' | 'ready' | 'error';
  projectionVersion: number;
  layoutKind: NeuralLayoutKind;
  embeddedNotes: number;
  totalVaultNotes: number;
  progress: number;
  message: string | null;
}

export interface ParsedNeuralBinary {
  formatVersion: number;
  projectionVersion: number;
  noteCount: number;
  blockCount: number;
  folderCount: number;
  totalVaultNotes: number;
  embeddedNoteCount: number;
  flags: number;
  matryoshkaDim: number;
  computedAtSec: number;
  noteXYZ: Float32Array;
  noteFolderIdx: Uint32Array;
  noteFolderHash: Uint32Array;
  noteTimestampSec: Uint32Array;
  noteDegree: Uint32Array;
  blockParentIdx: Uint32Array;
  blockDeltaXYZ: Float32Array;
  /** Derived flag booleans (bit 0..4). */
  cachedReady: boolean;
  computing: boolean;
  stale: boolean;
  geometricFallback: boolean;
  gemmaAvailable: boolean;
}

export function parseNeuralBinary(buffer: ArrayBuffer): ParsedNeuralBinary {
  if (!(buffer instanceof ArrayBuffer)) {
    throw new TypeError('Invalid neural binary: expected an ArrayBuffer');
  }
  if (buffer.byteLength < NEURAL_BINARY_HEADER_BYTES) {
    throw new Error(
      `Invalid neural binary: buffer is ${buffer.byteLength} bytes, shorter than the ${NEURAL_BINARY_HEADER_BYTES}-byte header`,
    );
  }
  const view = new DataView(buffer);
  const magic = String.fromCharCode(
    view.getUint8(0),
    view.getUint8(1),
    view.getUint8(2),
    view.getUint8(3),
  );
  if (magic !== NEURAL_BINARY_MAGIC) {
    throw new Error(
      `Invalid neural binary: bad magic "${magic}" (expected "${NEURAL_BINARY_MAGIC}")`,
    );
  }
  const formatVersion = view.getUint32(4, true);
  if (formatVersion !== NEURAL_BINARY_FORMAT_VERSION) {
    throw new Error(
      `Invalid neural binary: unsupported format version ${formatVersion} (expected ${NEURAL_BINARY_FORMAT_VERSION})`,
    );
  }
  const projectionVersion = Number(view.getBigUint64(8, true));
  const noteCount = view.getUint32(16, true);
  const blockCount = view.getUint32(20, true);
  const folderCount = view.getUint32(24, true);
  const totalVaultNotes = view.getUint32(28, true);
  const embeddedNoteCount = view.getUint32(32, true);
  const flags = view.getUint32(36, true);
  const matryoshkaDim = view.getUint32(40, true);
  const computedAtSec = view.getUint32(44, true);

  // Sections, in order, no padding (all offsets remain 4-byte aligned):
  // noteXYZ (12n) + noteFolderIdx (4n) + noteFolderHash (4f) +
  // noteTimestampSec (4n) + noteDegree (4n) + blockParentIdx (4b) +
  // blockDeltaXYZ (12b) = 24n + 4f + 16b.
  const expectedBytes =
    NEURAL_BINARY_HEADER_BYTES + noteCount * 24 + folderCount * 4 + blockCount * 16;
  if (buffer.byteLength !== expectedBytes) {
    throw new Error(
      `Invalid neural binary: buffer is ${buffer.byteLength} bytes but header declares ` +
        `${expectedBytes} bytes (${noteCount} notes, ${folderCount} folders, ${blockCount} blocks)`,
    );
  }

  let offset = NEURAL_BINARY_HEADER_BYTES;
  const noteXYZOffset = offset;
  offset += noteCount * 12;
  const noteFolderIdxOffset = offset;
  offset += noteCount * 4;
  const noteFolderHashOffset = offset;
  offset += folderCount * 4;
  const noteTimestampSecOffset = offset;
  offset += noteCount * 4;
  const noteDegreeOffset = offset;
  offset += noteCount * 4;
  const blockParentIdxOffset = offset;
  offset += blockCount * 4;
  const blockDeltaXYZOffset = offset;

  return {
    formatVersion,
    projectionVersion,
    noteCount,
    blockCount,
    folderCount,
    totalVaultNotes,
    embeddedNoteCount,
    flags,
    matryoshkaDim,
    computedAtSec,
    noteXYZ: new Float32Array(buffer, noteXYZOffset, noteCount * 3),
    noteFolderIdx: new Uint32Array(buffer, noteFolderIdxOffset, noteCount),
    noteFolderHash: new Uint32Array(buffer, noteFolderHashOffset, folderCount),
    noteTimestampSec: new Uint32Array(buffer, noteTimestampSecOffset, noteCount),
    noteDegree: new Uint32Array(buffer, noteDegreeOffset, noteCount),
    blockParentIdx: new Uint32Array(buffer, blockParentIdxOffset, blockCount),
    blockDeltaXYZ: new Float32Array(buffer, blockDeltaXYZOffset, blockCount * 3),
    cachedReady: (flags & FLAG_CACHED_READY) !== 0,
    computing: (flags & FLAG_COMPUTING) !== 0,
    stale: (flags & FLAG_STALE) !== 0,
    geometricFallback: (flags & FLAG_GEOMETRIC_FALLBACK) !== 0,
    gemmaAvailable: (flags & FLAG_GEMMA_AVAILABLE) !== 0,
  };
}

// ── Typed IPC wrappers (flat Tauri arguments) ────────────────────────────────

export function getNeuralProjectionBinary(includeBlocks = false): Promise<ArrayBuffer> {
  return invoke<ArrayBuffer>('get_neural_projection_binary', { includeBlocks: Boolean(includeBlocks) });
}

export function getNeuralFolders(
  projectionVersion: number,
  activeNotePath?: string | null,
): Promise<NeuralFoldersPayload> {
  return invoke<NeuralFoldersPayload>('get_neural_folders', {
    projectionVersion,
    activeNotePath: activeNotePath ?? null,
  });
}

export function getNeuralHoverMeta(
  projectionVersion: number,
  kind: 'note' | 'block',
  indices: number[],
): Promise<NeuralHoverMetaPayload> {
  return invoke<NeuralHoverMetaPayload>('get_neural_hover_meta', {
    projectionVersion,
    kind,
    indices,
  });
}

export function getNeuralProjectionStatus(): Promise<NeuralProjectionStatus> {
  return invoke<NeuralProjectionStatus>('get_neural_projection_status');
}

export function recomputeNeuralProjection(
  matryoshkaDim?: 128 | 256 | number,
): Promise<NeuralProjectionStatus> {
  return invoke<NeuralProjectionStatus>('recompute_neural_projection', {
    matryoshkaDim: matryoshkaDim ?? 256,
  });
}
