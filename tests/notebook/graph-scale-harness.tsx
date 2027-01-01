// Large-vault graph fixture: mounts the real <GraphViewContainer/> against a
// mocked Tauri bridge that follows the graph commands of the IPC contract.
//
// ?nodes=N      vault size (default 20000)
// ?view=brain   3D Brain (default: 2D)
// ?bad-binary   the first get_graph_binary answer is unreadable
// ?stale        the first get_graph_nodes answer is stale
// ?slow-nodes   get_graph_nodes takes 800 ms
// ?hubs         every looked-up node is a folder hub
// ?folders=N    the vault has N folders
// ?real         with ?neighborhood: 500 notes in 488 folders under 11 top folders (999
//               nodes, 988 folder links) with the link counts of a real huge vault
// ?old-layout   saved positions an earlier build spread over tens of thousands of
//               pixels are in localStorage, and positions are saved again
// ?whole        the neighbourhood is complete (not truncated), notes in folders
// ?neighborhood=N  up to N neighbourhood notes, each in a folder of its own
// ?graph=N      the loaded graph of a small vault has N notes
// ?view=3d      regular 3D graph
// ?star=N       in the graph of ?graph, note 0 is linked to N notes, each later note to one of those
// ?active=N     note N of the large neighbourhood is open
// ?status       the background-jobs status panel is shown
import { useEffect, useState } from 'react';
import { ContextMenu } from '../../src/components/ContextMenu';
import {
  closeContextMenu,
  openContextMenu,
  resolveContextMenu,
  useContextMenuState,
} from '../../src/services/contextMenuBus';
import { createRoot } from 'react-dom/client';
import { GraphViewContainer } from '../../src/components/GraphViewContainer';
import { IngestionLogPanel } from '../../src/components/IngestionLogPanel';
import { IngestionProvider, useIngestion } from '../../src/services/ingestionStore';
import '../../src/index.css';

const query = new URLSearchParams(location.search);
const count = Number(query.get('nodes')) || 20_000;
const calls: Array<{ command: string; args: any }> = [];
const selected: string[] = [];
let version = 5;
let binaryRequests = 0;
let staleLeft = query.has('stale') ? 1 : 0;
Object.assign(window, { fixtureCalls: calls, fixtureSelected: selected });
const folders = Array.from({ length: Number(query.get('folders')) || 0 }, (_, i) => `Folder ${String(i).padStart(5, '0')}`);
// Below 10,000 notes the app hands the whole graph to the container.
const smallGraph = count > 10_000 ? { nodes: [], links: [] } : {
  nodes: ['Projects/Alpha', 'Projects/Bravo', 'Archive/Charlie'].map((path) => ({
    id: `${path}.md`, title: path.split('/')[1], exists: true, linksCount: 0,
  })),
  links: [],
};
const loaded = Number(query.get('graph')) || 0;
if (loaded) {
  const id = (i: number) => `Note ${String(i).padStart(5, '0')}.md`;
  smallGraph.nodes = Array.from({ length: loaded }, (_, i) => ({ id: id(i), title: query.get('titles') === 'short' ? `Idea ${i}` : `Note ${String(i).padStart(5, '0')}`, exists: true, linksCount: i < 20 ? loaded / 20 : 2 }));
  (smallGraph as { links: unknown[] }).links = Array.from({ length: loaded - 20 }, (_, i) => ({ source: id(i + 20), target: id((i + 20) % 20) }));
}
if (loaded && query.has('star')) {
  const id = (i: number) => `Note ${String(i).padStart(5, '0')}.md`;
  const star = Number(query.get('star'));
  (smallGraph as { links: unknown[] }).links = Array.from({ length: loaded - 1 }, (_, i) => ({ source: id(i + 1), target: id(i < star ? 0 : i + 1 - star) }));
}

