import { JobsButton } from './RuntimeActivity';
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  Folder, FolderOpen, FolderPlus, FolderMinus, Plus, Search, FileText, Trash2, Edit3,
  RefreshCw, Settings, ChevronRight, Play, PanelLeftClose,
  TerminalSquare, Pencil, MoreHorizontal, Network, Columns2, BookOpen, Copy, Link2, FilePlus,
  Globe, Telescope, X,
} from './icons';
import { parseTagSearch } from '../utils/tagSearch';
import { copyText } from '../utils/clipboard';
import { appController } from '../services/appController';
import { NoteFile, tauriAPI, type EmbeddingProgress, type IndexMaintenanceProgress, type NotebookSourceTreeInvalidation, type NotebookWebSource, type NotebookWebSourcePreview, type StudyFolderSourceIdsResponse } from '../types';
import { useIngestion } from '../services/ingestionStore';
import { knowledge, type SearchHit, type SearchPage } from '../services/knowledge';
import type { Collection } from '../services/study';
import { getAppIcon } from '../services/appIcon';
import { VaultBranchedTree } from './VaultBranchedTree';
import { RowsInWindow, useRowWindow, useRowWindowEffect, type RowRange } from './rowWindow';
import { SourceChooserCheckbox } from './SourceChooserCheckbox';
import { traceRuntime } from '../services/traceRuntime';
import { normalizeNoteSourceId, normalizeSourceId, normalizeSourcePath } from '../utils/sourcePaths';
import { PrismButton, PrismInput, PrismSpinner, useGlisseTheme } from './glisse';
import { openContextMenu, useContextMenu, type ContextMenuEntry } from '../services/contextMenuBus';
import {
  buildVaultFolderTree,
  folderHasChildren,
  folderItemCount,
  folderItemLabel,
  formatItemCount,
  normalizeVaultRelativePath,
  parentRelativePathOf,
  type VaultFolderNode,
  type VaultTreeFolderEntry,
} from '../utils/vaultTree';

interface SidebarProps {
  notes: NoteFile[];
  /** Every folder under the vault (POSIX-style relative paths), including
   *  empty ones — used to render folders that hold no notes yet. */
  folders: string[];
  reveal?:{path:string;ts:number}|null;
  onSelectFolder?:(path:string)=>void;
  activeNote: NoteFile | null;
  onSelectNote: (note: NoteFile, blockId?: string | null) => void;
  /** Double-click a note to open it in the full editor panel. */
  onOpenNote: (note: NoteFile) => void;
  /** Open a note beside the graph in split view. */
  onOpenNoteInSplit?: (note: NoteFile) => void;
  /** Every notebook in the vault, listed in the right-click Add to Notebook submenu. */
  notebooks?: Collection[];
  /** True when the note already belongs to the notebook's sources. */
  isNoteInNotebook?: (noteRef: string, notebookId: string) => boolean;
  /** Toggle a note's membership in any notebook from its context menu. */
  onToggleNoteInNotebook?: (noteRef: string, notebookId: string) => void;
  /** Create a new notebook seeded with the right-clicked note. */
  onCreateNotebookWithNote?: (noteRef: string) => void;
  /** Duplicate a note in the same folder. */
  onDuplicateNote?: (note: NoteFile) => void;
  /** Open the move-to-folder dialog for a note. */
  onMoveNoteDialog?: (note: NoteFile) => void;
  /** Free-form status line beside the logo; {date}/{time} tokens supported. */
  statusText?: string;
  /** Custom app icon id from the rainbow logo registry (empty = default). */
  appIcon?: string;
  /** Current theme mode — used to swap white logos to grey in light mode. */
  themeMode?: 'dark' | 'light';
  /** Liquid Gloss gets the branched vault tree; Industrial keeps the classic list. */
  themeStyle?: 'industrial' | 'gloss';
  onNewNote: (folder?: string) => void;
  onNewFolder: (parent?: string) => void;
  /** Delete a folder (and everything inside it). Receives the folder's
   *  POSIX-style relative path (e.g. `Projects/Book`). */
  onDeleteFolder: (folderPath: string) => void;
  onRenameFolder?: (folderPath: string) => void;
  onDeleteNote: (note: NoteFile) => void;
  onRenameNote: (note: NoteFile) => void;
  onMoveNote: (note: NoteFile, direction: 'up' | 'down') => void;
  /** Move a note into a target folder; empty target means the vault root. */
  onMoveNoteToFolder: (note: NoteFile, targetFolder: string) => void;
  /** Move a folder into a target folder; empty target means the vault root. */
  onMoveFolderToFolder: (folderPath: string, targetFolder: string) => void;
  vaultPath: string;
  /** Streaming index state; replaces the empty-vault message while indexing. */
  indexing?: {
    active: boolean;
    phase: string;
    processed: number;
    total: number;
    error: string | null;
  } | null;
  onSelectVault: () => void;
  onRefresh: () => void;
  onRunIngest: () => void;
  isIngesting: boolean;
  onOpenSettings: () => void;
  onCollapse: () => void;
  /** External request to populate the search box (e.g. graph "Search notes"). */
  searchRequest?: { query: string; ts: number } | null;
  /** Opens the graph with the Topics layer focused on a tag. */
  onShowTagInGraph?: (tag: string) => void;
  /** Opens graph view spotlighting the matching notes for a plain-text search. */
  onShowSearchInGraph?: (query: string) => void;
  /** Opens Research from the top toolbar (Quick / Deep). */
  onResearch?: (depth: 'discover' | 'deep') => void;
  /** Notebook source chooser: checkboxes beside every note/folder. */
  sourceChooserMode?: boolean;
  notebookTitle?: string;
  notebookSourceCount?: number;
  selectedSourceIds?: ReadonlySet<string>;
  sourceIdByPath?: ReadonlyMap<string, string>;
  selectedSourcePaths?: ReadonlySet<string>;
  onToggleNoteSource?: (notePathOrId: string, checked: boolean) => void;
  /** Web sources attached to the active notebook (Discover / Deep Research). */
  webSources?: NotebookWebSource[];
  onPreviewNotebookSource?: (
    sourceId: string,
  ) => Promise<NotebookWebSourcePreview | null> | NotebookWebSourcePreview | null;
  onRemoveNotebookSource?: (sourceId: string) => void;
  /** Notes cited outside the notebook selection; highlighted until checked. */
  highlightedSourcePaths?: ReadonlySet<string>;
  /** Authoritative folder summary from `get_vault_tree_snapshot` (paged 1M mode). */
  folderEntries?: readonly VaultTreeFolderEntry[] | null;
  /** Next note page offset per folder (`null` = final page). */
  folderNextOffsets?: ReadonlyMap<string, number | null> | null;
  /** Folders currently fetching a lazy note page. */
  folderLoading?: ReadonlySet<string> | null;
  /** Called when a folder expands; the app lazily fetches its direct notes. */
  onExpandFolder?: (relativePath: string) => void;
  /** Called when the "Load more…" sentinel (or bottom auto-scroll) needs the next page. */
  onLoadMoreNotes?: (relativePath: string, offset: number) => void;
  /** Increment to expand the sidebar and focus the Notebook Sources bar. */
  sourcesReveal?: number | null;
  /** Resolve stable source ids for the visible note rows via sourceIdsForPaths. */
  onRequestSourceIdsForPaths?: (paths: string[]) => void | Promise<boolean>;
  /** Resolve all note source ids below a folder via recursive folderSourceIds. */
  resolveFolderSourceIds?: (folder: string) => Promise<StudyFolderSourceIdsResponse | null>;
  /** Add/remove every note in a folder via folderSourceIds (limit-aware). */
  onToggleFolderSource?: (folder: string, checked: boolean) => void;
  notebookId?: string | null;
  embeddingProgress?: EmbeddingProgress | null;
  indexMaintenanceProgress?: IndexMaintenanceProgress | null;
  onVisibleFoldersChange?: (folders: string[]) => void;
  sourceInvalidation?: NotebookSourceTreeInvalidation | null;
}

type FolderNode = VaultFolderNode;

const EXPANDED_KEY = 'prism_expanded_folders';

/** Virtualized sidebar window constants (applies only above 250 visible rows). */
const SIDEBAR_VIRTUAL_THRESHOLD = 250;
const SIDEBAR_ROW_HEIGHT = 36;
/** Row height of VaultBranchedTree's virtual window (Liquid Gloss). */
const SIDEBAR_GLOSS_ROW_HEIGHT = 34;
const SIDEBAR_OVERSCAN = 20;

type SidebarFlatRow =
  | { kind: 'note'; key: string; note: NoteFile; depth: number }
  | { kind: 'folder'; key: string; folder: FolderNode; depth: number }
  | { kind: 'load-more'; key: string; folder: FolderNode; depth: number };

/** Flattens the expanded folder tree into the exact row order the tree renders. */
function flattenSidebarRows(
  rootNotes: NoteFile[],
  folders: FolderNode[],
  collapsed: ReadonlySet<string>,
  folderNextOffsets?: ReadonlyMap<string, number | null>,
): SidebarFlatRow[] {
  const rows: SidebarFlatRow[] = [];
  for (const note of rootNotes) {
    rows.push({ kind: 'note', key: `note:${note.path}`, note, depth: 0 });
  }
  const walk = (folder: FolderNode, depth: number) => {
    rows.push({ kind: 'folder', key: `folder:${folder.relativePath}`, folder, depth });
    if (collapsed.has(folder.relativePath)) return;
    for (const note of folder.notes) {
      rows.push({ kind: 'note', key: `note:${note.path}`, note, depth: depth + 1 });
    }
    for (const child of folder.children) {
      walk(child, depth + 1);
    }
    if (folderNextOffsets?.get(folder.relativePath) != null) {
      rows.push({
        kind: 'load-more',
        key: `load-more:${folder.relativePath}`,
        folder,
        depth: depth + 1,
      });
    }
  };
  for (const folder of folders) walk(folder, 0);
  return rows;
}

// Isolated 1-second clock: owns its own state so ticking never re-renders the
// whole sidebar tree, and it pauses completely while the window is hidden.
const SidebarClock = React.memo(function SidebarClock({ statusText }: { statusText: string }) {
  const usesTime = statusText.includes('{time}');
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    if (!usesTime) return;
    let interval: number | null = null;
    const stop = () => {
      if (interval !== null) {
        window.clearInterval(interval);
        interval = null;
      }
    };
    const start = () => {
      if (interval !== null || document.hidden) return;
      setNow(new Date());
      interval = window.setInterval(() => {
        if (!document.hidden) setNow(new Date());
      }, 1000);
    };
    const onVisibility = () => {
      if (document.hidden) stop();
      else start();
    };
    start();
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      stop();
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [usesTime]);
  const line = useMemo(() => {
    if (!statusText.trim()) return null;
    return statusText
      .replace('{date}', now.toLocaleDateString())
      .replace('{time}', now.toLocaleTimeString());
  }, [statusText, now]);
  if (!line) return null;
  return (
    <p className="sidebar-status-copy text-xs text-[var(--nb-secondary)] leading-tight line-clamp-2">
      {line}
    </p>
  );
});

