import { useCallback, useState, useEffect } from 'react';

const BADGE = '.ingestion-log-badge';
const LEGEND = '[data-graph-legend]';
const GAP = 8;

/**
 * Keeps an element anchored to the bottom of a pane clear of the graph legend
 * and of the floating background-jobs badge (which can be dragged anywhere):
 * when it would overlap one, it moves above it. Returns the ref for the element.
 */
export function useClearOfStatusBadge(): (element: HTMLElement | null) => void {
  const [element, setElement] = useState<HTMLElement | null>(null);

  useEffect(() => {
    if (!element) return;
    let badge: Element | null = null;
    const place = () => {
      element.style.bottom = '';
      const pane = element.offsetParent;
      if (!pane) return;
      const obstacles = [pane.querySelector(LEGEND), badge?.isConnected ? badge : null];
      // Moving above one may land on the other: once more for that.
      for (let pass = 0; pass < obstacles.length; pass += 1) {
        for (const obstacle of obstacles) {
          if (!obstacle) continue;
          const own = element.getBoundingClientRect();
          const other = obstacle.getBoundingClientRect();
          const overlaps = own.left < other.right && other.left < own.right
            && own.top < other.bottom && other.top < own.bottom;
          if (overlaps) element.style.bottom = `${pane.getBoundingClientRect().bottom - other.top + GAP}px`;
        }
      }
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
