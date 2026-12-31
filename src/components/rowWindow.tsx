import React, { useEffect, useRef, useState, useSyncExternalStore, type DependencyList } from 'react';

/*
 * The range of rows a virtualised tree has on screen. It is held outside React
 * state, so a scroll renders only what subscribes to it (the rows) and only
 * when the range moves to other rows.
 */

/** Row indices to render. `end` may lie past the last row. */
export interface RowRange {
  start: number;
  end: number;
}

export interface RowWindow {
  get: () => RowRange;
  subscribe: (listener: () => void) => () => void;
}

const VIEWPORT_BEFORE_MEASURE = 640;

const rangeAt = (top: number, height: number, rowHeight: number, overscan: number): RowRange => ({
  start: Math.max(0, Math.floor(top / rowHeight) - overscan),
  end: Math.ceil((top + height) / rowHeight) + overscan,
});

function createRowWindow(initial: RowRange) {
  let range = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => range,
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    set: (next: RowRange) => {
      if (next.start === range.start && next.end === range.end) return;
      range = next;
      listeners.forEach((listener) => listener());
    },
  };
}

/** Follows the scroll position of the element `getScroller` returns, once a frame. */
export function useRowWindow(
  getScroller: () => HTMLElement | null | undefined,
  active: boolean,
  rowHeight: number,
  overscan: number,
): RowWindow {
  const [store] = useState(() => createRowWindow(rangeAt(0, VIEWPORT_BEFORE_MEASURE, rowHeight, overscan)));
  useEffect(() => {
    if (!active) return;
    const scroller = getScroller();
    if (!scroller) return;
    const sync = () =>
      store.set(rangeAt(scroller.scrollTop, scroller.clientHeight || VIEWPORT_BEFORE_MEASURE, rowHeight, overscan));
    sync();
    let frame = 0;
    const onScroll = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        sync();
      });
    };
    scroller.addEventListener('scroll', onScroll, { passive: true });
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(sync) : null;
    observer?.observe(scroller);
    return () => {
      if (frame) cancelAnimationFrame(frame);
      scroller.removeEventListener('scroll', onScroll);
      observer?.disconnect();
    };
  }, [active, rowHeight, overscan]);
  return store;
}

/**
 * An effect that runs when `deps` change and again each time the range moves,
 * without rendering the component that declares it. The effect of the latest
 * render is the one that runs.
 */
export function useRowWindowEffect(
  rowWindow: RowWindow,
  effect: (range: RowRange) => void,
  deps: DependencyList,
): void {
  const latest = useRef(effect);
  latest.current = effect;
  useEffect(() => {
    const run = () => latest.current(rowWindow.get());
    run();
    return rowWindow.subscribe(run);
  }, [rowWindow, ...deps]);
}

type RenderRow<T> = (row: T, index: number) => React.ReactNode;

/*
 * A row renders again only for another row, another position or another
 * `render`. A parent passes a new `render` each time it renders itself, so no
 * row is left showing old state; a scroll leaves `render` as it was.
 */
const Row = React.memo(function Row({ row, index, render }: { row: any; index: number; render: RenderRow<any> }) {
  return <>{render(row, index)}</>;
});

export function RowsInWindow<T extends { key: string }>({
  rowWindow,
  rows,
  render,
}: {
  rowWindow: RowWindow;
  rows: T[];
  render: RenderRow<T>;
}) {
  const { start, end } = useSyncExternalStore(rowWindow.subscribe, rowWindow.get);
  return (
    <>
      {rows.slice(start, end).map((row, offset) => (
        <Row key={row.key} row={row} index={start + offset} render={render} />
      ))}
    </>
  );
}
