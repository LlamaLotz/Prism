import { invoke } from '@tauri-apps/api/core';
import { serialQueue } from './serialQueue';
import type { ChangeSet } from '@codemirror/state';
import { listen } from '@tauri-apps/api/event';
import { vaultPathsEqual, type NoteFile, type VaultTreeResync } from '../types';
import type {
  IncomingMention,
  IncomingMentionsPage,
  ResolvedNoteRef,
  TopicNoteItem,
  TopicNotesPage,
  TopicSummariesPage,
  TopicSummary,
  GetTopicNotesRequest,
  GetTopicSummariesRequest,
} from '../types';

export interface LinkMention {
  targetNoteId: string;
  targetTitle?: string;
  matchedText: string;
  start: number;
  end: number;
  ambiguous?: boolean;
}

export interface BacklinkInfo {
  source_path: string;
  source_title: string;
  start_line: number;
  end_line: number;
  matched_text: string | null;
}

export interface DeniedLink {
  kind: string;
  target: string;
  matched_text: string | null;
}

/** The backend rejects `resolve_note_refs` requests above this many targets. */
export const NOTE_REF_BATCH_SIZE = 1000;

/** Per-note cache of resolved reference queries (`normalized vault+path` -> query -> ref). */
export type NoteRefCache = Map<string, Map<string, ResolvedNoteRef>>;

const normalizeQueryKey = (value: unknown) =>
  String(value ?? '').trim().toLowerCase();
const stripMdKey = (value: string) => value.replace(/\.md$/i, '');
const noteCacheKey = (vaultPath: string, notePath: string | null) =>
  `${String(vaultPath ?? '').replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()}\u0000${String(notePath ?? '').replace(/\\/g, '/').toLowerCase()}`;

export function createNoteRefCache(): NoteRefCache {
  return new Map();
}

export function clearNoteRefCache(cache: NoteRefCache): void {
  cache.clear();
}

export function cachedRefsForNote(
  cache: NoteRefCache,
  vaultPath: string,
  notePath: string | null,
): Map<string, ResolvedNoteRef> {
  return cache.get(noteCacheKey(vaultPath, notePath)) ?? new Map();
}

const normalizeResolvedRef = (raw: any, fallbackQuery: string): ResolvedNoteRef => {
  const query = String(raw?.query ?? fallbackQuery ?? '');
  const exists = Boolean(raw?.exists);
  const path = String(raw?.path ?? raw?.relativePath ?? raw?.relative_path ?? query);
  const relativePath = String(raw?.relativePath ?? raw?.relative_path ?? raw?.path ?? query);
  const title = String(
    raw?.title ??
      (query.replace(/\\/g, '/').split('/').pop() ?? query).replace(/\.md$/i, ''),
  );
  return {
    query,
    exists,
    path: exists ? path : path || query,
    relativePath: exists ? relativePath : relativePath || query,
    title: exists ? title : title || query,
  };
};

export interface ResolveNoteRefsOptions {
  onBatch?: (refs: ResolvedNoteRef[], batchIndex: number, totalBatches: number) => void;
  isCancelled?: () => boolean;
  cache?: NoteRefCache;
}

/**
 * Resolves reference targets in contract-sized batches (1000 per call).
 * Duplicate targets are resolved once, results keep the first-occurrence order
 * of the targets, and `onBatch` receives each completed batch so callers can
 * update visible links incrementally.
 */
export async function resolveNoteRefsBatched(
  vaultPath: string,
  fromPath: string | null,
  targets: string[],
  options: ResolveNoteRefsOptions = {},
): Promise<ResolvedNoteRef[]> {
  const unique: string[] = [];
  const seen = new Set<string>();
  for (const target of targets ?? []) {
    const raw = String(target ?? '').trim();
    if (!raw) continue;
    const key = normalizeQueryKey(raw);
    if (seen.has(key)) continue;
    seen.add(key);
    unique.push(raw);
  }
  if (unique.length === 0) return [];

  const totalBatches = Math.ceil(unique.length / NOTE_REF_BATCH_SIZE);
  const results: ResolvedNoteRef[] = [];
  for (let index = 0; index < unique.length; index += NOTE_REF_BATCH_SIZE) {
    if (options.isCancelled?.()) break;
    const batch = unique.slice(index, index + NOTE_REF_BATCH_SIZE);
    const rawList = await invoke<unknown>('resolve_note_refs', {
      vaultPath,
      fromPath: fromPath ?? null,
      targets: batch,
    });
    if (options.isCancelled?.()) break;
    const list = Array.isArray(rawList) ? (rawList as Array<Record<string, unknown>>) : [];
    const byQuery = new Map<string, Record<string, unknown>>();
    for (const entry of list) {
      if (!entry || typeof entry !== 'object') continue;
      const query = normalizeQueryKey((entry as Record<string, unknown>).query);
      if (query) byQuery.set(query, entry as Record<string, unknown>);
    }
    const batchRefs = batch.map((query, position) => {
      const raw =
        byQuery.get(normalizeQueryKey(query)) ??
        (position < list.length ? list[position] : undefined);
      return normalizeResolvedRef(raw, query);
    });
    results.push(...batchRefs);
    options.onBatch?.(batchRefs, Math.floor(index / NOTE_REF_BATCH_SIZE), totalBatches);
  }
  return results;
}

