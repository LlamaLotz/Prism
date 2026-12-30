import { describe, expect, it } from 'vitest';
import { graphFromNeighborhood } from '../graphNeighborhood';

const node = (id: string) => ({ id, title: id, exists: true, linksCount: 1 });

// Rust: totalNodes = notes + missing notes + topics (only with includeTopics),
// hiddenTopics = topics that were not returned.
const payload = (totalNodes: number, hiddenTopics: number) => ({
  version: 1,
  totalNodes,
  totalLinks: 0,
  truncated: true,
  hiddenTopics,
  nodes: [node('A.md'), node('folder:Work'), node('topic:one'), node('topic:two')],
  links: [],
});

describe('graphFromNeighborhood counts', () => {
  it('does not count topics as notes when the layer is on', () => {
    // 1,000 notes, two topics shown, 14 hidden.
    const { info } = graphFromNeighborhood(payload(1016, 14), true);
    expect(info.totalNotes).toBe(1000);
  });

  it('takes the total as it is when the layer is off', () => {
    const { info } = graphFromNeighborhood(payload(1000, 14), false);
    expect(info.totalNotes).toBe(1000);
  });
});
