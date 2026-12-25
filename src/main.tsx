import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { quantum, lineSpinner } from 'ldrs';
import App from './App.tsx';
import { ErrorBoundary } from './components/ErrorBoundary.tsx';
import { IngestionProvider } from './services/ingestionStore';
import { ChatLibraryProvider } from './services/chatLibrary';
import { DialogProvider } from './components/DialogProvider';
import './index.css';
import { GlisseTheme, SquircleFilter } from './components/glisse';
import './linker-test';

// Register the ldrs loading animations (web components) used by the splash
// screen and other loading states across the app.
quantum.register();
lineSpinner.register();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <GlisseTheme>
      <SquircleFilter />
      <ErrorBoundary fallbackTitle="Application Error">
        <IngestionProvider>
          <ChatLibraryProvider>
            <DialogProvider>
              <App />
            </DialogProvider>
          </ChatLibraryProvider>
        </IngestionProvider>
      </ErrorBoundary>
    </GlisseTheme>
  </StrictMode>
);
