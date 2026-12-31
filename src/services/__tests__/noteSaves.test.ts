// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
// Text that is queued, being written or failed is newer than the disk.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), convertFileSrc: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { forgetUnsaved, moveWithPendingSaves, readNote, settleSaves, unsavedText, writeNote } from '../noteIO';

let calls: { command: string; args: any; done: (value?: unknown) => void; fail: (e: unknown) => void }[];
const settle = () => new Promise((r) => setTimeout(r, 0));
const chunk = { text: 'on disk', revision: 'r1', nextOffset: null, bytes: 1 };
const writes = () => calls.filter((c) => c.command === 'write_file').map((c) => c.args.content);
/** Ends the running write of a small note, revision read included. */
async function land() {
  calls.at(-1).done();
  await settle();
  calls.at(-1).done(chunk);
  await settle();
}

beforeEach(() => {
  calls = [];
  (invoke as any).mockReset();
  (invoke as any).mockImplementation(
    (command: string, args: any) =>
      new Promise((done, fail) => calls.push({ command, args, done, fail })),
  );
});

describe('saves of one note', () => {
  it('writes only the newest of the texts waiting behind a running save', async () => {
    const first = writeNote('/v/queue.md', 'a');
    await settle();
    const second = writeNote('/v/queue.md', 'ab');
    const third = writeNote('/v/queue.md', 'abc');
    expect(await readNote('/v/queue.md')).toBe('abc');
    await land();
    await land();
    await Promise.all([first, second, third]);
    expect(writes()).toEqual(['a', 'abc']);
    expect(unsavedText('/v/queue.md')).toBeUndefined();
  });

  it('does not write the text of a running save a second time', async () => {
    const first = writeNote('/v/same.md', 'a');
    await settle();
    const again = writeNote('/v/same.md', 'a');
    await land();
    await Promise.all([first, again]);
    expect(writes()).toEqual(['a']);
  });

  it('keeps the text of a failed save until it is written or dropped', async () => {
    const failed = writeNote('/v/dir/fail.md', 'kept');
    await settle();
    calls.at(-1).fail(new Error('database is locked'));
    await expect(failed).rejects.toThrow('database is locked');
    expect(await settleSaves()).toBe(false);
    expect(await readNote('/v/dir/fail.md')).toBe('kept');
    await moveWithPendingSaves('/v/dir/fail.md', '/v/dir/moved.md', async () => {});
    expect(unsavedText('/v/dir/fail.md')).toBeUndefined();
    expect(unsavedText('\\v\\dir\\moved.md')).toBe('kept');
    forgetUnsaved('/v/dir');
    expect(await settleSaves()).toBe(true);
  });
});
