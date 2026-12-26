import { useEffect, useMemo, useRef, useState } from 'react';
import { Check, Copy, Loader2, TerminalSquare, Trash2 } from './icons';
import { useIngestion, type IngestionProgress, type LogEntry } from '../services/ingestionStore';
import { tauriAPI, type AppSettings, type CustomFontEntry } from '../types';
import { applyAccentColor } from '../utils/accentColor';
import {
  applyTypographySettings,
  listCustomFonts,
  loadCustomFontsIntoDocument,
} from '../services/fonts';
import './ui/notebook-tokens.css';
import './ingestion-log-window.css';

type FilterLevel = 'all' | LogEntry['level'];

const FILTERS: { value: FilterLevel; label: string }[] = [
  { value: 'all', label: 'All' },
  { value: 'info', label: 'Info' },
  { value: 'success', label: 'Success' },
  { value: 'warn', label: 'Warn' },
  { value: 'error', label: 'Error' },
];

const LEVEL_STYLES: Record<LogEntry['level'], { dot: string; label: string }> = {
  info: { dot: 'bg-sky-400', label: 'text-sky-400' },
  success: { dot: 'bg-emerald-400', label: 'text-emerald-400' },
  warn: { dot: 'bg-amber-400', label: 'text-amber-400' },
  error: { dot: 'bg-rose-400', label: 'text-rose-400' },
};

const STATUS_META: Record<IngestionProgress['status'], { label: string; dot: string }> = {
  idle: { label: 'Idle', dot: 'bg-slate-500' },
  ingesting: { label: 'Ingesting', dot: 'bg-brand-400 animate-pulse' },
  paused: { label: 'Paused', dot: 'bg-amber-400' },
  completed: { label: 'Completed', dot: 'bg-emerald-400' },
  error: { label: 'Error', dot: 'bg-rose-400' },
};

const APPEARANCE_CACHE_KEY = 'prism_appearance_cache';
const LEGACY_SETTINGS_KEY = 'prism_app_settings';

type AppearanceLike = Partial<AppSettings['appearance']>;

/** Applies the saved theme, mode, dark variant, accent and typography to this window. */
export function applyWindowAppearance(
  appearance: AppearanceLike | null | undefined,
  customFonts: CustomFontEntry[] = [],
): void {
  if (typeof document === 'undefined' || !appearance) return;
  const root = document.documentElement;
  const style = appearance.themeStyle === 'gloss' ? 'gloss' : 'industrial';
  const mode = appearance.themeMode === 'light' ? 'light' : 'dark';
  root.classList.remove('theme-industrial', 'theme-gloss', 'mode-dark', 'mode-light', 'dark-pure-black');
  root.classList.add(`theme-${style}`, `mode-${mode}`);
  if (mode === 'dark' && appearance.darkVariant === 'pure-black') root.classList.add('dark-pure-black');
  root.dataset.glossEffects = appearance.glossEffects ?? 'balanced';
  if (style === 'gloss' && (appearance.glossEffects ?? 'balanced') !== 'full') {
    root.setAttribute('data-glisse-refraction', 'off');
  } else {
    root.removeAttribute('data-glisse-refraction');
  }
  if (typeof appearance.accentColor === 'string' && appearance.accentColor.trim()) {
    try {
      applyAccentColor(appearance.accentColor, {
        hoverGlow: appearance.hoverGlowColor || appearance.accentColor,
      });
    } catch {
      // Invalid saved accent — keep the CSS defaults.
    }
  }
  // Match the main window's UI/editor/mono font stacks (bundled or custom).
  applyTypographySettings(appearance, customFonts);
}