/**
 * Resolves targets for one note, reusing cached entries and fetching only the
 * remaining targets through `resolveNoteRefsBatched`. The cache is keyed per
 * note (and vault), so switching back to a note reuses its resolved links while
 * another note's same-folder tie-breaks stay independent.
 */
export async function resolveNoteRefsForNote(
  cache: NoteRefCache,
  vaultPath: string,
  fromPath: string | null,
  targets: string[],
  options: ResolveNoteRefsOptions = {},
): Promise<ResolvedNoteRef[]> {
  const cacheKey = noteCacheKey(vaultPath, fromPath);
  let noteCache = cache.get(cacheKey);
  if (!noteCache) {
    noteCache = new Map();
    cache.set(cacheKey, noteCache);
  }
  while (cache.size > 64) {
    const oldest = cache.keys().next().value;
    if (!oldest || oldest === cacheKey) break;
    cache.delete(oldest);
  }

  const lookupCached = (key: string): ResolvedNoteRef | undefined =>
    noteCache!.get(key) ?? noteCache!.get(stripMdKey(key));

  const targetKeys: Array<{ raw: string; key: string }> = [];
  const seenTargets = new Set<string>();
  for (const target of targets ?? []) {
    const raw = String(target ?? '').trim();
    if (!raw) continue;
    const key = normalizeQueryKey(raw);
    if (seenTargets.has(key)) continue;
    seenTargets.add(key);
    targetKeys.push({ raw, key });
  }
  if (targetKeys.length === 0) return [];

  const output: Array<ResolvedNoteRef | null> = targetKeys.map(({ key }) => lookupCached(key) ?? null);
  const pending: string[] = [];
  const seenPending = new Set<string>();
  for (const { raw, key } of targetKeys) {
    if (lookupCached(key)) continue;
    if (seenPending.has(key)) continue;
    seenPending.add(key);
    pending.push(raw);
  }
  if (pending.length === 0) {
    return output.filter((ref): ref is ResolvedNoteRef => !!ref);
  }

  const resolved = await resolveNoteRefsBatched(vaultPath, fromPath, pending, {
    isCancelled: options.isCancelled,
    onBatch: (refs, batchIndex, totalBatches) => {
      for (const ref of refs) {
        const key = normalizeQueryKey(ref.query);
        if (!key) continue;
        noteCache!.set(key, ref);
        noteCache!.set(stripMdKey(key), ref);
      }
      options.onBatch?.(refs, batchIndex, totalBatches);
    },
  });
  const resolvedByKey = new Map<string, ResolvedNoteRef>();
  for (const ref of resolved) {
    const key = normalizeQueryKey(ref.query);
    resolvedByKey.set(key, ref);
    resolvedByKey.set(stripMdKey(key), ref);
  }
  for (let index = 0; index < targetKeys.length; index += 1) {
    if (output[index]) continue;
    const { key } = targetKeys[index];
    output[index] = resolvedByKey.get(key) ?? resolvedByKey.get(stripMdKey(key)) ?? null;
  }
  return output.filter((ref): ref is ResolvedNoteRef => !!ref);
}

/**
 * Bulk changes (topic renames, more than 500 notes) arrive as
 * `vault-tree-resync` instead of `vault-changed`. Calls `onResync` once per
 * burst; without `vaultPath` every resync counts. Returns the unsubscribe.
 */
export function listenVaultResync(vaultPath: string | null, onResync: () => void): () => void {
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const unlisten = listen<VaultTreeResync>('vault-tree-resync', (event) => {
    if (disposed || (vaultPath && !vaultPathsEqual(event.payload?.vaultPath, vaultPath))) return;
    if (timer !== null) return;
    timer = setTimeout(() => {
      timer = null;
      if (!disposed) onResync();
    }, 300);
  });
  unlisten.catch((e) => console.error('Failed to listen for vault resyncs:', e));
  return () => {
    disposed = true;
    if (timer !== null) clearTimeout(timer);
    void unlisten.then((fn) => fn()).catch(() => {});
  };
}

