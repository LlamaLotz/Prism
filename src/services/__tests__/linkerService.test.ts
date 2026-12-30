// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import {
  NOTE_REF_BATCH_SIZE,
  createNoteRefCache,
  linkerService,
  resolveNoteRefsBatched,
  resolveNoteRefsForNote,
} from '../linkerService';

const mockedInvoke = invoke as unknown as ReturnType<typeof vi.fn>;

const refFor = (query: string, exists = true) => ({
  query,
  exists,
  path: exists ? `/vault/${query.replace(/\.md$/i, '')}.md` : query,
  relativePath: exists ? `${query.replace(/\.md$/i, '')}.md` : query,
  title: query.replace(/\.md$/i, '').split('/').pop(),
});

beforeEach(() => {
  mockedInvoke.mockReset();
});

describe('linkerService batched resolution', () => {
  it('resolves every target in batches of 1000, preserving order and never exceeding the contract limit', async () => {
    mockedInvoke.mockImplementation(async (_command, args) => {
      expect(_command).toBe('resolve_note_refs');
      expect(args.vaultPath).toBe('/vault');
      expect(args.fromPath).toBe('/vault/Source.md');
      expect(args.targets.length).toBeLessThanOrEqual(NOTE_REF_BATCH_SIZE);
      return args.targets.map((query: string) => refFor(query));
    });
    const targets = Array.from({ length: 2500 }, (_, index) => `Note ${index}`);
    const batches: number[] = [];
    const result = await resolveNoteRefsBatched('/vault', '/vault/Source.md', targets, {
      onBatch: (refs) => batches.push(refs.length),
    });

    expect(mockedInvoke).toHaveBeenCalledTimes(3);
    expect(mockedInvoke.mock.calls.map((call) => call[1].targets.length)).toEqual([1000, 1000, 500]);
    expect(batches).toEqual([1000, 1000, 500]);
    expect(result).toHaveLength(2500);
    expect(result[0].query).toBe('Note 0');
    expect(result[2499].query).toBe('Note 2499');
  });

  it('deduplicates repeated targets before resolving', async () => {
    mockedInvoke.mockImplementation(async (_command, args) =>
      args.targets.map((query: string) => refFor(query)),
    );
    const result = await resolveNoteRefsBatched('/vault', null, ['A', 'A', 'B']);
    expect(mockedInvoke).toHaveBeenCalledTimes(1);
    expect(mockedInvoke.mock.calls[0][1].targets).toEqual(['A', 'B']);
    expect(result.map((ref) => ref.query)).toEqual(['A', 'B']);
  });

  it('caches resolved refs per note and only fetches new queries', async () => {
    mockedInvoke.mockImplementation(async (_command, args) =>
      args.targets.map((query: string) => refFor(query)),
    );
    const cache = createNoteRefCache();
    const first = await resolveNoteRefsForNote(cache, '/vault', '/vault/A/Source.md', ['Intro']);
    expect(first.map((ref) => ref.exists)).toEqual([true]);
    expect(mockedInvoke).toHaveBeenCalledTimes(1);

    const second = await resolveNoteRefsForNote(cache, '/vault', '/vault/A/Source.md', [
      'Intro',
      'Missing',
    ]);
    expect(mockedInvoke).toHaveBeenCalledTimes(2);
    expect(mockedInvoke.mock.calls[1][1].targets).toEqual(['Missing']);
    expect(second.map((ref) => ref.query)).toEqual(['Intro', 'Missing']);

    // Same query in another note keeps its own resolution scope.
    await resolveNoteRefsForNote(cache, '/vault', '/vault/B/Source.md', ['Intro']);
    expect(mockedInvoke).toHaveBeenCalledTimes(3);
    expect(mockedInvoke.mock.calls[2][1].fromPath).toBe('/vault/B/Source.md');
  });

  it('caches negative existence results and honors cancellation', async () => {
    mockedInvoke.mockResolvedValue([refFor('Ghost', false)]);
    const cache = createNoteRefCache();
    const first = await resolveNoteRefsForNote(cache, '/vault', '/vault/Source.md', ['Ghost']);
    expect(first[0].exists).toBe(false);
    await resolveNoteRefsForNote(cache, '/vault', '/vault/Source.md', ['Ghost']);
    expect(mockedInvoke).toHaveBeenCalledTimes(1);

    let cancelled = false;
    mockedInvoke.mockImplementation(async (_command, args) => {
      cancelled = true;
      return args.targets.map((query: string) => refFor(query));
    });
    await resolveNoteRefsBatched('/vault', null, ['A', 'B'], {
      isCancelled: () => cancelled,
    });
    expect(mockedInvoke).toHaveBeenCalledTimes(2);
  });
});

