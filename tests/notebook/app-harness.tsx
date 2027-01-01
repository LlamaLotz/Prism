// Full-application composition fixture. Renders the real <App/> with the same
// provider stack as src/main.tsx against a mocked Tauri bridge, so Notebook and
// the AI sidebar are exercised as they actually ship (App applies the theme
// classes from settings, builds the model picker from the provider registry and
// mounts StudyWorkspace and the assistant together). No production code is mocked.
import { StrictMode, useEffect } from 'react';
import { createRoot } from 'react-dom/client';
import App from '../../src/App';
import { SplashShell } from '../../src/components/SplashShell';
import { ErrorBoundary } from '../../src/components/ErrorBoundary';
import { DialogProvider } from '../../src/components/DialogProvider';
import { IngestionProvider, useIngestion } from '../../src/services/ingestionStore';
import { ChatLibraryProvider } from '../../src/services/chatLibrary';
import type { AppSettings } from '../../src/types';
import '../../src/index.css';

const query = new URLSearchParams(location.search);
const calls: Array<{ command: string; args: any }> = [];

const sources = [
  { id: 's1', title: 'திருக்குறள் · Virtue and learning', path: 'Literature/திருக்குறள்.md', text: 'Selected Tamil source.', hash: 'h1', missing: false },
  { id: 's2', title: 'Testing fundamentals', path: 'Computer Science/Testing.md', text: 'Tests verify behavior.', hash: 'h2', missing: false },
];
let collections = [
  { id: 'c1', title: 'Learning across disciplines', sourceIds: ['s1', 's2'], revision: 1 },
  { id: 'c2', title: 'அறத்துப்பால் · A deliberately long notebook title for multilingual study', sourceIds: ['s1'], revision: 1 },
];
if (query.has('empty')) collections = [];
// Vault filesystem fixtures for the sidebar's note/folder actions. Two notes
// share a title across folders so move-collision handling is exercisable.
let vaultFiles = [
  { path: '/vault/Research/Field notes.md', relativePath: 'Research/Field notes.md', name: 'Field notes.md', title: 'Field notes', updatedAt: 1 },
  { path: '/vault/Drafts/Field notes.md', relativePath: 'Drafts/Field notes.md', name: 'Field notes.md', title: 'Field notes', updatedAt: 1 },
  { path: '/vault/Loose.md', relativePath: 'Loose.md', name: 'Loose.md', title: 'Loose', updatedAt: 1 },
];
let vaultFolders = ['Research', 'Drafts'];
let topicGroupsFixture: [string, [string, string][]][] = [
  ['research', [['/vault/A/Note.md', 'Note'], ['/vault/Loose.md', 'Loose']]],
  ['loose', [['/vault/Loose.md', 'Loose']]],
];
if (query.has('longtopics')) {
  topicGroupsFixture.push([
    'a-really-long-topic-tag-that-should-truncate-inside-its-pill-without-overflowing-into-count',
    [['/vault/Loose.md', 'Loose']],
  ]);
}
if (query.has('stress-titles')) {
  const longAscii = 'Supercalifragilisticexpialidocious'.repeat(2) + 'X'.repeat(12);
  const longArabic = 'العربيةالطويلةجدامنأجلاختبارالتخطيط'.repeat(2);
  const longCjk = '日本語のとても長いタイトル'.repeat(4) + '漢字'.repeat(16);
  const longTamil = 'தமிழ்மிகநீளமானதலைப்பு'.repeat(4);
  const longNames = [longAscii, longArabic, longCjk, longTamil];
  const stressNotes = longNames.map((title, index) => {
    const folder = index % 2 === 0 ? 'Research' : 'Drafts';
    return {
      path: `/vault/${folder}/${title}.md`,
      relativePath: `${folder}/${title}.md`,
      name: `${title}.md`,
      title,
      updatedAt: 1,
    };
  });
  vaultFiles = [...stressNotes, ...vaultFiles];
  vaultFolders = [...vaultFolders, longAscii];
  topicGroupsFixture = [
    ...longNames.map(
      (tag, index) => [tag, [[stressNotes[index].path, tag]]] as [string, [string, string][]],
    ),
    ...topicGroupsFixture,
  ];
  collections = [{ ...collections[0], title: `${longArabic} · ${longAscii}` }, ...collections.slice(1)];
}
if (query.has('empty')) { vaultFiles = []; vaultFolders = []; }
let extraResolvableNotes: Array<{ path: string; relativePath: string; name: string; title: string; updatedAt: number }> = [];
if (query.has('duptopics')) {
  const dupNotes = [
    { path: '/vault/A/Shared.md', relativePath: 'A/Shared.md', name: 'Shared.md', title: 'Shared', updatedAt: 1 },
    { path: '/vault/B/Shared.md', relativePath: 'B/Shared.md', name: 'Shared.md', title: 'Shared', updatedAt: 1 },
  ];
  vaultFiles = [...vaultFiles, ...dupNotes];
  vaultFolders = [...vaultFolders, 'A', 'B'];
  topicGroupsFixture = [
    ...topicGroupsFixture,
    ['dups', [[dupNotes[0].path, 'Shared'], [dupNotes[1].path, 'Shared']]],
  ];
}
if (query.has('unloaded') || query.has('unloadedrelated')) {
  extraResolvableNotes.push(
    { path: '/vault/Archive/Hidden Note.md', relativePath: 'Archive/Hidden Note.md', name: 'Hidden Note.md', title: 'Hidden Note', updatedAt: 1 },
  );
}
if (query.has('titlematches')) {
  const count = Math.max(3, Math.min(200, Number(query.get('titlematches')) || 3));
  for (let index = 2; index < count; index += 1) {
    const label = `Field notes ${index + 1}`;
    extraResolvableNotes.push({
      path: `/vault/Archive/${label}.md`,
      relativePath: `Archive/${label}.md`,
      name: `${label}.md`,
      title: 'Field notes',
      updatedAt: 1,
    });
  }
}
if (query.has('rootdup')) {
  vaultFiles = [
    ...vaultFiles,
    { path: '/vault/Shared.md', relativePath: 'Shared.md', name: 'Shared.md', title: 'Shared', updatedAt: 1 },
    { path: '/vault/Folder/Shared.md', relativePath: 'Folder/Shared.md', name: 'Shared.md', title: 'Shared', updatedAt: 1 },
  ];
  vaultFolders = [...vaultFolders, 'Folder'];
}
if (query.has('manytopics')) {
  const many: [string, [string, string][]][] = [];
  for (let index = 0; index < 240; index += 1) {
    const tag = `topic-${String(index).padStart(3, '0')}`;
    many.push([tag, [[`/vault/Many/Note ${index}.md`, `Note ${index}`]]]);
  }
  many.push([
    'big',
    Array.from({ length: 260 }, (_, index) => {
      const label = `Entry ${String(index).padStart(3, '0')}`;
      return [`/vault/Big/${label}.md`, label] as [string, string];
    }),
  ]);
  topicGroupsFixture = many;
}
if (query.has('source-chooser')) {
  sources.push(
    { id: 's3', title: 'Thiruvalluvar', path: 'Literature/Thiruvalluvar.md', text: 'Thiruvalluvar source.', hash: 'h3', missing: false },
    { id: 's4', title: 'Loose', path: 'Loose.md', text: 'Loose source.', hash: 'h4', missing: false },
  );
  collections = [{ id: 'c1', title: 'Learning across disciplines', sourceIds: ['s1'], revision: 1 }];
  vaultFiles = [
    { path: '/vault/Literature/திருக்குறள்.md', relativePath: 'Literature/திருக்குறள்.md', name: 'திருக்குறள்.md', title: 'திருக்குறள் · Virtue and learning', updatedAt: 1 },
    { path: '/vault/Literature/Thiruvalluvar.md', relativePath: 'Literature/Thiruvalluvar.md', name: 'Thiruvalluvar.md', title: 'Thiruvalluvar', updatedAt: 1 },
    { path: '/vault/Computer Science/Testing.md', relativePath: 'Computer Science/Testing.md', name: 'Testing.md', title: 'Testing fundamentals', updatedAt: 1 },
    { path: '/vault/Loose.md', relativePath: 'Loose.md', name: 'Loose.md', title: 'Loose', updatedAt: 1 },
  ];
  vaultFolders = ['Literature', 'Computer Science'];
}
if (query.has('websource')) {
  const webSource = {
    id: 'web:1',
    title: 'Saved web page',
    path: 'https://example.com/page',
    text: 'Captured web page text.',
    hash: 'hweb',
    missing: false,
    kind: 'web',
    url: 'https://example.com/page',
  };
  sources.push(webSource);
  const target = collections.find(collection => collection.id === 'c1');
  if (target && !target.sourceIds.includes('web:1')) target.sourceIds.push('web:1');
}
if (query.has('manynotebooks')) {
  collections = [
    ...collections,
    ...Array.from({ length: 12 }, (_, index) => ({
      id: `nb${index + 3}`,
      title: `Study notebook ${String(index + 3).padStart(2, '0')}`,
      sourceIds: [],
      revision: 1,
    })),
  ];
}
const normalizeFixtureSourceId = (id: string) =>
  /^(note|web|doc):/.test(String(id ?? '')) ? String(id) : `note:${id}`;
if (query.has('mixed-ids')) {
  const idMap: Record<string, string> = {
    s1: '2f1c8a9e-1d4b-4c7e-9a51-111111111111',
    s2: '7b3e2c4d-5f6a-4b8c-9d0e-222222222222',
    s3: '9c4d3e5f-6a7b-4c9d-8e1f-333333333333',
    s4: '1e5f4a6b-7c8d-4e0f-9a2b-444444444444',
  };
  const mapId = (id: string) => idMap[id] ?? id;
  for (const source of sources) source.id = mapId(source.id);
  for (const collection of collections) {
    if (collection.id === 'c1') {
      // Mixed shape: one legacy bare uuid and one persisted note:<uuid>.
      collection.sourceIds = [`note:${mapId('s1')}`, mapId('s2')];
    } else {
      collection.sourceIds = collection.sourceIds.map(mapId);
    }
  }
}
if (query.has('paged-sources')) {
  // Simulate a paged note index: only the first note is returned by `notes`,
  // while sourceIdsForPaths can still resolve the rest for visible rows.
  collections = [{ id: 'c1', title: 'Learning across disciplines', sourceIds: ['s1', 's4'], revision: 1 }];
}
// Recently deleted, as the backend answers it. `?trash=N` starts with N
// entries; `?trash-error` fails the first read.
const trash: Array<{ item: any; files: typeof vaultFiles; folders: string[] }> = [];
let trashSeq = 0;
let trashFailures = query.has('trash-error') ? 1 : 0;
const moveToTrash = (kind: 'note' | 'folder', relativePath: string) => {
  const inside = (path: string) => kind === 'note' ? path === relativePath : path.startsWith(`${relativePath}/`);
  const files = vaultFiles.filter((file) => inside(file.relativePath));
  const folders = kind === 'folder' ? vaultFolders.filter((folder) => folder === relativePath || inside(folder)) : [];
  vaultFiles = vaultFiles.filter((file) => !files.includes(file));
  vaultFolders = vaultFolders.filter((folder) => !folders.includes(folder));
  const name = relativePath.split('/').pop()!;
  const item = {
    id: `t${++trashSeq}`, originalPath: relativePath, title: kind === 'note' ? name.replace(/\.md$/, '') : name,
    deletedAt: Math.floor(Date.now() / 1000), kind, noteCount: files.length, size: 1200,
  };
  trash.unshift({ item, files, folders });
  return structuredClone(item);
};
for (let index = 0; index < Number(query.get('trash') ?? 0); index += 1) {
  trash.push({
    item: {
      id: `old${index}`, originalPath: `Archive/Old note ${index + 1}.md`, title: `Old note ${index + 1}`,
      deletedAt: 1_750_000_000 - index, kind: 'note', noteCount: 1, size: 2048 + index,
    },
    files: [], folders: [],
  });
}
const vaultTwoFiles = [
  { path: '/vault2/Research/Two.md', relativePath: 'Research/Two.md', name: 'Two.md', title: 'Two', updatedAt: 1 },
];
const vaultTwoFolders = ['Research'];
let pendingVaultOneFolderResolvers: Array<() => void> = [];
if (query.has('huge-folder')) {
  vaultFolders = ['Big'];
  vaultFiles = Array.from({ length: 24_000 }, (_, index) => {
    const title = `Note ${String(index + 1).padStart(5, '0')}`;
    return {
      path: `/vault/Big/${title}.md`,
      relativePath: `Big/${title}.md`,
      name: `${title}.md`,
      title,
      updatedAt: 1,
    };
  });
}
if (query.has('many-root-notes')) {
  vaultFolders = [];
  vaultFiles = Array.from({ length: 3_000 }, (_, index) => {
    const title = `Note ${String(index + 1).padStart(5, '0')}`;
    return {
      path: `/vault/${title}.md`,
      relativePath: `${title}.md`,
      name: `${title}.md`,
      title,
      updatedAt: 1,
    };
  });
}
// `many-folders=N`: N folders with one note each, all expanded by default.
if (query.has('many-folders')) {
  const count = Math.max(1, Number(query.get('many-folders')) || 3000);
  vaultFolders = Array.from({ length: count }, (_, index) => `Folder ${String(index + 1).padStart(5, '0')}`);
  vaultFiles = vaultFolders.map((folder, index) => {
    const title = `Deep ${String(index + 1).padStart(5, '0')}`;
    return { path: `/vault/${folder}/${title}.md`, relativePath: `${folder}/${title}.md`, name: `${title}.md`, title, updatedAt: 1 };
  });
}
// `scroll-tree`: 5,400 notes in six folders, each folder one page.
if (query.has('scroll-tree')) {
  vaultFolders = Array.from({ length: 6 }, (_, index) => `Shelf ${index + 1}`);
  vaultFiles = vaultFolders.flatMap((folder, shelf) => Array.from({ length: 900 }, (_, index) => {
    const title = `Page ${shelf + 1}-${String(index + 1).padStart(4, '0')}`;
    return { path: `/vault/${folder}/${title}.md`, relativePath: `${folder}/${title}.md`, name: `${title}.md`, title, updatedAt: 1 };
  }));
}
// Folder page requests (not the root's) that are running at the same time.
const folderPageLoad = { running: 0, peak: 0 };
Object.assign(window, { fixtureFolderPageLoad: folderPageLoad });
let readFailuresLeft = query.has('readfail') ? 2 : query.has('readfail-once') ? 1 : 0;
let sourceIdsFailuresLeft = query.has('source-fail-first') ? 1 : 0;
let topicFailActive = query.has('topicfail');
const artifacts = query.has('empty') ? [] : [{
  id: 'a1', collectionId: 'c1', kind: 'flashcards' as const, title: 'Thirukkural structure', version: 1,
  parentId: null, snapshotId: 'snap', created: 1700000000,
  body: { cards: [{ id: 'f1', front: 'What are the three main sections?', back: 'Virtue, wealth, and love.', sourceIds: ['s1'] }] },
}, ...(query.has('podcastartifact') ? [{
  id: 'podcast-artifact', collectionId: 'c1', kind: 'podcast' as const, title: 'Learning podcast', version: 1,
  parentId: null, snapshotId: 'snap', created: 1700000100,
  body: { transcript: 'Host: Welcome to the learning show.' },
}] : [])];
const snapshot = { id: 'snap', sources, context: sources.map(s => s.text).join('\n'), excerpts: false, created: 1 };