// The backend's answer for a large neighbourhood: best notes first, one folder
// per note (the worst case for folder hubs), at most `maxNodes` of them.
// Full-vault link counts: one huge hub, a few big ones, 50 above 100, else 11.
const realLinks = (i: number) => (i === 0 ? 16_154 : i < 6 ? 5_000 : i < 50 ? 100 + i * 20 : 11);
// (?dense: 500 notes, some folders holding two, so 999 nodes with the hubs.)
const neighborhoodNote = (i: number) => {
  if (query.has('real')) return `Area ${(i % 488) % 11}/Folder ${String(i % 488).padStart(5, '0')}/Note ${i}.md`;
  const folder = query.has('dense') ? i % 459 : i;
  return `Area ${folder % 40}/Folder ${String(folder).padStart(5, '0')}/Note ${i}.md`;
};
function largeNeighborhood(maxNodes: number) {
  const length = Math.min(Number(query.get('neighborhood')), maxNodes, query.has('dense') || query.has('real') ? 500 : Infinity);
  return {
    version,
    totalNodes: count,
    totalLinks: count,
    truncated: true,
    hiddenTopics: 0,
    nodes: Array.from({ length }, (_, i) => ({ id: neighborhoodNote(i), title: `Note ${i}`, exists: true, linksCount: query.has('real') ? realLinks(i) : i < 20 ? 200 : 2 })),
    links: Array.from({ length: query.has('real') ? 0 : Math.max(0, length - 20) }, (_, i) => ({ source: neighborhoodNote(i + 20), target: neighborhoodNote((i + 20) % 20) })),
  };
}
const openNote = query.has('active') ? Number(query.get('active')) : null;
const activeNote = openNote === null ? null : {
  path: `/vault/${neighborhoodNote(openNote)}`,
  relativePath: neighborhoodNote(openNote),
  title: `Note ${openNote}`,
} as any;

// As if indexing moved the graph on: a new backend version reaches the app.
let showVersion = (_version: number) => {};
Object.assign(window, { fixtureBumpVersion: () => showVersion((version += 1)) });

function binaryGraph(): ArrayBuffer {
  const edges = count - 1;
  const domains = 64;
  const align4 = (value: number) => Math.ceil(value / 4) * 4;
  const length = 32 + edges * 8 + count * 8 + domains * 4 + align4(edges) + align4(count);
  const buffer = new ArrayBuffer(length);
  const view = new DataView(buffer);
  [...'PRG1'].forEach((char, i) => view.setUint8(i, char.charCodeAt(0)));
  view.setUint32(4, 1, true);
  view.setBigUint64(8, BigInt(version), true);
  view.setUint32(16, count, true);
  view.setUint32(20, edges, true);
  view.setUint32(24, domains, true);
  const source = new Uint32Array(buffer, 32, edges);
  const target = new Uint32Array(buffer, 32 + edges * 4, edges);
  for (let i = 0; i < edges; i += 1) {
    source[i] = i;
    target[i] = i + 1;
  }
  const degree = new Uint32Array(buffer, 32 + edges * 8, count);
  const domain = new Uint32Array(buffer, 32 + edges * 8 + count * 4, count);
  for (let i = 0; i < count; i += 1) {
    degree[i] = 2;
    domain[i] = i % domains;
  }
  return buffer;
}

async function invoke(command: string, args: any = {}) {
  calls.push({ command, args });
  switch (command) {
    case 'get_graph_neighborhood':
      if (query.has('slow-neighborhood')) await new Promise((resolve) => setTimeout(resolve, Number(query.get('slow-neighborhood'))));
      if (query.has('neighborhood')) {
        Object.assign(window, { fixtureAnsweredAt: performance.now() });
        return largeNeighborhood(args.maxNodes);
      }
      if (query.has('whole')) {
        return {
          version,
          totalNodes: count,
          totalLinks: 1,
          truncated: false,
          hiddenTopics: 0,
          nodes: ['Projects/Alpha', 'Projects/Bravo'].map((path) => ({ id: `${path}.md`, title: path.split('/')[1], exists: true, linksCount: 1 })),
          links: [{ source: 'Projects/Alpha.md', target: 'Projects/Bravo.md' }],
        };
      }
      return {
        version,
        totalNodes: count,
        totalLinks: count,
        truncated: true,
        hiddenTopics: 14,
        nodes: ['Alpha', 'Bravo', 'Charlie'].map((title) => ({ id: `${title}.md`, title, exists: true, linksCount: 2 })),
        links: [{ source: 'Alpha.md', target: 'Bravo.md' }],
      };
    case 'get_graph_binary':
      binaryRequests += 1;
      if (query.has('slow-binary')) await new Promise((resolve) => setTimeout(resolve, Number(query.get('slow-binary'))));
      return query.has('bad-binary') && binaryRequests === 1 ? new ArrayBuffer(48) : binaryGraph();
    case 'get_graph_nodes': {
      if (query.has('slow-nodes')) await new Promise((resolve) => setTimeout(resolve, 800));
      if (staleLeft > 0) {
        staleLeft -= 1;
        version += 1;
        return { stale: true, items: [] };
      }
      if (args.graphVersion !== version) return { stale: true, items: [] };
      return {
        stale: false,
        items: args.indices.map((index: number) => ({
          index,
          id: query.has('hubs') ? `folder:Area ${index}` : `Note ${index}.md`,
          path: `/vault/Note ${index}.md`,
          title: query.has('hubs') ? `Area ${index}` : `Note ${index}`,
          kind: query.has('hubs') ? 'folder' : 'note',
          exists: true,
          linksCount: 2,
        })),
      };
    }
    case 'find_graph_nodes':
      return {
        stale: false,
        items: (args.ids as string[]).flatMap((id) => {
          const hub = /^folder:Area (\d+)$/.exec(id);
          return hub ? [{ id, index: Number(hub[1]) }] : [];
        }),
      };
    default:
      return 0;
  }
}

