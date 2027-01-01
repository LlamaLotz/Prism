/**
 * Progress of the work the backend does on its own. It reports twice a second,
 * so it is kept here and read only by what shows it, never held in App.
 */
import { useSyncExternalStore } from 'react';
import type { EmbeddingProgress, IndexMaintenanceProgress } from '../types';

export interface VaultIndexingState {
  active: boolean;
  phase: string;
  processed: number;
  total: number;
  error: string | null;
}

export interface BackgroundProgress {
  indexing: VaultIndexingState;
  embedding: EmbeddingProgress | null;
  maintenance: IndexMaintenanceProgress | null;
}

let state: BackgroundProgress = {
  indexing: { active: false, phase: 'idle', processed: 0, total: 0, error: null },
  embedding: null,
  maintenance: null,
};
const listeners = new Set<() => void>();

const sameFields = (a: object | null, b: object | null) => {
  if (a === b) return true;
  if (!a || !b) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => (a as any)[key] === (b as any)[key]);
};

/** Takes a value or an updater, like a state setter. A report that says nothing new is dropped. */
export function setBackgroundProgress<K extends keyof BackgroundProgress>(
  key: K,
  next: BackgroundProgress[K] | ((previous: BackgroundProgress[K]) => BackgroundProgress[K]),
) {
  const value = typeof next === 'function' ? next(state[key]) : next;
  if (sameFields(state[key], value)) return;
  state = { ...state, [key]: value };
  listeners.forEach((listener) => listener());
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
};

/** The reader renders only when what `select` returns changes. */
export const useBackgroundProgress = <T,>(select: (progress: BackgroundProgress) => T): T =>
  useSyncExternalStore(subscribe, () => select(state));
