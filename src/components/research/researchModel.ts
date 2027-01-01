/** Pure helpers of the Research panel. */
import type { ResearchCandidate, ResearchSession, ResearchStats, ResearchSummary } from '../../types';

export type Session = Required<Omit<ResearchSession, 'stats'>> & { stats: ResearchStats };

export const UNCHECKED_HINT = 'This number was not found in the cited source.';

const NO_STATS: ResearchStats = { found: 0, sites: 0, read: 0, cited: 0, seconds: 0 };

export function errorDetail(error: unknown): string {
  const raw = String((error as { message?: string })?.message ?? error ?? '');
  return raw.replace(/^[A-Z_]+:\s*/, '').slice(0, 240);
}

/** Local wall-clock stamp used as the vault folder segment (`YYYY-MM-DD HH-mm-ss`). */
export function localTimestamp(date: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}-${pad(date.getMinutes())}-${pad(date.getSeconds())}`;
}

export const plural = (count: number, word: string, many = `${word}s`) => `${count} ${count === 1 ? word : many}`;

export const isWebUrl = (url: string) => /^https?:\/\//i.test(url);

export function siteOf(candidate: ResearchCandidate): string {
  if (candidate.domain) return candidate.domain.replace(/^www\./i, '');
  if (!isWebUrl(candidate.url)) return 'My notebook';
  try { return new URL(candidate.url).hostname.replace(/^www\./i, ''); } catch { return candidate.url; }
}

export function formatDate(value: string | null | undefined): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(value ?? '');
  if (!match) return '';
  return new Date(+match[1], +match[2] - 1, +match[3]).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}

/** Session stamps are seconds or milliseconds since 1970. */
export function formatWhen(created: number, now = Date.now()): string {
  if (!created || created < 1e8) return '';
  const time = created < 1e12 ? created * 1000 : created;
  const minutes = Math.floor((now - time) / 60000);
  if (minutes < 1) return 'Just now';
  if (minutes < 60) return `${plural(minutes, 'minute')} ago`;
  if (minutes < 24 * 60) return `${plural(Math.floor(minutes / 60), 'hour')} ago`;
  return new Date(time).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}

export const isRunning = (status: ResearchSummary['status']) => status === 'running' || status === 'queued';

export function normalizeCandidate(raw: ResearchCandidate): ResearchCandidate {
  return {
    ...raw,
    n: raw.n ?? null,
    publishedAt: raw.publishedAt ?? null,
    passages: raw.passages ?? [],
    cited: !!raw.cited,
    fullText: raw.fullText ?? true,
  };
}

/** Fills what sessions saved by older versions do not have. */
export function normalizeSession(raw: ResearchSession): Session {
  const candidates = (raw.candidates ?? []).map(normalizeCandidate);
  return {
    ...raw,
    candidates,
    addedKeys: raw.addedKeys ?? [],
    error: raw.error ?? null,
    answer: raw.answer ?? '',
    answerState: raw.answerState ?? (raw.answer ? 'done' : 'none'),
    answerError: raw.answerError ?? null,
    queries: raw.queries ?? [],
    stats: { ...NO_STATS, ...raw.stats },
    followUps: (raw.followUps ?? []).slice(0, 4),
    notices: raw.notices ?? [],
    followUpOf: raw.followUpOf ?? null,
    unchecked: raw.unchecked ?? [],
  };
}

function byNumber(rows: ResearchCandidate[]): ResearchCandidate[] {
  return [...rows].sort((a, b) => (a.n ?? Infinity) - (b.n ?? Infinity));
}

/**
 * Rows already shown keep their place; new ones go after them, in the order of
 * their numbers. A numbered list is the engine's choice: rows without a number
 * that it leaves out are dropped. With `keep`, a row already shown also keeps
 * its content.
 */
export function mergeCandidates(current: ResearchCandidate[], incoming: ResearchCandidate[], keep = false): ResearchCandidate[] {
  if (!incoming?.length) return current;
  const updates = new Map(incoming.map((row) => [row.key, normalizeCandidate(row)]));
  const numbered = incoming.some((row) => row.n != null);
  const listed = numbered ? current.filter((row) => row.n != null || updates.has(row.key)) : current;
  const merged = listed.map((row) => {
    const next = updates.get(row.key);
    if (!next) return row;
    updates.delete(row.key);
    if (keep) return row;
    return { ...next, n: row.n ?? next.n };
  });
  return [...merged, ...byNumber([...updates.values()])];
}

/** Lays a `research_get` result over what events have already brought. */
export function mergeSnapshot(current: Session, snapshot: Session): Session {
  const finished = !isRunning(snapshot.status);
  // While the run goes on, events are newer than the read.
  if (!finished && !isRunning(current.status)) return current;
  // A finished read wins, unless it lacks what is already on screen.
  const longer = <T extends { length: number }>(a: T, b: T) => (b.length > (finished ? 0 : a.length) ? b : a);
  return {
    ...snapshot,
    jobId: current.jobId || snapshot.jobId,
    phase: finished ? snapshot.phase : current.phase || snapshot.phase,
    progress: Math.max(current.progress, snapshot.progress),
    // At the end the list is the engine's, in its order. An empty one does not wipe the screen.
    candidates: finished
      ? (snapshot.candidates.length ? snapshot.candidates : current.candidates)
      : mergeCandidates(current.candidates, snapshot.candidates, true),
    answer: longer(current.answer, snapshot.answer),
    answerState: !finished && current.answerState !== 'none' ? current.answerState : snapshot.answerState,
    queries: longer(current.queries, snapshot.queries),
    notices: longer(current.notices, snapshot.notices),
    stats: !finished && current.stats.found > snapshot.stats.found ? current.stats : snapshot.stats,
  };
}

export function statusLine(session: Session): string {
  const { queries, stats } = session;
  switch (session.phase) {
    case '':
    case 'queued': return 'Waiting to start';
    case 'planning': return 'Planning the searches';
    case 'searching': return queries.length ? `Searching ${plural(queries.length, 'query', 'queries')}` : 'Searching';
    case 'reading': return stats.read ? `Reading ${plural(stats.read, 'page')}` : 'Reading pages';
    case 'ranking': return 'Ranking the sources';
    case 'checking': return 'Checking for gaps';
    case 'writing': return 'Writing the answer';
    default: return 'Researching';
  }
}

export function counts(session: Session): { found: number; sites: number } {
  const found = session.stats.found || session.candidates.length;
  const sites = session.stats.sites || new Set(session.candidates.map(siteOf)).size;
  return { found, sites };
}

export interface AnswerBlock { text: string; start: number }

/** Top-level Markdown blocks, so a growing answer only redraws its last one. */
export function answerBlocks(answer: string): AnswerBlock[] {
  const blocks: AnswerBlock[] = [];
  const line = /[^\n]*\n?/g;
  let start = -1;
  let end = 0;
  let fence = '';
  let blank = false;
  for (let match = line.exec(answer); match && match[0]; match = line.exec(answer)) {
    const text = match[0];
    const marker = /^ {0,3}(```|~~~)/.exec(text)?.[1];
    if (!fence && !text.trim()) { blank = true; continue; }
    // Indented and further list lines stay with the block above them.
    const continues = /^(\s|[-*+] |\d+[.)] )/.test(text) && start >= 0
      && /^\s*([-*+] |\d+[.)] )/.test(answer.slice(start, end));
    if (start >= 0 && blank && !fence && !continues) {
      blocks.push({ text: answer.slice(start, end), start });
      start = -1;
    }
    blank = false;
    if (start < 0) start = match.index;
    end = match.index + text.length;
    if (marker) fence = fence === marker ? '' : fence || marker;
  }
  if (start >= 0) blocks.push({ text: answer.slice(start, end), start });
  return blocks;
}

