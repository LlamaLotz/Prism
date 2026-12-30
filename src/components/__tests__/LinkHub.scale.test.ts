// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { createElement } from 'react';
import { renderToString } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import { LinkHub } from '../LinkHub';

const NOTE_COUNT = 20_000;
const ROWS = 100;

describe('LinkHub with many loaded notes', () => {
  it('does not scan the note array once per rendered row', () => {
    const notes = Array.from({ length: NOTE_COUNT }, (_, index) => ({
      path: `/vault/Folder/Note ${index}.md`,
      relativePath: `Folder/Note ${index}.md`,
      name: `Note ${index}.md`,
      title: `Note ${index}`,
      updatedAt: 1,
    }));
    let reads = 0;
    const counted = new Proxy(notes, {
      get(target, property, receiver) {
        if (typeof property === 'string' && /^\d+$/.test(property)) reads += 1;
        return Reflect.get(target, property, receiver);
      },
    });
    const last = (index: number) => `Note ${NOTE_COUNT - 1 - index}`;
    const noop = () => {};
    const html = renderToString(createElement(LinkHub, {
      outbound: Array.from({ length: ROWS / 2 }, (_, i) => ({ raw: `[[${last(i)}]]`, targetTitle: last(i) })),
      mentions: Array.from({ length: ROWS / 2 }, (_, i) => ({
        targetNoteId: `/vault/Folder/${last(i + 50)}.md`, targetTitle: last(i + 50), matchedText: last(i + 50), start: i, end: i + 1, ambiguous: true,
      })),
      backlinks: [], related: [], blocks: [], keywords: [], deniedEntries: [], deniedLoaded: true,
      notePath: '/vault/Loose.md', vaultPath: '/vault', allNotes: counted, isLoading: false, error: null,
      onAddKeyword: noop, onDeleteKeyword: noop, onWikiLinkClick: noop, onApproveMention: noop,
      onApproveSemantic: noop, onApproveBlock: noop, onUnlinkLink: noop, onDeny: noop, onRestore: noop,
      onRefresh: noop, onCollapse: noop,
    }));
    expect(html).toContain(last(0));
    expect(html).toContain(last(99));
    // One pass per index built from this array, not one per row.
    expect(reads).toBeLessThan(NOTE_COUNT * 5);
  });
});
