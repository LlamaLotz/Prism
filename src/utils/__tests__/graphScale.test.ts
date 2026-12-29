// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it } from 'vitest';
import { limitInteractiveGraph, MAX_INTERACTIVE_FORCE_NODES } from '../graphScale';

describe('limitInteractiveGraph high-scale subset', () => {
  it('returns large graphs unchanged when under the cap', () => {
    const graph = {
      nodes: [
        { id: 'A.md', title: 'A', exists: true, linksCount: 1 },
        { id: 'B.md', title: 'B', exists: true, linksCount: 1 },
      ],
      links: [{ source: 'A.md', target: 'B.md' }],
    };
    const subset = limitInteractiveGraph(graph, { maxNodes: 2500 });
    expect(subset.truncated).toBe(false);
    expect(subset.nodes).toBe(graph.nodes);
    expect(subset.links).toBe(graph.links);
  });

  it('keeps the active note, 2-hop neighborhood and top-degree hubs while preserving exact degrees', () => {
    const total = 4000;
    const nodes = Array.from({ length: total }, (_, index) => ({
      id: `N${index}.md`,
      title: `N${index}`,
      exists: true,
      linksCount: index === 0 ? 50 : index,
    }));
    const links = [
      { source: 'N0.md', target: 'N1.md' },
      { source: 'N1.md', target: 'N2.md' },
      { source: 'N2.md', target: 'N3.md' },
      { source: 'N199.md', target: 'N200.md' },
    ];
    const subset = limitInteractiveGraph(
      { nodes, links },
      { activeNote: { path: '/vault/N0.md', relativePath: 'N0.md', title: 'N0', name: 'N0.md', updatedAt: 1 }, maxNodes: 10 },
    );
    expect(subset.truncated).toBe(true);
    expect(MAX_INTERACTIVE_FORCE_NODES).toBe(2500);
    expect(subset.nodes.length).toBeLessThanOrEqual(10);
    const ids = new Set(subset.nodes.map((node) => node.id));
    expect(ids.has('N0.md')).toBe(true);
    expect(ids.has('N1.md')).toBe(true);
    expect(ids.has('N2.md')).toBe(true);
    const active = subset.nodes.find((node) => node.id === 'N0.md');
    expect(active.linksCount).toBe(50);
    for (const link of subset.links) {
      expect(ids.has(link.source)).toBe(true);
      expect(ids.has(link.target)).toBe(true);
    }
    // Top-degree hubs fill the remaining slots.
    expect(ids.has('N3999.md')).toBe(true);
  });
});
