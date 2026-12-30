// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { buildVaultFolderTree } from '../vaultTree';

describe('vault tree scale', () => {
  it('builds a wide folder set quickly without duplicate children', () => {
    const folderCount = 20_000;
    const folders = Array.from({ length: folderCount }, (_, index) => `Wide/Folder ${index}`);
    const started = performance.now();
    const { folders: roots } = buildVaultFolderTree([], ['Wide', ...folders]);
    const elapsed = performance.now() - started;
    expect(roots).toHaveLength(1);
    const wide = roots[0];
    expect(wide.relativePath).toBe('Wide');
    expect(wide.children).toHaveLength(folderCount);
    expect(new Set(wide.children.map((child) => child.relativePath)).size).toBe(folderCount);
    // Quadratic includes() took seconds at this width; linear Set lookup is tiny.
    expect(elapsed).toBeLessThan(2000);
  });
});
