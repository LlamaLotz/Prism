import { createPortal } from 'react-dom';
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from '../icons';
import { appController } from '../../services/appController';
import { getToastSnapshot, toast, useToasts, type ToastRecord, type ToastTone } from '../../services/toast';
import './toast-center.css';

const MAX_VISIBLE = 4;

const TONE_ICON: Record<ToastTone, typeof Info> = {
  info: Info,
  success: CheckCircle2,
  warning: AlertTriangle,
  error: AlertCircle,
};

function ToastCard({ record }: { record: ToastRecord }) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [busy, setBusy] = useState(false);
  const paused = hovered || focused;
  const remainingRef = useRef<number | null>(record.durationMs);
  const startedAtRef = useRef<number | null>(null);

  // A dedupe update (same key) resets the auto-dismiss countdown.
  useEffect(() => {
    remainingRef.current = record.durationMs;
  }, [record.updatedAt, record.durationMs]);

  // Auto-dismiss: 5s for info/success/warning, paused on hover/focus.
  useEffect(() => {
    const duration = record.durationMs;
    if (duration == null || paused) return undefined;
    const startedAt = performance.now();
    startedAtRef.current = startedAt;
    const remaining = Math.max(0, remainingRef.current ?? duration);
    const timer = window.setTimeout(() => toast.dismiss(record.id), remaining);
    return () => {
      window.clearTimeout(timer);
      if (startedAtRef.current !== null) {
        const elapsed = performance.now() - startedAtRef.current;
        remainingRef.current = Math.max(0, (remainingRef.current ?? duration) - elapsed);
        startedAtRef.current = null;
      }
    };
  }, [record.id, record.updatedAt, record.durationMs, paused]);

  const Icon = TONE_ICON[record.tone];

  const runAction = async () => {
    if (!record.action || busy) return;
    setBusy(true);
    const clickedUpdatedAt = record.updatedAt;
    try {
      await Promise.resolve(record.action.onClick());
      // An action may update the same keyed toast in place (for example the
      // updater moving from "available" to "downloading"). Only dismiss when
      // the record was not replaced during the action.
      const current = getToastSnapshot().find((entry) => entry.id === record.id);
      if (!current || current.updatedAt === clickedUpdatedAt) {
        toast.dismiss(record.id);
      }
    } catch (error) {
      console.error('[toast] action failed:', error);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className={`toast toast--${record.tone}`}
      data-toast-id={record.id}
      data-toast-key={record.key ?? undefined}
      data-toast-tone={record.tone}
      role={record.tone === 'error' ? 'alert' : 'status'}
      aria-live={record.tone === 'error' ? 'assertive' : 'polite'}
      aria-atomic="true"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={(event) => {
        if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
        setFocused(true);
      }}
      onBlur={(event) => {
        if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
        setFocused(false);
      }}
    >
      <span className="toast__stripe" aria-hidden="true" />
      <Icon className="toast__icon" size={16} aria-hidden="true" filled />
      <div className="toast__body">
        {record.title && <div className="toast__title">{record.title}</div>}
        <div className="toast__message">{record.message}</div>
      </div>
      {record.action && (
        <button
          type="button"
          className="toast__action"
          disabled={busy}
          onClick={() => void runAction()}
        >
          {record.action.label}
        </button>
      )}
      {record.dismissible && (
        <button
          type="button"
          className="toast__close"
          aria-label="Dismiss notification"
          title="Dismiss"
          onClick={() => toast.dismiss(record.id)}
        >
          <X size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}

/**
 * Bottom-right notification stack. Rendered once at the app root through a
 * portal; `pointer-events: none` on the container keeps the underlying editor,
 * settings, graph, notebook, topics and AI sidebar fully clickable while each
 * toast itself remains interactive.
 */
export function ToastCenter() {
  const toasts = useToasts();
  const agentControlling = useSyncExternalStore(
    appController.subscribe,
    () => appController.getSnapshot().controlling,
    () => false,
  );

  if (typeof document === 'undefined') return null;

  const visible = toasts.length > MAX_VISIBLE ? toasts.slice(toasts.length - MAX_VISIBLE) : toasts;
  const hidden = toasts.length - visible.length;

  return createPortal(
    <div
      className={`toast-center${agentControlling ? ' toast-center--agent' : ''}`}
      aria-label="Notifications"
      data-toast-center
    >
      {hidden > 0 && (
        <div className="toast-center__more" data-toast-overflow>
          <span>+{hidden} more</span>
          <button type="button" onClick={() => toast.dismissAll()}>
            Clear all
          </button>
        </div>
      )}
      {visible.map((record) => (
        <ToastCard key={record.id} record={record} />
      ))}
    </div>,
    document.body,
  );
}

export default ToastCenter;
