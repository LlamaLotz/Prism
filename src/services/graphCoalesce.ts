// Coalesces graph reloads: at most one load runs at a time, requests made while
// it runs collapse into one more run, and nothing runs while the page is hidden.

export interface CoalescedRunner {
  schedule(): void;
  dispose(): void;
}

export function createCoalescedRunner(run: () => Promise<unknown>): CoalescedRunner {
  const doc = typeof document === 'undefined' ? null : document;
  let running = false;
  let dirty = false;
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const start = async () => {
    timer = null;
    if (disposed || running || !dirty || doc?.hidden) return;
    dirty = false;
    running = true;
    try {
      await run();
    } catch (error) {
      console.error('[graph] reload failed', error);
    } finally {
      running = false;
      if (dirty) queue();
    }
  };
  const queue = () => {
    if (!disposed && timer === null) timer = setTimeout(() => void start(), 0);
  };
  const onVisibility = () => {
    if (!doc?.hidden && dirty) queue();
  };
  doc?.addEventListener('visibilitychange', onVisibility);

  return {
    schedule() {
      dirty = true;
      queue();
    },
    dispose() {
      disposed = true;
      if (timer !== null) clearTimeout(timer);
      doc?.removeEventListener('visibilitychange', onVisibility);
    },
  };
}