export const Sidebar: React.FC<SidebarProps> = ({
  notes,
  folders: foldersProp, reveal, onSelectFolder,
  activeNote,
  onSelectNote,
  onOpenNote,
  onOpenNoteInSplit,
  notebooks = [],
  isNoteInNotebook,
  onToggleNoteInNotebook,
  onCreateNotebookWithNote,
  onDuplicateNote,
  onMoveNoteDialog,
  statusText = '',
  appIcon = '',
  themeMode = 'dark',
  themeStyle = 'industrial',
  onNewNote,
  onNewFolder,
  onDeleteFolder,
  onRenameFolder,
  onDeleteNote,
  onRenameNote,
  onMoveNote,
  onMoveNoteToFolder,
  onMoveFolderToFolder,
  vaultPath,
  indexing = null,
  onSelectVault,
  onRefresh,
  onRunIngest,
  isIngesting,
  onOpenSettings,
  onCollapse,
  searchRequest = null,
  onShowTagInGraph,
  onShowSearchInGraph,
  onResearch,
  sourceChooserMode = false,
  notebookTitle = '',
  notebookSourceCount = 0,
  selectedSourceIds,
  sourceIdByPath,
  selectedSourcePaths,
  onToggleNoteSource,
  webSources = [],
  onPreviewNotebookSource,
  onRemoveNotebookSource,
  highlightedSourcePaths,
  folderEntries = null,
  folderNextOffsets = null,
  folderLoading = null,
  onExpandFolder,
  onLoadMoreNotes,
  sourcesReveal = null,
  onRequestSourceIdsForPaths,
  resolveFolderSourceIds,
  onToggleFolderSource,
  notebookId = null,
  embeddingProgress = null,
  indexMaintenanceProgress = null,
  onVisibleFoldersChange,
  sourceInvalidation = null,
}) => {
  const gloss = useGlisseTheme().active;
  const [search, setSearch] = useState('');
  const parsedSearch = useMemo(() => parseTagSearch(search), [search]);
  const hasSearch = parsedSearch.text.length > 0 || !!parsedSearch.tag;
  const activeTag = parsedSearch.tag;
  const searchKey = `${parsedSearch.text}\u0000${parsedSearch.tag ?? ''}`;
  useEffect(() => {
    if (!searchRequest?.ts) return;
    setSearch(searchRequest.query);
  }, [searchRequest?.ts]);
  useEffect(() => {
    appController.updateState({ search });
  }, [search]);
  useEffect(() => () => { appController.updateState({ search: '' }); }, []);
  const { isMinimized, setMinimized, isHidden, setHidden, progress } = useIngestion();

  // Collapsed folder set (relative paths), persisted so the tree reopens the
  // way it was left. Default: all folders expanded.
  const [collapsed, setCollapsed] = useState<Set<string>>(() => {
    try {
      return new Set(JSON.parse(localStorage.getItem(EXPANDED_KEY) || '[]'));
    } catch {
      return new Set();
    }
  });
  useEffect(()=>{if(!reveal)return;setCollapsed(previous=>new Set([...previous].filter(path=>path!==reveal.path&&!reveal.path.startsWith(path+'/'))));requestAnimationFrame(()=>{document.querySelectorAll<HTMLElement>('[data-folder-path]').forEach(el=>{if(el.dataset.folderPath===reveal.path){el.scrollIntoView({block:'nearest'});el.focus();}});});},[reveal?.ts]);
  const toggleFolder = (relativePath: string) => {
    const willExpand = collapsed.has(relativePath);
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(relativePath)) next.delete(relativePath);
      else next.add(relativePath);
      try {
        localStorage.setItem(EXPANDED_KEY, JSON.stringify(Array.from(next)));
      } catch {
        // Storage unavailable — collapse state just won't persist this time.
      }
      return next;
    });
    if (willExpand) onExpandFolder?.(relativePath);
  };

  // Create-menu (the + button) dropdown state + outside-click/Escape close.
  // The popup portals to document.body with viewport clamping so the sidebar
  // clip/overflow never trims it.
  const [createMenuOpen, setCreateMenuOpen] = useState(false);
  const createMenuRef = useRef<HTMLDivElement | null>(null);
  const createMenuBodyRef = useRef<HTMLDivElement | null>(null);
  const [createMenuPos, setCreateMenuPos] = useState({ left: 0, top: 0 });
  useLayoutEffect(() => {
    if (!createMenuOpen) return;
    const rect = createMenuRef.current?.getBoundingClientRect();
    if (!rect) return;
    const width = createMenuBodyRef.current?.offsetWidth ?? 184;
    const height = createMenuBodyRef.current?.offsetHeight ?? 0;
    const margin = 8;
    const left = Math.max(margin, Math.min(rect.right - width, window.innerWidth - width - margin));
    let top = rect.bottom + 4;
    if (top + height > window.innerHeight - margin) top = Math.max(margin, rect.top - height - 4);
    setCreateMenuPos({ left, top });
  }, [createMenuOpen]);
  useEffect(() => {
    if (!createMenuOpen) return;
    const close = (e: MouseEvent) => {
      const target = e.target as Node;
      if (!createMenuRef.current?.contains(target) && !createMenuBodyRef.current?.contains(target)) {
        setCreateMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setCreateMenuOpen(false);
    };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [createMenuOpen]);

  // Research action menu (top toolbar): Discover Sources / Deep Research.
  const [researchMenuOpen, setResearchMenuOpen] = useState(false);
  const researchMenuRef = useRef<HTMLDivElement | null>(null);
  const researchMenuBodyRef = useRef<HTMLDivElement | null>(null);
  const [researchMenuPos, setResearchMenuPos] = useState({ left: 0, top: 0 });
  useLayoutEffect(() => {
    if (!researchMenuOpen) return;
    const rect = researchMenuRef.current?.getBoundingClientRect();
    if (!rect) return;
    const width = researchMenuBodyRef.current?.offsetWidth ?? 184;
    const height = researchMenuBodyRef.current?.offsetHeight ?? 0;
    const margin = 8;
    const left = Math.max(margin, Math.min(rect.right - width, window.innerWidth - width - margin));
    let top = rect.bottom + 4;
    if (top + height > window.innerHeight - margin) top = Math.max(margin, rect.top - height - 4);
    setResearchMenuPos({ left, top });
  }, [researchMenuOpen]);
  useEffect(() => {
    if (!researchMenuOpen) return;
    const close = (e: MouseEvent) => {
      const target = e.target as Node;
      if (!researchMenuRef.current?.contains(target) && !researchMenuBodyRef.current?.contains(target)) {
        setResearchMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setResearchMenuOpen(false);
    };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [researchMenuOpen]);

  // Notebook Sources bar focus request (e.g. SharedChat "N sources" chip).
  useEffect(() => {
    if (!sourcesReveal) return;
    const timer = window.setTimeout(() => {
      const target = document.querySelector<HTMLElement>('[data-region="sidebar"] [data-notebook-sources]');
      target?.scrollIntoView({ block: 'nearest' });
      target?.focus({ preventScroll: true });
    }, 60);
    return () => window.clearTimeout(timer);
  }, [sourcesReveal]);

  // Toggle the log panel: hidden → open expanded; minimized (badge) → expand;
  // fully expanded → vanish.
  const toggleLogs = () => {
    if (isHidden) {
      setHidden(false);
      setMinimized(false);
    } else if (isMinimized) {
      setMinimized(false);
    } else {
      setHidden(true);
    }
  };

  const [searchResponse, setSearchResponse] = useState<{ key: string; page: SearchPage } | null>(null);
  const [searchError, setSearchError] = useState<{ key: string; message: string } | null>(null);
  const searchRevision = useRef(0);
  const searchTraceId = useRef<string | null>(null);
  const searchModeRef = useRef<'lexical' | 'hybrid'>('lexical');
  const [loadingMore, setLoadingMore] = useState(false);
  const parsedSearchRef = useRef(parsedSearch);
  parsedSearchRef.current = parsedSearch;
  const activeSearchResult = searchResponse?.key === searchKey ? searchResponse.page : null;
  const activeSearchError = searchError?.key === searchKey ? searchError.message : '';
  const isCancelledSearch = (error: unknown) =>
    /^CANCELLED:/.test(String((error as Error)?.message ?? error ?? '').trim());
  useEffect(() => {
    let cancelled = false;
    const revision = ++searchRevision.current;
    setLoadingMore(false);
    setSearchError(null);
    const parsed = parseTagSearch(search);
    if (!parsed.text && !parsed.tag) {
      setSearchResponse(null);
      return;
    }
    const key = `${parsed.text}\u0000${parsed.tag ?? ''}`;
    const timer = window.setTimeout(() => {
      searchModeRef.current = 'lexical';
      searchTraceId.current = null;
      void knowledge.search(parsed.text, 0, null, { tag: parsed.tag, mode: 'lexical', requestGroup: 'sidebar' })
        .then(result => {
          if (!cancelled && revision === searchRevision.current) setSearchResponse({ key, page: result });
        })
        .catch(error => {
          if (cancelled || revision !== searchRevision.current || isCancelledSearch(error)) return;
          setSearchError({ key, message: String((error as Error)?.message ?? error) });
        });
    }, 60);
    return () => { cancelled = true; clearTimeout(timer); };
    // Search only re-runs when the query changes, never when note pages update.
  }, [search]);
  const runTraceSearch = (): Promise<SearchPage | null> => {
    const parsed = parseTagSearch(search.trim());
    if (!parsed.text && !parsed.tag) return Promise.resolve(null);
    const key = `${parsed.text}\u0000${parsed.tag ?? ''}`;
    const revision = ++searchRevision.current;
    setSearchError(null);
    searchModeRef.current = 'hybrid';
    const traceId = traceRuntime.begin('search');
    searchTraceId.current = traceId;
    return knowledge.search(parsed.text, 0, traceId, { tag: parsed.tag, mode: 'hybrid', requestGroup: 'sidebar' })
      .then(result => {
        if (revision === searchRevision.current) setSearchResponse({ key, page: result });
        return result;
      })
      .catch(error => {
        if (revision === searchRevision.current && !isCancelledSearch(error)) {
          setSearchError({ key, message: String((error as Error)?.message ?? error) });
        }
        return null;
      });
  };
  const searchResults = useMemo(() => {
    if (!hasSearch) return [];
    const byPath = new Map(notes.map(note => [note.path, note]));
    const byRelative = new Map(notes.map(note => [note.relativePath.replace(/\\/g, '/').toLowerCase(), note]));
    const vaultNorm = normalizeSourcePath(vaultPath);
    return (activeSearchResult?.items ?? []).flatMap((hit, index) => {
      const note = byPath.get(hit.path) ?? byRelative.get(String(hit.path).replace(/\\/g, '/').toLowerCase());
      if (note) return [{ note, hit, index }];
      // Paged 1M-note mode: search hits can live in folders whose note pages
      // are not loaded in JS yet - materialize lightweight metadata on demand.
      const rawPath = String(hit.path ?? '').replace(/\\/g, '/');
      if (!rawPath) return [];
      let relativePath = normalizeSourcePath(rawPath);
      if (vaultNorm && relativePath.startsWith(`${vaultNorm}/`)) {
        relativePath = relativePath.slice(vaultNorm.length + 1);
      }
      const synthetic: NoteFile = {
        path: rawPath.startsWith('/') || /^[A-Za-z]:\//.test(rawPath)
          ? rawPath
          : `${vaultPath.replace(/[\\/]+$/, '')}/${relativePath}`,
        relativePath,
        name: relativePath.split('/').pop() ?? `${hit.title ?? 'Note'}.md`,
        title: hit.title ?? relativePath.split('/').pop()?.replace(/\.md$/i, '') ?? 'Note',
        updatedAt: 0,
      };
      return [{ note: synthetic, hit, index }];
    });
  }, [notes, hasSearch, activeSearchResult, vaultPath]);
  const matchContextFor = (hit: SearchHit): string => {
    const snippet = String(hit.snippet ?? '').replace(/\s+/g, ' ').trim();
    switch (hit.matchKind) {
      case 'alias':
        return snippet ? `Alias: ${snippet}` : 'Alias match';
      case 'tag': {
        if (activeTag) return `@${activeTag}`;
        const tagged = snippet.match(/@[\p{L}\p{N}_/-]+/u)?.[0];
        return tagged ?? (snippet ? `@${snippet.replace(/^[@#]+/, '')}` : 'Tag match');
      }
      case 'heading':
        return `§ ${hit.heading?.trim() || snippet || hit.title}`;
      case 'block': {
        const id = hit.blockId ? `^${hit.blockId}` : '';
        return [id, snippet].filter(Boolean).join(' · ') || 'Block match';
      }
      case 'content':
        return snippet;
      case 'title':
        return snippet && snippet.toLowerCase() !== hit.title.toLowerCase() ? snippet : '';
      default:
        return hit.heading?.trim() ? `§ ${hit.heading.trim()}` : snippet;
    }
  };
  const showGraphAction = hasSearch && !activeSearchError && !!activeSearchResult && searchResults.length > 0;
  const handleShowInGraph = () => {
    if (!showGraphAction) return;
    if (activeTag) {
      onShowTagInGraph?.(activeTag);
      return;
    }
    onShowSearchInGraph?.(parsedSearch.text);
    // Let the graph layout mount before the trace starts so the live trace
    // playback is allowed to spotlight matching nodes in the Graph panel.
    requestAnimationFrame(() => requestAnimationFrame(() => { void runTraceSearch(); }));
  };

  const { rootNotes, folders } = useMemo(
    () => buildVaultFolderTree(notes, foldersProp, folderEntries),
    [notes, foldersProp, folderEntries]
  );

  // Virtualized sidebar viewport (activates only above 250 visible rows so the
  // small-tree DOM structure/html stays byte-for-byte identical for tests).
  const treeScrollRef = useRef<HTMLDivElement | null>(null);
  const flatRows = useMemo(
    () => flattenSidebarRows(rootNotes, folders, collapsed, folderNextOffsets ?? undefined),
    [rootNotes, folders, collapsed, folderNextOffsets],
  );
  const virtualWindowActive = !hasSearch && flatRows.length > SIDEBAR_VIRTUAL_THRESHOLD;
  const useVirtualTree = virtualWindowActive && themeStyle !== 'gloss';
  const rowHeight = themeStyle === 'gloss' ? SIDEBAR_GLOSS_ROW_HEIGHT : SIDEBAR_ROW_HEIGHT;
  // The range lives outside this component's state: a scroll renders the rows
  // that came into view and nothing else of the sidebar.
  const rowWindow = useRowWindow(() => treeScrollRef.current, virtualWindowActive, rowHeight, SIDEBAR_OVERSCAN);
  const loadingMoreRef = useRef<Map<string, { offset: number; at: number }>>(new Map());
  // Load the next page automatically as the viewport nears the bottom of an
  // expanded folder that still has more note pages.
  useRowWindowEffect(rowWindow, ({ end }) => {
    if (!useVirtualTree || !onLoadMoreNotes || !folderNextOffsets) return;
    const virtualEnd = Math.min(flatRows.length, end);
    if (virtualEnd < flatRows.length - 8) return;
    const tailIndex = Math.min(flatRows.length - 1, Math.max(0, virtualEnd));
    let nextRow: SidebarFlatRow | undefined = flatRows[tailIndex];
    if (nextRow && nextRow.kind !== 'load-more') {
      for (let k = tailIndex; k >= Math.max(0, tailIndex - 4); k -= 1) {
        if (flatRows[k]?.kind === 'load-more') {
          nextRow = flatRows[k];
          break;
        }
      }
    }
    if (!nextRow) return;
    let target: FolderNode | undefined;
    if (nextRow.kind === 'load-more') target = nextRow.folder;
    else if (nextRow.kind === 'folder') target = nextRow.folder;
    if (!target) return;
    const rel = target.relativePath;
    const nextOffset = folderNextOffsets.get(rel);
    if (nextOffset == null || folderLoading?.has(rel)) return;
    const previous = loadingMoreRef.current.get(rel);
    const now = Date.now();
    if (previous && previous.offset === nextOffset && now - previous.at < 600) return;
    loadingMoreRef.current.set(rel, { offset: nextOffset, at: now });
    onLoadMoreNotes(rel, nextOffset);
  }, [useVirtualTree, flatRows, folderNextOffsets, folderLoading, onLoadMoreNotes]);
  const allFolderPaths = useMemo(() => {
    const paths: string[] = [];
    const walk = (nodes: FolderNode[]) => {
      for (const node of nodes) {
        paths.push(node.relativePath);
        walk(node.children);
      }
    };
    walk(folders);
    return paths;
  }, [folders]);

  // Notes cited outside the notebook selection stay highlighted until checked.
  const normalizedHighlighted = useMemo(
    () => new Set(Array.from(highlightedSourcePaths ?? [], entry => normalizeSourcePath(entry)).filter(Boolean)),
    [highlightedSourcePaths],
  );
  // Map normalized folder paths back to the tree's real casing so parent
  // folders auto-expand reliably on case-sensitive Set lookups.
  const folderPathByNormalized = useMemo(() => {
    const map = new Map<string, string>();
    for (const path of allFolderPaths) map.set(normalizeSourcePath(path), path);
    return map;
  }, [allFolderPaths]);
  useEffect(() => {
    if (!normalizedHighlighted.size) return;
    const parents = new Set<string>();
    for (const rel of normalizedHighlighted) {
      const parts = rel.split('/').filter(Boolean);
      parts.pop();
      let acc = '';
      for (const part of parts) {
        acc = acc ? `${acc}/${part}` : part;
        parents.add(folderPathByNormalized.get(acc) ?? acc);
      }
    }
    if (parents.size) {
      setCollapsed(previous => {
        let changed = false;
        const next = new Set(previous);
        for (const parent of parents) {
          if (next.delete(parent)) changed = true;
        }
        if (!changed) return previous;
        try {
          localStorage.setItem(EXPANDED_KEY, JSON.stringify(Array.from(next)));
        } catch {
          // Storage unavailable — expansion still applies this session.
        }
        return next;
      });
    }
    const reveal = window.setTimeout(() => {
      const first = document.querySelector<HTMLElement>(
        '[data-region="sidebar"] [data-source-needed="true"]',
      );
      first?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    }, 80);
    return () => window.clearTimeout(reveal);
  }, [normalizedHighlighted, folderPathByNormalized]);

  // Web source preview dialog (click a Web Sources row in the notebook section).
  const [webSourcesOpen, setWebSourcesOpen] = useState(false);
  const [webPreview, setWebPreview] = useState<NotebookWebSourcePreview | null>(null);
  const [webPreviewBusy, setWebPreviewBusy] = useState<string | null>(null);
  const webPreviewDialog = useRef<HTMLDialogElement | null>(null);
  useEffect(() => {
    const dialog = webPreviewDialog.current;
    if (!webPreview) {
      if (dialog?.open) dialog.close();
      return;
    }
    if (dialog && !dialog.open) dialog.showModal();
  }, [webPreview]);
  useEffect(() => {
    if (!webSources.length) setWebSourcesOpen(false);
  }, [webSources.length]);
  const openWebSourcePreview = async (source: NotebookWebSource) => {
    setWebPreviewBusy(source.id);
    try {
      const preview = await onPreviewNotebookSource?.(source.id);
      setWebPreview(
        preview ?? {
          id: source.id,
          title: source.title,
          url: source.url,
          text: 'Preview is unavailable.',
        },
      );
    } catch {
      setWebPreview({
        id: source.id,
        title: source.title,
        url: source.url,
        text: 'Preview is unavailable.',
      });
    } finally {
      setWebPreviewBusy(null);
    }
  };

  // Pointer-based in-app dragging is used instead of HTML5 drag events. It
  // works consistently in Tauri's WebView and supports dropping onto folders
  // or the sidebar background to move an item to the vault root. Notebook
  // source selection is checkbox-only — rows never drag while choosing sources.
  const [dragOverFolder, setDragOverFolder] = useState<string | null>(null);
  const [draggingPath, setDraggingPath] = useState<string | null>(null);
  const notesRef = useRef(notes);
  const moveNoteRef = useRef(onMoveNoteToFolder);
  const moveFolderRef = useRef(onMoveFolderToFolder);
  const toggleSourceRef = useRef(onToggleNoteSource);
  const pointerDragRef = useRef<{
    type: 'note' | 'folder';
    path: string;
    startX: number;
    startY: number;
    dragging: boolean;
    target: string | null;
  } | null>(null);
  const suppressClickRef = useRef(false);
  notesRef.current = notes;
  moveNoteRef.current = onMoveNoteToFolder;
  moveFolderRef.current = onMoveFolderToFolder;
  toggleSourceRef.current = onToggleNoteSource;

  // Normalize both IDs and Windows/macOS relative paths so checkboxes always
  // reflect the true selected state (`uuid`, `note:uuid`, `\` vs `/`).
  const normalizedSelectedSourceIds = useMemo(
    () => new Set(Array.from(selectedSourceIds ?? [], id => normalizeSourceId(id)).filter(Boolean)),
    [selectedSourceIds],
  );

  // Only rendered rows are resolved: sourceIdsForPaths gives the missing
  // checkmarks on paged vaults, and folderSourceIds gives recursive folder
  // total/counts including notes whose page is not loaded in JS. The effects
  // below follow the rows on screen without rendering the sidebar.
  const rowsInWindow = ({ start, end }: RowRange): SidebarFlatRow[] =>
    hasSearch ? [] : virtualWindowActive ? flatRows.slice(start, end) : flatRows;
  // Lazily fetch direct notes for the expanded folders whose rows are on screen
  // (massive paged vaults; App no-ops for small vaults). Both themes ask here:
  // search results replace the tree, so there is nothing to ask for then.
  const onExpandFolderRef = useRef(onExpandFolder);
  onExpandFolderRef.current = onExpandFolder;
  useRowWindowEffect(rowWindow, (range) => {
    const visibleFlatRows = rowsInWindow(range);
    // Bottom row first: App loads the newest request first.
    for (let index = visibleFlatRows.length - 1; index >= 0; index -= 1) {
      const row = visibleFlatRows[index];
      if (row.kind === 'folder' && !collapsed.has(row.folder.relativePath)) {
        onExpandFolderRef.current?.(row.folder.relativePath);
      }
    }
  }, [hasSearch, virtualWindowActive, flatRows, collapsed]);

  const sourcePathsKeyIn = (range: RowRange) => {
    if (!sourceChooserMode) return '';
    const paths: string[] = [];
    const seen = new Set<string>();
    const add = (note: NoteFile) => {
      const rel = normalizeSourcePath(note.relativePath || note.path);
      if (!rel || seen.has(rel) || sourceIdByPath?.has(rel)) return;
      seen.add(rel);
      paths.push(note.relativePath || note.path);
    };
    for (const row of rowsInWindow(range)) {
      if (row.kind === 'note') add(row.note);
    }
    if (hasSearch) {
      for (const entry of searchResults) add(entry.note);
    }
    return paths.join('\n');
  };
  const [folderSourceMap, setFolderSourceMap] = useState<Map<string, StudyFolderSourceIdsResponse>>(() => new Map());
  const folderSourceMapRef = useRef(folderSourceMap);
  folderSourceMapRef.current = folderSourceMap;
  const folderSourcePendingRef = useRef<Set<string>>(new Set());
  const folderRequestSeqRef = useRef<Map<string, number>>(new Map());
  const folderRequestSeqCounterRef = useRef(0);
  const sourceRequestEpochRef = useRef(0);
  const requestedSourcePathsRef = useRef<Set<string>>(new Set());
  const [sourceRetryTick, setSourceRetryTick] = useState(0);
  const sourceRetryTimerRef = useRef<number | null>(null);
  const folderPathsIn = (range: RowRange) => {
    const folders: string[] = [];
    const seen = new Set<string>();
    for (const row of rowsInWindow(range)) {
      if (row.kind !== 'folder') continue;
      const rel = row.folder.relativePath;
      if (!rel || seen.has(rel)) continue;
      seen.add(rel);
      folders.push(rel);
    }
    return folders;
  };

  // Tell App which folders/notes are currently visible so trimming never drops
  // the folder being viewed.
  useRowWindowEffect(rowWindow, (range) => {
    if (!onVisibleFoldersChange) return;
    const folders = new Set<string>();
    for (const row of rowsInWindow(range)) {
      // A "Load more" row keeps its folder wanted too.
      if (row.kind !== 'note') {
        const normalized = normalizeVaultRelativePath(row.folder.relativePath).toLowerCase();
        if (normalized) folders.add(normalized);
      } else {
        const parent = parentRelativePathOf(normalizeVaultRelativePath(row.note.relativePath || row.note.path)).toLowerCase();
        if (parent) folders.add(parent);
      }
    }
    if (hasSearch) {
      for (const entry of searchResults) {
        const parent = parentRelativePathOf(normalizeVaultRelativePath(entry.note.relativePath || entry.note.path)).toLowerCase();
        if (parent) folders.add(parent);
      }
    }
    onVisibleFoldersChange(Array.from(folders));
  }, [onVisibleFoldersChange, hasSearch, virtualWindowActive, flatRows, searchResults]);

  useEffect(() => {
    sourceRequestEpochRef.current += 1;
    folderSourcePendingRef.current.clear();
    folderRequestSeqRef.current.clear();
    requestedSourcePathsRef.current.clear();
    if (sourceRetryTimerRef.current !== null) {
      window.clearTimeout(sourceRetryTimerRef.current);
      sourceRetryTimerRef.current = null;
    }
    setFolderSourceMap(new Map());
  }, [vaultPath, notebookId, notebookTitle]);

  useEffect(() => () => {
    if (sourceRetryTimerRef.current !== null) {
      window.clearTimeout(sourceRetryTimerRef.current);
      sourceRetryTimerRef.current = null;
    }
  }, []);

  // Invalidate only the affected folder caches/requested paths when the vault
  // tree changes; a resync clears everything.
  useEffect(() => {
    if (!sourceInvalidation || !sourceInvalidation.token) return;
    if (sourceInvalidation.clearAll) {
      sourceRequestEpochRef.current += 1;
      folderSourcePendingRef.current.clear();
      folderRequestSeqRef.current.clear();
      requestedSourcePathsRef.current.clear();
      setFolderSourceMap(previous => (previous.size ? new Map() : previous));
      return;
    }
    const clearFolders = new Set<string>();
    const addFolderWithAncestors = (raw: string) => {
      let folder = normalizeSourcePath(raw);
      while (folder) {
        clearFolders.add(folder);
        folder = parentRelativePathOf(folder);
      }
    };
    for (const folder of sourceInvalidation.folders) addFolderWithAncestors(folder);
    const prefixes = sourceInvalidation.folderPrefixes.map(folder => normalizeSourcePath(folder)).filter(Boolean);
    for (const move of sourceInvalidation.movedFolders) {
      addFolderWithAncestors(move.oldRelativePath);
      addFolderWithAncestors(move.newRelativePath);
    }
    for (const folder of sourceInvalidation.removedFolders) addFolderWithAncestors(folder);
    for (const folder of sourceInvalidation.addedFolders) addFolderWithAncestors(folder);
    const shouldClearFolder = (folder: string) => {
      const lower = normalizeSourcePath(folder);
      if (clearFolders.has(lower)) return true;
      return prefixes.some(prefix => lower === prefix || lower.startsWith(`${prefix}/`));
    };
    setFolderSourceMap(previous => {
      if (previous.size === 0) return previous;
      let changed = false;
      const next = new Map(previous);
      for (const folder of Array.from(next.keys())) {
        if (shouldClearFolder(folder)) {
          next.delete(folder);
          changed = true;
        }
      }
      return changed ? next : previous;
    });
    for (const folder of Array.from(folderSourcePendingRef.current)) {
      if (shouldClearFolder(folder)) folderSourcePendingRef.current.delete(folder);
    }
    for (const folder of Array.from(folderRequestSeqRef.current.keys())) {
      if (shouldClearFolder(folder)) folderRequestSeqRef.current.delete(folder);
    }
    const touchedPaths = new Set<string>();
    for (const raw of sourceInvalidation.removedPaths) touchedPaths.add(normalizeSourcePath(raw));
    for (const raw of sourceInvalidation.addedPaths) touchedPaths.add(normalizeSourcePath(raw));
    for (const move of sourceInvalidation.movedNotes) {
      touchedPaths.add(normalizeSourcePath(move.oldRelativePath));
      touchedPaths.add(normalizeSourcePath(move.newRelativePath));
    }
    const pathPrefixes = [
      ...prefixes,
      ...sourceInvalidation.movedFolders.flatMap(move => [normalizeSourcePath(move.oldRelativePath), normalizeSourcePath(move.newRelativePath)]),
      ...sourceInvalidation.removedFolders.map(normalizeSourcePath),
      ...sourceInvalidation.addedFolders.map(normalizeSourcePath),
    ].filter(Boolean);
    for (const path of Array.from(requestedSourcePathsRef.current)) {
      if (touchedPaths.has(path) || pathPrefixes.some(prefix => path === prefix || path.startsWith(`${prefix}/`))) {
        requestedSourcePathsRef.current.delete(path);
      }
    }
  }, [sourceInvalidation]);

  // What was last asked for: the same paths are not asked for again until the
  // retry tick moves.
  const askedSourcePathsRef = useRef<{ key: string; tick: number; request: unknown } | null>(null);
  useRowWindowEffect(rowWindow, (range) => {
    const visibleSourcePathsKey = sourcePathsKeyIn(range);
    if (!sourceChooserMode || !onRequestSourceIdsForPaths || !visibleSourcePathsKey) {
      askedSourcePathsRef.current = null;
      return;
    }
    const asked = askedSourcePathsRef.current;
    if (asked && asked.key === visibleSourcePathsKey && asked.tick === sourceRetryTick && asked.request === onRequestSourceIdsForPaths) return;
    askedSourcePathsRef.current = { key: visibleSourcePathsKey, tick: sourceRetryTick, request: onRequestSourceIdsForPaths };
    const pending: string[] = [];
    for (const rawPath of visibleSourcePathsKey.split('\n')) {
      if (!rawPath) continue;
      const key = normalizeSourcePath(rawPath);
      if (!key || requestedSourcePathsRef.current.has(key)) continue;
      requestedSourcePathsRef.current.add(key);
      pending.push(rawPath);
    }
    if (!pending.length) return;
    const retry = () => {
      for (const rawPath of pending) requestedSourcePathsRef.current.delete(normalizeSourcePath(rawPath));
      if (sourceRetryTimerRef.current !== null) return;
      sourceRetryTimerRef.current = window.setTimeout(() => {
        sourceRetryTimerRef.current = null;
        setSourceRetryTick(tick => tick + 1);
      }, 500);
    };
    try {
      const result = onRequestSourceIdsForPaths(pending);
      if (result && typeof (result as Promise<boolean>).then === 'function') {
        void Promise.resolve(result).then(ok => { if (ok === false) retry(); }).catch(retry);
      }
    } catch {
      retry();
    }
  }, [sourceChooserMode, onRequestSourceIdsForPaths, hasSearch, virtualWindowActive, flatRows, sourceIdByPath, searchResults, sourceRetryTick]);

  useRowWindowEffect(rowWindow, (range) => {
    const visibleFolderPaths = folderPathsIn(range);
    if (!sourceChooserMode || !resolveFolderSourceIds || visibleFolderPaths.length === 0) return;
    const epoch = sourceRequestEpochRef.current;
    for (const folder of visibleFolderPaths) {
      if (folderSourceMapRef.current.has(folder) || folderSourcePendingRef.current.has(folder)) continue;
      folderSourcePendingRef.current.add(folder);
      const seq = ++folderRequestSeqCounterRef.current;
      folderRequestSeqRef.current.set(folder, seq);
      void resolveFolderSourceIds(folder)
        .then((response) => {
          if (folderRequestSeqRef.current.get(folder) !== seq) return;
          folderRequestSeqRef.current.delete(folder);
          folderSourcePendingRef.current.delete(folder);
          if (!response || epoch !== sourceRequestEpochRef.current) return;
          setFolderSourceMap((previous) => {
            if (previous.get(folder) === response) return previous;
            const next = new Map(previous);
            next.set(folder, response);
            return next;
          });
        })
        .catch(() => {
          if (folderRequestSeqRef.current.get(folder) === seq) {
            folderRequestSeqRef.current.delete(folder);
            folderSourcePendingRef.current.delete(folder);
          }
        });
    }
  }, [sourceChooserMode, resolveFolderSourceIds, hasSearch, virtualWindowActive, flatRows, folderSourceMap, sourceInvalidation]);

  const isNoteSourceSelected = (note: NoteFile) => {
    if (!sourceChooserMode) return false;
    const rel = normalizeSourcePath(note.relativePath || note.path);
    const pathCandidates = new Set<string>([rel].filter(Boolean));
    const absolute = normalizeSourcePath(note.path);
    if (absolute) {
      pathCandidates.add(absolute);
      const vault = normalizeSourcePath(vaultPath);
      if (vault && absolute.startsWith(`${vault}/`)) {
        pathCandidates.add(absolute.slice(vault.length + 1));
      }
    }
    const id = Array.from(pathCandidates)
      .map(path => sourceIdByPath?.get(path))
      .find(Boolean);
    if (id) {
      const normalizedId = normalizeSourceId(id);
      if (normalizedSelectedSourceIds.has(normalizedId) || normalizedSelectedSourceIds.has(id)) return true;
    }
    for (const path of pathCandidates) {
      if (selectedSourcePaths?.has(path)) return true;
    }
    if (normalizedSelectedSourceIds.has(normalizeNoteSourceId(note.relativePath || note.path))) return true;
    return false;
  };
  const collectFolderNotes = (folder: FolderNode): NoteFile[] => [
    ...folder.notes,
    ...folder.children.flatMap(child => collectFolderNotes(child)),
  ];
  const folderSourceState = (folder: FolderNode) => {
    const info = folderSourceMap.get(folder.relativePath);
    if (info) {
      const ids = Array.isArray(info.sourceIds) ? info.sourceIds : [];
      let selectedCount = 0;
      for (const id of ids) {
        const normalized = normalizeSourceId(id);
        if (normalized && normalizedSelectedSourceIds.has(normalized)) selectedCount += 1;
      }
      const total = Math.max(0, Number(info.totalInFolder) || 0);
      const checked = total > 0 && !info.truncated && selectedCount >= total;
      const indeterminate = !checked && selectedCount > 0;
      return { checked, indeterminate, disabled: total === 0 };
    }
    const list = collectFolderNotes(folder);
    const checked = list.filter(isNoteSourceSelected).length;
    return {
      checked: list.length > 0 && checked === list.length,
      indeterminate: checked > 0 && checked < list.length,
      disabled: list.length === 0 && folderItemCount(folder) === 0,
    };
  };
  const toggleFolderSources = (folder: FolderNode, nextChecked: boolean) => {
    if (onToggleFolderSource) {
      onToggleFolderSource(folder.relativePath, nextChecked);
      return;
    }
    for (const note of collectFolderNotes(folder)) {
      if (isNoteSourceSelected(note) === nextChecked) continue;
      toggleSourceRef.current?.(note.relativePath || note.path, nextChecked);
    }
  };

  const startPointerDrag = (
    event: React.PointerEvent,
    item: { type: 'note' | 'folder'; path: string },
  ) => {
    const target = event.target;
    if (event.button !== 0 || (target instanceof Element && target.closest('button, input, select, textarea, a, summary'))) return;
    if (sourceChooserMode) return;
    pointerDragRef.current = {
      ...item,
      startX: event.clientX,
      startY: event.clientY,
      dragging: false,
      target: null,
    };
  };

  useEffect(() => {
    const handlePointerMove = (event: PointerEvent) => {
      const drag = pointerDragRef.current;
      if (!drag) return;
      if (!drag.dragging) {
        const distance = Math.hypot(event.clientX - drag.startX, event.clientY - drag.startY);
        if (distance < 6) return;
        drag.dragging = true;
        suppressClickRef.current = true;
        setDraggingPath(drag.path);
        document.body.style.userSelect = 'none';
      }

      event.preventDefault();
      const element = document.elementFromPoint(event.clientX, event.clientY);
      const folder = element?.closest('[data-folder-drop-target]') as HTMLElement | null;
      const sidebar = element?.closest('[data-region="sidebar"]');
      drag.target = folder?.dataset.folderDropTarget ?? (sidebar ? '' : null);
      setDragOverFolder(drag.target);
    };

    const handlePointerUp = (event: PointerEvent) => {
      const drag = pointerDragRef.current;
      pointerDragRef.current = null;
      document.body.style.userSelect = '';
      setDragOverFolder(null);
      setDraggingPath(null);
      if (!drag?.dragging) return;

      // A drag may end over the sidebar background (no row click follows), so
      // clear the click guard after the browser has had a chance to dispatch
      // the post-drag click. Row handlers still clear it synchronously.
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 0);

      if (event.type === 'pointercancel' || drag.target === null) return;

      if (drag.type === 'note') {
        const note = notesRef.current.find((entry) => entry.path === drag.path);
        if (note) moveNoteRef.current(note, drag.target);
      } else {
        moveFolderRef.current(drag.path, drag.target);
      }
    };

    window.addEventListener('pointermove', handlePointerMove, { capture: true });
    window.addEventListener('pointerup', handlePointerUp, { capture: true });
    window.addEventListener('pointercancel', handlePointerUp, { capture: true });
    return () => {
      window.removeEventListener('pointermove', handlePointerMove, true);
      window.removeEventListener('pointerup', handlePointerUp, true);
      window.removeEventListener('pointercancel', handlePointerUp, true);
      document.body.style.userSelect = '';
      setDraggingPath(null);
    };
  }, []);

  const renderNote = (note: NoteFile, depth: number, hit?: SearchHit) => {
    const isActive = activeNote?.path === note.path;
    const sourceSelected = isNoteSourceSelected(note);
    const sourceNeeded = normalizedHighlighted.has(normalizeSourcePath(note.relativePath || note.path));
    const secondary = hit ? matchContextFor(hit) : '';
    const searchRowKey = hit ? `${note.path}:${hit.blockId ?? 'note'}:${hit.matchKind ?? 'match'}` : note.path;
    return (
      <div
        key={searchRowKey}
        data-note-path={note.path}
        data-match-kind={hit?.matchKind ?? undefined}
        data-search-result={hit ? 'true' : undefined}
        data-source-checked={sourceChooserMode ? (sourceSelected ? 'true' : 'false') : undefined}
        data-source-needed={sourceNeeded ? 'true' : undefined}
        className={`sidebar-note-row group flex items-center justify-between text-xs px-3 py-2.5 rounded-lg transition-all ${
          draggingPath === note.path ? 'cursor-grabbing' : 'cursor-default'
        } ${sourceNeeded ? 'sidebar-note-row--needed' : ''} ${
          isActive
            ? 'sidebar-note-row-active font-medium hover:bg-brand-500/10'
            : 'text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] hover:bg-brand-500/10'
        }`}
        aria-current={isActive ? 'page' : undefined}
        style={{ paddingLeft: `min(${Math.min(depth, 4) * 12 + 12}px, max(12px, calc(100cqi - 160px)))` }}
        onClick={() => {
          if (suppressClickRef.current) {
            suppressClickRef.current = false;
            return;
          }
          if (hit) onSelectNote(note, hit.blockId ?? undefined);
          else onSelectNote(note);
        }}
        onDoubleClick={() => onOpenNote(note)}
        onPointerDown={(e) => startPointerDrag(e, { type: 'note', path: note.path })}
        title={sourceChooserMode ? 'Check to add to the notebook' : 'Double-click to open in the full editor; drag to move'}
      >
        {sourceChooserMode && (
          <SourceChooserCheckbox
            checked={sourceSelected}
            ariaLabel={`Include ${note.title} as notebook source`}
            title={sourceSelected ? 'Included in this notebook' : 'Add to this notebook’s sources'}
            onChange={checked => toggleSourceRef.current?.(note.relativePath || note.path, checked)}
          />
        )}
        <div className="sidebar-note-content flex items-center gap-2 truncate flex-1 pr-2">
          <FileText filled={isActive} className={`sidebar-note-icon w-4 h-4 shrink-0 ${isActive ? 'text-[var(--color-brand-500)]' : 'text-[var(--nb-secondary)]'}`} />
          <div className="sidebar-note-copy min-w-0 flex-1 flex flex-col">
            <span className="truncate">{note.title}</span>
            {secondary && (
              <span className="sidebar-search-result__context block truncate text-[11px] font-normal leading-4 text-[var(--nb-secondary)]" title={secondary}>
                {secondary}
              </span>
            )}
          </div>
        </div>
        {sourceNeeded && <span className="sidebar-needed-pill">Needed</span>}

        {/* Note Hover Actions — clicking the row already opens the note, so
            only Rename, Delete and the compact menu render here. */}
        {!sourceChooserMode && <div className="flex items-center gap-1.5 shrink-0 opacity-100 transition-opacity">
          <button
            onClick={(e) => {
              e.stopPropagation();
              onRenameNote(note);
            }}
            className="p-1 hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-[var(--nb-focus)] rounded transition-colors"
            data-secondary-action
            title="Rename Note"
          >
            <Edit3 className="w-3.5 h-3.5" />
          </button>
          <button
            onClick={(e) => {
              e.stopPropagation();
              onDeleteNote(note);
            }}
            className="p-1 hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-rose-400 rounded transition-colors"
            data-secondary-action
            title="Delete Note"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
          <button className="sidebar-compact-actions p-1 rounded" aria-label={`Actions for ${note.title}`} title="Note actions" aria-haspopup="menu"
            onClick={e => { e.stopPropagation(); openNoteMenu(note, e.currentTarget); }}><MoreHorizontal className="w-3.5 h-3.5" /></button>
        </div>}
      </div>
    );
  };

  // Folder row: expand/collapse chevron, name, direct-item count, and a delete
  // button in the pill (shown on hover) that removes the folder + contents.
  // Notes and folders are draggable; dropping onto a folder nests the item,
  // while dropping on the sidebar background moves it back to the vault root.
  const renderFolderHeader = (folder: FolderNode, depth: number) => {
    const isCollapsed = collapsed.has(folder.relativePath);
    const total = folderItemCount(folder);
    const folderChoice = sourceChooserMode ? folderSourceState(folder) : null;
    const hasChildren = folderHasChildren(folder);
    return (
      <div
        tabIndex={0}
        aria-expanded={hasChildren ? !isCollapsed : undefined}
        onKeyDown={e=>{if(e.key==='Enter'||e.key===' '){e.preventDefault();if(!sourceChooserMode)onSelectFolder?.(folder.relativePath);toggleFolder(folder.relativePath);}}}
        data-folder-path={folder.relativePath}
        data-direct-item-count={total}
        data-source-checked={folderChoice ? (folderChoice.checked ? 'true' : folderChoice.indeterminate ? 'mixed' : 'false') : undefined}
        className={`group flex items-center justify-between text-xs px-3 py-2 rounded-lg transition-all ${
          draggingPath === folder.relativePath ? 'cursor-grabbing' : 'cursor-default'
        } ${
          isCollapsed
            ? 'text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)]'
            : 'text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] hover:bg-[var(--nb-card)]'
        } ${dragOverFolder === folder.relativePath ? 'ring-1 ring-brand-400 bg-brand-500/10' : ''}`}
        style={{ paddingLeft: `min(${Math.min(depth, 4) * 12 + 8}px, max(8px, calc(100cqi - 160px)))` }}
        onClick={() => {
          if (suppressClickRef.current) {
            suppressClickRef.current = false;
            return;
          }
          // Source chooser rule: a folder row click only expands/collapses;
          // it never auto-selects the notes inside.
          if (!sourceChooserMode) onSelectFolder?.(folder.relativePath);
          toggleFolder(folder.relativePath);
        }}
        onPointerDown={(e) => startPointerDrag(e, { type: 'folder', path: folder.relativePath })}
        title={sourceChooserMode ? `${isCollapsed ? 'Expand' : 'Collapse'} ${folder.name}` : `${isCollapsed ? 'Expand' : 'Collapse'} ${folder.name}; drag to move or nest`}
      >
        <div className="flex items-center gap-1.5 truncate flex-1 pr-2">
          {folderChoice && (
            <SourceChooserCheckbox
              checked={folderChoice.checked}
              indeterminate={folderChoice.indeterminate}
              disabled={folderChoice.disabled}
              ariaLabel={`Include all notes in ${folder.name} as notebook sources`}
              title={folderChoice.checked ? `Remove all notes in ${folder.name}` : `Add all notes in ${folder.name}`}
              onChange={checked => toggleFolderSources(folder, checked)}
            />
          )}
          <ChevronRight
            className={`w-3.5 h-3.5 shrink-0 transition-transform ${
              isCollapsed ? '' : 'rotate-90'
            }`}
          />
          {isCollapsed ? (
            <Folder className="w-4 h-4 shrink-0 text-[var(--nb-secondary)]" />
          ) : (
            <FolderOpen className="w-4 h-4 shrink-0 text-[var(--nb-focus)]" filled />
          )}
          <span className="truncate font-medium">{folder.name}</span>
          <span className="sidebar-secondary-label text-xs text-[var(--nb-secondary)] shrink-0 tabular-nums">
            {formatItemCount(total)}
          </span>
        </div>

        {/* Folder Hover Actions — delete lives in the folder pill */}
        {!sourceChooserMode && <div className="flex items-center gap-1.5 shrink-0 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity">
          <button
            onClick={(e) => {
              e.stopPropagation();
              onDeleteFolder(folder.relativePath);
            }}
            className="p-1 hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-rose-400 rounded transition-colors"
            title={`Delete Folder "${folder.name}" (all contents)`}
          >
            <FolderMinus className="w-3.5 h-3.5" />
          </button>
        </div>}
      </div>
    );
  };

  const renderLoadMoreRow = (folder: FolderNode, depth: number) => {
    const loading = folderLoading?.has(folder.relativePath) ?? false;
    const nextOffset = folderNextOffsets?.get(folder.relativePath) ?? null;
    return (
      <button
        type="button"
        key={`load-more:${folder.relativePath}`}
        disabled={loading}
        className="w-full text-left text-[11px] text-[var(--nb-secondary)] hover:text-[var(--nb-focus)] px-3 py-2 rounded-lg transition-colors disabled:opacity-60"
        style={{ paddingLeft: `min(${Math.min(depth, 4) * 12 + 20}px, max(12px, calc(100cqi - 120px)))` }}
        onClick={(event) => {
          event.stopPropagation();
          if (nextOffset != null) onLoadMoreNotes?.(folder.relativePath, nextOffset);
        }}
      >
        {loading ? 'Loading more…' : `Load more from ${folder.name}…`}
      </button>
    );
  };

  const renderFolder = (folder: FolderNode, depth: number) => {
    const isCollapsed = collapsed.has(folder.relativePath);
    return (
      <div key={folder.relativePath} data-folder-drop-target={folder.relativePath}>
        {renderFolderHeader(folder, depth)}
        {!isCollapsed && (
          <div>
            {folder.notes.map((note) => renderNote(note, depth + 1))}
            {folder.children.map((child) => renderFolder(child, depth + 1))}
            {folderNextOffsets?.get(folder.relativePath) != null && renderLoadMoreRow(folder, depth + 1)}
          </div>
        )}
      </div>
    );
  };

  // A new function each time the sidebar renders, so every row then renders;
  // a scroll keeps it, so rows already on screen do not.
  const renderVirtualRow = (row: SidebarFlatRow, index: number) => {
    let content: React.ReactNode;
    if (row.kind === 'note') {
      content = renderNote(row.note, row.depth);
    } else if (row.kind === 'load-more') {
      content = renderLoadMoreRow(row.folder, row.depth);
    } else {
      content = (
        <div data-folder-drop-target={row.folder.relativePath}>{renderFolderHeader(row.folder, row.depth)}</div>
      );
    }
    return (
      <div
        key={row.key}
        data-virtual-row={row.kind}
        style={{
          position: 'absolute',
          top: index * SIDEBAR_ROW_HEIGHT,
          left: 0,
          right: 0,
          minHeight: SIDEBAR_ROW_HEIGHT,
        }}
      >
        {content}
      </div>
    );
  };

  const saveCollapsed = (next: Set<string>) => {
    setCollapsed(next);
    try {
      localStorage.setItem(EXPANDED_KEY, JSON.stringify(Array.from(next)));
    } catch {
      // Storage unavailable — collapse state just won't persist this time.
    }
  };
  const buildNotebookSubmenu = (noteRef: string): ContextMenuEntry[] => {
    const entries: ContextMenuEntry[] = notebooks.map(notebook => ({
      kind: 'item',
      id: `notebook-${notebook.id}`,
      label: notebook.title,
      checked: isNoteInNotebook?.(noteRef, notebook.id) ?? false,
      onSelect: () => onToggleNoteInNotebook?.(noteRef, notebook.id),
    }));
    if (entries.length) entries.push({ kind: 'separator', id: 'sep-new-notebook' });
    entries.push({
      kind: 'item',
      id: 'new-notebook',
      label: 'New notebook…',
      icon: Plus,
      onSelect: () => onCreateNotebookWithNote?.(noteRef),
    });
    return entries;
  };
  const buildNoteMenu = (note: NoteFile): ContextMenuEntry[] => {
    const noteRef = note.relativePath || note.path;
    const items: ContextMenuEntry[] = [
      { kind: 'item', id: 'open', label: 'Open Note', icon: FileText, onSelect: () => onOpenNote(note) },
      { kind: 'item', id: 'open-split', label: 'Open in Split View', icon: Columns2, onSelect: () => onOpenNoteInSplit?.(note) },
      {
        kind: 'item',
        id: 'add-to-notebook',
        label: 'Add to Notebook',
        icon: BookOpen,
        submenu: buildNotebookSubmenu(noteRef),
        scrollable: true,
      },
    ];
    items.push(
      { kind: 'separator', id: 'sep-actions' },
      { kind: 'item', id: 'rename', label: 'Rename', icon: Edit3, onSelect: () => onRenameNote(note) },
      { kind: 'item', id: 'duplicate', label: 'Duplicate Note', icon: Copy, onSelect: () => onDuplicateNote?.(note) },
      { kind: 'item', id: 'move', label: 'Move to Folder…', icon: FolderOpen, onSelect: () => onMoveNoteDialog?.(note) },
      { kind: 'item', id: 'copy-wikilink', label: 'Copy [[Wikilink]]', icon: Link2, onSelect: () => { void copyText(`[[${note.title}]]`); } },
      { kind: 'separator', id: 'sep-danger' },
      { kind: 'item', id: 'delete', label: 'Delete Note', icon: Trash2, danger: true, onSelect: () => onDeleteNote(note) },
    );
    return items;
  };
  const buildFolderMenu = (folderPath: string): ContextMenuEntry[] => [
    { kind: 'item', id: 'new-note-here', label: 'New Note Here', icon: FilePlus, onSelect: () => onNewNote(folderPath) },
    { kind: 'item', id: 'new-folder-here', label: 'New Folder Here', icon: FolderPlus, onSelect: () => onNewFolder(folderPath) },
    { kind: 'separator', id: 'sep-create' },
    { kind: 'item', id: 'rename-folder', label: 'Rename Folder', icon: Pencil, onSelect: () => onRenameFolder?.(folderPath) },
    { kind: 'separator', id: 'sep-danger' },
    { kind: 'item', id: 'delete-folder', label: 'Delete Folder…', icon: FolderMinus, danger: true, onSelect: () => onDeleteFolder(folderPath) },
  ];
  const buildVaultMenu = (): ContextMenuEntry[] => [
    { kind: 'item', id: 'new-note', label: 'New Note', icon: FilePlus, onSelect: () => onNewNote('') },
    { kind: 'item', id: 'new-folder', label: 'New Folder', icon: FolderPlus, onSelect: () => onNewFolder() },
    { kind: 'item', id: 'import-content', label: 'Import Content…', icon: Play, onSelect: onRunIngest },
    { kind: 'separator', id: 'sep-vault' },
    { kind: 'item', id: 'refresh-vault', label: 'Refresh Vault', icon: RefreshCw, onSelect: onRefresh },
    {
      kind: 'item',
      id: 'toggle-folders',
      label: collapsed.size > 0 ? 'Expand All Folders' : 'Collapse All Folders',
      icon: FolderOpen,
      onSelect: () => saveCollapsed(collapsed.size > 0 ? new Set() : new Set(allFolderPaths)),
    },
  ];
  const openNoteMenu = (note: NoteFile, trigger: HTMLButtonElement) => {
    const rect = trigger.getBoundingClientRect();
    openContextMenu({
      x: rect.right - 176,
      y: rect.bottom,
      items: buildNoteMenu(note),
      ariaLabel: 'Vault actions',
      trigger,
    });
  };
  useContextMenu('sidebar', (_event, target) => {
    if (!target) return null;
    const noteRow = target.closest?.('[data-note-path]') as HTMLElement | null;
    if (noteRow) {
      const path = noteRow.dataset.notePath || '';
      const note = notes.find((entry) => entry.path === path) ?? notes.find((entry) => entry.relativePath === path);
      return note ? { ariaLabel: 'Vault actions', items: buildNoteMenu(note) } : 'suppress';
    }
    const folderRow = target.closest?.('[data-folder-path]') as HTMLElement | null;
    if (folderRow) {
      const path = folderRow.dataset.folderPath || '';
      return path ? { ariaLabel: 'Vault actions', items: buildFolderMenu(path) } : 'suppress';
    }
    if (target.closest?.('.sidebar-tree')) {
      return { ariaLabel: 'Vault actions', items: buildVaultMenu() };
    }
    return 'suppress';
  });

  const showTree = !hasSearch;

  return (
    <div
      data-region="sidebar"
      className={`sidebar w-full border-r border-[var(--nb-border)] bg-panel flex flex-col h-full select-none ${
        dragOverFolder === '' ? 'ring-1 ring-inset ring-brand-400/60' : ''
      }`}

    >
      {/* App Header */}
      <div className="sidebar-header p-4 border-b border-[var(--nb-border)] flex items-center justify-between">
        <div className="flex items-center gap-2.5 min-w-0">
          <img
            src={getAppIcon(appIcon, themeMode)}
            alt="Prism logo"
            className="w-[38px] h-[38px] shrink-0 object-contain"
          />
          {statusText.trim() && <SidebarClock statusText={statusText} />}
        </div>
        <div className="flex items-center gap-1 shrink-0">
          <PrismButton
            onClick={onCollapse}
            size="sm"
            className="sidebar-toolbar-button text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] hover:bg-[var(--nb-card)] p-1.5 rounded-lg transition-colors border border-transparent hover:border-[var(--nb-border)]"
            title="Collapse sidebar"
            aria-label="Collapse sidebar"
            icon={<PanelLeftClose className="w-4 h-4" />}
          />
          <JobsButton />
          <PrismButton
            onClick={onOpenSettings}
            size="sm"
            className="sidebar-toolbar-button text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] hover:bg-[var(--nb-card)] p-1.5 rounded-lg transition-colors border border-transparent hover:border-[var(--nb-border)] relative"
            title="Open Settings"
            aria-label="Open Settings"
            icon={<Settings className="w-4 h-4" />}
          />
        </div>
      </div>

      {/* Note Folder Info & Actions */}
      <div className="p-3 bg-[var(--nb-card)] border-b border-[var(--nb-border)] space-y-2">
        <div className="flex items-center justify-between">
          <span className="ui-accent text-xs font-semibold text-[var(--nb-secondary)] uppercase tracking-wider"><span className="sidebar-secondary-label">Prism </span>Location</span>
          <PrismButton 
            onClick={onSelectVault}
            aria-label="Change vault folder"
            className="sidebar-pill-button gloss-text-button text-xs font-semibold text-[var(--nb-focus)] hover:text-[var(--nb-focus)] transition-colors flex items-center gap-1"
            icon={<FolderOpen className="w-3 h-3" />}
          >
            <span className="sidebar-secondary-label">Change</span>
          </PrismButton>
        </div>

        {vaultPath ? (
          <div 
            className="text-xs bg-[var(--nb-card)] border border-[var(--nb-border)] rounded px-2.5 py-1.5 text-[var(--nb-secondary)] font-mono truncate cursor-pointer hover:border-[var(--nb-border)] hover:text-[var(--nb-secondary)] transition-colors flex items-center gap-1.5"
            onClick={onSelectVault}
            aria-label="Change vault folder"
            title={vaultPath}
          >
            <ChevronRight className="w-3 h-3 text-[var(--nb-secondary)] shrink-0" />
            <span className="truncate">{vaultPath}</span>
          </div>
        ) : (
          <PrismButton 
            onClick={onSelectVault}
            aria-label="Connect note folder"
            className="sidebar-pill-button gloss-text-button w-full text-left text-xs bg-brand-950/30 hover:bg-brand-950/50 border border-brand-900/50 text-[var(--nb-focus)] rounded px-3 py-2 flex items-center justify-center gap-1.5 transition-all font-medium"
            style={{ width: '100%', justifyContent: 'center' }}
            icon={<FolderOpen className="w-4 h-4" />}
          >
            Connect Note Folder
          </PrismButton>
        )}

        {/* Quick Sync / Ingestion controls */}
        {vaultPath && (
          <div className="flex gap-2 pt-1">
            <PrismButton
              onClick={onRefresh}
              size="sm"
              className="sidebar-toolbar-button flex-1 bg-[var(--nb-card)] hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] border border-[var(--nb-border)] rounded p-1.5 flex items-center justify-center transition-colors"
              style={{ flex: 1 }}
              title="Sync / Refresh Notes"
              aria-label="Sync / Refresh Notes"
              icon={<RefreshCw className="w-4 h-4" />}
            />
            <PrismButton
              onClick={toggleLogs}
              size="sm"
              className="sidebar-toolbar-button flex-1 bg-[var(--nb-card)] hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-[var(--nb-focus)] border border-[var(--nb-border)] rounded p-1.5 flex items-center justify-center transition-colors relative"
              style={{ flex: 1 }}
              title="Open / close ingestion logs"
              aria-label="Open / close ingestion logs"
              icon={<TerminalSquare className="w-4 h-4" />}
            >
              {/* Status dot mirrors the logs window's progress-bar color:
                  emerald = completed, rose = error, orange = ingesting, slate = idle */}
              <span
                className={`absolute top-0.5 right-1.5 w-2 h-2 rounded-full border border-[var(--nb-border)] ${
                  progress.status === 'completed'
                    ? 'bg-emerald-400'
                    : progress.status === 'error'
                      ? 'bg-rose-400'
                      : progress.status === 'ingesting'
                        ? 'bg-brand-400 animate-pulse'
                        : 'bg-[var(--nb-card)]'
                }`}
              />
            </PrismButton>
            <PrismButton
              onClick={onRunIngest}
              disabled={isIngesting}
              size="sm"
              className="sidebar-toolbar-button flex-1 bg-surface hover:bg-surface-hover text-text-body disabled:bg-surface disabled:text-text-muted border border-border rounded p-1.5 flex items-center justify-center transition-colors"
              style={{ flex: 1 }}
              title={isIngesting ? "Importing..." : "Import content"}
              aria-label={isIngesting ? "Importing content" : "Import content"}
              icon={isIngesting ? <PrismSpinner size="sm" /> : <Play className="w-4 h-4 fill-current text-text-body" filled />}
            />
            <div className="relative flex-1 flex" ref={researchMenuRef}>
              <PrismButton
                onClick={() => setResearchMenuOpen((open) => !open)}
                size="sm"
                className="sidebar-toolbar-button flex-1 bg-[var(--nb-card)] hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-[var(--nb-focus)] border border-[var(--nb-border)] rounded p-1.5 flex items-center justify-center transition-colors"
                style={{ flex: 1, width: '100%' }}
                title="Research (quick or deep)"
                aria-label="Research"
                aria-haspopup="menu"
                aria-expanded={researchMenuOpen}
                icon={<Telescope className="w-4 h-4" />}
              />
              {researchMenuOpen && createPortal(
                <div
                  ref={researchMenuBodyRef}
                  className="gloss-dropdown-surface"
                  role="menu"
                  aria-label="Research options"
                  style={{ position: 'fixed', left: researchMenuPos.left, top: researchMenuPos.top, zIndex: 400 }}
                >
                  <PrismButton
                    role="menuitem"
                    onClick={() => {
                      setResearchMenuOpen(false);
                      // The popup returns the focus to the button.
                      researchMenuRef.current?.querySelector('button')?.focus();
                      onResearch?.('discover');
                    }}
                    className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
                    style={{ width: '100%', justifyContent: 'flex-start' }}
                    icon={<Search className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
                  >
                    Quick research
                  </PrismButton>
                  <PrismButton
                    role="menuitem"
                    onClick={() => {
                      setResearchMenuOpen(false);
                      researchMenuRef.current?.querySelector('button')?.focus();
                      onResearch?.('deep');
                    }}
                    className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
                    style={{ width: '100%', justifyContent: 'flex-start' }}
                    icon={<Telescope className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
                  >
                    Deep research
                  </PrismButton>
                </div>,
                document.body,
              )}
            </div>
          </div>
        )}
      </div>

      {/* Note Search & Creation */}
      <div className={`p-3 flex gap-2 ${showGraphAction ? '' : 'border-b'} border-[var(--nb-border)]`}>
        <div
          className="sidebar-note-search relative flex-1 min-w-0"
          onKeyDown={(e) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing) { e.preventDefault(); void runTraceSearch(); } }}
        >
          <Search className="sidebar-note-search__icon w-4 h-4 text-[var(--nb-secondary)] absolute left-2.5 top-1/2 -translate-y-1/2 z-10" />
          <PrismInput
            aria-label="Search notes"
            placeholder="Search notes..."
            value={search}
            onValueChange={setSearch}
            className={gloss
              ? 'sidebar-note-search__input w-full text-xs text-[var(--nb-secondary)] focus:outline-none'
              : 'w-full bg-[var(--nb-card)] hover:bg-[var(--nb-card)] border border-border focus:border-[var(--nb-border)] text-xs rounded-lg pl-8 pr-2.5 py-1.5 text-[var(--nb-secondary)] focus:outline-none transition-colors'}
          />
        </div>
        {/* Single + button: dropdown between New Note and New Folder */}
        <div className="relative" ref={createMenuRef}>
          <PrismButton
            onClick={() => setCreateMenuOpen((o) => !o)}
            disabled={!vaultPath}
            size="sm"
            className="bg-brand-500/10 hover:bg-brand-500/20 disabled:opacity-30 disabled:pointer-events-none text-[var(--nb-focus)] border border-brand-500/20 px-2 rounded-lg transition-all flex items-center justify-center h-full"
            title="Create"
            aria-label="Create note or folder"
            aria-expanded={createMenuOpen}
            aria-haspopup="menu"
            icon={<Plus className="w-4.5 h-4.5" filled={createMenuOpen} />}
          />
          {createMenuOpen && vaultPath && createPortal(
            <div
              ref={createMenuBodyRef}
              className="gloss-dropdown-surface"
              role="menu"
              aria-label="Create"
              style={{ position: 'fixed', left: createMenuPos.left, top: createMenuPos.top, zIndex: 400 }}
            >
              <PrismButton
                role="menuitem"
                onClick={() => {
                  setCreateMenuOpen(false);
                  onNewNote();
                }}
                className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
                style={{ width: '100%', justifyContent: 'flex-start' }}
                icon={<FileText className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
              >
                New Note
              </PrismButton>
              <PrismButton
                role="menuitem"
                onClick={() => {
                  setCreateMenuOpen(false);
                  onNewFolder();
                }}
                className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
                style={{ width: '100%', justifyContent: 'flex-start' }}
                icon={<FolderPlus className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
              >
                New Folder
              </PrismButton>
            </div>,
            document.body,
          )}
        </div>
      </div>

      {showGraphAction && (
        <div className="sidebar-search-graph-row">
          <button
            type="button"
            className="sidebar-search-graph-action"
            onClick={handleShowInGraph}
          >
            <Network className="w-3.5 h-3.5" aria-hidden="true" />
            <span>Show in graph</span>
          </button>
        </div>
      )}

      {/* Streaming vault index progress / failure status */}
      {indexing && (indexing.active || indexing.error) && (
        <div
          className="sidebar-index-status"
          data-sidebar-index-status=""
          data-sidebar-index-phase={indexing.phase}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {indexing.error ? (
              <>
                <span className="sidebar-index-status__error">Index failed: {indexing.error}</span>
                <button type="button" className="sidebar-index-status__retry" onClick={onRefresh}>Retry</button>
              </>
            ) : (
              <>
                <PrismSpinner size="sm" />
                <span className="sidebar-index-status__text">
                  {indexing.phase === 'scanning'
                    ? 'Scanning vault…'
                    : indexing.phase === 'cleaning'
                      ? 'Finalizing index…'
                      : indexing.phase === 'linking'
                        ? `Linking notes… ${indexing.processed.toLocaleString()} / ${indexing.total.toLocaleString()}`
                        : `Indexing notes… ${indexing.processed.toLocaleString()}${indexing.total ? ` / ${indexing.total.toLocaleString()}` : ''}`}
                </span>
              </>
            )}
          </div>
          {indexing.active && indexing.phase === 'indexing' && indexing.total > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span style={{ width: `${Math.min(100, Math.round((indexing.processed / indexing.total) * 100))}%` }} />
            </div>
          )}
        </div>
      )}

      {/* Background embedding progress (keeps running after the splash) */}
      {embeddingProgress && embeddingProgress.state !== 'idle' && (
        <div
          className="sidebar-index-status"
          data-embedding-progress={embeddingProgress.state}
          data-embedded-notes={embeddingProgress.embeddedNotes}
          data-total-notes={embeddingProgress.totalNotes}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {embeddingProgress.state === 'running' && <PrismSpinner size="sm" />}
            <span className="sidebar-index-status__text">
              {embeddingProgress.state === 'running'
                ? `Embedding notes… ${embeddingProgress.embeddedNotes.toLocaleString()} / ${embeddingProgress.totalNotes.toLocaleString()}${embeddingProgress.failedNotes ? ` · ${embeddingProgress.failedNotes} failed` : ''}`
                : embeddingProgress.state === 'paused'
                  ? `Embeddings paused${embeddingProgress.reason ? `: ${embeddingProgress.reason}` : ''}`
                  : `Embeddings unavailable${embeddingProgress.reason ? `: ${embeddingProgress.reason}` : ''}`}
            </span>
          </div>
          {embeddingProgress.state === 'running' && embeddingProgress.totalNotes > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span
                style={{
                  width: `${Math.min(100, Math.round((embeddingProgress.embeddedNotes / embeddingProgress.totalNotes) * 100))}%`,
                }}
              />
            </div>
          )}
        </div>
      )}

      {/* Index maintenance progress (deferred indexes, backfills, reconciliation) */}
      {indexMaintenanceProgress && indexMaintenanceProgress.state !== 'done' && (
        <div
          className="sidebar-index-status"
          data-index-maintenance-progress={indexMaintenanceProgress.state}
          data-stage={indexMaintenanceProgress.stage}
          data-done={indexMaintenanceProgress.done}
          data-total={indexMaintenanceProgress.total}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {indexMaintenanceProgress.state === 'running' && <PrismSpinner size="sm" />}
            <span className="sidebar-index-status__text">
              {indexMaintenanceProgress.state === 'failed'
                ? `Index maintenance failed (${indexMaintenanceProgress.stage})${indexMaintenanceProgress.message ? `: ${indexMaintenanceProgress.message}` : ''}`
                : `Index maintenance · ${indexMaintenanceProgress.stage} ${indexMaintenanceProgress.done.toLocaleString()} / ${indexMaintenanceProgress.total.toLocaleString()}`}
            </span>
          </div>
          {indexMaintenanceProgress.state === 'running' && indexMaintenanceProgress.total > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span
                style={{
                  width: `${Math.min(100, Math.round((indexMaintenanceProgress.done / indexMaintenanceProgress.total) * 100))}%`,
                }}
              />
            </div>
          )}
        </div>
      )}

      {/* Notebook Sources: active notebook summary beside the tree */}
      {sourceChooserMode && (
        <section
          className="sidebar-notebook-sources"
          data-notebook-sources=""
          tabIndex={-1}
          aria-label="Notebook sources"
        >
          <div className="sidebar-notebook-sources__head">
            <BookOpen size={14} aria-hidden="true" />
            <span className="sidebar-notebook-sources__label">
              {notebookTitle || 'Notebook'} · {notebookSourceCount} {notebookSourceCount === 1 ? 'source' : 'sources'}
            </span>
          </div>
        </section>
      )}

      {/* Notes List */}
      <div
        ref={treeScrollRef}
        data-virtualized={useVirtualTree ? 'true' : undefined}
        className={`sidebar-tree flex-1 min-h-0 overflow-y-auto overflow-x-hidden p-2 ${useVirtualTree ? '' : 'space-y-1'}`}
      >
        {notes.length === 0 && folders.length === 0 ? (
          <div className="text-center text-xs text-[var(--nb-secondary)] py-8">
            {vaultPath
              ? indexing?.active
                ? 'Notes will appear here as indexing progresses.'
                : indexing?.error
                  ? 'The vault index failed. Use Retry above.'
                  : search
                    ? 'No notes match your search.'
                    : 'No notes found. Create a new one!'
              : 'Connect folder to load notes.'}
          </div>
        ) : showTree ? (
          themeStyle === 'gloss' ? (
            <VaultBranchedTree
              rootNotes={rootNotes}
              folders={folders}
              collapsed={collapsed}
              activeNote={activeNote}
              draggingPath={draggingPath}
              dragOverFolder={dragOverFolder}
              suppressClickRef={suppressClickRef}
              onToggleFolder={toggleFolder}
              onSelectFolder={onSelectFolder}
              onSelectNote={onSelectNote}
              onOpenNote={onOpenNote}
              onNoteMenu={openNoteMenu}
              onDeleteFolder={onDeleteFolder}
              onDeleteNote={onDeleteNote}
              onRenameNote={onRenameNote}
              startPointerDrag={startPointerDrag}
              sourceChooserMode={sourceChooserMode}
              selectedSourceIds={selectedSourceIds}
              sourceIdByPath={sourceIdByPath}
              selectedSourcePaths={selectedSourcePaths}
              onToggleNoteSource={onToggleNoteSource}
              isNoteSourceSelected={isNoteSourceSelected}
              folderSourceState={(folder) => folderSourceState(folder as FolderNode)}
              onToggleFolderSources={(folder, checked) => toggleFolderSources(folder as FolderNode, checked)}
              highlightedSourcePaths={normalizedHighlighted}
              folderNextOffsets={folderNextOffsets}
              folderLoading={folderLoading}
              onLoadMoreNotes={onLoadMoreNotes}
            />
          ) : useVirtualTree ? (
            <div
              data-virtual-tree="true"
              style={{ position: 'relative', height: flatRows.length * SIDEBAR_ROW_HEIGHT }}
            >
              <RowsInWindow rowWindow={rowWindow} rows={flatRows} render={renderVirtualRow} />
            </div>
          ) : (
            <>
              {rootNotes.map((note) => renderNote(note, 0))}
              {folders.map((folder) => renderFolder(folder, 0))}
            </>
          )
        ) : searchResults.length === 0 ? (
          <div className="text-center text-xs text-[var(--nb-secondary)] py-8">
            {activeSearchError || activeSearchResult?.degraded || (!activeSearchResult ? 'Searching…' : 'No notes match your search.')}
          </div>
        ) : (
          <>
            {activeSearchResult?.degraded && <p className="px-2 py-1 text-xs text-amber-300" role="status">{activeSearchResult.degraded}</p>}
            {searchResults.map(({ note, hit }) => renderNote(note, 0, hit))}
            {activeSearchResult?.nextOffset != null && <button disabled={loadingMore} className="w-full p-2 text-xs underline" onClick={() => {
              const parsed = parsedSearchRef.current;
              const revision = searchRevision.current;
              const key = `${parsed.text}\u0000${parsed.tag ?? ''}`;
              setLoadingMore(true);
              void knowledge.search(parsed.text, activeSearchResult.nextOffset!, searchTraceId.current, { tag: parsed.tag, mode: searchModeRef.current, requestGroup: 'sidebar' }).then(page => {
                if (revision === searchRevision.current) setSearchResponse(previous => previous && previous.key === key ? { key, page: { ...page, items: [...previous.page.items, ...page.items] } } : { key, page });
              }).catch(e => {if (revision === searchRevision.current && !isCancelledSearch(e)) setSearchError({ key, message: String((e as Error)?.message ?? e) });}).finally(() => {if (revision === searchRevision.current) setLoadingMore(false);});
            }}>Load more results</button>}
          </>
        )}
      </div>

      {/* Web Sources attached to the active notebook (Discover / Deep Research) */}
      {sourceChooserMode && webSources.length > 0 && (
        <section className="sidebar-web-sources" data-web-sources="" aria-label="Web sources">
          <button
            type="button"
            className="sidebar-web-sources__toggle"
            aria-expanded={webSourcesOpen}
            onClick={() => setWebSourcesOpen(open => !open)}
          >
            <ChevronRight
              className={`sidebar-web-sources__chevron ${webSourcesOpen ? 'rotate-90' : ''}`}
              size={13}
              aria-hidden="true"
            />
            <Globe className="sidebar-web-sources__icon" size={14} aria-hidden="true" />
            <span>Web Sources ({webSources.length})</span>
          </button>
          {webSourcesOpen && (
            <ul className="sidebar-web-sources__list">
              {webSources.map(source => (
                <li key={source.id} className="sidebar-web-source" data-web-source-id={source.id}>
                  <button
                    type="button"
                    className="sidebar-web-source__open"
                    onClick={() => void openWebSourcePreview(source)}
                    disabled={webPreviewBusy === source.id}
                    title={source.url ?? source.title}
                  >
                    <Globe className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                    <span className="sidebar-web-source__title">{source.title}</span>
                    <span className="study-source-badge">Web</span>
                  </button>
                  <button
                    type="button"
                    className="sidebar-web-source__remove"
                    aria-label={`Remove ${source.title} from notebook`}
                    title="Remove from notebook"
                    onClick={() => onRemoveNotebookSource?.(source.id)}
                  >
                    <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      <dialog
        ref={webPreviewDialog}
        className="sidebar-web-preview-dialog"
        aria-labelledby="sidebar-web-preview-title"
        onCancel={(event) => {
          event.preventDefault();
          setWebPreview(null);
        }}
        onClose={() => setWebPreview(null)}
      >
        {webPreview && (
          <>
            <header className="sidebar-web-preview-dialog__head">
              <h2 id="sidebar-web-preview-title">
                <Globe size={16} aria-hidden="true" />
                <span>{webPreview.title}</span>
              </h2>
              <button
                type="button"
                className="sidebar-web-preview-dialog__close"
                aria-label="Close web source preview"
                title="Close"
                onClick={() => setWebPreview(null)}
              >
                <X size={15} aria-hidden="true" />
              </button>
            </header>
            {webPreview.url && (
              <a className="sidebar-web-preview-dialog__url" href={webPreview.url} target="_blank" rel="noreferrer noopener">
                {webPreview.url}
              </a>
            )}
            <pre className="sidebar-web-preview-dialog__body">{webPreview.text || 'Preview is unavailable.'}</pre>
          </>
        )}
      </dialog>
    </div>
  );
};