// Query drives the *settings* the app boots with, so the theme classes are
// applied by App's own effect rather than by the fixture.
const settings = {
  vaultPath: '/vault',
  appearance: {
    themeStyle: query.get('theme') || 'industrial',
    themeMode: query.get('mode') || 'dark',
    appIcon: query.get('appicon') || '',
    darkVariant: query.has('pure-black') ? 'pure-black' : (query.get('darkVariant') || query.get('variant') || 'default'),
    liquidGlassOpacity: 0.93,
    glossEffects: query.get('effects') || 'balanced',
    backgroundEnvironment: query.get('bg') || 'none',
    graphBackdrop: query.get('graphbackdrop') || undefined,
    // 'notebook' composes the library; any other page composes the AI sidebar
    // (App hides the sidebar on the Notebook page, which owns its own chat).
    startupView: query.get('view') || 'notebook',
    aiPanelOpenOnStart: true,
    sidebarCollapsedOnStart: false,
    graph3dStyle: query.get('graph3d') || 'regular',
    brainDisplay: query.get('braindisplay') || 'living',
  },
  linking: { backfillOnVaultOpen: query.has('slow-backfill'), autoLinkOnSave: query.has('autolink') },
  ...(query.has('slowsave') ? { editor: { autosaveDebounceMs: 60_000 } } : {}),
  system: { watchVault: false, syncH1OnStartup: query.has('h1-sync'), versionRetentionDays: 0 },
  omniRoute: { provider: 'fixture', apiKey: 'fixture-key', baseUrl: 'https://fixture.example/v1', model: 'default-model', temperature: 0.7, injectUserProfile: false, userProfile: '' },
  models: {
    privacy: 'ask_before_cloud',
    idleSeconds: 300,
    routes: {},
    providers: [
      { id: 'm1', name: 'Fixture model', config: { provider: 'openai', baseUrl: 'https://fixture.example/v1', model: 'fixture-1' }, capabilities: ['generation'] },
      { id: 'm2', name: 'Other model', config: { provider: 'openai', baseUrl: 'https://fixture.example/v1', model: 'fixture-2' }, capabilities: ['generation'] },
    ],
  },
} as unknown as AppSettings;

if (query.has('no-vault')) settings.vaultPath = '';

// ?windows: a Windows vault. Like the real backend, every absolute path it
// hands out uses backslashes, and a file is found only under that form.
const windowsRoot = 'C:\\Users\\me\\vault';
const windowsPath = (relative: string) => `${windowsRoot}\\${relative.replace(/\//g, '\\')}`;
if (query.has('windows')) {
  settings.vaultPath = windowsRoot;
  vaultFiles = vaultFiles.map((file) => ({ ...file, path: windowsPath(file.relativePath) }));
}

// ?unconfigured models a fresh install: no provider, endpoint or model was ever
// chosen, so the assistant must present "None" instead of a hidden default.
if (query.has('unconfigured')) {
  settings.omniRoute.provider = '';
  settings.omniRoute.apiKey = '';
  settings.omniRoute.baseUrl = '';
  settings.omniRoute.model = '';
  if (settings.models) settings.models.providers = [];
}
if (query.has('gemini')) {
  settings.omniRoute.provider = 'google';
  settings.omniRoute.apiKey = 'fixture-only-key';
  settings.omniRoute.baseUrl = 'https://generativelanguage.googleapis.com/v1beta/openai/';
  settings.omniRoute.model = 'gemini-2.5-flash';
}
if (query.has('credential')) {
  settings.omniRoute.provider = 'google';
  settings.omniRoute.apiKey = '';
  settings.omniRoute.credentialRef = 'oauth:google:fixture';
  settings.omniRoute.baseUrl = 'https://generativelanguage.googleapis.com/v1beta/openai/';
  settings.omniRoute.model = 'gemini-2.5-flash';
}

const noteContents: Record<string,string> = {};
if (query.has('h1-sync')) {
  noteContents['/vault/Research/Field notes.md'] = '# Wrong heading\n\nBody text\n';
}
let localQwenInstalled = query.has('qwen-ready');
let localQwenRunning = false;
let localQwenTier = 'qwen3.5-9b';
const customFontsFixture: Array<{ id: string; family: string; fileName: string; format: 'ttf' | 'otf' | 'woff2'; sizeBytes: number }> =
  query.has('custom-font')
    ? [{ id: 'font_fixture1', family: 'Fixture Sans', fileName: 'FixtureSans.ttf', format: 'ttf', sizeBytes: 48210 }]
    : [];
const documentId = 'a'.repeat(64);
// Research sessions by id. A spec seeds saved ones and changes the running one.
const researchSessions: Record<string, any> = {};
let researchRuns = 0;
const urlNotes: Record<string, string> = {};
let webMcpInstalled = query.has('ws-ready');
let webMcpEnabled = query.has('ws-ready');
let webMcpRunning = query.has('ws-ready');
let annotationFile = JSON.parse(localStorage.getItem('fixture-annotations') || 'null') || { version: 1, documentId, revision: 0, entries: [] };

// ---- Offline structure command fixtures ---------------------------------
// These mocks mirror the contract shapes closely enough to exercise the real
// UI without a bundled model. Query flags:
//   ?structure-model=ready|missing|invalid|unavailable  (default missing)
//   ?structure-error=status|inspect|format|plan
//   ?structure-error-code=EXACT_PREFIX
const structureModelState = query.get('structure-model') || 'missing';
const structureErrorTarget = query.get('structure-error');
const structureErrorCode = query.get('structure-error-code');

function failStructureCommand(target: string, fallbackCode: string) {
  if (structureErrorTarget === target) {
    throw new Error(`${structureErrorCode || fallbackCode}: fixture ${target} failure`);
  }
}

