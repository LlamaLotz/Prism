import { describe, expect, it } from 'vitest';
import {
  chooseLabels,
  LABEL_SCALE_FLOOR,
  LABEL_TEXTURE_BUDGET_BYTES,
  LabelPool,
  rankLabelNodes,
  textureBytes,
} from '../labelPool';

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

  it('ranks the pinned hub and its members, then degree', () => {
    const nodes = ['hub', 'a', 'member', 'b'].map((id, i) => ({ id, linksCount: i }));
    const order = rankLabelNodes(nodes, { hubId: 'hub', ids: new Set(['hub', 'member']) });
    expect(order.map((node) => node.id)).toEqual(['hub', 'member', 'b', 'a']);
  });

  // A typical title is about 600 label units wide, a label 264 tall.
  const bytesOf = (title: string, scale: number) =>
    textureBytes(Math.ceil((560 + (Number(title) % 5) * 20) * scale), Math.ceil(264 * scale));
  const titles = (count: number) => Array.from({ length: count }, (_, i) => String(i));
  const used = (chosen: { scale: number; titles: string[] }) =>
    chosen.titles.reduce((sum, title) => sum + bytesOf(title, chosen.scale), 0)
    + 3 * bytesOf('4', 1.5);

  it.each([300, 1000, 1700])('keeps all %i labels of a vault by shrinking them', (count) => {
    const chosen = chooseLabels(titles(count), bytesOf, 1.5);
    expect(chosen.titles).toHaveLength(count);
    expect(chosen.scale).toBeGreaterThanOrEqual(LABEL_SCALE_FLOOR);
    expect(used(chosen)).toBeLessThanOrEqual(LABEL_TEXTURE_BUDGET_BYTES);
  });

  it('keeps full quality while everything fits', () => {
    expect(chooseLabels(titles(40), bytesOf, 1.5).scale).toBe(1.5);
  });

  it('leaves the lowest ranked labels out only at the floor', () => {
    const chosen = chooseLabels(titles(2600), bytesOf, 1.5);
    expect(chosen.scale).toBe(LABEL_SCALE_FLOOR);
    expect(chosen.titles.length).toBeLessThan(2600);
    expect(chosen.titles[0]).toBe('0');
    expect(used(chosen)).toBeLessThanOrEqual(LABEL_TEXTURE_BUDGET_BYTES);
  });

  it('counts mipmaps', () => {
    expect(textureBytes(300, 300)).toBe(480000);
  });
});
