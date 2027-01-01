import { useEffect, useState, useSyncExternalStore, type ComponentType, type ReactNode } from 'react';
import { ErrorBoundary, ViewLoadError } from './ErrorBoundary';

interface LazyViewOptions<P> {
  title: string;
  /** Shown while the code loads; give it the size of the view. */
  fallback?: ReactNode;
  /** False while the view is closed: nothing is loaded or shown for it then. */
  wanted?: (props: P) => boolean;
  /** Dialogs: report a failure in a corner instead of inside the layout. */
  floating?: boolean;
}

/**
 * A view whose code is fetched on demand. Unlike React.lazy, a view that is
 * already loaded renders in the same commit, and a failed load offers a reload.
 */
export function lazyView<P extends object>(
  load: () => Promise<ComponentType<P>>,
  { title, fallback = null, wanted = () => true, floating }: LazyViewOptions<P>,
) {
  let view: ComponentType<P> | null = null;
  let loading: Promise<void> | null = null;
  const listeners = new Set<() => void>();
  const subscribe = (listener: () => void) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const snapshot = () => view;

  const preload = (): Promise<void> => loading ??= load().then(
    (loaded) => {
      view = loaded;
      listeners.forEach((listener) => listener());
    },
    (error) => {
      loading = null;
      throw error;
    },
  );

  function Pending() {
    const [error, setError] = useState<Error | null>(null);
    useEffect(() => { preload().catch((cause) => setError(new ViewLoadError(cause))); }, []);
    if (error) throw error;
    return <>{fallback}</>;
  }

  function View(props: P) {
    const Loaded = useSyncExternalStore(subscribe, snapshot);
    if (!Loaded && !wanted(props)) return null;
    return (
      <ErrorBoundary fallbackTitle={title} floating={floating}>
        {Loaded ? <Loaded {...props} /> : <Pending />}
      </ErrorBoundary>
    );
  }

  return Object.assign(View, { preload });
}
