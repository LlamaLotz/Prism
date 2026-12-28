// Full-application composition fixture. Renders the real <App/> with the same
// provider stack as src/main.tsx against a mocked Tauri bridge, so Notebook and
// the AI sidebar are exercised as they actually ship (App applies the theme
// classes from settings, builds the model picker from the provider registry and
// mounts StudyWorkspace and the assistant together). No production code is mocked.
import { StrictMode, useEffect } from 'react';
import { createRoot } from 'react-dom/client';
import App from '../../src/App';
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
let pinnedPins: Array<{ kind: 'note' | 'folder'; path: string }> = [];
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
if (query.has('empty')) { vaultFiles = []; vaultFolders = []; pinnedPins = []; }
if (query.has('manynotes')) {
  const projects = Array.from({ length: 250 }, (_, index) => {
    const num = String(index + 1).padStart(3, '0');
    const name = `Note ${num}.md`;
    return {
      path: `/vault/Projects/${name}`,
      relativePath: `Projects/${name}`,
      name,
      title: `Note ${num}`,
      updatedAt: index + 1,
    };
  });
  vaultFiles = [
    ...projects,
    { path: '/vault/Loose.md', relativePath: 'Loose.md', name: 'Loose.md', title: 'Loose', updatedAt: 1 },
  ];
  vaultFolders = ['Projects'];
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
let readFailuresLeft = query.has('readfail') ? 2 : query.has('readfail-once') ? 1 : 0;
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
    darkVariant: query.has('pure-black') ? 'pure-black' : (query.get('darkVariant') || query.get('variant') || 'default'),
    liquidGlassOpacity: 0.93,
    glossEffects: query.get('effects') || 'balanced',
    backgroundEnvironment: query.get('bg') || 'none',
    // 'notebook' composes the library; any other page composes the AI sidebar
    // (App hides the sidebar on the Notebook page, which owns its own chat).
    startupView: query.get('view') || 'notebook',
    aiPanelOpenOnStart: true,
    sidebarCollapsedOnStart: false,
    graph3dStyle: query.get('graph3d') || 'regular',
    brainDisplay: query.get('braindisplay') || 'living',
  },
  linking: { backfillOnVaultOpen: false },
  system: { watchVault: false, syncH1OnStartup: false, versionRetentionDays: 0 },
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
let localQwenInstalled = query.has('qwen-ready');
let localQwenRunning = false;
let localQwenTier = 'qwen3.5-9b';
const customFontsFixture: Array<{ id: string; family: string; fileName: string; format: 'ttf' | 'otf' | 'woff2'; sizeBytes: number }> =
  query.has('custom-font')
    ? [{ id: 'font_fixture1', family: 'Fixture Sans', fileName: 'FixtureSans.ttf', format: 'ttf', sizeBytes: 48210 }]
    : [];
