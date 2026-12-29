// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { segmentContent } from '../markdownParser';

describe('segmentContent large-vault scaling', () => {
  it('fast-returns plain text without touching the title index', () => {
    const hostile = {
      *[Symbol.iterator]() {
        throw new Error('title index should not be touched for plain lines');
      },
    };
    const result = segmentContent('ordinary paragraph without links', hostile as any);
    expect(result).toEqual([{ type: 'text', content: 'ordinary paragraph without links' }]);
  });

  it('resolves links in O(1) against a Set or array and honors resolvedRefs overrides', () => {
    const titles = new Set(['intro', 'folderb/methods']);
    const wiki = segmentContent('See [[Intro]] and [[FolderA/New]]', titles, new Map([['foldera/new', true]]));
    expect(wiki).toEqual([
      { type: 'text', content: 'See ' },
      { type: 'wiki-link', content: '[[Intro]]', target: 'Intro', alias: undefined, blockId: undefined, exists: true },
      { type: 'text', content: ' and ' },
      {
        type: 'wiki-link',
        content: '[[FolderA/New]]',
        target: 'FolderA/New',
        alias: undefined,
        blockId: undefined,
        exists: true,
      },
    ]);
    const markdown = segmentContent('[Methods](FolderB/Methods.md) and [Missing](Missing.md)', [
      'methods',
      'folderb/methods',
    ]);
    expect(markdown[0]).toMatchObject({
      type: 'wiki-link',
      target: 'FolderB/Methods',
      exists: true,
    });
    expect(markdown[2]).toMatchObject({ type: 'wiki-link', target: 'Missing', exists: false });
  });
});
