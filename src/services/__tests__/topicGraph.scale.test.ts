// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { topicId, withTopics, type TopicGroup } from '../topicGraph';

describe('topicGraph resolveNote map lookup', () => {
  it('resolves full vault paths by longest suffix without a linear note scan', () => {
    const nodes = Array.from({ length: 25_000 }, (_, i) => ({
      id: `Folder${i % 50}/Nested${i % 7}/Note ${i}.md`,
      title: `Note ${i}`,
      exists: true,
      linksCount: 0,
      kind: 'note' as const,
    }));
    const groups: TopicGroup[] = [
      ['research', [[`/vault/Folder12/Nested5/Note 12.md`, 'Note 12']]],
      ['dup', [['/vault/Folder3/Nested3/Note 3.md', 'Note 3']]],
    ];
    const started = performance.now();
    const result = withTopics({ nodes, links: [] }, groups);
    const durationMs = performance.now() - started;

    // 25k note nodes should resolve quickly via maps.
    expect(durationMs).toBeLessThan(1500);
    const researchLinks = result.links.filter((link) => link.source === topicId('research'));
    expect(researchLinks).toEqual([
      { source: topicId('research'), target: 'Folder12/Nested5/Note 12.md', kind: 'topic' },
    ]);
    const dupLinks = result.links.filter((link) => link.source === topicId('dup'));
    expect(dupLinks).toEqual([
      { source: topicId('dup'), target: 'Folder3/Nested3/Note 3.md', kind: 'topic' },
    ]);
  });

  it('keeps exact-id, unique-title and duplicate-title fallbacks intact', () => {
    const nodes = [
      { id: 'A/One.md', title: 'One', exists: true, linksCount: 0, kind: 'note' as const },
      { id: 'B/Same.md', title: 'Same', exists: true, linksCount: 0, kind: 'note' as const },
      { id: 'C/Same.md', title: 'Same', exists: true, linksCount: 0, kind: 'note' as const },
      { id: 'D/Unique.md', title: 'Unique', exists: true, linksCount: 0, kind: 'note' as const },
    ];
    const result = withTopics(
      { nodes, links: [] },
      [
        ['mixed', [['A/One.md', 'ignored'], ['B/Same.md', 'Same'], ['ignored-id', 'Unique']]],
      ],
    );
    const links = result.links.filter((link) => link.source === topicId('mixed'));
    expect(links.map((link) => link.target).sort()).toEqual(['A/One.md', 'B/Same.md', 'D/Unique.md']);
  });
});
