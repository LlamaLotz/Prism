import { useEffect, useRef } from 'react';
import { listen } from '@tauri-apps/api/event';

export interface EventDrivenPollingOptions {
  /** Fast poll cadence while active work / pending approvals exist. */
  active: boolean;
  /** Refresh callback invoked initially, on events (debounced) and by the fallback timer. */
  refresh: () => void | Promise<unknown>;
  activeIntervalMs?: number;
  idleIntervalMs?: number;
  eventDebounceMs?: number;
  eventName?: string;
}

/**
 * Replaces continuous high-frequency polling with an event-driven refresh:
 * Tauri `knowledge-event` pushes (debounced 250 ms) are the primary trigger;
 * a fallback interval runs only while the window is visible, using a faster
 * cadence while active work exists and a relaxed idle check otherwise.
 * Hidden documents perform zero polling IPC.
 */
export function useEventDrivenPolling({
  active,
  refresh,
  activeIntervalMs = 2500,
  idleIntervalMs = 15000,
  eventDebounceMs = 250,
  eventName = 'knowledge-event',
}: EventDrivenPollingOptions): void {
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;
  const activeRef = useRef(active);
  activeRef.current = active;
  const activeIntervalRef = useRef(activeIntervalMs);
  activeIntervalRef.current = activeIntervalMs;
  const idleIntervalRef = useRef(idleIntervalMs);
  idleIntervalRef.current = idleIntervalMs;
  const eventDebounceRef = useRef(eventDebounceMs);
  eventDebounceRef.current = eventDebounceMs;
  const eventNameRef = useRef(eventName);
  eventNameRef.current = eventName;
  const restartIntervalRef = useRef<() => void>(() => {});

  useEffect(() => {
    let disposed = false;
    let interval: number | null = null;
    let eventTimer: number | null = null;
    let stop: (() => void) | undefined;

    const runRefresh = () => {
      if (disposed || document.hidden) return;
      try {
        const result = refreshRef.current();
        if (result && typeof (result as PromiseLike<unknown>).then === 'function') {
          void Promise.resolve(result).catch(() => {});
        }
      } catch {
        // Callers surface errors through their own state/UI.
      }
    };

    const clearIntervalTimer = () => {
      if (interval !== null) {
        window.clearInterval(interval);
        interval = null;
      }
    };

    const startIntervalTimer = () => {
      clearIntervalTimer();
      if (disposed || document.hidden) return;
      const delay = activeRef.current ? activeIntervalRef.current : idleIntervalRef.current;
      interval = window.setInterval(runRefresh, delay);
    };
    restartIntervalRef.current = startIntervalTimer;

    const onEvent = () => {
      if (disposed) return;
      if (eventTimer !== null) window.clearTimeout(eventTimer);
      eventTimer = window.setTimeout(() => {
        eventTimer = null;
        if (!disposed) runRefresh();
      }, eventDebounceRef.current);
    };
    const onVisibility = () => {
      if (document.hidden) {
        clearIntervalTimer();
      } else {
        runRefresh();
        startIntervalTimer();
      }
    };

    listen(eventNameRef.current, onEvent)
      .then((off) => {
        if (disposed) off();
        else stop = off;
      })
      .catch(() => {});
    document.addEventListener('visibilitychange', onVisibility);
    if (!document.hidden) {
      runRefresh();
      startIntervalTimer();
    }

    return () => {
      disposed = true;
      clearIntervalTimer();
      if (eventTimer !== null) window.clearTimeout(eventTimer);
      document.removeEventListener('visibilitychange', onVisibility);
      stop?.();
    };
  }, []);

  useEffect(() => {
    activeRef.current = active;
    restartIntervalRef.current();
  }, [active]);
}
