import { memo, useRef, useState, type ComponentType } from 'react';

/** Props the view only calls later, from an event: never while it renders. */
const HANDLER = /^on[A-Z]/;

/**
 * For a large view whose parent makes new `on…` functions on every render: it
 * then renders only when something it shows has changed. Each handler keeps one
 * identity and calls whatever the parent passed last. Function props with other
 * names may be read while rendering, so they are left alone.
 */
export function withStableHandlers<P extends object>(Component: ComponentType<P>) {
  const Memo = memo(Component) as unknown as ComponentType<P>;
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
