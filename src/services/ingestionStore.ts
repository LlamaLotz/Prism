import { createContext, createElement, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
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

// ---- Cross-window mirror ---------------------------------------------------
// The detached native OS ingestion log window runs in its own webview, so it
// shares neither React state nor Tauri events with the main window. Mirror the
// log stream + progress snapshot through BroadcastChannel (live) and
// localStorage (instant hydration on window open).
export const INGESTION_LOG_CHANNEL = 'prism-ingestion-logs';
export const INGESTION_LOG_SNAPSHOT_KEY = 'prism_ingestion_log_snapshot_v1';

export interface IngestionLogSnapshot {
  logs: LogEntry[];
  progress: IngestionProgress;
  updatedAt: number;
}

type IngestionLogPayload =
  | { type: 'log'; entry: LogEntry }
  | { type: 'progress'; progress: IngestionProgress }
  | { type: 'clear' }
  | { type: 'snapshot'; snapshot: IngestionLogSnapshot }
  | { type: 'sync-request' };

type IngestionLogMessage = IngestionLogPayload & { source: string };

export const EMPTY_INGESTION_PROGRESS: IngestionProgress = {
  current: 0,
  total: 0,
  currentFileName: '',
  status: 'idle',
};

const VALID_LEVELS: LogEntry['level'][] = ['info', 'success', 'warn', 'error'];
const VALID_STATUSES: IngestionProgress['status'][] = ['idle', 'ingesting', 'paused', 'completed', 'error'];

function readLogSnapshot(): IngestionLogSnapshot | null {
  try {
    const raw = localStorage.getItem(INGESTION_LOG_SNAPSHOT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<IngestionLogSnapshot> | null;
    if (!parsed || typeof parsed !== 'object') return null;
    const logs = Array.isArray(parsed.logs)
      ? parsed.logs.filter(
          (entry): entry is LogEntry =>
            !!entry &&
            typeof entry === 'object' &&
            typeof entry.id === 'string' &&
            typeof entry.timestamp === 'string' &&
            typeof entry.message === 'string' &&
            VALID_LEVELS.includes(entry.level as LogEntry['level']),
        )
      : [];
    const rawProgress = parsed.progress as Partial<IngestionProgress> | undefined;
    const progress: IngestionProgress = {
      current: typeof rawProgress?.current === 'number' ? rawProgress.current : 0,
      total: typeof rawProgress?.total === 'number' ? rawProgress.total : 0,
      currentFileName: typeof rawProgress?.currentFileName === 'string' ? rawProgress.currentFileName : '',
      status: VALID_STATUSES.includes(rawProgress?.status as IngestionProgress['status'])
        ? (rawProgress?.status as IngestionProgress['status'])
        : 'idle',
    };
    return {
      logs,
      progress,
      updatedAt: typeof parsed.updatedAt === 'number' ? parsed.updatedAt : 0,
    };
  } catch {
    return null;
  }
}

function writeLogSnapshot(snapshot: IngestionLogSnapshot): void {
  try {
    localStorage.setItem(INGESTION_LOG_SNAPSHOT_KEY, JSON.stringify(snapshot));
  } catch {
    // Storage unavailable — live BroadcastChannel messages still synchronize.
  }
}

export const IngestionProvider: React.FC<{ children: ReactNode; follower?: boolean }> = ({
  children,
  follower = false,
}) => {
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [progress, setProgress] = useState<IngestionProgress>(EMPTY_INGESTION_PROGRESS);
  const [isMinimized, setIsMinimized] = useState(true);
  // Completely hidden (closed) — distinct from minimized, which still shows
  // the compact floating status badge. Toggled by the sidebar "Logs" button.
  const [isHidden, setIsHidden] = useState(true);
  // Keep the latest progress/visibility readable from stable callbacks without
  // stale closures; addLog uses these to distinguish an active ingestion from
  // background startup probes.
  const progressRef = useRef(progress);
  progressRef.current = progress;
  const logsRef = useRef<LogEntry[]>(logs);
  logsRef.current = logs;
  const snapshotTimeRef = useRef(0);
  const sourceIdRef = useRef(
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `ingestion-${Math.random().toString(36).slice(2)}`,
  );
  const channelRef = useRef<BroadcastChannel | null>(null);
  const hiddenRef = useRef(isHidden);
  hiddenRef.current = isHidden;
  // Set when the user explicitly closes the panel during a run so streaming
  // log lines do not immediately pop it back open.
  const dismissedRef = useRef(false);

  const publishSnapshot = useCallback((nextLogs: LogEntry[], nextProgress: IngestionProgress) => {
    const snapshot: IngestionLogSnapshot = {
      logs: nextLogs,
      progress: nextProgress,
      updatedAt: Date.now(),
    };
    snapshotTimeRef.current = snapshot.updatedAt;
    writeLogSnapshot(snapshot);
  }, []);

  const postMessage = useCallback((message: IngestionLogPayload) => {
    const channel = channelRef.current;
    if (!channel) return;
    try {
      channel.postMessage({ ...message, source: sourceIdRef.current } as IngestionLogMessage);
    } catch {
      // Channel closed or payload unavailable — localStorage snapshot remains.
    }
  }, []);

  const applySnapshot = useCallback((snapshot: IngestionLogSnapshot) => {
    logsRef.current = [...snapshot.logs];
    progressRef.current = { ...snapshot.progress };
    snapshotTimeRef.current = snapshot.updatedAt;
    setLogs([...snapshot.logs]);
    setProgress({ ...snapshot.progress });
  }, []);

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
    const nextLogs = [...logsRef.current, full];
    logsRef.current = nextLogs;
    setLogs(nextLogs);
    publishSnapshot(nextLogs, progressRef.current);
    postMessage({ type: 'log', entry: full });
    // Persist warnings/errors to disk for troubleshooting (~/.prism/ingestion.log)
    if (entry.level === 'error' || entry.level === 'warn') {
      tauriAPI.appendIngestionLog(entry.level, entry.message).catch(() => {});
    }
  }, [publishSnapshot, postMessage]);

  const clearLogs = useCallback(() => {
    dismissedRef.current = false;
    const nextProgress: IngestionProgress = { ...EMPTY_INGESTION_PROGRESS };
    progressRef.current = nextProgress;
    logsRef.current = [];
    setLogs([]);
    setProgress(nextProgress);
    publishSnapshot([], nextProgress);
    postMessage({ type: 'clear' });
  }, [publishSnapshot, postMessage]);

  const updateProgress = useCallback((patch: Partial<IngestionProgress>) => {
    const previous = progressRef.current;
    const next = { ...previous, ...patch };
    progressRef.current = next;
    if (previous.status !== 'ingesting' && next.status === 'ingesting') {
      dismissedRef.current = false;
    }
    setProgress(next);
    publishSnapshot(logsRef.current, next);
    postMessage({ type: 'progress', progress: next });
  }, [publishSnapshot, postMessage]);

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

      const next: IngestionProgress = { ...progressRef.current, status: 'ingesting' };
      const ratio = line.match(PROGRESS_RE);
      if (ratio) {
        next.current = parseInt(ratio[1], 10);
        next.total = parseInt(ratio[2], 10);
      }
      const fileMatch = line.match(FILE_EXT_RE);
      if (fileMatch && fileMatch[1].length < 120) {
        next.currentFileName = fileMatch[1];
      }
      progressRef.current = next;
      setProgress(next);
      publishSnapshot(logsRef.current, next);
      postMessage({ type: 'progress', progress: next });

      addLog({ level: detectLevel(line), message: line });
    },
    [addLog, postMessage, publishSnapshot]
  );

  // Cross-window log mirror: hydrate the stored snapshot immediately so a
  // freshly opened OS log window shows existing lines, then follow live
  // BroadcastChannel updates from whichever window is ingesting.
  useEffect(() => {
    const stored = readLogSnapshot();
    if (stored && stored.updatedAt >= snapshotTimeRef.current) {
      applySnapshot(stored);
    }
    let channel: BroadcastChannel | null = null;
    try {
      if (typeof BroadcastChannel !== 'undefined') {
        channel = new BroadcastChannel(INGESTION_LOG_CHANNEL);
        channelRef.current = channel;
        channel.onmessage = (event: MessageEvent<IngestionLogMessage>) => {
          const message = event.data;
          if (!message || message.source === sourceIdRef.current) return;
          if (message.type === 'log') {
            const entry = message.entry;
            if (!entry?.id || logsRef.current.some(row => row.id === entry.id)) return;
            const nextLogs = [...logsRef.current, entry];
            logsRef.current = nextLogs;
            setLogs(nextLogs);
            return;
          }
          if (message.type === 'progress') {
            if (!message.progress) return;
            progressRef.current = { ...message.progress };
            setProgress({ ...message.progress });
            return;
          }
          if (message.type === 'clear') {
            const nextProgress = { ...EMPTY_INGESTION_PROGRESS };
            logsRef.current = [];
            progressRef.current = nextProgress;
            setLogs([]);
            setProgress(nextProgress);
            return;
          }
          if (message.type === 'snapshot') {
            if (message.snapshot && message.snapshot.updatedAt >= snapshotTimeRef.current) {
              applySnapshot(message.snapshot);
            }
            return;
          }
          if (message.type === 'sync-request') {
            const snapshot: IngestionLogSnapshot = {
              logs: [...logsRef.current],
              progress: { ...progressRef.current },
              updatedAt: snapshotTimeRef.current || Date.now(),
            };
            try {
              channel?.postMessage({
                type: 'snapshot',
                source: sourceIdRef.current,
                snapshot,
              } satisfies IngestionLogMessage);
            } catch {
              // Ignore closed channel.
            }
          }
        };
        channel.postMessage({ type: 'sync-request', source: sourceIdRef.current } satisfies IngestionLogMessage);
      }
    } catch {
      channelRef.current = null;
    }
    return () => {
      if (channelRef.current === channel) channelRef.current = null;
      try {
        channel?.close();
      } catch {
        // Already closed.
      }
    };
  }, [applySnapshot]);

  // Background listeners: collect extraction output even while the UI is minimized.
  // Keep async registration cancellation-safe: React StrictMode mounts effects,
  // cleans them up, then mounts them again in development. Without this guard,
  // a listener that resolves after cleanup survives and every line is displayed
  // twice on the next ingestion run.
  useEffect(() => {
    // A follower window (the detached OS log window) mirrors the primary
    // window through BroadcastChannel/localStorage only. Tauri broadcasts
    // app.emit() to every window, so also listening to the native events here
    // would duplicate every log line 2x (with different ids) and write every
    // warning/error twice to ~/.prism/ingestion.log.
    if (follower) return undefined;
    // Browser previews outside Tauri have no native event bridge;
    // BroadcastChannel + localStorage still mirror logs.
    if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return undefined;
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
  }, [addLog, handleProgressLine, follower]);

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

  return createElement(IngestionContext.Provider, { value }, children);
};

export function useIngestion(): IngestionContextValue {
  const ctx = useContext(IngestionContext);
  if (!ctx) {
    throw new Error('useIngestion must be used within an IngestionProvider');
  }
  return ctx;
}
