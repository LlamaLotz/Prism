import { appLogger } from './appLogger';
import { toast } from './toast';

/** The backend keeps no versions of notes above this size. */
export const HISTORY_MAX_BYTES = 512 * 1024;

export const fitsHistory = (content: string): boolean => new Blob([content]).size <= HISTORY_MAX_BYTES;

let reported = false;

export function reportCheckpointFailure(path: string, error: unknown): void {
  appLogger.error(`Failed to save a version of ${path}: ${String(error)}`);
  if (reported) return;
  reported = true;
  toast.warning('A version of this note could not be saved to its history. Your note itself is saved as usual.', {
    key: 'history-checkpoint',
    title: 'Version history',
    durationMs: 0,
  });
}
