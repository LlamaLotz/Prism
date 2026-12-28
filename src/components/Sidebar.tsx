import { JobsButton } from './RuntimeActivity';
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  Folder, FolderOpen, FolderPlus, FolderMinus, Plus, Search, FileText, Trash2, Edit3, Pin,
  RefreshCw, Settings, ChevronRight, Play, PanelLeftClose,
  TerminalSquare, Pencil, MoreHorizontal, Network, Columns2, BookOpen, Copy, Link2, FilePlus,
  Globe, Telescope, X,
} from './icons';
import { listen } from '@tauri-apps/api/event';
import { parseTagSearch } from '../utils/tagSearch';
import { copyText } from '../utils/clipboard';
import { appController } from '../services/appController';
import { NoteFile, tauriAPI, type FolderEntry, type PinEntry, type NotebookWebSource, type NotebookWebSourcePreview } from '../types';
import { useIngestion } from '../services/ingestionStore';
import { knowledge, type SearchHit, type SearchPage } from '../services/knowledge';
import type { Collection } from '../services/study';
import { getAppIcon } from '../services/appIcon';
import { VaultBranchedTree } from './VaultBranchedTree';
import { SourceChooserCheckbox } from './SourceChooserCheckbox';
import { traceRuntime } from '../services/traceRuntime';
import { normalizeNoteSourceId, normalizeSourceId, normalizeSourcePath } from '../utils/sourcePaths';
import { PrismButton, PrismInput, PrismSpinner, useGlisseTheme } from './glisse';
import { openContextMenu, useContextMenu, type ContextMenuEntry } from '../services/contextMenuBus';

interface SidebarProps {
  notes: NoteFile[];
  /** Every folder under the vault (POSIX-style relative paths), including
   *  empty ones — used to render folders that hold no notes yet. */
  folders: string[];
  /** Large vaults load notes/folders in pages from SQLite instead of props. */
  largeVaultMode?: boolean;
  /** Incremented when the vault index changes while in large-vault mode. */
  vaultRevision?: number;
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
  /** Opens the Notebook Research panel from the top toolbar (Discover / Deep Research). */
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
  /** Increment to expand the sidebar and focus the Notebook Sources bar. */
  sourcesReveal?: number | null;
}

/** A single folder in the sidebar tree. */
interface FolderNode {
  name: string;
  /** POSIX-style relative path of this folder (e.g. `Projects/Book`). */
  relativePath: string;
  children: FolderNode[];
  notes: NoteFile[];
}

const EXPANDED_KEY = 'prism_expanded_folders';

function countNotes(folder: FolderNode): number {
  return folder.notes.length + folder.children.reduce((n, c) => n + countNotes(c), 0);
}

/** Groups notes into a nested folder tree. `onDiskFolders` (POSIX-style
 *  relative paths, incl. empty ones) seed the tree first so folders without
 *  any notes still render; notes are then dropped into their folder chain.
 *  Notes sitting directly in the vault root come back as `rootNotes`. */
function buildFolderTree(
  notes: NoteFile[],
  onDiskFolders: string[]
): { rootNotes: NoteFile[]; folders: FolderNode[] } {
  const folderMap = new Map<string, FolderNode>();
  const rootNotes: NoteFile[] = [];

  // Create a node for a folder path (and every ancestor), returning it.
  const ensureFolder = (path: string): FolderNode => {
    let node = folderMap.get(path);
    if (node) return node;
    const slashIdx = path.lastIndexOf('/');
    const name = slashIdx >= 0 ? path.slice(slashIdx + 1) : path;
    node = { name, relativePath: path, children: [], notes: [] };
    folderMap.set(path, node);
    if (slashIdx >= 0) {
      ensureFolder(path.slice(0, slashIdx)).children.push(node);
    }
    return node;
  };

  // 1. Seed folders straight from disk (empty folders included).
  for (const f of onDiskFolders) {
    ensureFolder(f);
  }

  // 2. Drop each note into its folder chain.
  for (const note of notes) {
    const rel = note.relativePath.replace(/\\/g, '/');
    const parts = rel.split('/').filter(Boolean);
    const fileName = parts.pop();
    if (!fileName) continue;
    // No folder segments left after the filename → the note sits directly in
    // the vault root (e.g. `relativePath === "note.md"`).
    if (parts.length === 0) {
      rootNotes.push(note);
      continue;
    }
    ensureFolder(parts.join('/')).notes.push(note);
  }

  const folders = Array.from(folderMap.values())
    .filter((f) => !f.relativePath.includes('/'))
    .sort((a, b) => a.name.localeCompare(b.name));

  // Nested children were pushed in discovery order; sort them for a stable UI.
  const sortRecursive = (f: FolderNode) => {
    f.children.sort((a, b) => a.name.localeCompare(b.name));
    f.children.forEach(sortRecursive);
  };
  folders.forEach(sortRecursive);

  return { rootNotes, folders };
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

/** IntersectionObserver sentinel used by the paged sidebar tree: as the end of
 *  a loaded page scrolls into view, the next page is fetched automatically. */
const PagedLoadMoreSentinel: React.FC<{
  hasMore: boolean;
  loading: boolean;
  onLoadMore: () => void;
}> = ({ hasMore, loading, onLoadMore }) => {
  const sentinelRef = useRef<HTMLDivElement | null>(null);
  const onLoadMoreRef = useRef(onLoadMore);
  onLoadMoreRef.current = onLoadMore;
  useEffect(() => {
    if (!hasMore || loading) return;
    const el = sentinelRef.current;
    if (!el) return;
    if (typeof IntersectionObserver === 'undefined') {
      onLoadMoreRef.current();
      return;
    }
    const root = el.closest('.sidebar-tree') as Element | null;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          observer.disconnect();
          onLoadMoreRef.current();
        }
      },
      { root, rootMargin: '500px 0px', threshold: 0 },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [hasMore, loading]);
  if (!hasMore && !loading) return null;
  return (
    <div
      ref={sentinelRef}
      data-paged-load-sentinel=""
      aria-hidden="true"
      className="px-3 py-1.5 text-[11px] text-[var(--nb-secondary)]"
    >
      {loading ? 'Loading…' : ''}
    </div>
  );
};

