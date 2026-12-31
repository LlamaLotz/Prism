/**
 * Folder pages wait here before they are read: a few run at once, the newest
 * request goes first, and a waiting folder that is no longer wanted is dropped.
 * Whatever the callers ask for, the backend never sees more than `maxRunning`.
 */
export interface FolderPageQueue {
  /** Asks for a page; asking again for a waiting folder moves it to the front. */
  request: (folder: string, load: () => Promise<unknown>) => void;
  /** Drops every waiting folder that `wanted` rejects. Running pages finish. */
  keep: (wanted: (folder: string) => boolean) => void;
  /** Forgets everything; pages still running no longer count (vault switch). */
  clear: () => void;
}

export function createFolderPageQueue(maxRunning = 4, maxWaiting = 256): FolderPageQueue {
  // A Map keeps insertion order: the last entry is the newest request.
  const waiting = new Map<string, () => Promise<unknown>>();
  let running = new Set<string>();

  const pump = () => {
    while (running.size < maxRunning && waiting.size > 0) {
      const [folder, load] = Array.from(waiting).pop()!;
      waiting.delete(folder);
      const batch = running;
      batch.add(folder);
      const done = () => {
        batch.delete(folder);
        if (batch === running) pump();
      };
      void load().then(done, done);
    }
  };

  return {
    request(folder, load) {
      if (running.has(folder)) return;
      waiting.delete(folder);
      waiting.set(folder, load);
      if (waiting.size > maxWaiting) waiting.delete(waiting.keys().next().value!);
      pump();
    },
    keep(wanted) {
      for (const folder of Array.from(waiting.keys())) {
        if (!wanted(folder)) waiting.delete(folder);
      }
    },
    clear() {
      waiting.clear();
      running = new Set();
    },
  };
}
