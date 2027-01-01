import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { createPortal } from 'react-dom';
import { Search, Telescope } from './icons';
import { PrismButton } from './glisse';

/** The Research button and its Quick/Deep choice, for the sidebar and its collapsed rail. */
export function ResearchMenuButton({ onResearch, wrapperClassName, className, style }: {
  onResearch?: (depth: 'discover' | 'deep') => void;
  wrapperClassName?: string;
  className: string;
  style?: CSSProperties;
}) {
  const [researchMenuOpen, setResearchMenuOpen] = useState(false);
  const researchMenuRef = useRef<HTMLDivElement | null>(null);
  const researchMenuBodyRef = useRef<HTMLDivElement | null>(null);
  const [researchMenuPos, setResearchMenuPos] = useState({ left: 0, top: 0 });
  useLayoutEffect(() => {
    if (!researchMenuOpen) return;
    const rect = researchMenuRef.current?.getBoundingClientRect();
    if (!rect) return;
    const width = researchMenuBodyRef.current?.offsetWidth ?? 184;
    const height = researchMenuBodyRef.current?.offsetHeight ?? 0;
    const margin = 8;
    const left = Math.max(margin, Math.min(rect.right - width, window.innerWidth - width - margin));
    let top = rect.bottom + 4;
    if (top + height > window.innerHeight - margin) top = Math.max(margin, rect.top - height - 4);
    setResearchMenuPos({ left, top });
  }, [researchMenuOpen]);
  useEffect(() => {
    if (!researchMenuOpen) return;
    const close = (e: MouseEvent) => {
      const target = e.target as Node;
      if (!researchMenuRef.current?.contains(target) && !researchMenuBodyRef.current?.contains(target)) {
        setResearchMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setResearchMenuOpen(false);
    };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [researchMenuOpen]);

  return (
    <div className={wrapperClassName} ref={researchMenuRef}>
      <PrismButton
        onClick={() => setResearchMenuOpen((open) => !open)}
        size="sm"
        className={className}
        style={style}
        title="Research (quick or deep)"
        aria-label="Research"
        aria-haspopup="menu"
        aria-expanded={researchMenuOpen}
        icon={<Telescope className="w-4 h-4" />}
      />
      {researchMenuOpen && createPortal(
        <div
          ref={researchMenuBodyRef}
          className="gloss-dropdown-surface"
          role="menu"
          aria-label="Research options"
          style={{ position: 'fixed', left: researchMenuPos.left, top: researchMenuPos.top, zIndex: 400 }}
        >
          <PrismButton
            role="menuitem"
            onClick={() => {
              setResearchMenuOpen(false);
              // The popup returns the focus to the button.
              researchMenuRef.current?.querySelector('button')?.focus();
              onResearch?.('discover');
            }}
            className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
            style={{ width: '100%', justifyContent: 'flex-start' }}
            icon={<Search className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
          >
            Quick research
          </PrismButton>
          <PrismButton
            role="menuitem"
            onClick={() => {
              setResearchMenuOpen(false);
              researchMenuRef.current?.querySelector('button')?.focus();
              onResearch?.('deep');
            }}
            className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
            style={{ width: '100%', justifyContent: 'flex-start' }}
            icon={<Telescope className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
          >
            Deep research
          </PrismButton>
        </div>,
        document.body,
      )}
    </div>
  );
}