export const Sidebar: React.FC<SidebarProps> = ({
  notes,
  folders: foldersProp,
  largeVaultMode = false,
  reveal, onSelectFolder,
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
  sourcesReveal = null,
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

  // ---- Large-vault paged tree -------------------------------------------
  // When the vault exceeds the in-memory threshold the parent passes
  // `largeVaultMode`; instead of rendering the full props list we page through
  // SQLite (`list_folders` / `list_notes`) and expand folders on demand.
  const PAGED_NOTES_PER_PAGE = 100;
  interface PagedFolderState {
    folders: FolderEntry[];
    notes: NoteFile[];
    nextCursor: string | null;
    loaded: boolean;
    loading: boolean;
    loadingMore: boolean;
  }
  const [pagedRootFolders, setPagedRootFolders] = useState<FolderEntry[]>([]);
  const [pagedRootNotes, setPagedRootNotes] = useState<NoteFile[]>([]);
  const [pagedRootCursor, setPagedRootCursor] = useState<string | null>(null);
  const [pagedRootLoading, setPagedRootLoading] = useState(false);
  const [pagedRootLoadingMore, setPagedRootLoadingMore] = useState(false);
  const [pagedFolders, setPagedFolders] = useState<Record<string, PagedFolderState>>({});
  const [pagedExpanded, setPagedExpanded] = useState<Set<string>>(new Set());
  const [liveIndexing, setLiveIndexing] = useState<SidebarProps['indexing']>(null);
  const lastPagedBumpRef = useRef(0);
  const sidebarIndexing = liveIndexing ?? indexing;
  const [pinnedItems, setPinnedItems] = useState<PinEntry[]>([]);
  const loadPins = async () => {
    try {
      const pins = await tauriAPI.listPins();
      const list = Array.isArray(pins) ? pins : [];
      setPinnedItems(list);
      for (const entry of list) {
        if (entry.kind === 'note') pagedNoteIndexRef.current.set(entry.note.path, entry.note);
      }
    } catch {
      setPinnedItems([]);
    }
  };
  useEffect(() => {
    if (!vaultPath) {
      setPinnedItems([]);
      return;
    }
    void loadPins();
    const onChanged = () => { void loadPins(); };
    window.addEventListener('prism-vault-changed', onChanged);
    return () => window.removeEventListener('prism-vault-changed', onChanged);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vaultPath, largeVaultMode]);
  const pinnedNotePaths = useMemo(
    () => new Set(pinnedItems.filter((item): item is Extract<PinEntry, { kind: 'note' }> => item.kind === 'note').map((item) => item.note.path)),
    [pinnedItems],
  );
  const pinnedFolderPaths = useMemo(
    () => new Set(pinnedItems.filter((item): item is Extract<PinEntry, { kind: 'folder' }> => item.kind === 'folder').map((item) => item.folder.path)),
    [pinnedItems],
  );
  const togglePin = async (kind: 'note' | 'folder', path: string, pinned: boolean) => {
    try {
      await tauriAPI.setPin(kind, path, pinned);
      await loadPins();
    } catch (err) {
      console.error('Failed to update pin:', err);
    }
  };
  const pagedExpandedRef = useRef(pagedExpanded);
  pagedExpandedRef.current = pagedExpanded;
  const pagedFoldersRef = useRef(pagedFolders);
  pagedFoldersRef.current = pagedFolders;
  const pagedRootNotesRef = useRef(pagedRootNotes);
  pagedRootNotesRef.current = pagedRootNotes;
  const pagedVaultRef = useRef(vaultPath);
  pagedVaultRef.current = vaultPath;
  const largeVaultModeRef = useRef(largeVaultMode);
  largeVaultModeRef.current = largeVaultMode;
  const reconcileSeqRef = useRef(0);
  const reconcileTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pinsTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pagedNoteIndexRef = useRef<Map<string, NoteFile>>(new Map());
  const [pagedSearchNotes, setPagedSearchNotes] = useState<Map<string, NoteFile>>(new Map());
  const registerPagedNotes = (items: NoteFile[]) => {
    for (const note of items) pagedNoteIndexRef.current.set(note.path, note);
  };

  // Fetches a bounded number of keyset pages (at most `maxCount` notes) so a
  // background reconcile can refresh already-loaded rows without dropping
  // scroll position or collapsing the tree.
  const fetchPagedNotes = async (
    base: { parentFolder?: string; folder?: string },
    targetCount: number,
    maxCount = 2000,
  ) => {
    const target = Math.max(PAGED_NOTES_PER_PAGE, Math.min(targetCount, maxCount));
    const items: NoteFile[] = [];
    let cursor: string | null = null;
    let nextCursor: string | null = null;
    while (items.length < target) {
      const page = await tauriAPI.listNotes({
        ...base,
        limit: PAGED_NOTES_PER_PAGE,
        cursor,
        sort: 'title',
      });
      items.push(...page.items);
      nextCursor = page.nextCursor;
      if (!nextCursor || page.items.length === 0) break;
      cursor = nextCursor;
    }
    const seen = new Set<string>();
    const unique = items.filter((note) => {
      if (seen.has(note.path)) return false;
      seen.add(note.path);
      return true;
    });
    return { items: unique, nextCursor };
  };

  const loadPagedRoot = async (append = false, cursor?: string | null) => {
    if (append) {
      setPagedRootLoadingMore(true);
      try {
        const notePage = await tauriAPI.listNotes({
          parentFolder: '',
          limit: PAGED_NOTES_PER_PAGE,
          cursor: cursor ?? null,
          sort: 'title',
        });
        registerPagedNotes(notePage.items);
        setPagedRootNotes((prev) => {
          const seen = new Set(prev.map((n) => n.path));
          return [...prev, ...notePage.items.filter((n) => !seen.has(n.path))];
        });
        setPagedRootCursor(notePage.nextCursor);
      } catch (err) {
        console.error('Failed to load more root notes:', err);
      } finally {
        setPagedRootLoadingMore(false);
      }
      return;
    }
    setPagedRootLoading(true);
    // Folders first so the top of the sidebar is useful immediately.
    try {
      const foldersPage = await tauriAPI.listFolders({ parent: null });
      setPagedRootFolders(foldersPage.items);
    } catch (err) {
      console.error('Failed to load paged root folders:', err);
    }
    try {
      const notePage = await tauriAPI.listNotes({
        parentFolder: '',
        limit: PAGED_NOTES_PER_PAGE,
        cursor: null,
        sort: 'title',
      });
      registerPagedNotes(notePage.items);
      setPagedRootNotes(notePage.items);
      setPagedRootCursor(notePage.nextCursor);
    } catch (err) {
      console.error('Failed to load paged root notes:', err);
    } finally {
      setPagedRootLoading(false);
    }
  };
  const loadPagedFolder = async (
    folder: string,
    cursor?: string | null,
    append = false,
  ) => {
    if (append) {
      setPagedFolders((prev) => {
        const current = prev[folder];
        if (!current) return prev;
        return { ...prev, [folder]: { ...current, loadingMore: true } };
      });
      try {
        const notePage = await tauriAPI.listNotes({
          parentFolder: folder,
          limit: PAGED_NOTES_PER_PAGE,
          cursor: cursor ?? null,
          sort: 'title',
        });
        registerPagedNotes(notePage.items);
        setPagedFolders((prev) => {
          const current = prev[folder];
          const baseNotes = current ? current.notes : [];
          const seen = new Set(baseNotes.map((n) => n.path));
          return {
            ...prev,
            [folder]: {
              folders: current?.folders ?? [],
              notes: [...baseNotes, ...notePage.items.filter((n) => !seen.has(n.path))],
              nextCursor: notePage.nextCursor,
              loaded: true,
              loading: false,
              loadingMore: false,
            },
          };
        });
      } catch (err) {
        console.error('Failed to load more paged folder notes:', folder, err);
        setPagedFolders((prev) => {
          const current = prev[folder];
          if (!current) return prev;
          return { ...prev, [folder]: { ...current, loadingMore: false } };
        });
      }
      return;
    }
    setPagedFolders((prev) => ({
      ...prev,
      [folder]: {
        folders: prev[folder]?.folders ?? [],
        notes: prev[folder]?.notes ?? [],
        nextCursor: prev[folder]?.nextCursor ?? null,
        loaded: false,
        loading: true,
        loadingMore: false,
      },
    }));
    let childFolders: FolderEntry[] = [];
    try {
      // Child folders are fetched and shown before note pages.
      const folderPage = await tauriAPI.listFolders({ parent: folder });
      childFolders = folderPage.items;
      setPagedFolders((prev) => {
        const current = prev[folder];
        if (!current) return prev;
        return { ...prev, [folder]: { ...current, folders: childFolders } };
      });
    } catch (err) {
      console.error('Failed to load paged child folders:', folder, err);
    }
    try {
      // Direct children only: a folder's notes belong to that folder, never
      // its descendants (which render inside their own expanded folders).
      const notePage = await tauriAPI.listNotes({
        parentFolder: folder,
        limit: PAGED_NOTES_PER_PAGE,
        cursor: null,
        sort: 'title',
      });
      registerPagedNotes(notePage.items);
      setPagedFolders((prev) => {
        const current = prev[folder];
        return {
          ...prev,
          [folder]: {
            folders: current?.folders ?? childFolders,
            notes: notePage.items,
            nextCursor: notePage.nextCursor,
            loaded: true,
            loading: false,
            loadingMore: false,
          },
        };
      });
    } catch (err) {
      console.error('Failed to load paged folder:', folder, err);
      setPagedFolders((prev) => {
        const current = prev[folder];
        if (!current) return prev;
        return {
          ...prev,
          [folder]: { ...current, loaded: true, loading: false, loadingMore: false },
        };
      });
    }
  };
  const expandPagedFolder = (folder: string) => {
    const isExpanded = pagedExpandedRef.current.has(folder);
    if (isExpanded) {
      setPagedExpanded((prev) => {
        const next = new Set(prev);
        next.delete(folder);
        return next;
      });
      return;
    }
    setPagedExpanded((prev) => new Set(prev).add(folder));
    if (!pagedFoldersRef.current[folder]?.loaded) void loadPagedFolder(folder, null, false);
  };

  // In-place reconcile: refreshes folders/counts and the already-loaded pages
  // of root + expanded folders without clearing state or showing loading
  // placeholders, so indexing progress and external edits never flicker or
  // reset the scroll position.
  const reconcilePagedTree = async () => {
    if (!pagedVaultRef.current || !largeVaultModeRef.current) return;
    const vault = pagedVaultRef.current;
    const seq = ++reconcileSeqRef.current;
    const stale = () =>
      seq !== reconcileSeqRef.current || pagedVaultRef.current !== vault;
    try {
      const foldersPage = await tauriAPI.listFolders({ parent: null });
      const rootPage = await fetchPagedNotes(
        { parentFolder: '' },
        pagedRootNotesRef.current.length || PAGED_NOTES_PER_PAGE,
      );
      if (stale()) return;
      registerPagedNotes(rootPage.items);
      setPagedRootFolders(foldersPage.items);
      setPagedRootNotes(rootPage.items);
      setPagedRootCursor(rootPage.nextCursor);
    } catch (err) {
      console.error('Failed to reconcile paged root:', err);
    }
    const expanded = Array.from(pagedExpandedRef.current);
    for (const folder of expanded) {
      if (stale()) return;
      try {
        const foldersPage = await tauriAPI.listFolders({ parent: folder });
        const prev = pagedFoldersRef.current[folder];
        const notePage = await fetchPagedNotes(
          { parentFolder: folder },
          prev?.notes.length || PAGED_NOTES_PER_PAGE,
        );
        if (stale()) return;
        registerPagedNotes(notePage.items);
        setPagedFolders((current) => {
          const existing = current[folder];
          if (!existing) return current;
          return {
            ...current,
            [folder]: {
              ...existing,
              folders: foldersPage.items,
              notes: notePage.items,
              nextCursor: notePage.nextCursor,
              loaded: true,
              loading: false,
              loadingMore: false,
            },
          };
        });
      } catch (err) {
        console.error('Failed to reconcile paged folder:', folder, err);
      }
    }
  };
  const scheduleReconcile = (delay: number) => {
    if (reconcileTimerRef.current) clearTimeout(reconcileTimerRef.current);
    reconcileTimerRef.current = setTimeout(() => {
      reconcileTimerRef.current = null;
      void reconcilePagedTree();
    }, delay);
  };
  const schedulePinsReload = (delay: number) => {
    if (pinsTimerRef.current) clearTimeout(pinsTimerRef.current);
    pinsTimerRef.current = setTimeout(() => {
      pinsTimerRef.current = null;
      void loadPins();
    }, delay);
  };

  // Initial load and vault switch: reset paged state once, then load the root.
  useEffect(() => {
    if (!largeVaultMode || !vaultPath) return;
    reconcileSeqRef.current += 1;
    if (reconcileTimerRef.current) {
      clearTimeout(reconcileTimerRef.current);
      reconcileTimerRef.current = null;
    }
    if (pinsTimerRef.current) {
      clearTimeout(pinsTimerRef.current);
      pinsTimerRef.current = null;
    }
    setPagedFolders({});
    setPagedExpanded(new Set());
    pagedExpandedRef.current = new Set();
    setPagedRootFolders([]);
    setPagedRootNotes([]);
    setPagedRootCursor(null);
    setLiveIndexing(null);
    lastPagedBumpRef.current = 0;
    void loadPagedRoot(false);
    return () => {
      reconcileSeqRef.current += 1;
      if (reconcileTimerRef.current) {
        clearTimeout(reconcileTimerRef.current);
        reconcileTimerRef.current = null;
      }
      if (pinsTimerRef.current) {
        clearTimeout(pinsTimerRef.current);
        pinsTimerRef.current = null;
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [largeVaultMode, vaultPath]);

  // In large-vault mode the Sidebar owns index-progress/revision subscriptions
  // so those 500ms events never re-render the App (and its graph panes).
  // Progress patches the tree in place (throttled) instead of wiping pages.
  useEffect(() => {
    if (!largeVaultMode || !vaultPath) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const onVaultChanged = () => {
      scheduleReconcile(600);
    };
    window.addEventListener('prism-vault-changed', onVaultChanged);
    listen<{ vaultPath: string; phase: string; processed: number; total: number }>(
      'vault-index-progress',
      ({ payload }) => {
        if (disposed || !payload) return;
        const sameVault =
          payload.vaultPath === vaultPath ||
          normalizeSourcePath(payload.vaultPath) === normalizeSourcePath(vaultPath);
        if (!sameVault) return;
        const phase = payload.phase || 'indexing';
        const processed = Number(payload.processed) || 0;
        const total = Number(payload.total) || 0;
        setLiveIndexing({
          active: phase !== 'complete',
          phase,
          processed,
          total,
          error: null,
        });
        if (phase === 'complete') {
          lastPagedBumpRef.current = 0;
          scheduleReconcile(250);
          schedulePinsReload(250);
          return;
        }
        if (
          phase === 'indexing' &&
          (processed - lastPagedBumpRef.current >= 2000 || processed < lastPagedBumpRef.current)
        ) {
          lastPagedBumpRef.current = processed;
          scheduleReconcile(1200);
        }
      },
    )
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      window.removeEventListener('prism-vault-changed', onVaultChanged);
      unlisten?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [largeVaultMode, vaultPath]);

  useEffect(() => {
    if (!largeVaultMode || !reveal) return;
    const target = reveal.path.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    if (!target) return;
    const ancestors: string[] = [];
    let acc = '';
    for (const part of target.split('/').filter(Boolean)) {
      acc = acc ? `${acc}/${part}` : part;
      ancestors.push(acc);
    }
    setPagedExpanded((prev) => {
      const next = new Set(prev);
      let changed = false;
      for (const ancestor of ancestors) {
        if (!next.has(ancestor)) {
          next.add(ancestor);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
    for (const ancestor of ancestors) {
      const state = pagedFoldersRef.current[ancestor];
      if (!state?.loaded && !state?.loading) void loadPagedFolder(ancestor, null, false);
    }
    const timer = window.setTimeout(() => {
      document.querySelectorAll<HTMLElement>('[data-folder-path]').forEach((el) => {
        if (el.dataset.folderPath === reveal.path) {
          el.scrollIntoView({ block: 'nearest' });
          el.focus();
        }
      });
    }, 200);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [largeVaultMode, reveal?.ts]);
  useEffect(()=>{if(!reveal)return;setCollapsed(previous=>new Set([...previous].filter(path=>path!==reveal.path&&!reveal.path.startsWith(path+'/'))));requestAnimationFrame(()=>{document.querySelectorAll<HTMLElement>('[data-folder-path]').forEach(el=>{if(el.dataset.folderPath===reveal.path){el.scrollIntoView({block:'nearest'});el.focus();}});});},[reveal?.ts]);
  const toggleFolder = (relativePath: string) => {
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
  useEffect(() => {
    if (!largeVaultMode || !activeSearchResult) {
      setPagedSearchNotes(new Map());
      return;
    }
    const paths = Array.from(new Set(activeSearchResult.items.map((hit) => hit.path).filter(Boolean)));
    if (paths.length === 0) {
      setPagedSearchNotes(new Map());
      return;
    }
    let cancelled = false;
    tauriAPI
      .getNotesMetadata(paths)
      .then((metas) => {
        if (cancelled) return;
        setPagedSearchNotes(new Map(metas.map((meta) => [meta.path, meta])));
      })
      .catch((err) => {
        console.error('Failed to resolve search result metadata:', err);
      });
    return () => { cancelled = true; };
  }, [largeVaultMode, activeSearchResult]);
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
      void knowledge.search(parsed.text, 0, null, { tag: parsed.tag, mode: 'lexical' })
        .then(result => {
          if (!cancelled && revision === searchRevision.current) setSearchResponse({ key, page: result });
        })
        .catch(error => {
          if (!cancelled && revision === searchRevision.current) setSearchError({ key, message: String(error) });
        });
    }, 60);
    return () => { cancelled = true; clearTimeout(timer); };
  }, [search, notes]);
  const runTraceSearch = (): Promise<SearchPage | null> => {
    const parsed = parseTagSearch(search.trim());
    if (!parsed.text && !parsed.tag) return Promise.resolve(null);
    const key = `${parsed.text}\u0000${parsed.tag ?? ''}`;
    const revision = ++searchRevision.current;
    setSearchError(null);
    searchModeRef.current = 'hybrid';
    const traceId = traceRuntime.begin('search');
    searchTraceId.current = traceId;
    return knowledge.search(parsed.text, 0, traceId, { tag: parsed.tag, mode: 'hybrid' })
      .then(result => {
        if (revision === searchRevision.current) setSearchResponse({ key, page: result });
        return result;
      })
      .catch(error => {
        if (revision === searchRevision.current) setSearchError({ key, message: String(error) });
        return null;
      });
  };
  const searchResults = useMemo(() => {
    if (!hasSearch) return [];
    if (largeVaultMode) {
      return (activeSearchResult?.items ?? []).flatMap((hit, index) => {
        const note = pagedSearchNotes.get(hit.path);
        return note ? [{ note, hit, index }] : [];
      });
    }
    const byPath = new Map(notes.map(note => [note.path, note]));
    const byRelative = new Map(notes.map(note => [note.relativePath.replace(/\\/g, '/').toLowerCase(), note]));
    return (activeSearchResult?.items ?? []).flatMap((hit, index) => {
      const note = byPath.get(hit.path) ?? byRelative.get(String(hit.path).replace(/\\/g, '/').toLowerCase());
      return note ? [{ note, hit, index }] : [];
    });
  }, [notes, hasSearch, activeSearchResult, largeVaultMode, pagedSearchNotes]);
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
    () => buildFolderTree(notes, foldersProp),
    [notes, foldersProp]
  );
  // Pinned items are promoted to the pinned section at the top, so remove them
  // from their regular tree position (folder counts stay unchanged because the
  // full tree above is untouched; only the rendered tree is filtered).
  const filteredTree = useMemo(() => {
    const pinnedFolderNodes = new Map<string, FolderNode>();
    const filterNode = (node: FolderNode): FolderNode | null => {
      const filteredChildren = node.children
        .map(filterNode)
        .filter((child): child is FolderNode => Boolean(child));
      const filteredNode: FolderNode = {
        ...node,
        notes: node.notes.filter((note) => !pinnedNotePaths.has(note.path)),
        children: filteredChildren,
      };
      if (pinnedFolderPaths.has(node.relativePath)) {
        pinnedFolderNodes.set(node.relativePath, filteredNode);
        return null;
      }
      return filteredNode;
    };
    const visibleFolders = folders
      .map(filterNode)
      .filter((folder): folder is FolderNode => Boolean(folder));
    const visibleRootNotes = rootNotes.filter((note) => !pinnedNotePaths.has(note.path));
    return { visibleRootNotes, visibleFolders, pinnedFolderNodes };
  }, [rootNotes, folders, pinnedNotePaths, pinnedFolderPaths]);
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
    const list = collectFolderNotes(folder);
    const checked = list.filter(isNoteSourceSelected).length;
    return {
      checked: list.length > 0 && checked === list.length,
      indeterminate: checked > 0 && checked < list.length,
      disabled: list.length === 0,
    };
  };
  const toggleFolderSources = (folder: FolderNode, nextChecked: boolean) => {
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
        const note = notesRef.current.find((entry) => entry.path === drag.path)
          ?? pagedNoteIndexRef.current.get(drag.path);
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
            <span className="truncate inline-flex items-center gap-1">
              <span className="truncate">{note.title}</span>
              {pinnedNotePaths.has(note.path) && (
                <Pin className="w-3 h-3 shrink-0 text-[var(--nb-focus)]" aria-hidden="true" />
              )}
            </span>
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

  // Folder row: expand/collapse chevron, name, note count, and a delete
  // button in the pill (shown on hover) that removes the folder + contents.
  // Notes and folders are draggable; dropping onto a folder nests the item,
  // while dropping on the sidebar background moves it back to the vault root.
  const renderFolder = (folder: FolderNode, depth: number) => {
    const isCollapsed = collapsed.has(folder.relativePath);
    const total = countNotes(folder);
    const folderChoice = sourceChooserMode ? folderSourceState(folder) : null;
    return (
      <div key={folder.relativePath} data-folder-drop-target={folder.relativePath}>
        <div
          tabIndex={0}
          aria-expanded={!isCollapsed}
          onKeyDown={e=>{if(e.key==='Enter'||e.key===' '){e.preventDefault();if(!sourceChooserMode)onSelectFolder?.(folder.relativePath);toggleFolder(folder.relativePath);}}}
          data-folder-path={folder.relativePath}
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
            {pinnedFolderPaths.has(folder.relativePath) && (
              <Pin className="w-3 h-3 shrink-0 text-[var(--nb-focus)]" aria-hidden="true" />
            )}
            <span className="sidebar-secondary-label text-xs text-[var(--nb-secondary)] shrink-0 tabular-nums">
              {total} {total === 1 ? 'note' : 'notes'}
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

        {!isCollapsed && (
          <div>
            {folder.children.map((child) => renderFolder(child, depth + 1))}
            {folder.notes.map((note) => renderNote(note, depth + 1))}
          </div>
        )}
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
      {
        kind: 'item',
        id: 'pin-note',
        label: pinnedNotePaths.has(note.path) ? 'Unpin from top' : 'Pin to top',
        icon: Pin,
        onSelect: () => {
          void togglePin('note', note.path, !pinnedNotePaths.has(note.path));
        },
      },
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
    {
      kind: 'item',
      id: 'pin-folder',
      label: pinnedFolderPaths.has(folderPath) ? 'Unpin from top' : 'Pin to top',
      icon: Pin,
      onSelect: () => {
        void togglePin('folder', folderPath, !pinnedFolderPaths.has(folderPath));
      },
    },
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
  // ---- Large-vault paged renderer --------------------------------------
  const collectLoadedPagedNotes = (path: string): NoteFile[] => {
    const state = pagedFolders[path];
    if (!state) return [];
    return [
      ...state.notes,
      ...state.folders.flatMap((child) => collectLoadedPagedNotes(child.path)),
    ];
  };

  const renderPagedFolder = (folder: FolderEntry, depth: number) => {
    const isExpanded = pagedExpanded.has(folder.path);
    const state = pagedFolders[folder.path];
    const loadedNotes = sourceChooserMode ? collectLoadedPagedNotes(folder.path) : [];
    const checkedCount = loadedNotes.filter(isNoteSourceSelected).length;
    const folderChoice = sourceChooserMode
      ? {
          checked: loadedNotes.length > 0 && checkedCount === loadedNotes.length,
          indeterminate: checkedCount > 0 && checkedCount < loadedNotes.length,
          disabled: loadedNotes.length === 0,
        }
      : null;
    return (
      <div key={folder.path} data-folder-drop-target={folder.path}>
        <div
          tabIndex={0}
          aria-expanded={isExpanded}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              if (!sourceChooserMode) onSelectFolder?.(folder.path);
              expandPagedFolder(folder.path);
            }
          }}
          data-folder-path={folder.path}
          data-source-checked={folderChoice ? (folderChoice.checked ? 'true' : folderChoice.indeterminate ? 'mixed' : 'false') : undefined}
          className={`group flex items-center justify-between text-xs px-3 py-2 rounded-lg transition-all ${
            draggingPath === folder.path ? 'cursor-grabbing' : 'cursor-default'
          } ${
            !isExpanded
              ? 'text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)]'
              : 'text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] hover:bg-[var(--nb-card)]'
          } ${dragOverFolder === folder.path ? 'ring-1 ring-brand-400 bg-brand-500/10' : ''}`}
          style={{ paddingLeft: `min(${Math.min(depth, 4) * 12 + 8}px, max(8px, calc(100cqi - 160px)))` }}
          onClick={() => {
            if (suppressClickRef.current) {
              suppressClickRef.current = false;
              return;
            }
            if (!sourceChooserMode) onSelectFolder?.(folder.path);
            expandPagedFolder(folder.path);
          }}
          onPointerDown={(e) => startPointerDrag(e, { type: 'folder', path: folder.path })}
          title={sourceChooserMode ? `${isExpanded ? 'Collapse' : 'Expand'} ${folder.name}` : `${isExpanded ? 'Collapse' : 'Expand'} ${folder.name}; drag to move or nest`}
        >
          <div className="flex items-center gap-1.5 truncate flex-1 pr-2">
            {folderChoice && (
              <SourceChooserCheckbox
                checked={folderChoice.checked}
                indeterminate={folderChoice.indeterminate}
                disabled={folderChoice.disabled}
                ariaLabel={`Include all notes in ${folder.name} as notebook sources`}
                title={folderChoice.checked ? `Remove all notes in ${folder.name}` : `Add all notes in ${folder.name}`}
                onChange={(checked) => {
                  for (const note of loadedNotes) {
                    if (isNoteSourceSelected(note) === checked) continue;
                    toggleSourceRef.current?.(note.relativePath || note.path, checked);
                  }
                }}
              />
            )}
            <ChevronRight
              className={`w-3.5 h-3.5 shrink-0 transition-transform ${isExpanded ? 'rotate-90' : ''}`}
            />
            {!isExpanded ? (
              <Folder className="w-4 h-4 shrink-0 text-[var(--nb-secondary)]" />
            ) : (
              <FolderOpen className="w-4 h-4 shrink-0 text-[var(--nb-focus)]" filled />
            )}
            <span className="truncate font-medium">{folder.name}</span>
            {pinnedFolderPaths.has(folder.path) && (
              <Pin className="w-3 h-3 shrink-0 text-[var(--nb-focus)]" aria-hidden="true" />
            )}
            <span className="sidebar-secondary-label text-xs text-[var(--nb-secondary)] shrink-0 tabular-nums">
              {folder.noteCount} {folder.noteCount === 1 ? 'note' : 'notes'}
            </span>
          </div>
          {!sourceChooserMode && (
            <div className="flex items-center gap-1.5 shrink-0 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity">
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  onDeleteFolder(folder.path);
                }}
                className="p-1 hover:bg-[var(--nb-card)] text-[var(--nb-secondary)] hover:text-rose-400 rounded transition-colors"
                title={`Delete Folder "${folder.name}" (all contents)`}
              >
                <FolderMinus className="w-3.5 h-3.5" />
              </button>
            </div>
          )}
        </div>
        {isExpanded && (
          <div>
            {(state?.folders ?? [])
              .filter((child) => !pinnedFolderPaths.has(child.path))
              .map((child) => renderPagedFolder(child, depth + 1))}
            {!state || state.loading ? (
              <div className="px-3 py-2 text-[11px] text-[var(--nb-secondary)]">Loading…</div>
            ) : (
              <>
                {state.notes
                  .filter((note) => !pinnedNotePaths.has(note.path))
                  .map((note) => renderNote(note, depth + 1))}
                <PagedLoadMoreSentinel
                  hasMore={Boolean(state.nextCursor)}
                  loading={state.loadingMore}
                  onLoadMore={() => {
                    if (state.nextCursor && !state.loadingMore) {
                      void loadPagedFolder(folder.path, state.nextCursor, true);
                    }
                  }}
                />
              </>
            )}
          </div>
        )}
      </div>
    );
  };

  const renderPagedTree = () => (
    <>
      {pagedRootFolders
        .filter((folder) => !pinnedFolderPaths.has(folder.path))
        .map((folder) => renderPagedFolder(folder, 0))}
      {pagedRootNotes
        .filter((note) => !pinnedNotePaths.has(note.path))
        .map((note) => renderNote(note, 0))}
      <PagedLoadMoreSentinel
        hasMore={Boolean(pagedRootCursor)}
        loading={pagedRootLoadingMore}
        onLoadMore={() => {
          if (pagedRootCursor && !pagedRootLoadingMore) {
            void loadPagedRoot(true, pagedRootCursor);
          }
        }}
      />
      {pagedRootLoading && pagedRootNotes.length === 0 && pagedRootFolders.length === 0 && (
        <div className="text-center text-xs text-[var(--nb-secondary)] py-8">Loading notes…</div>
      )}
    </>
  );

  const renderPinnedSection = () => {
    if (hasSearch || pinnedItems.length === 0) return null;
    return (
      <div data-pinned-section="" className="sidebar-pinned-section mb-1">
        <div className="sidebar-pinned-heading px-3 py-1 text-[10px] font-semibold uppercase tracking-wider text-[var(--nb-secondary)]">
          Pinned
        </div>
        {pinnedItems.map((item) => {
          if (item.kind === 'folder') {
            if (largeVaultMode) return renderPagedFolder(item.folder, 0);
            const node =
              filteredTree.pinnedFolderNodes.get(item.folder.path) ?? {
                name: item.folder.name,
                relativePath: item.folder.path,
                children: [],
                notes: [],
              };
            return renderFolder(node, 0);
          }
          return renderNote(item.note, 0);
        })}
        <div className="sidebar-pinned-divider border-b border-[var(--nb-border)] my-1 mx-2" />
      </div>
    );
  };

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
      const note =
        notes.find((entry) => entry.path === path) ??
        notes.find((entry) => entry.relativePath === path) ??
        pagedNoteIndexRef.current.get(path);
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
                title="Research (Discover & Deep Research)"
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
                      onResearch?.('discover');
                    }}
                    className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
                    style={{ width: '100%', justifyContent: 'flex-start' }}
                    icon={<Search className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
                  >
                    Discover Sources
                  </PrismButton>
                  <PrismButton
                    role="menuitem"
                    onClick={() => {
                      setResearchMenuOpen(false);
                      onResearch?.('deep');
                    }}
                    className="w-full min-h-[32px] flex items-center gap-2 px-2.5 py-1.5 text-left text-xs font-medium text-[var(--nb-secondary)] transition-colors"
                    style={{ width: '100%', justifyContent: 'flex-start' }}
                    icon={<Telescope className="w-3.5 h-3.5 text-[var(--nb-secondary)]" aria-hidden="true" />}
                  >
                    Deep Research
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
      {sidebarIndexing && (sidebarIndexing.active || sidebarIndexing.error) && (
        <div
          className="sidebar-index-status"
          data-sidebar-index-status=""
          data-sidebar-index-phase={sidebarIndexing.phase}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {sidebarIndexing.error ? (
              <>
                <span className="sidebar-index-status__error">Index failed: {sidebarIndexing.error}</span>
                <button type="button" className="sidebar-index-status__retry" onClick={onRefresh}>Retry</button>
              </>
            ) : (
              <>
                <PrismSpinner size="sm" />
                <span className="sidebar-index-status__text">
                  {sidebarIndexing.phase === 'scanning'
                    ? 'Scanning vault…'
                    : sidebarIndexing.phase === 'cleaning'
                      ? 'Finalizing index…'
                      : sidebarIndexing.phase === 'linking'
                        ? `Linking notes… ${sidebarIndexing.processed.toLocaleString()} / ${sidebarIndexing.total.toLocaleString()}`
                        : `Indexing notes… ${sidebarIndexing.processed.toLocaleString()}${sidebarIndexing.total ? ` / ${sidebarIndexing.total.toLocaleString()}` : ''}`}
                </span>
              </>
            )}
          </div>
          {sidebarIndexing.active && sidebarIndexing.phase === 'indexing' && sidebarIndexing.total > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span style={{ width: `${Math.min(100, Math.round((sidebarIndexing.processed / sidebarIndexing.total) * 100))}%` }} />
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
      <div className="sidebar-tree flex-1 min-h-0 overflow-y-auto overflow-x-hidden p-2 space-y-1">
        {renderPinnedSection()}
        {(largeVaultMode
          ? pagedRootNotes.length === 0 && pagedRootFolders.length === 0 && pinnedItems.length === 0 && !pagedRootLoading
          : notes.length === 0 && folders.length === 0) ? (
          <div className="text-center text-xs text-[var(--nb-secondary)] py-8">
            {vaultPath
              ? sidebarIndexing?.active
                ? 'Notes will appear here as indexing progresses.'
                : sidebarIndexing?.error
                  ? 'The vault index failed. Use Retry above.'
                  : search
                    ? 'No notes match your search.'
                    : 'No notes found. Create a new one!'
              : 'Connect folder to load notes.'}
          </div>
        ) : showTree ? (
          largeVaultMode ? (
            renderPagedTree()
          ) : themeStyle === 'gloss' ? (
            <VaultBranchedTree
              rootNotes={filteredTree.visibleRootNotes}
              folders={filteredTree.visibleFolders}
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
            />
          ) : (
            <>
              {filteredTree.visibleFolders.map((folder) => renderFolder(folder, 0))}
              {filteredTree.visibleRootNotes.map((note) => renderNote(note, 0))}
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
              void knowledge.search(parsed.text, activeSearchResult.nextOffset!, searchTraceId.current, { tag: parsed.tag, mode: searchModeRef.current }).then(page => {
                if (revision === searchRevision.current) setSearchResponse(previous => previous && previous.key === key ? { key, page: { ...page, items: [...previous.page.items, ...page.items] } } : { key, page });
              }).catch(e => {if (revision === searchRevision.current) setSearchError({ key, message: String(e) });}).finally(() => {if (revision === searchRevision.current) setLoadingMore(false);});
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
