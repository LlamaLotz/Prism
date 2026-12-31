import { afterEach, describe, expect, it, vi } from 'vitest';
import { runInSlices } from '../runInSlices';

function* count(done: number[], total: number) {
  for (let i = 0; i < total; i += 1) {
    done.push(i);
    yield;
  }
}

describe('runInSlices', () => {
  afterEach(() => vi.useRealTimers());

  it('finishes a short job at once', () => {
    const done: number[] = [];
    runInSlices(count(done, 5));
    expect(done).toHaveLength(5);
  });

  it('pauses a long job, goes on later, and can be cancelled', () => {
    vi.useFakeTimers();
    const done: number[] = [];
    const cancel = runInSlices(count(done, 5), 0);
    expect(done).toHaveLength(1);
    vi.advanceTimersToNextTimer();
    expect(done).toHaveLength(2);
    cancel();
    vi.runAllTimers();
    expect(done).toHaveLength(2);
  });
});
