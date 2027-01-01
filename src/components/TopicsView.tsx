import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Tags, Link2, ChevronDown, ChevronRight, RefreshCw, Network, Pencil, Search, Copy, Columns2, Rows2, FileText, X } from './icons';
import { listen } from '@tauri-apps/api/event';
import { linkerService, listenVaultResync } from '../services/linkerService';
import { tauriAPI, vaultPathsEqual, type TopicNoteItem, type TopicNotesPage, type TopicSummariesPage, type TopicSummary } from '../types';
import { renameTopicTag } from '../services/topicService';
import { toast } from '../services/toast';
import { copyText } from '../utils/clipboard';
import { useContextMenu, type ContextMenuEntry } from '../services/contextMenuBus';
import type { WorkspacePaneControls } from './NoteGraphWorkspace';

interface TopicsViewProps {
  onWikiLinkClick: (targetTitle: string, blockId?: string, line?: number) => void;
  /** Opens the Graph view with the Topics layer enabled and focused on a tag. */
  onViewInGraph?: (tag: string) => void;
  /** Search the @tag in the Sidebar. */
  onSearchTag?: (tag: string) => void;
  /** Open a note in split view (note + graph). */
  onOpenNoteInSplit?: (title: string) => void;
  /** Called after a tag rename/merge mutates notes. */
  onVaultChanged?: () => void;
  /** Vault this view shows; bulk resyncs of other vaults are ignored. */
  vaultPath?: string | null;
  /** External focus request (e.g. from Graph topic quick jump). */
  focusTag?: { tag: string; ts: number } | null;
  /** Split layout controls when Topics shares the workspace with another pane. */
  splitControls?: WorkspacePaneControls;
}

interface TopicNotesState {
  items: TopicNoteItem[];
  nextCursor: string | null;
  totalNotes: number;
  loaded: boolean;
  loading: boolean;
  loadingMore: boolean;
  error: string | null;
}

const SUMMARY_PAGE_SIZE = 200;
const NOTES_PAGE_SIZE = 200;
const FILTER_DEBOUNCE_MS = 250;
// While the backend counts: how soon to ask again after an answer, and how
// often at most an index under way asks.
const COUNTING_POLL_MS = 2000;
const INDEX_REFRESH_MS = 3000;
// Small vaults keep the original responsive grid; long lists are virtualized.
const VIRTUAL_TOPIC_THRESHOLD = 60;
const VIRTUAL_NOTE_THRESHOLD = 80;
const TOPIC_ROW_HEIGHT = 44;
const NOTE_ROW_HEIGHT = 31;
const VIRTUAL_OVERSCAN = 480;

const emptyNotesState = (): TopicNotesState => ({
  items: [],
  nextCursor: null,
  totalNotes: 0,
  loaded: false,
  loading: false,
  loadingMore: false,
  error: null,
});

const indexAtOffset = (prefix: number[], offset: number, count: number): number => {
  let lo = 0;
  let hi = count;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (prefix[mid] <= offset) lo = mid + 1;
    else hi = mid;
  }
  return Math.max(0, Math.min(count - 1, lo - 1));
};

/** Vault-wide @topic groups: any note mentioning `@tag` (not glued to a
 *  preceding word char) joins that topic. Summaries and notes are paged from
 *  the backend; long lists are virtualized, filtering runs server-side after a
 *  debounce, and notes open by path so duplicate titles never collide. */
