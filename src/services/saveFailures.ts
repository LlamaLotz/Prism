import { forgetRevision, forgetUnsaved, pendingSave, readDisk } from './noteIO';
import { currentEditorDraft } from './editorDraft';
import { tauriAPI } from '../types';

/** Pauses between retries of a save that found the database busy; the last one repeats. */
export const BUSY_RETRY_MS = [2000, 5000, 15000, 30000];

/** After this long a busy database is reported in a dialog after all. */
export const BUSY_WARN_MS = 30000;

export interface BusySave {
  path: string;
  attempt: number;
  error: string;
  timer: number;
  warning: number;
  warned: boolean;
}

export const isBusyError = (error: string) => /is locked|database is busy|queue busy|used by another process|os error 3[23]\b/i.test(error);

/** The note on disk is not the one this text was typed into. */
export const isOutsideChange = (error: string) =>
  /CONFLICT: (Note changed|Reload this note)|requires the streamed save/.test(error);

/** Thrown to a save whose text went to a conflict copy: nothing is left to save. */
export class SavedAsConflictCopy extends Error {
  readonly conflictCopied = true;
  constructor() {
    super('The text was saved as a conflict copy.');
  }
}

const two = (value: number) => String(value).padStart(2, '0');

export interface ConflictCopy {
  /** Vault-relative and absolute path of the copy. */
  relativePath: string;
  path: string;
  /** The version on disk, to be shown for the original note. */
  disk: string;
}

/** The newest text of `path`: what its editor holds, else what was last sent. */
export function newestText(path: string, sent: string): string {
  const draft = currentEditorDraft();
  return draft?.path === path ? draft.content : sent;
}

/**
 * Writes the unsaved text of a note to a new note next to it and reads the
 * version on disk, so neither is lost. `latest` supplies the newest text, which
 * may still grow while this runs. Throws, with the note as it was, when the
 * copy cannot be written.
 */
export async function copyConflictingText(
  note: { path: string; relativePath: string; vaultPath: string },
  latest: () => string,
): Promise<ConflictCopy> {
  // A save queued behind the refused one fails the same way; let it finish.
  while (pendingSave(note.path)) await pendingSave(note.path)?.catch(() => {});
  const now = new Date();
  const stamp = `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())} ${two(now.getHours())}${two(now.getMinutes())}`;
  const stem = `${note.relativePath.replace(/\.(md|markdown)$/i, '')} (conflict copy ${stamp}`;
  let relativePath = '';
  let path = '';
  for (let number = 1; !path; number++) {
    relativePath = `${stem}${number > 1 ? ` ${number}` : ''}).md`;
    const created = await tauriAPI.createFile({ vaultPath: note.vaultPath, relativePath, content: '' });
    if (created.success && created.fullPath) path = created.fullPath;
    else if (number >= 20 || !/already exists/i.test(created.error ?? '')) throw new Error(created.error);
  }
  try {
    // The streamed save of a large copy needs the revision of the empty file.
    await tauriAPI.readFile(path);
    let copied: string | null = null;
    let disk = '';
    while (copied !== latest()) {
      copied = latest();
      const written = await tauriAPI.writeFile({ filePath: path, content: copied });
      if (!written.success) throw new Error(written.error);
      disk = await readDisk(note.path);
    }
    forgetUnsaved(note.path);
    return { relativePath, path, disk };
  } catch (error) {
    // The original must keep refusing this text, and no half-made copy stays.
    forgetRevision(note.path);
    forgetUnsaved(path);
    await tauriAPI.deleteFile(path);
    throw error;
  }
}