describe('linkerService high-scale command wrappers', () => {
  it('calls scan_note_mentions with flat args and returns targetTitle/ambiguous fields', async () => {
    mockedInvoke.mockResolvedValue([
      {
        targetNoteId: 'note-1',
        targetTitle: 'Osmosis',
        matchedText: 'Osmosis',
        start: 0,
        end: 7,
        ambiguous: true,
      },
    ]);
    const mentions = await linkerService.scanNoteMentions('/vault/A.md', 'Osmosis moves', 500);
    expect(mockedInvoke).toHaveBeenCalledWith('scan_note_mentions', {
      notePath: '/vault/A.md',
      content: 'Osmosis moves',
      limit: 500,
    });
    expect(mentions).toEqual([
      {
        targetNoteId: 'note-1',
        targetTitle: 'Osmosis',
        matchedText: 'Osmosis',
        start: 0,
        end: 7,
        ambiguous: true,
      },
    ]);
  });

  it('normalizes get_incoming_mentions pages including truncated', async () => {
    mockedInvoke.mockResolvedValue({
      items: [
        { sourcePath: '/vault/B.md', sourceTitle: 'B', startLine: 2, endLine: 2, matchedText: 'A' },
      ],
      truncated: true,
    });
    const page = await linkerService.getIncomingMentions('/vault/A.md', 500);
    expect(mockedInvoke).toHaveBeenCalledWith('get_incoming_mentions', {
      notePath: '/vault/A.md',
      limit: 500,
    });
    expect(page.truncated).toBe(true);
    expect(page.items[0]).toEqual({
      sourcePath: '/vault/B.md',
      sourceTitle: 'B',
      startLine: 2,
      endLine: 2,
      matchedText: 'A',
    });
  });

  it('calls paged topic commands with contract payloads', async () => {
    mockedInvoke
      .mockResolvedValueOnce({
        totalTopics: 2,
        totalTaggedNotes: 5,
        items: [{ tag: 'bio', noteCount: 3 }],
        nextOffset: 200,
      })
      .mockResolvedValueOnce({
        tag: 'bio',
        totalNotes: 3,
        items: [{ path: '/vault/Bio/Cell.md', relativePath: 'Bio/Cell.md', title: 'Cell' }],
        nextCursor: 'cur-2',
      });
    const summaries = await linkerService.getTopicSummaries({
      filter: 'bio',
      sort: 'notes',
      offset: 0,
      limit: 200,
    });
    expect(mockedInvoke.mock.calls[0]).toEqual([
      'get_topic_summaries',
      { filter: 'bio', sort: 'notes', offset: 0, limit: 200 },
    ]);
    expect(summaries).toEqual({
      totalTopics: 2,
      totalTaggedNotes: 5,
      items: [{ tag: 'bio', noteCount: 3 }],
      nextOffset: 200,
    });

    const notes = await linkerService.getTopicNotes({ tag: 'bio', cursor: null, limit: 200 });
    expect(mockedInvoke.mock.calls[1]).toEqual([
      'get_topic_notes',
      { tag: 'bio', cursor: null, limit: 200 },
    ]);
    expect(notes.nextCursor).toBe('cur-2');
    expect(notes.items[0].path).toBe('/vault/Bio/Cell.md');
  });
});
