import { useCallback, useState, useEffect } from 'react';

const BADGE = '.ingestion-log-badge';
const GAP = 8;

/**
 * Keeps an element anchored to the bottom of a pane clear of the floating
 * background-jobs badge (which can be dragged anywhere): when the two would
 * overlap, the element moves up. Returns the ref for the element.
 */
export function useClearOfStatusBadge(): (element: HTMLElement | null) => void {
  const [element, setElement] = useState<HTMLElement | null>(null);

  useEffect(() => {
    if (!element) return;
    let badge: Element | null = null;
    const place = () => {
      element.style.bottom = '';
      const pane = element.offsetParent;
      if (!badge?.isConnected || !pane) return;
      const own = element.getBoundingClientRect();
      const other = badge.getBoundingClientRect();
      const overlaps = own.left < other.right && other.left < own.right
        && own.top < other.bottom && other.top < own.bottom;
      if (overlaps) element.style.bottom = `${pane.getBoundingClientRect().bottom - other.top + GAP}px`;
    };
    const sizes = new ResizeObserver(place);
    const moves = new MutationObserver(place);
    const follow = () => {
      moves.disconnect();
      if (badge) sizes.unobserve(badge);
      badge = document.querySelector(BADGE);
      if (badge) {
        sizes.observe(badge);
        moves.observe(badge, { attributes: true, attributeFilter: ['style'] });
      }
      place();
    };
    // The panel marks the root element whenever the badge appears or goes.
    const panel = new MutationObserver(follow);
    panel.observe(document.documentElement, { attributes: true, attributeFilter: ['data-ingestion-log'] });
    sizes.observe(element);
    if (element.offsetParent) sizes.observe(element.offsetParent);
    window.addEventListener('resize', place);
    follow();
    return () => {
      panel.disconnect();
      moves.disconnect();
      sizes.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [element]);

  return useCallback((next: HTMLElement | null) => setElement(next), []);
}
