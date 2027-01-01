import { quantum, lineSpinner } from 'ldrs';
import App from './App.tsx';
import { ErrorBoundary } from './components/ErrorBoundary.tsx';
import { IngestionProvider } from './services/ingestionStore';
import { ChatLibraryProvider } from './services/chatLibrary';
import { DialogProvider } from './components/DialogProvider';
import './index.css';
import { GlisseTheme, SquircleFilter } from './components/glisse';
import { splashStore } from './components/splashStore';

// Register the ldrs loading animations (web components) used by loading states
// across the app.
quantum.register();
lineSpinner.register();

export default function AppRoot() {
  return (
    <GlisseTheme>
      <SquircleFilter />
      {/* A crashed app never reports boot as done, so the splash must not wait. */}
      <ErrorBoundary fallbackTitle="Application Error" onError={splashStore.finish}>
        <IngestionProvider>
          <ChatLibraryProvider>
            <DialogProvider>
              <App />
            </DialogProvider>
          </ChatLibraryProvider>
        </IngestionProvider>
      </ErrorBoundary>
    </GlisseTheme>
  );
}
