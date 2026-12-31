import { describe, expect, it } from 'vitest';
import { createFolderPageQueue } from '../folderPageQueue';

function harness(maxRunning: number, maxWaiting?: number) {
  const queue = createFolderPageQueue(maxRunning, maxWaiting);
  const started: string[] = [];
  const finish = new Map<string, () => void>();
  const ask = (folder: string) => queue.request(folder, () => {
    started.push(folder);
    return new Promise<void>((resolve) => finish.set(folder, resolve));
  });
  const done = async (folder: string) => {
    finish.get(folder)!();
    await new Promise((resolve) => setTimeout(resolve, 0));
  };
  return { queue, started, ask, done };
}

describe('folder page queue', () => {
  it('runs a few pages at once and then the newest waiting one', async () => {
    const { started, ask, done } = harness(2);
    ['a', 'b', 'c', 'd', 'e'].forEach(ask);
    expect(started).toEqual(['a', 'b']);
    await done('a');
    expect(started).toEqual(['a', 'b', 'e']);
    ask('c');
    await done('b');
    expect(started).toEqual(['a', 'b', 'e', 'c']);
  });

  it('never runs the same folder twice at once', async () => {
    const { started, ask, done } = harness(2);
    ask('a');
    ask('a');
    expect(started).toEqual(['a']);
    await done('a');
    ask('a');
    expect(started).toEqual(['a', 'a']);
  });

  it('drops waiting folders that are no longer wanted', async () => {
    const { queue, started, ask, done } = harness(1);
    ['a', 'b', 'c', 'd'].forEach(ask);
    queue.keep((folder) => folder === 'b');
    await done('a');
    await done('b');
    expect(started).toEqual(['a', 'b']);
  });

  it('holds only a bounded number of waiting folders', async () => {
    const { started, ask, done } = harness(1, 2);
    ['a', 'b', 'c', 'd'].forEach(ask);
    for (const folder of ['a', 'd', 'c']) await done(folder);
    expect(started).toEqual(['a', 'd', 'c']);
  });

  it('forgets everything on clear, and old pages do not restart it', async () => {
    const { queue, started, ask, done } = harness(1);
    ask('a');
    ask('b');
    queue.clear();
    ask('c');
    ask('d');
    expect(started).toEqual(['a', 'c']);
    await done('a');
    expect(started).toEqual(['a', 'c']);
    await done('c');
    expect(started).toEqual(['a', 'c', 'd']);
  });

  it('carries on after a page fails', async () => {
    const queue = createFolderPageQueue(1);
    const started: string[] = [];
    queue.request('a', async () => { throw new Error('nope'); });
    queue.request('b', async () => { started.push('b'); });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(started).toEqual(['b']);
  });
});
