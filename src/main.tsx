// The first script: React and the splash only. Everything else is loaded once
// the splash's first frame is on screen (appRoot.tsx).
import { StrictMode, useCallback, useEffect, useRef, useState, type ComponentType } from 'react';
import { createRoot } from 'react-dom/client';
import { SplashShell } from './components/SplashShell';

/** Load the app even if no first frame has been reported by then. */
const FIRST_FRAME_CAP_MS = 250;
/** An app that has not arrived by then is not coming. */
const LOAD_LIMIT_MS = 15_000;

function Boot() {
  const [App, setApp] = useState<ComponentType | null>(null);
  const [failed, setFailed] = useState(false);
  const requested = useRef(false);

  const load = useCallback(() => {
    if (requested.current) return;
    requested.current = true;
    import('./appRoot').then(
      (module) => setApp(() => module.default),
      (error) => {
        console.error('The app could not be loaded:', error);
        setFailed(true);
      },
    );
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(load, FIRST_FRAME_CAP_MS);
    return () => window.clearTimeout(timer);
  }, [load]);

  useEffect(() => {
    if (App) return;
    const timer = window.setTimeout(() => setFailed(true), LOAD_LIMIT_MS);
    return () => window.clearTimeout(timer);
  }, [App]);

  if (failed && !App) {
    return (
      <div className="boot-error" role="alert">
        <h1>Prism could not start</h1>
        <p>Part of the app could not be loaded.</p>
        {/* A failed import stays failed for this page, so retry reloads it. */}
        <button type="button" onClick={() => window.location.reload()}>Retry</button>
      </div>
    );
  }
  return <SplashShell onFirstFrame={load}>{App && <App />}</SplashShell>;
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Boot />
  </StrictMode>
);
