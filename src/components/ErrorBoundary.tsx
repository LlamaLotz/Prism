import React, { Component, ErrorInfo, ReactNode } from 'react';
import { reloadWhenSaved } from '../services/reloadApp';
import { createErrorDetails } from '../utils/errors';

/**
 * A part of the app whose script did not arrive. The page remembers a failed
 * import, so trying again means loading the page again.
 */
export class ViewLoadError extends Error {
  constructor(cause: unknown) {
    super('This part of Prism could not be loaded.', { cause });
  }
}

interface ErrorBoundaryProps {
  children: ReactNode;
  fallbackTitle?: string;
  /** Show the fallback in a corner, for dialogs that have no place in the layout. */
  floating?: boolean;
  onError?: () => void;
}

interface ErrorBoundaryState {
  hasError: boolean;
  error: Error | null;
  /** Why "Reload Prism" did not reload. */
  notReloaded?: string | null;
}

// Catches render/lifecycle errors in its subtree. Without one, a single
// component crash unmounts the whole React tree and leaves a blank screen;
// with it, the failing region shows a recoverable fallback instead.
export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  public state: ErrorBoundaryState = { hasError: false, error: null };

  public static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { hasError: true, error };
  }

  public componentDidCatch(error: Error, errorInfo: ErrorInfo) {
    console.error('Uncaught component error:', error, errorInfo);
    this.props.onError?.();
  }

  public render() {
    if (this.state.hasError) {
      const details = createErrorDetails(this.state.error, 'The component could not be displayed.');
      return (
        <div className={`p-6 bg-red-950/40 text-red-200 border border-red-500/30 rounded-lg m-4 select-text${this.props.floating ? ' fixed bottom-0 right-0 z-[1000] max-w-md backdrop-blur-md' : ''}`}>
          <h2 className="text-lg font-bold mb-2">
            {this.props.fallbackTitle || 'Component Crashed'}
          </h2>
          <p className="text-sm mb-2">{details.human}</p>
          <details className="text-sm font-mono bg-red-950/80 p-3 rounded border border-red-900/50 overflow-x-auto">
            <summary className="cursor-pointer font-sans text-xs">Raw error</summary>
            <pre className="mt-2 whitespace-pre-wrap">{details.raw}</pre>
          </details>
          {this.state.notReloaded && <p className="text-sm mt-3" role="status">{this.state.notReloaded}</p>}
          <button
            onClick={() => {
              if (this.state.error instanceof ViewLoadError) {
                void reloadWhenSaved().then((notReloaded) => this.setState({ notReloaded }));
              } else this.setState({ hasError: false, error: null });
            }}
            className="mt-4 px-3 py-1.5 bg-red-800 hover:bg-red-700 text-white rounded text-xs font-semibold transition-colors"
          >
            {this.state.error instanceof ViewLoadError ? 'Reload Prism' : 'Reset Component'}
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}