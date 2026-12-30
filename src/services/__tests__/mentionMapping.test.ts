// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { ChangeSet, EditorState } from '@codemirror/state';
import { describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

import { mapMentionsThroughChanges } from '../linkerService';

describe('mapping mention offsets through edits', () => {
  it('drops an out-of-range mention of a CRLF note and keeps the others', () => {
    // The scan saw CRLF text; CodeMirror holds (and reports changes for) LF text.
    const snapshot = 'Alpha\r\n\r\n\r\n\r\nOmega';
    const state = EditorState.create({ doc: snapshot });
    const typed = state.update({ changes: { from: state.doc.length, insert: '!' } });
    const current = typed.state.doc.toString();
    const at = (text: string) => {
      const start = snapshot.indexOf(text);
      return { targetNoteId: text, matchedText: text, start, end: start + text.length };
    };
    expect(at('Omega').end).toBeGreaterThan(state.doc.length);

    const mapped = mapMentionsThroughChanges([at('Alpha'), at('Omega')], current, [typed.changes]);

    expect(mapped.map((m) => m.matchedText)).toEqual(['Alpha']);
  });

  it('shifts a mention past text inserted before it and drops an edited one', () => {
    const changes = ChangeSet.of([{ from: 0, insert: 'Z' }, { from: 7, to: 8, insert: 'x' }], 11);
    const mapped = mapMentionsThroughChanges(
      [
        { targetNoteId: 'a', matchedText: 'Alpha', start: 0, end: 5 },
        { targetNoteId: 'b', matchedText: 'Omega', start: 6, end: 11 },
      ],
      'ZAlpha Oxega',
      [changes],
    );
    expect(mapped).toEqual([{ targetNoteId: 'a', matchedText: 'Alpha', start: 1, end: 6 }]);
  });
});