function headingText(text: string) {
  return text.trim().replace(/^#{1,6}\s*/, '').replace(/\s*#+\s*$/, '').trim();
}

function fixtureStructureInspect(request: any) {
  failStructureCommand('inspect', 'LIMIT');
  const title = String(request?.title ?? 'Note');
  const content = String(request?.content ?? '').replace(/\r\n/g, '\n').replace(/\r/g, '\n');
  const lines = content.split('\n');
  const blocks: any[] = [];
  let inFence = false;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!line.trim()) continue;
    const trimmed = line.trimStart();
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      const marker = trimmed[0];
      const start = i;
      inFence = true;
      i++;
      while (i < lines.length) {
        if (lines[i].trimStart().startsWith(marker.repeat(3))) {
          inFence = false;
          break;
        }
        i++;
      }
      blocks.push({
        id: `b${blocks.length}`,
        kind: 'code',
        level: null,
        text: lines.slice(start, Math.min(i + 1, lines.length)).join('\n'),
        startLine: start + 1,
        endLine: Math.min(i + 1, lines.length),
      });
      continue;
    }
    if (inFence) continue;

    const heading = line.match(/^(#{1,6})\s+/);
    if (heading) {
      blocks.push({
        id: `b${blocks.length}`,
        kind: 'heading',
        level: heading[1].length,
        text: line,
        startLine: i + 1,
        endLine: i + 1,
      });
      continue;
    }

    const start = i;
    i++;
    while (
      i < lines.length &&
      lines[i].trim() &&
      !/^(#{1,6})\s+/.test(lines[i]) &&
      !lines[i].trimStart().startsWith('```') &&
      !lines[i].trimStart().startsWith('~~~')
    ) {
      i++;
    }
    i--;
    blocks.push({
      id: `b${blocks.length}`,
      kind: 'paragraph',
      level: null,
      text: lines.slice(start, i + 1).join('\n'),
      startLine: start + 1,
      endLine: i + 1,
    });
  }

  const limit = Number(request?.maxBlocks ?? 5000);
  if (blocks.length > limit) {
    throw new Error(`LIMIT: structure inspection found ${blocks.length} blocks (limit ${limit})`);
  }

  const outline: any[] = [];
  const stack: any[] = [];
  for (const block of blocks) {
    for (const node of stack) node.endBlock = block.id;
    if (block.kind !== 'heading') continue;
    const node = {
      id: block.id,
      title: headingText(block.text) || 'Untitled heading',
      level: block.level,
      startBlock: block.id,
      endBlock: block.id,
      children: [] as any[],
    };
    while (stack.length > 0 && stack[stack.length - 1].level >= node.level) stack.pop();
    if (stack.length > 0) stack[stack.length - 1].children.push(node);
    else outline.push(node);
    stack.push(node);
  }

  const counts: Record<number, number> = {};
  for (const block of blocks) {
    if (block.kind === 'heading') counts[block.level] = (counts[block.level] ?? 0) + 1;
  }
  const splitOptions: any[] = [];
  for (let level = 1; level <= 6; level++) {
    const count = counts[level] ?? 0;
    if (count === 0) continue;
    splitOptions.push({
      mode: 'headings',
      level,
      sections: count,
      label: `Heading ${level} · ${count} section${count === 1 ? '' : 's'}`,
    });
  }
  const paragraphBlocks = blocks.filter((block) => block.kind !== 'heading').length;
  const chunks = blocks.length > 0 ? Math.max(1, Math.ceil(paragraphBlocks / 2)) : 0;
  if (chunks > 0) {
    splitOptions.push({
      mode: 'paragraph',
      level: null,
      sections: chunks,
      label: `Paragraph chunks · ${chunks} section${chunks === 1 ? '' : 's'}`,
    });
  }
  splitOptions.push({ mode: 'semantic', level: null, sections: 0, label: 'Semantic · local embeddings' });
  splitOptions.push({ mode: 'topics', level: null, sections: 0, label: 'Topics · local model' });

  const warnings: string[] = [];
  if (Object.keys(counts).length === 0) {
    warnings.push('No headings found; topic analysis or paragraph chunks are required.');
  }
  if (blocks.length === 0) warnings.push('The note has no content blocks.');

  return { title, blocks, outline, splitOptions, warnings };
}

function fixturePreviewFormat(request: any) {
  failStructureCommand('format', 'LIMIT');
  const content = String(request?.content ?? '').replace(/\r\n/g, '\n').replace(/\r/g, '\n');
  const title = String(request?.title ?? '').trim() || 'Note';
  const generateHeadings = !!request?.generateHeadings;
  const frontmatterMatch = content.match(/^---\n[\s\S]*?\n---\n+/);
  const frontmatter = frontmatterMatch?.[0] ?? '';
  const body = content.slice(frontmatter.length);
  const out: string[] = [];
  let inFence = false;

  for (const rawLine of body.split('\n')) {
    const line = rawLine.replace(/[ \t]+$/, '');
    const trimmed = line.trimStart();
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      inFence = !inFence;
      out.push(line);
      continue;
    }
    if (inFence) {
      out.push(line);
      continue;
    }
    const match = line.match(/^(#{1,6})[ \t]*(.*?)[ \t]*#*[ \t]*$/);
    if (!match) {
      out.push(line);
      continue;
    }
    const text = match[2].trim();
    if (match[1].length === 1 && text.toLowerCase() === title.toLowerCase()) continue;
    const level = match[1].length === 1 ? 2 : match[1].length;
    out.push(`${'#'.repeat(level)}${text ? ` ${text}` : ''}`);
  }

  const normalizedBody = out.join('\n').replace(/\n{3,}/g, '\n\n').trim();
  const standardContent = `${frontmatter}# ${title}\n${normalizedBody ? `\n${normalizedBody}\n` : ''}`;

  // Opt-in semantic pass: stand in for EmbeddingGemma by inserting an H2 at
  // paragraph boundaries (blocks that aren't headings/code/lists).
  let generatedHeadings = 0;
  let semanticUsed = false;
  let contentOut = standardContent;
  const warnings: string[] = [];
  if (generateHeadings) {
    const blocks = normalizedBody ? normalizedBody.split(/\n{2,}/) : [];
    const withHeadings: string[] = [];
    blocks.forEach((block, index) => {
      const trimmed = block.trim();
      const isParagraph =
        !!trimmed &&
        !/^#{1,6}[ \t]/.test(trimmed) &&
        !/^(`{3,}|~{3,})/.test(trimmed) &&
        !/^([-*+]|\d+[.)])[ \t]/.test(trimmed) &&
        !trimmed.startsWith('>') &&
        !trimmed.startsWith('|');
      if (isParagraph && index > 0) {
        generatedHeadings += 1;
        withHeadings.push(`## Generated Section ${generatedHeadings}`);
      }
      withHeadings.push(block);
    });
    if (generatedHeadings > 0) {
      semanticUsed = true;
      const withHeadingBody = withHeadings.join('\n\n');
      contentOut = `${frontmatter}# ${title}\n${withHeadingBody ? `\n${withHeadingBody}\n` : ''}`;
    } else {
      warnings.push(
        'No section boundaries were found, so standard safe formatting was applied without generated headings.'
      );
    }
  }

  return {
    content: contentOut,
    changed: contentOut !== content,
    outline: fixtureStructureInspect({ title, content: contentOut }).outline,
    warnings,
    generatedHeadings,
    semanticUsed,
  };
}

function fixtureParagraphStarts(blocks: any[], targetChars: number) {
  const starts = [0];
  let chars = 0;
  for (let i = 0; i < blocks.length; i++) {
    const length = blocks[i].text.length;
    if (i > 0 && chars + length > targetChars) {
      starts.push(i);
      chars = 0;
    }
    chars += length + 2;
  }
  if (starts.length === 1 && blocks.length > 1) starts.push(Math.floor(blocks.length / 2));
  return starts;
}

function fixturePlanSplit(request: any) {
  failStructureCommand('plan', 'INVALID_OUTPUT');
  const title = String(request?.title ?? 'Note');
  const content = String(request?.content ?? '');
  const inspection = fixtureStructureInspect({ title, content });
  const blocks = inspection.blocks;
  if (blocks.length === 0) throw new Error('INVALID_INPUT: the note has no content');

  const requestedMode = String(request?.mode ?? 'auto');
  const targetChars = Number(request?.targetChars ?? 6000);
  const headingsAt = (level: number) =>
    blocks.map((block, index) => (block.kind === 'heading' && block.level === level ? index : -1)).filter((index) => index >= 0);
  const usableHeadingLevel = [2, 1, 3, 4, 5, 6].find((level) => headingsAt(level).length >= 2) ?? null;

  let mode = requestedMode;
  let level: number | null = null;
  let starts: number[] = [];
  let modelUsed = false;
  let semanticUsed = false;
  const warnings: string[] = [];

  if (requestedMode === 'headings') {
    level = Number(request?.level ?? 0);
    starts = headingsAt(level);
    if (starts.length < 2) {
      throw new Error(`INVALID_INPUT: found ${starts.length} H${level} sections; need at least two`);
    }
  } else if (requestedMode === 'topics') {
    if (usableHeadingLevel) {
      mode = 'topics';
      level = usableHeadingLevel;
      starts = headingsAt(level);
      warnings.push('Usable headings found; using the deterministic heading split instead of the local model.');
    } else if (structureModelState !== 'ready') {
      throw new Error('MODEL_UNAVAILABLE: fixture structure model is not staged');
    } else {
      mode = 'topics';
      level = 2;
      starts = fixtureParagraphStarts(blocks, targetChars);
      modelUsed = true;
      warnings.push('Local model proposed section boundaries; review the preview before applying.');
    }
  } else if (requestedMode === 'semantic') {
    // Local embeddings never depend on the LFM structure model. Existing
    // headings stay authoritative; otherwise stand in for EmbeddingGemma with
    // paragraph boundaries and report that embeddings ran.
    if (usableHeadingLevel) {
      mode = 'semantic';
      level = usableHeadingLevel;
      starts = headingsAt(usableHeadingLevel);
      warnings.push('Usable headings found; using the deterministic heading split instead of local embeddings.');
    } else {
      mode = 'semantic';
      starts = fixtureParagraphStarts(blocks, targetChars);
      semanticUsed = true;
      warnings.push('Local embeddings proposed section boundaries; review the preview before applying.');
    }
  } else if (requestedMode === 'paragraph') {
    mode = 'paragraph';
    starts = fixtureParagraphStarts(blocks, targetChars);
  } else {
    if (usableHeadingLevel) {
      mode = 'auto';
      level = usableHeadingLevel;
      starts = headingsAt(level);
    } else {
      mode = 'paragraph';
      starts = fixtureParagraphStarts(blocks, targetChars);
    }
  }

  if (starts.length < 2) {
    throw new Error('INVALID_INPUT: not enough content blocks to split');
  }

  const existingFileNames = new Set(
    (request?.existingPaths ?? []).map((path: string) =>
      (path.split(/[\\/]/).pop() ?? '').toLowerCase()
    )
  );
  const used = new Set<string>();
  const sections = starts.map((start, index) => {
    const end = index + 1 < starts.length ? starts[index + 1] - 1 : blocks.length - 1;
    const first = blocks[start];
    const sectionTitle =
      first.kind === 'heading' ? headingText(first.text) || `Section ${index + 1}` : `Section ${index + 1}`;
    let fileName =
      sectionTitle
        .replace(/[<>:"/\\|?*\u0000-\u001f]/g, '')
        .replace(/[. ]+$/g, '')
        .trim()
        .slice(0, 80) || 'Section';
    let candidate = fileName;
    let n = 2;
    while (used.has(candidate.toLowerCase()) || existingFileNames.has(`${candidate}.md`.toLowerCase())) {
      candidate = `${fileName}-${n++}`;
    }
    fileName = candidate;
    used.add(fileName.toLowerCase());

    const bodyBlocks = blocks.slice(start + (first.kind === 'heading' ? 1 : 0), end + 1);
    const sectionBody = bodyBlocks.map((block) => block.text).join('\n\n');
    return {
      title: sectionTitle,
      fileName,
      content: `# ${sectionTitle}\n\n> Part of [[${title}]] · Section ${index + 1} of ${starts.length}\n\n${sectionBody}\n`,
      startBlock: blocks[start].id,
      endBlock: blocks[end].id,
    };
  });

  const intro = blocks
    .slice(0, starts[0])
    .map((block) => block.text)
    .join('\n\n');
  const parentContent = `${intro ? `${intro}\n\n` : ''}## Sections\n\n${sections
    .map((section) => `- [[${section.title}]]`)
    .join('\n')}\n`;
  const plan = {
    mode,
    level,
    modelUsed,
    semanticUsed,
    parentContent,
    sections,
    warnings,
    stats: {
      blocks: blocks.length,
      sections: sections.length,
      modelMs: modelUsed ? 123 : 0,
      embeddingMs: semanticUsed ? 12 : 0,
      embeddingModel: semanticUsed ? 'embeddinggemma-300m-q8' : '',
    },
  };
  (window as any).fixtureStructurePlan = plan;
  return plan;
}

Object.assign(window, { fixtureCalls: calls, fixtureSettings: settings, fixtureNoteContents: noteContents });
Object.defineProperty(window, '__TAURI_EVENT_PLUGIN_INTERNALS__', { value: { unregisterListener: () => {} } });
const eventCallbacks: Record<number, (event: any) => void> = {};
const eventHandlers: Record<string, Set<number>> = {};
let callbackId = 0;
// While `fixtureHoldWrites` is set, a save reaches the disk only when the spec
// releases it, and fails when the spec says so.
const heldWrites: Array<{ path: string; content: string; release: () => void; fail: (message?: string) => void }> = [];
const streamedSaves = new Map<string, { path: string; text: string }>();
let streamedSaveCount = 0;
const writeFixtureNote = (path: string, content: string) => {
  if (!(window as any).fixtureHoldWrites) { noteContents[path] = content; return null; }
  return new Promise<null>((resolve, reject) => heldWrites.push({
    path,
    content,
    release: () => { noteContents[path] = content; resolve(null); },
    fail: (message = 'database is locked') => reject(new Error(message)),
  }));
};
Object.assign(window, { fixtureHeldWrites: heldWrites });
// A spec changes a note's revision to make it "changed outside the app".
type FixtureVersion = { note_path: string; version_id: number | null; content: string; created_at: string };
const fixtureVersions = (): FixtureVersion[] => ((window as any).fixtureVersions ??= []);
/** The line patch the backend makes, for the small texts of the fixtures. */
const fixturePatch = (from: string, to: string): string => {
  if (from === to) return '';
  const a = from.split('\n');
  const b = to.split('\n');
  const common = a.map(() => 0).concat(0).map(() => new Array<number>(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      common[i][j] = a[i] === b[j] ? common[i + 1][j + 1] + 1 : Math.max(common[i + 1][j], common[i][j + 1]);
    }
  }
  const out: string[] = [];
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) { out.push(` ${a[i]}`); i++; j++; }
    else if (i < a.length && (j >= b.length || common[i + 1][j] >= common[i][j + 1])) out.push(`-${a[i++]}`);
    else out.push(`+${b[j++]}`);
  }
  return out.join('\n');
};
const revisionOf = (path: string): string => (window as any).fixtureRevisions?.[path] ?? 'fixture-1';
const addResearchNote = (relativePath: string) => {
  const name = relativePath.split('/').pop()!;
  vaultFiles = [...vaultFiles, { path: `/vault/${relativePath}`, relativePath, name, title: name.replace(/\.md$/, ''), updatedAt: 2 }];
  vaultFolders = [...new Set([...vaultFolders, 'Researched Sources', relativePath.slice(0, relativePath.lastIndexOf('/'))])];
  noteContents[`/vault/${relativePath}`] = `# ${name.replace(/\.md$/, '')}\n\nSaved from research.\n`;
  return relativePath;
};
const emitEvent = (event: string, payload: unknown) => {
  for (const id of eventHandlers[event] ?? []) eventCallbacks[id]?.({ event, id, payload });
};
let graphVersion = 1;
const normalizeFixtureRel = (value: unknown) =>
  String(value ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
const fixtureParentFolder = (path: string) => {
  const rel = normalizeFixtureRel(path);
  const slash = rel.lastIndexOf('/');
  return slash >= 0 ? rel.slice(0, slash) : '';
};
const fixtureFoldersWithDescendants = (files = vaultFiles, folders = vaultFolders) => {
  const set = new Set<string>();
  const addChain = (rel: string) => {
    const parts = normalizeFixtureRel(rel).split('/').filter(Boolean);
    let acc = '';
    for (const part of parts) {
      acc = acc ? `${acc}/${part}` : part;
      set.add(acc);
    }
  };
  for (const folder of folders) addChain(folder);
  for (const file of files) {
    const parent = fixtureParentFolder(file.relativePath ?? file.path);
    if (parent) addChain(parent);
  }
  return Array.from(set).sort((a, b) => a.localeCompare(b));
};
const fixtureFolderEntries = (files = vaultFiles, folders = vaultFolders) => {
  const allFolders = fixtureFoldersWithDescendants(files, folders);
  const folderSet = new Set(allFolders);
  const countByParent = (paths: string[]) => paths.reduce(
    (counts, path) => counts.set(fixtureParentFolder(path), (counts.get(fixtureParentFolder(path)) ?? 0) + 1),
    new Map<string, number>(),
  );
  const childFolders = countByParent(allFolders);
  const childNotes = countByParent(files.map((file) => file.relativePath ?? file.path));
  return allFolders
    .map((relativePath) => {
      const parentRelativePath = fixtureParentFolder(relativePath);
      const name = relativePath.split('/').pop() ?? relativePath;
      const directFolderCount = childFolders.get(relativePath) ?? 0;
      const directNoteCount = childNotes.get(relativePath) ?? 0;
      return {
        relativePath,
        parentRelativePath,
        name,
        directFolderCount,
        directNoteCount,
        directItemCount: directFolderCount + directNoteCount,
      };
    })
    .filter((entry) => folderSet.has(entry.relativePath));
};
// Large-vault graph gating. `graph-gate`: each vault is activated only when the
// test releases it. `graph-scale`: the vault reports 20,000 notes.
// `graph-reconciling`: the first root answer does not know the size yet.
let graphBackendVault = query.has('graph-gate') ? null : '/vault';
let graphReconcilingLeft = query.has('graph-reconciling') ? 1 : 0;
const graphLoads: Array<{ command: string; backend: string | null }> = [];
const graphGates: Array<() => void> = [];
Object.assign(window, {
  fixtureGraphLoads: graphLoads,
  fixtureActivateVault: () => graphGates.splice(0).forEach((release) => release()),
});
// `open-vault`: a backend with `open_vault`; like the real one it answers
// VAULT_CHANGED for any vault it has not opened and refuses a request that a
// newer one has replaced. `open-gate`: opening waits for fixtureReleaseOpens.
// `open-missing`: the folder cannot be opened. `first-index`: the size is
// unknown until fixtureFinishIndex.
let openedVault: string | null = null;
let latestOpen = 0;
let indexRunning = query.has('first-index');
const openGates: Array<() => void> = [];
const fixtureOpenVault = async (args: any) => {
  const requested = String(args.vaultPath ?? '');
  const sequence = Number(args.sequence ?? latestOpen + 1);
  latestOpen = Math.max(latestOpen, sequence);
  if (query.has('open-gate')) await new Promise<void>((resolve) => openGates.push(resolve));
  if (query.has('open-missing')) throw new Error('Vault folder does not exist or is not a directory');
  if (sequence !== latestOpen) throw new Error('SUPERSEDED: A newer vault was opened');
  openedVault = requested;
  return { vaultPath: requested };
};
Object.assign(window, {
  fixtureOpenedVault: () => openedVault,
  fixturePendingOpens: () => openGates.length,
  // Newest first: the order a backend thread pool may produce.
  fixtureReleaseOpens: () => openGates.splice(0).reverse().forEach((release) => release()),
  fixtureFinishIndex: () => {
    indexRunning = false;
    emitEvent('vault-tree-resync', { vaultPath: openedVault, revision: 1, graphVersion, reason: 'bulk' });
  },
});
const fixtureSnapshot = async (args: any) => {
  const requestedVault = String(args.vaultPath ?? '').replace(/\\/g, '/').replace(/\/+$/, '');
  if (query.has('open-vault') && openedVault !== requestedVault) {
    throw new Error('VAULT_CHANGED: The requested vaultPath does not match the active vault.');
  }
  if (indexRunning) {
    return { totalNotes: 0, totalFolders: 0, indexedFromCache: false, reconciling: true, graphVersion, folders: [], notes: [], nextOffset: null, nextCursor: null };
  }
  const isVaultTwo = requestedVault === '/vault2';
  const files = isVaultTwo ? vaultTwoFiles : vaultFiles;
  const foldersList = isVaultTwo ? vaultTwoFolders : vaultFolders;
  const parent = normalizeFixtureRel(args.parentRelativePath);
  if (query.has('graph-gate') && graphBackendVault !== requestedVault) {
    await new Promise<void>((resolve) => graphGates.push(resolve));
    graphBackendVault = requestedVault;
  }
  if (graphReconcilingLeft > 0 && parent === '') {
    graphReconcilingLeft -= 1;
    return { totalNotes: 0, totalFolders: 0, indexedFromCache: false, reconciling: true, graphVersion, folders: [], notes: [], nextOffset: null, nextCursor: null };
  }
  const limit = Math.min(5000, Math.max(1, Number(args.limit ?? 500) || 500));
  let offset = Math.max(0, Number(args.offset ?? 0) || 0);
  const cursor = typeof args.cursor === 'string' && args.cursor.startsWith('mock:')
    ? Number(args.cursor.slice('mock:'.length))
    : null;
  if (cursor !== null && Number.isFinite(cursor)) offset = Math.max(0, cursor);
  if (query.has('vault-switch') && !isVaultTwo && parent === 'Research') {
    await new Promise<void>((resolve) => pendingVaultOneFolderResolvers.push(resolve));
  }
  if (query.has('slow-folders') && !isVaultTwo && parent !== '') {
    await new Promise<void>((resolve) => setTimeout(resolve, 700));
  }
  const allNotes = files
    .filter((file) => fixtureParentFolder(file.relativePath ?? file.path) === parent)
    .map((file) => ({
      path: file.path,
      relativePath: normalizeFixtureRel(file.relativePath ?? file.path),
      title: file.title,
      updatedAt: file.updatedAt ?? 1,
    }))
    .sort((a, b) => a.title.toLowerCase().localeCompare(b.title.toLowerCase()) || a.path.localeCompare(b.path));
  const page = allNotes.slice(offset, offset + limit);
  const hasMore = offset + limit < allNotes.length;
  const folders = fixtureFolderEntries(files, foldersList);
  return {
    totalNotes: query.has('graph-scale') ? 20_000 : files.length,
    totalFolders: folders.length,
    indexedFromCache: true,
    reconciling: false,
    graphVersion,
    folders: parent === '' && offset === 0 ? folders : [],
    notes: page,
    nextOffset: hasMore ? offset + limit : null,
    nextCursor: hasMore ? `mock:${offset + limit}` : null,
  };
};
const fixtureSourceForPath = (path: string) => {
  const wanted = normalizeFixtureRel(path).toLowerCase();
  return sources.find((source) => normalizeFixtureRel(source.path).toLowerCase() === wanted);
};
const fixtureResolveNoteRefs = (args: any) => {
  const requestedVault = String(args.vaultPath ?? '').replace(/\\/g, '/').replace(/\/+$/, '');
  const isVaultTwo = requestedVault === '/vault2';
  const files = isVaultTwo ? vaultTwoFiles : [...vaultFiles, ...extraResolvableNotes];
  const rootRel = isVaultTwo ? 'vault2' : 'vault';
  const fromPath = normalizeFixtureRel(String(args.fromPath ?? '').replace(/^\/+/, ''));
  const fromRel = fromPath.startsWith(`${rootRel}/`) ? fromPath.slice(rootRel.length + 1) : fromPath;
  const fromFolder = fixtureParentFolder(fromRel);
  const targets = Array.isArray(args.targets) ? args.targets as string[] : [];
  if (targets.length > 1000) {
    throw new Error(`LIMIT: resolve_note_refs accepts at most 1000 targets (got ${targets.length})`);
  }
  return targets.map((queryText) => {
    // Lets a spec stand in for a resolver tie-break the simple fixture lacks.
    const override = (window as any).fixtureResolveOverride?.[String(queryText).toLowerCase()];
    if (override) return { query: String(queryText), exists: true, ...override };
    if (query.has('bulklinks') && /^bulk \d+$/i.test(String(queryText).trim())) {
      const label = String(queryText).trim();
      return { query: label, exists: true, path: `/vault/Bulk/${label}.md`, relativePath: `Bulk/${label}.md`, title: label };
    }
    const raw = normalizeFixtureRel(String(queryText ?? '').replace(/^\/+/, ''));
    const absolute = raw.toLowerCase();
    const relInput = absolute.startsWith(`${rootRel}/`) ? raw.slice(rootRel.length + 1) : raw;
    const relLower = relInput.toLowerCase();
    const stem = relLower.replace(/\.md$/i, '');
    const match = (file: typeof files[number]) => {
      const rel = normalizeFixtureRel(file.relativePath ?? file.path).toLowerCase();
      const abs = normalizeFixtureRel(file.path).toLowerCase();
      return abs === absolute || rel === relLower || rel.replace(/\.md$/i, '') === stem;
    };
    let file = files.find(match);
    if (!file) {
      const suffixMatches = files.filter((candidate) => {
        const rel = normalizeFixtureRel(candidate.relativePath ?? candidate.path).toLowerCase();
        return rel.endsWith(`/${relLower}`) || rel.replace(/\.md$/i, '').endsWith(`/${stem}`);
      });
      file = suffixMatches.length === 1 ? suffixMatches[0] : suffixMatches.find((candidate) =>
        fixtureParentFolder(normalizeFixtureRel(candidate.relativePath ?? candidate.path)) === fromFolder);
    }
    if (!file) {
      const base = stem.split('/').pop() ?? stem;
      const titleMatches = files.filter((candidate) =>
        String(candidate.title ?? '').toLowerCase() === base ||
        normalizeFixtureRel(candidate.relativePath ?? candidate.path).replace(/\.md$/i, '').split('/').pop()?.toLowerCase() === base);
      const sameFolder = titleMatches.filter((candidate) =>
        fixtureParentFolder(normalizeFixtureRel(candidate.relativePath ?? candidate.path)) === fromFolder);
      file = sameFolder.length === 1 ? sameFolder[0] : (titleMatches.length === 1 ? titleMatches[0] : sameFolder[0] ?? titleMatches[0]);
    }
    if (file) {
      const relativePath = normalizeFixtureRel(file.relativePath ?? file.path);
      return {
        query: String(queryText ?? ''),
        exists: true,
        path: file.path,
        relativePath,
        title: file.title,
      };
    }
    const fallbackRel = relInput ? (relInput.toLowerCase().endsWith('.md') ? relInput : `${relInput}.md`) : '';
    return {
      query: String(queryText ?? ''),
      exists: false,
      path: fallbackRel ? `/${rootRel}/${fallbackRel}` : raw,
      relativePath: fallbackRel || raw,
      title: fallbackRel.split('/').pop()?.replace(/\.md$/i, '') || String(queryText ?? ''),
    };
  });
};
Object.assign(window, {
  fixtureEmit: emitEvent,
  fixtureSeedResearch: (rows: any[]) => { for (const row of rows) researchSessions[row.sessionId] = structuredClone(row); },
  fixtureResearchPatch: (id: string, patch: any) => { Object.assign(researchSessions[id], structuredClone(patch)); },
  fixtureAddResolvable: (note: typeof extraResolvableNotes[number]) => {
    extraResolvableNotes.push(structuredClone(note));
  },
  fixtureSetTopicGroups: (next: typeof topicGroupsFixture) => { topicGroupsFixture = structuredClone(next); },
  fixtureTopicGroups: () => structuredClone(topicGroupsFixture),
  fixtureEventCount: (event: string) => eventHandlers[event]?.size ?? 0,
  fixtureVaultFiles: () => structuredClone(vaultFiles),
  fixtureSetVaultFiles: (next: typeof vaultFiles) => { vaultFiles = structuredClone(next); },
  fixtureAddSource: (source: typeof sources[number]) => {
    sources.push(structuredClone(source));
  },
  fixtureReleaseVaultOne: () => {
    for (const resolve of pendingVaultOneFolderResolvers) resolve();
    pendingVaultOneFolderResolvers = [];
  },
  fixtureRecoverTopics: () => {
    topicFailActive = false;
  },
});
Object.defineProperty(window, '__TAURI_INTERNALS__', {
  value: {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
    convertFileSrc: (handle: string) => handle === 'fixture-image' ? '/tests/fixtures/research.png' : '/tests/fixtures/research.pdf',
    transformCallback: (callback: (event: any) => void) => {
      const id = ++callbackId;
      eventCallbacks[id] = callback;
      return id;
    },
    unregisterCallback: (id: number) => { delete eventCallbacks[id]; },
    invoke: async (command: string, args: any = {}) => {
      calls.push({ command, args });
      // A spec names the commands that fail.
      const failing = (window as any).fixtureFail?.[command];
      if (failing) throw new Error(failing);
      if (command === 'plugin:event|listen') {
        const { event, handler } = args as { event: string; handler: number };
        (eventHandlers[event] ??= new Set()).add(handler);
        return handler;
      }
      if (command === 'plugin:event|unlisten') {
        const { event, eventId } = args as { event: string; eventId: number };
        eventHandlers[event]?.delete(eventId);
        return;
      }
      if (command.startsWith('plugin:')) return command.endsWith('is_maximized') ? false : null;
      // Like the real backend: nothing about chats or jobs before a vault is open.
      if (query.has('open-vault') && openedVault === null && ['list_chat_sessions', 'list_knowledge_jobs', 'list_approvals'].includes(command)) {
        throw new Error('Open a vault first');
      }
      switch (command) {
        case 'research_asset': return { handle: 'fixture-image', name: 'research.png', mime: 'image/png', size: 68, documentId: null };
        case 'research_open_pdf': return { handle: 'fixture-pdf', name: 'research.pdf', mime: 'application/pdf', size: (await (await fetch('/tests/fixtures/research.pdf')).arrayBuffer()).byteLength, documentId };
        case 'research_read': return (await (await fetch('/tests/fixtures/research.pdf')).arrayBuffer()).slice(args.offset, args.offset + args.length);
        case 'research_annotations': return structuredClone(annotationFile);
        case 'research_save_annotations': {
          if ((window as any).fixtureDelayAnnotationSave) await new Promise<void>(resolve => { (window as any).fixtureFinishAnnotationSave = resolve; });
          if ((window as any).fixtureAnnotationConflict) throw new Error('CONFLICT: Annotations changed');
          if (args.expectedRevision !== annotationFile.revision) throw new Error('CONFLICT');
          annotationFile = { ...annotationFile, revision: annotationFile.revision + 1, entries: structuredClone(args.entries) };
          localStorage.setItem('fixture-annotations', JSON.stringify(annotationFile));
          return structuredClone(annotationFile);
        }
        case 'write_file': return await writeFixtureNote(args.filePath, args.content);
        case 'delete_file': {
          const file = vaultFiles.find((entry) => entry.path === args.filePath);
          return file ? moveToTrash('note', file.relativePath) : null;
        }
        case 'delete_folder': return moveToTrash('folder', args.relativePath);
        case 'list_trash':
          if (trashFailures-- > 0) throw new Error('Recently deleted could not be read: access is denied');
          return trash.map((entry) => structuredClone(entry.item));
        case 'restore_trash_item': {
          const at = trash.findIndex((entry) => entry.item.id === args.id);
          if (at < 0) throw new Error('That item is not in Recently deleted');
          const [{ item, files, folders }] = trash.splice(at, 1);
          vaultFiles = [...vaultFiles, ...files];
          vaultFolders = [...vaultFolders, ...folders];
          return { path: `/vault/${item.originalPath}`, relativePath: item.originalPath, title: item.title, kind: item.kind };
        }
        case 'delete_trash_item': trash.splice(trash.findIndex((entry) => entry.item.id === args.id), 1); return null;
        case 'empty_trash': trash.length = 0; return null;
        case 'begin_note_save': {
          if (args.expectedRevision !== revisionOf(args.path)) {
            throw new Error('CONFLICT: Note changed externally. Reload before saving.');
          }
          const id = `save-${++streamedSaveCount}`;
          streamedSaves.set(id, { path: args.path, text: '' });
          return id;
        }
        case 'append_note_save': streamedSaves.get(args.id)!.text += args.text; return null;
        case 'finish_note_save': {
          const saving = streamedSaves.get(args.id)!;
          await writeFixtureNote(saving.path, saving.text);
          return revisionOf(saving.path);
        }
        case 'get_vault_tree_snapshot': {
          if (!args.parentRelativePath) return await fixtureSnapshot(args);
          folderPageLoad.peak = Math.max(folderPageLoad.peak, ++folderPageLoad.running);
          try { return await fixtureSnapshot(args); }
          finally { folderPageLoad.running -= 1; }
        }
        case 'resolve_note_refs': return fixtureResolveNoteRefs(args);
        case 'select_folder': return (window as any).fixtureNextFolder ?? (query.has('vault-switch') ? '/vault2' : null);
        case 'open_vault': return query.has('open-vault') ? await fixtureOpenVault(args) : null;
        case 'get_graph_version':
          if (query.has('no-graph-version')) throw new Error('unknown command');
          return graphVersion;
        case 'get_graph_neighborhood':
          graphLoads.push({ command, backend: graphBackendVault });
          return { version: graphVersion, totalNodes: 20_000, totalLinks: 0, truncated: true, hiddenTopics: 0, nodes: [{ id: `${graphBackendVault}/Note.md`, title: 'Note', exists: true, linksCount: 0 }], links: [] };
        case 'get_embedding_progress': return { state: 'idle', embeddedNotes: 0, totalNotes: vaultFiles.length, failedNotes: 0, reason: null };
        case 'backfill_embeddings': return query.has('slow-backfill') ? new Promise(() => {}) : 0;
        case 'duplicate_note': {
          const sourcePath = String(args.sourcePath ?? '').replace(/\\/g, '/');
          const source = vaultFiles.find((file) => file.path === sourcePath || file.relativePath === sourcePath || normalizeFixtureRel(file.path) === normalizeFixtureRel(sourcePath));
          if (!source) throw new Error(`NOT_FOUND: ${sourcePath}`);
          const rel = normalizeFixtureRel(source.relativePath ?? source.path);
          const slash = rel.lastIndexOf('/');
          const folder = slash >= 0 ? rel.slice(0, slash) : '';
          const fileName = slash >= 0 ? rel.slice(slash + 1) : rel;
          const stem = fileName.replace(/\.md$/i, '');
          const exists = (candidateStem: string) => vaultFiles.some((file) => {
            const fileRel = normalizeFixtureRel(file.relativePath ?? file.path);
            const computed = folder ? `${folder}/${candidateStem}.md` : `${candidateStem}.md`;
            return fileRel.toLowerCase() === computed.toLowerCase();
          });
          let title = `${stem} copy`;
          let suffix = 2;
          while (exists(title)) title = `${stem} copy ${suffix++}`;
          const relativePath = folder ? `${folder}/${title}.md` : `${title}.md`;
          const path = `/vault/${relativePath}`;
          const content = typeof args.content === 'string'
            ? args.content
            : (noteContents[source.path] ?? `# ${source.title}\n\nA fixture note for workspace layout and resizing.\n`);
          noteContents[path] = content;
          const entry = { path, relativePath, name: `${title}.md`, title, updatedAt: Math.floor(Date.now() / 1000) };
          vaultFiles = [...vaultFiles, entry];
          graphVersion += 1;
          return { path, relativePath, title, updatedAt: entry.updatedAt };
        }
        case 'get_structure_model_status': {
          if (structureErrorTarget === 'status') {
            throw new Error(`${structureErrorCode || 'MODEL_INVALID'}: fixture status failure`);
          }
          return {
            state: structureModelState,
            model: 'LFM2.5-1.2B-Instruct-Q4_K_M',
            modelPath:
              structureModelState === 'missing'
                ? null
                : '/fixtures/models/LFM2.5-1.2B-Instruct-Q4_K_M.gguf',
            memoryLimitMb: 2048,
            contextTokens: 8192,
            threads: 2,
            message:
              structureModelState === 'ready'
                ? 'Local structure model is ready.'
                : structureModelState === 'missing'
                  ? 'Bundled structure model is missing at /fixtures/models/LFM2.5-1.2B-Instruct-Q4_K_M.gguf'
                  : structureModelState === 'invalid'
                    ? 'Bundled structure model failed its checksum; reinstall Prism.'
                    : 'llama.cpp runtime is missing at /fixtures/bin/llama-cli',
          };
        }
        case 'inspect_note_structure': return fixtureStructureInspect(args.request);
        case 'preview_note_format': return fixturePreviewFormat(args.request);
        case 'plan_note_split': return fixturePlanSplit(args.request);
        case 'get_runtime_config':
          if (query.has('hang-boot')) return new Promise(() => {});
          return structuredClone(settings);
        case 'save_runtime_config':
          if (query.has('settings-save-error')) throw new Error('Disk unavailable');
          return { settings: structuredClone(args.config), runtimeWarning: query.has('runtime-warning') ? 'ONNX dependency unavailable (Windows error 126)' : null };
        case 'purge_expired_history': return null;
        case 'index_vault': return { files: structuredClone(vaultFiles), folders: [...vaultFolders] };
        case 'create_file': {
          if ((window as any).fixtureCreateFails) throw new Error('Failed to create note: disk full');
          const created = `/vault/${args.relativePath}`;
          if (noteContents[created] !== undefined) throw new Error(`A note already exists at ${created}`);
          noteContents[created] = args.content ?? '';
          return created;
        }
        case 'record_note_version': {
          if ((window as any).fixtureRecordFails) throw new Error('database is locked');
          const all = fixtureVersions();
          const own = all.filter((v) => v.note_path === args.notePath);
          if (own.at(-1)?.content === args.content) return null;
          const version_id = own.length ? Math.max(0, ...all.map((v) => v.version_id ?? 0)) + 1 : null;
          all.push({ note_path: args.notePath, version_id, content: args.content, created_at: new Date().toISOString() });
          return version_id;
        }
        case 'get_note_history': {
          if ((window as any).fixtureHistoryFails) throw new Error('database is locked');
          const own = fixtureVersions().filter((v) => v.note_path === args.notePath);
          return own.map((v, i) => {
            const before = i ? own[i - 1].content.split('\n') : v.content.split('\n');
            const now = v.content.split('\n');
            return {
              version_id: v.version_id,
              created_at: v.created_at,
              added: now.filter((line) => !before.includes(line)).length,
              removed: before.filter((line) => !now.includes(line)).length,
              size: new Blob([v.content]).size,
            };
          });
        }
        case 'reconstruct_note_version': {
          const found = fixtureVersions().find(
            (v) => v.note_path === args.notePath && (v.version_id ?? 0) === args.targetDeltaId,
          );
          if (!found) throw new Error('This version is no longer in the history.');
          const delay = Number((window as any).fixtureVersionDelays?.[args.targetDeltaId] ?? 0);
          if (delay) await new Promise<void>((resolve) => setTimeout(resolve, delay));
          return { content: found.content, changes: args.current == null ? null : fixturePatch(args.current, found.content) };
        }
        case 'read_note_chunk': {
          if ((window as any).fixtureMissing?.includes(args.path)) throw new Error('The system cannot find the file specified. (os error 2)');
          // Text that takes a while to arrive from disk.
          const readDelay = Number((window as any).fixtureReadDelayMs || 0);
          if (readDelay > 0) await new Promise<void>((resolve) => setTimeout(resolve, readDelay));
          if (readFailuresLeft > 0) {
            readFailuresLeft -= 1;
            throw new Error('READ_FAILED: fixture note read failed transiently');
          }
          const note = vaultFiles.find(file => file.path === args.path);
          const text = noteContents[args.path] ?? `# ${note?.title ?? 'Note'}\n\nA fixture note for workspace layout and resizing.\n`;
          return { text, revision: revisionOf(args.path), nextOffset: null, bytes: new TextEncoder().encode(text).length };
        }
        case 'get_vault_dictionary': return query.has('mentions')
          ? [['/vault/Research/Field notes.md', 'Field notes'], ['/vault/Loose.md', 'Loose']]
          : [];
        case 'get_denied_links':
        case 'get_incoming_backlinks': return [];
        case 'generate_and_store_embedding':
          if (query.has('noembedding')) ((window as any).fixtureEmbedded ??= {})[args.noteId] = true;
          return null;
        case 'find_block_related_notes':
          if (query.has('noembedding') && !(window as any).fixtureEmbedded?.[args.noteId]) {
            throw new Error('No embedding stored for note');
          }
          return [];
        case 'find_semantic_related_notes': {
          // ?noembedding: notes have none until it is generated.
          const answerDelay = Number((window as any).fixtureSemanticDelayMs?.[args.noteId] || 0);
          const missing = query.has('noembedding') && !(window as any).fixtureEmbedded?.[args.noteId];
          if (answerDelay > 0) await new Promise<void>((resolve) => setTimeout(resolve, answerDelay));
          if (missing) throw new Error('No embedding stored for note');
          const related = (window as any).fixtureRelated?.[args.noteId];
          if (related) {
            return [{ note_id: `/vault/${related}.md`, score: 0.9, matched_text: `${related} passage`, matched_block_id: null }];
          }
          if (query.has('unloadedrelated')) {
            return [
              { note_id: '/vault/Archive/Hidden Note.md', score: 0.91, matched_text: 'Hidden passage', matched_block_id: null },
              { note_id: '/vault/Deleted.md', score: 0.87, matched_text: null, matched_block_id: null },
            ];
          }
          return [];
        }
        case 'find_notes_by_title': {
          if (query.has('notitlelookup')) throw new Error('NOT_IMPLEMENTED: find_notes_by_title');
          const title = String(args.title ?? '').trim().toLowerCase();
          const rawLimit = Number(args.limit ?? 50);
          const limit = Math.max(
            1,
            Math.min(200, Number.isFinite(rawLimit) && rawLimit > 0 ? Math.floor(rawLimit) : 50),
          );
          const seen = new Set<string>();
          const matches: Array<{ path: string; relativePath: string; title: string }> = [];
          for (const note of [...vaultFiles, ...extraResolvableNotes]) {
            const noteTitle = String(note.title ?? '');
            const aliases = Array.isArray((note as any).aliases) ? ((note as any).aliases as unknown[]) : [];
            const hit =
              noteTitle.trim().toLowerCase() === title ||
              aliases.some((alias) => String(alias).trim().toLowerCase() === title);
            if (!hit) continue;
            const key = String(note.path ?? '').toLowerCase();
            if (seen.has(key)) continue;
            seen.add(key);
            matches.push({ path: note.path, relativePath: note.relativePath, title: noteTitle });
            if (matches.length >= limit) break;
          }
          return matches;
        }
        case 'get_backlinks_for_note': {
          if (query.has('unloaded')) {
            return [
              { source_path: '/vault/Archive/Hidden Note.md', source_title: 'Hidden Note', start_line: 2, end_line: 2, matched_text: null },
              { source_path: '/vault/Deleted.md', source_title: 'Deleted', start_line: 1, end_line: 1, matched_text: null },
            ];
          }
          return [];
        }
        case 'get_incoming_mentions': {
          if (topicFailActive) throw new Error('Topic index unavailable');
          if (query.has('incoming')) {
            return {
              items: [
                { sourcePath: '/vault/Research/Field notes.md', sourceTitle: 'Field notes', startLine: 3, endLine: 3, matchedText: 'Loose' },
              ],
              truncated: true,
            };
          }
          if (query.has('unloaded')) {
            return {
              items: [
                { sourcePath: '/vault/Archive/Hidden Note.md', sourceTitle: 'Hidden Note', startLine: 4, endLine: 4, matchedText: 'Loose' },
              ],
              truncated: false,
            };
          }
          return { items: [], truncated: false };
        }
        case 'scan_note_mentions': {
          const delay = Number((window as any).fixtureMentionDelayMs || 0);
          if (delay > 0) {
            (window as any).fixtureMentionDelayMs = 0;
            await new Promise<void>((resolve) => setTimeout(resolve, delay));
          }
          if ((window as any).fixtureHoldMentionCalls) {
            await new Promise<void>((resolve) => {
              const waiters = ((window as any).fixtureMentionWaiters ??= []) as Array<() => void>;
              waiters.push(resolve);
              (window as any).fixtureReleaseMentions = () => {
                (window as any).fixtureHoldMentionCalls = false;
                const pending = ((window as any).fixtureMentionWaiters ?? []) as Array<() => void>;
                delete (window as any).fixtureMentionWaiters;
                delete (window as any).fixtureReleaseMentions;
                for (const release of pending) release();
              };
            });
          }
          if (!query.has('mentions') && !query.has('unloaded')) return [];
          const content = String(args.content ?? '');
          const notePath = String(args.notePath ?? '');
          const candidates = [...vaultFiles, ...extraResolvableNotes];
          const byTitle = new Map<string, { title: string; paths: string[] }>();
          for (const note of candidates) {
            const title = String(note.title ?? '').trim();
            const key = title.toLowerCase();
            if (!key) continue;
            const entry = byTitle.get(key) ?? { title, paths: [] };
            if (!entry.paths.includes(String(note.path))) entry.paths.push(String(note.path));
            byTitle.set(key, entry);
          }
          const limit = Math.max(1, Math.min(5000, Number(args.limit ?? 500)));
          const linkSpans: Array<[number, number]> = [];
          for (const match of content.matchAll(/\[\[[^\]]*\]\]/g)) {
            linkSpans.push([match.index ?? 0, (match.index ?? 0) + match[0].length]);
          }
          const haystack = content.toLowerCase();
          const results: Array<{
            targetNoteId: string;
            targetTitle: string;
            matchedText: string;
            start: number;
            end: number;
            ambiguous: boolean;
          }> = [];
          for (const { title, paths } of byTitle.values()) {
            const needle = title.toLowerCase();
            if (!needle) continue;
            const otherPaths = paths.filter((path) => path.toLowerCase() !== notePath.toLowerCase());
            if (otherPaths.length === 0) continue;
            const targetPath = otherPaths[0];
            let from = 0;
            while (from <= haystack.length - needle.length) {
              const at = haystack.indexOf(needle, from);
              if (at < 0) break;
              from = at + needle.length;
              const end = at + title.length;
              if (linkSpans.some(([start, stop]) => at >= start && at < stop)) continue;
              const before = at > 0 ? content[at - 1] : '';
              const after = end < content.length ? content[end] : '';
              if (/[A-Za-z0-9_@]/.test(before) || /[A-Za-z0-9_]/.test(after)) continue;
              results.push({
                targetNoteId: targetPath,
                targetTitle: title,
                matchedText: content.slice(at, at + title.length),
                start: at,
                end,
                ambiguous: new Set(otherPaths).size > 1,
              });
              if (results.length >= limit) break;
            }
            if (results.length >= limit) break;
          }
          results.sort((a, b) => a.start - b.start || b.end - a.end);
          return results.slice(0, limit);
        }
        case 'scan_unlinked_mentions': {
          if (!query.has('mentions')) return [];
          const content = String(args.content ?? '');
          const current = String(args.currentNoteId ?? '');
          const dictionary = (args.dictionary ?? []) as [string, string][];
          const results: Array<{ target_note_id: string; matched_text: string; start: number; end: number }> = [];
          const linkSpans: Array<[number, number]> = [];
          for (const match of content.matchAll(/\[\[[^\]]*\]\]/g)) {
            linkSpans.push([match.index ?? 0, (match.index ?? 0) + match[0].length]);
          }
          for (const [target, label] of dictionary) {
            if (!target || !label || target === current) continue;
            const haystack = content.toLowerCase();
            const needle = label.toLowerCase();
            let from = 0;
            while (needle && from <= haystack.length - needle.length) {
              const at = haystack.indexOf(needle, from);
              if (at < 0) break;
              const insideLink = linkSpans.some(([start, end]) => at >= start && at < end);
              if (!insideLink) {
                results.push({ target_note_id: target, matched_text: content.slice(at, at + label.length), start: at, end: at + label.length });
              }
              from = at + label.length;
              if (results.length >= 500) break;
            }
          }
          return results.sort((a, b) => a.start - b.start).slice(0, 500);
        }
        case 'search_knowledge': {
          const search = args.query ?? {};
          if (query.has('cancel-error') && String(search.text ?? '') === 'cancel') {
            throw new Error('CANCELLED: superseded');
          }
          const tag = String(search.tag ?? '').replace(/^[@#]+/, '').toLowerCase();
          const text = String(search.text ?? '').toLowerCase();
          const folder = String(search.folder ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
          const special = !tag && (
            text.includes('heading') || text.includes('alias') || text.includes('block') || text.includes('content')
          );
          const baseFiles = vaultFiles.filter(
            (file) => {
              if (folder && file.relativePath !== folder && !file.relativePath.startsWith(`${folder}/`)) return false;
              return !tag || file.title.toLowerCase().includes(tag) || tag === 'research' || tag === 'loose';
            },
          );
          let candidates = special ? baseFiles.slice(0, 1) : baseFiles;
          if (text && !special) {
            candidates = candidates.filter(
              (file) => file.title.toLowerCase().includes(text) || `${file.relativePath}`.toLowerCase().includes(text),
            );
          }
          if (special && text.includes('block') && baseFiles.length > 1) {
            candidates = baseFiles.filter((file) => file.title.toLowerCase().includes('loose')).slice(0, 1);
          }
          const items = candidates.map((file) => {
            let blockId: string | null = null;
            let heading: string | null = null;
            let matchKind: string | null = null;
            let snippet = tag ? `@${tag}` : text;
            if (tag) {
              matchKind = 'tag';
              snippet = `@${tag}`;
            } else if (text.includes('alias')) {
              matchKind = 'alias';
              snippet = `${file.title} Alias`;
            } else if (text.includes('heading')) {
              matchKind = 'heading';
              heading = 'Field notes > Methods';
              blockId = 'b2';
              snippet = 'Methods excerpt';
            } else if (text.includes('block')) {
              matchKind = 'block';
              blockId = 'b1';
              snippet = 'Block excerpt';
            } else if (text.includes('content')) {
              matchKind = 'content';
              snippet = 'Content excerpt';
            } else if (!text || file.title.toLowerCase().includes(text)) {
              matchKind = 'title';
              snippet = file.title;
            } else {
              matchKind = 'content';
            }
            return {
              noteId: file.path,
              blockId,
              path: file.path,
              title: file.title,
              snippet,
              lexical: 1,
              semantic: null,
              score: 0.9,
              matchKind,
              heading,
            };
          });
          return { items, degraded: null, nextOffset: null };
        }
        case 'prepare_document_import':
          return { id: 'import-1', title: 'Fixture import', state: 'review', revision: 'rev-1', outputs: 1, needsRefresh: false, batchId: null, batchLabel: null };
        case 'prepare_document_batch': {
          const request = (args.request ?? {}) as { files?: string[]; folders?: string[]; urls?: string[] };
          const sources = [...(request.urls ?? []), ...(request.files ?? []), ...(request.folders ?? [])];
          const count = Math.max(1, sources.length);
          return {
            batchId: 'batch-1',
            batchLabel: sources[0] ?? 'Fixture batch',
            imports: Array.from({ length: count }, (_, index) => ({
              id: `import-${index + 1}`,
              title: `Import ${index + 1}`,
              state: 'review',
              revision: `rev-${index + 1}`,
              outputs: 1,
              needsRefresh: false,
              batchId: 'batch-1',
              batchLabel: sources[0] ?? 'Fixture batch',
              source: sources[index] ?? `/fixtures/file-${index + 1}.pdf`,
              destination: `Imports/Import ${index + 1}`,
              cached: false,
            })),
            failures: [],
            skipped: [],
          };
        }
        case 'get_document_preview':
          return {
            id: args.id ?? 'import-1',
            token: 'token-1',
            options: { name: 'Fixture import', folder: '', splitLevel: null, keepSource: false, separateCopy: false, excludedOutputs: [] },
            outputs: [{ key: 'root', name: 'Fixture import.md', path: '/vault/Fixture import.md', markdown: '# Fixture import\n\nPreview body.', totalChars: 32, conflict: null }],
            conflicts: 0,
            retainedTotal: 0,
            skippedTotal: 0,
            skipped: [],
            offset: 0,
            total: 1,
            warnings: [],
            retained: [],
            needsRefresh: false,
          };
        case 'update_document_import':
        case 'recover_document_import':
          return null;
        case 'commit_document_import':
          return { operationId: 'operation-1', undoAvailable: true, paths: ['/vault/Fixture import.md'] };
        case 'select_file':
          return '/fixtures/document.pdf';
        case 'select_files':
          return query.has('multi') ? ['/fixtures/document.pdf', '/fixtures/clip.mp4'] : ['/fixtures/document.pdf'];
        case 'select_ingest_folder':
          return '/fixtures/folder';
        case 'rename_topic_tag': {
          const oldTag = String(args.request?.oldTag ?? '').replace(/^[@#]+/, '').toLowerCase();
          const newTag = String(args.request?.newTag ?? '').replace(/^[@#]+/, '');
          let updated = 0;
          const merged = new Map<string, Set<string>>();
          for (const [tag, entries] of topicGroupsFixture) {
            const target = tag.toLowerCase() === oldTag ? newTag : tag;
            if (tag.toLowerCase() === oldTag) updated += entries.length;
            const set = merged.get(target) ?? new Set<string>();
            for (const [path, title] of entries) set.add(`${path}\u0000${title}`);
            merged.set(target, set);
          }
          if (updated > 0) {
            topicGroupsFixture = [...merged.entries()].map(([tag, entries]) => [
              tag,
              [...entries].map((entry) => entry.split('\u0000') as [string, string]),
            ]);
          }
          return { updatedNotes: updated };
        }
        case 'get_embedding_model_status':
          return { state: 'ready', model: 'embeddinggemma-300m', dimensions: 768, contextTokens: 2048, indexedNotes: vaultFiles.length, indexedBlocks: vaultFiles.length * 2, message: 'Embedding model is ready.' };
        case 'auth_capabilities':
          return {
            openrouterOauthAvailable: true,
            kiloOauthAvailable: true,
            openaiOauthAvailable: true,
            googleOauthAvailable: query.has('google-oauth'),
            googleAiStudioUrl: 'https://aistudio.google.com/apikey',
          };
        case 'auth_start_oauth': {
          const requested = String(args.request?.provider ?? 'openrouter');
          const provider = requested === 'kilocode' ? 'kilo' : requested === 'chatgpt' ? 'openai' : requested;
          if (query.has('oauthfail')) throw new Error('OAUTH_CANCELLED: Sign in was cancelled.');
          const accountLabel =
            provider === 'google'
              ? 'user@example.com'
              : provider === 'kilo'
                ? 'kilo-user'
                : provider === 'openai'
                  ? 'chatgpt-user'
                  : 'openrouter-user';
          const session = {
            authMode: 'oauth',
            provider,
            accountLabel,
            credentialRef: `oauth:${provider}:fixture`,
            expiresAt: null,
          };
          if (provider === 'kilo') {
            const code = 'ABCD-1234';
            const verificationUrl = `https://app.kilo.ai/device?code=${code}`;
            if (!query.has('devicecustom')) {
              setTimeout(() => emitEvent('oauth-device-code', { provider: 'kilo', code, verificationUrl, expiresIn: 300 }), 80);
            }
            await new Promise((resolve) => setTimeout(resolve, 1500));
          }
          return session;
        }
        case 'auth_disconnect': return { ok: true };
        case 'provider_test_connection':
          if (query.has('testfail')) return { ok: false, latencyMs: 0, detectedModel: null, error: 'AUTHENTICATION: invalid key' };
          if (query.has('googletestfail') && args.request?.apiKey) return { ok: false, latencyMs: 0, detectedModel: null, error: 'AUTHENTICATION: invalid Google key' };
          return { ok: true, latencyMs: 42, detectedModel: args.request?.model ?? 'gemma-4-31b-it', error: null };
        case 'provider_list_models':
          if (args.request?.provider === 'openrouter') {
            return { models: [
              { id: 'openrouter/free', label: 'Auto Free', supportsVision: false, supportsTools: true },
              { id: 'nvidia/nemotron-3.5-super-vl:free', label: 'Nemotron 3.5 Super VL (Free)', supportsVision: true, supportsTools: true },
              { id: 'nvidia/nemotron-3.5-lightning:free', label: 'Nemotron 3.5 Lightning (Free)', supportsVision: false, supportsTools: true },
              { id: 'google/gemma-4-31b-it:free', label: 'Gemma 4 31B (Free)', supportsVision: false, supportsTools: true },
              { id: 'z-ai/glm-5.3:free', label: 'GLM 5.3 (Free)', supportsVision: false, supportsTools: true },
              { id: 'deepseek/deepseek-r1:free', label: 'DeepSeek R1 (Free)', supportsVision: false, supportsTools: true },
              { id: 'openai/gpt-5.4', label: 'GPT-5.4', supportsVision: true, supportsTools: true },
            ] };
          }
          if (args.request?.provider === 'kilo') {
            return { models: [
              { id: 'kilo-auto/free', label: 'Kilo Auto (Free)', supportsVision: false, supportsTools: true },
              { id: 'nvidia/nemotron-3.5-super-vl:free', label: 'Nemotron 3.5 Super VL (Free)', supportsVision: true, supportsTools: true },
              { id: 'nvidia/nemotron-3.5-lightning:free', label: 'Nemotron 3.5 Lightning (Free)', supportsVision: false, supportsTools: true },
              { id: 'google/gemma-4-31b-it:free', label: 'Gemma 4 31B (Free)', supportsVision: false, supportsTools: true },
              { id: 'z-ai/glm-5.3:free', label: 'GLM 5.3 (Free)', supportsVision: false, supportsTools: true },
              { id: 'upstage/solar-mini-4-5-free', label: 'Solar Mini 4.5', supportsVision: false, supportsTools: true },
              { id: 'moonshot/kimi-k2.5:free', label: 'Kimi K2.5 (Free)', supportsVision: false, supportsTools: true },
              { id: 'anthropic/claude-sonnet-4-5', label: 'Claude Sonnet 4.5', supportsVision: true, supportsTools: true },
            ] };
          }
          if (args.request?.provider === 'openai') {
            return { models: [
              { id: 'gpt-5.4-mini', label: 'GPT-5.4 Mini', supportsVision: true, supportsTools: true },
              { id: 'gpt-5.4', label: 'GPT-5.4', supportsVision: true, supportsTools: true },
              { id: 'gpt-4.1', label: 'GPT-4.1', supportsVision: true, supportsTools: true },
              { id: 'o4-mini', label: 'o4-mini', supportsVision: true, supportsTools: true },
            ] };
          }
          return { models: [
            { id: 'gemma-4-31b-it', label: 'Gemma 4 31B', supportsVision: false, supportsTools: true },
            { id: 'gemini-2.5-flash', label: 'Gemini 2.5 Flash', supportsVision: true, supportsTools: true },
            { id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', supportsVision: true, supportsTools: true },
          ] };
        case 'list_custom_fonts': return { fonts: structuredClone(customFontsFixture) };
        case 'import_custom_font': {
          const entry = { id: 'font_fixture1', family: 'Fixture Sans', fileName: 'FixtureSans.ttf', format: 'ttf' as const, sizeBytes: 48210 };
          if (!customFontsFixture.some(font => font.id === entry.id)) customFontsFixture.push(entry);
          return structuredClone(entry);
        }
        case 'read_custom_font_data': {
          const entry = customFontsFixture.find(font => font.id === args.request?.id);
          if (!entry) throw new Error('NOT_FOUND: custom font');
          const bytes = new Uint8Array(await (await fetch('/src/assets/fonts/CalSans-Regular.ttf')).arrayBuffer());
          let binary = '';
          const chunk = 0x8000;
          for (let i = 0; i < bytes.length; i += chunk) {
            binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
          }
          return { id: entry.id, family: entry.family, format: entry.format, dataBase64: btoa(binary) };
        }
        case 'delete_custom_font': {
          const index = customFontsFixture.findIndex(font => font.id === args.request?.id);
          if (index >= 0) customFontsFixture.splice(index, 1);
          return { ok: true };
        }
        case 'detect_local_providers':
          return { providers: [
            { id: 'ollama', baseUrl: 'http://127.0.0.1:11434', models: ['qwen3.5:4b'], available: true },
            { id: 'lmstudio', baseUrl: 'http://127.0.0.1:1234/v1', models: [], available: false },
          ] };
        case 'local_llm_status': {
          const ram = Number(query.get('ram') || 16);
          const recommendedTier = ram >= 24 ? 'qwen3.5-35b-a3b' : ram >= 13 ? 'qwen3.5-9b' : 'qwen3.5-4b';
          const tiers = [
            { id: 'qwen3.5-4b', label: 'Qwen 3.5 4B', minRamGb: 8, weightsSizeBytes: 2740937888, mmprojSizeBytes: 672423616, installed: localQwenInstalled && localQwenTier === 'qwen3.5-4b', mmprojInstalled: false, recommended: recommendedTier === 'qwen3.5-4b' },
            { id: 'qwen3.5-9b', label: 'Qwen 3.5 9B', minRamGb: 16, weightsSizeBytes: 5680522464, mmprojSizeBytes: 918166080, installed: localQwenInstalled && localQwenTier === 'qwen3.5-9b', mmprojInstalled: false, recommended: recommendedTier === 'qwen3.5-9b' },
            { id: 'qwen3.5-35b-a3b', label: 'Qwen 3.5 35B-A3B', minRamGb: 24, weightsSizeBytes: 22016023168, mmprojSizeBytes: 899283648, installed: localQwenInstalled && localQwenTier === 'qwen3.5-35b-a3b', mmprojInstalled: false, recommended: recommendedTier === 'qwen3.5-35b-a3b' },
          ];
          const active = tiers.find((tier) => tier.id === localQwenTier) ?? tiers[1];
          return {
            modelId: localQwenTier === 'qwen3.5-4b' ? 'Qwen3.5-4B-Q4_K_M' : localQwenTier === 'qwen3.5-35b-a3b' ? 'Qwen3.5-35B-A3B-Q4_K_M' : 'Qwen3.5-9B-Q4_K_M',
            installed: localQwenInstalled && active.installed,
            mmprojInstalled: false,
            runtimeInstalled: localQwenInstalled,
            running: localQwenRunning,
            endpointUrl: localQwenRunning ? 'http://127.0.0.1:11434/v1' : null,
            downloading: false,
            progress: localQwenInstalled && active.installed ? 1 : 0,
            sizeBytes: localQwenInstalled && active.installed ? active.weightsSizeBytes : 0,
            systemRamGb: ram,
            recommendedTier,
            selectedTier: localQwenTier,
            tiers,
            error: null,
          };
        }
        case 'local_llm_download': {
          const tierId = args.request?.tierId ?? 'qwen3.5-9b';
          const includeVision = !!args.request?.includeVision;
          localQwenTier = tierId;
          const modelId = tierId === 'qwen3.5-4b' ? 'Qwen3.5-4B-Q4_K_M' : tierId === 'qwen3.5-35b-a3b' ? 'Qwen3.5-35B-A3B-Q4_K_M' : 'Qwen3.5-9B-Q4_K_M';
          const totalBytes = tierId === 'qwen3.5-4b' ? 2740937888 : tierId === 'qwen3.5-35b-a3b' ? 22016023168 : 5680522464;
          setTimeout(() => emitEvent('local-llm-download-progress', {
            modelId, tierId, stage: 'weights', phase: 'downloading', downloadedBytes: Math.round(totalBytes * 0.38), totalBytes, progress: 0.38, error: null,
          }), 120);
          setTimeout(() => {
            localQwenInstalled = true;
            emitEvent('local-llm-download-progress', {
              modelId, tierId, stage: 'ready', phase: 'ready', downloadedBytes: totalBytes, totalBytes, progress: 1, error: null, includeVision,
            });
          }, 600);
          return { jobId: 'qwen-job' };
        }
        case 'local_llm_cancel_download': return { ok: true };
        case 'local_llm_delete': {
          localQwenInstalled = false;
          localQwenRunning = false;
          return { ok: true };
        }
        case 'local_llm_start': {
          const tierId = args.request?.tierId ?? localQwenTier;
          localQwenInstalled = true;
          localQwenRunning = true;
          localQwenTier = tierId;
          const modelId = tierId === 'qwen3.5-4b' ? 'Qwen3.5-4B-Q4_K_M' : tierId === 'qwen3.5-35b-a3b' ? 'Qwen3.5-35B-A3B-Q4_K_M' : 'Qwen3.5-9B-Q4_K_M';
          return { endpointUrl: 'http://127.0.0.1:11434/v1', modelId };
        }
        case 'local_llm_stop':
          localQwenRunning = false;
          return { ok: true };
        case 'web_search_mcp_status':
          return {
            enabled: webMcpEnabled,
            installed: webMcpInstalled,
            running: webMcpRunning,
            nodeAvailable: true,
            browserPath: '/usr/bin/chromium',
            message: webMcpInstalled ? (webMcpRunning ? 'Web search MCP is ready.' : 'Web search MCP is installed.') : 'Web search MCP is not installed.',
          };
        case 'web_search_mcp_install': webMcpInstalled = true; return { ok: true, message: 'Installed mrkrsl/web-search-mcp.' };
        case 'web_search_mcp_set_enabled': {
          webMcpEnabled = !!args.request?.enabled;
          webMcpRunning = webMcpEnabled && webMcpInstalled;
          return { enabled: webMcpEnabled, running: webMcpRunning };
        }
        case 'research_start': {
          const run = ++researchRuns;
          researchSessions[`ses${run}`] = { sessionId: `ses${run}`, jobId: `job${run}`, query: args.query, depth: args.depth, includeWeb: args.includeWeb, useSources: args.useSources, collectionId: args.collectionId ?? null, followUpOf: args.followUpOf ?? null, status: 'running', phase: 'planning', progress: 0, candidates: [], addedKeys: [], error: null, created: run };
          return { jobId: `job${run}`, sessionId: `ses${run}` };
        }
        case 'research_get': {
          if (!researchSessions[args.sessionId]) throw new Error('NOT_FOUND: No such research');
          return structuredClone(researchSessions[args.sessionId]);
        }
        case 'research_cancel': for (const row of Object.values(researchSessions)) if (row.jobId === args.jobId) { row.status = 'cancelled'; row.phase = 'cancelled'; } return;
        case 'research_list': return Object.values(researchSessions).sort((a, b) => b.created - a.created).map(({ sessionId, query: asked, depth, status, created, stats, followUpOf }) => ({ sessionId, query: asked, depth, status, created, stats, followUpOf }));
        case 'research_delete': delete researchSessions[args.sessionId]; return null;
        case 'research_save_report': return { path: addResearchNote('Researched Sources/Report.md') };
        case 'research_add_url_note': {
          const known = urlNotes[args.url];
          if (known) return { path: known, existing: true };
          if (/127\.0\.0\.1|localhost/.test(args.url)) throw new Error('Blocked non-public address 127.0.0.1');
          if (args.url.includes('walled')) throw new Error('The site did not let Prism read this page.');
          urlNotes[args.url] = addResearchNote(`Researched Sources/Saved page ${Object.keys(urlNotes).length + 1}.md`);
          return { path: urlNotes[args.url], existing: false };
        }
        case 'research_add_sources': {
          const collection = collections.find((c) => c.id === args.collectionId);
          if (!collection) throw new Error('Notebook not found');
          const short = (window as any).fixtureShortfall;
          collection.sourceIds = [...new Set([...collection.sourceIds, ...args.keys.filter((key: string) => !short?.unreadKeys?.includes(key))])];
          return { ...structuredClone(collection), ...short };
        }
        case 'research_create_notes': {
          const folder = `Researched Sources/${args.folder}`;
          const short = (window as any).fixtureShortfall;
          const written = (args.keys as string[]).filter((key) => !short?.unreadKeys?.includes(key));
          return { folder, paths: written.map((key) => addResearchNote(`${folder}/${String(key).replace(/[^a-z0-9]+/gi, '-')}.md`)), ...short };
        }
        case 'research_preview': return { title: `Preview ${args.key}`, text: `Extracted text for ${args.key}.`, url: 'https://example.com/preview', chars: 32 };
        case 'research_add_url': {
          const collection = collections.find((c) => c.id === args.collectionId);
          if (!collection) throw new Error('Notebook not found');
          collection.sourceIds.push(args.url);
          return structuredClone(collection);
        }
        case 'relocate_vault_entry': {
          // `overlay-rename`: accepted at once, as by the real backend, which
          // later reports "done" or puts the entry back.
          if (query.has('overlay-rename')) {
            const { kind, oldRelativePath, newRelativePath } = args.request;
            const moved = (rel: string) => (kind === 'note' ? rel === oldRelativePath : rel.startsWith(`${oldRelativePath}/`));
            vaultFiles = vaultFiles.map((file) => {
              if (!moved(file.relativePath)) return file;
              const relativePath = `${newRelativePath}${file.relativePath.slice(oldRelativePath.length)}`;
              const path = `/vault/${relativePath}`;
              if (noteContents[file.path] !== undefined) { noteContents[path] = noteContents[file.path]; delete noteContents[file.path]; }
              const name = relativePath.split('/').pop()!;
              return { ...file, path, relativePath, name, title: name.replace(/\.md$/, '') };
            });
            if (kind === 'folder') vaultFolders = vaultFolders.map((folder) => (folder === oldRelativePath ? newRelativePath : folder));
            return { success: true, relocationId: 'r1', oldRelativePath, newRelativePath, oldPath: `/vault/${oldRelativePath}`, newPath: `/vault/${newRelativePath}` };
          }
          if (!query.has('windows')) return null;
          const { kind, oldRelativePath, newRelativePath } = args.request;
          const inside = (rel: string) => rel === oldRelativePath || rel.startsWith(`${oldRelativePath}/`);
          vaultFiles = vaultFiles.map((file) => {
            if (kind === 'note' ? file.relativePath !== oldRelativePath : !inside(file.relativePath)) return file;
            const relativePath = `${newRelativePath}${file.relativePath.slice(oldRelativePath.length)}`;
            const path = windowsPath(relativePath);
            if (noteContents[file.path] !== undefined) noteContents[path] = noteContents[file.path];
            const name = relativePath.split('/').pop()!;
            return { ...file, path, relativePath, name, title: name.replace(/\.md$/, '') };
          });
          return { success: true, newRelativePath, newPath: windowsPath(newRelativePath) };
        }
        case 'rename_file': return null;
        case 'get_graph': graphLoads.push({ command, backend: graphBackendVault }); return { version: graphVersion, nodes: [{ id: '/vault/A/Note.md', title: 'Note', exists: true }, { id: '/vault/Loose.md', title: 'Loose', exists: true }], links: [{ source: '/vault/A/Note.md', target: '/vault/Loose.md' }] };
        // Full vault paths exercise withTopics' suffix resolution against the
        // vault-relative ids produced by noteGraph.
        case 'get_topic_groups': {
          if (topicFailActive) throw new Error('Topic index unavailable');
          return structuredClone(topicGroupsFixture);
        }
        case 'get_topic_summaries': {
          const topicDelay = Number((window as any).fixtureTopicDelayMs || 0);
          if (topicDelay > 0) await new Promise<void>((resolve) => setTimeout(resolve, topicDelay));
          if (topicFailActive) throw new Error('Topic index unavailable');
          const filterRaw = String(args.filter ?? '').trim().replace(/^[@#]+/, '').toLowerCase();
          const sortMode = String(args.sort ?? 'alpha');
          if (sortMode !== 'alpha' && sortMode !== 'notes') {
            throw new Error(`INVALID_INPUT: unsupported sort "${sortMode}"`);
          }
          const offset = Math.max(0, Number(args.offset ?? 0));
          const limit = Math.max(1, Math.min(1000, Number(args.limit ?? 200)));
          const summaries = topicGroupsFixture
            .map(([tag, entries]) => ({
              tag,
              noteCount: new Set((entries ?? []).map(([path]) => path)).size,
            }))
            .filter((item) => !filterRaw || item.tag.toLowerCase().includes(filterRaw));
          const sorted = [...summaries].sort((a, b) =>
            sortMode === 'notes'
              ? b.noteCount - a.noteCount || a.tag.localeCompare(b.tag)
              : a.tag.localeCompare(b.tag),
          );
          const page = sorted.slice(offset, offset + limit);
          return {
            totalTopics: summaries.length,
            totalTaggedNotes: summaries.reduce((sum, item) => sum + item.noteCount, 0),
            items: page,
            nextOffset: offset + page.length < sorted.length ? offset + page.length : null,
            // Answers still to be given while the backend counts.
            counting: Number((window as any).fixtureTopicCounting || 0) > 0
              && (window as any).fixtureTopicCounting-- > 0,
          };
        }
        case 'get_topic_notes': {
          const topicDelay = Number((window as any).fixtureTopicDelayMs || 0);
          if (topicDelay > 0) await new Promise<void>((resolve) => setTimeout(resolve, topicDelay));
          if (topicFailActive) throw new Error('Topic index unavailable');
          const rawTag = String(args.tag ?? '').replace(/^[@#]+/, '').trim();
          const wantedTag = rawTag.toLowerCase();
          const found = topicGroupsFixture.find(
            ([tag]) => tag.replace(/^[@#]+/, '').trim().toLowerCase() === wantedTag,
          );
          const seen = new Set<string>();
          const notes = (found ? found[1] : [])
            .map(([path, title]) => {
              const normalizedPath = String(path ?? '').replace(/\\/g, '/');
              const relativePath = normalizedPath.startsWith('/vault/')
                ? normalizedPath.slice('/vault/'.length)
                : normalizedPath.replace(/^\/+/, '');
              return { path: normalizedPath, relativePath, title: String(title ?? '') };
            })
            .filter((item) => {
              const key = `${item.path}\u0000${item.title}`.toLowerCase();
              if (seen.has(key)) return false;
              seen.add(key);
              return true;
            })
            .sort((a, b) => a.title.toLowerCase().localeCompare(b.title.toLowerCase()) || a.path.localeCompare(b.path));
          const limit = Math.max(1, Math.min(1000, Number(args.limit ?? 200)));
          let offset = 0;
          if (typeof args.cursor === 'string' && args.cursor) {
            try {
              const parsed = JSON.parse(atob(args.cursor));
              if (parsed && typeof parsed.offset === 'number') offset = Math.max(0, parsed.offset);
            } catch {
              if (/^\d+$/.test(args.cursor)) offset = Number(args.cursor);
            }
          }
          const page = notes.slice(offset, offset + limit);
          const nextOffset = offset + page.length;
          return {
            tag: wantedTag,
            totalNotes: notes.length,
            items: page,
            nextCursor: nextOffset < notes.length ? btoa(JSON.stringify({ offset: nextOffset })) : null,
          };
        }
        case 'list_chat_sessions':
          return query.has('chats')
            ? [{ id: 'chat-fixture', title: 'Fixture chat', origin: 'copilot', notebookSessionId: null, notebookId: null, sourceId: null, model: null, createdAt: 1, updatedAt: 1, messageCount: 2 }]
            : [];
        // Agent surface: enabling Agent mounts AgentReview, which reads these.
        case 'agent_list_tools': return [{ name: 'read_note', description: 'Read a note', requiresApproval: false }];
        case 'agent_list_pending':
        case 'agent_list_operations': return [];
        case 'get_ingestion_engine_status': return { engine: 'rust', rustAvailable: true };
        case 'model_service_status': return { state: 'ready', command: '', message: 'Ready' };
        case 'study_chat': return true;
        case 'study_export': return true;
        case 'study_save_as_note': return query.has('many-root-notes')
          ? { relativePath: 'Note 03000.md' }
          : { relativePath: 'Notebook/Learning/Saved Material.md' };
        case 'agent_list_tools': return [{ name: 'read_note', description: 'Read a note', requiresApproval: false }];
        case 'study_request': {
          const payload = args.payload ?? {};
          switch (args.action) {
            case 'collections': return structuredClone(collections);
            case 'artifacts': return structuredClone(artifacts.filter(a => !payload.collectionId || a.collectionId === payload.collectionId));
            case 'sources': return structuredClone(sources.filter(s => collections.find(c => c.id === payload.collectionId)?.sourceIds.some(id => normalizeFixtureSourceId(id) === normalizeFixtureSourceId(s.id))));
            case 'previewSource': return structuredClone(sources.find(s => normalizeFixtureSourceId(s.id) === normalizeFixtureSourceId(payload.id)) ?? null);
            case 'notes': {
              const items = structuredClone(sources);
              const queryText = String(payload.query ?? '').toLowerCase();
              const byQuery = (rows: typeof items) =>
                !queryText
                  ? rows
                  : rows.filter(
                      s =>
                        String(s.title ?? '').toLowerCase().includes(queryText) ||
                        String(s.path ?? '').toLowerCase().includes(queryText),
                    );
              if (typeof payload.path === 'string' && payload.path) {
                const wanted = payload.path.replace(/\\/g, '/').replace(/^\/+/, '').toLowerCase();
                const exact = items.filter(
                  s => String(s.path ?? '').replace(/\\/g, '/').replace(/^\/+/, '').toLowerCase() === wanted,
                );
                if (exact.length || !queryText) return { items: exact, nextOffset: null };
              }
              if (query.has('paged-sources') && !queryText && !payload.path) {
                return { items: byQuery(items).slice(0, 1), nextOffset: 1 };
              }
              return { items: byQuery(items), nextOffset: null };
            }
            case 'sourceIdsForPaths': {
              if (sourceIdsFailuresLeft > 0) {
                sourceIdsFailuresLeft -= 1;
                throw new Error('STORAGE_ERROR: fixture sourceIdsForPaths failed');
              }
              const paths = Array.isArray(payload.paths) ? payload.paths as string[] : [];
              return {
                items: paths.flatMap((path) => {
                  const source = fixtureSourceForPath(path);
                  return source ? [{ path, sourceId: source.id }] : [];
                }),
              };
            }
            case 'folderSourceIds': {
              const folder = normalizeFixtureRel(payload.folder);
              const prefix = folder ? `${folder.toLowerCase()}/` : '';
              const limit = Math.min(500, Math.max(1, Number(payload.limit ?? 500) || 500));
              const folderLower = folder.toLowerCase();
              const notePaths = new Set<string>();
              for (const file of vaultFiles) {
                const rel = normalizeFixtureRel(file.relativePath ?? file.path);
                const lower = rel.toLowerCase();
                const inside = !folder || lower === folderLower || lower.startsWith(prefix);
                if (inside) notePaths.add(rel);
              }
              for (const source of sources) {
                const rel = normalizeFixtureRel(source.path);
                const lower = rel.toLowerCase();
                const inside = !folder || lower === folderLower || lower.startsWith(prefix);
                if (inside && !/^https?:\/\//i.test(rel)) notePaths.add(rel);
              }
              const sortedPaths = Array.from(notePaths).sort((a, b) => a.localeCompare(b));
              const matched = sortedPaths
                .map((path) => ({ path, source: fixtureSourceForPath(path) }))
                .filter((entry) => !!entry.source);
              const page = matched.slice(0, limit);
              return {
                sourceIds: page.map((entry) => entry.source!.id),
                paths: page.map((entry) => entry.path),
                totalInFolder: matched.length || sortedPaths.length,
                truncated: matched.length > limit || sortedPaths.length > limit,
              };
            }
            case 'saveCollection': {
              if (collections.some(c => c.id !== payload.id && c.title.trim().toLowerCase() === String(payload.title).trim().toLowerCase())) {
                throw new Error('A notebook with this name already exists');
              }
              const row = {
                ...payload,
                sourceIds: Array.from(new Set(((payload.sourceIds ?? []) as string[]).map(normalizeFixtureSourceId))),
                id: payload.id || crypto.randomUUID(),
                revision: (payload.revision ?? 0) + 1,
              };
              collections = collections.filter(c => c.id !== row.id).concat(row);
              return structuredClone(row);
            }
            case 'chat': return query.has('chats')
              ? {
                  session: { id: payload.id ?? 'chat-fixture', title: 'Fixture chat' },
                  collectionId: payload.collectionId ?? null,
                  managed: true,
                  providerId: null,
                  messages: [
                    { id: 'msg-user', sessionId: payload.id ?? 'chat-fixture', role: 'user', content: 'Explain osmosis', metadata: null, createdAt: 1 },
                    { id: 'msg-assistant', sessionId: payload.id ?? 'chat-fixture', role: 'assistant', content: query.has('cited') ? 'Osmosis is diffusion of water [[Loose.md]].' : 'Osmosis is diffusion of water.', metadata: null, createdAt: 2 },
                  ],
                }
              : { session: null, collectionId: payload.collectionId ?? null, managed: true, messages: [] };
            case 'newChat': return { id: crypto.randomUUID(), title: 'New conversation', origin: 'copilot', collectionId: payload.collectionId ?? null, messageCount: 0 };
            case 'setChatProvider':
              if (typeof payload.providerId !== 'string') throw new Error('Missing providerId; select Default model or a saved provider.');
              return true;
            default: return null;
          }
        }
        default:
          // Unknown commands stay benign so a composed smoke test reports what
          // the app actually reaches for instead of failing inside the bridge.
          if (command.startsWith('list_')) return [];
          return null;
      }
    },
  },
});

function IngestionProbe() {
  const ingestion = useIngestion();
  useEffect(() => {
    (window as any).fixtureIngestion = ingestion;
  });
  return null;
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    {/* As main.tsx: the splash is beside the app, not inside it. */}
    <SplashShell>
      <ErrorBoundary fallbackTitle="Application Error">
        <IngestionProvider>
          <IngestionProbe />
          <ChatLibraryProvider>
            <DialogProvider>
              <App />
            </DialogProvider>
          </ChatLibraryProvider>
        </IngestionProvider>
      </ErrorBoundary>
    </SplashShell>
  </StrictMode>
);
