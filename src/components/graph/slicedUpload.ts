/**
 * Schedules buffer-building/upload work in bounded slices so a large graph
 * never blocks one animation frame for more than a few milliseconds.
 *
 * One slice is processed per frame/scheduled turn; work is deferred while the
 * document is hidden and resumes on visibility. Cancellation is synchronous
 * (used by React effect cleanup on unmount and reload).
 */
export interface SlicedUploadOptions {
  total: number;
  sliceSize: number;
  onSlice: (start: number, end: number, index: number) => void;
  /** Scheduled turn; injectable for tests. Defaults to rAF/timer. */
  schedule?: (run: () => void) => () => void;
}

export interface SlicedUpload {
  promise: Promise<boolean>;
  cancel: () => void;
}

const defaultSchedule = (run: () => void): (() => void) => {
  if (
    typeof document !== 'undefined' &&
    document.hidden &&
    typeof document.addEventListener === 'function'
  ) {
    let dispose = () => {};
    const onVisible = () => {
      if (document.hidden) return;
      dispose();
      scheduleFrame(run);
    };
    dispose = () => document.removeEventListener('visibilitychange', onVisible);
    document.addEventListener('visibilitychange', onVisible);
    return dispose;
  }
  return scheduleFrame(run);
};

const scheduleFrame = (run: () => void): (() => void) => {
  if (typeof requestAnimationFrame === 'function') {
    const id = requestAnimationFrame(() => run());
    return () => cancelAnimationFrame(id);
  }
  const id = setTimeout(run, 0);
  return () => clearTimeout(id);
};

export function runSlicedUpload(options: SlicedUploadOptions): SlicedUpload {
  const total = Math.max(0, Math.floor(options.total));
  const sliceSize = Math.max(1, Math.floor(options.sliceSize));
  const schedule = options.schedule ?? defaultSchedule;
  let cancelled = false;
  let cancelCurrent: (() => void) | null = null;
  let resolvePromise: (value: boolean) => void = () => {};

  const promise = new Promise<boolean>((resolve) => {
    resolvePromise = resolve;
  });

  const finish = (completed: boolean) => {
    cancelCurrent = null;
    resolvePromise(completed);
  };

  const step = (offset: number, index: number) => {
    if (cancelled) {
      finish(false);
      return;
    }
    if (offset >= total) {
      finish(true);
      return;
    }
    const end = Math.min(total, offset + sliceSize);
    try {
      options.onSlice(offset, end, index);
    } catch {
      finish(false);
      return;
    }
    if (end >= total) {
      finish(true);
      return;
    }
    scheduleNext(end, index + 1);
  };

  const scheduleNext = (offset: number, index: number) => {
    if (cancelled) {
      finish(false);
      return;
    }
    cancelCurrent = schedule(() => {
      cancelCurrent = null;
      step(offset, index);
    });
  };

  const cancel = () => {
    if (cancelled) return;
    cancelled = true;
    cancelCurrent?.();
    cancelCurrent = null;
    resolvePromise(false);
  };

  if (total === 0) {
    finish(true);
  } else {
    scheduleNext(0, 0);
  }

  return { promise, cancel };
}

export const BRAIN_BUFFER_SLICE_NODES = 65_536;

export function brainBufferChunkCount(count: number, sliceSize = BRAIN_BUFFER_SLICE_NODES): number {
  if (count <= 0) return 0;
  return Math.ceil(count / Math.max(1, sliceSize));
}
