import { describe, expect, it } from 'vitest';
import { DEFAULT_SETTINGS } from '../../defaultSettings';
import { beamLight, createParticles, resolveGraphBackdrop } from './scenes';

describe('resolveGraphBackdrop', () => {
  const base = DEFAULT_SETTINGS.appearance;

  it('defaults to prism light, also for settings saved before the field existed', () => {
    expect(resolveGraphBackdrop(base)).toBe('prism');
    expect(resolveGraphBackdrop({ backgroundEnvironment: 'none' } as typeof base)).toBe('prism');
  });

  it('follows the app backdrop on match', () => {
    expect(resolveGraphBackdrop({ ...base, graphBackdrop: 'match', backgroundEnvironment: 'clouds' })).toBe('clouds');
    expect(resolveGraphBackdrop({ ...base, graphBackdrop: 'match', backgroundEnvironment: 'none' })).toBeNull();
  });

  it('returns the chosen scene or none', () => {
    expect(resolveGraphBackdrop({ ...base, graphBackdrop: 'stars' })).toBe('stars');
    expect(resolveGraphBackdrop({ ...base, graphBackdrop: 'none' })).toBeNull();
  });
});

describe('particles', () => {
  it.each(['prism', 'solar-system', 'stars', 'clouds'] as const)('%s is deterministic and in range', scene => {
    const a = createParticles(scene, 7);
    expect(a).toEqual(createParticles(scene, 7));
    expect(a.x).toHaveLength(a.count);
    expect([...a.x, ...a.y].every(v => v >= 0 && v <= 1)).toBe(true);
    expect([...a.alpha].every(v => v > 0 && v <= 1)).toBe(true);
  });

  it('lights dust inside a beam and not far from it', () => {
    expect(beamLight(490, 204, 1440, 960)).toBeGreaterThan(0.4);
    expect(beamLight(1380, 80, 1440, 960)).toBeLessThan(0.1);
  });
});