let callbackId = 0;
Object.defineProperty(window, '__TAURI_EVENT_PLUGIN_INTERNALS__', { value: { unregisterListener: () => {} } });
Object.defineProperty(window, '__TAURI_INTERNALS__', {
  value: { invoke, transformCallback: () => ++callbackId, unregisterCallback: () => {} },
});
localStorage.clear();
if (query.has('old-layout')) {
  const ids = loaded
    ? smallGraph.nodes.map((n) => n.id)
    : Array.from({ length: 500 }, (_, i) => neighborhoodNote(i)).flatMap((id) => {
      const parts = id.split('/');
      return [id, `folder:${parts[0]}`, `folder:${parts[0]}/${parts[1]}`];
    });
  localStorage.setItem('prism_graph_positions', JSON.stringify(Object.fromEntries([...new Set(ids)].map((id, i) => {
    const radius = 5_000 + (i % 37) * 500;
    return [id, { x: 700 + radius * Math.cos(i * 2.4), y: 400 + radius * Math.sin(i * 2.4) }];
  }))));
}

// The app shell's part of the context menu: ask the panel, then show the menu.
function Menu() {
  const menu = useContextMenuState();
  useEffect(() => {
    const open = (event: MouseEvent) => {
      const target = event.target as Element;
      const region = target.closest('[data-region]')?.getAttribute('data-region');
      if (!region) return;
      const resolution = resolveContextMenu(region, event, target);
      if (resolution === 'native') return;
      event.preventDefault();
      if (resolution && resolution !== 'suppress') {
        openContextMenu({ x: event.clientX, y: event.clientY, ...resolution });
      } else {
        closeContextMenu();
      }
    };
    window.addEventListener('contextmenu', open);
    return () => window.removeEventListener('contextmenu', open);
  }, []);
  return menu ? <ContextMenu {...menu} onClose={closeContextMenu} /> : null;
}

function Fixture() {
  const [graphVersion, setGraphVersion] = useState(version);
  showVersion = setGraphVersion;
  return (
    <div style={{ height: '100%', display: 'flex' }}>
      <Menu />
      <GraphViewContainer
        graphData={smallGraph}
        folders={folders}
        vaultPath="/vault"
        vaultNoteCount={count}
        graphVersion={graphVersion}
        activeNote={activeNote}
        onSelectNoteByTitle={(id) => selected.push(id)}
        backgroundPattern="solid"
        themeMode={query.get('mode') === 'light' ? 'light' : 'dark'}
        defaultGraphMode={query.get('view') ? '3d' : '2d'}
        graph3dStyle={query.get('view') === '3d' ? 'regular' : 'brain'}
        persistNodePositions={query.has('old-layout')}
        autoRotateOnLoad={false}
        autoRotateSpeed={0.67}
        labelQuality="high"
        nodeColor="#38BDF8"
        themeStyle="industrial"
        themeMode="dark"
      />
    </div>
  );
}

function Status() {
  const { setHidden } = useIngestion();
  useEffect(() => setHidden(false), []);
  return <IngestionLogPanel />;
}

const root = createRoot(document.getElementById('root')!);
Object.assign(window, { fixtureUnmount: () => root.unmount() });
root.render(
  query.has('status') ? (
    <IngestionProvider>
      <Fixture />
      <Status />
    </IngestionProvider>
  ) : <Fixture />,
);
