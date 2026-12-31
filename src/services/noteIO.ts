import { invoke } from '@tauri-apps/api/core';
export const MAX_NOTE_BYTES = 50 * 1024 * 1024;
export const LARGE_NOTE_BYTES = 200_000;
const STREAM_SAVE_BYTES = 1024 * 1024;
const revisions = new Map<string, string>();
const sizes = new Map<string, number>();
const moving=new Map<string,Promise<string>>();
const saves = new Map<string, Promise<void>>();
/** A save that has not started: a newer text for the same note replaces its text. */
const waiting = new Map<string, { content: string; done: Promise<void> }>();
const writing = new Map<string, { content: string; done: Promise<void> }>();
/** The newest text submitted for a note that is not on disk yet: queued, being written or failed. */
const unsaved = new Map<string, string>();
const unsavedKey = (path: string) => path.replace(/\\/g, '/');
interface NoteChunk { text: string; revision: string; nextOffset: number | null; bytes: number }
export async function readNote(path: string): Promise<string> {
  // The disk is older than what was last submitted until that text is written.
  const pending = unsaved.get(unsavedKey(path));
  if (pending !== undefined) return pending;
  return readDisk(path);
}
/** What the disk holds, even while newer text of this note is unsaved. */
export async function readDisk(path: string): Promise<string> {
  const chunks: string[] = [];
  let offset = 0;
  let revision: string | null = null;
  let size = 0;
  do {
    const chunk: NoteChunk = await invoke('read_note_chunk', { path, offset, expectedRevision: revision });
    if (chunk.bytes > MAX_NOTE_BYTES) throw new Error('NOTE_TOO_LARGE: Open notes above 50 MiB in an external editor.');
    if (chunk.nextOffset !== null && chunk.nextOffset <= offset) throw new Error('Invalid note read progress');
    chunks.push(chunk.text); revision = chunk.revision; size = chunk.bytes;
    if (chunk.nextOffset === null) break;
    offset = chunk.nextOffset;
  } while (true);
  revisions.set(path, revision!); sizes.set(path, size);
  return chunks.join('');
}
export async function writeNote(path: string, content: string): Promise<void> {
  const relocation=moving.get(path);if(relocation)path=await relocation;
  unsaved.set(unsavedKey(path), content);
  const queued = waiting.get(path);
  if (queued) {
    queued.content = content;
    return queued.done;
  }
  const current = writing.get(path);
  if (current?.content === content) return current.done;
  const job = { content, done: Promise.resolve() };
  // Serialize saves of one file so each submission uses the prior acknowledged revision.
  const previous = saves.get(path);
  // Behind another save the text can still be replaced; otherwise it is on its way.
  if (previous) waiting.set(path, job);
  else writing.set(path, job);
  const saving = (previous ?? Promise.resolve()).catch(() => {}).then(async () => {
    if (waiting.get(path) === job) waiting.delete(path);
    writing.set(path, job);
    try {
      await writeText(path, job.content);
      if (unsaved.get(unsavedKey(path)) === job.content) unsaved.delete(unsavedKey(path));
    } finally {
      if (writing.get(path) === job) writing.delete(path);
    }
  });
  job.done = saving;
  saves.set(path, saving);
  try { await saving; } finally { if (saves.get(path) === saving) saves.delete(path); }
}

async function writeText(path: string, content: string): Promise<void> {
    const size = new Blob([content]).size;
    if (size > MAX_NOTE_BYTES) throw new Error('NOTE_TOO_LARGE: Notes are limited to 50 MiB. Your unsaved edits remain in the editor.');
    if (size <= STREAM_SAVE_BYTES && (sizes.get(path) ?? 0) <= STREAM_SAVE_BYTES) {
      await invoke('write_file', { filePath: path, content });
      const current: NoteChunk = await invoke('read_note_chunk', { path, offset: 0, expectedRevision: null });
      revisions.set(path, current.revision);
      sizes.set(path, current.bytes);
      return;
    }
    const expectedRevision = revisions.get(path);
    if (!expectedRevision) throw new Error('CONFLICT: Reload this note before saving a large document.');
    const id = await invoke<string>('begin_note_save', { path, expectedRevision });
    try {
      let offset = 0;
      for (let start = 0; start < content.length;) {
        // 60k UTF-16 units cannot exceed the backend 256 KiB byte cap.
        let end = Math.min(content.length, start + 60_000);
        if (end < content.length && /[\uD800-\uDBFF]/.test(content[end - 1])) end--;
        const text = content.slice(start, end);
        await invoke('append_note_save', { id, offset, text });
        offset += new Blob([text]).size; start = end;
      }
      revisions.set(path, await invoke<string>('finish_note_save', { id })); sizes.set(path, size);
    } catch (error) { await invoke('cancel_note_save', { id }).catch(() => {}); throw error; }
}

/** The text of `path` that is not on disk yet, if any. */
export function unsavedText(path: string): string | undefined {
  return unsaved.get(unsavedKey(path));
}

/** The save of `path` that is queued or running, if any. */
export function pendingSave(path: string): Promise<void> | undefined {
  return saves.get(path);
}

/** Drops the unsaved text of a note, or of every note under a folder, that no longer exists. */
export function forgetUnsaved(path: string): void {
  const target = unsavedKey(path);
  for (const key of [...unsaved.keys()]) {
    if (key === target || key.startsWith(`${target}/`)) unsaved.delete(key);
  }
}

/** Work that ends in a save of its own, which `settleSaves` waits for too. */
const followUps = new Set<Promise<unknown>>();
export function settleAlso(work: Promise<unknown>): void {
  const tracked: Promise<unknown> = work.catch(() => {}).finally(() => followUps.delete(tracked));
  followUps.add(tracked);
}

/** Makes the next streamed save of `path` report a conflict until it is read again. */
export function forgetRevision(path: string): void {
  revisions.delete(path);
}

/** Waits for every queued save; false when some text is still not on disk. */
export async function settleSaves(): Promise<boolean> {
  while (saves.size > 0 || followUps.size > 0) await Promise.allSettled([...saves.values(), ...followUps]);
  return unsaved.size === 0;
}

const saveKey = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

/**
 * Runs a delete or rename of a note or folder after the saves already queued
 * under it, so an older save cannot recreate what was just removed.
 */
export async function afterSaves<T>(path: string, change: () => Promise<T>): Promise<T> {
  const target = saveKey(path);
  const pending = [...saves]
    .filter(([saved]) => saveKey(saved) === target || saveKey(saved).startsWith(`${target}/`))
    .map(([, save]) => save);
  if (pending.length > 0) await Promise.allSettled(pending);
  return change();
}

/** Serialize file relocation after queued saves; new saves wait for the destination. */
export async function moveWithPendingSaves(oldPath:string,newPath:string,move:()=>Promise<void>){
 const previous=saves.get(oldPath)??Promise.resolve();
 const relocation=previous.then(async()=>{await move();const kept=unsaved.get(unsavedKey(oldPath));if(kept!==undefined&&oldPath!==newPath){unsaved.delete(unsavedKey(oldPath));unsaved.set(unsavedKey(newPath),kept);}if(revisions.has(oldPath))revisions.set(newPath,revisions.get(oldPath)!);if(sizes.has(oldPath))sizes.set(newPath,sizes.get(oldPath)!);return newPath;});
 moving.set(oldPath,relocation.catch(()=>oldPath));
 try{await relocation;}finally{moving.delete(oldPath);}
}
