import { useSyncExternalStore } from 'react';

/**
 * Lightweight shared state for pointer-based source dragging. HTML5 drag
 * events carry the payload in `dataTransfer`; this store lets the sidebar's
 * pointer-drag fallback highlight the notebook's drop zone and lets the drop
 * zone clear feedback when a drag ends anywhere.
 */
export interface SourceDragState {
  active: boolean;
  paths: string[];
  overDropZone: boolean;
}

let snapshot: SourceDragState = { active: false, paths: [], overDropZone: false };
const listeners = new Set<() => void>();

function publish(next: SourceDragState) {
  snapshot = next;
  for (const listener of listeners) listener();
}

export const sourceDrag = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  },
  getSnapshot() {
    return snapshot;
  },
  begin(paths: string[]) {
    const unique = Array.from(new Set(paths.filter(Boolean)));
    if (!unique.length) return;
    publish({ active: true, paths: unique, overDropZone: snapshot.overDropZone });
  },
  hover(over: boolean) {
    if (!snapshot.active || snapshot.overDropZone === over) return;
    publish({ ...snapshot, overDropZone: over });
  },
  end() {
    if (!snapshot.active && !snapshot.overDropZone) return;
    publish({ active: false, paths: [], overDropZone: false });
  },
};

export function useSourceDrag(): SourceDragState {
  return useSyncExternalStore(sourceDrag.subscribe, sourceDrag.getSnapshot, sourceDrag.getSnapshot);
}
