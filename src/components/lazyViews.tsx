// Everything the first screen does not need. Each view is its own script,
// fetched when first shown or, at the latest, when the browser is idle after
// the splash.
import type { ComponentProps } from 'react';
import { lazyView } from './lazyView';
import { preload3D } from './graph/lazy3D';
import { withStableHandlers } from './stableHandlers';

const pane = <div className="flex-1 min-w-0 min-h-0 h-full w-full" aria-busy="true" />;

export const Editor = lazyView(async () => (await import('./Editor')).Editor, {
  title: 'Editor Component Crashed',
  fallback: pane,
});

export const GraphViewContainer = lazyView(
  async () => (await import('./GraphViewContainer')).GraphViewContainer,
  { title: 'The graph could not be displayed', fallback: pane },
);

export const TopicsView = lazyView(async () => (await import('./TopicsView')).TopicsView, {
  title: 'Topics could not be displayed',
  fallback: pane,
});

export const StudyWorkspace = lazyView(
  async () => withStableHandlers((await import('./study/StudyWorkspace')).StudyWorkspace),
  { title: 'Notebook encountered an error', fallback: pane },
);

type AssistantProps = ComponentProps<typeof import('./study/AssistantWorkspace').AssistantWorkspace>;

/** `wanted` is false while the panel is closed, so a start with it closed skips it. */
export const AssistantWorkspace = lazyView<AssistantProps & { wanted: boolean }>(
  async () => (await import('./study/AssistantWorkspace')).AssistantWorkspace,
  { title: 'The AI assistant could not be displayed', fallback: pane, wanted: (props) => props.wanted },
);

export const SettingsPage = lazyView(async () => (await import('./SettingsPage')).SettingsPage, {
  title: 'Settings could not be displayed',
  wanted: (props) => props.isOpen,
  floating: true,
});

export const IngestModal = lazyView(async () => (await import('./IngestModal')).IngestModal, {
  title: 'The import window could not be displayed',
  wanted: (props) => props.isOpen,
  floating: true,
});

export const BatchImportReview = lazyView(
  async () => (await import('./BatchImportReview')).BatchImportReview,
  { title: 'The import review could not be displayed', wanted: (props) => !!props.batch, floating: true },
);

export const ResearchDialog = lazyView(
  async () => (await import('./research/ResearchDialog')).default,
  { title: 'Research encountered an error', floating: true },
);

/** Loads the views one per idle period, so none of them delays input. */
export function preloadViewsWhenIdle(with3D: boolean): () => void {
  const queue = [Editor, AssistantWorkspace, SettingsPage, GraphViewContainer, StudyWorkspace, TopicsView, IngestModal, BatchImportReview]
    .map((view) => () => view.preload());
  if (with3D) queue.push(async () => preload3D());
  let handle = 0;
  const idle = (run: () => void) => window.requestIdleCallback
    ? window.requestIdleCallback(run, { timeout: 2000 })
    : window.setTimeout(run, 50);
  const next = () => {
    const load = queue.shift();
    // A failure is reported by the view itself when it is opened.
    if (load) void load().catch(() => {}).then(() => { handle = idle(next); });
  };
  handle = idle(next);
  return () => {
    queue.length = 0;
    (window.cancelIdleCallback ?? window.clearTimeout)(handle);
  };
}
