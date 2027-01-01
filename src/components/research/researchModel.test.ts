import { describe, expect, it } from 'vitest';
import type { ResearchCandidate, ResearchSession } from '../../types';
import { answerBlocks, answerWithSources, blockRanges, mergeCandidates, mergeSnapshot, normalizeSession } from './researchModel';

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
    expect(session.candidates.map((c) => c.key)).toEqual(['a', 'b']);
  });

  it('keeps shown sources in place and adds new ones by number', () => {
    const first = mergeCandidates([], [row('c'), row('d')]);
    const next = mergeCandidates(first, [row('f', 5), row('d', 1), row('e', 3), row('c', 9)]);
    expect(next.map((c) => c.key)).toEqual(['c', 'd', 'e', 'f']);
    expect(mergeCandidates(next, [row('c', 2)])[0].n).toBe(9);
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

  it('copies the answer with the sources it cites', () => {
    const text = answerWithSources(normalizeSession({ ...saved, answer: 'Yes [2].' }));
    expect(text).toBe('q\n\nYes [2].\n\nSources\n[2] b - https://example.com/b');
  });
});
