import { tauriAPI } from '../types';
import { noteTitleMatches, syncNoteTitle } from '../utils/formatter';
import { appLogger } from './appLogger';
import { fitsHistory } from './noteHistory';
import { readForRewrite, rewriteNote, unsavedText } from './noteIO';
import { toast } from './toast';

const NOTICE_KEY = 'prism_heading_sync_notice';

/** Notes with text that is only in an editor so far. */
const edited = new Set<string>();
const editedKey = (path: string) => path.replace(/\\/g, '/').toLowerCase();
window.addEventListener('study-note-dirty', (event) => {
  const { path, dirty } = (event as CustomEvent<{ path: string; dirty: boolean }>).detail;
  if (dirty) edited.add(editedKey(path));
  else edited.delete(editedKey(path));
});

const isEdited = (path: string) => edited.has(editedKey(path)) || unsavedText(path) !== undefined;

/**
 * Makes the first heading of each note match its file name. A note is changed
 * only after its old text is in version history, and only if neither the file
 * nor an editor has moved on since it was read.
 */
export async function syncHeadings(
  notes: ReadonlyArray<{ path: string; title: string }>,
  isStale: () => boolean,
  onChanged: (path: string, content: string) => void,
): Promise<void> {
  let changed = 0;
  let skipped = 0;
  for (const { path, title } of notes) {
    if (isStale()) break;
    if (!title || isEdited(path)) continue;
    const read = await readForRewrite(path).catch(() => null);
    if (isStale()) break;
    if (!read?.content || noteTitleMatches(read.content, title)) continue;
    const next = syncNoteTitle(read.content, title);
    if (next === read.content) continue;
    try {
      if (!fitsHistory(read.content)) {
        skipped += 1;
        continue;
      }
      await tauriAPI.recordNoteVersion(path, read.content);
      if (isStale() || isEdited(path) || !(await rewriteNote(path, read.revision, next))) {
        skipped += 1;
        continue;
      }
    } catch (error) {
      appLogger.error(`Heading sync skipped ${path}: ${String(error)}`);
      skipped += 1;
      continue;
    }
    changed += 1;
    onChanged(path, next);
  }
  if (changed === 0 && skipped === 0) return;
  appLogger.info(`Heading sync: updated ${changed}, skipped ${skipped}`);
  if (changed === 0 || localStorage.getItem(NOTICE_KEY)) return;
  localStorage.setItem(NOTICE_KEY, '1');
  toast.info(
    `Updated the heading of ${changed === 1 ? '1 note to match its file name' : `${changed} notes to match their file names`}. The old text is in version history.`,
    { key: 'heading-sync', durationMs: 12000 },
  );
}
