// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
// Backend commands run on worker threads and may finish in any order, so each
// pair whose order matters is held back on this side.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), convertFileSrc: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { appLogger } from '../appLogger';
import { linkerService } from '../linkerService';
import { localLlm } from '../localLlm';
import { moveWithPendingSaves, writeNote } from '../noteIO';
import { research } from '../research';
import { tauriAPI } from '../../types';

/** Records every call; each stays open until the test ends it. */
let calls: { command: string; args: any; done: (value?: unknown) => void; fail: (e: unknown) => void }[];
const commands = () => calls.map((c) => c.command);
const settle = () => new Promise((r) => setTimeout(r, 0));
async function finish(index: number, value?: unknown) {
  calls[index].done(value);
  await settle();
}
const chunk = { text: '', revision: 'r1', nextOffset: null, bytes: 1 };

beforeEach(() => {
  calls = [];
  (invoke as any).mockReset();
  (invoke as any).mockImplementation(
    (command: string, args: any) =>
      new Promise((done, fail) => calls.push({ command, args, done, fail })),
  );
});

describe('order of backend calls', () => {
  it('sends a second save of a note only after the first', async () => {
    const first = writeNote('/v/a.md', 'one');
    const second = writeNote('/v/a.md', 'two');
    await settle();
    expect(commands()).toEqual(['write_file']);
    await finish(0);
    await finish(1, chunk);
    expect(commands()).toEqual(['write_file', 'read_note_chunk', 'write_file']);
    expect(calls[2].args.content).toBe('two');
    await finish(2);
    await finish(3, chunk);
    await Promise.all([first, second]);
  });

  it('sends the pieces of a large save one at a time and in order', async () => {
    const loaded = writeNote('/v/big.md', 'x');
    await settle();
    await finish(0);
    await finish(1, chunk);
    await loaded;
    calls = [];
    const save = writeNote('/v/big.md', 'y'.repeat(1_100_000));
    await settle();
    expect(commands()).toEqual(['begin_note_save']);
    await finish(0, 'upload');
    let offset = 0;
    while (calls.at(-1).command === 'append_note_save') {
      const count = calls.length;
      expect(calls.at(-1).args.offset).toBe(offset);
      offset += calls.at(-1).args.text.length;
      await settle();
      expect(calls.length).toBe(count);
      await finish(count - 1);
    }
    expect(offset).toBe(1_100_000);
    expect(calls.at(-1).command).toBe('finish_note_save');
    await finish(calls.length - 1, 'r2');
    await save;
  });

  it.each([
    ['delete_file', () => tauriAPI.deleteFile('/v/dir/a.md')],
    ['rename_file', () => tauriAPI.renameFile({ oldPath: '/v/dir/a.md', newPath: '/v/dir/b.md' })],
    ['delete_folder', () => tauriAPI.deleteFolder({ vaultPath: '/v', relativePath: 'dir' })],
    [
      'rename_folder',
      () => tauriAPI.renameFolder({ vaultPath: '\\v', oldRelativePath: 'dir', newRelativePath: 'e' }),
    ],
  ])('runs %s after the save queued before it', async (command, change) => {
    const save = writeNote('/v/dir/a.md', 'text');
    const changed = change();
    await settle();
    expect(commands()).toEqual(['write_file']);
    await finish(0);
    await finish(1, chunk);
    expect(commands()).toEqual(['write_file', 'read_note_chunk', command]);
    await finish(2);
    await Promise.all([save, changed]);
  });

  it('does not hold a delete back for saves of other notes', async () => {
    const save = writeNote('/v/dirt.md', 'text');
    const deleted = tauriAPI.deleteFolder({ vaultPath: '/v', relativePath: 'dir' });
    await settle();
    // Both are sent at once.
    expect([...commands()].sort()).toEqual(['delete_folder', 'write_file']);
    await finish(commands().indexOf('delete_folder'));
    await finish(commands().indexOf('write_file'));
    await finish(2, chunk);
    await Promise.all([save, deleted]);
  });

  it('does not deadlock when a move waits for saves itself', async () => {
    const save = writeNote('/v/m.md', 'text');
    const moved = moveWithPendingSaves('/v/m.md', '/v/n.md', async () => {
      await tauriAPI.renameFile({ oldPath: '/v/m.md', newPath: '/v/n.md' });
    });
    const after = writeNote('/v/m.md', 'later');
    await settle();
    await finish(0);
    await finish(1, chunk);
    expect(commands().slice(2)).toEqual(['rename_file']);
    await finish(2);
    expect(calls[3].args).toEqual({ filePath: '/v/n.md', content: 'later' });
    await finish(3);
    await finish(4, chunk);
    await Promise.all([save, moved, after]);
  });

  it('starts and stops the watcher in the order asked, also after a failure', async () => {
    const first = linkerService.startWatchingVault('/a');
    const rejected = expect(first).rejects.toBe('gone');
    const stop = linkerService.stopWatchingVault();
    const second = linkerService.startWatchingVault('/b');
    await settle();
    expect(commands()).toEqual(['start_watching_vault']);
    calls[0].fail('gone');
    await settle();
    expect(commands()).toEqual(['start_watching_vault', 'stop_watching_vault']);
    await finish(1);
    await finish(2);
    expect(calls[2].args).toEqual({ vaultPath: '/b' });
    await Promise.all([rejected, stop, second]);
  });

  it('appends app and ingestion log lines in order', async () => {
    vi.useFakeTimers();
    appLogger.info('one');
    appLogger.error('two');
    vi.advanceTimersByTime(600);
    vi.useRealTimers();
    void tauriAPI.appendIngestionLog('warn', 'three');
    void tauriAPI.appendIngestionLog('warn', 'four');
    await settle();
    expect(calls.map((c) => c.args.message)).toEqual(['one', 'three']);
    await finish(0);
    await finish(1);
    expect(calls.map((c) => c.args.message)).toEqual(['one', 'three', 'two', 'four']);
    await finish(2);
    await finish(3);
  });

  it('cancels a model download only after it was registered', async () => {
    const download = localLlm.download({ tierId: null, includeVision: false });
    const cancel = localLlm.cancelDownload();
    const remove = localLlm.delete();
    await settle();
    expect(commands()).toEqual(['local_llm_download']);
    await finish(0);
    await finish(1);
    await finish(2);
    expect(commands()).toEqual(['local_llm_download', 'local_llm_cancel_download', 'local_llm_delete']);
    await Promise.all([download, cancel, remove]);
  });

  it('closes a PDF only after its annotation save', async () => {
    const asset = { handle: 'h', documentId: 'd' } as any;
    const save = research.save(asset, 0, []);
    const close = research.close('h');
    await settle();
    expect(commands()).toEqual(['research_save_annotations']);
    await finish(0);
    expect(commands()).toEqual(['research_save_annotations', 'research_close']);
    await finish(1);
    await Promise.all([save, close]);
  });
});