/** The unchecked ranges inside one block, as offsets in the block. */
export function blockRanges(block: AnswerBlock, unchecked: number[][]): string {
  const end = block.start + block.text.length;
  return unchecked
    .filter(([from, to]) => from < end && to > block.start)
    .map(([from, to]) => `${Math.max(0, from - block.start)}-${Math.min(block.text.length, to - block.start)}`)
    .join(',');
}

export const CITATION = /\[(\d{1,3}(?:\s*,\s*\d{1,3})*)\]/g;

export function citedNumbers(answer: string): Set<number> {
  const found = new Set<number>();
  for (const match of answer.matchAll(CITATION)) for (const part of match[1].split(',')) found.add(Number(part));
  return found;
}

/**
 * The sources shown as tiles. With a finished `answer` these are the ones it
 * cites, in the order it first cites them; uncited ones only fill free places.
 * Both groups give one place per site before a site gets a second.
 */
export function tileSources(candidates: ResearchCandidate[], answer: string, count = 4): ResearchCandidate[] {
  const order = [...citedNumbers(answer)];
  const cited = order.flatMap((n) => candidates.filter((row) => row.n === n).slice(0, 1));
  const uncited = candidates.filter((row) => !cited.includes(row));
  const site = (row: ResearchCandidate) => (isWebUrl(row.url) ? siteOf(row) : row.key);
  const sites = new Set<string>();
  const pick = (rows: ResearchCandidate[], room: number) => {
    const first = rows.filter((row) => !sites.has(site(row)) && !!sites.add(site(row))).slice(0, room);
    const more = rows.filter((row) => !first.includes(row)).slice(0, room - first.length);
    // Kept in the order given, so a tile does not move when another joins.
    return rows.filter((row) => first.includes(row) || more.includes(row));
  };
  const chosen = pick(cited, count);
  return [...chosen, ...pick(uncited, count - chosen.length)];
}

/** The answer with the sources it cites, for the clipboard. */
export function answerWithSources(session: Session): string {
  const cited = citedNumbers(session.answer);
  const numbered = byNumber(session.candidates.filter((row) => row.n != null));
  const used = numbered.filter((row) => row.cited || cited.has(row.n!));
  const list = (used.length ? used : numbered)
    .map((row) => `[${row.n}] ${row.title}${isWebUrl(row.url) ? ` - ${row.url}` : ''}`)
    .join('\n');
  return [session.query, session.answer.trim(), list && `Sources\n${list}`].filter(Boolean).join('\n\n');
}
