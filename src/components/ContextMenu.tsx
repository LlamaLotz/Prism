import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Check } from './icons';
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
  const [pos, setPos] = useState({ left: x, top: y });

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

  const focusableItems = () =>
    Array.from(
      menuRef.current?.querySelectorAll<HTMLButtonElement>(
        'button.context-menu-item:not(:disabled)',
      ) ?? [],
    );

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      onClose();
      return;
    }
    const buttons = focusableItems();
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

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      aria-label={ariaLabel}
      onKeyDown={onKeyDown}
      style={{ left: pos.left, top: pos.top }}
      className="gloss-dropdown-surface sidebar-context-menu context-menu-surface fixed z-[100] p-1.5"
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
      onMouseDown={(event) => event.preventDefault()}
    >
      {items.map((entry) => {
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
        return (
          <button
            key={entry.id}
            type="button"
            role={checkedRole ?? 'menuitem'}
            aria-checked={entry.checked === undefined ? undefined : entry.checked}
            disabled={entry.disabled}
            onClick={() => {
              if (entry.disabled) return;
              onClose();
              entry.onSelect();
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
            {entry.checked !== undefined && (
              <Check
                className={`context-menu-check w-3.5 h-3.5 shrink-0 ${
                  entry.checked ? 'opacity-100' : 'opacity-30'
                }`}
                aria-hidden="true"
                filled
              />
            )}
            {entry.shortcut && (
              <kbd className="context-menu-shortcut shrink-0 text-[10px] font-medium text-neutral-500">
                {entry.shortcut}
              </kbd>
            )}
          </button>
        );
      })}
    </div>,
    document.body,
  );
};
