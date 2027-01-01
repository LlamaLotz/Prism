import { EditorToolbar, type EditorMode, type EditorToolAction } from './editor/EditorToolbar';
import { NoteProperties } from './editor/NoteProperties';
import {
  extractInlineTags,
  findInlineTagTokens,
  mergeNoteTags,
  propertyChange,
  readProperties,
  removeInlineTag,
  tagKey,
  type PropertyKey,
} from './editor/properties';
import { MarkdownView } from './editor/MarkdownView';
import { research, openPdf } from '../services/research';
import './editor/editor.css';
import { registerEditorRelocation } from '../services/editorRelocation';
import { forgetUnsaved, LARGE_NOTE_BYTES, pendingSave, unsavedText } from '../services/noteIO';
import { fitsHistory } from '../services/noteHistory';
import { buildSparseLineIndex, getLineRange, type SparseLineIndex } from '../utils/largeText';
import { AIEnhancements } from './AIEnhancements';
import { useDocumentImports } from './DocumentImports';
import type { WorkspacePaneControls } from './NoteGraphWorkspace';
import React, { useState, useEffect, useLayoutEffect, useRef, useMemo, useCallback } from 'react';
import { Eye, Edit2, Edit3, FileText, Calendar, Link2, ChevronUp, ChevronDown, X, Search, Anchor, Wand2, Info, Copy, Check, Scissors, History as HistoryIcon, RotateCcw, Sparkles, Paperclip, ClipboardPaste, Hash, ScanSearch } from './icons';
import { useContextMenu, type ContextMenuEntry, type ContextMenuResolution } from '../services/contextMenuBus';
import { copyText } from '../utils/clipboard';
import { NoteFile, WikiLink, NoteVersionInfo, AppSettings, type ResolvedNoteRef, type IncomingMention } from '../types';
import { getNoteLookupIndex, resolveNote } from './editor/NoteLink';
import { segmentContent, extractWikiLinks, findBlockLine, findLinkAtOffset, parseMarkdownLinkTarget, parseWikiLinkTarget } from '../utils/markdownParser';
import { formatNote } from '../utils/formatter';
import { planNoteSplit, sanitizeFolderName } from '../utils/splitter';
import { markdownOutline, type OutlineEntry } from '../utils/structurePreview';
import {
  parseStructureError,
  structure,
  type NoteFormatPreview,
  type NoteSplitPlan,
  type StructureErrorInfo,
  type StructureInspection,
  type StructureModelStatus,
  type StructureSplitMode,
} from '../services/structure';
import { FormatPreviewDialog } from './editor/FormatPreviewDialog';
import { SplitPreviewDialog, type SplitPreviewPlan } from './editor/SplitPreviewDialog';
import { linkerToolActions } from './LinkerToolbar';
import { LinkHub } from './LinkHub';
import { VersionHistoryRuler } from './VersionHistoryRuler';
import { ResizeHandle } from './ResizeHandle';
import { appController, type EditorBridgeHandlers } from '../services/appController';
import { registerEditorDraftProvider } from '../services/editorDraft';
import { toast } from '../services/toast';
import {
  linkerService,
  LinkMention,
  BacklinkInfo,
  DeniedLink,
  resolveNoteRefsForNote,
  resolveNoteRefsBatched,
  createNoteRefCache,
  cachedRefsForNote,
  clearNoteRefCache,
  listenVaultResync,
  findLoadedNotes,
  noteIndexKey,
  mapMentionsThroughChanges,
} from '../services/linkerService';
import {
  findSemanticRelatedNotes,
  findSemanticBlockMatches,
  generateAndStoreEmbedding,
  SemanticMatch,
  BlockMatch,
} from '../services/semantic';
import { listen } from '@tauri-apps/api/event';
import { tauriAPI } from '../types';
import { EditorView, keymap, lineNumbers, highlightActiveLine, Decoration, ViewUpdate, WidgetType } from '@codemirror/view';
import { EditorState, StateEffect, StateField, Range, Text, Transaction, Compartment, ChangeSet } from '@codemirror/state';
import { history, historyKeymap, defaultKeymap, indentWithTab, undo, redo, undoDepth, redoDepth } from '@codemirror/commands';
import { markdown, markdownLanguage } from '@codemirror/lang-markdown';
import { HighlightStyle, syntaxHighlighting, defaultHighlightStyle } from '@codemirror/language';
import { oneDark } from '@codemirror/theme-one-dark';
import { tags as highlightTags } from '@lezer/highlight';
import { appLogger } from '../services/appLogger';
import { useDialog } from './DialogProvider';
import { createErrorDetails, createRawErrorDetails, ErrorDetails } from '../utils/errors';
import {
  extractKeywords,
  findKeywordRanges,
  keywordToken,
  normalizeKeyword,
  stripKeywordTokens,
  LOCAL_KEYWORD_TOKEN_RE,
} from '../utils/keywords';

// Windowed rendering: estimated height of a preview line (px) + overscan buffer
const PREVIEW_LINE_HEIGHT = 28;
const PREVIEW_BUFFER = 12;

// Notes above this size get the heavy paths disabled: no semantic/block
// embedding (see MAX_EMBED_CHARS in Rust), plain-text CodeMirror (no Lezer
// parse), and per-keystroke scans are skipped. A 512-token embedding of a
// multi-MB note is noise anyway.
const LARGE_NOTE_CHARS = 200_000;

// During a block jump the preview temporarily renders beyond the window so the
// target line element is guaranteed to exist. For huge notes rendering *all*
// lines would mount 100k+ DOM nodes, so the full render is capped to a band
// around the target line (the target is always inside the band). The number of
// lines above which windowed rendering kicks in is the Editor setting
// `fullRenderLineThreshold`.
const FULL_RENDER_BAND = 4_000;

// Pause before auto-rescanning all link types while the user types
const SCAN_DEBOUNCE_MS = 1000;

// Semantic (ONNX) results can only change after a re-embed, which happens at
// most once per save-pause — re-querying them on every keystroke-pause just
// burns CPU. They refresh on this cadence, or immediately when embeddings
// finish (semanticRefreshToken bump).
const SEMANTIC_SCAN_THROTTLE_MS = 10_000;
/** Words of the backend's answer while the first semantic index build runs. */
const INDEX_BUILDING = 'semantic index is still being built';
const INDEX_RETRY_MS = 15_000;

// Parses extraction metadata (engine/method + source file or URL) out of the
// note body. Two sources are supported: YAML frontmatter keys written by the
// extractor pipelines, and the standard markdown header lines
// (`**Engine:**`, `**Source URL:**`, `**Source File:**`, `**Source:**`) that
// the master extractor writes into every clean note.
function getNoteExtractionMetadata(content: string): { extractionMethod: string | null; source: string | null } {
  if (!content) return { extractionMethod: null, source: null };

  let extractionMethod: string | null = null;
  let source: string | null = null;

  const yamlMatch = content.match(/^---\r?\n([\s\S]*?)\r?\n---/);
  if (yamlMatch) {
    for (const line of yamlMatch[1].split('\n')) {
      const colonIdx = line.indexOf(':');
      if (colonIdx < 0) continue;
      const key = line.slice(0, colonIdx).trim().toLowerCase();
      let value = line.slice(colonIdx + 1).trim().replace(/^['"]|['"]$/g, '');
      if (value.startsWith('[')) value = value.replace(/^\[|\]$/g, '');
      if (!value) continue;
      if (['engine', 'extraction_method', 'extraction-method', 'method'].includes(key)) {
        extractionMethod = value;
      } else if (['source', 'source_url', 'source-url', 'source_file', 'source-file', 'url', 'file'].includes(key)) {
        source = value;
      }
    }
  }

  if (!extractionMethod) {
    const engineMatch = content.match(/^\*\*Engine:\*\*\s*(.+)$/im);
    if (engineMatch) {
      extractionMethod = engineMatch[1].trim().replace(/^`|`$/g, '');
    }
  }

  if (!source) {
    const sourceUrlMatch = content.match(/^\*\*Source URL:\*\*\s*(.+)$/im);
    const sourceFileMatch = content.match(/^\*\*Source File:\*\*\s*(.+)$/im);
    const sourceMatch = content.match(/^\*\*Source:\*\*\s*(.+)$/im);
    if (sourceUrlMatch) {
      source = sourceUrlMatch[1].trim().replace(/^`|`$/g, '');
    } else if (sourceFileMatch) {
      source = sourceFileMatch[1].trim().replace(/^`|`$/g, '');
    } else if (sourceMatch) {
      source = sourceMatch[1].trim().replace(/^`|`$/g, '');
    }
  }

  return { extractionMethod, source };
}

// ---- CodeMirror flash-highlight machinery ----------------------------------
// `flashLineEffect` marks a target line; the StateField renders a line
// decoration whose class alternates (flash-a / flash-b) so re-clicking the
// same link restarts the CSS animation (the animation-name actually changes).
const flashLineEffect = StateEffect.define<{ line: number; ts: number }>();

const flashField = StateField.define<{ line: number; cls: string }>({
  create: () => ({ line: -1, cls: '' }),
  update(value, tr) {
    let v = value;
    for (const e of tr.effects) {
      if (e.is(flashLineEffect)) {
        v = { line: e.value.line, cls: `block-highlight ${e.value.ts % 2 ? 'flash-b' : 'flash-a'}` };
      }
    }
    if (tr.docChanged && v.line >= 0 && v.line > tr.newDoc.lines) {
      v = { line: -1, cls: '' };
    }
    return v;
  },
  provide: (f) =>
    EditorView.decorations.from(f, (v) => (view) => {
      if (v.line <= 0) return Decoration.none;
      const line = view.state.doc.line(v.line);
      return Decoration.set([Decoration.line({ class: v.cls }).range(line.from)]);
    }),
});

const cmTheme = EditorView.theme({
  '&': { height: '100%', fontSize: '13px' },
  '.cm-scroller': {
    fontFamily: 'var(--font-editor, var(--font-sans))',
    lineHeight: '1.65',
  },
  '.cm-content': { padding: '28px 24px' },
});

// ---- Light / dark CodeMirror theme -----------------------------------------
// oneDark is a dark-only surface (#282c34). It must never sit in the base
// extension list or every light-mode note renders as a charcoal rectangle.
// A Compartment swaps the theme atomically (preserving doc, selection and
// scroll position) when the app toggles dark <-> light.
const cmDarkTheme = EditorView.theme(
  {
    '&': {
      colorScheme: 'dark',
      // Follow the active dark palette (Default Dark, Pure Black) instead of
      // oneDark's fixed #282c34 charcoal.
      backgroundColor: 'var(--color-bg-primary, #0c0c0c)',
      color: 'var(--color-text-primary, #f5f2f2)',
    },
    '.cm-content': {
      caretColor: 'var(--color-text-primary, #f5f2f2)',
    },
    '.cm-cursor, .cm-dropCursor': {
      borderLeftColor: 'var(--color-text-primary, #f5f2f2)',
    },
    '.cm-gutters': {
      backgroundColor: 'var(--color-bg-primary, #0c0c0c)',
      color: 'var(--color-text-muted, #a1a1aa)',
      // Match the light theme's 1px gutter rule so a live theme swap never
      // changes the content width and re-wraps lines mid-scroll.
      borderRight: '1px solid var(--color-border, #383737)',
    },
  },
  { dark: true },
);

const cmLightTheme = EditorView.theme(
  {
    '&': {
      backgroundColor: 'var(--color-bg-primary, #f8fafc)',
      color: 'var(--color-text-primary, #0f172a)',
    },
    '.cm-content': {
      caretColor: 'var(--color-text-primary, #0f172a)',
    },
    '.cm-cursor, .cm-dropCursor': {
      borderLeftColor: 'var(--color-text-primary, #0f172a)',
    },
    '.cm-gutters': {
      backgroundColor: 'var(--color-bg-primary, #f8fafc)',
      color: 'var(--color-text-muted, #475569)',
      borderRight: '1px solid var(--color-border, #cbd5e1)',
    },
    '.cm-activeLine': {
      backgroundColor: 'rgba(15, 23, 42, 0.04)',
    },
    '.cm-activeLineGutter': {
      backgroundColor: 'rgba(15, 23, 42, 0.06)',
      color: 'var(--color-text-primary, #0f172a)',
    },
    '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
      backgroundColor: 'color-mix(in srgb, var(--color-brand-500) 20%, transparent)',
    },
  },
  { dark: false },
);

// High-contrast light-paper syntax palette: every colour clears 4.5:1 on both
// #ffffff and #f8fafc surfaces.
const cmLightHighlightStyle = HighlightStyle.define([
  {
    tag: [
      highlightTags.heading1,
      highlightTags.heading2,
      highlightTags.heading3,
      highlightTags.heading4,
      highlightTags.heading5,
      highlightTags.heading6,
    ],
    color: '#0f172a',
    fontWeight: '600',
  },
  { tag: highlightTags.strong, color: '#0f172a', fontWeight: '600' },
  { tag: highlightTags.emphasis, color: '#1e293b' },
  { tag: [highlightTags.link, highlightTags.url], color: '#1d4ed8', textDecoration: 'underline' },
  { tag: [highlightTags.monospace, highlightTags.labelName], color: '#0f766e' },
  { tag: [highlightTags.quote, highlightTags.comment], color: '#475569' },
  { tag: [highlightTags.processingInstruction, highlightTags.meta, highlightTags.contentSeparator], color: '#475569' },
  { tag: [highlightTags.string, highlightTags.escape, highlightTags.character], color: '#b45309' },
  { tag: highlightTags.keyword, color: '#1d4ed8' },
  { tag: highlightTags.strikethrough, textDecoration: 'line-through' },
  { tag: highlightTags.invalid, color: '#b91c1c' },
]);

const editorThemeExtension = (light: boolean) =>
  light
    ? [
        syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
        syntaxHighlighting(cmLightHighlightStyle),
        cmLightTheme,
      ]
    : [cmDarkTheme, oneDark];

// ---- Find-in-note machinery ------------------------------------------------
// One shared match list drives highlighting + navigation in BOTH modes:
// CodeMirror decorations (edit) and the markdown renderer (preview).
interface SearchMatch {
  line: number; // 1-based line number
  from: number; // absolute offset in the raw doc
  to: number;   // absolute end offset in the raw doc
  ch: number;   // 0-based char offset of the match within its line
}

function findMatches(doc: string, query: string, caseSensitive: boolean, maxMatches = Number.POSITIVE_INFINITY): SearchMatch[] {
  if (!query) return [];
  const needle = caseSensitive ? query : query.toLowerCase();
  const matches: SearchMatch[] = [];
  let offset = 0;
  let line = 1;
  let lineStart = 0;
  // Scan line-by-line so very large notes don't allocate another full-size
  // lower-cased copy and a full-document line-start table for every search.
  while (offset <= doc.length) {
    const lineEnd = doc.indexOf('\n', offset);
    const end = lineEnd < 0 ? doc.length : lineEnd;
    const rawLine = doc.slice(offset, end);
    const haystack = caseSensitive ? rawLine : rawLine.toLowerCase();
    let idx = 0;
    while (idx <= haystack.length - needle.length) {
      const found = haystack.indexOf(needle, idx);
      if (found < 0) break;
      matches.push({ line, from: lineStart + found, to: lineStart + found + needle.length, ch: found });
      idx = found + Math.max(needle.length, 1);
      if (matches.length >= maxMatches) return matches;
    }
    if (lineEnd < 0) break;
    offset = lineEnd + 1;
    lineStart = offset;
    line++;
  }
  return matches;
}

const setSearchQueryEffect = StateEffect.define<{ query: string; caseSensitive: boolean; matches?: SearchMatch[] }>();
const setSearchActiveEffect = StateEffect.define<number>();

// Renders all search matches as .search-match decorations, with the active
// match additionally marked .search-match-active. Recomputes when the query
// changes or the document is edited.
const searchField = StateField.define<{
  query: string;
  caseSensitive: boolean;
  matches: SearchMatch[];
  active: number;
}>({
  create: () => ({ query: '', caseSensitive: false, matches: [], active: -1 }),
  update(value, tr) {
    let v = value;
    for (const e of tr.effects) {
      if (e.is(setSearchQueryEffect)) {
        const matches = e.value.matches ?? findMatches(tr.state.doc.toString(), e.value.query, e.value.caseSensitive);
        v = {
          query: e.value.query,
          caseSensitive: e.value.caseSensitive,
          matches,
          active: matches.length ? 0 : -1,
        };
      } else if (e.is(setSearchActiveEffect)) {
        v = { ...v, active: e.value };
      }
    }
    if (tr.docChanged && v.query) {
      // React owns the debounced, bounded result set; never rescan a large CM
      // document synchronously from the transaction update path.
      v = { ...v, matches: [], active: -1 };
    }
    return v;
  },
  provide: (f) =>
    EditorView.decorations.from(f, (v) => {
      if (!v.query || v.matches.length === 0) return Decoration.none;
      const ranges: Range<Decoration>[] = [];
      for (let i = 0; i < v.matches.length; i++) {
        const m = v.matches[i];
        const cls = i === v.active ? 'search-match search-match-active' : 'search-match';
        ranges.push(Decoration.mark({ class: cls }).range(m.from, m.to));
      }
      return Decoration.set(ranges);
    }),
});

// Decorates "@Topic" keyword groups in the edit mode with a pill mark, so they
// read as groupings rather than plain text. Uses the shared properties scanner
// so emails, frontmatter, code fences, inline code and [[wikilinks]] are never
// styled as tags. Only mounted for non-oversized notes.
const topicTagMark = Decoration.mark({ class: 'topic-tag' });

const buildTopicTagRanges = (doc: Text): Range<Decoration>[] => {
  const tokens = findInlineTagTokens(doc.toString());
  if (!tokens.length) return [];
  return tokens.map((token) => topicTagMark.range(token.start, token.end));
};

const topicTagField = StateField.define<Range<Decoration>[]>({
  create(state) {
    return buildTopicTagRanges(state.doc);
  },
  update(value, tr) {
    if (!tr.docChanged) return value;
    return buildTopicTagRanges(tr.newDoc);
  },
  provide: (f) => EditorView.decorations.from(f, (v) => Decoration.set(v, true)),
});

// Hidden local keywords (`---kw---`): metadata managed from the LinkHub. The
// raw text stays in the file (source of truth), but in edit mode the token is
// replaced with a visible yellow pill (the keyword color), so declared
// keywords read as keywords rather than vanishing (or showing raw dashes).
class LocalKeywordWidget extends WidgetType {
  constructor(private keyword: string) {
    super();
  }
  eq(other: LocalKeywordWidget) {
    return other.keyword === this.keyword;
  }
  toDOM() {
    const span = document.createElement('span');
    span.className = 'keyword-tag';
    span.textContent = this.keyword;
    return span;
  }
  ignoreEvent() {
    return true;
  }
}

const buildKeywordRanges = (doc: Text): Range<Decoration>[] => {
  const ranges: Range<Decoration>[] = [];
  for (let lineNo = 1; lineNo <= doc.lines; lineNo++) {
    const line = doc.line(lineNo);
    LOCAL_KEYWORD_TOKEN_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = LOCAL_KEYWORD_TOKEN_RE.exec(line.text)) !== null) {
      const from = line.from + m.index;
      ranges.push(
        Decoration.replace({ widget: new LocalKeywordWidget(m[1]) }).range(from, from + m[0].length)
      );
    }
  }
  return ranges;
};

const localKeywordField = StateField.define<Range<Decoration>[]>({
  create(state) {
    return buildKeywordRanges(state.doc);
  },
  update(value, tr) {
    if (!tr.docChanged) return value;
    return buildKeywordRanges(tr.newDoc);
  },
  provide: (f) => EditorView.decorations.from(f, (v) => Decoration.set(v, true)),
});

interface EditorProps {
  note: NoteFile | null;
  allNotes: NoteFile[];
  vaultPath: string;
  settings: AppSettings;
  onSaveContent: (filePath: string, content: string) => Promise<void>;
  onWikiLinkClick: (targetTitle: string, blockId?: string) => void;
  scrollRequest?: { blockId?: string; line?: number; ts: number } | null;
  semanticRefreshToken?: number;
  /** Invoked after the note is split into sections (refresh notes + graph). */
  onVaultChanged?: () => void;
  /** Local-state-only sync after an atomic backend split persisted the parent. */
  onContentSynced?: (filePath: string, content: string) => void;
  /** Total vault notes (retained for callers; mention scans are backend-side). */
  vaultNoteCount?: number;
  onEditorModeChange?: (mode: EditorMode) => void;
  paneControls?: WorkspacePaneControls;
  /** True while the active note's content is being read from disk. */
  isLoadingContent?: boolean;
  /** Human-readable read failure for the active note (shows a Retry bar). */
  loadError?: string | null;
  onRetryLoad?: () => void;
}

/** The TS formatter is a fallback only; skip it on enormous notes so the UI
 *  never blocks trying to build a preview. */
const MAX_FALLBACK_FORMAT_CHARS = 2_000_000;

interface FormatDialogState {
  requestContent: string;
  preview: NoteFormatPreview | null;
  outlineBefore: OutlineEntry[];
  loading: boolean;
  usedFallback: boolean;
  /** Opt-in semantic heading pass for the current preview. */
  generateHeadings: boolean;
  error: StructureErrorInfo | null;
  staleError: string | null;
  applying: boolean;
}

interface SplitDialogState {
  requestContent: string;
  inspection: StructureInspection | null;
  loading: boolean;
  loadError: StructureErrorInfo | null;
  modelStatus: StructureModelStatus | null;
  modelStatusError: StructureErrorInfo | null;
  fallbackPlan: SplitPreviewPlan | null;
  mode: StructureSplitMode;
  headingLevel: number | null;
  plan: SplitPreviewPlan | null;
  planContent: string | null;
  planning: boolean;
  planError: StructureErrorInfo | null;
  applyError: StructureErrorInfo | null;
  staleError: string | null;
  applying: boolean;
}

const normalizeAbsolutePath = (value: string) =>
  value.replace(/\\/g, '/').replace(/\/+/g, '/').replace(/\/+$/, '').toLowerCase();