export const TopicsView: React.FC<TopicsViewProps> = ({ onWikiLinkClick, onViewInGraph, onSearchTag, onOpenNoteInSplit, onVaultChanged, vaultPath = null, focusTag = null, splitControls }) => {
  const [topics, setTopics] = useState<TopicSummary[]>([]);
  const [totalTopics, setTotalTopics] = useState(0);
  const [totalTaggedNotes, setTotalTaggedNotes] = useState(0);
  const [nextOffset, setNextOffset] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expandedTags, setExpandedTags] = useState<Set<string>>(new Set());
  const [notesByTag, setNotesByTag] = useState<Record<string, TopicNotesState>>({});
  const notesByTagRef = useRef<Record<string, TopicNotesState>>({});
  notesByTagRef.current = notesByTag;
  const [filter, setFilter] = useState('');
  const [debouncedFilter, setDebouncedFilter] = useState('');
  const [sort, setSort] = useState<'alpha' | 'notes'>('alpha');
  const [editingTag, setEditingTag] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState('');
  const [renaming, setRenaming] = useState(false);
  const [loadNonce, setLoadNonce] = useState(0);
  const [refreshNonce, setRefreshNonce] = useState(0);
  // The last answer, when it said counting is still going on.
  const [countingAnswer, setCountingAnswer] = useState<TopicSummariesPage | null>(null);
  const counting = countingAnswer !== null;
  const noteCounting = useCallback((page: TopicSummariesPage) => {
    setCountingAnswer(page.counting ? page : null);
  }, []);
  const reloadingRef = useRef(false);
  // A vault change asks for the open topics' notes again; a recount does so
  // only once it is over.
  const notesStaleRef = useRef(false);
  const topicCountRef = useRef(0);
  topicCountRef.current = topics.length;
  const expandedTagsRef = useRef(expandedTags);
  expandedTagsRef.current = expandedTags;
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(640);
  // Monotonic request id + mounted guard: overlapping/stale IPC responses can
  // never overwrite newer state or leave the list stuck in loading.
  const requestIdRef = useRef(0);
  const notesRequestRef = useRef<Record<string, number>>({});
  const mountedRef = useRef(true);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      requestIdRef.current += 1;
      notesRequestRef.current = {};
    };
  }, []);

  const loadTopics = useCallback(() => {
    setLoadNonce((value) => value + 1);
  }, []);

  // Debounce server-side filter requests so keystrokes never flood IPC.
  useEffect(() => {
    const timer = window.setTimeout(() => setDebouncedFilter(filter), FILTER_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [filter]);

  const loadTopicNotes = useCallback((tag: string, cursor: string | null = null, append = false) => {
    const key = tag.toLowerCase();
    const seq = (notesRequestRef.current[key] ?? 0) + 1;
    notesRequestRef.current[key] = seq;
    setNotesByTag((prev) => {
      const existing = prev[key];
      return {
        ...prev,
        [key]: {
          items: existing?.items ?? [],
          nextCursor: existing?.nextCursor ?? null,
          totalNotes: existing?.totalNotes ?? 0,
          loaded: existing?.loaded ?? false,
          loading: !append,
          loadingMore: append,
          error: null,
        },
      };
    });
    linkerService
      .getTopicNotes({ tag, cursor, limit: NOTES_PAGE_SIZE })
      .then((page) => {
        if (!mountedRef.current || notesRequestRef.current[key] !== seq) return;
        setNotesByTag((prev) => {
          const existing = prev[key];
          const incoming = append && existing ? [...existing.items, ...page.items] : page.items;
          const seen = new Set<string>();
          const items = incoming.filter((item) => {
            const id = `${item.path}\u0000${item.relativePath}\u0000${item.title}`.toLowerCase();
            if (seen.has(id)) return false;
            seen.add(id);
            return true;
          });
          return {
            ...prev,
            [key]: {
              items,
              nextCursor: page.nextCursor,
              totalNotes: page.totalNotes,
              loaded: true,
              loading: false,
              loadingMore: false,
              error: null,
            },
          };
        });
      })
      .catch((e) => {
        if (!mountedRef.current || notesRequestRef.current[key] !== seq) return;
        const message = String((e as Error)?.message ?? e).trim() || 'Could not load topic notes.';
        setNotesByTag((prev) => {
          const existing = prev[key];
          return {
            ...prev,
            [key]: {
              items: existing?.items ?? [],
              nextCursor: existing?.nextCursor ?? null,
              totalNotes: existing?.totalNotes ?? 0,
              loaded: existing?.loaded ?? false,
              loading: false,
              loadingMore: false,
              error: message,
            },
          };
        });
      });
  }, []);

  useEffect(() => {
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    const filterValue = debouncedFilter.trim().replace(/^[@#]+/, '');
    linkerService
      .getTopicSummaries({
        filter: filterValue ? filterValue : null,
        sort,
        offset: 0,
        limit: SUMMARY_PAGE_SIZE,
      })
      .then((page) => {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        setTopics(page.items);
        setTotalTopics(page.totalTopics);
        setTotalTaggedNotes(page.totalTaggedNotes);
        setNextOffset(page.nextOffset);
        noteCounting(page);
      })
      .catch((e) => {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        console.error('Failed to load topic summaries:', e);
        setError(String((e as Error)?.message ?? e).trim() || 'Could not load topics.');
      })
      .finally(() => {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        setLoading(false);
      });
  }, [debouncedFilter, sort, loadNonce]);

  const loadMoreTopics = useCallback(async () => {
    if (loading || loadingMore || nextOffset === null) return;
    const requestId = requestIdRef.current;
    const filterValue = debouncedFilter.trim().replace(/^[@#]+/, '');
    setLoadingMore(true);
    try {
      const page = await linkerService.getTopicSummaries({
        filter: filterValue ? filterValue : null,
        sort,
        offset: nextOffset,
        limit: SUMMARY_PAGE_SIZE,
      });
      if (!mountedRef.current || requestId !== requestIdRef.current) return;
      setTopics((prev) => {
        const seen = new Set(prev.map((group) => group.tag.toLowerCase()));
        return [...prev, ...page.items.filter((item) => !seen.has(item.tag.toLowerCase()))];
      });
      setTotalTopics(page.totalTopics);
      setTotalTaggedNotes(page.totalTaggedNotes);
      setNextOffset(page.nextOffset);
      noteCounting(page);
    } catch (e) {
      if (!mountedRef.current || requestId !== requestIdRef.current) return;
      console.error('Failed to load more topics:', e);
      setError(String((e as Error)?.message ?? e).trim() || 'Could not load topics.');
    } finally {
      if (mountedRef.current) setLoadingMore(false);
    }
  }, [debouncedFilter, sort, nextOffset, loading, loadingMore]);

  // Silent reload after a vault change: the current rows stay on screen while
  // as many pages as were loaded are fetched again, then both lists swap at
  // once, so scroll position and expansion survive.
  useEffect(() => {
    if (refreshNonce === 0) return;
    const requestId = ++requestIdRef.current;
    const stale = () => !mountedRef.current || requestId !== requestIdRef.current;
    const filterValue = debouncedFilter.trim().replace(/^[@#]+/, '') || null;
    const reloadSummaries = async () => {
      const wanted = Math.max(topicCountRef.current, 1);
      const items: TopicSummary[] = [];
      let offset: number | null = 0;
      let totals = { topics: 0, notes: 0 };
      let last: TopicSummariesPage | null = null;
      while (offset !== null && items.length < wanted && !stale()) {
        const page: TopicSummariesPage = await linkerService.getTopicSummaries({ filter: filterValue, sort, offset, limit: SUMMARY_PAGE_SIZE });
        items.push(...page.items);
        totals = { topics: page.totalTopics, notes: page.totalTaggedNotes };
        offset = page.nextOffset;
        last = page;
      }
      return { items, nextOffset: offset, totals, last };
    };
    const reloadNotes = async (tag: string) => {
      const key = tag.toLowerCase();
      const wanted = notesByTagRef.current[key]?.items.length ?? 0;
      const seq = (notesRequestRef.current[key] ?? 0) + 1;
      notesRequestRef.current[key] = seq;
      const items: TopicNoteItem[] = [];
      let cursor: string | null = null;
      let totalNotes = 0;
      do {
        const page: TopicNotesPage = await linkerService.getTopicNotes({ tag, cursor, limit: NOTES_PAGE_SIZE });
        items.push(...page.items);
        cursor = page.nextCursor;
        totalNotes = page.totalNotes;
      } while (cursor !== null && items.length < wanted && !stale());
      return { key, seq, state: { items, nextCursor: cursor, totalNotes, loaded: true, loading: false, loadingMore: false, error: null } };
    };
    const expanded = [...expandedTagsRef.current].filter((tag) => notesByTagRef.current[tag.toLowerCase()]);
    reloadingRef.current = true;
    void reloadSummaries()
      .then(async (summaries) => {
        const withNotes = notesStaleRef.current || !summaries.last?.counting;
        const notes = withNotes && !stale() ? await Promise.allSettled(expanded.map(reloadNotes)) : [];
        if (stale()) return;
        reloadingRef.current = false;
        if (withNotes) notesStaleRef.current = false;
        if (summaries.last) noteCounting(summaries.last);
        setTopics(summaries.items);
        setTotalTopics(summaries.totals.topics);
        setTotalTaggedNotes(summaries.totals.notes);
        setNextOffset(summaries.nextOffset);
        setError(null);
        setLoading(false);
        const open = new Set([...expandedTagsRef.current].map((tag) => tag.toLowerCase()));
        setNotesByTag((prev) => {
          const next: Record<string, TopicNotesState> = {};
          // Collapsed topics drop their rows and reload when reopened.
          for (const [key, state] of Object.entries(prev)) {
            if (open.has(key)) next[key] = { ...state, loading: state.loading && !state.loaded, loadingMore: false };
          }
          for (const result of notes) {
            if (result.status !== 'fulfilled') continue;
            const { key, seq, state } = result.value;
            if (next[key] && notesRequestRef.current[key] === seq) next[key] = state;
          }
          return next;
        });
      })
      .catch((e) => {
        if (stale()) return;
        console.error('Failed to refresh topics:', e);
        reloadingRef.current = false;
        setLoading(false);
      });
    // Filter and sort changes are handled by the load effect above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshNonce]);

  // Re-fetch when the vault changes (external edits, renames, imports, bulk
  // resyncs), debounced so rapid ingest/index events don't flood the backend.
  useEffect(() => {
    const refresh = () => {
      notesStaleRef.current = true;
      setRefreshNonce((value) => value + 1);
    };
    // Only a bulk resync of this vault reloads the list; other vaults are ignored.
    const stopResync = listenVaultResync(vaultPath, refresh);
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let timer: number | null = null;
    listen('vault-changed', () => {
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = null;
        if (!disposed) refresh();
      }, 300);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => console.error('Failed to listen for vault changes:', e));
    return () => {
      disposed = true;
      stopResync();
      if (timer !== null) window.clearTimeout(timer);
      unlisten?.();
    };
  }, [vaultPath]);

  // Ask again while the backend is counting; each answer sets the next wait.
  useEffect(() => {
    if (!countingAnswer) return;
    const timer = window.setTimeout(() => setRefreshNonce((value) => value + 1), COUNTING_POLL_MS);
    return () => window.clearTimeout(timer);
  }, [countingAnswer]);

  // An index under way changes the topics without any vault change being
  // announced. A reload still running is left to finish.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let timer: number | null = null;
    const later = () => {
      if (timer !== null) return;
      timer = window.setTimeout(() => {
        timer = null;
        if (disposed) return;
        if (reloadingRef.current) later();
        else setRefreshNonce((value) => value + 1);
      }, INDEX_REFRESH_MS);
    };
    listen<{ vaultPath?: string }>('vault-index-progress', ({ payload }) => {
      if (!vaultPath || vaultPathsEqual(payload?.vaultPath, vaultPath)) later();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => console.error('Failed to listen for index progress:', e));
    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      unlisten?.();
    };
  }, [vaultPath]);

  useEffect(() => {
    if (!focusTag?.ts) return;
    const tag = String(focusTag.tag ?? '').replace(/^[@#]+/, '');
    setFilter(tag);
    setExpandedTags((previous) => new Set(previous).add(tag));
  }, [focusTag?.ts, focusTag?.tag]);

  // A bare title is ambiguous when several notes carry it: copy the path then.
  const copyWikiLink = async (path: string, relativePath: string, title: string) => {
    const wanted = title.toLowerCase();
    let repeated = Object.values(notesByTagRef.current).some((state) =>
      state.items.some((item) => item.title.toLowerCase() === wanted && item.path !== path),
    );
    if (!repeated) {
      try {
        repeated = (await tauriAPI.findNotesByTitle({ title, limit: 2 })).length > 1;
      } catch {
        // Command unavailable: only the loaded topic rows can tell.
      }
    }
    const qualified = relativePath.replace(/\\/g, '/').replace(/\.md$/i, '');
    const target = repeated && qualified ? qualified : title;
    await copyText(`[[${target}]]`);
    if (repeated && !target.includes('/')) {
      toast.warning(`Several notes are titled “${title}”; [[${target}]] may open another one.`, { key: 'topics-notice' });
    }
  };

  const toggleTag = (tag: string) => {
    setExpandedTags((prev) => {
      const next = new Set(prev);
      if (next.has(tag)) next.delete(tag);
      else next.add(tag);
      return next;
    });
  };

  const beginRename = (tag: string) => {
    setEditingTag(tag);
    setRenameValue(tag);
    toast.dismissKey('topics-notice');
    toast.dismissKey('topics-error');
  };

  const commitRename = async (oldTag: string) => {
    const newTag = renameValue.trim().replace(/^[@#]+/, '');
    if (!newTag) {
      toast.error('Enter a non-empty tag name.', { key: 'topics-error', title: 'Rename tag' });
      return;
    }
    if (newTag.toLowerCase() === oldTag.toLowerCase()) {
      setEditingTag(null);
      return;
    }
    setRenaming(true);
    toast.dismissKey('topics-error');
    toast.dismissKey('topics-notice');
    try {
      const result = await renameTopicTag(oldTag, newTag);
      toast.success(`Renamed @${oldTag} to @${newTag} (${result.updatedNotes} note${result.updatedNotes === 1 ? '' : 's'} updated).`, { key: 'topics-notice' });
      setEditingTag(null);
      setNotesByTag({});
      loadTopics();
      onVaultChanged?.();
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'topics-error', title: 'Rename tag' });
    } finally {
      setRenaming(false);
    }
  };

  // Track virtual list viewport size.
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    setViewportHeight(el.clientHeight);
    const observer = new ResizeObserver(() => {
      if (scrollRef.current) setViewportHeight(scrollRef.current.clientHeight);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const virtualize = useMemo(() => {
    if (topics.length > VIRTUAL_TOPIC_THRESHOLD) return true;
    for (const tag of expandedTags) {
      const state = notesByTag[tag.toLowerCase()];
      if (state && state.items.length > VIRTUAL_NOTE_THRESHOLD) return true;
    }
    return false;
  }, [topics, expandedTags, notesByTag]);

  const topicMetrics = useMemo(() => {
    const prefix: number[] = [0];
    for (const group of topics) {
      const key = group.tag.toLowerCase();
      const open = expandedTags.has(group.tag);
      let height = TOPIC_ROW_HEIGHT;
      if (open) {
        const state = notesByTag[key];
        if (!state) {
          height += 36;
        } else {
          height += 7 + state.items.length * NOTE_ROW_HEIGHT;
          if (state.loading || state.loadingMore || state.error || state.nextCursor) height += 36;
        }
      }
      prefix.push(prefix[prefix.length - 1] + height);
    }
    return { prefix, totalHeight: prefix[prefix.length - 1] ?? 0 };
  }, [topics, expandedTags, notesByTag]);

  const virtualStart = virtualize
    ? indexAtOffset(topicMetrics.prefix, scrollTop - VIRTUAL_OVERSCAN, topics.length)
    : 0;
  const virtualEnd = virtualize
    ? Math.min(
        topics.length,
        indexAtOffset(topicMetrics.prefix, scrollTop + viewportHeight + VIRTUAL_OVERSCAN, topics.length) + 2,
      )
    : topics.length;

  // Load notes for expanded groups as they enter the rendered window (also
  // covers Expand all without issuing one request per hidden topic).
  useEffect(() => {
    if (!mountedRef.current) return;
    const visibleGroups = topics.slice(virtualStart, virtualEnd);
    for (const group of visibleGroups) {
      if (!expandedTags.has(group.tag)) continue;
      const key = group.tag.toLowerCase();
      const state = notesByTagRef.current[key];
      if (state && (state.loaded || state.loading || state.loadingMore || state.error)) continue;
      loadTopicNotes(group.tag, null, false);
    }
  }, [topics, expandedTags, notesByTag, virtualStart, virtualEnd, loadTopicNotes]);

  const allVisibleExpanded = topics.length > 0 && topics.every((group) => expandedTags.has(group.tag));

  const splitMenuItems = (): ContextMenuEntry[] => {
    const items: ContextMenuEntry[] = [];
    if (splitControls?.split) {
      items.push({ kind: 'item', id: 'close-topics-pane', label: 'Close Topics Pane', icon: X, onSelect: splitControls.close });
    }
    return items;
  };

  useContextMenu('topics', (_event, target) => {
    if (!target) return null;
    const noteRow = target.closest?.('.topics-note-row') as HTMLElement | null;
    if (noteRow) {
      const path = noteRow.dataset.notePath || '';
      const title = noteRow.dataset.noteTitle || noteRow.querySelector('.topics-note-title')?.textContent || '';
      if (!path && !title) return 'suppress';
      const ref = path || title;
      const relativePath = noteRow.dataset.noteRelativePath || '';
      const extra = splitMenuItems();
      return {
        ariaLabel: 'Topic note actions',
        items: [
          { kind: 'item', id: 'open', label: 'Open Note', icon: FileText, onSelect: () => onWikiLinkClick(ref) },
          {
            kind: 'item',
            id: 'open-split',
            label: 'Open in Split View',
            icon: Columns2,
            onSelect: () => onOpenNoteInSplit?.(ref),
          },
          { kind: 'item', id: 'copy-wikilink', label: 'Copy [[Wikilink]]', icon: Copy, onSelect: () => { void copyWikiLink(path, relativePath, title); } },
          ...(extra.length ? [{ kind: 'separator' as const, id: 'sep-topic-note-extra' }, ...extra] : []),
        ],
      };
    }
    const group = target.closest?.('[data-topic-tag]') as HTMLElement | null;
    if (group) {
      const tag = group.dataset.topicTag || '';
      if (!tag) return 'suppress';
      const extra = splitMenuItems();
      return {
        ariaLabel: 'Topic actions',
        items: [
          { kind: 'item', id: 'search-tag', label: `Search @${tag} in Sidebar`, icon: Search, onSelect: () => onSearchTag?.(tag) },
          { kind: 'item', id: 'show-graph', label: 'Show in Graph', icon: Network, onSelect: () => onViewInGraph?.(tag) },
          { kind: 'separator', id: 'sep-topic' },
          { kind: 'item', id: 'rename-topic', label: 'Rename / Merge Topic', icon: Pencil, onSelect: () => beginRename(tag) },
          { kind: 'item', id: 'copy-tag', label: `Copy @${tag}`, icon: Copy, onSelect: () => { void copyText(`@${tag}`); } },
          ...(extra.length ? [{ kind: 'separator' as const, id: 'sep-topic-extra' }, ...extra] : []),
        ],
      };
    }
    if (target.closest?.('input, textarea, [contenteditable="true"], [contenteditable=""]')) return 'suppress';
    const extra = splitMenuItems();
    if (!extra.length) return 'suppress';
    return { ariaLabel: 'Topics actions', items: extra };
  });

  const handleScroll = (event: React.UIEvent<HTMLDivElement>) => {
    const el = event.currentTarget;
    setScrollTop(el.scrollTop);
    if (nextOffset !== null && !loading && !loadingMore) {
      if (el.scrollTop + el.clientHeight >= el.scrollHeight - 320) {
        void loadMoreTopics();
      }
    }
  };

  const renderTopicNotes = (tag: string, groupTop: number) => {
    const key = tag.toLowerCase();
    const state = notesByTag[key];
    if (!state || state.loading || (!state.loaded && !state.error)) {
      return (
        <div className="topics-notes topics-notes-loading text-xs text-[var(--color-text-secondary)] italic">
          Loading notes…
        </div>
      );
    }
    if (state.error) {
      return (
        <div className="topics-notes topics-notes-error text-xs text-[var(--color-text-secondary)] flex items-center gap-2">
          <span className="min-w-0 break-words">Couldn’t load notes: {state.error}</span>
          <button
            type="button"
            onClick={() => loadTopicNotes(tag, null, false)}
            className="topics-action topics-action--accent text-xs font-semibold shrink-0"
          >
            Retry
          </button>
        </div>
      );
    }
    const items = state.items;
    if (items.length === 0) {
      return <div className="topics-notes text-xs text-[var(--color-text-secondary)] italic">No notes found.</div>;
    }
    const virtualizeNotes = virtualize && items.length > VIRTUAL_NOTE_THRESHOLD;
    let noteStart = 0;
    let noteEnd = items.length;
    if (virtualizeNotes) {
      const notesTop = groupTop + TOPIC_ROW_HEIGHT;
      const relativeStart = scrollTop - notesTop - VIRTUAL_OVERSCAN;
      const relativeEnd = scrollTop + viewportHeight + VIRTUAL_OVERSCAN - notesTop;
      noteStart = Math.max(0, Math.min(items.length, Math.floor(relativeStart / NOTE_ROW_HEIGHT)));
      noteEnd = Math.max(noteStart, Math.min(items.length, Math.ceil(relativeEnd / NOTE_ROW_HEIGHT) + 1));
    }
    return (
      <div className="topics-notes" data-topic-notes={tag}>
        {virtualizeNotes && noteStart > 0 && (
          <div aria-hidden="true" style={{ height: noteStart * NOTE_ROW_HEIGHT, flex: 'none' }} />
        )}
        {items.slice(noteStart, noteEnd).map((n) => (
          <button
            key={`${n.path || n.relativePath}\u0000${n.title}`}
            data-topic-note={n.path || n.relativePath || n.title}
            data-note-path={n.path || undefined}
            data-note-relative-path={n.relativePath || undefined}
            data-note-title={n.title}
            onClick={() => onWikiLinkClick(n.path || n.relativePath || n.title)}
            className="topics-note-row w-full flex items-center gap-2.5 text-left"
          >
            <Link2 className="w-3 h-3 text-[var(--color-text-secondary)] shrink-0" />
            <span className="topics-note-title">{n.title}</span>
          </button>
        ))}
        {virtualizeNotes && noteEnd < items.length && (
          <div aria-hidden="true" style={{ height: (items.length - noteEnd) * NOTE_ROW_HEIGHT, flex: 'none' }} />
        )}
        {state.nextCursor && (
          <button
            type="button"
            onClick={() => loadTopicNotes(tag, state.nextCursor, true)}
            disabled={state.loadingMore}
            className="topics-action topics-action--accent text-xs font-semibold self-start"
          >
            {state.loadingMore ? 'Loading more notes…' : `Load more notes (${items.length}/${state.totalNotes})`}
          </button>
        )}
      </div>
    );
  };

  const renderGroup = (g: TopicSummary, index: number) => {
    const open = expandedTags.has(g.tag);
    const isEditing = editingTag === g.tag;
    return (
      <div
        key={g.tag}
        className="topics-group"
        data-topic-tag={g.tag}
        style={virtualize && !open ? { height: TOPIC_ROW_HEIGHT } : undefined}
      >
        {isEditing ? (
          <form
            className="topics-group-row topics-rename-form w-full flex items-center gap-2"
            onSubmit={(event) => { event.preventDefault(); void commitRename(g.tag); }}
          >
            <span className="topics-tag">@{g.tag}</span>
            <input
              type="text"
              aria-label={`New tag for @${g.tag}`}
              value={renameValue}
              onChange={(event) => setRenameValue(event.target.value)}
              disabled={renaming}
              autoFocus
              className="topics-rename-input text-xs bg-[var(--color-bg-tertiary)] border border-[var(--color-border)] rounded px-2 py-1 text-[var(--color-text-primary)]"
            />
            <button type="submit" disabled={renaming} className="topics-action topics-action--accent text-xs font-semibold">
              {renaming ? 'Saving…' : 'Save tag'}
            </button>
            <button type="button" disabled={renaming} onClick={() => setEditingTag(null)} className="topics-action text-xs">
              Cancel
            </button>
          </form>
        ) : (
          <div
            className="topics-group-row w-full flex items-center gap-2.5"
            style={virtualize ? { height: TOPIC_ROW_HEIGHT - 2, boxSizing: 'border-box' } : undefined}
          >
            <button
              onClick={() => toggleTag(g.tag)}
              aria-expanded={open}
              aria-label={`@${g.tag}, ${g.noteCount} note${g.noteCount === 1 ? '' : 's'}`}
              className="topics-group-toggle flex items-center gap-2.5 text-left flex-1 min-w-0"
            >
              {open ? (
                <ChevronDown className="w-3.5 h-3.5 text-[var(--color-accent-text)] shrink-0" filled />
              ) : (
                <ChevronRight className="w-3.5 h-3.5 text-[var(--color-text-secondary)] shrink-0" />
              )}
              <span className="topics-tag" title={`@${g.tag}`}>
                <span className="topics-tag__text">@{g.tag}</span>
              </span>
              <span className="topics-count">{g.noteCount}</span>
            </button>
            <button
              type="button"
              className="topics-group-action text-[var(--color-text-secondary)] hover:text-[var(--color-accent-text)]"
              aria-label={`Rename or merge @${g.tag}`}
              title="Rename or merge this tag"
              onClick={() => beginRename(g.tag)}
            >
              <Pencil className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
            <button
              type="button"
              className="topics-group-action topics-view-graph text-[var(--color-accent-text)] hover:text-[var(--color-text-primary)]"
              aria-label={`View @${g.tag} in Graph`}
              title="View this topic in Graph"
              onClick={() => onViewInGraph?.(g.tag)}
            >
              <Network className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </div>
        )}
        {open && renderTopicNotes(g.tag, topicMetrics.prefix[index] ?? 0)}
      </div>
    );
  };

  return (
    <div
      data-region="topics"
      className={`topics-view flex-1 h-full flex flex-col overflow-hidden${!loading && !counting && topics.length === 0 && !error ? ' backdrop-open' : ''}`}
    >
      <div className="topics-header py-2.5 border-b border-[var(--color-border)] flex items-center justify-between shrink-0 gap-3 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <h3 className="ui-accent text-xs font-bold text-[var(--color-text-secondary)] uppercase tracking-wider flex items-center gap-1.5 shrink-0">
            <Tags className="w-3.5 h-3.5 text-[var(--color-accent-text)]" filled /> Topics
          </h3>
          <span className="text-xs text-[var(--color-text-secondary)]">
            {loading ? 'Loading…' : `${topics.length}${nextOffset !== null ? '+' : ''}/${totalTopics} topics · ${totalTaggedNotes} notes`}
            {!loading && counting && topics.length > 0 ? ' · Still counting topics…' : ''}
          </span>
        </div>
        <div className="flex items-center gap-2 flex-wrap justify-end">
          {splitControls?.split ? (
            <>
              <button
                type="button"
                onClick={splitControls.toggleArrangement}
                aria-label={splitControls.stacked ? 'Arrange Topics side by side' : 'Stack Topics vertically'}
                title={splitControls.stacked ? 'Arrange Topics side by side' : 'Stack Topics vertically'}
                className="topics-action text-xs inline-flex items-center"
              >
                {splitControls.stacked
                  ? <Columns2 className="w-3.5 h-3.5" aria-hidden="true" />
                  : <Rows2 className="w-3.5 h-3.5" aria-hidden="true" />}
              </button>
              <button
                type="button"
                onClick={splitControls.close}
                aria-label="Close topics pane"
                title="Close topics pane"
                className="topics-action text-xs inline-flex items-center"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
              </button>
            </>
          ) : null}
          {topics.length > 0 && (
            <button
              onClick={() =>
                setExpandedTags(
                  allVisibleExpanded && topics.length > 0
                    ? new Set()
                    : new Set(topics.map((g) => g.tag))
                )
              }
              className="topics-action topics-action--accent text-xs font-semibold"
            >
              {allVisibleExpanded ? 'Collapse all' : 'Expand all'}
            </button>
          )}
          <button
            onClick={loadTopics}
            disabled={loading}
            title="Refresh topic groups"
            className="topics-action text-xs transition-colors flex items-center gap-1 disabled:opacity-50"
          >
            <RefreshCw className={`w-3 h-3 ${loading ? 'animate-spin' : ''}`} /> Refresh
          </button>
        </div>
      </div>

      <div className="topics-controls py-2 flex items-center gap-2 flex-wrap border-b border-[var(--color-border)] shrink-0">
        <input
          type="search"
          aria-label="Filter topics"
          placeholder="Filter topics… (@tag)"
          value={filter}
          onChange={(event) => setFilter(event.target.value)}
          className="topics-filter text-xs bg-[var(--color-bg-tertiary)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] focus:outline-none"
        />
        <div className="topics-sort inline-flex items-center gap-1" role="group" aria-label="Sort topics">
          <button
            type="button"
            className="topics-sort-button text-xs px-2 py-1 rounded-md border border-[var(--color-border)]"
            aria-pressed={sort === 'alpha'}
            onClick={() => { setDebouncedFilter(filter); setSort('alpha'); }}
          >Alphabetical</button>
          <button
            type="button"
            className="topics-sort-button text-xs px-2 py-1 rounded-md border border-[var(--color-border)]"
            aria-pressed={sort === 'notes'}
            onClick={() => { setDebouncedFilter(filter); setSort('notes'); }}
          >Most Notes</button>
        </div>
      </div>

      <div
        ref={scrollRef}
        className="topics-scroll flex-1 overflow-y-auto py-4"
        onScroll={handleScroll}
      >
        {error && (
          <div
            className="topics-error-banner mb-3 flex items-center justify-between gap-3 rounded-md border border-[var(--color-border)] bg-[var(--color-bg-tertiary)] px-3 py-2 text-xs"
            role="alert"
            data-topics-error=""
          >
            <span className="topics-error min-w-0 break-words">
              Couldn’t load topics{error ? `: ${error}` : '.'}
            </span>
            <button
              type="button"
              onClick={loadTopics}
              className="topics-action topics-action--accent text-xs font-semibold shrink-0"
            >
              Retry
            </button>
          </div>
        )}
        {loading && topics.length === 0 ? (
          <div className="text-xs text-[var(--color-text-secondary)] italic">Loading topics…</div>
        ) : error && topics.length === 0 ? null : topics.length === 0 && counting ? (
          <div className="text-xs text-[var(--color-text-secondary)] italic">Still counting topics…</div>
        ) : topics.length === 0 ? (
          <div className="text-xs text-[var(--color-text-secondary)] flex items-center gap-1.5 py-1">
            <Tags className="w-3.5 h-3.5 text-[var(--color-text-secondary)] shrink-0" />
            <span>
              {filter.trim()
                ? <>No topics match “{filter}”.</>
                : (
                  <>
                    No @topic tags in the vault yet. Write <span className="text-[var(--color-accent-text)]">@topic</span>{' '}
                    anywhere in a note to group it.
                  </>
                )}
            </span>
          </div>
        ) : (
          <>
            <div
              className="topics-list"
              style={virtualize ? { display: 'block', width: '100%' } : undefined}
            >
              {virtualize && virtualStart > 0 && (
                <div aria-hidden="true" style={{ height: topicMetrics.prefix[virtualStart] }} />
              )}
              {topics
                .slice(virtualStart, Math.max(virtualEnd, virtualStart))
                .map((g, offset) => renderGroup(g, virtualStart + offset))}
              {virtualize && virtualEnd < topics.length && (
                <div
                  aria-hidden="true"
                  style={{ height: topicMetrics.totalHeight - topicMetrics.prefix[virtualEnd] }}
                />
              )}
            </div>
            {nextOffset !== null && (
              <div className="mt-3 flex justify-center">
                <button
                  type="button"
                  onClick={() => { void loadMoreTopics(); }}
                  disabled={loadingMore}
                  className="topics-action topics-action--accent text-xs font-semibold"
                >
                  {loadingMore ? 'Loading more topics…' : 'Load more topics'}
                </button>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
};
