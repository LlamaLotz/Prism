import { createContext, createElement, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import { tauriAPI } from '../types';

export interface LogEntry {
  id: string;
  timestamp: string;
  level: 'info' | 'success' | 'warn' | 'error';
  message: string;
}

export interface IngestionProgress {
  current: number;
  total: number;
  currentFileName: string;
  status: 'idle' | 'ingesting' | 'paused' | 'completed' | 'error';
}

interface IngestionContextValue {
  logs: LogEntry[];
  progress: IngestionProgress;
  isMinimized: boolean;
  isHidden: boolean;
  addLog: (entry: Omit<LogEntry, 'id' | 'timestamp'>) => void;
  clearLogs: () => void;
  updateProgress: (patch: Partial<IngestionProgress>) => void;
  setMinimized: (minimized: boolean) => void;
  setHidden: (hidden: boolean) => void;
}

const IngestionContext = createContext<IngestionContextValue | null>(null);
/** The same values for readers of one part of them: this object never changes. */
const IngestionStoreContext = createContext<{
  get: () => IngestionContextValue;
  subscribe: (listener: () => void) => () => void;
} | null>(null);

let logIdCounter = 0;
const makeId = () => `log-${Date.now()}-${logIdCounter++}`;

const formatTimestamp = () => {
  const d = new Date();
  return (
    d.toLocaleTimeString(undefined, { hour12: false }) +
    '.' +
    String(d.getMilliseconds()).padStart(3, '0')
  );
};

// Heuristic level detection for freeform extractor output lines
const detectLevel = (message: string): LogEntry['level'] => {
  const lower = message.toLowerCase();
  if (lower.includes('error') || lower.includes('fail')) return 'error';
  if (lower.includes('warn')) return 'warn';
  if (
    message.includes('✓') ||
    lower.includes('done') ||
    lower.includes('success') ||
    lower.includes('complete') ||
    message.includes('✔')
  ) {
    return 'success';
  }
  return 'info';
};

const PROGRESS_RE = /(\d+)\s*\/\s*(\d+)/;
const FILE_EXT_RE = /([^/\\]+\.(?:md|markdown|pdf|docx|pptx|xlsx|mp3|wav|m4a|mp4|png|jpg|jpeg|html|txt|json))/i;

export const IngestionProvider: React.FC<{ children: ReactNode }> = ({ children }) => {
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [progress, setProgress] = useState<IngestionProgress>({
    current: 0,
    total: 0,
    currentFileName: '',
    status: 'idle',
  });
  const [isMinimized, setIsMinimized] = useState(true);
  // Completely hidden (closed) — distinct from minimized, which still shows
  // the compact floating status badge. Toggled by the sidebar "Logs" button.
  const [isHidden, setIsHidden] = useState(true);
  // Keep the latest progress/visibility readable from stable callbacks without
  // stale closures; addLog uses these to distinguish an active ingestion from
  // background startup probes.
  const progressRef = useRef(progress);
  progressRef.current = progress;
  const hiddenRef = useRef(isHidden);
  hiddenRef.current = isHidden;
  // Set when the user explicitly closes the panel during a run so streaming
  // log lines do not immediately pop it back open.
  const dismissedRef = useRef(false);
  // True only while a run is actually in flight. Buffered stdout lines can
  // arrive after handleRunIngest marks the run 'completed' / 'error'; they may
  // still be appended to the log, but must never flip the status back.
  const activeRunRef = useRef(false);

  const addLog = useCallback((entry: Omit<LogEntry, 'id' | 'timestamp'>) => {
    const full: LogEntry = {
      ...entry,
      id: makeId(),
      timestamp: formatTimestamp(),
    };
    // Surface the panel (collapsed to the badge) only while an ingestion is
    // actually in flight (`status === 'ingesting'`). Background startup probes
    // (extractor missing, model probes, etc.) can emit warnings/errors while
    // the user is just opening the app; surfacing a floating pill for those
    // painted it over Settings and the AI assistant footer.
    if (
      progressRef.current.status === 'ingesting' &&
      hiddenRef.current &&
      !dismissedRef.current
    ) {
      hiddenRef.current = false;
      setIsHidden(false);
      setIsMinimized(true);
    }
    setLogs((prev) => [...prev, full]);
    // Persist warnings/errors to disk for troubleshooting (~/.prism/ingestion.log)
    if (entry.level === 'error' || entry.level === 'warn') {
      tauriAPI.appendIngestionLog(entry.level, entry.message).catch(() => {});
    }
  }, []);

  const clearLogs = useCallback(() => {
    dismissedRef.current = false;
    activeRunRef.current = false;
    progressRef.current = { current: 0, total: 0, currentFileName: '', status: 'idle' };
    setLogs([]);
    setProgress(progressRef.current);
  }, []);

  const updateProgress = useCallback((patch: Partial<IngestionProgress>) => {
    const previous = progressRef.current;
    const next = { ...previous, ...patch };
    if (patch.status === 'ingesting') {
      activeRunRef.current = true;
    } else if (patch.status === 'completed' || patch.status === 'error' || patch.status === 'idle') {
      activeRunRef.current = false;
    }
    progressRef.current = next;
    if (previous.status !== 'ingesting' && next.status === 'ingesting') {
      dismissedRef.current = false;
    }
    setProgress((prev) => ({ ...prev, ...patch }));
  }, []);

  const setHidden = useCallback((hidden: boolean) => {
    dismissedRef.current = hidden;
    hiddenRef.current = hidden;
    setIsHidden(hidden);
  }, []);

  // Interpret a freeform progress line from the extractor's stdout
  const handleProgressLine = useCallback(
    (rawLine: string) => {
      const line = rawLine.trim();
      if (!line) return;

      const current = progressRef.current;
      const canAdvanceProgress =
        activeRunRef.current && current.status !== 'completed' && current.status !== 'error';
      if (canAdvanceProgress) {
        const next: IngestionProgress = { ...current, status: 'ingesting' };
        const ratio = line.match(PROGRESS_RE);
        if (ratio) {
          next.current = parseInt(ratio[1], 10);
          next.total = parseInt(ratio[2], 10);
        }
        const fileMatch = line.match(FILE_EXT_RE);
        if (fileMatch && fileMatch[1].length < 120) {
          next.currentFileName = fileMatch[1];
        }
        if (line.includes('ALL ') && line.includes('COMPLETED SUCCESSFULLY!')) {
          // Mark the bar complete while still waiting for the IPC response to
          // finalize the persisted run status.
          if (next.total > 0) next.current = next.total;
          else {
            next.current = 1;
            next.total = 1;
          }
        }
        progressRef.current = next;
        setProgress(next);
      }

      addLog({ level: detectLevel(line), message: line });
    },
    [addLog]
  );

  // Background listeners: collect extraction output even while the UI is minimized.
  // Keep async registration cancellation-safe: React StrictMode mounts effects,
  // cleans them up, then mounts them again in development. Without this guard,
  // a listener that resolves after cleanup survives and every line is displayed
  // twice on the next ingestion run.
  useEffect(() => {
    let disposed = false;
    let disposeProgress: (() => void) | undefined;
    let disposeError: (() => void) | undefined;

    const registerListeners = async () => {
      const progressUnlisten = await listen<string>('ingestion-progress', (event) => {
        handleProgressLine(String(event.payload));
      });
      if (disposed) progressUnlisten();
      else disposeProgress = progressUnlisten;

      const errorUnlisten = await listen<string>('ingestion-error', (event) => {
        const message = String(event.payload).trim();
        if (!message) return;
        // tqdm, Docling, and model loaders commonly write progress bars to
        // stderr. Treat the line like normal extractor output so it does not
        // appear as a false error; genuine exceptions still match "error" or
        // "fail" in detectLevel and remain errors.
        addLog({ level: detectLevel(message), message });
      });
      if (disposed) errorUnlisten();
      else disposeError = errorUnlisten;
    };

    registerListeners().catch((error) => {
      if (!disposed) console.error('Failed to register ingestion listeners:', error);
    });

    return () => {
      disposed = true;
      disposeProgress?.();
      disposeError?.();
    };
  }, [addLog, handleProgressLine]);

  const value = useMemo<IngestionContextValue>(
    () => ({
      logs,
      progress,
      isMinimized,
      isHidden,
      addLog,
      clearLogs,
      updateProgress,
      setMinimized: setIsMinimized,
      setHidden,
    }),
    [logs, progress, isMinimized, isHidden, addLog, clearLogs, updateProgress, setHidden]
  );

  const valueRef = useRef(value);
  const listenersRef = useRef(new Set<() => void>());
  const [store] = useState(() => ({
    get: () => valueRef.current,
    subscribe: (listener: () => void) => {
      listenersRef.current.add(listener);
      return () => { listenersRef.current.delete(listener); };
    },
  }));
  useLayoutEffect(() => {
    valueRef.current = value;
    listenersRef.current.forEach((listener) => listener());
  }, [value]);

  return createElement(IngestionStoreContext.Provider, { value: store },
    createElement(IngestionContext.Provider, { value }, children));
};

/** For a view that shows little of it: renders only when what `select` returns changes. */
export function useIngestionSelector<T>(select: (ingestion: IngestionContextValue) => T): T {
  const store = useContext(IngestionStoreContext);
  if (!store) {
    throw new Error('useIngestionSelector must be used within an IngestionProvider');
  }
  return useSyncExternalStore(store.subscribe, () => select(store.get()));
}

export function useIngestion(): IngestionContextValue {
  const ctx = useContext(IngestionContext);
  if (!ctx) {
    throw new Error('useIngestion must be used within an IngestionProvider');
  }
  return ctx;
}
