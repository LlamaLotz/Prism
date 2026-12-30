// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createCoalescedRunner } from '../graphCoalesce';

const settle = () => new Promise((resolve) => setTimeout(resolve, 5));

describe('createCoalescedRunner', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('collapses requests made during a load into one more load', async () => {
    let finish;
    const run = vi.fn(() => new Promise((resolve) => (finish = resolve)));
    const runner = createCoalescedRunner(run);
    runner.schedule();
    runner.schedule();
    await settle();
    expect(run).toHaveBeenCalledTimes(1);
    runner.schedule();
    runner.schedule();
    finish();
    await settle();
    expect(run).toHaveBeenCalledTimes(2);
    finish();
    await settle();
    expect(run).toHaveBeenCalledTimes(2);
    runner.dispose();
  });

  it('does nothing while the page is hidden and runs once when it returns', async () => {
    let onVisibility;
    const doc = {
      hidden: true,
      addEventListener: (_type, listener) => (onVisibility = listener),
      removeEventListener: () => {},
    };
    vi.stubGlobal('document', doc);
    const run = vi.fn(async () => {});
    const runner = createCoalescedRunner(run);
    runner.schedule();
    runner.schedule();
    await settle();
    expect(run).not.toHaveBeenCalled();
    doc.hidden = false;
    onVisibility();
    await settle();
    expect(run).toHaveBeenCalledTimes(1);
    runner.dispose();
  });
});

describe('automatic reloads', () => {
  afterEach(() => vi.useRealTimers());

  const slowLoads = (duration) => {
    const starts = [];
    const run = vi.fn(
      () =>
        new Promise((resolve) => {
          starts.push(Date.now());
          setTimeout(resolve, duration);
        }),
    );
    return { run, starts };
  };

  const setup = (duration, options = { minGapMs: 5000, durationFactor: 10 }) => {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    const loads = slowLoads(duration);
    return { ...loads, runner: createCoalescedRunner(loads.run, options) };
  };

  it('runs the first load at once', async () => {
    const { run, runner } = setup(100);
    runner.scheduleAuto();
    await vi.advanceTimersByTimeAsync(1);
    expect(run).toHaveBeenCalledTimes(1);
  });

  it('waits max(min gap, factor x last duration) while the version keeps changing', async () => {
    const { runner, starts } = setup(2000);
    runner.schedule();
    // A version change every 500 ms for a minute.
    for (let i = 0; i < 120; i += 1) {
      await vi.advanceTimersByTimeAsync(500);
      runner.scheduleAuto();
    }
    // 2 s loads: the next one starts 20 s after the previous one finished.
    expect(starts).toEqual([0, 22_000, 44_000]);
  });

  it('uses the minimum gap for quick loads and always runs a trailing reload', async () => {
    const { run, runner, starts } = setup(100);
    runner.schedule();
    await vi.advanceTimersByTimeAsync(200);
    runner.scheduleAuto();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(starts).toEqual([0, 5100]);
    expect(run).toHaveBeenCalledTimes(2);
  });

  it('lets an urgent request cut the wait short', async () => {
    const { runner, starts } = setup(2000);
    runner.schedule();
    await vi.advanceTimersByTimeAsync(3000);
    runner.scheduleAuto();
    await vi.advanceTimersByTimeAsync(1000);
    runner.schedule();
    await vi.advanceTimersByTimeAsync(1);
    expect(starts).toEqual([0, 4000]);
  });

  it('runs an urgent request made during a load right after it', async () => {
    const { runner, starts } = setup(2000);
    runner.schedule();
    await vi.advanceTimersByTimeAsync(1000);
    runner.schedule();
    await vi.advanceTimersByTimeAsync(5000);
    expect(starts).toHaveLength(2);
    expect(starts[1]).toBeLessThan(2010);
  });

  it('does not count a skipped run as a load', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    const starts = [];
    let skip = false;
    const runner = createCoalescedRunner(
      async () => {
        if (skip) return false;
        starts.push(Date.now());
        await new Promise((resolve) => setTimeout(resolve, 2000));
      },
      { minGapMs: 5000, durationFactor: 10 },
    );
    runner.schedule();
    await vi.advanceTimersByTimeAsync(3000);
    skip = true;
    runner.schedule();
    await vi.advanceTimersByTimeAsync(1000);
    skip = false;
    runner.scheduleAuto();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(starts).toEqual([0, 22_000]);
  });
});
