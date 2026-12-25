import { useSyncExternalStore } from 'react';

/**
 * Imperative toast message center store.
 *
 * One bottom-right stack owns transient info/success/warning/error notices so
 * individual views never push layout or collide with fixed overlays. Repeated
 * notices with the same `key` update in place.
 */
export type ToastTone = 'info' | 'success' | 'warning' | 'error';

export interface ToastAction {
  label: string;
  onClick: () => void | Promise<unknown>;
}

export interface ToastOptions {
  /** Stable dedupe key: repeated calls update the existing toast in place. */
  key?: string;
  /** Optional short heading above the message. */
  title?: string;
  /** Visual tone; defaults to `info`. */
  tone?: ToastTone;
  /** Inline primary action (e.g. Undo, Install, AI settings). */
  action?: ToastAction;
  /** Hide the dismiss (X) control. Defaults to true. */
  dismissible?: boolean;
  /**
   * Milliseconds until auto-dismiss. Omit for defaults: 5s for info/success/
   * warning; errors and toasts with an action stay until dismissed. `0` forces
   * persistent.
   */
  durationMs?: number;
}

export interface ToastRecord {
  id: string;
  key: string | null;
  tone: ToastTone;
  title?: string;
  message: string;
  action?: ToastAction;
  dismissible: boolean;
  /** `null` means persistent until dismissed. */
  durationMs: number | null;
  /** Timestamp of the latest create/update; resets the auto-dismiss clock. */
  updatedAt: number;
}

type ToastListener = () => void;

const AUTO_DISMISS_MS = 5000;
let toasts: ToastRecord[] = [];
let seq = 0;
const listeners = new Set<ToastListener>();

function emit() {
  toasts = [...toasts];
  for (const listener of listeners) listener();
}

export function subscribeToasts(listener: ToastListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getToastSnapshot(): ToastRecord[] {
  return toasts;
}

function resolveDuration(tone: ToastTone, action: ToastAction | undefined, durationMs?: number): number | null {
  if (durationMs !== undefined) return durationMs > 0 ? durationMs : null;
  if (tone === 'error') return null;
  if (action) return null;
  return AUTO_DISMISS_MS;
}

function upsertToast(message: string, options: ToastOptions, tone: ToastTone): string {
  const text = String(message ?? '').trim();
  if (!text) return '';
  const key = options.key?.trim() ? options.key.trim() : null;
  const action = options.action;
  const durationMs = resolveDuration(tone, action, options.durationMs);
  const dismissible = options.dismissible !== false;
  const existing = key ? toasts.find((entry) => entry.key === key) : undefined;
  if (existing) {
    const updated: ToastRecord = {
      ...existing,
      tone,
      title: options.title,
      message: text,
      action,
      dismissible,
      durationMs,
      updatedAt: Math.max(Date.now(), existing.updatedAt + 1),
    };
    toasts = toasts.map((entry) => (entry.id === existing.id ? updated : entry));
    emit();
    return existing.id;
  }
  const id = key ? `toast:${key}` : `toast:${++seq}`;
  const record: ToastRecord = {
    id,
    key,
    tone,
    title: options.title,
    message: text,
    action,
    dismissible,
    durationMs,
    updatedAt: Date.now(),
  };
  toasts = [...toasts, record];
  emit();
  return id;
}

const show = (message: string, options: ToastOptions = {}): string =>
  upsertToast(message, options, options.tone ?? 'info');

export const toast = {
  show,
  info: (message: string, options: Omit<ToastOptions, 'tone'> = {}): string =>
    upsertToast(message, options, 'info'),
  success: (message: string, options: Omit<ToastOptions, 'tone'> = {}): string =>
    upsertToast(message, options, 'success'),
  warning: (message: string, options: Omit<ToastOptions, 'tone'> = {}): string =>
    upsertToast(message, options, 'warning'),
  error: (message: string, options: Omit<ToastOptions, 'tone'> = {}): string =>
    upsertToast(message, options, 'error'),
  dismiss: (id: string): void => {
    if (!id) return;
    const next = toasts.filter((entry) => entry.id !== id);
    if (next.length === toasts.length) return;
    toasts = next;
    emit();
  },
  dismissKey: (key: string): void => {
    if (!key) return;
    const next = toasts.filter((entry) => entry.key !== key);
    if (next.length === toasts.length) return;
    toasts = next;
    emit();
  },
  dismissAll: (): void => {
    if (!toasts.length) return;
    toasts = [];
    emit();
  },
};

/** React hook for the ToastCenter (and tests/harnesses). */
export function useToasts(): ToastRecord[] {
  return useSyncExternalStore(subscribeToasts, getToastSnapshot, getToastSnapshot);
}

export default toast;
