import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';

interface StudyMenuProps {
  /** Accessible name for the summary trigger. */
  label: string;
  icon: ReactNode;
  className?: string;
  /** Open above the trigger (card overflow menus) instead of below. */
  placement?: 'below' | 'above';
  onOpenChange?: (open: boolean) => void;
  summaryTabIndex?: number;
  children: ReactNode;
}

/**
 * Shared study/notebook "⋮" menu. Keeps the native `<details>/<summary>`
 * trigger semantics, but renders the popup in a body portal with viewport
 * clamping so `overflow: hidden` / `overflow: auto` panels never clip it.
 */
export function StudyMenu({
  label,
  icon,
  className = '',
  placement = 'below',
  onOpenChange,
  summaryTabIndex,
  children,
}: StudyMenuProps) {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState({ left: 0, top: 0 });
  const rootRef = useRef<HTMLDetailsElement | null>(null);
  const summaryRef = useRef<HTMLElement | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const onOpenChangeRef = useRef(onOpenChange);
  useEffect(() => {
    onOpenChangeRef.current = onOpenChange;
  }, [onOpenChange]);

  const close = useCallback((restoreFocus = false) => {
    setOpen(false);
    onOpenChangeRef.current?.(false);
    if (restoreFocus) summaryRef.current?.focus();
  }, []);

  const place = useCallback(() => {
    const rect = summaryRef.current?.getBoundingClientRect();
    if (!rect) return;
    const body = bodyRef.current;
    const width = body?.offsetWidth ?? 200;
    const height = body?.offsetHeight ?? 0;
    const gap = 6;
    const margin = 8;
    let top = placement === 'above' ? rect.top - height - gap : rect.bottom + gap;
    if (placement === 'above') {
      if (top < margin) top = Math.min(window.innerHeight - height - margin, rect.bottom + gap);
    } else if (top + height > window.innerHeight - margin) {
      top = Math.max(margin, rect.top - height - gap);
    }
    const left = Math.max(margin, Math.min(rect.right - width, window.innerWidth - width - margin));
    setPos((prev) => (prev.left === left && prev.top === top ? prev : { left, top }));
  }, [placement]);

  useLayoutEffect(() => {
    if (open) place();
  }, [open, place]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (rootRef.current?.contains(target) || bodyRef.current?.contains(target)) return;
      close(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      close(true);
    };
    const onResize = () => place();
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    window.addEventListener('resize', onResize);
    window.addEventListener('scroll', onResize, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('resize', onResize);
      window.removeEventListener('scroll', onResize, true);
    };
  }, [open, close, place]);

  // Only one study menu stays open at a time.
  useEffect(() => {
    const onOtherOpen = (event: Event) => {
      if ((event as CustomEvent).detail !== rootRef.current) close(false);
    };
    window.addEventListener('prism-study-menu-open', onOtherOpen);
    return () => window.removeEventListener('prism-study-menu-open', onOtherOpen);
  }, [close]);

  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next) {
      window.dispatchEvent(new CustomEvent('prism-study-menu-open', { detail: rootRef.current }));
    }
    onOpenChangeRef.current?.(next);
  };

  return (
    <details
      ref={rootRef}
      className={`study-menu${className ? ` ${className}` : ''}`}
      open={open}
    >
      <summary
        ref={summaryRef as RefObject<HTMLElement>}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        tabIndex={summaryTabIndex}
        onClick={(event) => {
          event.preventDefault();
          toggle();
        }}
      >
        {icon}
      </summary>
      {open && createPortal(
        <div
          ref={bodyRef}
          className="study-menu-body"
          role="menu"
          aria-label={label}
          style={{ position: 'fixed', left: pos.left, top: pos.top, right: 'auto', zIndex: 400 }}
          onClick={(event) => {
            const button = (event.target as Element).closest('button');
            if (button && !(button as HTMLButtonElement).disabled) close(false);
          }}
        >
          {children}
        </div>,
        // Outside a modal dialog the menu would be hidden behind it.
        rootRef.current?.closest('dialog') ?? document.body,
      )}
    </details>
  );
}