const documentId = 'a'.repeat(64);
let researchSession: any = null;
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
const emitEvent = (event: string, payload: unknown) => {
  for (const id of eventHandlers[event] ?? []) eventCallbacks[id]?.({ event, id, payload });
};
Object.assign(window, {
  fixtureEmit: emitEvent,
  fixtureEventCount: (event: string) => eventHandlers[event]?.size ?? 0,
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
        case 'write_file': if (query.has('research')) noteContents[args.filePath] = args.content; return null;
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
        case 'get_runtime_config': return structuredClone(settings);
        case 'save_runtime_config':
          if (query.has('settings-save-error')) throw new Error('Disk unavailable');
          return { settings: structuredClone(args.config), runtimeWarning: query.has('runtime-warning') ? 'ONNX dependency unavailable (Windows error 126)' : null };
        case 'purge_expired_history': return null;
        case 'index_vault':
          if (query.has('largevault')) {
            return {
              files: [],
              folders: [],
              truncated: true,
              totalNotes: vaultFiles.length,
              indexing: false,
            };
          }
          return { files: structuredClone(vaultFiles), folders: [...vaultFolders] };
        case 'get_notes_metadata': {
          const paths = (args.paths ?? []) as string[];
          return paths
            .map((path) => vaultFiles.find((file) => file.path === path))
            .filter(Boolean)
            .map((file) => structuredClone(file));
        }
        case 'list_notes': {
          const q = (args.query ?? {}) as any;
          const norm = (value: string) => String(value ?? '').replace(/\\/g, '/');
          let rows = structuredClone(vaultFiles) as typeof vaultFiles;
          const directParent = (relativePath: string) => {
            const parts = norm(relativePath).split('/');
            parts.pop();
            return parts.join('/');
          };
          if (q.parentFolder !== undefined && q.parentFolder !== null) {
            const parent = norm(q.parentFolder).replace(/^\/+|\/+$/g, '');
            rows = rows.filter((file) => directParent(file.relativePath) === parent);
          } else if (q.folder) {
            const folder = norm(q.folder).replace(/^\/+|\/+$/g, '');
            rows = rows.filter((file) => directParent(file.relativePath) === folder);
          } else {
            rows = rows.filter((file) => !norm(file.relativePath).includes('/'));
          }
          if (q.tag) {
            const wanted = String(q.tag).replace(/^[@#]+/, '').toLowerCase();
            const paths = new Set(
              (topicGroupsFixture.find(([tag]) => tag.toLowerCase() === wanted)?.[1] ?? []).map(([path]) => path),
            );
            rows = rows.filter((file) => paths.has(file.path));
          }
          rows.sort((a, b) => a.title.localeCompare(b.title));
          const limit = Math.max(1, Math.min(500, Number(q.limit ?? 100)));
          const start = Math.max(0, Number(q.cursor ?? 0) || 0);
          const page = rows.slice(start, start + limit);
          const nextCursor = start + limit < rows.length ? String(start + limit) : null;
          return { items: page, nextCursor };
        }
        case 'list_folders': {
          const parent = String(args.query?.parent ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
          const searchQuery = String(args.query?.query ?? '').trim().toLowerCase();
          const folderLimit = Math.max(1, Math.min(500, Number(args.query?.limit ?? 500)));
          const entries = new Map<string, { path: string; parent: string; name: string; noteCount: number; childCount: number }>();
          const addFolder = (path: string) => {
            if (!path) return;
            const parts = path.split('/').filter(Boolean);
            const name = parts.pop() ?? path;
            const par = parts.join('/');
            if (!entries.has(path)) entries.set(path, { path, parent: par, name, noteCount: 0, childCount: 0 });
            addFolder(par);
          };
          vaultFolders.forEach((folder) => addFolder(String(folder).replace(/\\/g, '/')));
          const directCounts = new Map<string, number>();
          vaultFiles.forEach((file) => {
            const parts = String(file.relativePath).replace(/\\/g, '/').split('/');
            parts.pop();
            const folder = parts.join('/');
            if (folder) {
              addFolder(folder);
              directCounts.set(folder, (directCounts.get(folder) ?? 0) + 1);
            }
          });
          for (const entry of entries.values()) {
            entry.noteCount = directCounts.get(entry.path) ?? 0;
            entry.childCount = Array.from(entries.values()).filter((child) => child.parent === entry.path).length;
          }
          const allEntries = Array.from(entries.values());
          if (searchQuery) {
            return {
              items: allEntries
                .filter((entry) => entry.path.toLowerCase().includes(searchQuery))
                .sort((a, b) => a.path.localeCompare(b.path))
                .slice(0, folderLimit),
            };
          }
          return {
            items: allEntries
              .filter((entry) => entry.parent === parent)
              .sort((a, b) => a.name.localeCompare(b.name)),
          };
        }
        case 'get_graph_topics': {
          const limitTopics = Math.max(1, Math.min(100, Number(args.limitTopics ?? 30)));
          const notesPerTopic = Math.max(1, Math.min(100, Number(args.notesPerTopic ?? 25)));
          return topicGroupsFixture.slice(0, limitTopics).map(([tag, notes]) => [tag, notes.slice(0, notesPerTopic)]);
        }
        case 'scan_note_mentions': {
          const content = String(args.content ?? '');
          const out: Array<{ target_note_id: string; matched_text: string; start: number; end: number }> = [];
          const notePath = args.notePath == null ? null : String(args.notePath);
          for (const file of vaultFiles) {
            if (file.path === notePath) continue;
            const title = String(file.title ?? '');
            if (title.length < 2) continue;
            const idx = content.toLowerCase().indexOf(title.toLowerCase());
            if (idx >= 0) out.push({ target_note_id: file.path, matched_text: content.slice(idx, idx + title.length), start: idx, end: idx + title.length });
          }
          return out;
        }
        case 'list_topics': {
          const limit = Math.max(1, Math.min(500, Number(args.query?.limit ?? 100)));
          const start = Math.max(0, Number(args.query?.cursor ?? 0) || 0);
          const rows = topicGroupsFixture.map(([tag, notes]) => ({ tag, count: notes.length }));
          const page = rows.slice(start, start + limit);
          return { items: page, nextCursor: start + limit < rows.length ? String(start + limit) : null };
        }
        case 'resolve_notes': {
          const refs = (args.refs ?? []) as string[];
          const norm = (value: string) => String(value ?? '').replace(/\\/g, '/').replace(/\.md$/i, '').toLowerCase();
          const out: any[] = [];
          for (const raw of refs) {
            const wanted = norm(raw);
            if (!wanted) continue;
            const found = vaultFiles.find((file) => {
              const path = norm(file.path);
              const rel = norm(file.relativePath);
              const base = rel.split('/').pop() ?? '';
              const title = String(file.title ?? '').toLowerCase();
              return path === wanted || rel === wanted || base === wanted || title === wanted || title === wanted.split('/').pop();
            });
            if (found && !out.some((entry) => entry.path === found.path)) out.push(structuredClone(found));
          }
          return out;
        }
        case 'count_notes': {
          const folder = String(args.folder ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
          if (!folder) return vaultFiles.length;
          return vaultFiles.filter((file) => String(file.relativePath).replace(/\\/g, '/').startsWith(`${folder}/`)).length;
        }
        case 'list_pins': {
          const entries: any[] = [];
          for (const pin of [...pinnedPins].reverse()) {
            if (pin.kind === 'note') {
              const file = vaultFiles.find((entry) => entry.path === pin.path);
              if (file) entries.push({ kind: 'note', note: structuredClone(file) });
            } else {
              const path = pin.path.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
              const parts = path.split('/').filter(Boolean);
              const name = parts.pop() ?? path;
              const parent = parts.join('/');
              const noteCount = vaultFiles.filter((file) => {
                const dir = String(file.relativePath).replace(/\\/g, '/').split('/').slice(0, -1).join('/');
                return dir === path;
              }).length;
              const childCount = Array.from(new Set(vaultFolders.map((folder) => String(folder).replace(/\\/g, '/'))))
                .filter((folder) => folder.startsWith(`${path}/`) && folder.slice(path.length + 1).split('/').length === 1)
                .length;
              entries.push({ kind: 'folder', folder: { path, parent, name, noteCount, childCount } });
            }
          }
          return entries;
        }
        case 'set_pin': {
          const kind = args.kind === 'folder' ? 'folder' : 'note';
          const path = String(args.path ?? '');
          if (args.pinned) {
            if (!pinnedPins.some((pin) => pin.kind === kind && pin.path === path)) {
              pinnedPins.push({ kind, path });
            }
          } else {
            pinnedPins = pinnedPins.filter((pin) => !(pin.kind === kind && pin.path === path));
          }
          return null;
        }
        case 'create_file': return `/vault/${args.relativePath}`;
        case 'read_note_chunk': {
          if (readFailuresLeft > 0) {
            readFailuresLeft -= 1;
            throw new Error('READ_FAILED: fixture note read failed transiently');
          }
          const note = vaultFiles.find(file => file.path === args.path);
          const text = noteContents[args.path] ?? `# ${note?.title ?? 'Note'}\n\nA fixture note for workspace layout and resizing.\n`;
          return { text, revision: 'fixture-1', nextOffset: null, bytes: new TextEncoder().encode(text).length };
        }
        case 'get_vault_dictionary': return query.has('mentions')
          ? [['/vault/Research/Field notes.md', 'Field notes'], ['/vault/Loose.md', 'Loose']]
          : [];
        case 'get_denied_links':
        case 'get_backlinks_for_note':
        case 'get_incoming_backlinks':
        case 'find_semantic_related_notes':
        case 'find_block_related_notes': return [];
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
          const tag = String(search.tag ?? '').replace(/^[@#]+/, '').toLowerCase();
          const text = String(search.text ?? '').toLowerCase();
          const special = !tag && (
            text.includes('heading') || text.includes('alias') || text.includes('block') || text.includes('content')
          );
          const baseFiles = vaultFiles.filter(
            (file) => !tag || file.title.toLowerCase().includes(tag) || tag === 'research' || tag === 'loose',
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
          researchSession = { sessionId: 'ses1', jobId: 'job1', query: args.query, depth: args.depth, includeWeb: args.includeWeb, useSources: args.useSources, collectionId: args.collectionId ?? null, status: 'running', phase: 'planning', progress: 0, candidates: [], addedKeys: [], error: null, created: 1 };
          return { jobId: 'job1', sessionId: 'ses1' };
        }
        case 'research_get': return structuredClone(researchSession ?? { sessionId: 'ses1', jobId: 'job1', query: '', depth: 'discover', includeWeb: true, useSources: false, collectionId: null, status: 'running', phase: 'planning', progress: 0, candidates: [], addedKeys: [], error: null, created: 1 });
        case 'research_cancel': if (researchSession) researchSession.status = 'cancelled'; return;
        case 'research_add_sources': {
          const collection = collections.find((c) => c.id === args.collectionId);
          if (!collection) throw new Error('Notebook not found');
          collection.sourceIds = [...new Set([...collection.sourceIds, ...args.keys])];
          return structuredClone(collection);
        }
        case 'research_create_notes': {
          const folder = `Researched Sources/${args.folder}`;
          return { folder, paths: (args.keys as string[]).map((key) => `${folder}/${String(key).replace(/[^a-z0-9]+/gi, '-')}.md`) };
        }
        case 'research_preview': return { title: `Preview ${args.key}`, text: `Extracted text for ${args.key}.`, url: 'https://example.com/preview', chars: 32 };
        case 'research_add_url': {
          const collection = collections.find((c) => c.id === args.collectionId);
          if (!collection) throw new Error('Notebook not found');
          collection.sourceIds.push(args.url);
          return structuredClone(collection);
        }
        case 'rename_file': return null;
        case 'get_graph': return { nodes: [{ id: '/vault/A/Note.md', title: 'Note', exists: true }, { id: '/vault/Loose.md', title: 'Loose', exists: true }], links: [{ source: '/vault/A/Note.md', target: '/vault/Loose.md' }] };
        // Full vault paths exercise withTopics' suffix resolution against the
        // vault-relative ids produced by noteGraph.
        case 'get_topic_groups': {
          if (topicFailActive) throw new Error('Topic index unavailable');
          return structuredClone(topicGroupsFixture);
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
        case 'study_save_as_note': return { relativePath: 'Notebook/Learning/Saved Material.md' };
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
              const query = String(payload.query ?? '').toLowerCase();
              const byQuery = (rows: typeof items) =>
                !query
                  ? rows
                  : rows.filter(
                      s =>
                        String(s.title ?? '').toLowerCase().includes(query) ||
                        String(s.path ?? '').toLowerCase().includes(query),
                    );
              if (typeof payload.path === 'string' && payload.path) {
                const wanted = payload.path.replace(/\\/g, '/').replace(/^\/+/, '').toLowerCase();
                const exact = items.filter(
                  s => String(s.path ?? '').replace(/\\/g, '/').replace(/^\/+/, '').toLowerCase() === wanted,
                );
                if (exact.length || !query) return { items: exact, nextOffset: null };
              }
              return { items: byQuery(items), nextOffset: null };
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
                    { id: 'msg-assistant', sessionId: payload.id ?? 'chat-fixture', role: 'assistant', content: 'Osmosis is diffusion of water.', metadata: null, createdAt: 2 },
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
  </StrictMode>
);
