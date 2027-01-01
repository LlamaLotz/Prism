import { describe, expect, it } from 'vitest';
import { citationTargets, hidePartialCitation, replaceCitations, splitCitation, type Cited } from '../citations';

const A = '01a2cf1c-cbdf-7c33-9e3d-a16221933855';
const B = '01a2cf1c-cbdf-7c33-9e3d-a1f810a161ab';
const GONE = '01a2cf1c-cbdf-7c33-9e3d-000000000000';
const note = (title: string): Cited => ({ state: 'found', title, path: `${title}.md` });
const table: Record<string, Cited> = {
  [A]: note('Coral reefs'),
  [B]: note('Ocean heat waves'),
  [GONE]: { state: 'missing' },
  'Coral reefs.md': note('Coral reefs'),
  'Ocean heat waves': note('Ocean heat waves'),
  'Coral reefs#^bleach': { state: 'found', title: 'Coral reefs', path: 'Coral reefs.md', blockId: '^bleach' },
  'Salt, fat, acid': note('Salt, fat, acid'),
  Salt: note('Salt'),
  fat: { state: 'unknown' },
};
const lookup = (target: string): Cited | undefined => table[target] ?? { state: 'unknown' };
const targets = (inner: string) => splitCitation(inner, lookup).map((part) => part.target);

describe('splitCitation', () => {
  it('keeps one id', () => expect(targets(A)).toEqual([A]));
  it('splits ids separated by comma or semicolon', () => {
    expect(targets(`${A}, ${B}`)).toEqual([A, B]);
    expect(targets(`${A}; ${B}`)).toEqual([A, B]);
    expect(targets(`note:${A},${B}`)).toEqual([`note:${A}`, B]);
    expect(targets(`${A}, ${GONE}`)).toEqual([A, GONE]);
  });
  it('splits paths, anchors and titles when every part resolves', () => {
    expect(targets('Coral reefs.md, Ocean heat waves')).toEqual(['Coral reefs.md', 'Ocean heat waves']);
    expect(targets(`Coral reefs#^bleach; ${B}`)).toEqual(['Coral reefs#^bleach', B]);
  });
  it('keeps a title with commas as one link', () => expect(targets('Salt, fat, acid')).toEqual(['Salt, fat, acid']));
  it('does not split when a part does not resolve', () => expect(targets('Salt, fat')).toEqual(['Salt, fat']));
  it('does not look the whole of an id list up', () => {
    expect(citationTargets(`${A}, ${B}`)).toEqual([A, B]);
    expect(citationTargets('Salt, fat')).toEqual(['Salt, fat', 'Salt', 'fat']);
  });
});

describe('replaceCitations', () => {
  it('writes titles, never ids', () => {
    expect(replaceCitations(`Heat [[${A}, ${B}]].`, lookup)).toBe('Heat [[Coral reefs]], [[Ocean heat waves]].');
    expect(replaceCitations(`Old [[${GONE}]].`, lookup)).toBe('Old (source unavailable).');
    expect(replaceCitations('See [[Coral reefs#^bleach]].', lookup)).toBe('See [[Coral reefs#^bleach]].');
  });
  it('writes web sources as Markdown links', () => {
    expect(replaceCitations('[[web:1]]', () => ({ state: 'found', title: 'Page', path: '', url: 'https://example.com/p' }))).toBe('[Page](https://example.com/p)');
  });
  it('leaves code untouched', () => {
    const code = `\`[[${A}]]\`\n\n\`\`\`\n[[${A}]]\n\`\`\`\n`;
    expect(replaceCitations(`${code}[[${A}]]`, lookup)).toBe(`${code}[[Coral reefs]]`);
  });
});

describe('hidePartialCitation', () => {
  it('drops a half written bracket at the end of a stream', () => {
    for (const tail of ['[', '[[', `[[${A}`, `[[${A}]`, `[[${A}, ${B.slice(0, 8)}`]) expect(hidePartialCitation(`Heat ${tail}`)).toBe('Heat ');
    expect(hidePartialCitation(`Heat [[${A}]]`)).toBe(`Heat [[${A}]]`);
    expect(hidePartialCitation('a [link](x) [1]')).toBe('a [link](x) [1]');
  });
});
