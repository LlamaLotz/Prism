/**
 * Citations in chat answers. A model writes `[[path]]`, but also `[[id]]` and
 * several in one bracket (`[[id, id]]`). They are sorted out at display and
 * export time only; notes and stored messages keep their text.
 */
import { parseWikiLinkTarget } from './markdownParser';

export type Cited =
  | { state: 'found'; title: string; path: string; blockId?: string; line?: number; url?: string }
  /** An id that no longer exists. */
  | { state: 'missing' }
  /** A path or title that is not a note. */
  | { state: 'unknown' };
/** `undefined`: not looked up yet. */
export type CitationLookup = (target: string) => Cited | undefined;

export const UNAVAILABLE = 'source unavailable';
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const isUuid = (value: string) => UUID.test(value);
export const isCitationId = (target: string) => UUID.test(target) || /^(?:(?:note|doc):[0-9a-f-]{36}|web:[^\s/\\,;]+)$/i.test(target);

const partsOf = (inner: string) => inner.split(/[,;]/).map((part) => part.trim()).filter(Boolean);
const allIds = (parts: string[]) => parts.length > 1 && parts.every(isCitationId);

/** Everything that has to be looked up to display one bracket. */
export function citationTargets(inner: string): string[] {
  const whole = inner.trim();
  const parts = partsOf(whole);
  if (allIds(parts)) return parts;
  return parts.length > 1 ? [whole, ...parts] : [whole];
}

/** The whole text first; split only when it is no note and every part is one. */
export function splitCitation(inner: string, lookup: CitationLookup): { target: string; cited?: Cited }[] {
  const whole = inner.trim();
  const parts = partsOf(whole);
  const each = () => parts.map((target) => ({ target, cited: lookup(target) }));
  if (allIds(parts)) return each();
  const cited = lookup(whole);
  if (cited?.state !== 'found' && parts.length > 1) {
    const split = each();
    if (split.every((part) => isCitationId(part.target) || part.cited?.state === 'found')) return split;
  }
  return [{ target: whole, cited }];
}

/** What a citation reads as. Never an id. */
export function citationLabel(target: string, cited?: Cited): string {
  const { targetTitle, alias } = parseWikiLinkTarget(target);
  if (alias) return alias;
  if (cited?.state === 'found') return cited.title;
  if (isCitationId(targetTitle)) return cited ? UNAVAILABLE : 'source';
  return targetTitle.split(/[\\/]/).pop()!.replace(/\.md$/i, '') || target;
}

// Fenced blocks and inline code come first so brackets inside them are skipped.
const CODE_OR_CITATION = /(^[ \t]*(```|~~~)[\s\S]*?(?:^[ \t]*\2[^\n]*|(?![\s\S]))|(`+)[\s\S]*?\3)|(!?)\[\[([^\]\n]+)\]\]/gm;

export function citationBrackets(markdown: string): string[] {
  return Array.from(markdown.matchAll(CODE_OR_CITATION), (match) => match[5]).filter((inner): inner is string => !!inner);
}

/** The answer as it may leave the chat: `[[Title]]` links instead of ids. */
export function replaceCitations(markdown: string, lookup: CitationLookup): string {
  return markdown.replace(CODE_OR_CITATION, (match, code, _fence, _tick, embed, inner) => {
    if (code) return code;
    return splitCitation(inner, lookup).map(({ target, cited }) => {
      const { targetTitle, alias, blockId } = parseWikiLinkTarget(target);
      // A block id means nothing to a reader; anchors and headings do.
      const anchor = blockId && !isUuid(blockId) ? `#${blockId}` : '';
      if (cited?.state === 'found') {
        if (cited.url) return `[${cited.title}](${cited.url})`;
        const block = anchor || (cited.blockId ? `#${cited.blockId}` : '');
        return `${embed}[[${cited.title}${block}${alias ? `|${alias}` : ''}]]`;
      }
      if (isCitationId(targetTitle)) return `(${UNAVAILABLE})`;
      return blockId && isUuid(blockId) ? `${embed}[[${targetTitle}]]` : `${embed}[[${target}]]`;
    }).join(', ');
  });
}

/** While streaming, hide a bracket whose end has not arrived yet. */
export const hidePartialCitation = (text: string) => text.replace(/!?\[\[[^\]\n]*\]?$|!?\[$/, '');
