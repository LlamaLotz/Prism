import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Tags, Link2, ChevronDown, ChevronRight, RefreshCw, Network, Pencil, Search, Copy, Columns2, Rows2, FileText, X } from './icons';
import { listen } from '@tauri-apps/api/event';
import { linkerService } from '../services/linkerService';
import { tauriAPI } from '../types';
import { renameTopicTag } from '../services/topicService';
import { toast } from '../services/toast';
import { copyText } from '../utils/clipboard';
import { useContextMenu, type ContextMenuEntry } from '../services/contextMenuBus';
import type { WorkspacePaneControls } from './NoteGraphWorkspace';

interface TopicGroup {
  tag: string;
  notes: { note_id: string; title: string }[];
  /** Total notes carrying the tag (may exceed loaded notes in paged mode). */
  count: number;
  notesLoaded: boolean;
}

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
  /** External focus request (e.g. from Graph topic quick jump). */
  focusTag?: { tag: string; ts: number } | null;
  /** Split layout controls when Topics shares the workspace with another pane. */
  splitControls?: WorkspacePaneControls;
}

/** Vault-wide @topic groups: any note mentioning `@tag` (not glued to a
 *  preceding word char) joins that topic. Sorted by tag, expandable, with live
 *  filtering, sort toggle, inline rename/merge and View in Graph. */
