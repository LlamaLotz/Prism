/**
 * One scheduler for all decorative and graph drawing: a single
 * requestAnimationFrame shared by every client, and none at all when nobody
 * needs a frame.
 */
export interface AmbientClient {
  /** Draw one frame. energy 0..1 = how much decorative motion runs now (eased). dt in seconds, clamped to 0.05.
   *  Return true when the client itself still moves (camera damping, fades) and needs the next frame at full rate. */
  frame(now: number, dt: number, energy: number): boolean | void;
  /** false when the element has no size or is hidden. Default: always visible.
   *  Call invalidate() when the element shows up again. */
  isVisible?(): boolean;
  /** false = client has no decorative motion; it only gets frames after invalidate(). */
  drifts?(): boolean;
}

export interface AmbientHandle {
  /** One frame soon, even at rest or unfocused. */
  invalidate(): void;
  dispose(): void;
}

export const AMBIENT = { driftFps: 30, restAfterMs: 20_000, easeMs: 2_500 };

interface Entry {
  client: AmbientClient;
  pending: boolean;
  moving: boolean;
  last: number | null;
  frames: number;
}

export interface AmbientStats {
  frames: number;
  drifting: boolean;
  scheduled: boolean;
  clients: Array<{ frames: number }>;
}

const INPUT_EVENTS = ['pointermove', 'pointerdown', 'wheel', 'touchstart'] as const;
const LISTEN: AddEventListenerOptions = { passive: true, capture: true };
const DEV = Boolean(import.meta.env?.DEV);

const entries = new Set<Entry>();
let raf = 0;
let lastInput = 0;
let lastTick: number | null = null;
let lastDrift = -Infinity;
/** Linear 0..1 position of the ease; clients get the smoothed value. */
let level = 0;
let focused = true;
let reducedQuery: MediaQueryList | null = null;
let stats: AmbientStats | null = null;
let totalFrames = 0;
/** Full-window screens that hide every client just now. */
let covers = 0;

const smooth = (v: number) => v * v * (3 - 2 * v);

function target(now: number): 0 | 1 {
  if (!focused || reducedQuery?.matches) return 0;
  return now - lastInput < AMBIENT.restAfterMs ? 1 : 0;
}

function remove(entry: Entry, error: unknown) {
  console.warn('A drawing client failed and was stopped.', error);
  drop(entry);
}

function visible(entry: Entry): boolean {
  try {
    return entry.client.isVisible?.() ?? true;
  } catch (error) {
    remove(entry, error);
    return false;
  }
}

function drifts(entry: Entry): boolean {
  try {
    return entry.client.drifts?.() ?? true;
  } catch (error) {
    remove(entry, error);
    return false;
  }
}

function needsFrame(now: number): boolean {
  if (document.hidden || covers) return false;
  const decorative = level > 0 || target(now) > 0;
  for (const entry of entries) {
    if (!visible(entry)) continue;
    if (entry.pending || entry.moving) return true;
    if (decorative && drifts(entry)) return true;
  }
  return false;
}

function report(now: number) {
  if (!DEV || !stats) return;
  let drifting = false;
  if (level > 0 && !document.hidden && !covers) {
    for (const entry of entries) if (visible(entry) && drifts(entry)) drifting = true;
  }
  stats.frames = totalFrames;
  stats.drifting = drifting;
  stats.scheduled = raf !== 0;
  stats.clients = [...entries].map(entry => ({ frames: entry.frames }));
}

function schedule() {
  if (raf) return;
  const now = performance.now();
  if (needsFrame(now)) raf = requestAnimationFrame(tick);
  else lastTick = null;
  report(now);
}

function cancel() {
  if (raf) cancelAnimationFrame(raf);
  raf = 0;
  lastTick = null;
}

function tick(now: number) {
  raf = 0;
  if (document.hidden || covers) { lastTick = null; return; }
  const step = lastTick === null ? 1000 / 60 : Math.min(100, Math.max(0, now - lastTick));
  lastTick = now;
  const goal = target(now);
  level = goal > level
    ? Math.min(goal, level + step / AMBIENT.easeMs)
    : Math.max(goal, level - step / AMBIENT.easeMs);
  const energy = smooth(level);
  // 1 ms slack so a 60 Hz display gives exactly every second frame.
  const driftDue = energy > 0 && now - lastDrift >= 1000 / AMBIENT.driftFps - 1;
  if (driftDue) lastDrift = now;

  for (const entry of [...entries]) {
    if (!entries.has(entry) || !visible(entry)) continue;
    const full = entry.pending || entry.moving;
    if (!full && !(driftDue && drifts(entry))) continue;
    const dt = entry.last === null ? 1 / 60 : Math.min(0.05, Math.max(0, (now - entry.last) / 1000));
    entry.last = now;
    entry.pending = false;
    entry.frames += 1;
    totalFrames += 1;
    try {
      entry.moving = entry.client.frame(now, dt, energy) === true;
    } catch (error) {
      remove(entry, error);
    }
  }
  schedule();
}

function onInput() {
  lastInput = performance.now();
  // While frames are running the timestamp is all that is needed.
  if (!raf) schedule();
}

function onBlur() {
  focused = false;
  level = 0;
  report(performance.now());
}

function onFocus() {
  focused = true;
  onInput();
}

function onVisibility() {
  if (document.hidden) {
    cancel();
    report(performance.now());
  } else schedule();
}

function onReducedMotion() {
  if (reducedQuery?.matches) level = 0;
  schedule();
}

function attach() {
  for (const type of INPUT_EVENTS) window.addEventListener(type, onInput, LISTEN);
  window.addEventListener('blur', onBlur);
  window.addEventListener('focus', onFocus);
  document.addEventListener('visibilitychange', onVisibility);
  reducedQuery = window.matchMedia?.('(prefers-reduced-motion: reduce)') ?? null;
  reducedQuery?.addEventListener('change', onReducedMotion);
  focused = document.hasFocus?.() ?? true;
  lastInput = performance.now();
  lastDrift = -Infinity;
  totalFrames = 0;
  level = target(lastInput);
  if (DEV) {
    stats = { frames: 0, drifting: false, scheduled: false, clients: [] };
    (window as unknown as { __prismAmbient?: AmbientStats }).__prismAmbient = stats;
  }
}

function detach() {
  cancel();
  for (const type of INPUT_EVENTS) window.removeEventListener(type, onInput, LISTEN);
  window.removeEventListener('blur', onBlur);
  window.removeEventListener('focus', onFocus);
  document.removeEventListener('visibilitychange', onVisibility);
  reducedQuery?.removeEventListener('change', onReducedMotion);
  reducedQuery = null;
}

function drop(entry: Entry) {
  if (!entries.delete(entry)) return;
  if (entries.size === 0) {
    detach();
    report(performance.now());
  }
}

/** Stops all drawing behind an opaque screen until the returned function is called. */
export function coverAmbient(): () => void {
  covers += 1;
  report(performance.now());
  let done = false;
  return () => {
    if (done) return;
    done = true;
    if (--covers) return;
    for (const entry of entries) entry.pending = true;
    schedule();
  };
}

export function registerAmbient(client: AmbientClient): AmbientHandle {
  if (entries.size === 0) attach();
  const entry: Entry = { client, pending: true, moving: false, last: null, frames: 0 };
  entries.add(entry);
  schedule();
  return {
    invalidate() {
      if (!entries.has(entry)) return;
      entry.pending = true;
      schedule();
    },
    dispose() {
      drop(entry);
    },
  };
}
