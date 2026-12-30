import type { NoteFile } from '../types';
import {
  baseNameOf,
  normalizeVaultRelativePath,
  parentRelativePathOf,
} from './vaultTree';

/** localStorage key holding the saved note order for a vault. */
export function vaultOrderKey(vaultPath: string): string {
  return `prism_order_${vaultPath}`;
}

/** Converts an absolute note path into a vault-relative path when possible. */
export function vaultRelativePathForOrder(vaultPath: string, notePath: string): string {
  const raw = String(notePath ?? '').replace(/\\/g, '/');
  const root = String(vaultPath ?? '').replace(/\\/g, '/').replace(/\/+$/, '');
  if (root && raw.toLowerCase().startsWith(`${root.toLowerCase()}/`)) {
    return normalizeVaultRelativePath(raw.slice(root.length + 1));
  }
  return normalizeVaultRelativePath(raw);
}

/** Folder key (vault-relative parent path) used to group ordering. */
export function folderKeyForNote(vaultPath: string, notePath: string): string {
  return parentRelativePathOf(vaultRelativePathForOrder(vaultPath, notePath));
}

/** Reads the persisted order list, tolerating malformed data. */
export function readStoredVaultOrder(
  storage: Pick<Storage, 'getItem'> | undefined | null,
  vaultPath: string,
): string[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(vaultOrderKey(vaultPath));
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((entry): entry is string => typeof entry === 'string' && entry.length > 0);
  } catch {
    return [];
  }
}

/** Persists the note order list. */
export function writeStoredVaultOrder(
  storage: Pick<Storage, 'setItem'> | undefined | null,
  vaultPath: string,
  order: readonly string[],
): void {
  if (!storage) return;
  try {
    storage.setItem(vaultOrderKey(vaultPath), JSON.stringify(order));
  } catch {
    // Storage unavailable — ordering still applies for this session.
  }
}

/**
 * Merges a reordered list of the currently loaded notes in one folder into the
 * full stored order. Unloaded note paths (including ones the user has not
 * scrolled to yet) keep their stored positions and are never overwritten by a
 * partial folder page. Newly seen notes are appended when they were absent
 * from the stored order.
 */
export function mergeFolderOrderIntoStoredOrder(
  storedOrder: readonly string[],
  vaultPath: string,
  folder: string,
  newFolderOrder: readonly string[],
): string[] {
  const folderKey = normalizeVaultRelativePath(folder).toLowerCase();
  const canonical = (path: string) => vaultRelativePathForOrder(vaultPath, path).toLowerCase();
  const loaded = new Set(newFolderOrder.map(canonical));
  const belongs = (path: string) => folderKeyForNote(vaultPath, path).toLowerCase() === folderKey;
  const queue = [...newFolderOrder];
  let queueIndex = 0;
  const result: string[] = [];
  for (const storedPath of storedOrder) {
    if (belongs(storedPath) && loaded.has(canonical(storedPath))) {
      if (queueIndex < queue.length) result.push(queue[queueIndex++]);
      continue;
    }
    result.push(storedPath);
  }
  while (queueIndex < queue.length) result.push(queue[queueIndex++]);
  return result;
}

/** Applies the persisted order to a note list; unknown notes follow sorted by title. */
export function applyStoredVaultOrder<T extends Pick<NoteFile, 'path' | 'title'>>(
  notes: readonly T[],
  storedOrder: readonly string[],
): T[] {
  if (storedOrder.length === 0) return [...notes];
  const byPath = new Map<string, T>();
  for (const note of notes) byPath.set(note.path.toLowerCase(), note);
  const used = new Set<string>();
  const ordered: T[] = [];
  for (const keptPath of storedOrder) {
    const key = keptPath.toLowerCase();
    const note = byPath.get(key);
    if (note && !used.has(key)) {
      used.add(key);
      ordered.push(note);
    }
  }
  if (ordered.length === notes.length) return ordered;
  const remaining = notes
    .filter((note) => !used.has(note.path.toLowerCase()))
    .sort((a, b) => a.title.localeCompare(b.title));
  return [...ordered, ...remaining];
}

export interface FolderReorderResult {
  notes: NoteFile[];
  folder: string;
  folderOrder: string[];
}

/**
 * Moves a loaded note up or down within its own folder's loaded notes and
 * returns the new note array. Notes in other folders keep their positions.
 */
export function reorderNoteWithinFolder(
  notes: readonly NoteFile[],
  vaultPath: string,
  notePath: string,
  direction: 'up' | 'down',
): FolderReorderResult | null {
  const targetKey = notePath.toLowerCase();
  const target = notes.find((note) => note.path.toLowerCase() === targetKey);
  if (!target) return null;
  const folder = folderKeyForNote(vaultPath, target.path);
  const folderKey = folder.toLowerCase();
  const folderIndices: number[] = [];
  for (let index = 0; index < notes.length; index += 1) {
    const candidate = notes[index];
    if (folderKeyForNote(vaultPath, candidate.path).toLowerCase() === folderKey) {
      folderIndices.push(index);
    }
  }
  const position = folderIndices.findIndex((index) => notes[index].path.toLowerCase() === targetKey);
  if (position < 0) return null;
  const neighbourPosition = direction === 'up' ? position - 1 : position + 1;
  if (neighbourPosition < 0 || neighbourPosition >= folderIndices.length) return null;
  const currentIndex = folderIndices[position];
  const neighbourIndex = folderIndices[neighbourPosition];
  const next = [...notes];
  const temp = next[currentIndex];
  next[currentIndex] = next[neighbourIndex];
  next[neighbourIndex] = temp;
  // Folder display order follows ascending positions in the notes array.
  const folderOrder = folderIndices
    .map((index) => next[index].path)
    .filter((path) => path.length > 0);
  return { notes: next, folder, folderOrder };
}

/** Sorts a single folder's loaded notes according to its saved order. */
export function sortFolderNotesByStoredOrder(
  notes: readonly NoteFile[],
  vaultPath: string,
  storedOrder: readonly string[],
): NoteFile[] {
  if (storedOrder.length === 0) return [...notes];
  const indexByPath = new Map<string, number>();
  storedOrder.forEach((path, index) => indexByPath.set(path.toLowerCase(), index));
  return [...notes].sort((a, b) => {
    const ai = indexByPath.get(a.path.toLowerCase());
    const bi = indexByPath.get(b.path.toLowerCase());
    if (ai !== undefined && bi !== undefined) return ai - bi;
    if (ai !== undefined) return -1;
    if (bi !== undefined) return 1;
    return a.title.localeCompare(b.title);
  });
}

/** True when a note path belongs to the given vault-relative folder. */
export function noteBelongsToFolder(vaultPath: string, notePath: string, folder: string): boolean {
  return folderKeyForNote(vaultPath, notePath).toLowerCase() === normalizeVaultRelativePath(folder).toLowerCase();
}

/** Note title helper for paths (used by tests and restore flows). */
export function noteTitleFromPath(path: string): string {
  return baseNameOf(normalizeVaultRelativePath(path)).replace(/\.md$/i, '');
}
