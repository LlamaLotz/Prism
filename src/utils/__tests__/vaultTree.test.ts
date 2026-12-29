// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import {
  buildVaultFolderTree,
  folderItemCount,
  folderItemLabel,
  formatItemCount,
  isIgnoredVaultPath,
  snapshotNoteToNoteFile,
  MAX_VAULT_FOLDER_DEPTH,
} from '../vaultTree';

const note = (relativePath: string, title?: string) => {
  const name = relativePath.split('/').pop() ?? relativePath;
  return {
    path: `/vault/${relativePath}`,
    relativePath,
    name,
    title: title ?? name.replace(/\.md$/i, ''),
    updatedAt: 1,
  };
};

describe('vault tree direct "items" counting', () => {
  it('counts direct subfolders + direct notes (folder1 = 2 items example)', () => {
    const notes = [
      ...Array.from({ length: 40 }, (_, index) => note(`folder1/sub folder 1/Note ${index + 1}.md`)),
      ...Array.from({ length: 3 }, (_, index) => note(`folder1/subfolder 2/Note ${index + 1}.md`)),
    ];
    const { folders } = buildVaultFolderTree(notes, ['folder1', 'folder1/sub folder 1', 'folder1/subfolder 2']);
    expect(folders).toHaveLength(1);
    const folder1 = folders[0];
    expect(folder1.name).toBe('folder1');
    expect(folderItemCount(folder1)).toBe(2);
    expect(folderItemLabel(folder1)).toBe('2 items');

    const sub1 = folder1.children.find((child) => child.name === 'sub folder 1');
    const sub2 = folder1.children.find((child) => child.name === 'subfolder 2');
    expect(sub1 && folderItemLabel(sub1)).toBe('40 items');
    expect(sub2 && folderItemLabel(sub2)).toBe('3 items');
  });

  it('formats singular, plural and empty counts correctly', () => {
    expect(formatItemCount(0)).toBe('0 items');
    expect(formatItemCount(1)).toBe('1 item');
    expect(formatItemCount(2)).toBe('2 items');
    expect(formatItemCount(40)).toBe('40 items');
    const empty = buildVaultFolderTree([], ['EmptyFolder']);
    expect(folderItemCount(empty.folders[0])).toBe(0);
    expect(folderItemLabel(empty.folders[0])).toBe('0 items');
    const one = buildVaultFolderTree([note('One/Only.md')], ['One']);
    expect(folderItemLabel(one.folders[0])).toBe('1 item');
  });

  it('excludes .prism, .git, note metadata and dot-folders from folders and counts', () => {
    const notes = [
      note('folder1/Visible.md'),
      note('.prism/Internal.md'),
      note('.git/Index.md'),
      note('note metadata/Visible.md.meta.json'),
      note('folder1/note metadata/Sidecar.md'),
      note('folder1/.hidden/Secret.md'),
    ];
    const { rootNotes, folders } = buildVaultFolderTree(notes, [
      'folder1',
      '.prism',
      '.git',
      'note metadata',
      'folder1/note metadata',
      'folder1/.hidden',
    ]);
    expect(rootNotes).toHaveLength(0);
    expect(folders.map((folder) => folder.name)).toEqual(['folder1']);
    expect(folderItemCount(folders[0])).toBe(1);
    expect(folders[0].notes.map((entry) => entry.title)).toEqual(['Visible']);
    expect(isIgnoredVaultPath('.prism')).toBe(true);
    expect(isIgnoredVaultPath('note metadata')).toBe(true);
    expect(isIgnoredVaultPath('folder1/.hidden')).toBe(true);
    expect(isIgnoredVaultPath('folder1/Visible.md')).toBe(false);
  });

  it('uses authoritative snapshot directItemCount when folder notes are paged/not loaded', () => {
    const snapshotFolders = [
      {
        relativePath: 'folder1',
        parentRelativePath: '',
        name: 'folder1',
        directFolderCount: 2,
        directNoteCount: 0,
        directItemCount: 2,
      },
      {
        relativePath: 'folder1/sub folder 1',
        parentRelativePath: 'folder1',
        name: 'sub folder 1',
        directFolderCount: 0,
        directNoteCount: 40,
        directItemCount: 40,
      },
      {
        relativePath: 'folder1/subfolder 2',
        parentRelativePath: 'folder1',
        name: 'subfolder 2',
        directFolderCount: 0,
        directNoteCount: 3,
        directItemCount: 3,
      },
    ];
    const { folders } = buildVaultFolderTree([], [], snapshotFolders);
    expect(folderItemLabel(folders[0])).toBe('2 items');
    const sub1 = folders[0].children.find((child) => child.name === 'sub folder 1');
    const sub2 = folders[0].children.find((child) => child.name === 'subfolder 2');
    expect(sub1 && folderItemLabel(sub1)).toBe('40 items');
    expect(sub2 && folderItemLabel(sub2)).toBe('3 items');
  });

  it('exposes the backend 32-level folder depth limit and snapshot note conversion', () => {
    expect(MAX_VAULT_FOLDER_DEPTH).toBe(32);
    const converted = snapshotNoteToNoteFile({
      path: 'C:/Vault/FolderA/Intro.md',
      relativePath: 'FolderA/Intro.md',
      title: 'Intro',
      updatedAt: 1735000000,
    });
    expect(converted).toMatchObject({
      path: 'C:/Vault/FolderA/Intro.md',
      relativePath: 'FolderA/Intro.md',
      name: 'Intro.md',
      title: 'Intro',
      updatedAt: 1735000000,
    });
  });
});
