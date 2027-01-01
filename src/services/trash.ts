import { invoke } from '@tauri-apps/api/core';
import { afterSaves, pendingPaths } from './noteIO';

/** A deleted note or folder that can still be restored (`list_trash`). */
export interface TrashItem {
  id: string;
  /** Relative to the vault, with forward slashes. */
  originalPath: string;
  title: string;
  /** Seconds since 1970. */
  deletedAt: number;
  kind: 'note' | 'folder';
  noteCount: number;
  size: number;
}

export interface RestoredItem {
  path: string;
  relativePath: string;
  title: string;
  kind: TrashItem['kind'];
}

export const listTrash = (): Promise<TrashItem[]> => invoke('list_trash');
export const restoreTrashItem = (id: string): Promise<RestoredItem> => invoke('restore_trash_item', { id });
export const deleteTrashItem = (id: string): Promise<void> => invoke('delete_trash_item', { id });
export const emptyTrash = (): Promise<void> => invoke('empty_trash');

/**
 * Writes what is typed at or under `path` before it is deleted, so that what is
 * restored later has it. False when some text could not be written.
 */
export async function saveBeforeDelete(path: string): Promise<boolean> {
  window.dispatchEvent(new Event('prism-editor-flush'));
  await new Promise((resolve) => setTimeout(resolve, 0));
  await afterSaves(path, async () => {});
  return pendingPaths(path).length === 0;
}
