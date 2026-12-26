import React, { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Check, ChevronRight } from './icons';
import type { ContextMenuEntry } from '../services/contextMenuBus';

export interface ContextMenuProps {
  x: number;
  y: number;
  items: ContextMenuEntry[];
  onClose: () => void;
  ariaLabel?: string;
  trigger?: HTMLButtonElement | null;
}

const EDGE_MARGIN = 8;

/**
 * Declarative, panel-scoped right-click menu. Portals to document.body,
 * clamps before paint and supports roving keyboard navigation. Every panel
 * supplies its own items through `contextMenuBus`; there is no global
 * fallback menu.
 *
 * Items may carry a `submenu`, opened on hover, click or ArrowRight. The
 * submenu portals outside the menu's overflow, flips left near the right edge
 * and clamps vertically so long lists (for example every notebook) can scroll
 * inside the viewport without ever clipping off-screen.
 */
export const ContextMenu: React.FC<ContextMenuProps> = ({
  x,
  y,
  items,
  onClose,
  ariaLabel = 'Actions',
  trigger,
}) => {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const submenuRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState({ left: x, top: y });
  const submenuIdPrefix = useId();
  const [submenu, setSubmenu] = useState<{
    parentId: string;
    items: ContextMenuEntry[];
    scrollable: boolean;
    trigger: HTMLButtonElement;
  } | null>(null);
  const [submenuPos, setSubmenuPos] = useState<{ left: number; top: number } | null>(null);

  useLayoutEffect(() => {
    const el = menuRef.current;
    if (!el) return;
    const left = Math.max(EDGE_MARGIN, Math.min(x, window.innerWidth - el.offsetWidth - EDGE_MARGIN));
    const top = Math.max(EDGE_MARGIN, Math.min(y, window.innerHeight - el.offsetHeight - EDGE_MARGIN));
    setPos({ left, top });
  }, [x, y, items.length]);

  useEffect(() => {
    const first = menuRef.current?.querySelector<HTMLButtonElement>(
      'button.context-menu-item:not(:disabled)',
    );
    first?.focus();
    return () => {
      if (trigger?.isConnected) trigger.focus();
    };
  }, [trigger]);

  const closeSubmenu = (restoreFocus = false) => {
    const parentTrigger = submenu?.trigger;
    setSubmenu(null);
    setSubmenuPos(null);
    if (restoreFocus && parentTrigger?.isConnected) {
      requestAnimationFrame(() => parentTrigger.focus());
    }
  };

  const openSubmenu = (
    entry: Extract<ContextMenuEntry, { kind: 'item' }>,
    parentTrigger: HTMLButtonElement,
  ) => {
    if (!entry.submenu) return;
    setSubmenu(prev => {
      if (prev?.parentId === entry.id && prev.trigger === parentTrigger) return prev;
      return {
        parentId: entry.id,
        items: entry.submenu ?? [],
        scrollable: entry.scrollable === true,
        trigger: parentTrigger,
      };
    });
  };

  // Position the portaled submenu after it mounts, flipping left near the
  // right edge and clamping inside the viewport before paint.
  useLayoutEffect(() => {
    if (!submenu) return;
    const el = submenuRef.current;
    if (!el) return;
    const triggerRect = submenu.trigger.getBoundingClientRect();
    const width = el.offsetWidth;
    const height = el.offsetHeight;
    let left = triggerRect.right + 2;
    if (left + width > window.innerWidth - EDGE_MARGIN) {
      left = Math.max(EDGE_MARGIN, triggerRect.left - width - 2);
    }
    left = Math.max(EDGE_MARGIN, Math.min(left, window.innerWidth - width - EDGE_MARGIN));
    let top = triggerRect.top;
    if (top + height > window.innerHeight - EDGE_MARGIN) {
      top = window.innerHeight - height - EDGE_MARGIN;
    }
    top = Math.max(EDGE_MARGIN, Math.min(top, Math.max(EDGE_MARGIN, window.innerHeight - height - EDGE_MARGIN)));
    setSubmenuPos({ left, top });
    const first = el.querySelector<HTMLButtonElement>('button.context-menu-item:not(:disabled)');
    requestAnimationFrame(() => {
      if (first?.isConnected) first.focus({ preventScroll: true });
    });
  }, [submenu]);

  const focusableIn = (root: HTMLElement | null) =>
    Array.from(
      root?.querySelectorAll<HTMLButtonElement>('button.context-menu-item:not(:disabled)') ?? [],
    );

  const onMainKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (submenuRef.current?.contains(event.target as Node)) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (submenu) closeSubmenu(true);
      else onClose();
      return;
    }
    if (event.key === 'ArrowLeft' && submenu) {
      event.preventDefault();
      event.stopPropagation();
      closeSubmenu(true);
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key === 'ArrowRight') {
      const focused = document.activeElement as HTMLButtonElement | null;
      if (focused?.dataset?.submenu === 'true') {
        event.preventDefault();
        event.stopPropagation();
        const entry = items.find(
          item => item.kind === 'item' && item.id === focused.dataset.menuId,
        );
        if (entry?.kind === 'item') openSubmenu(entry, focused);
        return;
      }
    }
    const buttons = focusableIn(menuRef.current);
    if (!buttons.length) return;
    const currentIndex = buttons.indexOf(document.activeElement as HTMLButtonElement);
    let next = -1;
    if (event.key === 'ArrowDown') next = (currentIndex + 1) % buttons.length;
    else if (event.key === 'ArrowUp') next = (currentIndex - 1 + buttons.length) % buttons.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = buttons.length - 1;
    if (next >= 0) {
      event.preventDefault();
      buttons[next]?.focus();
    }
  };

  const onSubmenuKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape' || event.key === 'ArrowLeft') {
      event.preventDefault();
      event.stopPropagation();
      closeSubmenu(true);
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    const buttons = focusableIn(submenuRef.current);
    if (!buttons.length) return;
    const currentIndex = buttons.indexOf(document.activeElement as HTMLButtonElement);
    let next = -1;
    if (event.key === 'ArrowDown') next = (currentIndex + 1) % buttons.length;
    else if (event.key === 'ArrowUp') next = (currentIndex - 1 + buttons.length) % buttons.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = buttons.length - 1;
    if (next >= 0) {
      event.preventDefault();
      event.stopPropagation();
      buttons[next]?.focus();
    }
  };

  const renderEntries = (list: ContextMenuEntry[], inSubmenu: boolean) =>
    list.map(entry => {
      if (entry.kind === 'separator') {
        return (
          <div
            key={entry.id}
            role="separator"
            className="context-menu-divider mx-1 my-1 border-t border-neutral-800"
          />
        );
      }
      const Icon = entry.icon;
      const checkedRole = entry.checked === undefined ? undefined : 'menuitemcheckbox';
      const hasSubmenu = !!entry.submenu?.length;
      const submenuOpen = submenu?.parentId === entry.id;
      const submenuId = `${submenuIdPrefix}-submenu-${entry.id}`;
     return (
        <button
          key={entry.id}
          type="button"
          role={hasSubmenu ? 'menuitem' : checkedRole ?? 'menuitem'}
          aria-checked={hasSubmenu ? undefined : entry.checked}
          aria-haspopup={hasSubmenu ? 'menu' : undefined}
          aria-expanded={hasSubmenu ? submenuOpen : undefined}
          aria-controls={hasSubmenu && submenuOpen ? submenuId : undefined}
          data-submenu={hasSubmenu ? 'true' : undefined}
          data-menu-id={entry.id}
          disabled={entry.disabled}
          onMouseEnter={inSubmenu ? undefined : event => {
            if (entry.disabled) return;
            if (hasSubmenu) openSubmenu(entry, event.currentTarget);
            else if (submenu) closeSubmenu(false);
          }}
          onClick={event => {
            if (entry.disabled) return;
            if (hasSubmenu) {
              event.preventDefault();
              event.stopPropagation();
              openSubmenu(entry, event.currentTarget);
              return;
            }
            onClose();
            entry.onSelect?.();
          }}
          onKeyDown={event => {
            if (hasSubmenu && event.key === 'ArrowRight') {
              event.preventDefault();
              event.stopPropagation();
              openSubmenu(entry, event.currentTarget);
            }
          }}
          className={`context-menu-item w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium transition-colors ${
            entry.danger ? 'context-menu-danger text-rose-300' : 'context-menu-plain text-slate-200'
          } ${entry.disabled ? 'cursor-default' : ''}`}
        >
          {Icon ? (
            <Icon
              className={`context-menu-icon w-3.5 h-3.5 shrink-0 ${
                entry.danger ? 'text-rose-400/80' : 'text-slate-500'
              }`}
              aria-hidden="true"
            />
          ) : (
            <span className="context-menu-icon-spacer w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          )}
          <span className="min-w-0 flex-1 truncate">{entry.label}</span>
          {!hasSubmenu && entry.checked !== undefined && (
            <Check
              className={`context-menu-check w-3.5 h-3.5 shrink-0 ${
                entry.checked ? 'opacity-100' : 'opacity-30'
              }`}
              aria-hidden="true"
              filled
            />
          )}
          {hasSubmenu && (
            <ChevronRight
              className="context-menu-chevron w-3.5 h-3.5 shrink-0 text-neutral-500"
              aria-hidden="true"
            />
          )}
          {entry.shortcut && (
            <kbd className="context-menu-shortcut shrink-0 text-[10px] font-medium text-neutral-500">
              {entry.shortcut}
            </kbd>
          )}
        </button>
      );
    });

  return (
    <>
      <div
        ref={menuRef}
        role="menu"
        aria-label={ariaLabel}
        onKeyDown={onMainKeyDown}
        style={{ left: pos.left, top: pos.top }}
        className="gloss-dropdown-surface sidebar-context-menu context-menu-surface fixed z-[100] p-1.5"
        onContextMenu={event => {
          event.preventDefault();
          event.stopPropagation();
        }}
        onMouseDown={event => event.preventDefault()}
      >
        {renderEntries(items, false)}
      </div>
      {submenu && createPortal(
        <div
          ref={submenuRef}
          id={`${submenuIdPrefix}-submenu-${submenu.parentId}`}
          role="menu"
          aria-label={`${ariaLabel} submenu`}
          onKeyDown={onSubmenuKeyDown}
          onClick={event => event.stopPropagation()}
          onMouseDown={event => event.preventDefault()}
          onContextMenu={event => {
            event.preventDefault();
            event.stopPropagation();
          }}
          style={{
            position: 'fixed',
            left: submenuPos?.left ?? 0,
            top: submenuPos?.top ?? 0,
            zIndex: 101,
            visibility: submenuPos ? 'visible' : 'hidden',
            ...(submenu.scrollable
              ? {
                  maxHeight: 'min(280px, 60vh)',
                  overflowY: 'auto' as const,
                  overscrollBehavior: 'contain' as const,
                }
              : {}),
          }}
          className="gloss-dropdown-surface sidebar-context-menu context-menu-surface context-menu-submenu fixed p-1.5"
        >
          {renderEntries(submenu.items, true)}
        </div>,
        document.body,
      )}
    </>
  );
};
