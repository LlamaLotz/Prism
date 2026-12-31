import { describe, expect, it } from 'vitest';
import { LabelPool, rankLabelNodes, textureBytes } from '../labelPool';

describe('label pool', () => {
  it('keeps the highest ranked labels that fit and destroys the rest first', () => {
    const destroyed: string[] = [];
    const pool = new LabelPool<string>((value) => destroyed.push(value), 30);
    const request = (key: string) => ({ key, bytes: 10 });
    pool.plan(['a', 'b', 'c', 'd'].map(request));
    pool.fill((key) => key, () => true);
    expect([pool.get('a'), pool.get('c'), pool.get('d'), pool.bytes]).toEqual(['a', 'c', undefined, 30]);
    pool.plan(['d', 'a', 'b', 'c'].map(request));
    expect(destroyed).toEqual(['c']);
    expect(pool.bytes).toBe(20);
    pool.fill((key) => key, () => false);
    expect([pool.get('d'), pool.bytes, pool.pending]).toEqual(['d', 30, false]);
    pool.clear();
    expect([destroyed.length, pool.bytes]).toEqual([4, 0]);
  });

  it('creates one label per turn when the frame is used up', () => {
    const pool = new LabelPool<string>(() => {}, 100);
    pool.plan([{ key: 'a', bytes: 1 }, { key: 'b', bytes: 1 }]);
    pool.fill((key) => key, () => false);
    expect([pool.get('a'), pool.get('b'), pool.pending]).toEqual(['a', undefined, true]);
  });

  it('ranks the open note, the hovered neighbourhood, the focus, then degree', () => {
    const nodes = ['hub', 'open', 'hover', 'near', 'member', 'other'].map((id, i) => ({ id, title: id, linksCount: i }));
    const order = rankLabelNodes(nodes, [{ source: 'near', target: 'hover' }], {
      activeTitle: 'open',
      hoveredId: 'hover',
      focus: { hubId: 'hub', ids: new Set(['hub', 'member']) },
    });
    expect(order.map((node) => node.id)).toEqual(['open', 'hover', 'near', 'hub', 'member', 'other']);
  });

  it('counts mipmaps', () => {
    expect(textureBytes(300, 300)).toBe(480000);
  });
});
