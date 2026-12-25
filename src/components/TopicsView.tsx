import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { Tags, Link2, ChevronDown, ChevronRight, RefreshCw, Network, Pencil } from './icons';
import { listen } from '@tauri-apps/api/event';
import { linkerService } from '../services/linkerService';
import { renameTopicTag } from '../services/topicService';

interface TopicGroup {
  tag: string;
  notes: { note_id: string; title: string }[];
}

interface TopicsViewProps {
  onWikiLinkClick: (targetTitle: string, blockId?: string, line?: number) => void;
  /** Opens the Graph view with the Topics layer enabled and focused on a tag. */
  onViewInGraph?: (tag: string) => void;
  /** Called after a tag rename/merge mutates notes. */
  onVaultChanged?: () => void;
  /** External focus request (e.g. from Graph topic quick jump). */
  focusTag?: { tag: string; ts: number } | null;
}

/** Vault-wide @topic groups: any note mentioning `@tag` (not glued to a
 *  preceding word char) joins that topic. Sorted by tag, expandable, with live
 *  filtering, sort toggle, inline rename/merge and View in Graph. */
export const TopicsView: React.FC<TopicsViewProps> = ({ onWikiLinkClick, onViewInGraph, onVaultChanged, focusTag = null }) => {
  const [topicGroups, setTopicGroups] = useState<TopicGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [expandedTags, setExpandedTags] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState('');
  const [sort, setSort] = useState<'alpha' | 'notes'>('alpha');
  const [editingTag, setEditingTag] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState('');
  const [renaming, setRenaming] = useState(false);
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');

  const loadTopics = useCallback(() => {
    setLoading(true);
    linkerService
      .getTopicGroups()
      .then((groups) =>
        setTopicGroups(
          (groups ?? []).map(([tag, notes]) => ({
            tag,
            notes: (notes ?? []).map(([note_id, title]) => ({ note_id, title })),
          }))
        )
      )
      .catch((e) => {
        console.error('Failed to load topic groups:', e);
        setTopicGroups([]);
      })
      .finally(() => setLoading(false));
  }, []);

  useEffect(() => {
    loadTopics();
  }, [loadTopics]);

  // Re-fetch topic groups when the vault changes (external edits, renames,
  // imports) so a tag added to any note shows up without a manual Refresh.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen('vault-changed', () => loadTopics())
      .then((fn) => {
        unlisten = fn;
      })
      .catch((e) => console.error('Failed to listen for vault changes:', e));
    return () => {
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
      else next.add(tag);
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
        ? b.notes.length - a.notes.length || a.tag.localeCompare(b.tag)
        : a.tag.localeCompare(b.tag)
    );
    return rows;
  }, [topicGroups, filter, sort]);

  const beginRename = (tag: string) => {
    setEditingTag(tag);
    setRenameValue(tag);
    setNotice('');
    setError('');
  };

  const commitRename = async (oldTag: string) => {
    const newTag = renameValue.trim().replace(/^[@#]+/, '');
    if (!newTag) {
      setError('Enter a non-empty tag name.');
      return;
    }
    if (newTag.toLowerCase() === oldTag.toLowerCase()) {
      setEditingTag(null);
      return;
    }
    setRenaming(true);
    setError('');
    setNotice('');
    try {
      const result = await renameTopicTag(oldTag, newTag);
      setNotice(`Renamed @${oldTag} to @${newTag} (${result.updatedNotes} note${result.updatedNotes === 1 ? '' : 's'} updated).`);
      setEditingTag(null);
      loadTopics();
      onVaultChanged?.();
    } catch (e) {
      setError(String((e as Error)?.message ?? e));
    } finally {
      setRenaming(false);
    }
  };

  const totalNotes = topicGroups.reduce((sum, g) => sum + g.notes.length, 0);

  return (
    <div
      data-region="topics"
      className="topics-view flex-1 h-full flex flex-col overflow-hidden"
    >
      <div className="topics-header px-6 py-2.5 border-b border-neutral-900 flex items-center justify-between shrink-0 gap-3 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <h3 className="ui-accent text-xs font-bold text-neutral-400 uppercase tracking-wider flex items-center gap-1.5 shrink-0">
            <Tags className="w-3.5 h-3.5 text-teal-400" filled /> Topics
          </h3>
          <span className="text-xs text-neutral-500">
            {loading ? 'Loading…' : `${filteredGroups.length}/${topicGroups.length} topics · ${totalNotes} notes`}
          </span>
        </div>
        <div className="flex items-center gap-2">
          {topicGroups.length > 0 && (
            <button
              onClick={() =>
                setExpandedTags(
                  expandedTags.size === filteredGroups.length && filteredGroups.length > 0
                    ? new Set()
                    : new Set(filteredGroups.map((g) => g.tag))
                )
              }
              className="topics-action text-xs text-teal-400 hover:text-teal-300 font-semibold"
            >
              {expandedTags.size === filteredGroups.length && filteredGroups.length > 0 ? 'Collapse all' : 'Expand all'}
            </button>
          )}
          <button
            onClick={loadTopics}
            disabled={loading}
            title="Refresh topic groups"
            className="topics-action text-xs text-neutral-500 hover:text-teal-400 transition-colors flex items-center gap-1 disabled:opacity-50"
          >
            <RefreshCw className={`w-3 h-3 ${loading ? 'animate-spin' : ''}`} /> Refresh
          </button>
        </div>
      </div>

      <div className="topics-controls px-6 py-2 flex items-center gap-2 flex-wrap border-b border-neutral-900/60 shrink-0">
        <input
          type="search"
          aria-label="Filter topics"
          placeholder="Filter topics… (@tag)"
          value={filter}
          onChange={(event) => setFilter(event.target.value)}
          className="topics-filter text-xs bg-slate-950 border border-slate-800 rounded-md px-2 py-1 text-slate-200 placeholder:text-slate-600 focus:outline-none focus:border-teal-500/60"
        />
        <div className="topics-sort inline-flex items-center gap-1" role="group" aria-label="Sort topics">
          <button
            type="button"
            className="topics-sort-button text-xs px-2 py-1 rounded-md border border-slate-800"
            aria-pressed={sort === 'alpha'}
            onClick={() => setSort('alpha')}
          >Alphabetical</button>
          <button
            type="button"
            className="topics-sort-button text-xs px-2 py-1 rounded-md border border-slate-800"
            aria-pressed={sort === 'notes'}
            onClick={() => setSort('notes')}
          >Most Notes</button>
        </div>
      </div>

      <div className="topics-scroll flex-1 overflow-y-auto px-6 py-4">
        {error && <p role="alert" className="topics-error text-xs text-rose-300 mb-2">{error}</p>}
        {notice && <p role="status" className="topics-notice text-xs text-teal-300 mb-2">{notice}</p>}
        {loading && topicGroups.length === 0 ? (
          <div className="text-xs text-neutral-500 italic">Loading topics…</div>
        ) : topicGroups.length === 0 ? (
          <div className="text-xs text-neutral-500 flex items-center gap-1.5 py-1">
            <Tags className="w-3.5 h-3.5 text-neutral-600 shrink-0" />
            <span>
              No @topic tags in the vault yet. Write <span className="text-teal-400">@topic</span>{' '}
              anywhere in a note to group it.
            </span>
          </div>
        ) : filteredGroups.length === 0 ? (
          <div className="text-xs text-neutral-500 py-1">No topics match “{filter}”.</div>
        ) : (
          <div className="topics-list">
            {filteredGroups.map((g) => {
              const open = expandedTags.has(g.tag);
              const isEditing = editingTag === g.tag;
              return (
                <div
                  key={g.tag}
                  className="topics-group"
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
                        className="topics-rename-input text-xs bg-slate-950 border border-slate-800 rounded px-2 py-1 text-slate-200"
                      />
                      <button type="submit" disabled={renaming} className="topics-action text-xs text-teal-300 font-semibold">
                        {renaming ? 'Saving…' : 'Save tag'}
                      </button>
                      <button type="button" disabled={renaming} onClick={() => setEditingTag(null)} className="topics-action text-xs text-neutral-400">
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
                          <ChevronDown className="w-3.5 h-3.5 text-teal-400 shrink-0" filled />
                        ) : (
                          <ChevronRight className="w-3.5 h-3.5 text-neutral-500 shrink-0" />
                        )}
                        <span className="topics-tag">
                          @{g.tag}
                        </span>
                        <span className="topics-count">{g.notes.length}</span>
                      </button>
                      <button
                        type="button"
                        className="topics-group-action text-xs text-neutral-400 hover:text-teal-300 inline-flex items-center gap-1"
                        aria-label={`Rename or merge @${g.tag}`}
                        title="Rename or merge this tag"
                        onClick={() => beginRename(g.tag)}
                      >
                        <Pencil className="w-3 h-3" aria-hidden="true" /> Rename / Merge
                      </button>
                      <button
                        type="button"
                        className="topics-group-action topics-view-graph text-xs text-teal-400 hover:text-teal-300 inline-flex items-center gap-1"
                        aria-label={`View ${g.tag} in Graph`}
                        title="View this topic in Graph"
                        onClick={() => onViewInGraph?.(g.tag)}
                      >
                        <Network className="w-3 h-3" aria-hidden="true" /> View in Graph
                      </button>
                    </div>
                  )}
                  {open && (
                    <div className="topics-notes">
                      {g.notes.map((n) => (
                        <button
                          key={n.note_id}
                          onClick={() => onWikiLinkClick(n.title)}
                          className="topics-note-row w-full flex items-center gap-2.5 text-left"
                        >
                          <Link2 className="w-3 h-3 text-neutral-600 shrink-0" />
                          <span className="topics-note-title">{n.title}</span>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
