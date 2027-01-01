/** Resolves cited ids and paths, once per target: a vault can hold 1,000,000 notes. */
import { tauriAPI } from '../types';
import { knowledge } from './knowledge';
import { studyRequest, type StudySource } from './study';
import { citationBrackets, citationTargets, isCitationId, isUuid, replaceCitations, type Cited } from '../utils/citations';
import { parseWikiLinkTarget } from '../utils/markdownParser';

const cache = new Map<string, Cited>();
const pending = new Map<string, Promise<unknown>>();
const key = (vault: string, target: string) => `${vault}\0${target}`;
const slashes = (path: string) => path.replace(/\\/g, '/');

export const citedNow = (vault: string, target: string) => cache.get(key(vault, target));

async function source(vault: string, id: string): Promise<Cited> {
  const found = await studyRequest<StudySource | undefined>(vault, 'previewSource', { id });
  if (!found || found.missing) return { state: 'missing' };
  return { state: 'found', title: found.title, path: slashes(found.path), url: found.kind === 'web' ? found.url : undefined };
}

async function block(vault: string, id: string): Promise<Cited> {
  const response = await knowledge.agentCall('read_block', { blockId: id }, { webEnabled: false, readOnly: true });
  const row = response.result as { noteId?: string; anchor?: string | null; startLine?: number } | null | undefined;
  if (!row?.noteId) return { state: 'missing' };
  const note = await source(vault, row.noteId);
  if (note.state !== 'found') return note;
  return row.anchor ? { ...note, blockId: `^${row.anchor.replace(/^\^/, '')}` } : { ...note, line: row.startLine };
}

/** A note id, or else a block id: both are plain UUIDs. */
export async function lookUpId(vault: string, target: string): Promise<Cited> {
  const id = parseWikiLinkTarget(target).targetTitle;
  const note = await source(vault, id);
  return note.state === 'missing' && isUuid(id) ? block(vault, id) : note;
}

async function lookUpPaths(vault: string, targets: string[]) {
  const names = targets.map((target) => parseWikiLinkTarget(target).targetTitle);
  const refs = await tauriAPI.resolveNoteRefs({ vaultPath: vault, fromPath: null, targets: names });
  targets.forEach((target, index) => {
    const ref = refs?.[index];
    const { blockId } = parseWikiLinkTarget(target);
    cache.set(key(vault, target), ref?.exists
      ? { state: 'found', title: ref.title, path: slashes(ref.relativePath || ref.path), blockId: blockId && !isUuid(blockId) ? blockId : undefined }
      : { state: 'unknown' });
  });
}

/** Looks up what is not known yet. A failed lookup is tried again next time. */
export async function resolveCitations(vault: string, targets: string[]): Promise<void> {
  const wanted = [...new Set(targets)].filter((target) => !cache.has(key(vault, target)));
  const fresh = wanted.filter((target) => !pending.has(key(vault, target)));
  const track = (keys: string[], work: Promise<unknown>) => {
    const settled = work.catch(() => {}).finally(() => keys.forEach((k) => pending.delete(k)));
    keys.forEach((k) => pending.set(k, settled));
  };
  const paths = fresh.filter((target) => !isCitationId(parseWikiLinkTarget(target).targetTitle));
  for (const target of fresh.filter((t) => !paths.includes(t)))
    track([key(vault, target)], lookUpId(vault, target).then((cited) => cache.set(key(vault, target), cited)));
  // resolve_note_refs takes at most 1000 targets.
  for (let at = 0; at < paths.length; at += 1000) {
    const batch = paths.slice(at, at + 1000);
    track(batch.map((target) => key(vault, target)), lookUpPaths(vault, batch));
  }
  await Promise.all(wanted.map((target) => pending.get(key(vault, target))));
}

/** The answer with `[[Title]]` links, for copying or saving it. */
export async function exportCitations(vault: string, markdown: string): Promise<string> {
  await resolveCitations(vault, citationBrackets(markdown).flatMap(citationTargets));
  return replaceCitations(markdown, (target) => citedNow(vault, target));
}
