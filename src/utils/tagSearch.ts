export interface ParsedTagSearch {
  /** Remaining free-text query with all `@tag`/`#tag` tokens removed. */
  text: string;
  /** First tag filter token, without the leading @/#, or null. */
  tag: string | null;
  /** A tag token was explicitly typed in the search box. */
  explicitTag: boolean;
  /** All deduplicated tags mentioned in the query, in order. */
  tags: string[];
  raw: string;
}

const TAG_TOKEN = /^[@#]([^\s@#]+)$/;

/**
 * Parses Sidebar search syntax: `@physics` or `#physics quantum` become
 * `{ tag: "physics", text: "quantum" }`; a tag-only query yields empty text so
 * `search_knowledge` can run its tag-only lookup.
 */
export function parseTagSearch(input: string): ParsedTagSearch {
  const raw = String(input ?? '');
  const tokens = raw.trim().split(/\s+/).filter(Boolean);
  const tags: string[] = [];
  const rest: string[] = [];
  for (const token of tokens) {
    const cleaned = token.replace(/[.,;:!?]+$/g, '');
    const match = TAG_TOKEN.exec(cleaned);
    if (match) {
      const tag = match[1].replace(/^[@#]+/, '').trim();
      if (tag) {
        if (!tags.some((existing) => existing.toLowerCase() === tag.toLowerCase())) tags.push(tag);
        continue;
      }
    }
    rest.push(token);
  }
  return {
    raw,
    text: rest.join(' '),
    tag: tags[0] ?? null,
    explicitTag: tags.length > 0,
    tags,
  };
}

/** Builds a search string from a tag chip click plus any remaining text. */
export function withTagSearch(tag: string | null, text: string): string {
  const cleanTag = String(tag ?? '').replace(/^[@#]+/, '').trim();
  const cleanText = String(text ?? '').trim();
  return [cleanTag ? `@${cleanTag}` : '', cleanText].filter(Boolean).join(' ');
}