/** Lowercase, `/`-separated key without `.md`, shared by paths, names and titles. */
export const noteIndexKey = (value: unknown): string =>
  String(value ?? '').trim().replace(/\\/g, '/').toLowerCase().replace(/\.md$/, '');

const loadedNoteIndexes = new WeakMap<NoteFile[], Map<string, NoteFile[]>>();

/**
 * Loaded notes whose path, relative path, file name or title equals `query`,
 * in array order. The index is built once per `notes` array, so rendering
 * many rows never scans the array per row.
 */
export function findLoadedNotes(notes: NoteFile[], query: string): NoteFile[] {
  let index = loadedNoteIndexes.get(notes);
  if (!index) {
    index = new Map();
    for (const note of notes) {
      const keys = new Set([note.path, note.relativePath, note.name, note.title].map(noteIndexKey));
      for (const key of keys) {
        if (!key) continue;
        const list = index.get(key);
        if (list) list.push(note);
        else index.set(key, [note]);
      }
    }
    loadedNoteIndexes.set(notes, index);
  }
  return index.get(noteIndexKey(query)) ?? [];
}

/**
 * Moves mention offsets from a scanned snapshot to the current text. A mention
 * whose text was edited, or that lies outside a change set (CRLF text is longer
 * than the editor's copy), is dropped; the others survive.
 */
export function mapMentionsThroughChanges(
  mentions: LinkMention[],
  current: string,
  changes: ChangeSet[],
): LinkMention[] {
  const mapped: LinkMention[] = [];
  for (const mention of mentions) {
    let { start, end } = mention;
    try {
      for (const change of changes) {
        start = change.mapPos(start, 1);
        end = change.mapPos(end, -1);
      }
    } catch {
      continue;
    }
    if (start < 0 || end < start || current.slice(start, end) !== mention.matchedText) continue;
    mapped.push({ ...mention, start, end });
  }
  return mapped;
}

const normalizeLinkMention = (raw: any): LinkMention => ({
  targetNoteId: String(raw?.targetNoteId ?? raw?.target_note_id ?? ''),
  targetTitle: String(raw?.targetTitle ?? raw?.target_title ?? ''),
  matchedText: String(raw?.matchedText ?? raw?.matched_text ?? ''),
  start: Number(raw?.start ?? 0),
  end: Number(raw?.end ?? 0),
  ambiguous: Boolean(raw?.ambiguous),
});

const normalizeIncomingMention = (raw: any): IncomingMention => ({
  sourcePath: String(raw?.sourcePath ?? raw?.source_path ?? ''),
  sourceTitle: String(raw?.sourceTitle ?? raw?.source_title ?? ''),
  startLine: Number(raw?.startLine ?? raw?.start_line ?? 0),
  endLine: Number(raw?.endLine ?? raw?.end_line ?? 0),
  matchedText: String(raw?.matchedText ?? raw?.matched_text ?? ''),
});

const normalizeTopicSummary = (raw: any): TopicSummary => ({
  tag: String(raw?.tag ?? ''),
  noteCount: Number(raw?.noteCount ?? raw?.note_count ?? 0),
});

const normalizeTopicNoteItem = (raw: any): TopicNoteItem => ({
  path: String(raw?.path ?? ''),
  relativePath: String(raw?.relativePath ?? raw?.relative_path ?? ''),
  title: String(raw?.title ?? ''),
});

// Starting and stopping apply in the order they were asked for.
const switchWatcher = serialQueue();

