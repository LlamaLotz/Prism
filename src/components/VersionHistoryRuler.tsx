import React, { useEffect, useMemo, useRef, useState } from 'react';
import { X, RotateCcw, History as HistoryIcon } from './icons';
import { NoteVersionInfo, NoteVersionText } from '../types';
import { ErrorDetails } from '../utils/errors';

interface VersionHistoryRulerProps {
  noteTitle: string;
  /** Versions oldest → newest; versions[0] is the oldest original. */
  versions: NoteVersionInfo[];
  loading: boolean;
  error: ErrorDetails | null;
  restoreError: string | null;
  restoring: boolean;
  /** The note is too large for new versions to be saved. */
  tooLarge: boolean;
  currentText: string;
  /** A version's text; with `current`, also what differs from it. */
  loadVersion: (versionId: number | null, current: string | null) => Promise<NoteVersionText>;
  onRestore: (versionId: number | null) => void;
  onClose: () => void;
}

// Fixed width of each tick slot (px). With padding of `calc(50% - 20px)` on
// the track, tick `i` is dead-center at scrollLeft = i * TICK_SLOT_WIDTH.
const TICK_SLOT_WIDTH = 40;
// Preview caps — a huge version shouldn't jank the scrub.
const PREVIEW_MAX_CHARS = 50000;
const PREVIEW_MAX_ROWS = 1500;
const CONTEXT_LINES = 3;
const CACHED_VERSIONS = 20;

// The scrubbed-content preview is the heaviest subtree in the modal (up to
// 50k chars of laid-out text). Memoized so a re-render that doesn't change the
// content (e.g. the same version re-scrolled) skips rebuilding it entirely.
const VersionPreview = React.memo(function VersionPreview({ content }: { content: string }) {
  return (
    <pre className="whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-slate-300">
      {content.length > PREVIEW_MAX_CHARS
        ? content.slice(0, PREVIEW_MAX_CHARS) + '\n… (preview truncated)'
        : content}
    </pre>
  );
});

type Row = { mark: '+' | '-' | ' ' | 'gap'; text: string };

/** The changed lines of a patch, each with a few unchanged lines around it. */
const changeRows = (patch: string): Row[] => {
  const lines = patch.split('\n');
  const near = new Uint8Array(lines.length);
  lines.forEach((line, i) => {
    if (line[0] === '+' || line[0] === '-') {
      near.fill(1, Math.max(0, i - CONTEXT_LINES), i + CONTEXT_LINES + 1);
    }
  });
  const rows: Row[] = [];
  let hidden = 0;
  const closeGap = () => {
    if (hidden > 0) rows.push({ mark: 'gap', text: `${hidden} unchanged ${hidden === 1 ? 'line' : 'lines'}` });
    hidden = 0;
  };
  for (let i = 0; i < lines.length && rows.length < PREVIEW_MAX_ROWS; i++) {
    if (!near[i]) {
      hidden++;
      continue;
    }
    closeGap();
    rows.push({ mark: lines[i][0] as Row['mark'], text: lines[i].slice(1, 2000) });
  }
  closeGap();
  if (rows.length >= PREVIEW_MAX_ROWS) rows.push({ mark: 'gap', text: 'preview truncated' });
  return rows;
};

const VersionChanges = React.memo(function VersionChanges({ patch }: { patch: string }) {
  if (!patch) return <p className="text-xs text-slate-500">Same text as the current note.</p>;
  return (
    <div className="font-mono text-xs leading-relaxed text-slate-300">
      {changeRows(patch).map((row, i) =>
        row.mark === 'gap' ? (
          <div key={i} className="text-slate-500 italic pl-5">{row.text}</div>
        ) : (
          <div key={i} className="version-history-line flex" data-change={row.mark === '+' ? 'added' : row.mark === '-' ? 'removed' : undefined}>
            <span className="w-5 shrink-0 select-none font-bold">
              {row.mark === '-' ? '−' : row.mark}
              {row.mark !== ' ' && <span className="sr-only">{row.mark === '+' ? ' only in this version: ' : ' only in the current note: '}</span>}
            </span>
            <span className="whitespace-pre-wrap break-words min-w-0 version-history-line-text">{row.text || ' '}</span>
          </div>
        ),
      )}
    </div>
  );
});

