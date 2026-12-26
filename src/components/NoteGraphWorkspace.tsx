import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ResizeHandle } from './ResizeHandle';
import './note-graph-workspace.css';

export type Arrangement = 'side-by-side' | 'stacked';
export type WorkspacePane = 'editor' | 'graph' | 'topics';
interface Preferences { arrangement: Arrangement; ratios: Record<Arrangement, number> }
export const NOTE_GRAPH_LAYOUT_KEY = 'prism_note_graph_layout';
export function readWorkspacePreferences(raw: string | null): Preferences {
  const defaults: Preferences = { arrangement: 'side-by-side', ratios: { 'side-by-side': 0.5, stacked: 0.5 } };
  try {
    const value = JSON.parse(raw ?? 'null');
    if (!value || typeof value !== 'object') return defaults;
    if (value.arrangement === 'stacked') defaults.arrangement = 'stacked';
    for (const key of ['side-by-side', 'stacked'] as const) {
      const ratio = value.ratios?.[key];
      if (typeof ratio === 'number' && Number.isFinite(ratio) && ratio > 0 && ratio < 1) defaults.ratios[key] = ratio;
    }
  } catch { /* Invalid or unavailable storage uses the default layout. */ }
  return defaults;
}

export interface WorkspacePaneControls {
  split: boolean;
  stacked: boolean;
  toggleArrangement: () => void;
  close: () => void;
}

const PANE_LABELS: Record<WorkspacePane, string> = {
  editor: 'Note pane',
  graph: 'Graph pane',
  topics: 'Topics pane',
};

const RESIZE_LABELS: Record<string, string> = {
  'editor+graph': 'Resize note and graph',
  'editor+topics': 'Resize note and topics',
  'graph+topics': 'Resize graph and topics',
};

export function NoteGraphWorkspace({
  editor,
  graph,
  topics,
  showEditor,
  showGraph,
  showTopics = false,
  onClose,
}: {
  editor: (controls: WorkspacePaneControls) => ReactNode;
  graph: (controls: WorkspacePaneControls) => ReactNode;
  /** Optional third pane so Topics can share the workspace with Notes or Graph. */
  topics?: (controls: WorkspacePaneControls) => ReactNode;
  showEditor: boolean;
  showGraph: boolean;
  showTopics?: boolean;
  onClose: (pane: WorkspacePane) => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  const [preferences, setPreferences] = useState(() => {
    try { return readWorkspacePreferences(localStorage.getItem(NOTE_GRAPH_LAYOUT_KEY)); }
    catch { return readWorkspacePreferences(null); }
  });
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [dragging, setDragging] = useState(false);
  const visible = [
    ...(showEditor ? ['editor' as const] : []),
    ...(showGraph ? ['graph' as const] : []),
    ...(showTopics ? ['topics' as const] : []),
  ];
  const split = visible.length > 1;
  const firstPane = visible[0];
  const stacked = preferences.arrangement === 'stacked';
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      setSize(previous => previous.width === width && previous.height === height ? previous : { width, height });
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  const available = Math.max(0, (stacked ? size.height : size.width) - 12);
  const minimum = Math.min(stacked ? 160 : 240, available / 2);
  const first = Math.max(minimum, Math.min(available - minimum, available * preferences.ratios[preferences.arrangement]));
  const save = (next: Preferences) => {
    setPreferences(next);
    try { localStorage.setItem(NOTE_GRAPH_LAYOUT_KEY, JSON.stringify(next)); } catch { /* Layout still works without persistence. */ }
  };
  const resized = (value: number): Preferences => ({ ...preferences, ratios: { ...preferences.ratios, [preferences.arrangement]: available ? value / available : 0.5 } });
  const reset = () => save({ ...preferences, ratios: { ...preferences.ratios, [preferences.arrangement]: 0.5 } });
  const toggleArrangement = () => save({ ...preferences, arrangement: stacked ? 'side-by-side' : 'stacked' });
  const controlsFor = (pane: WorkspacePane): WorkspacePaneControls => ({
    split,
    stacked,
    toggleArrangement,
    close: () => onClose(pane),
  });
  const editorControls = controlsFor('editor');
  const graphControls = controlsFor('graph');
  const topicsControls = controlsFor('topics');
  const resizeLabel = RESIZE_LABELS[visible.join('+')] ?? 'Resize panes';
  return <div ref={root} className="note-graph-workspace" hidden={visible.length === 0}
    data-arrangement={preferences.arrangement} data-split={split || undefined} data-resizing={dragging || undefined}
    data-panes={visible.join('+') || undefined}>
    <section key="editor" className="workspace-pane" data-workspace-pane="editor" aria-label={PANE_LABELS.editor} tabIndex={-1} hidden={!showEditor}
      style={{ flex: split && firstPane === 'editor' ? `0 0 ${first}px` : '1 1 0' }}>
      <div className="workspace-pane-content">{showEditor ? editor(editorControls) : null}</div>
    </section>
    {split && firstPane === 'editor' && (
      <ResizeHandle direction={stacked ? 'vertical' : 'horizontal'} label={resizeLabel} value={first} min={minimum} max={available - minimum}
        onResize={() => {}} onValueChange={value => { if (value !== first && available > minimum * 2) setPreferences(resized(value)); }} onResizeStart={() => setDragging(true)}
        onResizeEnd={(value, changed) => { setDragging(false); if (changed && available > minimum * 2) save(resized(value)); }} onReset={reset} />
    )}
    <section key="graph" className="workspace-pane" data-workspace-pane="graph" aria-label={PANE_LABELS.graph} tabIndex={-1} hidden={!showGraph}
      style={{ flex: split && firstPane === 'graph' ? `0 0 ${first}px` : '1 1 0' }}>
      <div className="workspace-pane-content">{showGraph ? graph(graphControls) : null}</div>
    </section>
    {split && firstPane === 'graph' && (
      <ResizeHandle direction={stacked ? 'vertical' : 'horizontal'} label={resizeLabel} value={first} min={minimum} max={available - minimum}
        onResize={() => {}} onValueChange={value => { if (value !== first && available > minimum * 2) setPreferences(resized(value)); }} onResizeStart={() => setDragging(true)}
        onResizeEnd={(value, changed) => { setDragging(false); if (changed && available > minimum * 2) save(resized(value)); }} onReset={reset} />
    )}
    {topics && (
      <section key="topics" className="workspace-pane" data-workspace-pane="topics" aria-label={PANE_LABELS.topics} tabIndex={-1} hidden={!showTopics}
        style={{ flex: '1 1 0' }}>
        <div className="workspace-pane-content">{showTopics ? topics(topicsControls) : null}</div>
      </section>
    )}
  </div>;
}