export const linkerService = {
  async initLinker(patterns: string[]): Promise<void> {
    await invoke('init_linker', { patterns });
  },

  async startWatchingVault(vaultPath: string): Promise<void> {
    await switchWatcher(() => invoke('start_watching_vault', { vaultPath }));
  },

  async stopWatchingVault(): Promise<void> {
    await switchWatcher(() => invoke('stop_watching_vault'));
  },

  async getVaultDictionary(): Promise<[string, string][]> {
    return await invoke('get_vault_dictionary');
  },

  // @keyword topic groups: [tag, [[note_id, title], ...]][] (legacy graph layer)
  async getTopicGroups(): Promise<[string, [string, string][]][]> {
    return await invoke('get_topic_groups');
  },

  async getTopicSummaries(
    request: GetTopicSummariesRequest = {},
  ): Promise<TopicSummariesPage> {
    const raw = await invoke<any>('get_topic_summaries', {
      filter: request.filter ?? null,
      sort: request.sort ?? null,
      offset: request.offset ?? null,
      limit: request.limit ?? null,
    });
    return {
      totalTopics: Number(raw?.totalTopics ?? raw?.total_topics ?? 0),
      totalTaggedNotes: Number(raw?.totalTaggedNotes ?? raw?.total_tagged_notes ?? 0),
      items: (Array.isArray(raw?.items) ? raw.items : []).map(normalizeTopicSummary),
      nextOffset:
        raw?.nextOffset !== undefined
          ? raw.nextOffset === null
            ? null
            : Number(raw.nextOffset)
          : raw?.next_offset !== undefined
            ? raw.next_offset === null
              ? null
              : Number(raw.next_offset)
            : null,
      ...(raw?.counting === true ? { counting: true } : {}),
    };
  },

  async getTopicNotes(request: GetTopicNotesRequest): Promise<TopicNotesPage> {
    const raw = await invoke<any>('get_topic_notes', {
      tag: request.tag,
      cursor: request.cursor ?? null,
      limit: request.limit ?? null,
    });
    return {
      tag: String(raw?.tag ?? request.tag),
      totalNotes: Number(raw?.totalNotes ?? raw?.total_notes ?? 0),
      items: (Array.isArray(raw?.items) ? raw.items : []).map(normalizeTopicNoteItem),
      nextCursor:
        raw?.nextCursor !== undefined
          ? raw.nextCursor
          : raw?.next_cursor !== undefined
            ? raw.next_cursor
            : null,
    };
  },

  async indexNote(
    id: string,
    title: string,
    path: string,
    aliases: string[]
  ): Promise<void> {
    await invoke('index_note', { id, title, path, aliases });
  },

  async getIncomingBacklinks(targetId: string): Promise<BacklinkInfo[]> {
    return await invoke('get_incoming_backlinks', { targetId });
  },

  // Lightweight, active-note-only backlink fetch (with source line ranges).
  async getBacklinksForNote(notePath: string): Promise<BacklinkInfo[]> {
    return await invoke('get_backlinks_for_note', { notePath });
  },

  async scanNoteMentions(
    notePath: string,
    content: string,
    limit?: number | null,
  ): Promise<LinkMention[]> {
    const raw = await invoke<any>('scan_note_mentions', {
      notePath,
      content,
      limit: limit ?? null,
    });
    return (Array.isArray(raw) ? raw : []).map(normalizeLinkMention);
  },

  async getIncomingMentions(
    notePath: string,
    limit?: number | null,
  ): Promise<IncomingMentionsPage> {
    const raw = await invoke<any>('get_incoming_mentions', {
      notePath,
      limit: limit ?? null,
    });
    return {
      items: (Array.isArray(raw?.items) ? raw.items : []).map(normalizeIncomingMention),
      truncated: Boolean(raw?.truncated),
    };
  },

  async scanUnlinkedMentions(
    content: string,
    currentNoteId: string,
    dictionary: [string, string][]
  ): Promise<LinkMention[]> {
    const mentions: any[] = await invoke('scan_unlinked_mentions', {
      content,
      currentNoteId,
      dictionary,
    });

    return (Array.isArray(mentions) ? mentions : []).map((m) => ({
      targetNoteId: m.target_note_id,
      matchedText: m.matched_text,
      start: m.start,
      end: m.end,
    }));
  },

  async applyApprovedLinks(filePath: string, approvedLinks: LinkMention[]): Promise<void> {
    const rustLinks = approvedLinks.map((l) => ({
      target_note_id: l.targetNoteId,
      matched_text: l.matchedText,
      start: l.start,
      end: l.end,
    }));
    await invoke('apply_approved_links', { filePath, approvedLinks: rustLinks });
  },

  async addDeniedLink(
    notePath: string,
    kind: string,
    target: string,
    matchedText?: string | null
  ): Promise<void> {
    await invoke('add_denied_link', {
      notePath,
      kind,
      target,
      matchedText: matchedText ?? null,
    });
  },

  async getDeniedLinks(notePath: string): Promise<DeniedLink[]> {
    return await invoke('get_denied_links', { notePath });
  },

  async removeDeniedLink(
    notePath: string,
    kind?: string,
    target?: string,
    matchedText?: string | null
  ): Promise<void> {
    await invoke('remove_denied_link', {
      notePath,
      kind: kind ?? null,
      target: target ?? null,
      matchedText: matchedText ?? null,
    });
  },
};
