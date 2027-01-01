import { useEffect, useRef, type KeyboardEvent, type ReactNode } from 'react';

/**
 * Keyboard handling for the rows of a `StudyMenu`, which opens at the end of
 * the document: focus goes in, arrows move, Tab closes, focus comes back.
 */
export function ResearchMenuItems({ children }: { children: ReactNode }) {
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLElement | null>(null);
  const items = () => Array.from(root.current?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? []);
  useEffect(() => {
    trigger.current = document.activeElement as HTMLElement | null;
    const frame = requestAnimationFrame(() => items()[0]?.focus());
    return () => {
      cancelAnimationFrame(frame);
      // Only when the menu took the focus with it and nothing else claimed it.
      const back = trigger.current;
      requestAnimationFrame(() => { if (document.activeElement === document.body && back?.isConnected) back.focus(); });
    };
  }, []);
  const onKeyDown = (event: KeyboardEvent) => {
    const rows = items();
    const at = rows.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === 'ArrowDown' ? (at + 1) % rows.length
      : event.key === 'ArrowUp' ? (at - 1 + rows.length) % rows.length
        : event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 : -1;
    if (next >= 0) { event.preventDefault(); rows[next]?.focus(); }
    else if (event.key === 'Tab') {
      event.preventDefault();
      document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' }));
    }
  };
  return <div ref={root} className="research-menu" onKeyDown={onKeyDown}>{children}</div>;
}
