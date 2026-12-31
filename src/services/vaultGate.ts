/**
 * The backend answers chats and background activity only for the vault it has
 * opened ("Open a vault first" before that), so startup requests wait here.
 * The app shell names the selected vault and says when it has been opened;
 * without an app shell there is nothing to wait for.
 */
let wanted: string | undefined;
let opened: string | null = null;
let announced: string | null = null;
let waiting: Array<() => void> = [];
const listeners = new Set<(open: boolean) => void>();

const isOpen = () => wanted === undefined || (opened !== null && opened === wanted);

// Deferred: `want` is called while the app shell renders.
const announce = () => queueMicrotask(() => {
  const next = isOpen() ? opened : null;
  if (next === announced) return;
  announced = next;
  if (next !== null) waiting.splice(0).forEach((resolve) => resolve());
  listeners.forEach((listener) => listener(next !== null));
});

export const vaultGate = {
  isOpen,
  /** The selected vault; '' when none is configured. */
  want(path: string) {
    if (path === wanted) return;
    wanted = path;
    announce();
  },
  /** The backend has opened this vault. */
  open(path: string) {
    opened = path;
    announce();
  },
  whenOpen(): Promise<void> {
    return isOpen() ? Promise.resolve() : new Promise((resolve) => waiting.push(resolve));
  },
  /** Called when the selected vault opens (true) or stops being open (false). */
  subscribe(listener: (open: boolean) => void): () => void {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  },
};
