import { useEffect, useRef, useState } from 'react';
import type { Collection } from '../../services/study';
import type { ResearchDepth } from '../../types';
import { ResearchPanel } from './ResearchPanel';

const FOCUSABLE = 'a[href], button, input, textarea, select, summary, [tabindex]';

export interface ResearchDialogProps {
  open: boolean;
  vaultPath: string;
  /** The latest press of a Research button. */
  request: { depth: ResearchDepth; key: number };
  collections: Collection[];
  /** The button that opened the popup. */
  returnFocus: HTMLElement | null;
  onClose: () => void;
  onOpenNote: (path: string) => void;
  onOpenSettings: () => void;
  onVaultChanged: () => void;
  onAdded: (collection: Collection) => void | Promise<void>;
}

/**
 * Research outside a notebook. Once opened it stays mounted, so closing it
 * neither stops a run nor loses what has already arrived.
 */
export default function ResearchDialog({
  open, vaultPath, request, collections, returnFocus, onClose, onOpenNote, onOpenSettings, onVaultChanged, onAdded,
}: ResearchDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [closing, setClosing] = useState(false);
  const timer = useRef(0);
  // Leaving for a note or the settings: focus belongs there, not on the button.
  const leaving = useRef(false);

  const requestClose = () => {
    setClosing(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(onClose, 120);
  };
  const leaveFor = (go: () => void) => {
    leaving.current = true;
    onClose();
    go();
  };

  useEffect(() => () => window.clearTimeout(timer.current), []);

  // The panel is only as tall as what it holds, up to the usual full height.
  // Results then grow it smoothly; the first height lands without motion so
  // opening the popup shows the header where it stays.
  useEffect(() => {
    const panel = panelRef.current;
    const content = panel?.querySelector<HTMLElement>(':scope > .research-panel');
    if (!panel || !content) return;
    panel.classList.remove('research-dialog__panel--settled');
    let settled = false;
    let frame = 0;
    const measure = () => {
      frame = 0;
      if (content.getClientRects().length === 0) return;
      panel.style.setProperty('--research-content-height', `${Math.ceil(content.scrollHeight)}px`);
      if (!settled) {
        settled = true;
        frame = requestAnimationFrame(() => {
          frame = 0;
          if (panel.isConnected) panel.classList.add('research-dialog__panel--settled');
        });
      }
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(measure); };
    const observer = new ResizeObserver(schedule);
    observer.observe(content);
    measure();
    return () => {
      observer.disconnect();
      if (frame) cancelAnimationFrame(frame);
      panel.classList.remove('research-dialog__panel--settled');
    };
  }, [open]);

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    window.clearTimeout(timer.current);
    setClosing(false);
    if (!open) {
      if (!dialog.open) return;
      dialog.close();
      if (!leaving.current && returnFocus?.isConnected) returnFocus.focus();
      return;
    }
    leaving.current = false;
    if (!dialog.open) dialog.showModal();
    const focus = window.setTimeout(() => {
      (dialog.querySelector<HTMLElement>('textarea[aria-label="Question"], .research-question') ?? dialog).focus();
    }, 20);
    return () => window.clearTimeout(focus);
  }, [open, returnFocus]);

  useEffect(() => {
    if (!open) return;
    // On the window, so that an inner menu or card has had the key first.
    const onKeyDown = (event: KeyboardEvent) => {
      const dialog = ref.current;
      if (!dialog || event.defaultPrevented || (event.key !== 'Escape' && event.key !== 'Tab')) return;
      // A preview or confirmation on top handles its own keys.
      const owner = (event.target as Element).closest?.('dialog');
      if (owner && owner !== dialog) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        requestClose();
        return;
      }
      const items = Array.from(dialog.querySelectorAll<HTMLElement>(FOCUSABLE))
        .filter((item) => item.tabIndex >= 0 && !item.matches(':disabled') && item.getClientRects().length > 0);
      const edge = items[event.shiftKey ? 0 : items.length - 1];
      if (edge && (document.activeElement === edge || !dialog.contains(document.activeElement) || (event.shiftKey && document.activeElement === dialog))) {
        event.preventDefault();
        items[event.shiftKey ? items.length - 1 : 0].focus();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  });

  return (
    <dialog
      ref={ref}
      tabIndex={-1}
      className="dialog-root research-dialog backdrop-blur-sm"
      aria-modal="true"
      aria-label="Research"
      data-closing={closing}
      onCancel={(event) => {
        if (event.target !== event.currentTarget) return;
        event.preventDefault();
        requestClose();
      }}
      onMouseDown={(event) => {
        if (event.button === 0 && event.target === event.currentTarget) requestClose();
      }}
    >
      <div ref={panelRef} className="dialog-panel research-dialog__panel">
        <ResearchPanel
          vault
          visible={open}
          vaultPath={vaultPath}
          collections={collections}
          initialDepth={request.depth}
          depthRequest={request}
          onClose={requestClose}
          onAdded={onAdded}
          onVaultChanged={onVaultChanged}
          onOpenNote={(path) => leaveFor(() => onOpenNote(path))}
          onOpenSettings={() => leaveFor(onOpenSettings)}
        />
      </div>
    </dialog>
  );
}
