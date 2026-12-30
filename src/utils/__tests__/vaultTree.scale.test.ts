// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { buildVaultFolderTree } from '../vaultTree';

describe('vault tree scale', () => {
  it('builds a wide folder set quickly without duplicate children', () => {
    const folderCount = 20_000;
    const folders = Array.from({ length: folderCount }, (_, index) => `Wide/Folder ${index}`);
    const originalIncludes = Array.prototype.includes;
    let largeArrayIncludes = 0;
    Array.prototype.includes = function (...args) {
      if (this.length > 1000) largeArrayIncludes += 1;
      return originalIncludes.apply(this, args);
    };
    let roots;
    try {
      ({ folders: roots } = buildVaultFolderTree([], ['Wide', ...folders]));
    } finally {
      Array.prototype.includes = originalIncludes;
    }
    expect(roots).toHaveLength(1);
    const wide = roots[0];
    expect(wide.relativePath).toBe('Wide');
    expect(wide.children).toHaveLength(folderCount);
    expect(new Set(wide.children.map((child) => child.relativePath)).size).toBe(folderCount);
    // The old children.includes(node) membership check scanned the growing
    // child list once per folder (quadratic); the Set lookup never does.
    expect(largeArrayIncludes).toBe(0);
  });
});
