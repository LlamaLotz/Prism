// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { noteGraph } from '../folderGraph';

describe('noteGraph canonical resolution with duplicate titles', () => {
  it('resolves same-folder sibling titles before deterministic fallback', () => {
    const result = noteGraph({
      version: 1,
      nodes: [
        { id: 'FolderA/Intro.md', title: 'Intro', exists: true },
        { id: 'FolderB/Intro.md', title: 'Intro', exists: true },
        { id: 'FolderA/Source.md', title: 'Source', exists: true },
        { id: 'FolderB/Source.md', title: 'Source', exists: true },
        { id: 'FolderC/Orphan.md', title: 'Orphan', exists: true },
      ],
      links: [
        { source: 'FolderA/Source.md', target: 'Intro' },
        { source: 'FolderB/Source.md', target: 'Intro' },
      ],
    }, '/vault');

    expect(result.nodes.some((node) => node.exists === false)).toBe(false);
    expect(result.links).toEqual(
      expect.arrayContaining([
        { source: 'FolderA/Source.md', target: 'FolderA/Intro.md' },
        { source: 'FolderB/Source.md', target: 'FolderB/Intro.md' },
      ]),
    );
    expect(result.links).toHaveLength(2);
  });

  it('keeps outgoing links from duplicate-titled notes and resolves path-qualified links', () => {
    const result = noteGraph({
      version: 2,
      nodes: [
        { id: 'FolderA/Intro.md', title: 'Intro', exists: true },
        { id: 'FolderB/Intro.md', title: 'Intro', exists: true },
        { id: 'FolderB/Methods.md', title: 'Methods', exists: true },
        { id: 'FolderA/Other.md', title: 'Other', exists: true },
        { id: 'FolderA/Index.md', title: 'Index', exists: true },
        { id: 'FolderB/Index.md', title: 'Index', exists: true },
      ],
      links: [
        // Path-qualified without `.md` from a duplicate-titled note.
        { source: 'FolderA/Intro.md', target: 'FolderB/Intro' },
        // Path-qualified with `.md` from a duplicate-titled note.
        { source: 'FolderB/Intro.md', target: 'FolderA/Other.md' },
        // Title resolution that collides with another folder's title.
        { source: 'FolderB/Index.md', target: 'Methods' },
      ],
    });

    expect(result.nodes.filter((node) => node.id === 'FolderB/Intro.md')).toHaveLength(1);
    expect(result.nodes.some((node) => node.exists === false)).toBe(false);
    const sources = result.links.map((link) => link.source);
    expect(sources).toContain('FolderA/Intro.md');
    expect(sources).toContain('FolderB/Index.md');
    expect(result.links).toEqual(
      expect.arrayContaining([
        { source: 'FolderA/Intro.md', target: 'FolderB/Intro.md' },
        { source: 'FolderB/Intro.md', target: 'FolderA/Other.md' },
        { source: 'FolderB/Index.md', target: 'FolderB/Methods.md' },
      ]),
    );
    // Exact full-vault linksCount degrees are preserved/incremented.
    const folderBIntro = result.nodes.find((node) => node.id === 'FolderB/Intro.md');
    expect(folderBIntro.linksCount).toBeGreaterThanOrEqual(2);
  });

  it('falls back to deterministic first match instead of dropping edges or creating ghosts', () => {
    const result = noteGraph({
      nodes: [
        { id: 'FolderB/Intro.md', title: 'Intro', exists: true },
        { id: 'FolderA/Intro.md', title: 'Intro', exists: true },
        { id: 'FolderC/Source.md', title: 'Source', exists: true },
      ],
      links: [{ source: 'FolderC/Source.md', target: 'Intro' }],
    });

    expect(result.nodes.some((node) => node.exists === false)).toBe(false);
    expect(result.links).toEqual([{ source: 'FolderC/Source.md', target: 'FolderA/Intro.md' }]);
  });
});
