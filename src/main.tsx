import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { quantum, lineSpinner } from 'ldrs';
import App from './App.tsx';
import { ErrorBoundary } from './components/ErrorBoundary.tsx';
import { IngestionProvider } from './services/ingestionStore';
import { ChatLibraryProvider } from './services/chatLibrary';
import { DialogProvider } from './components/DialogProvider';
import { IngestionLogWindow } from './components/IngestionLogWindow';
import './index.css';
import { GlisseTheme, SquircleFilter } from './components/glisse';

// Register the ldrs loading animations (web components) used by the splash
// screen and other loading states across the app.
quantum.register();
lineSpinner.register();

// Detached native OS ingestion log window opened via `open_ingestion_log_window`.
// Packaged Tauri builds inject `__PRISM_WINDOW__`; browser/query harnesses use
// the `?window=ingestion-log` query parameter.
const isIngestionLogWindow =
  (window as unknown as { __PRISM_WINDOW__?: string }).__PRISM_WINDOW__ === 'ingestion-log' ||
  new URLSearchParams(window.location.search).get('window') === 'ingestion-log';

// The linker smoke-test module uses Node builtins and is only for the main app.
if (!isIngestionLogWindow) void import('./linker-test');

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <GlisseTheme>
      <SquircleFilter />
      <ErrorBoundary fallbackTitle="Application Error">
        <IngestionProvider follower={isIngestionLogWindow}>
          {isIngestionLogWindow ? (
            <IngestionLogWindow />
          ) : (
            <ChatLibraryProvider>
              <DialogProvider>
                <App />
              </DialogProvider>
            </ChatLibraryProvider>
          )}
        </IngestionProvider>
      </ErrorBoundary>
    </GlisseTheme>
  </StrictMode>
);