export const TopicsView: React.FC<TopicsViewProps & { largeVaultMode?: boolean }> = ({ onWikiLinkClick, onViewInGraph, onSearchTag, onOpenNoteInSplit, onVaultChanged, focusTag = null, splitControls, largeVaultMode = false }) => {
  const [topicGroups, setTopicGroups] = useState<TopicGroup[]>([]);
  const [topicsCursor, setTopicsCursor] = useState<string | null>(null);
  const [loadingMoreTopics, setLoadingMoreTopics] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expandedTags, setExpandedTags] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState('');
  const [sort, setSort] = useState<'alpha' | 'notes'>('alpha');
  const [editingTag, setEditingTag] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState('');
  const [renaming, setRenaming] = useState(false);
  // Monotonic request id + mounted guard: overlapping/stale IPC responses can
  // never overwrite newer state or leave the list stuck in loading.
  const requestIdRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      requestIdRef.current += 1;
    };
  }, []);

  const loadTopics = useCallback(() => {
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    const source = largeVaultMode
      ? tauriAPI.listTopics({ limit: 100 }).then((page) => {
          if (!mountedRef.current || requestId !== requestIdRef.current) return;
          setTopicsCursor(page.nextCursor ?? null);
          return page.items.map((item) => ({
            tag: item.tag,
            notes: [],
            count: item.count,
            notesLoaded: false,
          }));
        })
      : linkerService.getTopicGroups().then((groups) => {
          setTopicsCursor(null);
          return (groups ?? []).map(([tag, notes]) => ({
            tag,
            notes: (notes ?? []).map(([note_id, title]) => ({ note_id, title })),
            count: notes?.length ?? 0,
            notesLoaded: true,
          }));
        });
    source
      .then((groups) => {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        if (groups) setTopicGroups(groups);
      })
      .catch((e) => {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        console.error('Failed to load topic groups:', e);
        setError(String((e as Error)?.message ?? e).trim() || 'Could not load topics.');
      })
      .finally(() => {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        setLoading(false);
      });
  }, [largeVaultMode]);

  const loadMoreTopics = async () => {
    if (!topicsCursor || loadingMoreTopics) return;
    setLoadingMoreTopics(true);
    try {
      const page = await tauriAPI.listTopics({ cursor: topicsCursor, limit: 100 });
      setTopicsCursor(page.nextCursor ?? null);
      setTopicGroups((prev) => {
        const seen = new Set(prev.map((g) => g.tag));
        return [
          ...prev,
          ...page.items
            .filter((item) => !seen.has(item.tag))
            .map((item) => ({ tag: item.tag, notes: [], count: item.count, notesLoaded: false })),
        ];
      });
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'topics-error', title: 'Topics' });
    } finally {
      setLoadingMoreTopics(false);
    }
  };

  const loadTopicNotes = useCallback(async (tag: string) => {
    try {
      const page = await tauriAPI.listNotes({ tag, limit: 100, sort: 'title' });
      const notes = page.items.map((note) => ({ note_id: note.path, title: note.title }));
      setTopicGroups((prev) =>
        prev.map((group) =>
          group.tag === tag ? { ...group, notes, notesLoaded: true } : group,
        ),
      );
    } catch (e) {
      console.error('Failed to load topic notes:', tag, e);
      setTopicGroups((prev) =>
        prev.map((group) => (group.tag === tag ? { ...group, notesLoaded: true } : group)),
      );
    }
  }, []);

  useEffect(() => {
    loadTopics();
  }, [loadTopics]);

  // Re-fetch topic groups when the vault changes (external edits, renames,
  // imports), debounced so rapid ingest/index events don't flood the backend.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let timer: number | null = null;
    listen('vault-changed', () => {
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = null;
        if (!disposed) loadTopics();
      }, 300);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => console.error('Failed to listen for vault changes:', e));
    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      unlisten?.();
    };
  }, [loadTopics]);

  useEffect(() => {
    if (!focusTag?.ts) return;
    const tag = String(focusTag.tag ?? '').replace(/^[@#]+/, '');
    setFilter(tag);
    setExpandedTags((previous) => new Set(previous).add(tag));
  }, [focusTag?.ts, focusTag?.tag]);

  const toggleTag = (tag: string) => {
    setExpandedTags((prev) => {
      const next = new Set(prev);
      if (next.has(tag)) next.delete(tag);
      else {
        next.add(tag);
        if (largeVaultMode) {
          const group = topicGroups.find((g) => g.tag === tag);
          if (group && !group.notesLoaded) void loadTopicNotes(tag);
        }
      }
      return next;
    });
  };

  const filteredGroups = useMemo(() => {
    const needle = filter.trim().replace(/^[@#]+/, '').toLowerCase();
    const rows = needle
      ? topicGroups.filter((group) => group.tag.toLowerCase().includes(needle))
      : [...topicGroups];
    rows.sort((a, b) =>
      sort === 'notes'
        ? b.count - a.count || a.tag.localeCompare(b.tag)
        : a.tag.localeCompare(b.tag)
    );
    return rows;
  }, [topicGroups, filter, sort]);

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
      loadTopics();
      onVaultChanged?.();
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'topics-error', title: 'Rename tag' });
    } finally {
      setRenaming(false);
    }
  };

  const totalNotes = topicGroups.reduce((sum, g) => sum + g.count, 0);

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
      const title = noteRow.dataset.noteTitle || noteRow.querySelector('.topics-note-title')?.textContent || '';
      if (!title) return 'suppress';
      const extra = splitMenuItems();
      return {
        ariaLabel: 'Topic note actions',
        items: [
          { kind: 'item', id: 'open', label: 'Open Note', icon: FileText, onSelect: () => onWikiLinkClick(title) },
          {
            kind: 'item',
            id: 'open-split',
            label: 'Open in Split View',
            icon: Columns2,
            onSelect: () => onOpenNoteInSplit?.(title),
          },
          { kind: 'item', id: 'copy-wikilink', label: 'Copy [[Wikilink]]', icon: Copy, onSelect: () => { void copyText(`[[${title}]]`); } },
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

  return (
    <div
      data-region="topics"
      className="topics-view flex-1 h-full flex flex-col overflow-hidden"
    >
      <div className="topics-header py-2.5 border-b border-[var(--color-border)] flex items-center justify-between shrink-0 gap-3 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <h3 className="ui-accent text-xs font-bold text-[var(--color-text-secondary)] uppercase tracking-wider flex items-center gap-1.5 shrink-0">
            <Tags className="w-3.5 h-3.5 text-[var(--color-accent-text)]" filled /> Topics
          </h3>
          <span className="text-xs text-[var(--color-text-secondary)]">
            {loading ? 'Loading…' : `${filteredGroups.length}/${topicGroups.length} topics · ${totalNotes} notes`}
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
          {topicGroups.length > 0 && (
            <button
              onClick={() => {
                const collapse = expandedTags.size === filteredGroups.length && filteredGroups.length > 0;
                setExpandedTags(
                  collapse ? new Set() : new Set(filteredGroups.map((g) => g.tag))
                );
                if (largeVaultMode && !collapse) {
                  for (const group of filteredGroups) {
                    if (!group.notesLoaded) void loadTopicNotes(group.tag);
                  }
                }
              }}
              className="topics-action topics-action--accent text-xs font-semibold"
            >
              {expandedTags.size === filteredGroups.length && filteredGroups.length > 0 ? 'Collapse all' : 'Expand all'}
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
            onClick={() => setSort('alpha')}
          >Alphabetical</button>
          <button
            type="button"
            className="topics-sort-button text-xs px-2 py-1 rounded-md border border-[var(--color-border)]"
            aria-pressed={sort === 'notes'}
            onClick={() => setSort('notes')}
          >Most Notes</button>
        </div>
      </div>

      <div className="topics-scroll flex-1 overflow-y-auto py-4">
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
        {loading && topicGroups.length === 0 ? (
          <div className="text-xs text-[var(--color-text-secondary)] italic">Loading topics…</div>
        ) : error && topicGroups.length === 0 ? null : topicGroups.length === 0 ? (
          <div className="text-xs text-[var(--color-text-secondary)] flex items-center gap-1.5 py-1">
            <Tags className="w-3.5 h-3.5 text-[var(--color-text-secondary)] shrink-0" />
            <span>
              No @topic tags in the vault yet. Write <span className="text-[var(--color-accent-text)]">@topic</span>{' '}
              anywhere in a note to group it.
            </span>
          </div>
        ) : filteredGroups.length === 0 ? (
          <div className="text-xs text-[var(--color-text-secondary)] py-1">No topics match “{filter}”.</div>
        ) : (
          <div className="topics-list">
            {filteredGroups.map((g) => {
              const open = expandedTags.has(g.tag);
              const isEditing = editingTag === g.tag;
              return (
                <div
                  key={g.tag}
                  className="topics-group"
                  data-topic-tag={g.tag}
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
                    <div className="topics-group-row w-full flex items-center gap-2.5">
                      <button
                        onClick={() => toggleTag(g.tag)}
                        aria-expanded={open}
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
                        <span className="topics-count">{g.count}</span>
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
                  {open && (
                    <div className="topics-notes">
                      {largeVaultMode && !g.notesLoaded ? (
                        <div className="text-xs text-[var(--color-text-secondary)] px-2 py-1">Loading notes…</div>
                      ) : (
                        <>
                          {g.notes.map((n) => (
                            <button
                              key={n.note_id}
                              data-topic-note={n.note_id}
                              data-note-title={n.title}
                              onClick={() => onWikiLinkClick(n.title)}
                              className="topics-note-row w-full flex items-center gap-2.5 text-left"
                            >
                              <Link2 className="w-3 h-3 text-[var(--color-text-secondary)] shrink-0" />
                              <span className="topics-note-title">{n.title}</span>
                            </button>
                          ))}
                          {largeVaultMode && g.count > g.notes.length && (
                            <div className="text-[11px] text-[var(--color-text-secondary)] px-2 py-1">
                              Showing first {g.notes.length} of {g.count} notes
                            </div>
                          )}
                        </>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
            {largeVaultMode && topicsCursor && (
              <button
                type="button"
                onClick={() => void loadMoreTopics()}
                disabled={loadingMoreTopics}
                className="topics-action topics-action--accent text-xs font-semibold mt-2"
              >
                {loadingMoreTopics ? 'Loading…' : 'Load more topics'}
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
