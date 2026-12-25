import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type RefObject,
} from 'react';

/**
 * HextaUI-derived motion vocabulary, shared by the message scroller, composer
 * and library controls.
 *
 * Values are kept as named constants so every surface uses the same timing and
 * easing language instead of one-off curves. Motion stays on transform/opacity
 * wherever possible; the two hooks below measure the DOM and hand back only
 * the geometry a caller needs.
 */
export const duration = {
  instant: 0,
  fast: 120,
  quick: 160,
  standard: 200,
  slow: 280,
  slower: 420,
} as const;

/** Strong ease-out: starts fast, settles softly. */
export const easeOut = 'cubic-bezier(0.23, 1, 0.32, 1)';
/** Strong ease-in-out for on-screen movement between two resting states. */
export const easeInOut = 'cubic-bezier(0.77, 0, 0.175, 1)';
/** Gentle spring-ish curve for size/morph feedback on interactive controls. */
export const easeSpring = 'cubic-bezier(0.34, 1.4, 0.64, 1)';

/** True when the operating system asks for reduced motion. */
export function prefersReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

export interface SizeMorphState<T extends HTMLElement> {
  /** Attach to the unconstrained sizer that contains the same content. */
  ref: RefObject<T | null>;
  /** Measured width in CSS pixels, or null until the first layout pass. */
  width: number | null;
  /** True briefly after a width change so the caller can tune transitions. */
  morphing: boolean;
  /** Inline width style for the animated shell. */
  style: CSSProperties | undefined;
}

export interface SizeMorphOptions {
  /** How long the `morphing` flag stays true after a change. */
  duration?: number;
}

/**
 * Measures a hidden sizer and returns an explicit pixel width so a shell
 * element can transition smoothly between content states (e.g. a compact icon
 * button morphing into a labelled pill). Uses a layout effect so the width is
 * known before first paint; respects `prefers-reduced-motion`.
 */
export function useSizeMorph<T extends HTMLElement = HTMLElement>(
  key: string | number | boolean,
  options: SizeMorphOptions = {},
): SizeMorphState<T> {
  const ref = useRef<T | null>(null);
  const [width, setWidth] = useState<number | null>(null);
  const [morphing, setMorphing] = useState(false);
  const previous = useRef<number | null>(null);
  const timer = useRef<number | null>(null);
  const morphDuration = options.duration ?? duration.standard;

  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const next = Math.ceil(element.getBoundingClientRect().width);
    if (!next) return;
    const from = previous.current;
    if (from !== null && from !== next && !prefersReducedMotion()) {
      setMorphing(true);
      if (timer.current !== null) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        timer.current = null;
        setMorphing(false);
      }, morphDuration);
    }
    previous.current = next;
    setWidth((current) => (current === next ? current : next));
  }, [key, morphDuration]);

  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );

  return {
    ref,
    width,
    morphing,
    style: width === null ? undefined : { width: `${width}px` },
  };
}

export interface SlidingHighlightRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface SlidingHighlightState<T extends HTMLElement> {
  containerRef: RefObject<T | null>;
  /** Active child's measured rect relative to the container, or null. */
  rect: SlidingHighlightRect | null;
  /** Transform/width style ready for an absolutely positioned highlight. */
  style: CSSProperties | undefined;
}

export interface SlidingHighlightOptions {
  /** Selector used to find the active element inside the container. */
  selector?: string;
}

const DEFAULT_ACTIVE_SELECTOR =
  '[data-active="true"], [aria-pressed="true"], [aria-selected="true"], [aria-checked="true"]';

/**
 * Tracks the active child inside a horizontal/vertical group and returns a
 * transform-based highlight style. Updating transform/width only on the
 * highlight layer keeps the moving indicator cheap (compositor transform, no
 * per-child layout).
 */
export function useSlidingHighlight<T extends HTMLElement = HTMLElement>(
  activeKey: string | number | null | undefined,
  options: SlidingHighlightOptions = {},
): SlidingHighlightState<T> {
  const containerRef = useRef<T | null>(null);
  const [rect, setRect] = useState<SlidingHighlightRect | null>(null);
  const selector = options.selector ?? DEFAULT_ACTIVE_SELECTOR;

  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    let frame = 0;

    const measure = () => {
      const active = container.querySelector<HTMLElement>(selector);
      if (!active) {
        setRect(null);
        return;
      }
      const containerRect = container.getBoundingClientRect();
      const activeRect = active.getBoundingClientRect();
      const next: SlidingHighlightRect = {
        x: activeRect.left - containerRect.left,
        y: activeRect.top - containerRect.top,
        width: activeRect.width,
        height: activeRect.height,
      };
      setRect((previous) =>
        previous &&
        previous.x === next.x &&
        previous.y === next.y &&
        previous.width === next.width &&
        previous.height === next.height
          ? previous
          : next,
      );
    };

    const schedule = () => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(measure);
    };

    measure();
    const resizeObserver =
      typeof ResizeObserver !== 'undefined' ? new ResizeObserver(schedule) : null;
    resizeObserver?.observe(container);
    const active = container.querySelector<HTMLElement>(selector);
    if (active) resizeObserver?.observe(active);
    window.addEventListener('resize', schedule);
    return () => {
      window.cancelAnimationFrame(frame);
      resizeObserver?.disconnect();
      window.removeEventListener('resize', schedule);
    };
  }, [activeKey, selector]);

  const style: CSSProperties | undefined = rect
    ? {
        width: `${rect.width}px`,
        height: `${rect.height}px`,
        transform: `translate3d(${rect.x}px, ${rect.y}px, 0)`,
      }
    : undefined;

  return { containerRef, rect, style };
}

/**
 * Convenience wrapper returning a stable callback that reads the current
 * reduced-motion preference at call time (useful inside event handlers).
 */
export function useReducedMotion(): () => boolean {
  return useCallback(() => prefersReducedMotion(), []);
}
