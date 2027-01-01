import { isValidElement, memo, useRef, useState, type ComponentType } from 'react';

/** Whether two prop values draw the same thing: elements and styles are new objects on every render. */
export function drawsTheSame(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (isValidElement(a) && isValidElement(b)) return a.type === b.type && a.key === b.key && drawsTheSame(a.props, b.props);
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((value, i) => drawsTheSame(value, b[i]));
  if (!a || !b || Object.getPrototypeOf(a) !== Object.prototype || Object.getPrototypeOf(b) !== Object.prototype) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length
    && keys.every((key) => key in (b as object) && drawsTheSame((a as any)[key], (b as any)[key]));
}

/** Props the view only calls later, from an event: never while it renders. */
const HANDLER = /^on[A-Z]/;

/**
 * For a large view whose parent makes new `on…` functions on every render: it
 * then renders only when something it shows has changed. Each handler keeps one
 * identity and calls whatever the parent passed last. Function props with other
 * names may be read while rendering, so they are left alone.
 */
export function withStableHandlers<P extends object>(Component: ComponentType<P>, areEqual?: (a: P, b: P) => boolean) {
  const Memo = memo(Component, areEqual as any) as unknown as ComponentType<P>;
  return function StableHandlers(props: P) {
    const latest = useRef(props);
    latest.current = props;
    const [handlers] = useState(() => new Map<string, (...args: unknown[]) => unknown>());
    const passed = { ...props } as Record<string, unknown>;
    for (const [name, value] of Object.entries(passed)) {
      if (!HANDLER.test(name) || typeof value !== 'function') continue;
      let handler = handlers.get(name);
      if (!handler) {
        handler = (...args) => (latest.current as any)[name]?.(...args);
        handlers.set(name, handler);
      }
      passed[name] = handler;
    }
    return <Memo {...(passed as P)} />;
  };
}
