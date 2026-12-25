import { useSyncExternalStore } from 'react';

/**
 * Prism's two visual archetypes. The root element carries exactly one of
 * `theme-gloss` (Liquid Gloss) or `theme-industrial` (Industrial Precision).
 */
export type ThemeArchetype = 'industrial' | 'gloss';

type Listener = () => void;

const listeners = new Set<Listener>();

let observer: MutationObserver | null = null;
let observedArchetype: ThemeArchetype | null = null;

/** Read the current archetype straight from the root element's class list. */
export function readThemeArchetype(): ThemeArchetype {
  if (typeof document === 'undefined' || !document.documentElement) return 'industrial';
  const root = document.documentElement;
  if (root.classList.contains('theme-gloss')) return 'gloss';
  if (root.classList.contains('theme-industrial')) return 'industrial';
  // Neither class is present (e.g. before App applies the theme): keep the
  // Industrial shell rather than flashing a Gloss icon set.
  return 'industrial';
}

function notifyIfChanged(): void {
  const next = readThemeArchetype();
  if (next === observedArchetype) return;
  observedArchetype = next;
  for (const listener of listeners) listener();
}

/**
 * One module-level observer for every icon in the app. Observers are only
 * attached while at least one component is subscribed, and are torn down when
 * the last subscriber unsubscribes.
 */
function subscribe(listener: Listener): () => void {
  listeners.add(listener);

  if (
    observer === null &&
    typeof MutationObserver !== 'undefined' &&
    typeof document !== 'undefined' &&
    document.documentElement
  ) {
    observedArchetype = readThemeArchetype();
    observer = new MutationObserver(notifyIfChanged);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class'],
    });
  }

  return () => {
    listeners.delete(listener);
    if (listeners.size === 0 && observer !== null) {
      observer.disconnect();
      observer = null;
      observedArchetype = null;
    }
  };
}

function getSnapshot(): ThemeArchetype {
  return readThemeArchetype();
}

function getServerSnapshot(): ThemeArchetype {
  return 'industrial';
}

/**
 * Reactive theme archetype shared by every icon. A single MutationObserver
 * watches `document.documentElement`'s `class` attribute, so there are zero
 * per-icon observers.
 */
export function useThemeArchetype(): ThemeArchetype {
  return useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot);
}