export const Editor: React.FC<EditorProps> = ({
  note,
  allNotes,
  vaultPath,
  settings,
  onSaveContent,
  onWikiLinkClick,
  scrollRequest,
  semanticRefreshToken = 0,
  onVaultChanged,
  onContentSynced,
  vaultNoteCount = 0,
  onEditorModeChange,
  paneControls,
  isLoadingContent = false,
  loadError = null,
  onRetryLoad,
}) => {
  const { confirm } = useDialog();
  const documentImports = useDocumentImports();
  // Legacy editor-mode preferences are normalized on load and again here so
  // the editor can never open into the retired mode.
  const [mode, setMode] = useState<EditorMode>(
    settings.editor.defaultMode === 'preview' ? 'preview' : 'edit'
  );
  // Bumped on every CodeMirror doc change so the toolbar Undo/Redo buttons
  // re-evaluate their disabled state against the live history depth.
  const [histTick, setHistTick] = useState(0);
  const [content, setContent] = useState('');
  const [isSaved, setIsSaved] = useState(true);
  const dirtyPathsRef = useRef(new Set<string>());
  const publishStudyDirty = useCallback((path: string, dirty: boolean) => {
    if (dirty) dirtyPathsRef.current.add(path);
    else dirtyPathsRef.current.delete(path);
    window.dispatchEvent(new CustomEvent('study-note-dirty', { detail: { path, dirty } }));
  }, []);
  const publishStudySaved = useCallback((path: string, savedContent: string) => {
    // Text typed into a large note is only in the view until it is saved.
    if (noteRef.current?.path === path && (contentRef.current !== savedContent || pendingLargeDoc.current?.path === path)) return;
    publishStudyDirty(path, false);
    if (noteRef.current?.path === path) {
      dirtyRef.current = false;
      setIsSaved(true);
    }
  }, [publishStudyDirty]);
  const publishStudySaveFailed = useCallback((path: string) => {
    publishStudyDirty(path, true);
    if (noteRef.current?.path === path) {
      dirtyRef.current = true;
      setIsSaved(false);
    }
  }, [publishStudyDirty]);
  // Every save the editor makes goes through here. The note is unsaved until
  // the newest save of it has succeeded and the editor still shows that text.
  const saveCountRef = useRef(new Map<string, number>());
  // The last few texts sent to be saved: each comes back through `note.content`.
  const sentTextsRef = useRef(new Map<string, string[]>());
  // The newest save of each note that has not settled yet. Leaving the editor
  // while it runs (or while its failure is being shown) does not repeat it.
  const sendingRef = useRef(new Map<string, { doc: string; done: Promise<void> }>());
  // `again` repeats a save that has failed although its notice is still up.
  const save = useCallback((path: string, doc: string, again = false): Promise<void> => {
    const sending = sendingRef.current.get(path);
    if (sending?.doc === doc && !(again && !pendingSave(path))) return sending.done;
    const count = (saveCountRef.current.get(path) ?? 0) + 1;
    saveCountRef.current.set(path, count);
    const sent = sentTextsRef.current.get(path) ?? [];
    if (sent[sent.length - 1] !== doc) sentTextsRef.current.set(path, [...sent, doc].slice(-4));
    publishStudyDirty(path, true);
    if (noteRef.current?.path === path) {
      dirtyRef.current = true;
      setIsSaved(false);
    }
    const done = saveRef.current(path, doc).then(
      () => {
        if (saveCountRef.current.get(path) !== count) return;
        sendingRef.current.delete(path);
        publishStudySaved(path, doc);
      },
      (error) => {
        if (saveCountRef.current.get(path) === count) {
          sendingRef.current.delete(path);
          // Text that went to a conflict copy is not waiting to be saved.
          if (!error?.conflictCopied) publishStudySaveFailed(path);
        }
        throw error;
      },
    );
    sendingRef.current.set(path, { doc, done });
    return done;
  }, [publishStudyDirty, publishStudySaveFailed, publishStudySaved]);
  // For callers with nothing to add to a failure: the note stays unsaved.
  const saveNow = useCallback((path: string, doc: string) => {
    save(path, doc).catch(() => {});
  }, [save]);
  // Batch-resolved backend references for links missing from the locally
  // loaded notes (paged 1M-note mode).
  const [resolvedRefs, setResolvedRefs] = useState<Map<string, ResolvedNoteRef>>(new Map());
  const [pendingMentions, setPendingMentions] = useState<LinkMention[]>([]);
  const [incomingBacklinks, setIncomingBacklinks] = useState<BacklinkInfo[]>([]);
  const [incomingMentions, setIncomingMentions] = useState<IncomingMention[]>([]);
  const [incomingMentionsTruncated, setIncomingMentionsTruncated] = useState(false);
  const [refResolutionVersion, setRefResolutionVersion] = useState(0);
  const [isScanning, setIsScanning] = useState(false);
  const [isLinkerReady, setIsLinkerReady] = useState(false);
  const [relatedMatches, setRelatedMatches] = useState<SemanticMatch[]>([]);
  const [blockMatches, setBlockMatches] = useState<BlockMatch[]>([]);
  const [semanticLoading, setSemanticLoading] = useState(false);
  const [linkError, setLinkError] = useState<ErrorDetails | null>(null);
  const [indexBuilding, setIndexBuilding] = useState(false);
  // Persisted dismissals (denied suggestions) for the active note. Lifted here
  // so the toolbar badge, LinkHub filtering and the approve/deny flows all see
  // the same set — dismissing every suggestion hides the Review button.
  const [deniedEntries, setDeniedEntries] = useState<DeniedLink[]>([]);
  const [deniedLoaded, setDeniedLoaded] = useState(false);
  const [linkHubVisible, setLinkHubVisible] = useState(
    () =>
      localStorage.getItem('prism_linkhub_visible') === null
        ? settings.appearance.linkHubVisibleByDefault
        : localStorage.getItem('prism_linkhub_visible') !== 'false'
  );
  // The saved default takes effect as soon as it changes; a manual toolbar
  // choice remains valid until then.
  useEffect(() => {
    setLinkHubVisible(settings.appearance.linkHubVisibleByDefault);
  }, [settings.appearance.linkHubVisibleByDefault]);
  const [showNoteMeta, setShowNoteMeta] = useState(false);
  // Time Machine: version timeline for the active note.
  const [showHistory, setShowHistory] = useState(false);
  const linkHubVisibleRef = useRef(linkHubVisible);
  linkHubVisibleRef.current = linkHubVisible;
  const showHistoryRef = useRef(showHistory);
  showHistoryRef.current = showHistory;
  const [aiToolsOpen, setAiToolsOpen] = useState(false);
  const [aiMenuAction, setAiMenuAction] = useState<{ type: 'LINK_SUGGEST' | 'FORMAT' | 'AI_SCAN'; nonce: number } | null>(null);
  const aiReturnFocusRef = useRef<HTMLElement | null>(null);
  const toolsRef = useRef<HTMLDivElement | null>(null);

  const [historyVersions, setHistoryVersions] = useState<NoteVersionInfo[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyError, setHistoryError] = useState<ErrorDetails | null>(null);
  const [restoreError, setRestoreError] = useState<string | null>(null);
  const historyRequestRef = useRef(0);
  const [restoringVersion, setRestoringVersion] = useState(false);
  const [copiedPath, setCopiedPath] = useState(false);
  // Extraction metadata from the sidecar JSON the extractor writes into the
  // vault's "note metadata" folder (`<name>.md.meta.json`). Kept out of the
  // note body on purpose so it only ever surfaces in the Note Metadata modal.
  const [sidecarMeta, setSidecarMeta] = useState<{ source: string | null; extractionMethod: string | null } | null>(null);
  const [formatSnapshot, setFormatSnapshot] = useState<string | null>(null);
  // Safe format preview (backend command, with the TypeScript formatter as a
  // fallback when the command is missing or fails).
  const [formatDialog, setFormatDialog] = useState<FormatDialogState | null>(null);
  const formatRequestSeq = useRef(0);
  // Split preview state: inspection options come from
  // inspect_note_structure; the section plan comes from plan_note_split.
  const [splitDialog, setSplitDialog] = useState<SplitDialogState | null>(null);
  const splitLoadSeq = useRef(0);
  const splitPlanSeq = useRef(0);
  const dialogReturnFocusRef = useRef<HTMLElement | null>(null);
  // Snapshot of the last split: the parent's pre-split content plus the
  // absolute paths of the section files it created, so Undo Split can roll
  // the whole operation back (restore content + delete the new notes).
  const [splitSnapshot, setSplitSnapshot] = useState<{
    parentContent: string;
    createdPaths: string[];
    /** Relative path of the subfolder the section notes were written into. */
    sectionDir: string;
    /** Leaf subfolder name so Undo Split still works after a parent move. */
    sectionFolderName: string;
  } | null>(null);
  // Split-in-progress flag (the section files are created one at a time).
  const [isSplitting, setIsSplitting] = useState(false);
  const [linkHubHeight, setLinkHubHeight] = useState(() => {
    const saved = Number(localStorage.getItem('prism_linkhub_height'));
    return Number.isFinite(saved) && saved > 0
      ? saved
      : settings.appearance.linkHubDefaultHeight;
  });
  useEffect(() => {
    if (!Number.isFinite(settings.appearance.linkHubDefaultHeight)) return;
    setLinkHubHeight(settings.appearance.linkHubDefaultHeight);
  }, [settings.appearance.linkHubDefaultHeight]);
  const toggleLinkHub = (visible: boolean) => {
    setLinkHubVisible(visible);
    localStorage.setItem('prism_linkhub_visible', String(visible));
  };
  const resizeLinkHub = (delta: number) => {
    setLinkHubHeight((h) => {
      const next = Math.min(520, Math.max(140, h - delta));
      localStorage.setItem('prism_linkhub_height', String(next));
      return next;
    });
  };
  const scanDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastScannedPathRef = useRef<string | null>(null);
  const lastSemanticScanRef = useRef(0);
  const firstScanRef = useRef<string | null>(null);
  const scannedTextRef = useRef<string | null>(null);
  // Mirrors `previewScrollTop` without re-renders: used to restore the preview
  // viewport when switching back from edit mode (the preview div unmounts).
  const previewScrollTopRef = useRef(0);
  
  const timerRef = useRef<any>(null);
  // Monotonic jump sequence: lets a stale jump's band-close timer detect it was
  // superseded (user navigated to another match) and back off.
  const jumpSeqRef = useRef(0);
  // Line to re-snap to when the jump band closes. Consumed synchronously by a
  // layout effect in the same frame as the windowed commit (before paint), so
  // the estimate-vs-real drift correction is never visible.
  const pendingSnapLineRef = useRef<number | null>(null);
  // 30s idle debounce for space-optimized version history: records a delta
  // snapshot when the user goes quiet, not on every 800ms autosave.
  const idleHistoryTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const previewRef = useRef<HTMLDivElement | null>(null);
  const cmContainerRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  // Edit Undo/Redo (CodeMirror history): the buttons call the real undo/redo
  // commands (keyboard shortcuts already work via historyKeymap) and disable
  // themselves when the history has nothing to undo/redo — and always in
  // preview mode, where there's nothing to edit. Re-evaluated every render,
  // and histTick forces a re-render after each doc change.
  const canUndo = mode !== 'preview' && !!viewRef.current && undoDepth(viewRef.current.state) > 0;
  const canRedo = mode !== 'preview' && !!viewRef.current && redoDepth(viewRef.current.state) > 0;
  const handleUndo = () => {
    const view = viewRef.current;
    if (view && undo(view)) setHistTick((t) => t + 1);
  };
  const handleRedo = () => {
    const view = viewRef.current;
    if (view && redo(view)) setHistTick((t) => t + 1);
  };
  // Authoritative latest content (mirrored in React state, refs, and the CM doc).
  const contentRef = useRef('');
  const dirtyRef = useRef(false);
  const noteRef = useRef(note);
  noteRef.current = note;
  const saveRef = useRef(onSaveContent);
  saveRef.current = onSaveContent;
  const onWikiLinkClickRef = useRef(onWikiLinkClick);
  onWikiLinkClickRef.current = onWikiLinkClick;
  const [previewScrollTop, setPreviewScrollTop] = useState(0);
  // Theme compartment for the CodeMirror view: lets dark <-> light switch
  // reconfigure syntax/editor theme without rebuilding the view (cursor and
  // scroll position stay put).
  const themeCompartmentRef = useRef(new Compartment());
  const [previewViewportHeight, setPreviewViewportHeight] = useState(0);
  // Target line + flash class for the preview mode block-jump highlight.
  const [previewHighlight, setPreviewHighlight] = useState<{ line: number; cls: string } | null>(null);
  // While a block-jump/scroll is in flight, render the full note (no windowed
  // rendering) so the target line element is guaranteed to be mounted.
  const [fullRender, setFullRender] = useState(false);
  // Target line (1-based) for the capped full-render band on huge notes.
  const [fullRenderAnchor, setFullRenderAnchor] = useState<number | null>(null);
  // When the jump band closes, the windowed renderer must keep the band
  // centered on the *target line*, not on scrollTop/28 (scrollTop is in real
  // px, so estimate-vs-real drift would virtualize the subject out of the DOM
  // and the correction would visibly jump). Cleared on user scroll.
  const [windowAnchorLine, setWindowAnchorLine] = useState<number | null>(null);
  // Heavy paths are disabled for oversized notes (see LARGE_NOTE_CHARS).
  const isLargeNote = useMemo(
    () => new Blob([note?.content ?? '']).size > LARGE_NOTE_BYTES,
    [note?.content]
  );
  const contentLoading = !!note && (isLoadingContent || (typeof note.content !== 'string' && !loadError));
  const editorStatus = contentLoading ? 'Loading note…' : loadError ? 'Load failed' : undefined;
  // Hidden local keywords (`---kw---`) declared in the note body, surfaced
  // only in the LinkHub. Oversized notes skip the per-keystroke token scan.
  const localKeywords = useMemo(
    () => (isLargeNote ? [] : extractKeywords(content)),
    [content, isLargeNote]
  );
  // Transient diagnostic notice when a block/line jump runs (toast center).
  const flashJumpStatus = (msg: string) => {
    toast.info(msg, { key: 'editor-jump', durationMs: 4000 });
  };
  // Duplicate local keyword warning (toast center, updated in place).
  const flashKeywordError = useCallback((msg: string) => {
    toast.warning(msg, { key: 'editor-keyword', durationMs: 5000 });
  }, []);
  // Find-in-note state (shared by edit/preview modes).
  const [isSearchOpen, setIsSearchOpen] = useState(false);
  // Raw find-box text (updates instantly) vs the committed query: the full-doc
  // match scan + decoration rebuild is expensive on large notes, so it only
  // runs after the user pauses typing for SEARCH_DEBOUNCE_MS.
  const [searchInput, setSearchInput] = useState('');
  const [searchQuery, setSearchQuery] = useState('');
  const [searchCaseSensitive, setSearchCaseSensitive] = useState(false);
  const [matches, setMatches] = useState<SearchMatch[]>([]);
  const [searchTruncated, setSearchTruncated] = useState(false);
  const [searchDocRevision, setSearchDocRevision] = useState(0);
  const [activeMatchIndex, setActiveMatchIndex] = useState(0);
  const searchRefreshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const openFind = useCallback(() => {
    setIsSearchOpen(true);
    requestAnimationFrame(() => {
      const input = searchInputRef.current;
      if (input) {
        input.focus();
        input.select();
      }
    });
  }, []);
  // Titlebar Edit → Find… asks the mounted editor to open its find overlay.
  useEffect(() => {
    const onOpenFind = () => openFind();
    window.addEventListener('prism-find-in-note', onOpenFind);
    return () => window.removeEventListener('prism-find-in-note', onOpenFind);
  }, [openFind]);

  // Latest mode, read from inside async/raf callbacks (not a hook dep).
  const modeRef = useRef(mode);
  modeRef.current = mode;

  // Pending block/line jump: request timestamp + resolved 1-based line.
  // Guards the jump effect so it executes exactly once per scrollRequest.
  const pendingJumpRef = useRef<{ ts: number; line: number } | null>(null);

  // Live local-keyword bookkeeping shared with the CodeMirror update listener:
  // latest AI keyword mentions (for auto-dismissal), the deny handler, and the
  // keyword set of the previous doc state (to detect newly typed keywords).
  const pendingMentionsRef = useRef<LinkMention[]>([]);
  pendingMentionsRef.current = pendingMentions;
  const denyLinkRef = useRef<typeof denyLink>(() => {});
  const prevKeywordsRef = useRef<Set<string>>(new Set());
  // Live mirrors for the auto-link-on-save path (the autosave handler lives in
  // a note-scoped effect, so it reads these refs instead of stale closures).
  const autoLinkOnSaveRef = useRef(settings.linking.autoLinkOnSave);
  autoLinkOnSaveRef.current = settings.linking.autoLinkOnSave;
  const allNotesRef = useRef(allNotes);
  allNotesRef.current = allNotes;
  const deniedEntriesRef = useRef(deniedEntries);
  deniedEntriesRef.current = deniedEntries;
  // Populated after `autoApplyMentions` is defined below; forceSave (defined
  // earlier) calls this ref at save time.
  const autoApplyMentionsRef = useRef<() => string | null>(() => null);
  // Per-note resolved reference cache + document change log used to map
  // in-flight mention scan replies through edits made while waiting.
  const noteRefCacheRef = useRef(createNoteRefCache());
  const docVersionRef = useRef(0);
  const docChangeLogRef = useRef<Array<{ version: number; changes: ChangeSet }>>([]);
  const suppressChangeLogRef = useRef(false);
  const mentionScanSeqRef = useRef(0);
  const previewViewportRef = useRef({ scrollTop: 0, height: 0 });

  // O(1) per-line title membership for preview links (lowercase set, memoized
  // once per notes array reference) + pre-indexed lookup for NoteLink/embeds.
  const noteLookup = useMemo(() => getNoteLookupIndex(allNotes), [allNotes]);
  const noteTitles = useMemo<ReadonlySet<string>>(() => {
    const titles = new Set<string>();
    for (const n of allNotes) titles.add(n.title.toLowerCase());
    for (const ref of resolvedRefs.values()) {
      if (!ref.exists) continue;
      titles.add(ref.title.toLowerCase());
      titles.add(ref.query.toLowerCase());
      titles.add(ref.relativePath.replace(/\.md$/i, '').toLowerCase());
    }
    return titles;
  }, [allNotes, resolvedRefs]);
  const resolvedRefsByQuery = useMemo(() => {
    const map = new Map<string, ResolvedNoteRef>();
    for (const ref of resolvedRefs.values()) {
      map.set(ref.query.toLowerCase(), ref);
      map.set(ref.query.replace(/\.md$/i, '').toLowerCase(), ref);
    }
    return map;
  }, [resolvedRefs]);

  // Splitting a multi-MB note per render (scroll events, preview frames) is
  // needless GC churn — the line array only changes with the content itself.
  // Large previews retain only a sparse line index and materialize visible
  // lines on demand rather than building an array entry for every line.
  const previewLineIndex = useMemo<SparseLineIndex | null>(
    () => isLargeNote && content.length > 2_000_000 ? buildSparseLineIndex(content) : null,
    [content, isLargeNote]
  );
  const lines = useMemo(
    () => (previewLineIndex ? [] as string[] : content.split('\n')),
    [content, previewLineIndex]
  );
  const lineCount = previewLineIndex?.lineCount ?? lines.length;
  // Browsers clamp giant element heights (commonly around 33M CSS px). Compress
  // the virtual line scale for extreme newline-heavy files while keeping every
  // line reachable through proportional scroll and search/block navigation.
  const previewLineHeight = Math.min(PREVIEW_LINE_HEIGHT, 8_000_000 / Math.max(lineCount, 1));
  const getPreviewLineRange = useCallback((start: number, end: number) => {
    const first = Math.max(0, Math.min(start, lineCount));
    const last = Math.max(first, Math.min(end, lineCount));
    if (!previewLineIndex) return lines.slice(first, last);
    return getLineRange(content, previewLineIndex, first, last);
  }, [content, lineCount, lines, previewLineIndex]);

  // Single funnel for programmatic content changes: keeps React state, refs,
  // and the CodeMirror doc in lockstep without triggering the autosave path
  // (the updateListener skips docs that already match contentRef) and without
  // polluting the undo history (opening a note must not create an undo step
  // back to an empty doc).
  const recordDocChange = useCallback((changes: ChangeSet) => {
    docVersionRef.current += 1;
    if (suppressChangeLogRef.current) {
      docChangeLogRef.current = [];
      return;
    }
    docChangeLogRef.current.push({ version: docVersionRef.current, changes });
    if (docChangeLogRef.current.length > 200) {
      docChangeLogRef.current.splice(0, docChangeLogRef.current.length - 200);
    }
  }, []);

  // Set while the editor itself changes the view, so it is not taken for typing.
  const syncingRef = useRef(false);
  const updateContent = useCallback((next: string) => {
    const previous = contentRef.current;
    if (previous !== next) {
      recordDocChange(ChangeSet.of([changedRange(previous, next)], previous.length));
    }
    contentRef.current = next;
    setContent(next);
    const view = viewRef.current;
    if (view) {
      const current = view.state.doc.toString();
      if (current !== next) {
        syncingRef.current = true;
        try {
          // Only what differs is replaced, so the cursor stays put around it.
          view.dispatch({ changes: changedRange(current, next), annotations: Transaction.addToHistory.of(false) });
        } finally {
          syncingRef.current = false;
        }
      }
    }
  }, [recordDocChange]);

  const pendingLargeDoc = useRef<{path: string; view: EditorView} | null>(null);
  const materializeLarge = (path: string) => {
    const pending = pendingLargeDoc.current;
    if (pending?.path === path) { contentRef.current = pending.view.state.doc.toString(); pendingLargeDoc.current = null; setContent(contentRef.current); }
    return contentRef.current;
  };
  const forceSave = useCallback(async (again = false): Promise<void> => {
    if (!dirtyRef.current) return;
    if (timerRef.current) clearTimeout(timerRef.current);
    timerRef.current = null;
    const path = noteRef.current?.path;
    if (path) {
      // Auto-link on save (Linking setting), then persist the possibly
      // rewritten content.
      materializeLarge(path);
      autoApplyMentionsRef.current();
      await save(path, contentRef.current, again).catch(() => {});
    }
  }, [save]);

  const forceSaveRef = useRef(forceSave);
  forceSaveRef.current = forceSave;

  // Existing (already applied) outbound [[wikilinks]] in the note body.
  // The machine-generated footer is excluded since it holds target IDs, not links.
  const outboundLinks = useMemo<WikiLink[]>(() => {
    if (!content) return [];
    const footerIdx = content.indexOf('<!-- LINKER_START -->');
    const body = footerIdx >= 0 ? content.slice(0, footerIdx) : content;
    return extractWikiLinks(body).filter(
      (l) => l.targetTitle.toLowerCase() !== note?.title.toLowerCase()
    );
  }, [content, note?.title]);

  // Track preview scroll position for windowed rendering of large notes.
  // On (re)mount — i.e. when switching back to preview mode, the div is
  // recreated from scratch — restore the last scroll position so the viewport
  // doesn't reset to the start of the note.
  // Only notes above the full-render line threshold (Editor setting) are
  // windowed; for everything else the scroll handler must NOT setState per
  // frame — that would re-render the whole (fully rendered) note on every
  // scroll tick and stutter scrolling.
  const largeNoteRef = useRef(false);
  largeNoteRef.current = isLargeNote || lineCount > settings.editor.fullRenderLineThreshold;
  useEffect(() => {
    const el = previewRef.current;
    if (!el || mode !== 'preview') return;
    el.scrollTop = previewScrollTopRef.current;
    const update = () => {
      previewScrollTopRef.current = el.scrollTop;
      previewViewportRef.current = { scrollTop: el.scrollTop, height: el.clientHeight };
      if (largeNoteRef.current) {
        setPreviewScrollTop(el.scrollTop);
        setPreviewViewportHeight(el.clientHeight);
      }
      // Manual scrolling (or the snap's own scroll event) ends the anchored
      // band; it follows the viewport again. No-op when already null.
      setWindowAnchorLine(null);
    };
    update();
    el.addEventListener('scroll', update, { passive: true });
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => {
      el.removeEventListener('scroll', update);
      ro.disconnect();
    };
  }, [mode]);

  // Initialize linker for legacy engine compatibility. Mention scanning itself
  // uses scan_note_mentions, so no vault dictionary is built or sent.
  useEffect(() => {
    if (!vaultPath) {
      setIsLinkerReady(false);
      clearNoteRefCache(noteRefCacheRef.current);
      return;
    }
    let cancelled = false;
    linkerService
      .initLinker()
      .then(() => {
        if (!cancelled) setIsLinkerReady(true);
      })
      .catch((e) => {
        console.error('Linker initialization failed:', e);
        appLogger.error('Linker initialization failed', e);
      });
    return () => {
      cancelled = true;
    };
  }, [vaultPath]);

  useEffect(() => {
    clearNoteRefCache(noteRefCacheRef.current);
  }, [vaultPath]);

  // Batch-resolve active-note link targets missing from local `notes` via
  // resolve_note_refs so links/previews/embeds are exact in paged 1M mode.
  // Every target is resolved in 1000-target batches (never silently capped);
  // targets in the visible viewport go first, and results are cached per note.
  useEffect(() => {
    // These effects run on every keystroke: an equal value must stay the same
    // object, or the whole editor renders a second time.
    const show = (next: ReadonlyMap<string, ResolvedNoteRef>) =>
      setResolvedRefs((prev) =>
        prev.size === next.size && [...next].every(([key, ref]) => prev.get(key) === ref) ? prev : new Map(next));
    if (!vaultPath || !note?.path) {
      show(new Map());
      return;
    }
    if (!content.includes('[[') && !content.includes('](')) {
      show(new Map());
      return;
    }
    const cached = cachedRefsForNote(noteRefCacheRef.current, vaultPath, note.path);
    show(cached);

    const occurrences: Array<{ target: string; offset: number; line: number }> = [];
    let currentLine = 0;
    let scanCursor = 0;
    const linkRegex = /\[\[(.*?)\]\]|\[[^\]]+\]\(([^)]*)\)/g;
    let match: RegExpExecArray | null;
    while ((match = linkRegex.exec(content)) !== null) {
      const index = match.index ?? 0;
      let cursor = scanCursor;
      while (cursor < index) {
        const nl = content.indexOf('\n', cursor);
        if (nl < 0 || nl >= index) break;
        currentLine += 1;
        cursor = nl + 1;
      }
      scanCursor = index;
      let target = '';
      if (match[1] !== undefined) {
        target = parseWikiLinkTarget(match[1]).targetTitle;
      } else {
        const parsed = parseMarkdownLinkTarget(match[2] ?? '');
        if (!parsed.external) target = parsed.targetTitle;
      }
      if (target.trim()) occurrences.push({ target: target.trim(), offset: index, line: currentLine });
    }
    if (occurrences.length === 0) return;

    let visibleLineStart = 0;
    let visibleLineEnd = Number.POSITIVE_INFINITY;
    let visibleFrom = 0;
    let visibleTo = Number.POSITIVE_INFINITY;
    if (mode === 'preview') {
      const viewport = previewViewportRef.current;
      const height = viewport.height || previewViewportHeight || 800;
      const safeLineHeight = Math.max(previewLineHeight, 1);
      visibleLineStart = Math.max(0, Math.floor(viewport.scrollTop / safeLineHeight) - 2);
      visibleLineEnd = visibleLineStart + Math.ceil(height / safeLineHeight) + 4;
    } else {
      const viewport = viewRef.current?.viewport;
      if (viewport) {
        visibleFrom = viewport.from;
        visibleTo = viewport.to;
      }
    }

    const targets = new Map<string, { target: string; priority: number; order: number }>();
    occurrences.forEach((occ, order) => {
      const key = occ.target.toLowerCase();
      const visible =
        mode === 'preview'
          ? occ.line >= visibleLineStart && occ.line <= visibleLineEnd
          : occ.offset >= visibleFrom && occ.offset <= visibleTo;
      const existing = targets.get(key);
      if (!existing) {
        targets.set(key, { target: occ.target, priority: visible ? 0 : 1, order });
      } else if (visible && existing.priority > 0) {
        existing.priority = 0;
      }
    });

    const missing = [...targets.values()]
      .filter((entry) => !resolveNote(noteLookup, entry.target, note.path))
      .sort((a, b) => a.priority - b.priority || a.order - b.order)
      .map((entry) => entry.target);
    if (missing.length === 0) return;

    let cancelled = false;
    const timer = window.setTimeout(() => {
      resolveNoteRefsForNote(noteRefCacheRef.current, vaultPath, note.path, missing, {
        isCancelled: () => cancelled,
        onBatch: (refs) => {
          if (cancelled) return;
          setResolvedRefs((prev) => {
            const next = new Map(prev);
            for (const ref of refs) {
              if (!ref || typeof ref.query !== 'string') continue;
              next.set(ref.query.toLowerCase(), ref);
              if (ref.exists) {
                next.set(ref.query.replace(/\.md$/i, '').toLowerCase(), ref);
              }
            }
            return next;
          });
        },
      }).catch(() => {
        // Browser mocks / offline environments: keep local resolution.
      });
    }, 80);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [vaultPath, note?.path, content, noteLookup, mode, previewLineHeight, previewViewportHeight, refResolutionVersion]);

  // Canonical note title resolution prefers live allNotes metadata, then the
  // targetTitle supplied by scan_note_mentions (unloaded notes included).
  const resolveCanonicalTitle = useCallback(
    (idOrPath: string, fallbackTitle?: string): string => {
      const needle = String(idOrPath ?? '').toLowerCase();
      const note = findLoadedNotes(allNotesRef.current, needle).find(
        (candidate) =>
          candidate.path.toLowerCase() === needle ||
          candidate.relativePath.toLowerCase() === needle ||
          candidate.title.toLowerCase() === needle
      );
      if (note) return note.title;
      if (fallbackTitle && fallbackTitle.trim()) return fallbackTitle.trim();
      return idOrPath;
    },
    []
  );

  // Load persisted dismissals whenever the active note changes.
  useEffect(() => {
    let cancelled = false;
    setDeniedLoaded(false);
    if (!note) {
      setDeniedEntries([]);
      setDeniedLoaded(true);
      return;
    }
    linkerService
      .getDeniedLinks(note.path)
      .then((list) => {
        if (cancelled) return;
        setDeniedEntries(list);
        setDeniedLoaded(true);
      })
      .catch((e) => {
        console.error('Failed to load dismissed links:', e);
        appLogger.error(`Failed to load dismissed links for ${note.path}`, e);
        if (!cancelled) setDeniedLoaded(true);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note?.path]);

  // Stable keys (content-offset independent) so dismissals survive edits.
  const mentionKey = (m: LinkMention) => `keyword-${m.targetNoteId}-${m.matchedText}`;
  const semanticKey = (m: SemanticMatch) => `semantic-${m.note_id}`;
  const blockKey = (m: BlockMatch) => `block-${m.note_id}-${m.block_id}`;
  const deniedEntryKey = (d: DeniedLink) =>
    d.kind === 'semantic'
      ? `semantic-${d.target}`
      : d.kind === 'block'
        ? `block-${d.target}-${d.matched_text ?? ''}`
        : d.kind === 'outbound'
          ? `outbound-${d.target.toLowerCase()}`
          : d.kind === 'backlink'
            ? `backlink-${d.target.toLowerCase()}`
            : `keyword-${d.target}-${d.matched_text ?? ''}`;

  // Dismiss a suggestion (and mirror it in state so it vanishes immediately
  // without waiting for a re-scan). Every dismissal is non-destructive: the
  // note text is never modified or deleted here — only the persistent denial
  // record is written and the suggestion disappears from the LinkHub.
  const denyLink = useCallback(
    (kind: string, target: string, matchedText?: string | null, _start?: number, _end?: number) => {
      const path = note?.path;
      if (!path) return;
      const entry: DeniedLink = { kind, target, matched_text: matchedText ?? null };
      setDeniedEntries((prev) => (prev.some((d) => deniedEntryKey(d) === deniedEntryKey(entry)) ? prev : [...prev, entry]));
      linkerService.addDeniedLink(path, kind, target, matchedText).catch((e) => {
        console.error('Failed to persist dismissal:', e);
      });
    },
    [note?.path]
  );
  denyLinkRef.current = denyLink;

  // Un-dismiss a link (single or all) so it can be suggested/approved again.
  const restoreDenied = useCallback(
    (entry?: DeniedLink) => {
      if (!note) return;
      if (entry) {
        setDeniedEntries((prev) => prev.filter((d) => deniedEntryKey(d) !== deniedEntryKey(entry)));
        linkerService
          .removeDeniedLink(note.path, entry.kind, entry.target, entry.matched_text)
          .catch((e) => console.error('Failed to restore link:', e));
      } else {
        setDeniedEntries([]);
        linkerService
          .removeDeniedLink(note.path)
          .catch((e) => console.error('Failed to restore links:', e));
      }
    },
    [note]
  );

  // Auto-link on save: when the Linking setting `autoLinkOnSave` is enabled,
  // saving the note automatically converts its pending exact-title keyword
  // mentions into [[wikilinks]] (the exact transformation the LinkHub
  // "Approve" button performs) — the user doesn't have to click through every
  // suggestion. Only mentions whose target note exists in the vault, hasn't
  // been denied, and whose text still matches at the recorded offset are
  // applied; stale offsets (text typed between the scan and the save) are
  // skipped rather than corrupting the note. Returns the rewritten content, or
  // null when nothing was applied.
  const autoApplyMentions = useCallback((): string | null => {
    if (!noteRef.current || !autoLinkOnSaveRef.current) return null;
    const mentions = pendingMentionsRef.current;
    if (mentions.length === 0) return null;

    const denied = new Set(deniedEntriesRef.current.map(deniedEntryKey));
    const applied: LinkMention[] = [];
    const appliedEdits: Array<{ start: number; end: number; delta: number }> = [];
    let next = contentRef.current;
    // Apply from the end backwards so earlier offsets stay valid.
    const sorted = [...mentions]
      .filter(
        (m) =>
          !m.ambiguous &&
          !denied.has(mentionKey(m))
      )
      .sort((a, b) => b.start - a.start);

    for (const m of sorted) {
      if (m.start < 0 || m.end > next.length) continue;
      if (next.slice(m.start, m.end) !== m.matchedText) continue; // stale offset
      const title = resolveCanonicalTitle(m.targetNoteId, m.targetTitle);
      const replacement =
        m.matchedText === title
          ? `[[${title}]]`
          : `[[${title}|@${m.matchedText}]]`;
      next = next.slice(0, m.start) + replacement + next.slice(m.end);
      applied.push(m);
      appliedEdits.push({ start: m.start, end: m.end, delta: replacement.length - (m.end - m.start) });
    }
    if (applied.length === 0 || next === contentRef.current) return null;

    updateContent(next);
    setPendingMentions((prev) =>
      prev
        .filter((m) => !applied.includes(m))
        .map((m) => {
          let shift = 0;
          for (const edit of appliedEdits) {
            if (edit.end <= m.start && edit.start < m.start) shift += edit.delta;
          }
          return shift ? { ...m, start: m.start + shift, end: m.end + shift } : m;
        })
    );
    for (const m of applied) {
      restoreDenied({
        kind: 'keyword',
        target: m.targetNoteId,
        matched_text: m.matchedText,
      });
    }
    return next;
  }, [updateContent, restoreDenied, resolveCanonicalTitle]);
  autoApplyMentionsRef.current = autoApplyMentions;

  // Related/block targets that are not loaded but verified to exist, by the
  // same rule the Link Hub applies to them.
  const [verifiedSuggestionIds, setVerifiedSuggestionIds] = useState<ReadonlySet<string>>(new Set<string>());
  useEffect(() => {
    const unloaded = [...relatedMatches, ...blockMatches]
      .map((match) => match.note_id)
      .filter((id) => findLoadedNotes(allNotes, id).length === 0);
    if (!vaultPath || !note?.path || unloaded.length === 0) {
      setVerifiedSuggestionIds(new Set<string>());
      return;
    }
    let cancelled = false;
    resolveNoteRefsForNote(noteRefCacheRef.current, vaultPath, note.path, unloaded, {
      isCancelled: () => cancelled,
    })
      .then((refs) => {
        if (cancelled) return;
        setVerifiedSuggestionIds(new Set(refs.filter((ref) => ref.exists).map((ref) => noteIndexKey(ref.query))));
      })
      .catch(() => {
        // Browser mocks / offline environments: count loaded notes only.
      });
    return () => {
      cancelled = true;
    };
  }, [vaultPath, note?.path, relatedMatches, blockMatches, allNotes, refResolutionVersion]);

  // Visible suggestion counts (denied entries excluded) drive the Review badge.
  // Mentions come from scan_note_mentions (already scoped to the active vault),
  // so unloaded notes are real targets; semantic/block rows must be loaded or
  // verified to avoid stale ghosts.
  const visibleSuggestions = useMemo(() => {
    const denied = new Set(deniedEntries.map(deniedEntryKey));
    const exists = (id: string) =>
      findLoadedNotes(allNotes, id).length > 0 || verifiedSuggestionIds.has(noteIndexKey(id));
    const m = pendingMentions.filter((x) => !denied.has(mentionKey(x))).length;
    const r = relatedMatches.filter(
      (x) => !denied.has(semanticKey(x)) && exists(x.note_id)
    ).length;
    const b = blockMatches.filter(
      (x) => !denied.has(blockKey(x)) && exists(x.note_id)
    ).length;
    return { mentions: m, related: r, blocks: b, total: m + r + b };
  }, [deniedEntries, pendingMentions, relatedMatches, blockMatches, allNotes, verifiedSuggestionIds]);

  // Map in-flight mention offsets through edits made while the reply was
  // pending. If text inside a mention was edited the suggestion is dropped.
  const mapMentionsToCurrent = (
    mentions: LinkMention[],
    requestVersion: number,
    snapshot: string
  ): LinkMention[] => {
    const current = contentRef.current;
    if (current === snapshot) return mentions;
    const entries = docChangeLogRef.current.filter((entry) => entry.version > requestVersion);
    if (entries.length === 0) return [];
    return mapMentionsThroughChanges(mentions, current, entries.map((entry) => entry.changes));
  };

  // One mention scan request: stale replies (newer request, other note) are
  // discarded and offsets are mapped through edits made while waiting.
  const requestMentionScan = (notePath: string, snapshot: string): Promise<LinkMention[] | null> => {
    const seq = ++mentionScanSeqRef.current;
    const requestVersion = docVersionRef.current;
    return tauriAPI.scanNoteMentions({ notePath, content: snapshot, limit: 500 }).then((list) => {
      if (seq !== mentionScanSeqRef.current) return null;
      if (!noteRef.current || noteRef.current.path !== notePath) return null;
      const normalized: LinkMention[] = (Array.isArray(list) ? list : []).map((m: any) => ({
        targetNoteId: String(m?.targetNoteId ?? m?.target_note_id ?? ''),
        targetTitle: String(m?.targetTitle ?? m?.target_title ?? ''),
        matchedText: String(m?.matchedText ?? m?.matched_text ?? ''),
        start: Number(m?.start ?? 0),
        end: Number(m?.end ?? 0),
        ambiguous: Boolean(m?.ambiguous),
      }));
      return mapMentionsToCurrent(normalized, requestVersion, snapshot);
    });
  };

  // Unified scan: keyword mentions + backlinks + semantic related notes.
  // Oversized notes skip the keyword scan (no multi-MB IPC payload) and the
  // semantic queries (Rust refuses to embed them), but backlinks still work.
  // `forceSemantic` bypasses the throttle (note switch, backfill completion,
  // manual refresh); otherwise semantic queries run at most once per
  // SEMANTIC_SCAN_THROTTLE_MS so per-keystroke scans stay cheap.
  const runScan = async (overrideContent?: string, forceSemantic = false) => {
    // A note whose text has not arrived is scanned once it has.
    if (!note || contentLoading || loadError) return;
    const scanPath = note.path;
    // Answers take seconds in a big vault: none may reach another note.
    const stillOpen = () => noteRef.current?.path === scanPath;
    const targetContent = overrideContent ?? content;
    scannedTextRef.current = targetContent.replace(/\r\n/g, '\n');
    // Both semantic searches need the note's embedding; it is made once.
    let embedding: Promise<void> | null = null;
    const embed = () => (embedding ??= generateAndStoreEmbedding(scanPath, targetContent));
    setIsScanning(true);
    setSemanticLoading(true);
    setLinkError(null);
    if (isLargeNote) {
      setPendingMentions([]);
      setRelatedMatches([]);
      setBlockMatches([]);
      // No blocking error: applied [[wikilinks]] (client-side regex) and
      // backlinks (SQLite) still show for oversized notes — only the heavy
      // keyword/semantic engines are skipped.
      setLinkError(null);
      // Backlinks are a pure SQLite query — still served for large notes.
      linkerService
        .getBacklinksForNote(scanPath)
        .then((backlinks) => {
          if (noteRef.current?.path === scanPath) setIncomingBacklinks(backlinks);
        })
        .catch((e) => {
          console.error('Backlink fetch failed:', e);
          appLogger.error(`Backlink fetch failed for ${scanPath}`, e);
        })
        .finally(() => {
          if (noteRef.current?.path !== scanPath) return;
          setIsScanning(false);
          setSemanticLoading(false);
        });
      return;
    }
    const now = Date.now();
    const semanticDue = forceSemantic || now - lastSemanticScanRef.current >= SEMANTIC_SCAN_THROTTLE_MS;
    if (semanticDue) lastSemanticScanRef.current = now;
    // When throttled, resolve the semantic queries to null so their handlers
    // leave the currently displayed results untouched.
    const semanticQueries: [Promise<SemanticMatch[] | null>, Promise<BlockMatch[] | null>] =
      semanticDue
        ? [findSemanticRelatedNotes(note.path, 8), findSemanticBlockMatches(note.path, 8)]
        : [Promise.resolve(null), Promise.resolve(null)];
    try {
      const keywordPromise = requestMentionScan(scanPath, targetContent);

      const [mentionsRes, backlinksRes, relatedRes, blocksRes] = await Promise.allSettled([
        keywordPromise,
        linkerService.getBacklinksForNote(scanPath),
        semanticQueries[0],
        semanticQueries[1],
      ]);

      if (mentionsRes.status === 'fulfilled') {
        if (mentionsRes.value !== null && noteRef.current?.path === scanPath) {
          setPendingMentions(mentionsRes.value);
        }
      } else {
        console.error('Link scan failed:', mentionsRes.reason);
        appLogger.error(`Link scan failed for ${scanPath}`, mentionsRes.reason);
      }

      if (backlinksRes.status === 'fulfilled') {
        if (noteRef.current?.path === scanPath) setIncomingBacklinks(backlinksRes.value);
      } else {
        console.error('Backlink fetch failed:', backlinksRes.reason);
        appLogger.error(`Backlink fetch failed for ${scanPath}`, backlinksRes.reason);
      }

      // The note was closed while the answers were on their way.
      if (!stillOpen()) return;

      if (semanticDue && relatedRes.status === 'fulfilled' && relatedRes.value) {
        setIndexBuilding(false);
        setRelatedMatches(relatedRes.value);
      } else if (semanticDue && relatedRes.status === 'rejected') {
        const reason =
          typeof relatedRes.reason === 'string' ? relatedRes.reason : String(relatedRes.reason);
        if (reason.includes(INDEX_BUILDING)) {
          setIndexBuilding(true);
        } else if (reason.includes('No embedding stored')) {
          // Note was never embedded: embed it on the spot, then retry once.
          try {
            await embed();
            if (!stillOpen()) return;
            const matches = await findSemanticRelatedNotes(scanPath, 8);
            if (stillOpen()) setRelatedMatches(matches);
          } catch (e2) {
            console.error('Semantic search failed after embedding:', e2);
            appLogger.error(`Semantic search failed after embedding for ${scanPath}`, e2);
            if (stillOpen()) setLinkError(createRawErrorDetails(e2, 'Semantic index unavailable.'));
          }
        } else {
          console.error('Semantic search failed:', relatedRes.reason);
          appLogger.error(`Semantic search failed for ${note.path}`, relatedRes.reason);
          const reasonDetails = createErrorDetails(relatedRes.reason, 'Semantic search failed.');
          setLinkError(reasonDetails);
        }
      }

      if (!stillOpen()) return;

      if (semanticDue && blocksRes.status === 'fulfilled' && blocksRes.value) {
        setBlockMatches(blocksRes.value);
      } else if (semanticDue && blocksRes.status === 'rejected') {
        const reason =
          typeof blocksRes.reason === 'string' ? blocksRes.reason : String(blocksRes.reason);
        if (reason.includes('No embedding stored')) {
          // Note has no whole-note embedding yet: embed + generate blocks, retry once.
          try {
            await embed();
            if (!stillOpen()) return;
            const matches = await findSemanticBlockMatches(scanPath, 8);
            if (stillOpen()) setBlockMatches(matches);
          } catch (e2) {
            console.error('Block search failed after embedding:', e2);
            appLogger.error(`Block search failed after embedding for ${scanPath}`, e2);
          }
        } else {
          console.error('Block search failed:', blocksRes.reason);
          appLogger.error(`Block search failed for ${note.path}`, blocksRes.reason);
        }
      }
    } finally {
      if (noteRef.current?.path === scanPath) {
        setIsScanning(false);
        setSemanticLoading(false);
      }
    }
  };

  const runScanRef = useRef(runScan);
  runScanRef.current = runScan;

  // Ask again while the index is being built, so the answer arrives by itself.
  useEffect(() => setIndexBuilding(false), [note?.path]);
  useEffect(() => {
    if (!indexBuilding || semanticLoading) return;
    const retry = setTimeout(() => runScanRef.current(undefined, true), INDEX_RETRY_MS);
    return () => clearTimeout(retry);
  }, [indexBuilding, semanticLoading]);

  // Incoming mentions depend on other notes only, never on the open text, so
  // they are fetched on note change, vault change and manual refresh.
  const refreshIncomingMentions = (scanPath: string) => {
    linkerService
      .getIncomingMentions(scanPath, 500)
      .then((page) => {
        if (noteRef.current?.path !== scanPath) return;
        setIncomingMentions(page.items);
        setIncomingMentionsTruncated(page.truncated);
      })
      .catch((e) => {
        console.error('Incoming mention fetch failed:', e);
        appLogger.error(`Incoming mention fetch failed for ${scanPath}`, e);
      });
  };

  // Immediate scan when the active note changes
  useEffect(() => {
    firstScanRef.current = null;
    if (!note) return;
    lastScannedPathRef.current = note.path;
    mentionScanSeqRef.current += 1;
    docChangeLogRef.current = [];
    setPendingMentions([]);
    setIncomingBacklinks([]);
    setIncomingMentions([]);
    setIncomingMentionsTruncated(false);
    setRelatedMatches([]);
    setBlockMatches([]);
    setLinkError(null);
    setIsScanning(false);
    setSemanticLoading(false);
    setSplitSnapshot(null);
    formatRequestSeq.current++;
    splitLoadSeq.current++;
    splitPlanSeq.current++;
    setFormatDialog(null);
    setSplitDialog(null);
    refreshIncomingMentions(note.path);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note?.path]);

  // The first scan of a note, once its text is there.
  useEffect(() => {
    if (!note || contentLoading || loadError || firstScanRef.current === note.path) return;
    firstScanRef.current = note.path;
    runScan(note.content ?? '', true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note?.path, contentLoading, loadError]);

  // Debounced re-scan while editing (skip the content jump from note switching).
  // Oversized notes are skipped: a per-keystroke scan would ship multi-MB
  // content over IPC — they're only scanned on open/save.
  useEffect(() => {
    if (!note) return;
    if (isLargeNote) return;
    if (lastScannedPathRef.current !== note.path) {
      lastScannedPathRef.current = note.path;
      return;
    }
    if (scanDebounceRef.current) clearTimeout(scanDebounceRef.current);
    // The text just loaded has had its scan.
    if (contentLoading || content.replace(/\r\n/g, '\n') === scannedTextRef.current) return;
    scanDebounceRef.current = setTimeout(() => {
      scanDebounceRef.current = null;
      runScan();
    }, SCAN_DEBOUNCE_MS);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [content, note?.path]);

  // Replaces the open text with the file on disk unless there are unsaved
  // edits (made before or while reading). Returns the text now in the editor.
  const reloadFromDisk = async (path: string): Promise<string> => {
    const version = docVersionRef.current;
    const disk = dirtyRef.current ? null : await tauriAPI.readFile(path);
    if (disk === null || dirtyRef.current || docVersionRef.current !== version || noteRef.current?.path !== path) {
      return contentRef.current;
    }
    updateContent(disk);
    // Nothing is in flight here, so no echo of an earlier save is still to come.
    sentTextsRef.current.delete(path);
    return disk;
  };

  // A bulk change names no notes: drop link caches and re-read everything shown.
  const handleResync = async () => {
    clearNoteRefCache(noteRefCacheRef.current);
    setRefResolutionVersion((value) => value + 1);
    const path = noteRef.current?.path;
    if (!path) return;
    let text = contentRef.current;
    try {
      text = await reloadFromDisk(path);
    } catch (e) {
      appLogger.error(`Failed to reload active note after vault resync: ${path}`, e);
    }
    if (noteRef.current?.path !== path) return;
    refreshIncomingMentions(path);
    void runScanRef.current(text);
  };
  const handleResyncRef = useRef(handleResync);
  handleResyncRef.current = handleResync;
  useEffect(() => {
    if (!vaultPath) return;
    return listenVaultResync(vaultPath, () => void handleResyncRef.current());
  }, [vaultPath]);

  // Re-scan when files on disk change (saved / renamed / deleted via the app)
  useEffect(() => {
    const unlisten = listen('vault-changed', async (event) => {
      const payload = (event.payload ?? {}) as { path?: string; kind?: string };
      const changedPath = payload.path;
      clearNoteRefCache(noteRefCacheRef.current);
      setRefResolutionVersion((value) => value + 1);

      // If the change is for the note we're viewing, reload just that file
      // from disk (no full-vault re-read) and rescan with the latest content.
      if (note && changedPath && changedPath === note.path) {
        try {
          const content = await reloadFromDisk(note.path);
          refreshIncomingMentions(note.path);
          runScanRef.current(content);
          return;
        } catch (e) {
          console.error('Failed to reload active note after vault change:', e);
          appLogger.error(`Failed to reload active note after vault change: ${note.path}`, e);
        }
      }
      // A different note changed: its backlink rows (mentions) pointing into
      // this note may have been added or purged — refresh this note's list so
      // stale entries vanish instead of lingering as ghosts.
      if (changedPath) {
        if (note) {
          const scanPath = note.path;
          linkerService
            .getBacklinksForNote(scanPath)
            .then((bl) => {
              if (noteRef.current?.path === scanPath) setIncomingBacklinks(bl);
            })
            .catch((e) => {
              console.error('Backlink refresh failed:', e);
              appLogger.error(`Backlink refresh failed for ${scanPath}`, e);
            });
          refreshIncomingMentions(scanPath);
        }
        return;
      }
      if (scanDebounceRef.current) clearTimeout(scanDebounceRef.current);
      if (note) refreshIncomingMentions(note.path);
      runScanRef.current();
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, [note?.path, vaultPath]);

  // Re-scan once the once-per-session semantic backfill completes
  useEffect(() => {
    if (!note || semanticRefreshToken === 0) return;
    runScan(undefined, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [semanticRefreshToken]);

  // Scroll the preview viewport so the given 1-based line is centered.
  // Deterministic approach: temporarily disables windowed rendering so the
  // target line's element is guaranteed to exist in the DOM, then centers it
  // via getBoundingClientRect and re-enables windowing ~2s later.
  const scrollPreviewToLine = useCallback((lineNo: number, onDone?: () => void) => {
    const el = previewRef.current;
    if (!el) {
      console.warn('[jump] preview container not mounted');
      onDone?.();
      return;
    }
    const seq = ++jumpSeqRef.current;
    setFullRender(true);
    setFullRenderAnchor(lineNo);
    flashJumpStatus(`Scrolling to line ${lineNo}…`);
    // Snap the viewport to the target line (instant while the band is up).
    // Smooth scrolling over huge documents fights the band re-render: closing
    // the band swaps estimated spacer heights for real content heights, which
    // shifts the target's scroll coordinate mid-animation and lands the
    // viewport *past* the highlighted block. Instant + a final re-snap after
    // the band closes keeps the target in view.
    const snapToTarget = (): boolean => {
      const target = ((el.querySelector(`[data-line="${lineNo - 1}"]`) as HTMLElement | null) ?? Array.from(el.querySelectorAll<HTMLElement>('[data-line][data-line-end]')).reverse().find(node => Number(node.dataset.line) <= lineNo - 1 && Number(node.dataset.lineEnd) >= lineNo - 1) ?? null);
      if (!target) return false;
      const targetTop = target.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop;
      const max = Math.max(el.scrollHeight - el.clientHeight, 0);
      const top = Math.max(0, Math.min(targetTop - el.clientHeight / 3, max));
      el.scrollTop = top;
      previewScrollTopRef.current = top;
      return true;
    };
    // Windowed-layout re-snap happens in the useLayoutEffect below (same frame
    // as the band close, before paint — never visible).
    // One frame later the full render has committed and every line element is
    // mounted — the element query can no longer miss.
    requestAnimationFrame(() => {
      const found = snapToTarget();
      if (found) {
        console.log('[jump] preview snapped to line', lineNo);
        appLogger.info(`Block jump OK: preview scrolled to line ${lineNo}`);
        flashJumpStatus(`Scrolled to line ${lineNo}`);
      } else {
        console.warn('[jump] preview element NOT found for line', lineNo, '- using estimate');
        appLogger.warn(`Block jump: preview element NOT found for line ${lineNo} — estimate used`);
        const est = Math.max((lineNo - 1) * previewLineHeight - el.clientHeight / 3, 0);
        el.scrollTop = est;
        previewScrollTopRef.current = est;
        flashJumpStatus(`Element for line ${lineNo} not found — scrolled to estimate`);
      }
      onDone?.();
      setTimeout(() => {
        // A newer jump superseded this one — leave the band up for it.
        if (seq !== jumpSeqRef.current) return;
        // Anchor the closing windowed band on the target line so its element
        // stays mounted for the same-frame re-snap below.
        setWindowAnchorLine(lineNo);
        pendingSnapLineRef.current = lineNo;
        setFullRender(false);
        setFullRenderAnchor(null);
      }, 2000);
    });
  }, [previewLineHeight]);

  // Same-frame drift correction: when the jump band closes, the windowed
  // spacers (28px/line estimates) replace the real content above the target,
  // shifting its coordinate. Re-snap in a layout effect — React has committed
  // the windowed DOM but the browser hasn't painted yet — so the correction is
  // invisible (no "scrolls again 2s later" flicker).
  useLayoutEffect(() => {
    if (fullRender) return;
    const lineNo = pendingSnapLineRef.current;
    if (lineNo === null) return;
    pendingSnapLineRef.current = null;
    const el = previewRef.current;
    if (!el || mode !== 'preview') return;
    const target = ((el.querySelector(`[data-line="${lineNo - 1}"]`) as HTMLElement | null) ?? Array.from(el.querySelectorAll<HTMLElement>('[data-line][data-line-end]')).reverse().find(node => Number(node.dataset.line) <= lineNo - 1 && Number(node.dataset.lineEnd) >= lineNo - 1) ?? null);
    const max = Math.max(el.scrollHeight - el.clientHeight, 0);
    if (target) {
      const targetTop = target.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop;
      const top = Math.max(0, Math.min(targetTop - el.clientHeight / 3, max));
      el.scrollTop = top;
      previewScrollTopRef.current = top;
    } else {
      // Line virtualized out of the DOM: align with the spacer math.
      const est = Math.max((lineNo - 1) * previewLineHeight - el.clientHeight / 3, 0);
      el.scrollTop = Math.min(est, max);
      previewScrollTopRef.current = el.scrollTop;
    }
  }, [fullRender, mode, previewLineHeight]);

  // Block-jump in preview mode: center the line, then flash-highlight it.
  const jumpPreview = useCallback(
    (lineNo: number) => {
      scrollPreviewToLine(lineNo, () => {
        setPreviewHighlight({
          line: lineNo,
          cls: `${Date.now() % 2 ? 'flash-b' : 'flash-a'}`,
        });
      });
    },
    [scrollPreviewToLine]
  );

  // Navigate to a linked block/heading or a specific source line: stays in the
  // current mode (preview or edit), scrolls the target line into view and
  // flash-highlights it. The target line is resolved against the *React*
  // `content` state (the source of truth for what the preview renders), so the
  // jump waits for the lazy-loaded note content to fully arrive — the effect
  // simply re-fires on the content change — and only then executes. The
  // pendingJumpRef guard makes the jump fire exactly once per scrollRequest,
  // so later keystrokes (content changes) never re-arm it. Block references
  // resolve explicit `^id` markers AND heading names via `findBlockLine`.
  useEffect(() => {
    if (!scrollRequest || !note) return;
    if (!scrollRequest.line && !scrollRequest.blockId) return;
    if (pendingJumpRef.current?.ts === scrollRequest.ts) return;

    const doc = content;
    console.log('[jump] effect fired', {
      blockId: scrollRequest.blockId,
      line: scrollRequest.line,
      ts: scrollRequest.ts,
      contentLen: content.length,
      mode: modeRef.current,
    });
    appLogger.info(
      `Block jump requested: ${note.title}${scrollRequest.blockId ? ` block "${scrollRequest.blockId}"` : ` line ${scrollRequest.line}`} (${modeRef.current} mode)`
    );
    let lineNo: number | null = null;
    if (scrollRequest.line && scrollRequest.line <= lineCount) {
      lineNo = scrollRequest.line;
    } else if (scrollRequest.blockId) {
      const requested = scrollRequest.blockId;
      const idx =
        findBlockLine(doc, requested) ??
        (requested.startsWith('^') ? null : findBlockLine(doc, `^${requested}`));
      if (idx !== null) lineNo = idx + 1;
    }
    // Content not loaded yet: wait for the lazy load to arrive (the `content`
    // dep re-fires this effect, possibly long after — no fixed timeout).
    if (lineNo === null) {
      console.warn('[jump] target not found yet (contentLen=' + content.length + '); waiting for content arrival');
      appLogger.warn(
        content.length === 0
          ? `Block jump queued — waiting for note content: ${note.title} (${scrollRequest.blockId ?? 'line ' + scrollRequest.line})`
          : `Block "${scrollRequest.blockId}" NOT found in note ${note.title}`
      );
      flashJumpStatus(
        content.length === 0
          ? `Jump queued — waiting for note content… (${scrollRequest.blockId ?? 'line ' + scrollRequest.line})`
          : `Block "${scrollRequest.blockId}" NOT found in this note`
      );
      return;
    }
    console.log('[jump] resolved line', lineNo, 'in mode', modeRef.current);
    appLogger.info(`Block jump resolved: ${note.title} -> line ${lineNo} (${modeRef.current} mode)`);
    flashJumpStatus(`Jumping to line ${lineNo} (${modeRef.current} mode)…`);

    // One frame later so any same-commit effects (e.g. the CodeMirror content
    // sync) have run, then perform the jump in the current mode. The guard is
    // committed inside the callback so a cancelled frame never loses the jump.
    const raf = requestAnimationFrame(() => {
      pendingJumpRef.current = { ts: scrollRequest.ts, line: lineNo };
      if (modeRef.current === 'preview') {
        // Preview mode: center the (already mounted) target line element and
        // flash-highlight it.
        jumpPreview(lineNo);
      } else {
        const view = viewRef.current;
        if (!view || lineNo > view.state.doc.lines) {
          console.warn('[jump] edit-mode view not ready', {
            hasView: !!view,
            docLines: view?.state.doc.lines,
            targetLine: lineNo,
          });
          appLogger.warn(`Block jump: edit-mode view not ready (line ${lineNo}) for ${note.title}`);
          return;
        }
        const pos = view.state.doc.line(lineNo).from;
        view.dispatch({
          effects: [
            EditorView.scrollIntoView(pos, { y: 'center' }),
            flashLineEffect.of({ line: lineNo, ts: Date.now() }),
          ],
        });
        view.focus();
        console.log('[jump] edit-mode jumped to line', lineNo);
        appLogger.info(`Block jump OK: edit mode scrolled to line ${lineNo}`);
      }
    });
    return () => cancelAnimationFrame(raf);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scrollRequest?.ts, note?.path, content, jumpPreview]);

  // ---- Find-in-note ---------------------------------------------------------
  // Ctrl/Cmd+F opens the search overlay (and focuses the input); Esc closes it.
  // Ctrl/Cmd+S forces an explicit save and records a version-history snapshot.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 's') {
        e.preventDefault();
        const path = noteRef.current?.path;
        if (path) flushAndSnapshot(path, contentRef.current);
        return;
      }
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'f') {
        // The PDF reader overlays the editor and owns Ctrl/Cmd+F while open.
        if (document.querySelector('.pdf-reader')) return;
        e.preventDefault();
        setIsSearchOpen(true);
        requestAnimationFrame(() => {
          const inp = searchInputRef.current;
          if (inp) {
            inp.focus();
            inp.select();
          }
        });
      }
      if (e.key === 'Escape' && isSearchOpen) {
        setIsSearchOpen(false);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [isSearchOpen]);

  // Debounce the committed query: each keystroke updates searchInput, but the
  // scan/highlight (React matches + CodeMirror decorations) runs
  // `findDebounceMs` after the last keystroke — otherwise typing in the find
  // box rescans the entire (potentially multi-MB) document per key, spiking
  // the CPU and temps.
  useEffect(() => {
    const t = setTimeout(() => setSearchQuery(searchInput), settings.editor.findDebounceMs);
    return () => clearTimeout(t);
  }, [searchInput, settings.editor.findDebounceMs]);

  // Recompute the shared match list whenever the content, query or case flag
  // changes (keeps the counter + preview highlights in sync with the doc).
  useEffect(() => {
    let cancelled = false;
    const query = isSearchOpen ? searchQuery : '';
    if (!query) { setMatches((prev) => (prev.length ? [] : prev)); setSearchTruncated(false); setActiveMatchIndex(0); return; }
    // Chunk work between event-loop turns for large documents so typing and
    // navigation remain responsive. The final result is bounded for rendering.
    const run = async () => {
      // Large-note typing intentionally avoids copying the full CodeMirror doc
      // into React state. Materialize it only when a committed find query asks
      // for a scan, so search always sees the live document.
      const searchableContent = isLargeNote ? viewRef.current?.state.doc.toString() ?? content : content;
      const result = await new Promise<SearchMatch[]>((resolve) => {
        const found: SearchMatch[] = [];
        const needle = searchCaseSensitive ? query : query.toLowerCase();
        let offset = 0, line = 1, lineStart = 0;
        const step = () => {
          if (cancelled) return;
          const deadline = performance.now() + 8;
          while (offset <= searchableContent.length && performance.now() < deadline) {
            const lineEnd = searchableContent.indexOf('\n', offset);
            const end = lineEnd < 0 ? searchableContent.length : lineEnd;
            const source = searchableContent.slice(offset, end);
            const haystack = searchCaseSensitive ? source : source.toLowerCase();
            let pos = 0;
            while (pos <= haystack.length - needle.length) {
              const at = haystack.indexOf(needle, pos);
              if (at < 0) break;
              found.push({ line, from: lineStart + at, to: lineStart + at + needle.length, ch: at });
              pos = at + Math.max(needle.length, 1);
              if (found.length >= 20_000) break;
            }
            if (found.length >= 20_000 || lineEnd < 0) { resolve(found); return; }
            offset = lineEnd + 1; lineStart = offset; line++;
          }
          if (offset > searchableContent.length) resolve(found); else window.setTimeout(step, 0);
        };
        step();
      });
      if (!cancelled) {
        setMatches(result);
        setSearchTruncated(result.length >= 20_000);
        setActiveMatchIndex(i => result.length ? Math.min(Math.max(i, 0), result.length - 1) : 0);
      }
    };
    void run();
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [content, searchQuery, searchCaseSensitive, isSearchOpen, isLargeNote, searchDocRevision]);

  // Push the query + active index into the CodeMirror search decorations.
  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({
      effects: [
        setSearchQueryEffect.of({
          query: isSearchOpen ? searchQuery : '',
          caseSensitive: searchCaseSensitive,
          matches,
        }),
        setSearchActiveEffect.of(activeMatchIndex),
      ],
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [searchQuery, searchCaseSensitive, activeMatchIndex, isSearchOpen, isLargeNote, matches]);

  // Navigate to the active match: scroll the editor or the preview viewport.
  // NOTE: no `view.focus()` here — while the search overlay is open the
  // CodeMirror view must NOT steal focus from the search input on every
  // keystroke (that's what made the input deselect after each character).
  useEffect(() => {
    if (!isSearchOpen) return;
    const m = matches[activeMatchIndex];
    if (!m) return;
    const view = viewRef.current;
    if (!view) return;
    if (modeRef.current === 'preview') {
      scrollPreviewToLine(m.line);
    } else {
      view.dispatch({ effects: [EditorView.scrollIntoView(m.from, { y: 'center' })] });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeMatchIndex, matches, isSearchOpen]);

  const goToMatch = useCallback(
    (dir: 1 | -1) => {
      setActiveMatchIndex((i) => {
        if (matches.length === 0) return i;
        return (i + dir + matches.length) % matches.length;
      });
    },
    [matches.length]
  );

  const closeSearch = useCallback(() => {
    setIsSearchOpen(false);
    setSearchInput('');
    setSearchQuery('');
    setSearchCaseSensitive(false);
    setMatches([]);
    setSearchTruncated(false);
    setActiveMatchIndex(0);
  }, []);

  const titleByPath = useCallback(
    (path: string): string => {
      const found = allNotes.find((n) => n.path === path);
      return found ? found.title : path.split(/[\\/]/).pop()?.replace(/\.md$/i, '') ?? path;
    },
    [allNotes]
  );

  // Unlink an applied [[wikilink]]: strip the brackets, keeping the alias (or
  // the target title) as plain text. Used by the LinkHub "Unlink" button.
  const unlinkOutbound = (l: WikiLink) => {
    if (!note) return;
    const replacement = l.alias || l.targetTitle;
    const nextContent = content.replace(l.raw, replacement);
    if (nextContent === content) return;
    updateContent(nextContent);
    saveNow(note.path, nextContent);
  };

  // Approve a keyword suggestion: turn the matched text into a [[wiki link]].
  // Offsets are UTF-16 code units (matching scan_unlinked_mentions), so emoji
  // and other non-BMP text are safe. The live slice is validated first, and
  // remaining mentions are shifted by the replacement delta so approving
  // several mentions in a row never corrupts the note.
  const approveMention = async (
    original: LinkMention,
    chosen?: { path: string; relativePath: string; title: string },
  ) => {
    if (!note) return;
    let mention = original;
    let current = contentRef.current;
    const title = chosen?.title || resolveCanonicalTitle(mention.targetNoteId, mention.targetTitle);
    if (
      mention.start < 0 ||
      mention.end < mention.start ||
      mention.end > current.length ||
      current.slice(mention.start, mention.end) !== mention.matchedText
    ) {
      // Stale offsets after another edit: re-scan instead of guessing.
      void runScanRef.current(current, true);
      return;
    }
    const chosenQuery = chosen
      ? (chosen.relativePath || chosen.path || chosen.title).replace(/\\/g, '/').replace(/\.md$/i, '')
      : '';
    const linkTarget =
      chosenQuery && chosenQuery.toLowerCase() !== title.toLowerCase() ? chosenQuery : title;
    const replacement =
      linkTarget === title && mention.matchedText === title
        ? `[[${title}]]`
        : `[[${linkTarget}|@${mention.matchedText}]]`;
    if (chosen) {
      // A bare or partial path may resolve to another note with the same title.
      const path = note.path;
      const version = docVersionRef.current;
      let resolved: ResolvedNoteRef | undefined;
      try {
        [resolved] = await resolveNoteRefsBatched(vaultPath ?? '', path, [linkTarget]);
      } catch (e) {
        appLogger.error(`Failed to verify the link ${linkTarget}`, e);
      }
      if (noteRef.current?.path !== path) return;
      const samePath = (a: string, b: string) =>
        normalizeAbsolutePath(a).toLowerCase() === normalizeAbsolutePath(b).toLowerCase();
      if (!resolved?.exists || !samePath(resolved.path, chosen.path)) {
        toast.error(
          `[[${linkTarget}]] would open a different note than ${chosen.relativePath}, so no link was added.`,
          { key: 'editor-link-choice', title: 'Link not added' },
        );
        return;
      }
      if (docVersionRef.current !== version) {
        const [moved] = mapMentionsToCurrent([mention], version, current);
        if (!moved) {
          void runScanRef.current(contentRef.current, true);
          return;
        }
        mention = moved;
        current = contentRef.current;
      }
    }
    const delta = replacement.length - (mention.end - mention.start);
    const nextContent =
      current.slice(0, mention.start) + replacement + current.slice(mention.end);
    updateContent(nextContent);
    saveNow(note.path, nextContent);
    const key = mentionKey(mention);
    setPendingMentions((prev) =>
      prev
        .filter((m) => !(
          m === original ||
          (mentionKey(m) === key && m.start === mention.start && m.end === mention.end)
        ))
        .map((m) =>
          m.start >= mention.end ? { ...m, start: m.start + delta, end: m.end + delta } : m
        )
    );
    restoreDenied({ kind: 'keyword', target: mention.targetNoteId, matched_text: mention.matchedText });
  };

  // Approve a semantic suggestion: append a [[wiki link]] to the target note
  const approveSemantic = (match: SemanticMatch) => {
    if (!note) return;
    const title = titleByPath(match.note_id);
    const nextContent = content.trimEnd() + `\n[[${title}]]`;
    updateContent(nextContent);
    saveNow(note.path, nextContent);
    setRelatedMatches((prev) => prev.filter((m) => m.note_id !== match.note_id));
    restoreDenied({ kind: 'semantic', target: match.note_id, matched_text: null });
  };

  // Locate the paragraph that produced a block suggestion in the target note
  // and ensure it carries the `^anchor`, so the created link can resolve.
  const ensureBlockAnchor = (targetContent: string, blockId: string, blockText: string): string => {
    if (targetContent.includes(`^${blockId}`)) return targetContent;
    const needle = blockText
      .split('\n')
      .map((l) => l.trim())
      .find((l) => l.length > 0);
    if (needle) {
      const lines = targetContent.split('\n');
      const idx = lines.findIndex((l) => l.trim() === needle);
      if (idx >= 0) {
        lines[idx] = lines[idx].replace(/\s+\^[\w-]+\s*$/, '') + ` ^${blockId}`;
        return lines.join('\n');
      }
    }
    return targetContent.trimEnd() + `\n^${blockId}\n`;
  };

  // Approve a block suggestion: ensure the anchor exists in the target note,
  // then append a precise `[[Note#^block-id]]` link here. Target contents are
  // lazy-loaded (index_vault returns metadata only).
  const approveBlock = async (match: BlockMatch) => {
    if (!note) return;
    const target = allNotes.find((n) => n.path === match.note_id);
    const title = titleByPath(match.note_id);
    if (target) {
      let targetContent = target.content;
      if (!targetContent) {
        try {
          targetContent = await tauriAPI.readFile(target.path);
        } catch (e) {
          console.error('Failed to load target note content:', e);
          appLogger.error(`Failed to load target note content: ${target.path}`, e);
          return;
        }
      }
      const anchored = ensureBlockAnchor(targetContent, match.block_id, match.text);
      if (anchored !== targetContent) {
        saveNow(target.path, anchored);
      }
    }
    const nextContent = content.trimEnd() + `\n[[${title}#^${match.block_id}]]`;
    updateContent(nextContent);
    saveNow(note.path, nextContent);
    setBlockMatches((prev) =>
      prev.filter(
        (m) => !(m.note_id === match.note_id && m.block_id === match.block_id)
      )
    );
    restoreDenied({ kind: 'block', target: match.note_id, matched_text: match.block_id });
  };

  // Add a hidden local keyword via the LinkHub: append `---kw---` to the
  // note's first line and auto-dismiss any AI keyword suggestion for the same
  // term (the manual keyword wins).
  const addLocalKeyword = (raw: string) => {
    if (!note) return;
    const kw = normalizeKeyword(raw);
    if (!kw) return;
    if (localKeywords.some((k) => k.toLowerCase() === kw.toLowerCase())) {
      flashKeywordError(`Keyword "${kw}" already exists`);
      return;
    }
    for (const m of pendingMentions) {
      if (m.matchedText.replace(/^@/, '').toLowerCase() === kw.toLowerCase()) {
        denyLink('keyword', m.targetNoteId, m.matchedText);
      }
    }
    const lines = content.split('\n');
    const token = keywordToken(kw);
    if (lines.length === 0 || lines[0].trim() === '') {
      lines[0] = token;
    } else {
      lines[0] = `${lines[0].trimEnd()} ${token}`;
    }
    const next = lines.join('\n');
    updateContent(next);
    saveNow(note.path, next);
  };

  // Delete a hidden local keyword from the LinkHub: remove the `---kw---`
  // token from the note body entirely (nothing lingers as hidden text).
  const deleteLocalKeyword = (kw: string) => {
    if (!note) return;
    const targets = findKeywordRanges(content)
      .filter((r) => r.keyword.toLowerCase() === kw.toLowerCase())
      .sort((a, b) => b.start - a.start);
    if (targets.length === 0) return;
    let next = content;
    for (const r of targets) {
      if (next[r.start - 1] === ' ') {
        next = next.slice(0, r.start - 1) + next.slice(r.end);
      } else {
        next = next.slice(0, r.start) + next.slice(r.end);
      }
    }
    updateContent(next);
    saveNow(note.path, next);
  };

  // Insert a generated block anchor (^id) on the current paragraph and copy a
  // `[[Note#^id]]` link to the clipboard so it can be linked from elsewhere.
  const insertBlockAnchor = () => {
    if (!note) return;
    let lineIdx: number;
    const view = viewRef.current;
    if (mode !== 'preview' && view) {
      const head = view.state.selection.main.head;
      lineIdx = view.state.doc.lineAt(head).number - 1;
    } else {
      lineIdx = Math.max(0, content.split('\n').length - 1);
    }
    const lines = content.split('\n');
    let start = lineIdx;
    while (start > 0 && lines[start - 1].trim() !== '') start--;
    if (lines[start].trim() === '') return;
    const id = `block-${Math.random().toString(36).slice(2, 8)}`;
    const stripped = lines[start].replace(/\s+\^[\w-]+\s*$/, '');
    lines[start] = `${stripped} ^${id}`;
    const nextContent = lines.join('\n');
    updateContent(nextContent);
    saveNow(note.path, nextContent);
    navigator.clipboard
      .writeText(`[[${note.title}#^${id}]]`)
      .catch(() => {
        console.error('Failed to copy link to clipboard');
        appLogger.error('Failed to copy block link to clipboard');
      });
  };

  // ---- Safe formatting preview -------------------------------------------
  // Format is always previewed before applying. The backend command is the
  // primary path; the deterministic TypeScript formatter supplies a fallback
  // preview when the command is unavailable or fails.
  const buildFormatPreview = async (
    source: string,
    title: string,
    generateHeadings: boolean
  ) => {
    const seq = ++formatRequestSeq.current;
    setFormatDialog((prev) =>
      prev && prev.requestContent === source
        ? {
            ...prev,
            loading: true,
            error: null,
            staleError: null,
            usedFallback: false,
            generateHeadings,
          }
        : prev
    );

    const requestPreview = (headings: boolean) =>
      structure.previewFormat({ title, content: source, generateHeadings: headings });
    const acceptPreview = (response: NoteFormatPreview): NoteFormatPreview => {
      if (
        !response ||
        typeof response.content !== 'string' ||
        typeof response.changed !== 'boolean'
      ) {
        throw new Error('INVALID_OUTPUT: format preview returned an unexpected response.');
      }
      return {
        content: response.content,
        changed: response.changed,
        outline: Array.isArray(response.outline) ? response.outline : [],
        warnings: Array.isArray(response.warnings) ? response.warnings : [],
        generatedHeadings:
          typeof response.generatedHeadings === 'number' && response.generatedHeadings >= 0
            ? response.generatedHeadings
            : 0,
        semanticUsed: !!response.semanticUsed,
      };
    };

    try {
      const preview = acceptPreview(await requestPreview(generateHeadings));
      if (formatRequestSeq.current !== seq) return;
      setFormatDialog((prev) =>
        prev && prev.requestContent === source
          ? {
              ...prev,
              loading: false,
              error: null,
              usedFallback: false,
              preview,
            }
          : prev
      );
      return;
    } catch (error) {
      if (formatRequestSeq.current !== seq) return;
      appLogger.error('Safe format preview failed', error);

      // The generated-heading pass is opt-in and may hit an unavailable
      // embedding stack. Retry the standard safe format once so the preview
      // (and the apply button) stays usable, and explain the downgrade.
      if (generateHeadings) {
        try {
          const safePreview = acceptPreview(await requestPreview(false));
          if (formatRequestSeq.current !== seq) return;
          setFormatDialog((prev) =>
            prev && prev.requestContent === source
              ? {
                  ...prev,
                  loading: false,
                  error: null,
                  usedFallback: false,
                  preview: {
                    ...safePreview,
                    warnings: [
                      'Generated headings were unavailable; this preview uses standard safe formatting.',
                      ...safePreview.warnings,
                    ],
                  },
                }
              : prev
          );
          return;
        } catch (retryError) {
          if (formatRequestSeq.current !== seq) return;
          appLogger.error('Safe format preview retry failed', retryError);
        }
      }

      const info = parseStructureError(error);
      let formatted: string | null = null;
      if (source.length <= MAX_FALLBACK_FORMAT_CHARS) {
        try {
          formatted = formatNote(source, title);
        } catch (fallbackError) {
          appLogger.error('Built-in formatter fallback failed', fallbackError);
        }
      }
      setFormatDialog((prev) =>
        prev && prev.requestContent === source
          ? {
              ...prev,
              loading: false,
              error: info,
              usedFallback: formatted !== null,
              preview:
                formatted === null
                  ? null
                  : {
                      content: formatted,
                      changed: formatted !== source,
                      outline: [],
                      warnings: generateHeadings
                        ? [
                            'Generated headings were unavailable; this preview uses the built-in formatter and leaves the note unchanged until you apply it.',
                          ]
                        : [],
                      generatedHeadings: 0,
                      semanticUsed: false,
                    },
            }
          : prev
      );
    }
  };

  const openFormatPreview = () => {
    const currentNote = noteRef.current;
    if (!currentNote) return;
    // Large notes buffer edits in CodeMirror until an explicit materialize;
    // flush them into contentRef before previewing so Format never works on a
    // stale, pre-edit copy.
    materializeLarge(currentNote.path);
    dialogReturnFocusRef.current =
      toolsRef.current?.querySelector<HTMLElement>('button') ?? null;
    const source = contentRef.current;
    setFormatDialog({
      requestContent: source,
      preview: null,
      outlineBefore: markdownOutline(source),
      loading: true,
      usedFallback: false,
      generateHeadings: false,
      error: null,
      staleError: null,
      applying: false,
    });
    void buildFormatPreview(source, currentNote.title, false);
  };

  const closeFormatPreview = () => {
    formatRequestSeq.current++;
    setFormatDialog(null);
  };

  const retryFormatPreview = () => {
    const dialog = formatDialog;
    const currentNote = noteRef.current;
    if (!dialog || !currentNote) return;
    materializeLarge(currentNote.path);
    const source = contentRef.current;
    setFormatDialog((prev) =>
      prev
        ? {
            ...prev,
            requestContent: source,
            outlineBefore: markdownOutline(source),
            preview: null,
            loading: true,
            error: null,
            staleError: null,
            usedFallback: false,
            applying: false,
          }
        : prev
    );
    void buildFormatPreview(source, currentNote.title, dialog.generateHeadings);
  };

  /** Opt in/out of generated headings and rebuild the preview for the same source. */
  const changeFormatGenerateHeadings = (next: boolean) => {
    const dialog = formatDialog;
    const currentNote = noteRef.current;
    if (!dialog || !currentNote || dialog.generateHeadings === next) return;
    const source = dialog.requestContent;
    setFormatDialog((prev) =>
      prev
        ? {
            ...prev,
            generateHeadings: next,
            preview: null,
            loading: true,
            error: null,
            staleError: null,
            usedFallback: false,
          }
        : prev
    );
    void buildFormatPreview(source, currentNote.title, next);
  };

  const applyFormatPreview = () => {
    const dialog = formatDialog;
    const currentNote = noteRef.current;
    if (!dialog?.preview || !currentNote || !dialog.preview.changed) return;
    if (contentRef.current !== dialog.requestContent) {
      setFormatDialog((prev) =>
        prev
          ? {
              ...prev,
              staleError: 'The note content changed while the preview was open.',
            }
          : prev
      );
      return;
    }

    const formatted = dialog.preview.content;
    // Keep the immediately-before content for the existing Undo format action,
    // and route the change through the editor's normal autosave path.
    setFormatSnapshot(dialog.requestContent);
    formatRequestSeq.current++;
    updateContent(formatted);
    setFormatDialog(null);
    void save(currentNote.path, formatted)
      .then(() => {
        tauriAPI.recordNoteVersion(currentNote.path, formatted).catch(() => {});
      })
      .catch((error) => {
        appLogger.error(`Failed to save formatted note: ${currentNote.path}`, error);
      });
  };

  // ---- Split preview ------------------------------------------------------
  const planToSplitPreview = (plan: NoteSplitPlan): SplitPreviewPlan => {
    if (
      !plan ||
      typeof plan.parentContent !== 'string' ||
      !Array.isArray(plan.sections) ||
      plan.sections.length === 0 ||
      plan.sections.some(
        (section) =>
          typeof section.title !== 'string' ||
          typeof section.fileName !== 'string' ||
          typeof section.content !== 'string'
      )
    ) {
      throw new Error('INVALID_OUTPUT: split preview returned an unexpected plan.');
    }
    return {
      mode: plan.mode,
      level: plan.level ?? null,
      modelUsed: !!plan.modelUsed,
      semanticUsed: !!plan.semanticUsed,
      parentContent: plan.parentContent,
      sections: plan.sections.map((section) => ({
        title: section.title,
        fileName: section.fileName,
        content: section.content,
        startBlock: section.startBlock ?? null,
        endBlock: section.endBlock ?? null,
      })),
      warnings: Array.isArray(plan.warnings) ? plan.warnings : [],
      stats: {
        blocks: plan.stats?.blocks ?? 0,
        sections: plan.stats?.sections ?? plan.sections.length,
        modelMs: plan.stats?.modelMs ?? 0,
        embeddingMs: plan.stats?.embeddingMs ?? 0,
        embeddingModel: plan.stats?.embeddingModel ?? '',
      },
      source: 'command',
    };
  };

  /** Existing H2 splitter, kept available if a preview command fails. */
  const buildSplitFallback = (source: string): SplitPreviewPlan | null => {
    const currentNote = noteRef.current;
    if (!currentNote) return null;
    const parentDir = currentNote.relativePath.replace(/\\/g, '/').split('/').slice(0, -1).join('/');
    const localSameFolderPaths = allNotes
      .filter((n) => {
        const dir = n.relativePath.replace(/\\/g, '/').split('/').slice(0, -1).join('/');
        return dir === parentDir;
      })
      .map((n) => n.path);
    const plan = planNoteSplit(source, currentNote.title, localSameFolderPaths);
    if (!plan) return null;
    return {
      mode: 'headings',
      level: 2,
      modelUsed: false,
      semanticUsed: false,
      parentContent: plan.parentContent,
      sections: plan.sections.map((section) => ({
        title: section.title,
        fileName: section.fileName,
        content: section.content,
        startBlock: null,
        endBlock: null,
      })),
      warnings: [
        'The structure preview was unavailable; this is the built-in H2 split.',
      ],
      stats: {
        blocks: source.split(/\n\s*\n/).filter((block) => block.trim()).length,
        sections: plan.sections.length,
        modelMs: 0,
        embeddingMs: 0,
        embeddingModel: '',
      },
      source: 'builtin',
    };
  };

  const buildSplitPlan = async (
    source: string,
    title: string,
    mode: StructureSplitMode,
    level: number | null
  ) => {
    const seq = ++splitPlanSeq.current;
    setSplitDialog((prev) =>
      prev && prev.requestContent === source
        ? {
            ...prev,
            mode,
            headingLevel: mode === 'headings' ? level : null,
            plan: null,
            planContent: null,
            planning: true,
            planError: null,
            applyError: null,
            staleError: null,
          }
        : prev
    );
    try {
      // Never ship all vault paths over IPC (1,000,000 strings). The backend
      // checks collisions in O(K) against the target split subfolder via
      // vaultPath + parentNotePath. Browser-only fallback keeps local paths.
      const browserOnly = typeof window !== 'undefined' && !('__TAURI_INTERNALS__' in window);
      const currentParentPath = noteRef.current?.path ?? null;
      const response = await structure.planSplit({
        title,
        content: source,
        mode,
        level: mode === 'headings' ? level : null,
        targetChars: 6000,
        existingPaths: browserOnly ? allNotes.map((n) => n.path) : [],
        vaultPath: browserOnly ? null : vaultPath,
        parentNotePath: browserOnly ? null : currentParentPath,
        allowModel: true,
        allowEmbeddings: true,
      });
      const preview = planToSplitPreview(response);
      if (splitPlanSeq.current !== seq) return;
      setSplitDialog((prev) =>
        prev && prev.requestContent === source
          ? {
              ...prev,
              planning: false,
              plan: preview,
              planContent: source,
              planError: null,
            }
          : prev
      );
    } catch (error) {
      if (splitPlanSeq.current !== seq) return;
      const info = parseStructureError(error);
      appLogger.error('Split preview failed', error);
      setSplitDialog((prev) =>
        prev && prev.requestContent === source
          ? {
              ...prev,
              planning: false,
              plan: null,
              planContent: null,
              planError: info,
              fallbackPlan: prev.fallbackPlan ?? buildSplitFallback(source),
            }
          : prev
      );
    }
  };

  const loadSplitInspection = async (source: string, title: string) => {
    splitPlanSeq.current++;
    const seq = ++splitLoadSeq.current;
    setSplitDialog((prev) =>
      prev
        ? {
            ...prev,
            requestContent: source,
            loading: true,
            inspection: null,
            loadError: null,
            modelStatus: null,
            modelStatusError: null,
            plan: null,
            planContent: null,
            planError: null,
            applyError: null,
            staleError: null,
          }
        : prev
    );

    const [statusResult, inspectResult] = await Promise.allSettled([
      structure.modelStatus(),
      structure.inspect({ title, content: source, maxBlocks: 5000 }),
    ]);
    if (splitLoadSeq.current !== seq) return;

    const modelStatus =
      statusResult.status === 'fulfilled' && statusResult.value
        ? statusResult.value
        : null;
    const modelStatusError =
      statusResult.status === 'rejected'
        ? parseStructureError(statusResult.reason)
        : statusResult.status === 'fulfilled' && !statusResult.value
          ? parseStructureError('MODEL_INVALID: empty model status response')
          : null;
    const inspection =
      inspectResult.status === 'fulfilled' && inspectResult.value
        ? inspectResult.value
        : null;
    const loadError =
      inspectResult.status === 'rejected'
        ? parseStructureError(inspectResult.reason)
        : inspectResult.status === 'fulfilled' && !inspectResult.value
          ? parseStructureError('INVALID_OUTPUT: empty structure inspection response')
          : null;

    setSplitDialog((prev) =>
      prev
        ? {
            ...prev,
            requestContent: source,
            loading: false,
            inspection,
            loadError,
            modelStatus,
            modelStatusError,
            fallbackPlan: loadError ? buildSplitFallback(source) : null,
            mode: 'auto',
            headingLevel: null,
          }
        : prev
    );

    if (inspection) void buildSplitPlan(source, title, 'auto', null);
  };

  const openSplitPreview = () => {
    const currentNote = noteRef.current;
    if (!currentNote || isSplitting) return;
    dialogReturnFocusRef.current =
      toolsRef.current?.querySelector<HTMLElement>('button') ?? null;
    const source = contentRef.current;
    splitPlanSeq.current++;
    setSplitDialog({
      requestContent: source,
      inspection: null,
      loading: true,
      loadError: null,
      modelStatus: null,
      modelStatusError: null,
      fallbackPlan: null,
      mode: 'auto',
      headingLevel: null,
      plan: null,
      planContent: null,
      planning: false,
      planError: null,
      applyError: null,
      staleError: null,
      applying: false,
    });
    void loadSplitInspection(source, currentNote.title);
  };

  const closeSplitPreview = () => {
    splitLoadSeq.current++;
    splitPlanSeq.current++;
    setSplitDialog(null);
  };

  const retrySplitLoad = () => {
    const dialog = splitDialog;
    const currentNote = noteRef.current;
    if (!dialog || !currentNote) return;
    void loadSplitInspection(contentRef.current, currentNote.title);
  };

  const changeSplitMode = (mode: StructureSplitMode) => {
    const dialog = splitDialog;
    if (!dialog) return;
    if (mode === 'topics' && dialog.modelStatus?.state !== 'ready') return;
    const headingOptions =
      dialog.inspection?.splitOptions?.filter((option) => option.mode === 'headings') ?? [];
    const level =
      mode === 'headings'
        ? (dialog.headingLevel ??
          headingOptions.find((option) => option.sections >= 2)?.level ??
          headingOptions[0]?.level ??
          null)
        : null;

    splitPlanSeq.current++;
    setSplitDialog((prev) =>
      prev
        ? {
            ...prev,
            mode,
            headingLevel: level,
            plan: null,
            planContent: null,
            planning: false,
            planError: null,
            applyError: null,
            staleError: null,
          }
        : prev
    );
    if (mode !== 'topics' && dialog.inspection) {
      void buildSplitPlan(
        dialog.requestContent,
        noteRef.current?.title ?? '',
        mode,
        level
      );
    }
  };

  const changeHeadingLevel = (level: number) => {
    const dialog = splitDialog;
    if (!dialog) return;
    setSplitDialog((prev) => (prev ? { ...prev, headingLevel: level } : prev));
    if (dialog.mode === 'headings') {
      void buildSplitPlan(dialog.requestContent, noteRef.current?.title ?? '', 'headings', level);
    }
  };

  const planSplitPreview = () => {
    const dialog = splitDialog;
    if (!dialog || dialog.loading) return;
    const currentNote = noteRef.current;
    if (!currentNote) return;
    const source = contentRef.current;
    if (source !== dialog.requestContent) {
      void loadSplitInspection(source, currentNote.title);
      return;
    }
    if (dialog.mode === 'topics' && dialog.modelStatus?.state !== 'ready') return;
    void buildSplitPlan(
      source,
      currentNote.title,
      dialog.mode,
      dialog.mode === 'headings' ? dialog.headingLevel : null
    );
  };

  const useSplitFallback = () => {
    const dialog = splitDialog;
    if (!dialog) return;
    const fallback = buildSplitFallback(dialog.requestContent);
    if (!fallback) {
      setSplitDialog((prev) =>
        prev
          ? {
              ...prev,
              planError: parseStructureError(
                'INVALID_INPUT: the built-in splitter needs at least two H2 headings'
              ),
            }
          : prev
      );
      return;
    }
    setSplitDialog((prev) =>
      prev
        ? {
            ...prev,
            plan: fallback,
            planContent: dialog.requestContent,
            planning: false,
            planError: null,
            applyError: null,
            staleError: null,
          }
        : prev
    );
  };

  const applySplitPreview = async () => {
    const dialog = splitDialog;
    const currentNote = noteRef.current;
    if (!dialog?.plan || !currentNote || isSplitting) return;
    const source = contentRef.current;
    if (
      source !== dialog.requestContent ||
      (dialog.planContent !== null && dialog.planContent !== source)
    ) {
      setSplitDialog((prev) =>
        prev
          ? {
              ...prev,
              staleError:
                'The note content changed after this split plan was built. Refresh the preview before applying it.',
            }
          : prev
      );
      return;
    }

    const plan = dialog.plan;
    // Section notes go in a NEW subfolder named after the note, inside the
    // source folder — the original note itself stays where it is.
    const subfolder = sanitizeFolderName(currentNote.title);
    const folder = currentNote.relativePath.includes('/')
      ? currentNote.relativePath.slice(0, currentNote.relativePath.lastIndexOf('/'))
      : '';
    const sectionDir = folder ? `${folder}/${subfolder}` : subfolder;

    // A note created after the preview could now occupy a target path. In
    // huge paged vaults allNotes is not exhaustive, so rely on the backend's
    // authoritative CONFLICT check inside apply_note_split instead of scanning.
    if (allNotes.length <= 10_000) {
      const existingPaths = new Set(allNotes.map((item) => normalizeAbsolutePath(item.path)));
      const root = vaultPath.replace(/[\\/]+$/, '');
      const conflicts = plan.sections.filter((section) =>
        existingPaths.has(normalizeAbsolutePath(`${root}/${sectionDir}/${section.fileName}.md`))
      );
      if (conflicts.length > 0) {
        setSplitDialog((prev) =>
          prev
            ? {
                ...prev,
                staleError: `A section file already exists (${conflicts[0].fileName}.md). Refresh the preview to choose new names.`,
              }
            : prev
        );
        return;
      }
    }

    setIsSplitting(true);
    setSplitDialog((prev) =>
      prev ? { ...prev, applying: true, applyError: null, staleError: null } : prev
    );
    const createdPaths: string[] = [];
    let atomicApplied = false;
    try {
      // One atomic IPC call commits parent content + every section, indexes
      // them, and emits vault-tree-delta. Browser/mock environments without
      // apply_note_split fall back to the legacy per-file loop.
      if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
        try {
          const atomic = await tauriAPI.applyNoteSplit({
            vaultPath,
            parentNotePath: currentNote.path,
            parentContent: plan.parentContent,
            sectionDir,
            sections: plan.sections.map((section) => ({
              title: section.title,
              fileName: section.fileName,
              content: section.content,
            })),
          });
          if (atomic && Array.isArray(atomic.createdPaths) && atomic.createdPaths.length > 0) {
            createdPaths.push(...atomic.createdPaths);
            atomicApplied = true;
            appLogger.info(`Split: atomically created ${createdPaths.length} sections in ${atomic.sectionDir || sectionDir}`);
          }
        } catch (error) {
          const message =
            error instanceof Error ? error.message : typeof error === 'string' ? error : String(error ?? '');
          // Real backend validation/conflict errors must surface verbatim;
          // only an unavailable command falls through to the legacy fallback.
          if (/^[A-Z_]+:\s?/.test(message)) throw error;
        }
      }

      if (!atomicApplied) {
        for (const section of plan.sections) {
          const relativePath = `${sectionDir}/${section.fileName}.md`;
          const result = await tauriAPI.createFile({
            vaultPath,
            relativePath,
            content: section.content,
          });
          if (!result.success || !result.fullPath) {
            throw new Error(result.error || `Failed to create ${relativePath}`);
          }
          createdPaths.push(result.fullPath);
          appLogger.info(`Split: created ${relativePath}`);
        }
      }

      // Snapshot the original content + created paths so Undo Split can fully
      // roll this back (including after the parent note/folder was moved).
      updateContent(plan.parentContent);
      if (atomicApplied) {
        onContentSynced?.(currentNote.path, plan.parentContent);
      } else {
        await save(currentNote.path, plan.parentContent);
      }
      publishStudySaved(currentNote.path, plan.parentContent);
      tauriAPI.recordNoteVersion(currentNote.path, plan.parentContent).catch(() => {});
      setSplitSnapshot({
        parentContent: source,
        createdPaths,
        sectionDir,
        sectionFolderName: subfolder,
      });
      setSplitDialog(null);
      onVaultChanged?.();
    } catch (error) {
      // Legacy loop file creation is not transactional: remove any files this
      // attempt created and restore the parent note so a failed split leaves
      // no half-written sections behind. Atomic splits roll back server-side.
      if (!atomicApplied) {
        for (const path of [...createdPaths].reverse()) {
          await tauriAPI.deleteFile(path).catch(() => {});
        }
        if (sectionDir) {
          await tauriAPI
            .deleteFolder({ vaultPath, relativePath: sectionDir, onlyIfEmpty: true })
            .catch(() => {});
        }
      }
      if (contentRef.current !== source) updateContent(source);
      const message = error instanceof Error ? error.message : String(error);
      appLogger.error('Split failed', error);
      setSplitDialog((prev) =>
        prev
          ? {
              ...prev,
              applying: false,
              staleError: null,
              applyError: {
                code: 'UNKNOWN',
                detail: message,
                title: 'The split could not be completed.',
                action:
                  'No section files were kept and the note content was restored. Check the error and try again.',
                raw: message,
              },
            }
          : prev
      );
      console.error('Split failed:', error);
    } finally {
      setIsSplitting(false);
    }
  };

  const handleFormat = () => {
    openFormatPreview();
  };

  const handleSplit = () => {
    openSplitPreview();
  };

  const handleUndoFormat = () => {
    const activeNote = noteRef.current ?? note;
    if (!activeNote || formatSnapshot === null) return;
    updateContent(formatSnapshot);
    saveNow(activeNote.path, formatSnapshot);
    tauriAPI.recordNoteVersion(activeNote.path, formatSnapshot).catch(() => {});
    setFormatSnapshot(null);
  };

  // Undo the last split: delete the created section notes and restore the
  // parent note's original content. Paths are rebased from the current note
  // location so Undo Split keeps working right after a note/folder move.
  const handleUndoSplit = async () => {
    const activeNote = noteRef.current ?? note;
    if (!activeNote || !splitSnapshot || isSplitting) return;
    const snap = splitSnapshot;
    setSplitSnapshot(null);
    try {
      const normalize = (value: string) => value.replace(/\\/g, '/').replace(/\/+$/, '');
      const currentNotePath = normalize(activeNote.path);
      const currentSlash = currentNotePath.lastIndexOf('/');
      const currentParentAbs = currentSlash >= 0 ? currentNotePath.slice(0, currentSlash) : '';
      const currentRel = normalize(activeNote.relativePath || activeNote.path);
      const currentRelSlash = currentRel.lastIndexOf('/');
      const currentParentRel = currentRelSlash >= 0 ? currentRel.slice(0, currentRelSlash) : '';
      const sectionFolderName =
        snap.sectionFolderName ||
        snap.createdPaths[0]?.replace(/\\/g, '/').split('/').slice(-2, -1)[0] ||
        snap.sectionDir.split('/').pop() ||
        '';
      const currentSectionRel = currentParentRel
        ? `${currentParentRel}/${sectionFolderName}`
        : sectionFolderName;
      const currentCreatedPaths = snap.createdPaths.map((p) => {
        const base = normalize(p).split('/').pop() ?? '';
        return currentParentAbs
          ? `${currentParentAbs}/${sectionFolderName}/${base}`
          : `${sectionFolderName}/${base}`;
      });
      for (const p of currentCreatedPaths) {
        const res = await tauriAPI.deleteFile(p);
        if (!res.success) {
          // Fall back to the original path (e.g. path mapping edge case).
          const original = snap.createdPaths[currentCreatedPaths.indexOf(p)];
          const retry = original && original !== p ? await tauriAPI.deleteFile(original) : res;
          if (!retry.success) throw new Error(retry.error || `Failed to delete ${p}`);
        }
      }
      // Remove the now-empty section folder (best-effort, and only when empty
      // so any notes the user added after splitting are never deleted). Try
      // the rebased path first, then the original path (note moved alone).
      if (sectionFolderName) {
        const removed = await tauriAPI.deleteFolder({
          vaultPath,
          relativePath: currentSectionRel,
          onlyIfEmpty: true,
        });
        if (!removed.success && snap.sectionDir && snap.sectionDir !== currentSectionRel) {
          await tauriAPI
            .deleteFolder({ vaultPath, relativePath: snap.sectionDir, onlyIfEmpty: true })
            .catch(() => {});
        }
      }
      updateContent(snap.parentContent);
      await save(currentNotePath, snap.parentContent);
      publishStudySaved(currentNotePath, snap.parentContent);
      tauriAPI.recordNoteVersion(currentNotePath, snap.parentContent).catch(() => {});
      onVaultChanged?.();
    } catch (e) {
      console.error('Undo split failed:', e);
      appLogger.error('Undo split failed', e);
      setSplitSnapshot(snap);
    }
  };

  // Time Machine: load the note's version timeline (without the texts).
  const loadHistory = useCallback(async () => {
    if (!note) return;
    const request = ++historyRequestRef.current;
    setHistoryVersions([]);
    setHistoryLoading(true);
    setHistoryError(null);
    setRestoreError(null);
    try {
      const versions = await tauriAPI.getNoteVersions(note.path);
      if (historyRequestRef.current === request) setHistoryVersions(versions);
    } catch (e) {
      appLogger.error(`Failed to load version history for ${note.path}`, e);
      if (historyRequestRef.current === request) {
        setHistoryError(createErrorDetails(e, 'Could not load version history.'));
      }
    } finally {
      if (historyRequestRef.current === request) setHistoryLoading(false);
    }
  }, [note]);

  // History button toggles the version-history scrubber; the version list is
  // loaded only when opening.
  const openHistory = () => {
    setShowHistory((open) => {
      if (!open) loadHistory();
      return !open;
    });
  };

  // Restore an old version. The text as it is now, typing not yet written
  // included, goes into the history first; without that nothing is replaced.
  const restoreVersion = async (versionId: number | null) => {
    if (!note) return;
    const ok = await confirm(
      'Restore this version? The current text of the note is saved to version history first.',
      { title: 'Restore version', confirmLabel: 'Restore' }
    );
    if (!ok) return;
    setRestoringVersion(true);
    setRestoreError(null);
    const path = note.path;
    let failure = 'Could not read this version, so nothing was restored.';
    try {
      const { content: restored } = await tauriAPI.getNoteVersion(path, versionId, null);
      failure = 'The current text could not be saved to version history, so nothing was restored.';
      // What is typed while the text is being saved is saved as well.
      let kept: string | null = null;
      for (;;) {
        if (noteRef.current?.path !== path) return;
        const current = materializeLarge(path);
        if (current === kept) break;
        if (!fitsHistory(current)) throw new Error('The note is larger than 512 KB.');
        await tauriAPI.recordNoteVersion(path, current);
        kept = current;
      }
      // The version goes into the editor before it is saved, so that text typed
      // during a slow save goes on top of it. No autosave of the old text follows.
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = null;
      failure = 'The version is in the editor but could not be saved to the note.';
      updateContent(restored);
      await save(path, restored);
      // A failure here is reported by the checkpoint itself; the note is restored.
      await tauriAPI.recordNoteVersion(path, restored).catch(() => {});
      setShowHistory(false);
      flashJumpStatus('Version restored');
    } catch (e) {
      appLogger.error(`Failed to restore version for ${path}`, e);
      setRestoreError(failure);
    } finally {
      setRestoringVersion(false);
    }
  };

  // Space-optimized version history snapshot: flush any pending autosave for
  // `path`, then record a delta. Called on explicit save (Ctrl/Cmd+S), note
  // switch/unmount, formatter execution and the 30s idle debounce — never on
  // the 800ms typing autosave (which would spam one delta per keystroke burst).
  const flushAndSnapshot = useCallback((path: string, doc: string) => {
    if (pendingLargeDoc.current?.path === path) doc = materializeLarge(path);
    if (dirtyRef.current) {
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      save(path, doc).then(() => {
        void tauriAPI.recordNoteVersion(path, doc).catch(() => {});
      }).catch(() => {});
    } else {
      tauriAPI.recordNoteVersion(path, doc).catch(() => {});
    }
  }, [save]);

  // Sync content state when note changes. Deps are scoped to path + content:
  // runs on note switch and on lazy content arrival, but not on unrelated
  // metadata updates (updatedAt, refresh recreations with same content).
  const lastNotePathRef = useRef<string | null>(null);
  // The note whose text the editor holds: typing counts from then on.
  const loadedPathRef = useRef<string | null>(null);
  useEffect(()=>registerEditorRelocation(async(oldPath,newPath,move,alreadyMoved)=>{
    if(noteRef.current?.path!==oldPath){
      // The relocating note is not the mounted active note; only keep the
      // active path bookkeeping consistent when React already updated it.
      if(alreadyMoved && noteRef.current?.path===newPath) lastNotePathRef.current=newPath;
      await move();
      return;
    }
    if(timerRef.current)clearTimeout(timerRef.current);
    if(idleHistoryTimerRef.current)clearTimeout(idleHistoryTimerRef.current);
    timerRef.current=null;idleHistoryTimerRef.current=null;
    const doc=contentRef.current;
    // The new path is the same note, not a note switch: a switch would save the
    // text under the old name again.
    if(alreadyMoved) lastNotePathRef.current=newPath;
    // After a virtual relocation overlay is accepted, old paths may no longer
    // be writable; flush directly to the destination path instead. A note with
    // nothing to save is not written: the move may still fail.
    let written=true;
    if(!alreadyMoved) await save(oldPath,doc);
    else if(dirtyRef.current) written=await save(newPath,doc).then(()=>true,()=>false);
    await move();
    lastNotePathRef.current=newPath;
    if(loadedPathRef.current===oldPath) loadedPathRef.current=newPath;
    noteRef.current={...noteRef.current!,path:newPath,relativePath:newPath===oldPath?noteRef.current!.relativePath:noteRef.current!.relativePath,content:contentRef.current};
    publishStudyDirty(oldPath,false);
    if(!written) return contentRef.current;
    if(oldPath!==newPath) publishStudyDirty(newPath,false);
    publishStudySaved(newPath,doc);
    return contentRef.current;
  }),[publishStudyDirty,publishStudySaved,save]);

  // Expose the live draft to App-level actions (duplicate note, restore a note
  // deleted on disk) without propagating every keystroke through React state.
  useEffect(() => registerEditorDraftProvider(() => {
    const current = noteRef.current;
    if (!current) return null;
    const content = pendingLargeDoc.current?.path === current.path
      ? materializeLarge(current.path)
      : (viewRef.current ? viewRef.current.state.doc.toString() : contentRef.current);
    return { path: current.path, content };
  }), []);

  // A note discarded after external deletion must not be re-saved by the
  // editor's debounce timer or note-switch flush.
  useEffect(() => {
    const onDiscard = (event: Event) => {
      const detail = (event as CustomEvent<{ path?: string }>).detail;
      const path = detail?.path;
      if (!path || noteRef.current?.path !== path) return;
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      dirtyRef.current = false;
      setIsSaved(true);
      publishStudyDirty(path, false);
      forgetUnsaved(path);
    };
    window.addEventListener('prism-editor-discard', onDiscard);
    return () => window.removeEventListener('prism-editor-discard', onDiscard);
  }, [publishStudyDirty]);

  // Saves that end outside the editor: a retry that landed, and a conflict copy,
  // after which the editor shows the version on disk.
  useEffect(() => {
    const onSaved = (event: Event) => {
      const { path, content } = (event as CustomEvent<{ path: string; content: string }>).detail;
      publishStudySaved(path, content);
    };
    const onReplace = (event: Event) => {
      const { path, content } = (event as CustomEvent<{ path: string; content: string }>).detail;
      publishStudyDirty(path, false);
      if (noteRef.current?.path !== path) return;
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = null;
      pendingLargeDoc.current = null;
      sentTextsRef.current.delete(path);
      updateContent(content);
      dirtyRef.current = false;
      setIsSaved(true);
    };
    // A rename asks for the new title in the heading of the note that is open.
    const onHeading = (event: Event) => {
      const detail = (event as CustomEvent<{ path: string; change: (text: string) => string; handled: boolean }>).detail;
      const { path } = detail;
      if (noteRef.current?.path !== path) return;
      detail.handled = true;
      // Not read yet, or the read failed: nothing may be written from this.
      if (loadedPathRef.current !== path) return;
      const text = materializeLarge(path);
      const next = detail.change(text);
      if (next === text) return;
      updateContent(next);
      saveNow(path, next);
    };
    window.addEventListener('prism-editor-heading', onHeading);
    window.addEventListener('prism-note-saved', onSaved);
    window.addEventListener('prism-editor-replace', onReplace);
    return () => {
      window.removeEventListener('prism-editor-heading', onHeading);
      window.removeEventListener('prism-note-saved', onSaved);
      window.removeEventListener('prism-editor-replace', onReplace);
    };
  }, [publishStudyDirty, publishStudySaved, updateContent, saveNow]);

  useEffect(() => {
    if (note) {
      const pathChanged = lastNotePathRef.current !== note.path;
      // Reset the preview viewport + jump highlight when the note itself
      // changes (not on every content refresh of the same note).
      if (lastNotePathRef.current !== note.path) {
        const prevPath = lastNotePathRef.current;
        lastNotePathRef.current = note.path;
        // Leaving a note = a good moment to checkpoint its history. contentRef
        // still holds the previous note's doc at this point (the new content
        // is applied below), so flush + snapshot before switching.
        if (prevPath) flushAndSnapshot(prevPath, contentRef.current);
        setWindowAnchorLine(null);
        setPreviewScrollTop(0);
        previewScrollTopRef.current = 0;
        previewViewportRef.current = { ...previewViewportRef.current, scrollTop: 0 };
        setPreviewHighlight(null);
        const el = previewRef.current;
        if (el) el.scrollTop = 0;
      }
      // Text of this note that is not on disk yet is newer than what was read.
      const unsaved = pathChanged ? unsavedText(note.path) : undefined;
      const incoming = unsaved ?? note.content;
      if (pathChanged) dirtyRef.current = false;
      // Content is still loading from disk (or failed to load): never
      // overwrite the editor with an empty string or mark it saved. The CM
      // view is recreated per path with whatever content is available; the
      // toolbar status shows "Loading note…" until the text arrives.
      if (typeof incoming !== 'string') return;
      // The open note's content also changes when one of our own saves lands,
      // by then perhaps older than what has been typed since. Typed text stays.
      if (!pathChanged && (dirtyRef.current || sentTextsRef.current.get(note.path)?.includes(incoming))) {
        loadedPathRef.current = note.path;
        return;
      }
      if (!pathChanged) sentTextsRef.current.delete(note.path);
      loadedPathRef.current = note.path;
      const contentDiffers = contentRef.current !== incoming;
      // For oversized notes, skip the CodeMirror dispatch entirely: the CM
      // effect below re-creates the editor (plain-text, deps isLargeNote) with
      // the loaded content as its initial doc, so a 4MB full-doc replace into
      // a markdown editor (Lezer re-parse) never happens.
      if (pathChanged && new Blob([incoming]).size > LARGE_NOTE_BYTES) {
        docVersionRef.current += 1;
        docChangeLogRef.current = [];
        contentRef.current = incoming;
        setContent(incoming);
      } else {
        if (pathChanged) suppressChangeLogRef.current = true;
        updateContent(incoming);
        suppressChangeLogRef.current = false;
      }
      dirtyRef.current = unsaved !== undefined;
      setIsSaved(unsaved === undefined);
      publishStudyDirty(note.path, unsaved !== undefined);
      if (unsaved !== undefined) {
        const { path } = note;
        pendingSave(path)?.then(() => publishStudySaved(path, unsaved), () => {});
      }
      // Autosave echoes the same content back through props; keep in-flight
      // mention suggestions in that case and only clear on real content swaps.
      if (pathChanged || contentDiffers) setPendingMentions([]);
    } else {
      // The note was closed. Save what still waits for its autosave delay (a
      // delete discards the draft first), and the next note is a new one.
      const prevPath = lastNotePathRef.current;
      if (prevPath && dirtyRef.current) flushAndSnapshot(prevPath, contentRef.current);
      lastNotePathRef.current = null;
      loadedPathRef.current = null;
      dirtyRef.current = false;
      updateContent('');
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note?.path, note?.content]);

    // Clean up timers
  useEffect(() => {
    return () => {
      if (timerRef.current) clearTimeout(timerRef.current);
      if (scanDebounceRef.current) clearTimeout(scanDebounceRef.current);
      if (idleHistoryTimerRef.current) clearTimeout(idleHistoryTimerRef.current);
      // Editor unmount (app close / note deleted): flush a final save and
      // checkpoint the version history of the note that was open.
      const path = noteRef.current?.path;
      if (path && dirtyRef.current) {
        const doc = contentRef.current;
        save(path, doc).then(() => {
          tauriAPI.recordNoteVersion(path, doc).catch(() => {});
        }).catch(() => {});
      }
    };
  }, [save]);

  // The window is closing: save what still waits for its autosave delay.
  useEffect(() => {
    const flush = () => void forceSaveRef.current(true);
    window.addEventListener('prism-editor-flush', flush);
    return () => window.removeEventListener('prism-editor-flush', flush);
  }, []);

  // Close the metadata modal when switching notes and support Esc to dismiss.
  useEffect(() => {
    setShowNoteMeta(false);
    setCopiedPath(false);
    setShowHistory(false);
  }, [note?.path]);

  useEffect(() => {
    if (!showNoteMeta) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setShowNoteMeta(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [showNoteMeta]);

  useEffect(() => {
    if (!showHistory) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setShowHistory(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [showHistory]);

  // Load the extractor's sidecar metadata (<vault>/note metadata/<name>.md.meta.json)
  // when the modal opens. Non-existent sidecar (manual note) falls back to
  // null; the modal then parses the note body / frontmatter as before.
  useEffect(() => {
    if (!showNoteMeta || !note) return;
    let cancelled = false;
    setSidecarMeta(null);
    (async () => {
      try {
        const raw = await tauriAPI.readFile(sidecarPath(note.path));
        if (cancelled) return;
        const parsed = JSON.parse(raw);
        setSidecarMeta({
          source: typeof parsed.source === 'string' && parsed.source.trim() ? parsed.source.trim() : null,
          extractionMethod:
            typeof parsed.engine === 'string' && parsed.engine.trim() ? parsed.engine.trim() : null,
        });
      } catch {
        if (!cancelled) setSidecarMeta(null);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [showNoteMeta, note?.path]);

// The extractor's sidecar metadata lives in a dedicated "<vault>/note metadata/"
// folder (never next to the note body), mirrored per note as
// "<note name>.md.meta.json".
const sidecarPath = (notePath: string): string => {
  const sep = notePath.includes('/') ? '/' : '\\';
  const dir = notePath.slice(0, notePath.lastIndexOf(sep));
  const name = notePath.slice(notePath.lastIndexOf(sep) + 1);
  return `${dir}${sep}note metadata${sep}${name}.meta.json`;
};  // CodeMirror 6 editor: recreated per note. The updateListener feeds React
  // state + debounced autosave; programmatic syncs (updateContent) are skipped
  // because the doc already matches contentRef. Notes above LARGE_NOTE_CHARS
  // get a plain-text editor (no markdown()/highlighting): the Lezer parse +
  // decoration tree of a multi-MB doc spikes CPU/RAM, and syntax highlighting
  // is worthless on PDF-extracted textbooks.
  useEffect(() => {
    const container = cmContainerRef.current;
    if (!container || !note) return;
    // The effect above has already put this note's newest text in contentRef.
    const initial = typeof note.content === 'string' || loadedPathRef.current === note.path ? contentRef.current : '';
    contentRef.current = initial;
    setContent(initial);
    prevKeywordsRef.current = new Set(extractKeywords(initial).map((k) => k.toLowerCase()));

    const sharedExtensions = [
      lineNumbers(),
      highlightActiveLine(),
      EditorView.contentAttributes.of({
        'data-agent-id': 'editor-source',
        'aria-label': 'Note source editor',
      }),
      // Cap the undo history depth: CodeMirror keeps every undo group's doc
      // snapshots in memory, and on large notes 100+ groups of multi-MB docs
      // accumulate fast. 50 groups + the default 500ms grouping is plenty of
      // undo runway while bounding the retained memory.
      history({ minDepth: 50, newGroupDelay: 500 }),
      keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
      themeCompartmentRef.current.of(
        editorThemeExtension(document.documentElement.classList.contains('mode-light')),
      ),
      cmTheme,
      flashField,
      searchField,
      ...(isLargeNote ? [] : [EditorView.lineWrapping]),
      EditorView.updateListener.of((u: ViewUpdate) => {
        if (!u.docChanged || syncingRef.current) return;
        // Never auto-save edits made against an unloaded placeholder doc;
        // the real content will replace it as soon as the read completes.
        if (noteRef.current && typeof noteRef.current.content !== 'string' && loadedPathRef.current !== noteRef.current.path) return;
        // Undo/redo depth changed (typing, undo, redo, programmatic edits) —
        // refresh the toolbar buttons.
        setHistTick((t) => t + 1);
        if (isLargeNote) {
          const path = noteRef.current?.path;
          if (!path) return;
          recordDocChange(u.changes);
          pendingLargeDoc.current = { path, view: u.view };
          if (searchRefreshTimerRef.current) clearTimeout(searchRefreshTimerRef.current);
          searchRefreshTimerRef.current = setTimeout(() => {
            searchRefreshTimerRef.current = null;
            setSearchDocRevision((revision) => revision + 1);
          }, 400);
          dirtyRef.current = true; setIsSaved(false); publishStudyDirty(path, true);
          if (timerRef.current) clearTimeout(timerRef.current);
          timerRef.current = setTimeout(() => {
            timerRef.current = null;
            saveNow(path, materializeLarge(path));
          }, Math.max(1000, settings.editor.autosaveDebounceMs));
          return;
        }
        const doc = u.state.doc.toString();
        if (doc === contentRef.current) return; // programmatic sync, not typing
        recordDocChange(u.changes);
        contentRef.current = doc;
        setContent(doc);
        dirtyRef.current = true;
        setIsSaved(false);
        publishStudyDirty(noteRef.current?.path ?? note.path, true);
        if (timerRef.current) clearTimeout(timerRef.current);
        timerRef.current = setTimeout(() => {
          timerRef.current = null;
          const path = noteRef.current?.path;
          if (path) {
            autoApplyMentionsRef.current();
            saveNow(path, contentRef.current);
          }
        }, settings.editor.autosaveDebounceMs);

        // 30s idle debounce: reset on every keystroke; when it fires, the
        // note is checkpointed into the version history (a quiet moment is a
        // natural "version" boundary).
        if (idleHistoryTimerRef.current) clearTimeout(idleHistoryTimerRef.current);
        idleHistoryTimerRef.current = setTimeout(() => {
          idleHistoryTimerRef.current = null;
          const path = noteRef.current?.path;
          if (path) flushAndSnapshot(path, contentRef.current);
        }, 30000);

        // Hidden local-keyword bookkeeping (skipped for oversized notes: a
        // per-keystroke full-doc regex is too costly on multi-MB files).
        if (!isLargeNote) {
          const ranges = findKeywordRanges(doc);
          const seen = new Map<string, number>();
          const dupes: { keyword: string; start: number; end: number }[] = [];
          for (const r of ranges) {
            const key = r.keyword.toLowerCase();
            if (seen.has(key)) {
              dupes.push(r);
            } else {
              seen.set(key, r.start);
            }
          }
          const kept = new Set(seen.keys());
          if (dupes.length > 0) {
            // Duplicate keyword typed: revert the user's keystrokes (keep the
            // first occurrence, delete the rest) and surface an error.
            dupes.sort((a, b) => b.start - a.start);
            u.view.dispatch({
              changes: dupes.map((d) => ({ from: d.start, to: d.end, insert: '' })),
            });
            flashKeywordError(`Keyword "${dupes[0].keyword}" already exists`);
          }
          // Newly written keywords: dismiss any matching AI keyword
          // suggestion so it never lingers as a duplicate suggestion.
          const prev = prevKeywordsRef.current;
          for (const kw of kept) {
            if (prev.has(kw)) continue;
            for (const m of pendingMentionsRef.current) {
              if (m.matchedText.replace(/^@/, '').toLowerCase() === kw) {
                denyLinkRef.current('keyword', m.targetNoteId, m.matchedText);
              }
            }
          }
          prevKeywordsRef.current = kept;
        }
      }),
      EditorView.domEventHandlers({
        click: (event, view) => {
          // Ctrl/Cmd+click on a wiki or standard markdown link navigates to
          // the target note (opening + scrolling to the block if linked).
          if (!event.ctrlKey && !event.metaKey) return;
          const at = view.posAtCoords({ x: event.clientX, y: event.clientY });
          if (at == null) return;
          const line = view.state.doc.lineAt(at);
          const link = findLinkAtOffset(line.text, at - line.from);
          if (link && !link.external) {
            event.preventDefault();
            onWikiLinkClickRef.current(link.targetTitle, link.blockId);
          }
        },
        blur: () => {
          forceSaveRef.current();
          runScanRef.current();
        },
      }),
    ];
    if (!isLargeNote) {
      sharedExtensions.push(markdown({base:markdownLanguage}));
      sharedExtensions.push(topicTagField);
      sharedExtensions.push(localKeywordField);
    }

    const state = EditorState.create({
      doc: initial,
      extensions: sharedExtensions,
    });

    const view = new EditorView({ state, parent: container });
    viewRef.current = view;
    return () => {
      if (searchRefreshTimerRef.current) clearTimeout(searchRefreshTimerRef.current);
      searchRefreshTimerRef.current = null;
      if (pendingLargeDoc.current?.view === view) {
        contentRef.current = view.state.doc.toString();
        pendingLargeDoc.current = null;
      }
      view.destroy();
      viewRef.current = null;
      const path = note?.path;
      if (path && dirtyPathsRef.current.has(path)) publishStudyDirty(path, false);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note?.path, isLargeNote]);

  // Live theme switch: App.tsx swaps mode-dark/mode-light (and theme-*) on
  // <html>; reconfigure the active CodeMirror view's theme compartment as
  // soon as the mode changes so light mode never keeps oneDark's charcoal
  // surface. Both themes share the same typography/padding metrics and gutter
  // border, so the reconfigure itself never changes the line layout.
  useEffect(() => {
    const root = document.documentElement;
    let light = root.classList.contains('mode-light');
    let restoreFrame = 0;
    const observer = new MutationObserver(() => {
      const nextLight = root.classList.contains('mode-light');
      if (nextLight === light) return;
      light = nextLight;
      const view = viewRef.current;
      if (!view) return;
      const scroller = view.scrollDOM;
      const savedScrollTop = scroller.scrollTop;
      const savedScrollLeft = scroller.scrollLeft;
      const restoreScroll = () => {
        if (!view.dom.isConnected) return;
        if (scroller.scrollTop !== savedScrollTop) scroller.scrollTop = savedScrollTop;
        if (scroller.scrollLeft !== savedScrollLeft) scroller.scrollLeft = savedScrollLeft;
      };
      view.dispatch({
        effects: themeCompartmentRef.current.reconfigure(editorThemeExtension(nextLight)),
      });
      // Theme swaps can change highlight/gutter rules mid-measure and snap
      // scrollTop back toward the caret on some font stacks. Pin both scroll
      // axes immediately and after the measure frame so a live light <-> dark
      // switch never jumps the reader's position.
      restoreScroll();
      if (restoreFrame) cancelAnimationFrame(restoreFrame);
      restoreFrame = requestAnimationFrame(() => {
        restoreScroll();
        restoreFrame = requestAnimationFrame(() => {
          restoreFrame = 0;
          restoreScroll();
        });
      });
    });
    observer.observe(root, { attributes: true, attributeFilter: ['class'] });
    return () => {
      observer.disconnect();
      if (restoreFrame) cancelAnimationFrame(restoreFrame);
    };
  }, []);

  const linkContextRef = useRef({
    notes: allNotes,
    lookup: noteLookup,
    resolvedRefs: resolvedRefsByQuery,
    notePath: note?.path ?? '',
    activeContent: content,
    onOpen: onWikiLinkClick,
  });
  linkContextRef.current = {
    notes: allNotes,
    lookup: noteLookup,
    resolvedRefs: resolvedRefsByQuery,
    notePath: note?.path ?? '',
    activeContent: content,
    onOpen: onWikiLinkClick,
  };
  const changeMode = (next: EditorMode) => { if (next === 'preview') forceSave(); setMode(next); onEditorModeChange?.(next); requestAnimationFrame(() => viewRef.current?.requestMeasure()); };
  const changeProperty = (key: PropertyKey, value: string | string[]) => {
    try {
      const view = viewRef.current;
      if (!view) return;
      const doc = view.state.doc.toString();
      if (key !== 'tags') {
        view.dispatch({ changes: propertyChange(doc, key, value), userEvent: 'input' });
        toast.dismissKey('editor-error');
        return;
      }

      // Bidirectional @tag <-> Properties sync:
      // added tags are written to YAML `tags:`; removed tags leave YAML and
      // lose only their leading `@` in the body, in one atomic transaction.
      const parsed = readProperties(doc);
      if (parsed.error) throw new Error(parsed.error);
      const current = mergeNoteTags(parsed.values.tags, extractInlineTags(doc));
      const requested = Array.isArray(value) ? value : value.trim() ? [value] : [];
      const next = mergeNoteTags(requested, []);
      const keyOf = (tag: string) => tagKey(tag) ?? tag.toLowerCase();
      const currentKeys = new Set(current.map(keyOf));
      const nextKeys = new Set(next.map(keyOf));
      const added = next.filter((tag) => !currentKeys.has(keyOf(tag)));
      const removed = current.filter((tag) => !nextKeys.has(keyOf(tag)));

      let nextText = doc;
      for (const tag of removed) nextText = removeInlineTag(nextText, tag);

      const removedKeys = new Set(removed.map(keyOf));
      const keptFrontmatter = parsed.values.tags.filter(
        (tag) => !removedKeys.has(keyOf(tag)),
      );
      const removedFromFrontmatter = keptFrontmatter.length !== parsed.values.tags.length;
      if (added.length || removedFromFrontmatter) {
        const frontmatterTags = mergeNoteTags([...keptFrontmatter, ...added], []);
        const patch = propertyChange(nextText, 'tags', frontmatterTags);
        nextText = nextText.slice(0, patch.from) + patch.insert + nextText.slice(patch.to);
      }

      if (nextText !== doc) {
        // Collapse the rewrite into one minimal change so unrelated bytes and
        // the surrounding text stay intact under a single undo step.
        let prefix = 0;
        const max = Math.min(doc.length, nextText.length);
        while (prefix < max && doc.charCodeAt(prefix) === nextText.charCodeAt(prefix)) prefix++;
        let suffix = 0;
        while (
          suffix < doc.length - prefix &&
          suffix < nextText.length - prefix &&
          doc.charCodeAt(doc.length - 1 - suffix) ===
            nextText.charCodeAt(nextText.length - 1 - suffix)
        ) {
          suffix++;
        }
        view.dispatch({
          changes: {
            from: prefix,
            to: doc.length - suffix,
            insert: nextText.slice(prefix, nextText.length - suffix),
          },
          userEvent: 'input',
        });
      }
      toast.dismissKey('editor-error');
    } catch (e) {
      toast.error(String(e), { key: 'editor-error', title: 'Editor error' });
    }
  };
  const insertText = (text: string) => { const view = viewRef.current; if (!view) return; view.dispatch(view.state.replaceSelection(text), { userEvent: 'input' }); view.focus(); };
  const insertAttachment = async (file?: File) => {
    const path = noteRef.current?.path; if (!path) return;
    try { const target = await research.attach(path, file); if (target && noteRef.current?.path === path) insertText(`![${file?.name.replace(/[\[\]]/g, '') || 'Attachment'}](${target})`); } catch(e) { toast.error(String(e), { key: 'editor-error', title: 'Could not add attachment' }); }
  };
  useEffect(() => {
    const insert = (event: Event) => { const detail = (event as CustomEvent<{ text: string; path: string }>).detail; if (detail.path === noteRef.current?.path) insertText(detail.text); };
    window.addEventListener('prism-insert-quote', insert); return () => window.removeEventListener('prism-insert-quote', insert);
  }, []);

  const editorBridgeRef = useRef<EditorBridgeHandlers>({});
  useEffect(() => appController.registerEditorBridge({
    switchMode: (nextMode) => editorBridgeRef.current.switchMode?.(nextMode),
    getMode: () => editorBridgeRef.current.getMode?.() ?? 'source',
    typeText: (text, options) => editorBridgeRef.current.typeText?.(text, options),
    getSelection: () => editorBridgeRef.current.getSelection?.() ?? null,
    openModal: (modal, payload) => editorBridgeRef.current.openModal?.(modal, payload),
    closeModal: (modal) => editorBridgeRef.current.closeModal?.(modal),
    getState: () => editorBridgeRef.current.getState?.() ?? {},
  }), []);
  useEffect(() => appController.registerPanel('linkhub', {
    open: () => editorBridgeRef.current.setLinkHubOpen?.(true),
    close: () => editorBridgeRef.current.setLinkHubOpen?.(false),
    isOpen: () => editorBridgeRef.current.isLinkHubOpen?.() ?? false,
  }), []);
  useEffect(() => appController.registerPanel('versionHistory', {
    open: () => editorBridgeRef.current.setHistoryOpen?.(true),
    close: () => editorBridgeRef.current.setHistoryOpen?.(false),
    isOpen: () => editorBridgeRef.current.isHistoryOpen?.() ?? false,
  }), []);

  // Panel-specific editor context menu (source vs read mode). The resolver is
  // assigned after the mode-aware helpers exist; the hook itself must stay
  // above the conditional return.
  const editorMenuResolverRef = useRef<(target: Element | null) => ContextMenuResolution>(() => 'suppress');
  useContextMenu('editor', (_event, target) => editorMenuResolverRef.current(target));

  // All React hooks are declared above this point: `note` may be null for the
  // rest of the render, but no hook is allowed after a conditional return.
  if (!note) {
    return (
      <div className="backdrop-open flex-1 bg-slate-900/30 flex flex-col items-center justify-center p-8 select-none">
        <div className="text-center space-y-3 max-w-sm">
          <div className="w-16 h-16 rounded-2xl bg-slate-900 border border-slate-800 flex items-center justify-center mx-auto text-brand-400/80 shadow-inner">
            <FileText className="w-8 h-8" />
          </div>
          <h3 className="ui-heading text-sm font-semibold text-slate-300">No note selected</h3>
          <p className="text-xs text-slate-400 leading-relaxed">
            Pick a note from the sidebar or create one.
          </p>
        </div>
      </div>
    );
  }

  // Splits a trailing block anchor (" ^block-abc123") off a preview line so
  // the raw id stays out of the rendered note — replaced by a subtle icon.
  // Edit mode keeps the full id in the source text; only preview hides it.
  const splitTrailingAnchor = (line: string): { text: string; anchor: string | null } => {
    const m = line.match(/^(.*?)\s+\^([\w-]+)\s*$/);
    return m ? { text: m[1], anchor: m[2] } : { text: line, anchor: null };
  };

  const BlockAnchorIcon: React.FC<{ id: string }> = ({ id }) => (
    <span
      className="inline-flex items-center gap-0.5 align-middle mx-1 text-slate-600 hover:text-brand-400/70 cursor-help transition-colors"
      title={`Block anchor: ^${id}`}
    >
      <Anchor className="w-2.5 h-2.5" />
    </span>
  );

  // Simple Markdown Parsing Renderer for preview mode (renders a window of lines)
  const renderMarkdown = (lines: string[], startIndex: number) => {
    return (
      <div className="space-y-3">
        {lines.map((line, i) => {
          const lineIdx = startIndex + i;
          // Hidden local keywords are stripped before anything else so they
          // never render in preview (the LinkHub is their only surface).
          const strippedLine = stripKeywordTokens(line);
          const { text: rawLine, anchor: lineAnchor } = splitTrailingAnchor(strippedLine);
          const trimmedLine = rawLine.trim();
          // 1-based line number: matches the block-jump highlight (lineNo).
          const flashCls =
            previewHighlight && previewHighlight.line === lineIdx + 1
              ? ` block-highlight ${previewHighlight.cls}`
              : '';
          const anchorNode = lineAnchor ? <BlockAnchorIcon id={lineAnchor} /> : null;

          // 1. Headers
          if (trimmedLine.startsWith('# ')) {
            return (
              <h1 key={lineIdx} data-line={lineIdx} className={`text-2xl font-bold text-slate-100 border-b border-slate-800/80 pb-1 mt-6 mb-2${flashCls}`}>
                {renderInlineElements(rawLine.substring(2), lineIdx + 1)}
                {anchorNode}
              </h1>
            );
          }
          if (trimmedLine.startsWith('## ')) {
            return (
              <h2 key={lineIdx} data-line={lineIdx} className={`text-xl font-bold text-slate-200 mt-5 mb-2${flashCls}`}>
                {renderInlineElements(rawLine.substring(3), lineIdx + 1)}
                {anchorNode}
              </h2>
            );
          }
          if (trimmedLine.startsWith('### ')) {
            return (
              <h3 key={lineIdx} data-line={lineIdx} className={`text-lg font-semibold text-slate-300 mt-4 mb-2${flashCls}`}>
                {renderInlineElements(rawLine.substring(4), lineIdx + 1)}
                {anchorNode}
              </h3>
            );
          }
          if (trimmedLine.startsWith('#### ')) {
            return (
              <h4 key={lineIdx} data-line={lineIdx} className={`text-[16px] font-semibold text-slate-300 mt-3 mb-1.5${flashCls}`}>
                {renderInlineElements(rawLine.substring(5), lineIdx + 1)}
                {anchorNode}
              </h4>
            );
          }
          if (trimmedLine.startsWith('##### ')) {
            return (
              <h5 key={lineIdx} data-line={lineIdx} className={`text-sm font-semibold text-slate-400 mt-3 mb-1.5${flashCls}`}>
                {renderInlineElements(rawLine.substring(6), lineIdx + 1)}
                {anchorNode}
              </h5>
            );
          }
          if (trimmedLine.startsWith('###### ')) {
            return (
              <h6 key={lineIdx} data-line={lineIdx} className={`text-sm font-medium text-slate-500 mt-2 mb-1${flashCls}`}>
                {renderInlineElements(rawLine.substring(7), lineIdx + 1)}
                {anchorNode}
              </h6>
            );
          }

          // 2. Unordered List Items
          if (trimmedLine.startsWith('- ') || trimmedLine.startsWith('* ')) {
            return (
              <ul key={lineIdx} data-line={lineIdx} className={`list-disc pl-6 text-sm text-slate-300${flashCls}`}>
                <li>
                  {renderInlineElements(rawLine.substring(2), lineIdx + 1)}
                  {anchorNode}
                </li>
              </ul>
            );
          }

          // 3. Blockquotes
          if (trimmedLine.startsWith('> ')) {
            return (
              <blockquote key={lineIdx} data-line={lineIdx} className={`border-l-4 border-brand-500/50 bg-slate-900/40 px-4 py-2 my-2 rounded-r-lg text-sm italic text-slate-300 font-sans${flashCls}`}>
                {renderInlineElements(rawLine.substring(2), lineIdx + 1)}
                {anchorNode}
              </blockquote>
            );
          }

          // 4. Code block markers (very simple parser)
          if (trimmedLine.startsWith('```')) {
            return <hr key={lineIdx} data-line={lineIdx} className={`border-slate-800 my-2${flashCls}`} />; // Render separator for code borders
          }

          // 5. Empty lines
          if (trimmedLine === '') {
            return <div key={lineIdx} data-line={lineIdx} className={`h-2${flashCls}`} />;
          }

          // 6. Regular paragraphs
          return (
            <p key={lineIdx} data-line={lineIdx} className={`text-sm text-slate-300 leading-relaxed font-sans${flashCls}`}>
              {renderInlineElements(rawLine, lineIdx + 1)}
              {anchorNode}
            </p>
          );
        })}
      </div>
    );
  };

  // Renders inline text and extracts Bold, Code tags, and Wiki links
  const renderInlineElements = (lineText: string, lineNo?: number) => {
    const segments = segmentContent(lineText, noteTitles);
    // Matches belonging to this rendered line (for the active note content).
    const lineMatches = lineNo !== undefined ? matches.filter((m) => m.line === lineNo) : [];
    const activeMatch = isSearchOpen ? matches[activeMatchIndex] : undefined;

    // Wraps "@Topic" keyword tokens in topic pills — visually distinct from
    // wiki links, because they are groupings, not notes (and the linker never
    // treats them as mentions). The lookbehind mirrors the backend tag
    // boundary rule: `text@topic` is not a tag, `text @topic` is.
    const renderTopicTags = (text: string): React.ReactNode => {
      if (!text) return text;
      const parts = text.split(/(?<![A-Za-z0-9_])@([A-Za-z][\w-]*)/g);
      if (parts.length === 1) return text;
      return parts.map((part, pIdx) =>
        pIdx % 2 === 1 ? (
          <span key={`t${pIdx}`} className="topic-tag">
            @{part}
          </span>
        ) : (
          part
        )
      );
    };

    // Wraps search matches inside a plain-text run with highlight classes.
    const wrapSearchText = (text: string, segStart: number): React.ReactNode => {
      if (lineMatches.length === 0) return renderTopicTags(text);
      if (!text) return text;
      const pieces: React.ReactNode[] = [];
      let i = 0;
      const relMatches = lineMatches.filter((m) => m.ch >= segStart && m.ch < segStart + text.length);
      for (const m of relMatches) {
        const relStart = m.ch - segStart;
        // Match length is line-relative: m.to is a document-absolute offset,
        // while segStart/ch are offsets within the rendered line.
        const relEnd = Math.min(text.length, relStart + (m.to - m.from));
        if (relStart > i) pieces.push(renderTopicTags(text.slice(i, relStart)));
        const isActive = activeMatch && m.from === activeMatch.from;
        pieces.push(
          <span
            key={`m${m.from}`}
            className={isActive ? 'search-match search-match-active' : 'search-match'}
          >
            {text.slice(relStart, relEnd)}
          </span>
        );
        i = relEnd;
      }
      if (i < text.length) pieces.push(renderTopicTags(text.slice(i)));
      return pieces.length ? pieces : text;
    };

    let charOffset = 0;

    return segments.map((seg, idx) => {
      // Standard markdown link to an external URL: styled but not navigable
      // inside the vault (no note to open).
      if (seg.type === 'wiki-link' && seg.external) {
        charOffset += seg.content.length;
        return (
          <span key={idx} className="wiki-link-external" title={seg.target}>
            {seg.alias || seg.target}
          </span>
        );
      }

      if (seg.type === 'wiki-link' && seg.target) {
        charOffset += seg.content.length;
        return (
          <span
            key={idx}
            onClick={() => onWikiLinkClick(seg.target!, seg.blockId)}
            className={`wiki-link ${!seg.exists ? 'wiki-link-uncreated' : ''}`}
            title={
              seg.exists
                ? `Navigate to ${seg.target}${seg.blockId ? ` (${seg.blockId})` : ''}`
                : `Create note "${seg.target}"`
            }
          >
            {seg.alias || seg.target}
          </span>
        );
      }

      // Quick inline formats for bold (**) and code (`)
      let contentNode: React.ReactNode = seg.content;

      // Inline bold regex match
      const boldRegex = /\*\*(.*?)\*\*/g;
      if (boldRegex.test(seg.content)) {
        const parts = seg.content.split(/\*\*/);
        let runOffset = charOffset;
        contentNode = parts.map((part, pIdx) => {
          const node: React.ReactNode =
            pIdx % 2 === 1 ? (
              <strong key={`p${pIdx}`} className="font-bold text-slate-100">{part}</strong>
            ) : (
              wrapSearchText(part, runOffset)
            );
          // Advance past this part + the `**` markers (2 chars) between parts.
          runOffset += part.length + (pIdx < parts.length - 1 ? 2 : 0);
          return node;
        });
      } else if (lineMatches.length > 0) {
        contentNode = wrapSearchText(seg.content, charOffset);
      } else {
        contentNode = renderTopicTags(seg.content);
      }

      charOffset += seg.content.length;
      return <span key={idx}>{contentNode}</span>;
    });
  };

  const formattedDate = () => {
    if (!note.updatedAt) return '';
    const d = new Date(note.updatedAt);
    return d.toLocaleString(undefined, { 
      year: 'numeric', month: 'short', day: 'numeric', 
      hour: '2-digit', minute: '2-digit' 
    });
  };

  const openAiAction = async (type: 'LINK_SUGGEST' | 'FORMAT' | 'AI_SCAN') => {
    // Persist unsaved edits first so the AI preview is generated against the
    // saved file and never fails with a stale-content CONFLICT.
    await forceSaveRef.current();
    aiReturnFocusRef.current = toolsRef.current?.querySelector<HTMLElement>('button') ?? null;
    setAiMenuAction({ type, nonce: Date.now() });
    setAiToolsOpen(true);
  };

  editorMenuResolverRef.current = (target) => {
    const inCodeMirror = !!target?.closest?.('.cm-editor');
    const formField = target?.closest?.('input, textarea, select') as HTMLElement | null;
    if (formField && !inCodeMirror) return 'native';
    const view = viewRef.current;
    const insertAtCursor = (text: string, selectAnchor?: number, selectHead?: number) => {
      if (!view) return;
      const selection = view.state.selection.main;
      const from = selection.from;
      const to = selection.to;
      const anchor = from + (selectAnchor ?? text.length);
      const head = from + (selectHead ?? selectAnchor ?? text.length);
      view.dispatch({
        changes: { from, to, insert: text },
        selection: { anchor, head },
        userEvent: 'input',
      });
      view.focus();
    };
    const copy = (text: string) => { void copyText(text); };
    const selectionText = mode === 'edit'
      ? (view && view.state.selection.main.to > view.state.selection.main.from
          ? view.state.sliceDoc(view.state.selection.main.from, view.state.selection.main.to)
          : '')
      : (typeof window !== 'undefined' ? window.getSelection()?.toString() ?? '' : '');
    const hasSelection = selectionText.length > 0;
    const copyWikiLink = () => copy(`[[${note.title}]]`);
    if (mode === 'edit') {
      const items: ContextMenuEntry[] = [];
      if (hasSelection) {
        items.push(
          {
            kind: 'item',
            id: 'cut',
            label: 'Cut',
            icon: Scissors,
            shortcut: 'Ctrl+X',
            onSelect: () => {
              copy(selectionText);
              insertAtCursor('');
            },
          },
          {
            kind: 'item',
            id: 'copy',
            label: 'Copy',
            icon: Copy,
            shortcut: 'Ctrl+C',
            onSelect: () => copy(selectionText),
          },
        );
      }
      items.push(
        {
          kind: 'item',
          id: 'paste',
          label: 'Paste',
          icon: ClipboardPaste,
          shortcut: 'Ctrl+V',
          onSelect: () => {
            const failed = () => toast.error('Could not read the clipboard. Press Ctrl+V to paste.', { key: 'paste-failed' });
            if (!navigator.clipboard?.readText) return failed();
            void navigator.clipboard.readText().then((text) => {
              if (text) insertAtCursor(text);
            }).catch(failed);
          },
        },
        { kind: 'separator', id: 'sep-clip' },
        {
          kind: 'item',
          id: 'insert-wikilink',
          label: 'Insert [[Wikilink]]',
          icon: Link2,
          onSelect: () => {
            if (hasSelection) insertAtCursor(`[[${selectionText}]]`);
            else insertAtCursor('[[]]', 2, 2);
          },
        },
        {
          kind: 'item',
          id: 'insert-topic',
          label: 'Insert @topic',
          icon: Hash,
          onSelect: () => insertAtCursor('@'),
        },
        {
          kind: 'item',
          id: 'copy-block-link',
          label: 'Copy Block Link',
          icon: Anchor,
          onSelect: () => {
            const line = view ? view.state.doc.lineAt(view.state.selection.main.head).text : '';
            const anchor = line.match(/\s\^([\w-]+)\s*$/);
            copy(anchor ? `[[${note.title}#^${anchor[1]}]]` : `[[${note.title}]]`);
          },
        },
        { kind: 'separator', id: 'sep-format' },
        {
          kind: 'item',
          id: 'format-preview',
          label: 'Safe Format Preview',
          icon: Wand2,
          onSelect: openFormatPreview,
        },
        {
          kind: 'item',
          id: 'split-preview',
          label: 'Split Note Preview',
          icon: Scissors,
          onSelect: openSplitPreview,
        },
        {
          kind: 'item',
          id: 'ai-link-suggest',
          label: 'AI Link Suggest',
          icon: Sparkles,
          onSelect: () => { void openAiAction('LINK_SUGGEST'); },
        },
        {
          kind: 'item',
          id: 'ai-scan',
          label: 'AI Scan',
          icon: ScanSearch,
          onSelect: () => { void openAiAction('AI_SCAN'); },
        },
        { kind: 'separator', id: 'sep-view' },
        {
          kind: 'item',
          id: 'switch-read',
          label: 'Switch to Read View',
          icon: Eye,
          onSelect: () => changeMode('preview'),
        },
        {
          kind: 'item',
          id: 'version-history',
          label: 'Version History',
          icon: HistoryIcon,
          onSelect: openHistory,
        },
      );
      if (paneControls?.split) {
        items.push(
          { kind: 'separator', id: 'sep-close-pane' },
          {
            kind: 'item',
            id: 'close-note-pane',
            label: 'Close Note Pane',
            icon: X,
            onSelect: paneControls.close,
          },
        );
      }
      return { items, ariaLabel: 'Editor actions' };
    }

    const items: ContextMenuEntry[] = [];
    if (hasSelection) {
      items.push({
        kind: 'item',
        id: 'copy-selection',
        label: 'Copy Selection',
        icon: Copy,
        onSelect: () => copy(selectionText),
      });
    }
    items.push(
      {
        kind: 'item',
        id: 'copy-markdown',
        label: 'Copy Note Markdown',
        icon: FileText,
        onSelect: () => copy(content),
      },
      {
        kind: 'item',
        id: 'copy-wikilink',
        label: 'Copy [[Wikilink]]',
        icon: Link2,
        onSelect: copyWikiLink,
      },
      { kind: 'separator', id: 'sep-view' },
      {
        kind: 'item',
        id: 'switch-source',
        label: 'Switch to Source View',
        icon: Edit3,
        onSelect: () => changeMode('edit'),
      },
      {
        kind: 'item',
        id: 'format-preview',
        label: 'Safe Format Preview',
        icon: Wand2,
        onSelect: openFormatPreview,
      },
      {
        kind: 'item',
        id: 'split-preview',
        label: 'Split Note Preview',
        icon: Scissors,
        onSelect: openSplitPreview,
      },
      {
        kind: 'item',
        id: 'version-history',
        label: 'Version History',
        icon: HistoryIcon,
        onSelect: openHistory,
      },
    );
    if (paneControls?.split) {
      items.push(
        { kind: 'separator', id: 'sep-close-pane' },
        {
          kind: 'item',
          id: 'close-note-pane',
          label: 'Close Note Pane',
          icon: X,
          onSelect: paneControls.close,
        },
      );
    }
    return { items, ariaLabel: 'Editor actions' };
  };

  const editorTools: EditorToolAction[] = [
    {
      label: 'Format',
      icon: <Wand2 className="w-3.5 h-3.5" />,
      children: [
        {
          label: 'Format note',
          icon: <Wand2 className="w-3.5 h-3.5" />,
          onSelect: handleFormat,
        },
        {
          label: 'Undo format',
          icon: <RotateCcw className="w-3.5 h-3.5" />,
          onSelect: handleUndoFormat,
          disabled: formatSnapshot === null,
        },
      ],
    },
    {
      label: 'Split',
      icon: <Scissors className="w-3.5 h-3.5" />,
      separatorBefore: true,
      children: [
        {
          label: isSplitting ? 'Splitting…' : 'Split note',
          icon: <Scissors className="w-3.5 h-3.5" />,
          onSelect: () => void handleSplit(),
          disabled: !content.trim() || isSplitting,
        },
        {
          label: 'Undo split',
          icon: <RotateCcw className="w-3.5 h-3.5" />,
          onSelect: () => void handleUndoSplit(),
          disabled: splitSnapshot === null || isSplitting,
        },
      ],
    },
    {
      label: 'Insert',
      icon: <Anchor className="w-3.5 h-3.5" />,
      separatorBefore: true,
      children: [
        {
          label: 'Insert block',
          icon: <Anchor className="w-3.5 h-3.5" />,
          onSelect: insertBlockAnchor,
        },
        {
          label: 'Insert attachment',
          icon: <Paperclip className="w-3.5 h-3.5" />,
          onSelect: () => void insertAttachment(),
        },
      ],
    },
    {
      label: 'Find & export',
      icon: <Search className="w-3.5 h-3.5" />,
      separatorBefore: true,
      children: [
        {
          label: 'Find in note',
          icon: <Search className="w-3.5 h-3.5" />,
          onSelect: openFind,
        },
        {
          label: 'Open PDF',
          icon: <FileText className="w-3.5 h-3.5" />,
          onSelect: () => openPdf(),
        },
        {
          label: 'Original sources',
          icon: <Link2 className="w-3.5 h-3.5" />,
          title: 'Original document sources',
          onSelect: () => documentImports.note(note.path),
        },
      ],
    },
    {
      label: 'AI tools',
      icon: <Sparkles className="w-3.5 h-3.5" filled />,
      separatorBefore: true,
      children: [
        {
          label: 'AI link suggestions',
          icon: <Link2 className="w-3.5 h-3.5" />,
          onSelect: () => { void openAiAction('LINK_SUGGEST'); },
        },
        {
          label: 'AI formatting',
          icon: <Wand2 className="w-3.5 h-3.5" filled />,
          onSelect: () => { void openAiAction('FORMAT'); },
        },
        {
          label: 'AI scan',
          icon: <Sparkles className="w-3.5 h-3.5" filled />,
          onSelect: () => { void openAiAction('AI_SCAN'); },
        },
      ],
    },
    {
      label: 'Note',
      icon: <Info className="w-3.5 h-3.5" />,
      separatorBefore: true,
      children: [
        {
          label: 'Note metadata',
          icon: <Info className="w-3.5 h-3.5" />,
          title: 'Note metadata: View title, file path, modified time, line / word / character counts, links and keywords for this note.',
          onSelect: () => setShowNoteMeta(true),
        },
        {
          label: 'Time Machine',
          icon: <HistoryIcon className="w-3.5 h-3.5" />,
          title: 'Time Machine: Browse autosaved snapshots of this note and restore any older version.',
          onSelect: openHistory,
        },
      ],
    },
    {
      label: 'Links',
      icon: <Link2 className="w-3.5 h-3.5" />,
      separatorBefore: true,
      children: linkerToolActions({
        pendingCount: visibleSuggestions.total,
        isScanning,
        isReady: isLinkerReady,
        isPanelOpen: linkHubVisible,
        onScan: () => {
          if (note) refreshIncomingMentions(note.path);
          void runScan();
        },
        onToggleLinks: () => toggleLinkHub(!linkHubVisible),
      }),
    },
  ];

  const cmSelection = mode !== 'preview' ? viewRef.current?.state.selection.main : null;
  const aiSelectionStart = cmSelection && cmSelection.to > cmSelection.from ? cmSelection.from : null;
  const aiSelectionEnd = cmSelection && cmSelection.to > cmSelection.from ? cmSelection.to : null;

  editorBridgeRef.current = {
    switchMode: (nextMode) => changeMode(nextMode === 'read' ? 'preview' : 'edit'),
    getMode: () => (mode === 'preview' ? 'read' : 'source'),
    typeText: (text, options) => {
      const view = viewRef.current;
      if (!view) throw new Error('The note editor is not open.');
      if (options.clear) {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
      } else {
        const sel = view.state.selection.main;
        view.dispatch({
          changes: { from: sel.from, to: sel.to, insert: text },
          selection: { anchor: sel.from + text.length },
        });
      }
      if (options.submit) {
        const pos = view.state.selection.main.from;
        view.dispatch({ changes: { from: pos, to: pos, insert: '\n' } });
      }
      view.focus();
      return { value: view.state.doc.length };
    },
    getSelection: () => {
      const view = viewRef.current;
      if (!view) return null;
      const sel = view.state.selection.main;
      return { start: sel.from, end: sel.to };
    },
    openModal: (modal) => {
      if (modal === 'format') openFormatPreview();
      else openSplitPreview();
    },
    closeModal: (modal) => {
      if (modal === 'format') closeFormatPreview();
      else closeSplitPreview();
    },
    setLinkHubOpen: (open) => toggleLinkHub(open),
    isLinkHubOpen: () => linkHubVisibleRef.current,
    setHistoryOpen: (open) => {
      if (open) {
        if (!showHistoryRef.current) {
          setShowHistory(true);
          void loadHistory();
        }
      } else {
        setShowHistory(false);
      }
    },
    isHistoryOpen: () => showHistoryRef.current,
    getState: () => ({
      editorMode: mode === 'preview' ? 'read' : 'source',
      panels: {
        linkhub: linkHubVisibleRef.current,
        versionHistory: showHistoryRef.current,
      },
      openModals: [
        formatDialog ? 'format' : null,
        splitDialog ? 'split' : null,
      ].filter((value): value is string => !!value),
    }),
  };

  return (
    <div
      data-region="editor"
      className="editor-container relative flex-1 bg-slate-900/10 flex flex-col h-full"
    >
      
      <EditorToolbar
        mode={mode}
        change={changeMode}
        saved={isSaved}
        status={editorStatus}
        title={note.title}
        tools={editorTools}
        canUndo={canUndo}
        canRedo={canRedo}
        undo={handleUndo}
        redo={handleRedo}
        split={paneControls?.split}
        stacked={paneControls?.stacked}
        onToggleArrangement={paneControls?.toggleArrangement}
        onClose={paneControls?.close}
        toolsRef={toolsRef}
      />
      {loadError && (
        <div
          className="editor-load-error mx-3 mt-2 flex items-center justify-between gap-3 rounded-md border border-[var(--color-border)] bg-[var(--color-bg-tertiary)] px-3 py-1.5 text-xs text-[var(--color-text-primary)]"
          role="alert"
          data-note-load-error=""
        >
          <span className="min-w-0 truncate" title={loadError}>
            Couldn’t load this note: {loadError}
          </span>
          <button
            type="button"
            className="editor-btn shrink-0"
            onClick={() => onRetryLoad?.()}
          >
            Retry
          </button>
        </div>
      )}
      <AIEnhancements
        key={`ai-tools:${note.path}`}
        path={note.path}
        content={content}
        open={aiToolsOpen}
        onOpenChange={setAiToolsOpen}
        returnFocus={aiReturnFocusRef.current}
        initialAction={aiMenuAction}
        selectionStart={aiSelectionStart}
        selectionEnd={aiSelectionEnd}
        onChanged={async () => {
          const refreshed = await reloadFromDisk(note.path);
          onVaultChanged?.();
          await runScanRef.current(refreshed, true);
        }}
      />
      <NoteProperties key={`note-properties:${note.path}`} content={content} change={changeProperty} source={() => changeMode('edit')} />
      {/* Editor Body */}
      <div className="editor-body flex-1 overflow-hidden flex flex-col" onDragOver={e => { if (e.dataTransfer.types.includes('Files')) e.preventDefault(); }} onDrop={e => { if (e.dataTransfer.files.length) { e.preventDefault(); void insertAttachment(e.dataTransfer.files[0]); } }} onPaste={e => { const file = e.clipboardData.files[0]; if (file) { e.preventDefault(); void insertAttachment(file); } }}>
        {/* Find-in-note overlay: anchored to the body below the toolbar so a
            wrapped narrow toolbar can never cover its controls. */}
        {isSearchOpen && (
          <div className="editor-find" role="search" aria-label="Find in note">
            <Search className="w-3.5 h-3.5 text-brand-400 shrink-0" />
            <input
              ref={searchInputRef}
              value={searchInput}
              onChange={(e) => setSearchInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  // Flush the debounce so navigation applies to the text just
                  // typed instead of the previous (possibly empty) query.
                  setSearchQuery(searchInput);
                  if (e.shiftKey) goToMatch(-1);
                  else goToMatch(1);
                }
                if (e.key === 'Escape') closeSearch();
              }}
              placeholder="Find in note…"
              aria-label="Find in note"
            />
            <button
              onClick={() => setSearchCaseSensitive((v) => !v)}
              title="Match case"
              aria-label="Match case"
              aria-pressed={searchCaseSensitive}
            >
              Aa
            </button>          <span className="editor-find-count text-xs whitespace-nowrap text-center min-w-12 tabular-nums" title={searchTruncated ? 'Showing the first 20,000 matches.' : undefined}>

              {searchQuery
                ? `${matches.length ? activeMatchIndex + 1 : 0}/${searchTruncated ? '20,000+' : matches.length}`
                : ''}
            </span>
            <button
              onClick={() => goToMatch(-1)}
              title="Previous match (Shift+Enter)"
              className="p-0.5 text-slate-400 hover:text-brand-400 transition-colors"
            >
              <ChevronUp className="w-3.5 h-3.5" />
            </button>
            <button
              onClick={() => goToMatch(1)}
              title="Next match (Enter)"
              className="p-0.5 text-slate-400 hover:text-brand-400 transition-colors"
            >
              <ChevronDown className="w-3.5 h-3.5" />
            </button>
            <button
              onClick={closeSearch}
              title="Close (Esc)"
              className="p-0.5 text-slate-500 hover:text-red-400 transition-colors"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        )}
        {/* CodeMirror editor: always mounted so scroll/highlight state survives
            mode switches; hidden (display:none) while in preview. */}
        <div
            ref={cmContainerRef}

          className={`flex-1 w-full overflow-hidden ${mode !== 'preview' ? '' : 'hidden'}`}
        />
        {mode === 'preview' && (
          <div
            ref={previewRef}
            className="markdown-body flex-1 overflow-y-auto px-8 py-6 max-w-4xl mx-auto w-full select-text"
          >
            {content.length === 0 ? (
              <div className="text-slate-600 italic text-xs">Empty note. Switch to Source to edit.</div>
            ) : (
              (() => {
                const totalLines = lineCount;
                const totalHeight = totalLines * previewLineHeight;
                // Windowed band rendering only pays off on genuinely huge
                // notes (multi-MB / 10k+ lines). On ordinary notes the
                // 28px/line estimate drifts badly from real rendered heights
                // (headings, lists and code blocks render far taller), so as
                // the band scrolls, real content gets replaced by shorter
                // estimates, the scroll area shrinks, and scrollTop is
                // clamped back up — the note can't reach its real bottom and
                // the viewport snaps upward. Rendering notes up to the
                // full-render line threshold fully keeps real heights
                // end-to-end: exact scrollbar, bottom always reachable.
                const windowed =
                  previewViewportHeight > 0 &&
                  !fullRender &&
                  totalLines > settings.editor.fullRenderLineThreshold;
                let start: number;
                let end: number;
                if (windowed) {
                  if (windowAnchorLine != null) {
                    // Anchored band: keep the jump target's element mounted
                    // right after the full-render band closes, regardless of
                    // scrollTop's real-px coordinate (which would otherwise
                    // virtualize the subject out of the DOM).
                    start = Math.max(0, windowAnchorLine - PREVIEW_BUFFER);
                    end = Math.min(totalLines, windowAnchorLine + PREVIEW_BUFFER + 1);
                  } else {
                    start = Math.max(0, Math.floor(previewScrollTop / previewLineHeight) - PREVIEW_BUFFER);
                    end = Math.min(totalLines, Math.ceil((previewScrollTop + previewViewportHeight) / previewLineHeight) + PREVIEW_BUFFER);
                  }
                } else if (
                  totalLines > settings.editor.fullRenderLineThreshold &&
                  fullRenderAnchor != null
                ) {
                  // Huge note during a jump: render a band around the target
                  // line instead of all ~100k lines. The target element is
                  // guaranteed inside the band.
                  const anchor = fullRenderAnchor - 1;
                  start = Math.max(0, anchor - FULL_RENDER_BAND);
                  end = Math.min(totalLines, anchor + FULL_RENDER_BAND + 1);
                } else {
                  start = 0;
                  end = totalLines;
                }
                if (!windowed) {
                  // Full render: no estimated-height wrapper — real content
                  // heights give an exact scrollbar and a reachable bottom.
                  return isLargeNote ? renderMarkdown(getPreviewLineRange(start, end), start) : <MarkdownView content={content} context={linkContextRef.current} search={searchQuery} highlightLine={previewHighlight?.line} />;
                }
                return (
                  <div
                    style={{
                      paddingTop: start * previewLineHeight,
                      paddingBottom: (totalLines - end) * previewLineHeight,
                      height: totalHeight,
                      boxSizing: 'border-box',
                    }}
                  >
                    {renderMarkdown(getPreviewLineRange(start, end), start)}
                  </div>
                );
              })()
            )}
          </div>
        )}
      </div>

      {/* Unified Links section: keyword mentions, backlinks, semantic matches */}
      {linkHubVisible ? (
        <div
          className="border-t border-slate-900/80 bg-slate-950/30 shrink-0 flex flex-col"
          style={{ height: linkHubHeight }}
        >
          <ResizeHandle
            direction="vertical"
            onResize={resizeLinkHub}
            className="self-stretch"
          />
          <div className="flex-1 min-h-0 overflow-hidden">
            <LinkHub
            activeContent={content}
              mentions={pendingMentions}
              backlinks={incomingBacklinks}
              related={relatedMatches}
              blocks={blockMatches}
              outbound={outboundLinks}
              keywords={localKeywords}
              onAddKeyword={addLocalKeyword}
              onDeleteKeyword={deleteLocalKeyword}
              notePath={note.path}
              vaultPath={vaultPath}
              allNotes={allNotes}
              incomingMentions={incomingMentions}
              incomingMentionsTruncated={incomingMentionsTruncated}
              isLoading={isScanning || semanticLoading}
              error={linkError}
              indexBuilding={indexBuilding}
              deniedEntries={deniedEntries}
              deniedLoaded={deniedLoaded}
              onWikiLinkClick={onWikiLinkClick}
              onApproveMention={approveMention}
              onApproveSemantic={approveSemantic}
              onApproveBlock={approveBlock}
              onUnlinkLink={unlinkOutbound}
              onDeny={denyLink}
              onRestore={restoreDenied}
              onRefresh={() => {
                refreshIncomingMentions(note.path);
                void runScan(undefined, true);
              }}
              onCollapse={() => toggleLinkHub(false)}
            />
          </div>
        </div>
      ) : (
        <button
          onClick={() => toggleLinkHub(true)}
          className="shrink-0 w-full flex items-center justify-center gap-2 py-1.5 border-t border-slate-900/80 bg-slate-950/30 text-xs font-semibold text-slate-500 hover:text-brand-400 transition-colors"
          title="Show links panel"
        >
          <Link2 className="w-3.5 h-3.5" />
          Show Links
          <ChevronUp className="w-3 h-3" />
        </button>
      )}

      {/* Note Metadata Modal */}
      {showNoteMeta && (
        <div
          className="absolute inset-0 z-30 flex items-center justify-center bg-black/60 backdrop-blur-sm"
          onClick={() => setShowNoteMeta(false)}
        >
          <div
            className="w-[440px] max-w-[92vw] bg-slate-950 border border-slate-800 rounded-xl shadow-2xl overflow-hidden select-none"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between px-4 py-3 border-b border-slate-800/80">
              <div className="flex items-center gap-2 min-w-0">
                <div className="p-1 bg-brand-500/10 border border-brand-500/20 rounded-md text-brand-400 shrink-0">
                  <Info className="w-4 h-4" />
                </div>
                <h3 className="ui-heading text-sm font-semibold text-slate-100 truncate">Note Metadata</h3>
              </div>
              <button
                onClick={() => setShowNoteMeta(false)}
                className="p-1 text-slate-500 hover:text-red-400 hover:bg-slate-800 rounded-md transition-colors"
                title="Close (Esc)"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="px-4 py-3 space-y-2.5 text-xs max-h-[60vh] overflow-y-auto">
              {(() => {
                const bodyMeta = getNoteExtractionMetadata(content);
                const extractionMethod = sidecarMeta?.extractionMethod ?? bodyMeta.extractionMethod;
                const source = sidecarMeta?.source ?? bodyMeta.source;
                const rows = [
                  { label: 'Title', value: note.title },
                  { label: 'File name', value: note.name },
                  { label: 'Relative path', value: note.relativePath || note.path },
                  { label: 'Modified', value: formattedDate() },
                ];
                if (extractionMethod) rows.push({ label: 'Extraction method', value: extractionMethod });
                else rows.push({ label: 'Extraction method', value: '—' });
                if (source) rows.push({ label: 'Source', value: source });
                else rows.push({ label: 'Source', value: '—' });
                rows.push(
                  { label: 'Lines', value: lineCount.toLocaleString() },
                  {
                    label: 'Words',
                    value: (content ? content.trim().split(/\s+/).filter(Boolean).length : 0).toLocaleString(),
                  },
                  { label: 'Characters', value: content.length.toLocaleString() },
                  { label: 'Outbound links', value: outboundLinks.length.toLocaleString() },
                  { label: 'Backlinks', value: incomingBacklinks.length.toLocaleString() },
                  { label: 'Keywords', value: localKeywords.length.toLocaleString() }
                );
                return rows;
              })().map((row) => (
                <div key={row.label} className="flex items-start justify-between gap-4">
                  <span className="text-xs font-bold uppercase tracking-wider text-slate-500 shrink-0 pt-0.5">
                    {row.label}
                  </span>
                  <span className="text-slate-200 text-right break-all min-w-0">
                    {row.label === 'Source' &&
                    (row.value.startsWith('http://') || row.value.startsWith('https://')) ? (
                      <a
                        href={row.value}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="text-brand-400 hover:underline"
                      >
                        {row.value}
                      </a>
                    ) : (
                      row.value
                    )}
                  </span>
                </div>
              ))}

              {/* Full path with copy button */}
              <div className="flex items-center gap-2 pt-1.5 border-t border-slate-800/60">
                <span className="text-xs font-bold uppercase tracking-wider text-slate-500 shrink-0">
                  Full path
                </span>
                <span className="text-slate-200 text-right break-all font-mono text-xs leading-relaxed min-w-0 flex-1">
                  {note.path}
                </span>
                <button
                  onClick={() => {
                    navigator.clipboard
                      .writeText(note.path)
                      .then(() => {
                        setCopiedPath(true);
                        setTimeout(() => setCopiedPath(false), 1500);
                      })
                      .catch(() => toast.error('Could not copy the path.', { key: 'copy-path-failed' }));
                  }}
                  title="Copy full path"
                  className="p-1 rounded-md text-slate-500 hover:text-brand-400 hover:bg-slate-800 transition-colors shrink-0"
                >
                  {copiedPath ? <Check className="w-3.5 h-3.5 text-emerald-400" filled /> : <Copy className="w-3.5 h-3.5" />}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Time Machine: version history modal */}
      {showHistory && (
        <VersionHistoryRuler
          noteTitle={note.title}
          versions={historyVersions}
          key={note.path}
          loading={historyLoading}
          error={historyError}
          restoreError={restoreError}
          restoring={restoringVersion}
          tooLarge={!fitsHistory(contentRef.current)}
          currentText={contentRef.current}
          loadVersion={(versionId, current) => tauriAPI.getNoteVersion(note.path, versionId, current)}
          onRestore={(versionId) => restoreVersion(versionId)}
          onClose={() => setShowHistory(false)}
        />
      )}

      {/* Safe formatting preview: apply only after explicit confirmation. */}
      {formatDialog && (
        <FormatPreviewDialog
          loading={formatDialog.loading}
          preview={formatDialog.preview}
          outlineBefore={formatDialog.outlineBefore}
          usedFallback={formatDialog.usedFallback}
          generateHeadings={formatDialog.generateHeadings}
          error={formatDialog.error}
          staleError={formatDialog.staleError}
          applying={formatDialog.applying}
          returnFocus={dialogReturnFocusRef.current}
          onGenerateHeadingsChange={changeFormatGenerateHeadings}
          onRetry={retryFormatPreview}
          onApply={applyFormatPreview}
          onClose={closeFormatPreview}
        />
      )}

      {/* Split preview: inspect options, plan sections, then apply exactly. */}
      {splitDialog && (
        <SplitPreviewDialog
          loading={splitDialog.loading}
          loadError={splitDialog.loadError}
          inspection={splitDialog.inspection}
          modelStatus={splitDialog.modelStatus}
          modelStatusError={splitDialog.modelStatusError}
          fallbackPlan={splitDialog.fallbackPlan}
          mode={splitDialog.mode}
          headingLevel={splitDialog.headingLevel}
          plan={splitDialog.plan}
          planning={splitDialog.planning}
          planError={splitDialog.planError}
          applyError={splitDialog.applyError}
          staleError={splitDialog.staleError}
          applying={splitDialog.applying}
          returnFocus={dialogReturnFocusRef.current}
          onModeChange={changeSplitMode}
          onHeadingLevelChange={changeHeadingLevel}
          onPlan={planSplitPreview}
          onUseFallback={useSplitFallback}
          onApply={() => { void applySplitPreview(); }}
          onRetryLoad={retrySplitLoad}
          onClose={closeSplitPreview}
        />
      )}

    </div>
  );
};

/** The smallest single replacement that turns `from` into `to`. */
const changedRange = (from: string, to: string) => {
  const limit = Math.min(from.length, to.length);
  let start = 0;
  while (start < limit && from.charCodeAt(start) === to.charCodeAt(start)) start += 1;
  let end = 0;
  while (end < limit - start && from.charCodeAt(from.length - 1 - end) === to.charCodeAt(to.length - 1 - end)) end += 1;
  return { from: start, to: from.length - end, insert: to.slice(start, to.length - end) };
};
