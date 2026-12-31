import { describe, expect, it } from 'vitest';
import { savedLayoutFits } from './savedLayout';

// Points on a filled disc of the given radius, evenly spread, around (cx, cy).
const disc = (count: number, radius: number, cx = 700, cy = 400) =>
  Array.from({ length: count }, (_, i) => {
    const r = radius * Math.sqrt((i + 0.5) / count);
    const angle = i * 2.39996;
    return { x: cx + r * Math.cos(angle), y: cy + r * Math.sin(angle) };
  });

describe('savedLayoutFits', () => {
  it('keeps a settled layout, small or large', () => {
    expect(savedLayoutFits(disc(8, 200), 8)).toBe(true);
    expect(savedLayoutFits(disc(100, 600), 100)).toBe(true);
    expect(savedLayoutFits(disc(1000, 1400), 1000)).toBe(true);
  });

  it('keeps an arrangement made by hand, far wider than a settled one', () => {
    expect(savedLayoutFits([{ x: -900, y: 100 }, { x: 100, y: 100 }, { x: 1100, y: 100 }, { x: 100, y: 900 }, { x: 100, y: -700 }], 5)).toBe(true);
    expect(savedLayoutFits(disc(100, 2000), 100)).toBe(true);
  });

  it('keeps the rest when single nodes were dragged far out', () => {
    expect(savedLayoutFits([...disc(30, 300), { x: 90_000, y: -50_000 }], 31)).toBe(true);
    expect(savedLayoutFits([...disc(2, 100), { x: 90_000, y: 50 }], 3)).toBe(true);
    expect(savedLayoutFits([{ x: 10, y: 10 }, { x: 90_000, y: 50 }], 2)).toBe(true);
  });

  it('rejects a layout an unbounded collision radius spread out', () => {
    expect(savedLayoutFits(disc(622, 21_000), 622)).toBe(false);
    // A small graph around a hub with thousands of links in the whole vault.
    expect(savedLayoutFits([{ x: 700, y: 400 }, ...disc(7, 200, 24_000, 3_000)], 8)).toBe(true);
    expect(savedLayoutFits([{ x: 700, y: 400 }, ...disc(7, 24_000)], 8)).toBe(false);
  });

  it('is not misled by one near cluster beside a spread-out rest', () => {
    expect(savedLayoutFits([...disc(600, 500), ...disc(400, 30_000)], 1000)).toBe(false);
  });

  it('accepts nothing saved', () => {
    expect(savedLayoutFits([], 500)).toBe(true);
    expect(savedLayoutFits([undefined, undefined], 2)).toBe(true);
  });

  it('judges only positions that would be used: not NaN, missing or zero', () => {
    const unusable = [{ x: NaN, y: 5 }, { x: 0, y: 90_000 }, { x: 90_000, y: 0 }, { x: Infinity, y: 1 }, undefined, {} as { x: number; y: number }];
    expect(savedLayoutFits([...disc(4, 100), ...unusable, ...unusable], 16)).toBe(true);
    expect(savedLayoutFits([...disc(40, 40_000), ...unusable], 46)).toBe(false);
  });
});