function readCachedAppearance(): AppearanceLike | null {
  try {
    const raw = localStorage.getItem(APPEARANCE_CACHE_KEY);
    if (raw) return JSON.parse(raw) as AppearanceLike;
  } catch {
    // Fall through to legacy settings.
  }
  try {
    const raw = localStorage.getItem(LEGACY_SETTINGS_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { appearance?: AppearanceLike };
    return parsed?.appearance ?? null;
  } catch {
    return null;
  }
}

/**
 * Detached native OS Ingestion Log window (`?window=ingestion-log`).
 * Renders a full-viewport log viewer mirroring the main window's log stream
 * and progress snapshot via BroadcastChannel + localStorage.
 */
export function IngestionLogWindow() {
  const { logs, progress, clearLogs } = useIngestion();
  const [filter, setFilter] = useState<FilterLevel>('all');
  const [copied, setCopied] = useState(false);
  const listRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);

  // Theme/accent/typography: cached appearance first (no flash), then imported
  // custom fonts, then the saved runtime config when running inside real Tauri.
  const appearanceRef = useRef<AppearanceLike | null>(readCachedAppearance());
  const customFontsRef = useRef<CustomFontEntry[]>([]);
  useEffect(() => {
    let alive = true;
    const applyCached = () => {
      appearanceRef.current = readCachedAppearance();
      applyWindowAppearance(appearanceRef.current, customFontsRef.current);
    };
    applyCached();
    const onStorage = (event: StorageEvent) => {
      if (event.key === APPEARANCE_CACHE_KEY || event.key === LEGACY_SETTINGS_KEY) {
        applyCached();
      }
    };
    window.addEventListener('storage', onStorage);
    // Custom fonts are loaded from the desktop font store so imported faces
    // render exactly like the main window once the CSS stacks are applied.
    void listCustomFonts()
      .then(async fonts => {
        if (!alive || !fonts.length) return;
        customFontsRef.current = fonts;
        await loadCustomFontsIntoDocument(fonts);
        if (!alive) return;
        applyWindowAppearance(appearanceRef.current, customFontsRef.current);
      })
      .catch(() => {});
    if ('__TAURI_INTERNALS__' in window && !('__PRISM_WEB_HARNESS__' in window)) {
      tauriAPI
        .getRuntimeConfig()
        .then(config => {
          if (alive && config?.appearance) {
            appearanceRef.current = config.appearance;
            applyWindowAppearance(config.appearance, customFontsRef.current);
          }
        })
        .catch(() => {});
    }
    return () => {
      alive = false;
      window.removeEventListener('storage', onStorage);
    };
  }, []);

  const filteredLogs = useMemo(
    () => (filter === 'all' ? logs : logs.filter(entry => entry.level === filter)),
    [logs, filter],
  );

  useEffect(() => {
    if (stickToBottomRef.current && listRef.current) {
      listRef.current.scrollTop = listRef.current.scrollHeight;
    }
  }, [filteredLogs]);

  const handleScroll = () => {
    const el = listRef.current;
    if (!el) return;
    stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
  };

  const handleCopyLogs = async () => {
    const text = filteredLogs
      .map(entry => `[${entry.timestamp}] [${entry.level.toUpperCase()}] ${entry.message}`)
      .join('\n');
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch (error) {
      console.error('Failed to copy logs:', error);
    }
  };

  const statusMeta = STATUS_META[progress.status];
  const percent =
    progress.total > 0
      ? Math.min(100, Math.round((progress.current / progress.total) * 100))
      : progress.status === 'ingesting'
        ? null
        : 0;
  const barColor =
    progress.status === 'completed'
      ? 'bg-emerald-400'
      : progress.status === 'error'
        ? 'bg-rose-400'
        : progress.status === 'ingesting'
          ? 'bg-brand-400'
          : 'bg-slate-500';

  return (
    <main
      className="ingestion-log-window"
      data-region="ingestion-log-window"
      aria-label="Ingestion log window"
    >
      <header className="ingestion-log-window__header">
        <div className="ingestion-log-window__title">
          <span className="ingestion-log-window__emblem" aria-hidden="true">
            <TerminalSquare size={18} />
          </span>
          <h1>
            <TerminalSquare size={16} aria-hidden="true" />
            <span>Ingestion log</span>
          </h1>
          <span className="ingestion-log-window__status">
            <span className={`w-2 h-2 rounded-full shrink-0 ${statusMeta.dot}`} aria-hidden="true" />
            {statusMeta.label}
          </span>
        </div>
        <div className="ingestion-log-window__actions">
          <button
            type="button"
            className="ingestion-log-window__button"
            onClick={() => void handleCopyLogs()}
            title={copied ? 'Copied' : 'Copy logs'}
          >
            {copied ? (
              <Check size={14} aria-hidden="true" filled />
            ) : (
              <Copy size={14} aria-hidden="true" />
            )}
            <span>{copied ? 'Copied' : 'Copy'}</span>
          </button>
          <button
            type="button"
            className="ingestion-log-window__button"
            onClick={clearLogs}
            title="Clear logs"
          >
            <Trash2 size={14} aria-hidden="true" />
            <span>Clear</span>
          </button>
        </div>
      </header>

      <div className="ingestion-log-window__filters" role="group" aria-label="Filter log entries">
        {FILTERS.map(entry => (
          <button
            key={entry.value}
            type="button"
            aria-pressed={filter === entry.value}
            onClick={() => setFilter(entry.value)}
          >
            {entry.label}
          </button>
        ))}
        <span className="ingestion-log-window__count">
          {filteredLogs.length} / {logs.length} entries
        </span>
      </div>

      <div
        ref={listRef}
        className="ingestion-log-window__list"
        role="log"
        aria-live="polite"
        aria-label="Log entries"
        onScroll={handleScroll}
      >
        {filteredLogs.length === 0 ? (
          <p className="ingestion-log-window__empty">No matching log entries.</p>
        ) : (
          filteredLogs.map(entry => (
            <div key={entry.id} className="ingestion-log-window__entry" data-level={entry.level}>
              <span
                className={`ingestion-log-window__dot ${LEVEL_STYLES[entry.level].dot}`}
                aria-hidden="true"
              />
              <span className="ingestion-log-window__time">{entry.timestamp}</span>
              <span className={`ingestion-log-window__level ${LEVEL_STYLES[entry.level].label}`}>
                {entry.level.toUpperCase()}
              </span>
              <span className="ingestion-log-window__message">{entry.message}</span>
            </div>
          ))
        )}
      </div>

      <footer className="ingestion-log-window__footer">
        <div className="ingestion-log-window__progress-head">
          <span>
            {progress.status === 'ingesting' ? (
              <Loader2 size={13} className="animate-spin text-brand-400" aria-hidden="true" />
            ) : (
              <span className={`w-2 h-2 rounded-full ${statusMeta.dot}`} aria-hidden="true" />
            )}
            {statusMeta.label}
            {progress.currentFileName ? ` · ${progress.currentFileName}` : ''}
          </span>
          {progress.total > 0 && (
            <span className="ingestion-log-window__ratio">
              {progress.current} / {progress.total}
            </span>
          )}
        </div>
        <div
          className="ingestion-log-window__progress"
          role="progressbar"
          aria-label="Ingestion progress"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? undefined}
        >
          <span className={barColor} style={{ width: `${percent ?? 0}%` }} />
        </div>
      </footer>
    </main>
  );
}