// SQLite CURRENT_TIMESTAMP stores UTC as "YYYY-MM-DD HH:MM:SS"; the space
// form parses as local time in most engines, so normalize to ISO + Z (UTC).
const parseCreated = (iso: string): Date | null => {
  const d = new Date(iso.includes('T') ? iso : iso.replace(' ', 'T') + 'Z');
  return Number.isNaN(d.getTime()) ? null : d;
};

const fmtTime = (iso: string): string => {
  const d = parseCreated(iso);
  return d
    ? d.toLocaleString(undefined, {
        month: 'short',
        day: 'numeric',
        year: 'numeric',
        hour: 'numeric',
        minute: '2-digit',
      })
    : 'Unknown time';
};

const fmtSize = (bytes: number): string =>
  bytes < 1024 ? `${bytes} B` : `${Math.round(bytes / 1024)} KB`;

/**
 * iOS Timer-style horizontal version-history scrubber. A scrollable ruler of
 * tick marks sits under a fixed center pointer; scrolling (or arrow keys)
 * aligns a version under the marker, the preview below follows, and
 * "Restore version" commits the scrubbed state. Texts are fetched per version
 * and the last few are kept.
 */
export const VersionHistoryRuler: React.FC<VersionHistoryRulerProps> = ({
  noteTitle,
  versions,
  loading,
  error,
  restoreError,
  restoring,
  tooLarge,
  currentText,
  loadVersion,
  onRestore,
  onClose,
}) => {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const centeredRef = useRef(false);
  // Selection lives here, not in the Editor: scrubbing used to call
  // `setSelectedVersion` in the parent, which re-rendered the ENTIRE editor
  // tree (CodeMirror, LinkHub, preview) on every scrub step — that was the
  // scrollbar jank. The ruler is the only consumer, so it owns the state.
  // `undefined` is "nothing chosen yet": the newest version.
  const [selected, setSelected] = useState<number | null | undefined>(undefined);
  const [showChanges, setShowChanges] = useState(false);
  // Even-pixel card width: the ruler's `calc(50% - 20px)` padding and the
  // left-1/2 pointer both need an even container so 50% never lands on a
  // .5px fraction (which pushes the 1px stem/ticks onto a half-pixel grid and
  // reads as a 1px offset). The overlay wrapper is measured (it resizes with
  // the window); the card is clamped to its 768px cap, minus the overlay's
  // px-6 padding (48px), then floored to the nearest even px.
  const overlayRef = useRef<HTMLDivElement | null>(null);
  const [cardWidth, setCardWidth] = useState(800);
  useEffect(() => {
    const el = overlayRef.current;
    if (!el) return;
    const observer = new ResizeObserver((entries) => {
      const raw = entries[0].contentRect.width;
      if (raw <= 0) return;
      const target = Math.min(raw - 48, 768);
      const even = Math.max(320, Math.floor(target / 2) * 2);
      setCardWidth((w) => (w === even ? w : even));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  // Active drag state (pointer-drag scrubbing): start position + scrollLeft at
  // grab time. Any mouse button scrubs, including middle-button drags.
  const dragRef = useRef<{ startX: number; startScroll: number; active: boolean } | null>(null);
  // Set when a drag actually moved the track, so the click that follows the
  // pointer-up doesn't re-center on a tick (standard drag-vs-click guard).
  const suppressClickRef = useRef(false);

  const selIdx = useMemo(() => {
    const at = versions.findIndex((v) => v.version_id === selected);
    return at >= 0 ? at : versions.length - 1;
  }, [versions, selected]);
  const sel = versions[selIdx] ?? null;

  // The preview of the selected version. Answers for versions scrubbed past are
  // dropped, and until the next one arrives the last stays on screen.
  const cacheRef = useRef(new Map<string, { compared: string | null; result: NoteVersionText }>());
  const [preview, setPreview] = useState<{ key: string; result?: NoteVersionText; failed?: boolean } | null>(null);
  const compared = showChanges ? currentText : null;
  const previewKey = sel ? `${sel.version_id ?? 'base'}${showChanges ? ':changes' : ''}` : '';
  const loadRef = useRef(loadVersion);
  loadRef.current = loadVersion;
  useEffect(() => {
    if (!sel) return;
    const hit = cacheRef.current.get(previewKey);
    if (hit && hit.compared === compared) {
      setPreview({ key: previewKey, result: hit.result });
      return;
    }
    let stale = false;
    const timer = window.setTimeout(() => {
      loadRef.current(sel.version_id, compared).then(
        (result) => {
          if (stale) return;
          const cache = cacheRef.current;
          cache.delete(previewKey);
          cache.set(previewKey, { compared, result });
          if (cache.size > CACHED_VERSIONS) cache.delete(cache.keys().next().value!);
          setPreview({ key: previewKey, result });
        },
        () => {
          if (!stale) setPreview({ key: previewKey, failed: true });
        },
      );
    }, 60);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [previewKey, compared]);

  // Snap the track so tick `index` sits dead-center under the pointer. With
  // the fixed slot width and `calc(50% - 20px)` edge padding, the exact
  // scrollLeft is simply index * TICK_SLOT_WIDTH — no DOM measurement needed.
  const scrollToVersion = (index: number, animate = true) => {
    const el = trackRef.current;
    if (!el) return;
    el.scrollTo({
      left: Math.max(0, index * TICK_SLOT_WIDTH),
      behavior: animate ? 'smooth' : 'auto',
    });
  };

  // Center the initially selected version once the list has loaded (the
  // scroll position is user-controlled afterwards — no fighting the drag).
  useEffect(() => {
    if (!trackRef.current || versions.length === 0 || centeredRef.current) return;
    centeredRef.current = true;
    scrollToVersion(selIdx, false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [versions]);

  // Mouse-wheel scrubbing: a plain vertical wheel does nothing on a
  // horizontal overflow strip, so map wheel deltas onto the track's
  // scrollLeft. Each standard mouse notch moves exactly ONE tick: deltas are
  // accumulated in a ref and a full step (~one notch, whether the OS reports
  // it in pixels or lines) advances the track by TICK_SLOT_WIDTH — so the ruler
  // never free-runs from a fast wheel or a high-resolution trackpad.
  // Native listener with passive:false so preventDefault reliably stops the
  // page from scrolling instead. The track is conditionally rendered (only
  // once versions load), so attach per-versions-load — a mount-time attach
  // would find no element and never fire.
  const wheelAccRef = useRef(0);
  const WHEEL_STEP = 100; // ~one standard mouse wheel notch (px-equivalent)
  useEffect(() => {
    const el = trackRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      // Normalize deltaMode: 0 = pixels, 1 = lines (~33px each), 2 = pages.
      const d =
        e.deltaMode === 1 ? e.deltaY * 33 + e.deltaX * 33 : e.deltaMode === 2 ? e.deltaY * 200 : e.deltaY + e.deltaX;
      wheelAccRef.current += d;
      const steps = Math.trunc(wheelAccRef.current / WHEEL_STEP);
      if (steps !== 0) {
        wheelAccRef.current -= steps * WHEEL_STEP;
        el.scrollLeft += steps * TICK_SLOT_WIDTH;
      }
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [versions]);

  // Scrub: the slot under the center pointer is exactly
  // round(scrollLeft / TICK_SLOT_WIDTH). Scroll events fire many times per
  // frame (smooth scrolling, trackpads), so buffer the latest slot and report
  // it at most once per animation frame — a scrub previously triggered a full
  // modal re-render (diff + preview) for EVERY intermediate scroll event.
  const scrubPendingRef = useRef<number | null>(null);
  const scrubRafRef = useRef<number | null>(null);
  const handleTrackScroll = () => {
    const el = trackRef.current;
    if (!el || versions.length === 0) return;
    const activeIndex = Math.round(el.scrollLeft / TICK_SLOT_WIDTH);
    const bounded = Math.max(0, Math.min(versions.length - 1, activeIndex));
    scrubPendingRef.current = bounded;
    if (scrubRafRef.current !== null) return;
    scrubRafRef.current = requestAnimationFrame(() => {
      scrubRafRef.current = null;
      const idx = scrubPendingRef.current;
      scrubPendingRef.current = null;
      if (idx === null) return;
      const v = versions[idx];
      // Setting the same id again bails out in React.
      if (v) setSelected(v.version_id);
    });
  };
  // Cancel any pending scrub on unmount (modal close mid-scrub).
  useEffect(() => {
    return () => {
      if (scrubRafRef.current !== null) cancelAnimationFrame(scrubRafRef.current);
    };
  }, []);

  const centerOn = (idx: number) => {
    if (suppressClickRef.current) {
      // A drag just ended on this tick — don't treat the release as a click.
      suppressClickRef.current = false;
      return;
    }
    scrollToVersion(idx, true);
    // The smooth scroll fires scroll events (handleTrackScroll), but a click
    // on the tick already under the marker wouldn't move — report it
    // explicitly.
    handleTrackScroll();
  };

  // Pointer-drag scrubbing: grab anywhere on the track (left or middle mouse
  // button) and drag horizontally — the track follows the pointer. Pointer
  // capture keeps the drag alive even when the cursor leaves the track.
  const handlePointerDown = (e: React.PointerEvent) => {
    const el = trackRef.current;
    if (!el) return;
    // Middle button: stop the browser's autoscroll behavior and drag instead.
    if (e.button === 1) e.preventDefault();
    dragRef.current = { startX: e.clientX, startScroll: el.scrollLeft, active: true };
    suppressClickRef.current = false;
    // Disable mandatory snapping while dragging — otherwise the browser
    // re-snaps to the nearest slot after every pointermove and the track
    // fights the drag. Restored on pointer-up.
    el.style.scrollSnapType = 'none';
    try {
      el.setPointerCapture(e.pointerId);
    } catch {
      // Pointer capture unsupported — drag still works while the cursor stays
      // over the track.
    }
  };

  const handlePointerMove = (e: React.PointerEvent) => {
    const d = dragRef.current;
    const el = trackRef.current;
    if (!d?.active || !el) return;
    const dx = e.clientX - d.startX;
    if (Math.abs(dx) > 3) suppressClickRef.current = true;
    el.scrollLeft = d.startScroll - dx;
  };

  const handlePointerEnd = () => {
    dragRef.current = null;
    // Re-enable snapping so the track settles dead-center on the slot under
    // the pointer (also lets the initial centering scroll snap cleanly).
    if (trackRef.current) trackRef.current.style.scrollSnapType = 'x mandatory';
  };

  const handleKey = (e: React.KeyboardEvent) => {
    const el = trackRef.current;
    if (!el) return;
    if (e.key === 'ArrowLeft') {
      e.preventDefault();
      el.scrollBy({ left: -TICK_SLOT_WIDTH, behavior: 'smooth' });
    } else if (e.key === 'ArrowRight') {
      e.preventDefault();
      el.scrollBy({ left: TICK_SLOT_WIDTH, behavior: 'smooth' });
    }
  };

  // Major ticks: the current selection, the original + newest versions, every
  // 5th version, and any version that starts a new day.
  const dayStarts = useMemo(() => {
    const days = versions.map((v) => parseCreated(v.created_at)?.toDateString());
    return days.map((day, i) => i % 5 === 0 || i === days.length - 1 || day !== days[i - 1]);
  }, [versions]);

  const isBase = !!sel && sel.version_id === null;
  const shown = preview?.result;

  return (
    <div ref={overlayRef} className="absolute inset-0 z-30 flex items-center justify-center px-6 pointer-events-none version-history-scrim">
      <div
        className="pointer-events-auto w-full max-w-3xl version-history-modal rounded-2xl p-4 shadow-2xl select-none version-history-card"
        style={{ width: cardWidth }}
      >
        {/* Header */}
        <div className="flex items-center justify-between mb-3">
          <div className="flex items-center gap-2 min-w-0">
            <div className="p-1 bg-brand-500/10 border border-brand-500/20 rounded-md text-brand-400 shrink-0">
              <HistoryIcon className="w-4 h-4" />
            </div>
            <h3 className="text-sm font-semibold text-slate-100 truncate">Time Machine — {noteTitle}</h3>
          </div>
          <button
            onClick={onClose}
            title="Close (Esc)"
            className="p-1 text-slate-500 hover:text-red-400 hover:bg-slate-800 rounded-md transition-colors shrink-0"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {loading ? (
          <div className="py-10 text-center text-xs text-slate-500">Loading versions…</div>
        ) : error ? (
          <div className="py-10 text-center text-xs text-red-400" role="alert">
            <div className="font-semibold">Could not load version history.</div>
            <div className="mt-1">{error.human}</div>
            <details className="mt-2 text-left text-slate-500 max-w-lg mx-auto">
              <summary className="cursor-pointer text-center">Raw error</summary>
              <pre className="mt-1 max-h-28 overflow-auto whitespace-pre-wrap break-words font-mono">{error.raw}</pre>
            </details>
          </div>
        ) : versions.length === 0 ? (
          <div className="py-10 text-center text-xs text-slate-500 px-6">
            {tooLarge
              ? 'This note is larger than 512 KB, so no versions of it are saved.'
              : 'No saved versions yet. A version is saved when you press Ctrl/Cmd+S, switch to another note or pause while editing. The oldest text is always kept.'}
          </div>
        ) : (
          <>
            {tooLarge && (
              <p role="status" className="mb-2 text-xs text-amber-400">
                This note is larger than 512 KB, so no new versions of it are saved and older ones cannot be restored.
              </p>
            )}
            {/* Ruler track + fixed center pointer */}
            <div className="relative">
              {/* 1px crisp pointer: centered with flexbox (inset-x-0 + justify)
                  instead of left-1/2 + translate-x-1/2, so no .5px transform
                  offset lands on the 1px stem/ticks. shapeRendering crispEdges
                  keeps the triangle + stem on hard pixel boundaries. */}
              <div className="absolute top-0 inset-x-0 flex justify-center z-30 pointer-events-none">
                <svg
                  width="11"
                  height="16"
                  viewBox="0 0 11 16"
                  fill="none"
                  className="block drop-shadow-[0_0_6px_rgba(90,122,205,0.8)]"
                  shapeRendering="crispEdges"
                >
                  <polygon points="0,0 11,0 5.5,6" fill="#F97316" />
                  <line x1="5.5" y1="6" x2="5.5" y2="16" stroke="#F97316" strokeWidth="1" />
                </svg>
              </div>
              <div
                ref={trackRef}
                onScroll={handleTrackScroll}
                onKeyDown={handleKey}
                onPointerDown={handlePointerDown}
                onPointerMove={handlePointerMove}
                onPointerUp={handlePointerEnd}
                onPointerCancel={handlePointerEnd}
                tabIndex={0}
                title="Drag, wheel, or middle-mouse to scrub versions (← / → to step)"
                // calc(50% - TICK_SLOT_WIDTH/2) edge padding: tick `i` is
                // dead-center at scrollLeft = i * TICK_SLOT_WIDTH (iOS timer
                // style) — the first and last ticks align exactly too.
                // Native mandatory snapping (aligned center, scroll-padding
                // matching the edge padding) settles the track exactly on a
                // slot after wheel/drag/scroll so ticks never drift off the
                // center pointer.
                style={{
                  scrollSnapType: 'x mandatory',
                  scrollPaddingInline: `calc(50% - ${TICK_SLOT_WIDTH / 2}px)`,
                  paddingLeft: `calc(50% - ${TICK_SLOT_WIDTH / 2}px)`,
                  paddingRight: `calc(50% - ${TICK_SLOT_WIDTH / 2}px)`,
                }}
                className="no-scrollbar overflow-x-auto cursor-grab active:cursor-grabbing touch-pan-y outline-none h-14 flex items-end timeline-track select-none"
              >
                {versions.map((v, i) => {
                  const selected = i === selIdx;
                  const major = dayStarts[i];
                  return (
                    <button
                      key={v.version_id ?? 'base'}
                      onClick={() => centerOn(i)}
                      title={fmtTime(v.created_at)}
                      className="shrink-0 flex items-end justify-center h-full outline-none border-none"
                      style={{
                        width: TICK_SLOT_WIDTH,
                        background: 'transparent',
                        borderRadius: 0,
                        scrollSnapAlign: 'center',
                        scrollSnapStop: 'always',
                      }}
                    >
                      {/* Wider 3px tick line centered in the 40px slot, in the
                          same column as the 1px SVG needle above (the needle
                          drops into the tick's center pixel) */}
                      <div
                        className={`transition-all duration-150 ${
                          selected
                            ? 'w-[2px] h-8 version-history-tick-selected'
                            : major
                              ? 'w-[2px] h-5 version-history-tick-major'
                              : 'w-[1.5px] h-3 version-history-tick-minor'
                        }`}
                      />
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Restore + info row */}
            <div className="flex flex-wrap items-center justify-between gap-3 mt-3">
              <button
                onClick={() => sel && onRestore(sel.version_id)}
                disabled={!sel || restoring || tooLarge}
                title="The current text is saved to version history first"
                className="flex items-center gap-1.5 bg-brand-500 hover:bg-brand-600 text-white text-xs font-semibold px-4 py-2 rounded-xl transition-colors disabled:opacity-40 disabled:hover:bg-brand-500 shrink-0"
              >
                <RotateCcw className="w-3.5 h-3.5" filled />
                {restoring ? 'Restoring…' : 'Restore version'}
              </button>
              <div className="flex flex-wrap items-center gap-2 min-w-0 justify-end">
                <span className="text-xs text-slate-500 shrink-0" data-testid="version-position">
                  {isBase ? 'Original' : `Version ${selIdx + 1} of ${versions.length}`}
                  {sel ? ` · ${fmtSize(sel.size)}` : ''}
                </span>
                {sel && !isBase && (
                  <span
                    title="Lines added and removed since the version before"
                    className="text-xs font-bold px-1.5 py-0.5 rounded bg-slate-800/80 text-slate-300 tabular-nums shrink-0"
                    data-testid="version-counts"
                  >
                    <span className="text-emerald-400">+{sel.added}</span> / <span className="text-red-400">−{sel.removed}</span>
                  </span>
                )}
                <div className="text-lg font-bold text-[var(--color-text-hi)] font-mono truncate">
                  {sel ? fmtTime(sel.created_at) : '—'}
                </div>
              </div>
            </div>

            {restoreError && (
              <p role="alert" className="mt-2 text-xs text-red-400">{restoreError}</p>
            )}

            <div className="flex flex-wrap items-center gap-2 mt-3" role="group" aria-label="Preview">
              {([[false, 'Text'], [true, 'Compare with current']] as const).map(([changes, label]) => (
                <button
                  key={label}
                  type="button"
                  aria-pressed={showChanges === changes}
                  onClick={() => setShowChanges(changes)}
                  className={`text-xs px-2.5 py-1 rounded-lg border transition-colors ${
                    showChanges === changes
                      ? 'border-brand-500/60 bg-brand-500/15 text-[var(--color-text-hi)] font-semibold'
                      : 'border-transparent text-slate-500 hover:text-slate-300'
                  }`}
                >
                  {label}
                </button>
              ))}
              {showChanges && (
                <span className="text-xs text-slate-500">+ only in this version, − only in the current note</span>
              )}
            </div>

            {/* Live scrubbed-content preview */}
            <div
              className="mt-2 h-44 overflow-y-auto rounded-lg version-history-preview px-3 py-2"
              data-testid="version-preview"
              aria-busy={preview?.key !== previewKey}
            >
              {preview?.failed && preview.key === previewKey ? (
                <p className="text-xs text-red-400">Could not load this version.</p>
              ) : !shown ? (
                <p className="text-xs text-slate-500">Loading version…</p>
              ) : shown.changes !== null ? (
                <VersionChanges patch={shown.changes} />
              ) : (
                <VersionPreview content={shown.content} />
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
};
