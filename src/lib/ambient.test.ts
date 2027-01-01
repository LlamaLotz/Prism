import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AMBIENT, registerAmbient, type AmbientClient, type AmbientHandle, type AmbientStats } from './ambient';

let now = 0;
let rafs: Map<number, FrameRequestCallback>;
let nextId = 1;
let win: EventTarget & Record<string, any>;
let doc: EventTarget & { hidden: boolean; hasFocus: () => boolean };
let media: EventTarget & { matches: boolean };
let listenerOptions: Array<[string, unknown]>;
let handles: AmbientHandle[];

beforeEach(() => {
  now = 1000;
  rafs = new Map();
  handles = [];
  listenerOptions = [];
  media = Object.assign(new EventTarget(), { matches: false });
  win = Object.assign(new EventTarget(), { matchMedia: () => media }) as typeof win;
  const add = win.addEventListener.bind(win);
  win.addEventListener = ((type: string, fn: EventListener, options?: unknown) => {
    listenerOptions.push([type, options]);
    add(type, fn, options as AddEventListenerOptions);
  }) as typeof win.addEventListener;
  doc = Object.assign(new EventTarget(), { hidden: false, hasFocus: () => true });
  vi.stubGlobal('window', win);
  vi.stubGlobal('document', doc);
  vi.stubGlobal('performance', { now: () => now });
  vi.stubGlobal('requestAnimationFrame', (fn: FrameRequestCallback) => { rafs.set(nextId, fn); return nextId++; });
  vi.stubGlobal('cancelAnimationFrame', (id: number) => { rafs.delete(id); });
  vi.useFakeTimers({ toFake: ['setTimeout', 'setInterval'] });
});

