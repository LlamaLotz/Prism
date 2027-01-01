// Mounts one real graph view with props a test can change while it is at rest.
//
// ?view=brain|3d|2d   which graph (default brain)
// ?nodes=N            ring of N notes (default 60)
// ?scene= ?mode=light|black ?pattern=   backdrop, theme and pattern
// ?rest=ms            shortens the wait before motion comes to rest
import { useMemo, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { GraphBrain3D } from '../../src/components/graph/GraphBrain3D';
import { GraphView3D } from '../../src/components/GraphView3D';
import { GraphView } from '../../src/components/GraphView';
import { RetrievalTraceOverlay } from '../../src/components/trace/RetrievalTraceOverlay';
import { AMBIENT } from '../../src/lib/ambient';
import type { BackdropScene } from '../../src/components/backdrop/scenes';
import type { TraceGlow } from '../../src/services/traceGlow';
import type { GraphLink, GraphNode } from '../../src/types';
import '../../src/index.css';

const query = new URLSearchParams(location.search);
if (query.has('rest')) Object.assign(AMBIENT, { restAfterMs: Number(query.get('rest')), easeMs: 300 });
const view = query.get('view') ?? 'brain';

const graph = (count: number) => {
  const id = (i: number) => `Note ${i}`;
  const nodes: GraphNode[] = Array.from({ length: count }, (_, i) => ({
    id: id(i), title: id(i), exists: true, linksCount: i % 10 === 0 ? 8 : 2,
  })) as GraphNode[];
  const links: GraphLink[] = Array.from({ length: count }, (_, i) => ({ source: id(i), target: id((i * 7 + 1) % count) })) as GraphLink[];
  return { nodes, links };
};

const glow = (): TraceGlow => ({
  nodes: new Map([0, 1, 2, 3].map((i) => [`Note ${i}`, {
    visited: true, selected: true, pruned: false, pending: false, score: 0.9, origin: i === 0, firing: i > 0,
  }])),
  links: new Map([['note 0|note 1', { visited: true, selectedPath: true, pending: false }]]),
  overlayNodes: [], overlayEdges: [], projectGraphIds: [], originId: 'Note 0', firingIds: [], matchedIds: [],
});

interface Settings {
  count: number;
  themeMode: 'dark' | 'light';
  size: number;
  nodeColor: string;
  trace: 'none' | 'running' | 'done';
  autoRotate: boolean;
  width: string;
  scene: BackdropScene | 'none';
  pureBlack: boolean;
}

function Fixture() {
  const [settings, setSettings] = useState<Settings>({
    count: Number(query.get('nodes') ?? 60),
    themeMode: query.get('mode') === 'light' ? 'light' : 'dark',
    size: 1,
    nodeColor: '#38BDF8',
    trace: 'none',
    autoRotate: false,
    width: '100%',
    scene: (query.get('scene') ?? 'none') as Settings['scene'],
    pureBlack: query.get('mode') === 'black',
  });
  const [data, setData] = useState(() => ({ count: settings.count, graph: graph(settings.count) }));
  if (data.count !== settings.count) setData({ count: settings.count, graph: graph(settings.count) });
  const [traceGlow, setGlow] = useState<{ on: boolean; glow: TraceGlow | null }>({ on: false, glow: null });
  const traced = settings.trace !== 'none';
  if (traceGlow.on !== traced) setGlow({ on: traced, glow: traced ? glow() : null });
  const projector = useRef<((id: string) => { x: number; y: number } | null) | null>(null);
  const [project] = useState(() => (id: string) => projector.current?.(id) ?? null);
  Object.assign(window, { graphSet: (next: Partial<Settings>) => setSettings((old) => ({ ...old, ...next })) });

  const backdrop = useMemo(
    () => settings.scene === 'none' ? null : {
      scene: settings.scene, dark: settings.themeMode === 'dark', pureBlack: settings.pureBlack, accent: '#38BDF8',
    },
    [settings.scene, settings.themeMode, settings.pureBlack],
  );
  const common = {
    backdrop,
    darkVariant: settings.pureBlack ? 'pure-black' as const : 'default' as const,
    graphData: data.graph,
    activeNote: null,
    onSelectNoteByTitle: () => {},
    themeMode: settings.themeMode,
    nodeColor: settings.nodeColor,
    traceRunning: settings.trace === 'running',
    autoRotateOnLoad: settings.autoRotate,
    backgroundPattern: (query.get('pattern') ?? 'solid') as 'solid' | 'grid' | 'mesh',
  };
  return (
    <div style={{ width: settings.width, height: '100%', display: 'flex' }}>
      {view === 'brain' ? (
        <GraphBrain3D {...common} traceGlow={traceGlow.glow} brainNodeSize={settings.size} brainDisplay="living" />
      ) : view === '3d' ? (
        <GraphView3D {...common} traceGlow={traceGlow.glow} />
      ) : (
        <GraphView
          {...common}
          traceGlow={traceGlow.glow}
          persistNodePositions={false}
          traceProjectorRef={projector}
          traceOverlay={traced ? (
            <RetrievalTraceOverlay
              mode="2d"
              overlayNodes={[]}
              overlayEdges={[]}
              projectTraceNode={project}
              projectGraphIds={['Note 0', 'Note 1']}
              originId="Note 0"
              firingIds={['Note 1']}
            />
          ) : null}
        />
      )}
    </div>
  );
}

createRoot(document.getElementById('root')!).render(<Fixture />);
