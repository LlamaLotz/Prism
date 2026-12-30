// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import {
  applyStoredVaultOrder,
  mergeFolderOrderIntoStoredOrder,
  readStoredVaultOrder,
  reorderNoteWithinFolder,
  writeStoredVaultOrder,
  vaultOrderKey,
} from '../vaultOrder';

const vault = '/vault';
const note = (relativePath: string) => {
  const name = relativePath.split('/').pop() ?? relativePath;
  return {
    path: `/vault/${relativePath}`,
    relativePath,
    name,
    title: name.replace(/\.md$/i, ''),
    updatedAt: 1,
  };
};

const storage = () => {
  const values = new Map<string, string>();
  return {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
    values,
  };
};

describe('vault note ordering', () => {
  it('saves reordering per folder and keeps unloaded stored paths intact', () => {
    const stored = [
      '/vault/Folder/First.md',
      '/vault/Other/Keep.md',
      '/vault/Folder/Unloaded.md',
      '/vault/Folder/Second.md',
    ];
    const merged = mergeFolderOrderIntoStoredOrder(stored, vault, 'Folder', [
      '/vault/Folder/Second.md',
      '/vault/Folder/First.md',
    ]);
    expect(merged).toEqual([
      '/vault/Folder/Second.md',
      '/vault/Other/Keep.md',
      '/vault/Folder/Unloaded.md',
      '/vault/Folder/First.md',
    ]);
  });

  it('appends newly loaded folder paths that were not in stored order', () => {
    const merged = mergeFolderOrderIntoStoredOrder(
      ['/vault/Folder/Existing.md', '/vault/Folder/Unloaded.md'],
      vault,
      'Folder',
      ['/vault/Folder/New.md', '/vault/Folder/Existing.md'],
    );
    expect(merged).toEqual([
      '/vault/Folder/New.md',
      '/vault/Folder/Unloaded.md',
      '/vault/Folder/Existing.md',
    ]);
  });

  it('reorders within the note folder only, merging with stored order', () => {
    const memory = storage();
    const stored = [
      '/vault/A/One.md',
      '/vault/A/Two.md',
      '/vault/A/Unloaded.md',
      '/vault/B/Stay.md',
    ];
    writeStoredVaultOrder(memory, vault, stored);
    expect(readStoredVaultOrder(memory, vault)).toEqual(stored);
    expect(memory.values.has(vaultOrderKey(vault))).toBe(true);

    const notes = [
      note('A/One.md'),
      note('B/Stay.md'),
      note('A/Two.md'),
    ];
    const result = reorderNoteWithinFolder(notes, vault, '/vault/A/Two.md', 'up');
    expect(result).not.toBeNull();
    expect(result.folder).toBe('A');
    expect(result.notes.map((entry) => entry.relativePath)).toEqual([
      'A/Two.md',
      'B/Stay.md',
      'A/One.md',
    ]);
    expect(result.folderOrder).toEqual(['/vault/A/Two.md', '/vault/A/One.md']);

    const merged = mergeFolderOrderIntoStoredOrder(stored, vault, result.folder, result.folderOrder);
    expect(merged).toEqual([
      '/vault/A/Two.md',
      '/vault/A/One.md',
      '/vault/A/Unloaded.md',
      '/vault/B/Stay.md',
    ]);
    writeStoredVaultOrder(memory, vault, merged);
    expect(readStoredVaultOrder(memory, vault)).toEqual(merged);
  });

  it('does not move across folder boundaries or past the ends', () => {
    const notes = [note('A/One.md'), note('B/Only.md')];
    expect(reorderNoteWithinFolder(notes, vault, '/vault/A/One.md', 'up')).toBeNull();
    expect(reorderNoteWithinFolder(notes, vault, '/vault/B/Only.md', 'down')).toBeNull();
  });

  it('applies saved order to loaded notes and sorts remaining notes by title', () => {
    const ordered = applyStoredVaultOrder(
      [note('B.md'), note('A.md'), note('C.md')],
      ['/vault/C.md', '/vault/B.md'],
    );
    expect(ordered.map((entry) => entry.relativePath)).toEqual(['C.md', 'B.md', 'A.md']);
  });
});
