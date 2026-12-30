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
