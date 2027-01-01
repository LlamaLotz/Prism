import { describe, expect, it } from 'vitest';
import type { ResearchCandidate, ResearchSession } from '../../types';
import { answerBlocks, answerWithSources, blockRanges, mergeCandidates, mergeSnapshot, normalizeSession, tileSources } from './researchModel';

const row = (key: string, n: number | null = null): ResearchCandidate => ({
  key, n, title: key, url: `https://example.com/${key}`, domain: 'example.com', snippet: '', extractedChars: 0,
  relevance: { lexical: 0, domain: 0, freshness: 0, graphProximity: 0, finalScore: 0 }, duplicateOf: null, why: '',
});
const saved = {
  sessionId: 's', jobId: 'j', query: 'q', depth: 'discover', includeWeb: true, useSources: false, collectionId: null,
  status: 'done', phase: 'done', progress: 1, candidates: [row('b', 2), row('a', 1)], addedKeys: [], error: null, created: 1,
} as ResearchSession;

describe('research model', () => {
  it('opens a session saved without the newer fields', () => {
    const session = normalizeSession(saved);
    expect(session.answerState).toBe('none');
    expect(session.stats.found).toBe(0);
    expect(session.unchecked).toEqual([]);
    expect(session.candidates.map((c) => c.key)).toEqual(['b', 'a']);
  });

  it('keeps shown sources in place and adds new ones by number', () => {
    const first = mergeCandidates([], [row('c'), row('d')]);
    const next = mergeCandidates(first, [row('f', 5), row('d', 1), row('e', 3), row('c', 9)]);
    expect(next.map((c) => c.key)).toEqual(['c', 'd', 'e', 'f']);
    expect(mergeCandidates(next, [row('c', 2)])[0].n).toBe(9);
  });

  it('drops unnumbered rows that a numbered list leaves out', () => {
    const shown = mergeCandidates([], [row('a'), row('b'), row('c')]);
    expect(mergeCandidates(shown, [row('c'), row('d')]).map((c) => c.key)).toEqual(['a', 'b', 'c', 'd']);
    const numbered = mergeCandidates(shown, [row('c', 1), row('a', 2), row('d', 3)]);
    expect(numbered.map((c) => c.key)).toEqual(['a', 'c', 'd']);
    // A row that has its number stays until the run is over.
    expect(mergeCandidates(numbered, [row('d', 3)]).map((c) => c.key)).toEqual(['a', 'c', 'd']);
  });

  it('shows exactly the list of a finished session, in its order', () => {
    const running = { ...normalizeSession(saved), status: 'running' as const, candidates: [row('x'), row('a', 1), row('y', 7)] };
    const done = normalizeSession({ ...saved, candidates: [row('b', 2), row('a', 1)] });
    expect(mergeSnapshot(running, done).candidates.map((c) => c.key)).toEqual(['b', 'a']);
  });

  it('does not let an older read shorten a running answer, nor an empty one erase a stopped answer', () => {
    const running = { ...normalizeSession(saved), status: 'running' as const, answer: 'one two', answerState: 'writing' as const };
    const older = { ...running, answer: 'one' };
    expect(mergeSnapshot(running, older).answer).toBe('one two');
    const stopped = { ...running, status: 'cancelled' as const };
    expect(mergeSnapshot(stopped, { ...stopped, answer: '' }).answer).toBe('one two');
    expect(mergeSnapshot(stopped, { ...running, answer: 'one' }).answer).toBe('one two');
  });

  it('splits an answer into blocks without breaking fences or lists', () => {
    const answer = 'Intro.\n\n- one\n\n- two\n\n```\na\n\nb\n```\n\nEnd [1].';
    const blocks = answerBlocks(answer);
    expect(blocks.map((b) => b.text.trim())).toEqual(['Intro.', '- one\n\n- two', '```\na\n\nb\n```', 'End [1].']);
    for (const block of blocks) expect(answer.slice(block.start, block.start + block.text.length)).toBe(block.text);
    expect(blockRanges(blocks[3], [[blocks[3].start, blocks[3].start + 3], [0, 2]])).toBe('0-3');
  });

  const on = (n: number, site: string): ResearchCandidate => ({ ...row(`s${n}`, n), url: `https://${site}/${n}`, domain: site });
  const numbers = (rows: ResearchCandidate[]) => rows.map((c) => c.n);

  it('shows different sites as tiles while there is no answer', () => {
    const rows = [on(1, 'wiki.org'), on(2, 'wiki.org'), on(3, 'a.org'), on(4, 'b.org'), on(5, 'c.org')];
    expect(numbers(tileSources(rows, ''))).toEqual([1, 3, 4, 5]);
    expect(numbers(tileSources(rows.slice(0, 3), ''))).toEqual([1, 2, 3]);
  });

  it('shows the cited sources in the order of their first citation', () => {
    const rows = [on(1, 'wiki.org'), on(2, 'a.org'), on(3, 'a.org'), on(4, 'b.org'), on(5, 'c.org'), on(6, 'd.org')];
    expect(numbers(tileSources(rows, 'A [5]. B [2][3]. C [4, 6] [5].'))).toEqual([5, 2, 4, 6]);
  });

  it('fills the tiles with further cited sources before uncited ones', () => {
    const rows = [on(1, 'wiki.org'), on(2, 'a.org'), on(3, 'a.org'), on(4, 'b.org'), on(5, 'a.org')];
    expect(numbers(tileSources(rows, 'A [2]. B [3].'))).toEqual([2, 3, 1, 4]);
    expect(numbers(tileSources(rows, 'A [3] [99].'))).toEqual([3, 1, 2, 4]);
  });

  it('copies the answer with the sources it cites', () => {
    const text = answerWithSources(normalizeSession({ ...saved, answer: 'Yes [2].' }));
    expect(text).toBe('q\n\nYes [2].\n\nSources\n[2] b - https://example.com/b');
  });
});
