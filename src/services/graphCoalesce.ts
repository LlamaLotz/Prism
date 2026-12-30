// Coalesces graph reloads: at most one load runs at a time, requests made while
// it runs collapse into one more run, and nothing runs while the page is hidden.
//
// Urgent requests (something the user did) run as soon as possible. Automatic
// ones (the graph version moved) also wait after the previous load, longer the
// longer that load took, so a vault that is being indexed does not rebuild the
// graph back to back. A request is never dropped: the newest version is loaded.

export interface CoalescedRunner {
  schedule(): void;
  scheduleAuto(): void;
  dispose(): void;
}

export interface CoalesceOptions {
  /** An automatic run starts no sooner than this after the last load ended. */
  minGapMs?: number;
  /** ...and no sooner than this many times the last load's duration. */
  durationFactor?: number;
}

/** `run` resolves `false` when it had nothing to load. */
export function createCoalescedRunner(
  run: () => Promise<unknown>,
  { minGapMs = 0, durationFactor = 0 }: CoalesceOptions = {},
): CoalescedRunner {
  const doc = typeof document === 'undefined' ? null : document;
  let running = false;
  let urgent = false;
  let automatic = false;
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let notBefore = 0;

  const start = async () => {
    timer = null;
    if (disposed || running || doc?.hidden) return;
    urgent = automatic = false;
    running = true;
    const startedAt = Date.now();
    let loaded = true;
    try {
      loaded = (await run()) !== false;
    } catch (error) {
      console.error('[graph] reload failed', error);
    } finally {
      running = false;
      if (loaded) notBefore = Date.now() + Math.max(minGapMs, durationFactor * (Date.now() - startedAt));
      queue();
    }
  };
  const queue = () => {
    if (disposed || running || !(urgent || automatic)) return;
    if (timer !== null) {
      if (!urgent) return;
      clearTimeout(timer);
    }
    timer = setTimeout(() => void start(), urgent ? 0 : Math.max(0, notBefore - Date.now()));
  };
  const onVisibility = () => {
    if (!doc?.hidden && timer === null) queue();
  };
  doc?.addEventListener('visibilitychange', onVisibility);

  return {
    schedule() {
      urgent = true;
      queue();
    },
    scheduleAuto() {
      automatic = true;
      queue();
    },
    dispose() {
      disposed = true;
      if (timer !== null) clearTimeout(timer);
      doc?.removeEventListener('visibilitychange', onVisibility);
    },
  };
}
