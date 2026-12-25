import { parseDocument, isMap, isScalar, isSeq } from "yaml";

export const propertyKeys = ["tags", "aliases", "status", "source"] as const;
export type PropertyKey = (typeof propertyKeys)[number];
export type NoteProperties = {
  tags: string[];
  aliases: string[];
  status: string;
  source: string;
};

export interface InlineTagToken {
  /** Index of the leading `@`. */
  start: number;
  /** Exclusive end index of the token (after the tag name). */
  end: number;
  /** Raw tag name (without the `@`). */
  tag: string;
}

const FRONTMATTER_RE = /^(?:\uFEFF)?---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/;
const INLINE_TAG_RE = /(?<![A-Za-z0-9_])@([A-Za-z][\w-]*)/g;
const FENCE_RE = /^\s{0,3}(`{3,}|~{3,})/;

/** Mirrors Rust `db::normalize_tag`: trim, strip leading `@`/`#`, None when empty. */
export function normalizeTag(raw: string): string | null {
  let value = raw.trim();
  for (;;) {
    const next = value.replace(/^[@#]+/, "").trim();
    if (next === value) break;
    value = next;
  }
  return value.length ? value : null;
}

/** Case-insensitive grouping key for a tag (Rust `db::tag_key`). */
export function tagKey(raw: string): string | null {
  const clean = normalizeTag(raw);
  return clean === null ? null : clean.toLowerCase();
}

interface TextRange {
  start: number;
  end: number;
}

/** Leading YAML frontmatter span (including BOM and trailing newline). */
function frontmatterRange(text: string): TextRange | null {
  const match = FRONTMATTER_RE.exec(text);
  return match ? { start: 0, end: match[0].length } : null;
}

/** Fenced code block spans (``` / ~~~) across the whole document. */
function fencedCodeRanges(text: string, from: number): TextRange[] {
  const ranges: TextRange[] = [];
  let lineStart = 0;
  if (from > 0) {
    const previousNewline = text.lastIndexOf("\n", from - 1);
    lineStart = previousNewline < 0 ? 0 : previousNewline + 1;
  }
  let open: { marker: string; start: number } | null = null;
  while (lineStart <= text.length) {
    const lineEndIdx = text.indexOf("\n", lineStart);
    const lineEnd = lineEndIdx < 0 ? text.length : lineEndIdx;
    const line = text.slice(lineStart, lineEnd);
    const match = FENCE_RE.exec(line);
    if (open) {
      if (
        match &&
        match[1][0] === open.marker[0] &&
        match[1].length >= open.marker.length &&
        /^\s{0,3}(`{3,}|~{3,})\s*$/.test(line)
      ) {
        ranges.push({ start: open.start, end: lineEnd });
        open = null;
      }
    } else if (match && !(match[1][0] === "`" && line.slice(line.indexOf(match[1]) + match[1].length).includes("`"))) {
      open = { marker: match[1], start: lineStart };
    }
    if (lineEndIdx < 0) break;
    lineStart = lineEndIdx + 1;
  }
  if (open) ranges.push({ start: open.start, end: text.length });
  return ranges;
}

/** Inline `code` spans within `[from, to)` (backtick runs only). */
function inlineCodeRanges(text: string, from: number, to: number): TextRange[] {
  const ranges: TextRange[] = [];
  let i = from;
  while (i < to) {
    if (text[i] !== "`") {
      i++;
      continue;
    }
    const start = i;
    while (i < to && text[i] === "`") i++;
    const run = i - start;
    // Find the matching closing run of the same length.
    let j = i;
    let closed = -1;
    while (j < to) {
      if (text[j] !== "`") {
        j++;
        continue;
      }
      const closeStart = j;
      while (j < to && text[j] === "`") j++;
      if (j - closeStart === run) {
        closed = j;
        break;
      }
    }
    if (closed >= 0) {
      ranges.push({ start, end: closed });
      i = closed;
    }
  }
  return ranges;
}

/** `[[wikilink]]` spans within `[from, to)`. */
function wikilinkRanges(text: string, from: number, to: number): TextRange[] {
  const ranges: TextRange[] = [];
  const re = /\[\[[^\]\n]*\]\]/g;
  const slice = text.slice(from, to);
  let match: RegExpExecArray | null;
  while ((match = re.exec(slice)) !== null) {
    ranges.push({ start: from + match.index, end: from + match.index + match[0].length });
  }
  return ranges;
}

function within(ranges: TextRange[], pos: number): boolean {
  return ranges.some((range) => pos >= range.start && pos < range.end);
}

/**
 * Inline `@tag` tokens in the note body only. Skips YAML frontmatter, fenced
 * code blocks, inline code, `[[wikilinks]]`, and email-like `word@tag` text
 * (the `@` must not follow a word character).
 */
export function findInlineTagTokens(content: string): InlineTagToken[] {
  if (!content || !content.includes("@")) return [];
  const front = frontmatterRange(content);
  const bodyFrom = front?.end ?? 0;
  const fenced = fencedCodeRanges(content, bodyFrom);
  const tokens: InlineTagToken[] = [];
  const codeRanges = inlineCodeRanges(content, bodyFrom, content.length);
  const wikiRanges = wikilinkRanges(content, bodyFrom, content.length);
  const skip = [...fenced, ...codeRanges, ...wikiRanges];
  INLINE_TAG_RE.lastIndex = bodyFrom;
  let match: RegExpExecArray | null;
  while ((match = INLINE_TAG_RE.exec(content)) !== null) {
    const start = match.index;
    if (start < bodyFrom || within(skip, start)) continue;
    tokens.push({ start, end: start + match[0].length, tag: match[1] });
  }
  return tokens;
}

/** Deduplicated inline `@tag` names from the note body (first spelling wins). */
export function extractInlineTags(content: string): string[] {
  const tags: string[] = [];
  const seen = new Set<string>();
  for (const token of findInlineTagTokens(content)) {
    const clean = normalizeTag(token.tag);
    if (!clean) continue;
    const key = clean.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    tags.push(clean);
  }
  return tags;
}

/**
 * Strips only the leading `@` from matching `@tag` tokens in the note body
 * (`@physics` -> `physics`), preserving prose and skipping frontmatter, code,
 * wikilinks and emails.
 */
export function removeInlineTag(content: string, tag: string): string {
  const target = tagKey(tag);
  if (!target || !content) return content;
  const matches = findInlineTagTokens(content).filter(
    (token) => tagKey(token.tag) === target,
  );
  if (!matches.length) return content;
  let next = content;
  for (let i = matches.length - 1; i >= 0; i--) {
    const { start, end } = matches[i];
    next = next.slice(0, start) + next.slice(start + 1, end) + next.slice(end);
  }
  return next;
}

/**
 * Case-insensitive union of frontmatter and inline tags in canonical display
 * order: frontmatter tags first, then inline tags in body order. First
 * spelling wins, matching Rust `db::sync_note_tags`.
 */
export function mergeNoteTags(
  frontmatterTags: string[],
  inlineTags: string[],
): string[] {
  const ordered: string[] = [];
  const seen = new Set<string>();
  const add = (raw: string) => {
    const clean = normalizeTag(raw);
    if (!clean) return;
    const key = clean.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    ordered.push(clean);
  };
  for (const tag of frontmatterTags) add(tag);
  for (const tag of inlineTags) add(tag);
  return ordered;
}

export function readProperties(text: string) {
  const front = text.slice(0, 256 * 1024);
  const match = FRONTMATTER_RE.exec(front);
  const empty: NoteProperties = {
    tags: [],
    aliases: [],
    status: "",
    source: "",
  };
  if (!match)
    return {
      values: empty,
      error: /^(?:\uFEFF)?---\r?\n/.test(text)
        ? "Unclosed frontmatter. Edit it in Source."
        : "",
      match: null,
      doc: null,
    };
  const doc = parseDocument(match[1], {
    keepSourceTokens: true,
    uniqueKeys: true,
  });
  let error =
    doc.errors.length || (doc.contents && !isMap(doc.contents))
      ? "Frontmatter must be a valid YAML mapping with unique keys."
      : "";
  const values = { ...empty };
  if (!error)
    for (const key of propertyKeys) {
      const node = doc.get(key, true);
      if (node == null) continue;
      if ((node as any).anchor || (node as any).tag) {
        error = `${key} uses YAML anchors or tags. Edit it in Source.`;
        continue;
      }
      if (key === "tags" || key === "aliases") {
        if (
          isSeq(node) &&
          node.items.every(
            (item) => isScalar(item) && typeof item.value === "string",
          )
        )
          values[key] = node.items.map((item) => String((item as any).value));
        else if (isScalar(node) && typeof node.value === "string")
          values[key] = [node.value];
        else error = `${key} must be text or a list of text values.`;
      } else if (
        isScalar(node) &&
        (node.value === null || typeof node.value === "string")
      )
        values[key] = String(node.value ?? "");
      else error = `${key} must be text.`;
    }
  return { values, error, match, doc };
}
/** Patch only the selected YAML value; unrelated bytes (including comments) survive. */
export function propertyChange(
  text: string,
  key: PropertyKey,
  value: string | string[],
) {
  const parsed = readProperties(text);
  if (parsed.error) throw new Error(parsed.error);
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  // JSON flow syntax is valid YAML and safely quotes punctuation, commas and colons.
  const serialized = JSON.stringify(value);
  if (!parsed.match)
    return {
      from: text.startsWith("\uFEFF") ? 1 : 0,
      to: text.startsWith("\uFEFF") ? 1 : 0,
      insert: `---${eol}${key}: ${serialized}${eol}---${eol}`,
    };
  const offset = parsed.match[0].indexOf("\n") + 1;
  const node = parsed.doc!.get(key, true) as
    { range?: [number, number, number] } | undefined;
  if (node?.range) {
    const [start, end] = node.range;
    // Block collections consume their trailing newline; preserve it when replacing.
    const tail = parsed.match[1].slice(start, end).endsWith("\n") ? eol : "";
    return {
      from: offset + start,
      to: offset + end,
      insert: serialized + tail,
    };
  }
  const from = offset + parsed.match[1].length;
  return { from, to: from, insert: `${eol}${key}: ${serialized}` };
}