afterEach(() => {
  handles.forEach(h => h.dispose());
  expect(rafs.size).toBe(0);
  expect(vi.getTimerCount()).toBe(0);
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** Advance the clock in display frames of 60 Hz, running whatever was requested. */
function run(ms: number, hz = 60) {
  const step = 1000 / hz;
  for (let t = 0; t < ms - 1e-6; t += step) {
    now += step;
    const due = [...rafs.values()];
    rafs.clear();
    due.forEach(fn => fn(now));
  }
}

function client(over: Partial<AmbientClient> = {}) {
  const frames: Array<{ now: number; dt: number; energy: number }> = [];
  const c: AmbientClient = { frame: (t, dt, energy) => { frames.push({ now: t, dt, energy }); }, ...over };
  return { c, frames };
}

const register = (c: AmbientClient) => { const h = registerAmbient(c); handles.push(h); return h; };
const stats = () => win.__prismAmbient as AmbientStats;
const emit = (target: EventTarget, type: string) => target.dispatchEvent(new Event(type));

describe('ambient scheduler', () => {
  it('shares one animation frame between all clients', () => {
    const a = client(), b = client();
    register(a.c);
    register(b.c);
    expect(rafs.size).toBe(1);
    run(200);
    expect(rafs.size).toBe(1);
    expect(a.frames.length).toBe(b.frames.length);
  });

  it('draws decorative frames at most 30 times a second, also on a fast display', () => {
    const a = client();
    register(a.c);
    run(1000);
    expect(a.frames.length).toBeGreaterThanOrEqual(29);
    expect(a.frames.length).toBeLessThanOrEqual(31);
    a.frames.length = 0;
    run(1000, 144);
    expect(a.frames.length).toBeLessThanOrEqual(31);
    expect(a.frames.length).toBeGreaterThan(25);
  });

  it('runs at display rate while frame() returns true, with dt clamped', () => {
    let moving = true;
    const a = client({ drifts: () => false });
    const frame = a.c.frame;
    a.c.frame = (t, dt, e) => { frame(t, dt, e); return moving; };
    register(a.c);
    run(500);
    expect(a.frames.length).toBe(30);
    moving = false;
    run(100);
    expect(a.frames.length).toBe(31);
    expect(rafs.size).toBe(0);
    expect(a.frames.every(f => f.dt >= 0 && f.dt <= 0.05)).toBe(true);
  });

  it('gives a still client frames only after invalidate()', () => {
    const a = client({ drifts: () => false });
    const handle = register(a.c);
    run(1000);
    expect(a.frames.length).toBe(1);
    expect(rafs.size).toBe(0);
    handle.invalidate();
    run(100);
    expect(a.frames.length).toBe(2);
    expect(a.frames[1].dt).toBe(0.05);
  });

  it('eases to rest 20 s after the last pointer input and back on the next one', () => {
    const a = client();
    register(a.c);
    run(AMBIENT.restAfterMs - 100);
    expect(a.frames.at(-1)!.energy).toBe(1);
    run(100 + AMBIENT.easeMs / 2);
    expect(a.frames.at(-1)!.energy).toBeGreaterThan(0.3);
    expect(a.frames.at(-1)!.energy).toBeLessThan(0.7);
    run(AMBIENT.easeMs / 2 + 200);
    expect(rafs.size).toBe(0);
    expect(stats()).toMatchObject({ scheduled: false, drifting: false });
    const rested = a.frames.length;
    run(60_000);
    expect(a.frames.length).toBe(rested);

    emit(win, 'pointermove');
    run(200);
    expect(a.frames.length).toBeGreaterThan(rested);
    expect(a.frames.at(-1)!.energy).toBeLessThan(0.2);
    run(AMBIENT.easeMs);
    expect(a.frames.at(-1)!.energy).toBe(1);
  });

  it.each(['pointerdown', 'wheel', 'touchstart'])('wakes on %s', type => {
    const a = client();
    register(a.c);
    run(AMBIENT.restAfterMs + AMBIENT.easeMs + 500);
    expect(rafs.size).toBe(0);
    emit(win, type);
    expect(rafs.size).toBe(1);
  });

  it('does not wake for typing', () => {
    const a = client();
    register(a.c);
    run(AMBIENT.restAfterMs + AMBIENT.easeMs + 500);
    emit(win, 'keydown');
    emit(win, 'input');
    expect(rafs.size).toBe(0);
    expect(listenerOptions.map(([type]) => type)).not.toContain('keydown');
  });

  it('schedules nothing while the document is hidden and serves invalidate once on return', () => {
    const a = client();
    const handle = register(a.c);
    run(200);
    doc.hidden = true;
    emit(doc, 'visibilitychange');
    expect(rafs.size).toBe(0);
    const before = a.frames.length;
    handle.invalidate();
    emit(win, 'pointermove');
    run(1000);
    expect(rafs.size).toBe(0);
    expect(a.frames.length).toBe(before);
    doc.hidden = false;
    emit(doc, 'visibilitychange');
    run(16);
    expect(a.frames.length).toBe(before + 1);
  });

  it('stops decorative motion at once on window blur, still draws on invalidate, eases back on focus', () => {
    const a = client();
    const handle = register(a.c);
    run(500);
    emit(win, 'blur');
    const before = a.frames.length;
    run(1000);
    expect(a.frames.length).toBe(before);
    expect(rafs.size).toBe(0);
    emit(win, 'pointermove');
    run(100);
    expect(a.frames.length).toBe(before);
    handle.invalidate();
    run(100);
    expect(a.frames.length).toBe(before + 1);
    expect(a.frames.at(-1)!.energy).toBe(0);
    emit(win, 'focus');
    run(200);
    expect(a.frames.at(-1)!.energy).toBeGreaterThan(0);
    expect(a.frames.at(-1)!.energy).toBeLessThan(0.2);
  });

  it('keeps energy at 0 with reduced motion, including a live change', () => {
    const a = client();
    const handle = register(a.c);
    run(500);
    media.matches = true;
    emit(media, 'change');
    run(50);
    const before = a.frames.length;
    emit(win, 'pointermove');
    run(1000);
    expect(a.frames.length).toBe(before);
    expect(rafs.size).toBe(0);
    handle.invalidate();
    run(100);
    expect(a.frames.length).toBe(before + 1);
    expect(a.frames.at(-1)!.energy).toBe(0);
    media.matches = false;
    emit(media, 'change');
    run(200);
    expect(a.frames.length).toBeGreaterThan(before + 2);
  });

  it('skips invisible clients without spinning', () => {
    let shown = false;
    const a = client({ isVisible: () => shown });
    const handle = register(a.c);
    run(500);
    expect(a.frames.length).toBe(0);
    expect(rafs.size).toBe(0);
    shown = true;
    handle.invalidate();
    run(500);
    expect(a.frames.length).toBeGreaterThan(10);
  });

  it('attaches passive listeners only while a client is registered', () => {
    expect(listenerOptions).toHaveLength(0);
    const handle = register(client().c);
    for (const type of ['pointermove', 'pointerdown', 'wheel', 'touchstart']) {
      expect(listenerOptions.find(([t]) => t === type)?.[1]).toMatchObject({ passive: true });
    }
    handle.dispose();
    emit(win, 'pointermove');
    expect(rafs.size).toBe(0);
  });

  it('removes a throwing client with one warning and keeps the others running', () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const a = client();
    let calls = 0;
    register({ frame: () => { calls += 1; throw new Error('boom'); } });
    register(a.c);
    run(500);
    expect(calls).toBe(1);
    expect(warn).toHaveBeenCalledTimes(1);
    expect(a.frames.length).toBeGreaterThan(10);
    expect(stats().clients).toHaveLength(1);
    warn.mockRestore();
  });

  it('counts frames per client for tests', () => {
    const a = client(), b = client({ drifts: () => false });
    register(a.c);
    register(b.c);
    run(300);
    expect(stats().clients.map(c => c.frames)).toEqual([a.frames.length, b.frames.length]);
    expect(stats().frames).toBe(a.frames.length + b.frames.length);
    expect(stats()).toMatchObject({ drifting: true, scheduled: true });
  });
});
