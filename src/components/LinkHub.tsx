import { NoteLink } from './editor/NoteLink';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Sparkles, Zap, Link2, RefreshCw, Info, Check, X, ExternalLink, EyeOff, Eye, ChevronDown, Anchor, Unlink } from './icons';
import { NoteFile, WikiLink, ResolvedNoteRef, IncomingMention, NoteTitleMatch, tauriAPI } from '../types';
import {
  LinkMention,
  BacklinkInfo,
  DeniedLink,
  resolveNoteRefsForNote,
  createNoteRefCache,
  clearNoteRefCache,
  listenVaultResync,
  findLoadedNotes,
  cachedRefsForNote,
  type NoteRefCache,
} from '../services/linkerService';
import { SemanticMatch, BlockMatch } from '../services/semantic';
import { ErrorDetails } from '../utils/errors';
import { PrismButton, PrismInput } from './glisse';
import { listen } from '@tauri-apps/api/event';

interface LinkHubProps {
  mentions: LinkMention[];
  backlinks: BacklinkInfo[];
  incomingMentions?: IncomingMention[];
  incomingMentionsTruncated?: boolean;
  related: SemanticMatch[];
  blocks: BlockMatch[];
  outbound: WikiLink[];
  /** Hidden local keywords (`---kw---`) declared in the note body. */
  keywords: string[];
  onAddKeyword: (keyword: string) => void;
  onDeleteKeyword: (keyword: string) => void;
  notePath: string;
  vaultPath?: string;
  allNotes: NoteFile[];
  activeContent?: string;
  isLoading: boolean;
  error: ErrorDetails | null;
  /** The first semantic index build is running, so related notes are not known yet. */
  indexBuilding?: boolean;
  /** Persisted dismissals (denied suggestions) for the active note — owned by
   *  the Editor so the toolbar badge, approve flows and this panel agree. */
  deniedEntries: DeniedLink[];
  deniedLoaded: boolean;
  onWikiLinkClick: (targetTitle: string, blockId?: string, line?: number) => void;
  onApproveMention: (
    mention: LinkMention,
    target?: { path: string; relativePath: string; title: string },
  ) => void;
  onApproveSemantic: (match: SemanticMatch) => void;
  onApproveBlock: (match: BlockMatch) => void;
  onUnlinkLink: (link: WikiLink) => void;
  onDeny: (kind: string, target: string, matchedText?: string | null, start?: number, end?: number) => void;
  onRestore: (entry?: DeniedLink) => void;
  onRefresh: () => void;
  onCollapse: () => void;
}

type LinkKind = 'keyword' | 'semantic' | 'block' | 'backlink' | 'outbound' | 'mention';

const TAG_STYLES: Record<LinkKind, { label: string; cls: string; icon: React.ReactNode }> = {
  keyword: {
    label: 'Keyword',
    cls: 'bg-amber-500/10 text-amber-400 border-amber-500/30',
    icon: <Zap className="w-2.5 h-2.5" filled />,
  },
  semantic: {
    label: 'Semantic',
    cls: 'bg-brand-500/10 text-brand-400 border-brand-500/30',
    icon: <Sparkles className="w-2.5 h-2.5" filled />,
  },
  block: {
    label: 'Block',
    cls: 'bg-indigo-500/10 text-indigo-400 border-indigo-500/30',
    icon: <Anchor className="w-2.5 h-2.5" filled />,
  },
  backlink: {
    label: 'Backlink',
    cls: 'bg-sky-500/10 text-sky-400 border-sky-500/30',
    icon: <Link2 className="w-2.5 h-2.5" filled />,
  },
  outbound: {
    label: 'Applied',
    cls: 'bg-emerald-500/10 text-emerald-400 border-emerald-500/30',
    icon: <ExternalLink className="w-2.5 h-2.5" filled />,
  },
  mention: {
    label: 'Mention',
    cls: 'bg-fuchsia-500/10 text-fuchsia-400 border-fuchsia-500/30',
    icon: <Link2 className="w-2.5 h-2.5" filled />,
  },
};

const CARD_CLS =
  'flex items-center gap-2.5 bg-surface border border-border hover:border-brand-500/30 hover:bg-surface-hover p-2 rounded-lg cursor-pointer transition-all';

const APPROVE_CLS =
  'flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-emerald-500/10 border-emerald-500/40 text-emerald-400 hover:bg-emerald-500/20';

const DENY_CLS =
  'flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-slate-800/50 border-slate-700 text-slate-400 hover:bg-red-500/10 hover:border-red-500/40 hover:text-red-400';

const PAGE_SIZE = 100;
/** Most notes offered in the picker of an ambiguous mention. */
const TITLE_MATCH_LIMIT = 50;
const EMPTY_RESOLUTION: Map<string, ResolvedNoteRef | null> = new Map();

const TagPill: React.FC<{ kind: LinkKind }> = ({ kind }) => {
  const t = TAG_STYLES[kind];
  return (
    <span
      className={`shrink-0 inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md border text-xs font-bold uppercase tracking-wide ${t.cls}`}
    >
      {t.icon}
      {t.label}
    </span>
  );
};

const ActionButtons: React.FC<{ onApprove?: () => void; onDeny: () => void }> = ({
  onApprove,
  onDeny,
}) => (
  <div className="shrink-0 flex items-center gap-1" onClick={(e) => e.stopPropagation()}>
    {onApprove && (
      <PrismButton
        onClick={onApprove}
        size="sm"
        title="Approve: create the link"
        aria-label="Approve suggestion"
        className={APPROVE_CLS}
        icon={<Check className="w-3 h-3" filled />}
      >
        Approve
      </PrismButton>
    )}
    <PrismButton
      onClick={onDeny}
      size="sm"
      title="Deny: dismiss this suggestion"
      aria-label="Deny suggestion"
      className={DENY_CLS}
      icon={<X className="w-3 h-3" />}
    >
      Deny
    </PrismButton>
  </div>
);

const normalizePathLower = (value: string) =>
  String(value ?? '').replace(/\\/g, '/').toLowerCase();
const stripMdLower = (value: string) => value.replace(/\.md$/i, '');
const normalizeQuery = (value: string) => normalizePathLower(String(value ?? '').trim());
const basenameOf = (value: string) =>
  String(value ?? '').replace(/\\/g, '/').split('/').pop()?.replace(/\.md$/i, '') ?? '';

interface IncomingCandidate {
  path: string;
  relativePath: string;
  title: string;
}

type ActiveEntry =
  | { kind: 'outbound'; key: string; link: WikiLink }
  | { kind: 'mention'; key: string; mention: LinkMention }
  | { kind: 'semantic'; key: string; match: SemanticMatch }
  | { kind: 'block'; key: string; match: BlockMatch }
  | { kind: 'incoming'; key: string; mention: IncomingMention }
  | { kind: 'backlink'; key: string; backlink: BacklinkInfo };

/** One unified section for every kind of connection to the current note,
 *  differentiated by tag pills and driven by Approve / Deny / Refresh actions.
 *  Denied entries live in the Editor (props) so dismissing every suggestion
 *  also hides the toolbar's Review button. */
export const LinkHub: React.FC<LinkHubProps> = ({
  mentions,
  backlinks,
  incomingMentions = [],
  incomingMentionsTruncated = false,
  related,
  blocks,
  outbound,
  keywords,
  onAddKeyword,
  onDeleteKeyword,
  notePath,
  vaultPath = '',
  allNotes,
  activeContent = '',
  isLoading,
  error,
  indexBuilding = false,
  deniedEntries,
  deniedLoaded,
  onWikiLinkClick,
  onApproveMention,
  onApproveSemantic,
  onApproveBlock,
  onUnlinkLink,
  onDeny,
  onRestore,
  onRefresh,
  onCollapse,
}) => {
  // Three-tab navigation: active suggestions/links vs denied suggestions
  // (keyword/semantic/block) vs hidden applied links (outbound/backlink).
  const [activeTab, setActiveTab] = useState<'active' | 'denied' | 'hidden'>('active');
  // Manual local-keyword entry (hidden from the note, managed here).
  const [keywordInput, setKeywordInput] = useState('');
  const tabsRef = useRef<HTMLDivElement>(null);
  const [activeLimit, setActiveLimit] = useState(PAGE_SIZE);
  const [deniedLimit, setDeniedLimit] = useState(PAGE_SIZE);
  const [hiddenLimit, setHiddenLimit] = useState(PAGE_SIZE);
  const [mentionTargets, setMentionTargets] = useState<Record<string, string>>({});

  // Per-note resolution cache + state, keyed by vault+note so duplicate-title
  // tie-breaks never leak from one source note to another.
  const cacheRef = useRef<NoteRefCache>(createNoteRefCache());
  const resolutionScope = `${vaultPath.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()}\u0000${normalizePathLower(notePath)}`;
  const [resolutionByScope, setResolutionByScope] = useState<
    Map<string, Map<string, ResolvedNoteRef | null>>
  >(new Map());
  const [vaultRevision, setVaultRevision] = useState(0);
  const resolveSeqRef = useRef(0);
  // Notes sharing an ambiguous mention's title, loaded or not (lowercase title).
  const [titleMatches, setTitleMatches] = useState<Map<string, NoteTitleMatch[]>>(new Map());
  const titleLookupsRef = useRef(new Set<string>());

  useEffect(() => {
    cacheRef.current.clear();
    titleLookupsRef.current = new Set();
    setTitleMatches(new Map());
    setResolutionByScope(new Map());
    setVaultRevision((value) => value + 1);
  }, [vaultPath]);

  const dropResolutions = useCallback(() => {
    clearNoteRefCache(cacheRef.current);
    titleLookupsRef.current = new Set();
    setTitleMatches(new Map());
    setResolutionByScope(new Map());
    setVaultRevision((value) => value + 1);
  }, []);

  useEffect(() => listenVaultResync(vaultPath || null, dropResolutions), [vaultPath, dropResolutions]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen('vault-changed', () => {
      if (!disposed) dropResolutions();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => console.error('LinkHub failed to listen for vault changes:', e));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [dropResolutions]);

  useEffect(() => {
    setActiveLimit(PAGE_SIZE);
    setDeniedLimit(PAGE_SIZE);
    setHiddenLimit(PAGE_SIZE);
    setMentionTargets({});
  }, [notePath]);

  const isLocallyKnown = useCallback(
    (query: string) => findLoadedNotes(allNotes, query).length > 0,
    [allNotes],
  );

  const mentionQuery = useCallback(
    (mention: LinkMention) =>
      (mention.targetTitle && mention.targetTitle.trim()) ||
      String(mention.targetNoteId ?? '').trim(),
    [],
  );

  useEffect(() => {
    const lookups = titleLookupsRef.current;
    for (const mention of mentions) {
      if (!mention.ambiguous) continue;
      const title = mentionQuery(mention);
      const key = title.toLowerCase();
      if (!key || lookups.has(key)) continue;
      lookups.add(key);
      // One more than shown, to know whether the list is complete.
      tauriAPI
        .findNotesByTitle({ title, limit: TITLE_MATCH_LIMIT + 1 })
        .then((matches) => {
          if (titleLookupsRef.current !== lookups || !Array.isArray(matches)) return;
          setTitleMatches((prev) => new Map(prev).set(key, matches));
        })
        .catch(() => {
          // Command unavailable: the picker keeps the loaded candidates.
        });
    }
  }, [mentions, mentionQuery, vaultRevision]);

  const resolutionQueries = useMemo(() => {
    const queries: string[] = [];
    const seen = new Set<string>();
    const add = (raw: string | undefined | null) => {
      const query = String(raw ?? '').trim();
      if (!query) return;
      const key = normalizeQuery(query);
      if (!key || seen.has(key) || isLocallyKnown(query)) return;
      seen.add(key);
      queries.push(query);
    };
    for (const link of outbound) add(link.targetTitle);
    for (const mention of mentions) add(mentionQuery(mention));
    for (const match of related) add(match.note_id);
    for (const match of blocks) add(match.note_id);
    for (const mention of incomingMentions) add(mention.sourcePath);
    for (const backlink of backlinks) add(backlink.source_path);
    return queries;
  }, [outbound, mentions, related, blocks, incomingMentions, backlinks, isLocallyKnown, mentionQuery]);

  useEffect(() => {
    if (!vaultPath || !notePath) return;
    const cached = cachedRefsForNote(cacheRef.current, vaultPath, notePath);
    if (cached.size === 0) return;
    setResolutionByScope((prev) => {
      const existing = prev.get(resolutionScope);
      const next = new Map(existing ?? []);
      for (const [key, ref] of cached) {
        if (!next.has(key)) next.set(key, ref.exists ? ref : null);
      }
      if (existing && next.size === existing.size) return prev;
      const scopes = new Map(prev);
      scopes.set(resolutionScope, next);
      return scopes;
    });
  }, [resolutionScope, vaultPath, notePath, vaultRevision]);

  useEffect(() => {
    if (!vaultPath || !notePath || resolutionQueries.length === 0) return;
    const seq = ++resolveSeqRef.current;
    let cancelled = false;
    resolveNoteRefsForNote(cacheRef.current, vaultPath, notePath, resolutionQueries, {
      isCancelled: () => cancelled || seq !== resolveSeqRef.current,
      onBatch: (refs) => {
        if (cancelled || seq !== resolveSeqRef.current) return;
        setResolutionByScope((prev) => {
          const scopeMap = new Map(prev.get(resolutionScope) ?? []);
          for (const ref of refs) {
            const key = normalizeQuery(ref.query);
            if (!key) continue;
            const entry = ref.exists ? ref : null;
            scopeMap.set(key, entry);
            scopeMap.set(stripMdLower(key), entry);
          }
          const scopes = new Map(prev);
          scopes.set(resolutionScope, scopeMap);
          return scopes;
        });
      },
    }).catch(() => {
      // Browser mocks / offline environments: local existence still applies.
    });
    return () => {
      cancelled = true;
    };
  }, [vaultPath, notePath, resolutionScope, resolutionQueries, vaultRevision]);

  const currentResolution =
    resolutionByScope.get(resolutionScope) ?? EMPTY_RESOLUTION;

  const resolvedRefFor = useCallback(
    (query: string): ResolvedNoteRef | null | undefined => {
      const key = normalizeQuery(query);
      if (!key) return undefined;
      if (currentResolution.has(key)) return currentResolution.get(key);
      const noMd = stripMdLower(key);
      if (currentResolution.has(noMd)) return currentResolution.get(noMd);
      return undefined;
    },
    [currentResolution],
  );

  const refForQuery = useCallback(
    (query: string): ResolvedNoteRef | undefined => {
      const key = normalizeQuery(query);
      if (!key) return undefined;
      const note = findLoadedNotes(allNotes, query)[0];
      if (note) {
        return {
          query,
          exists: true,
          path: note.path,
          relativePath: note.relativePath,
          title: note.title,
        };
      }
      const resolved = resolvedRefFor(query);
      return resolved && resolved.exists ? resolved : undefined;
    },
    [allNotes, resolvedRefFor],
  );

  const existsFor = useCallback(
    (query: string): boolean => {
      if (isLocallyKnown(query)) return true;
      const resolved = resolvedRefFor(query);
      return Boolean(resolved && resolved.exists);
    },
    [isLocallyKnown, resolvedRefFor],
  );

  const mentionExists = useCallback(
    (mention: LinkMention): boolean => {
      if (isLocallyKnown(String(mention.targetNoteId ?? ''))) return true;
      return existsFor(mentionQuery(mention));
    },
    [existsFor, isLocallyKnown, mentionQuery],
  );

  // Arrow keys move between tabs (WAI-ARIA tabs pattern); the active tab is
  // the only one in the page tab order, so Tab exits the tablist entirely.
  const handleTabKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>) => {
    const order: Array<'active' | 'denied' | 'hidden'> = ['active', 'denied', 'hidden'];
    const index = order.indexOf(activeTab);
    let nextIndex: number | null = null;
    if (event.key === 'ArrowRight') nextIndex = (index + 1) % order.length;
    else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + order.length) % order.length;
    else if (event.key === 'Home') nextIndex = 0;
    else if (event.key === 'End') nextIndex = order.length - 1;
    if (nextIndex === null) return;
    event.preventDefault();
    const next = order[nextIndex];
    setActiveTab(next);
    tabsRef.current
      ?.querySelector<HTMLButtonElement>(`[role="tab"][data-tab="${next}"]`)
      ?.focus();
  };

  const submitKeyword = () => {
    const kw = keywordInput.trim();
    if (!kw) return;
    onAddKeyword(kw);
    setKeywordInput('');
  };

  // Stable keys (content-offset independent) so dismissals survive edits/refresh.
  const mentionKey = (m: LinkMention) => `keyword-${m.targetNoteId}-${m.matchedText}`;
  const mentionStateKey = (m: LinkMention) =>
    `${m.targetNoteId}:${m.start}:${m.end}:${m.matchedText}`;
  const semanticKey = (m: SemanticMatch) => `semantic-${m.note_id}`;
  const blockKey = (m: BlockMatch) => `block-${m.note_id}-${m.block_id}`;
  const outboundKey = (l: WikiLink) => `outbound-${l.targetTitle.toLowerCase()}`;
  const backlinkKey = (b: BacklinkInfo) => `backlink-${b.source_path.toLowerCase()}`;
  const incomingKey = (m: IncomingMention) =>
    `incoming-${m.sourcePath.toLowerCase()}-${m.startLine}-${m.matchedText}`;
  const deniedKey = (d: DeniedLink) =>
    d.kind === 'semantic'
      ? `semantic-${d.target}`
      : d.kind === 'block'
        ? `block-${d.target}-${d.matched_text ?? ''}`
        : d.kind === 'outbound'
          ? `outbound-${d.target.toLowerCase()}`
          : d.kind === 'backlink'
            ? `backlink-${d.target.toLowerCase()}`
            : `keyword-${d.target}-${d.matched_text ?? ''}`;

  const denied = useMemo(() => new Set(deniedEntries.map(deniedKey)), [deniedEntries]);

  // Denied tab = dismissed *suggestions*; Hidden tab = hidden *applied links*.
  const deniedSuggestions = deniedEntries.filter(
    (d) => d.kind === 'keyword' || d.kind === 'semantic' || d.kind === 'block'
  );
  const hiddenLinks = deniedEntries.filter(
    (d) => d.kind === 'outbound' || d.kind === 'backlink'
  );

  const titleForId = useCallback(
    (id: string) => {
      const needle = normalizeQuery(id);
      const note = findLoadedNotes(allNotes, needle).find((n) =>
        [n.path, n.relativePath, n.title].some(
          (value) => stripMdLower(normalizeQuery(value)) === stripMdLower(needle),
        ),
      );
      if (note) return note.title;
      const ref = refForQuery(id);
      if (ref?.title) return ref.title;
      return basenameOf(id) || id;
    },
    [allNotes, refForQuery],
  );
  const titleByPath = useCallback(
    (path: string) => {
      const ref = refForQuery(path);
      if (ref?.title) return ref.title;
      const found = findLoadedNotes(allNotes, path).find((n) => n.path === path || n.relativePath === path);
      return found ? found.title : basenameOf(path) || path;
    },
    [allNotes, refForQuery],
  );
  const labelForEntry = (d: DeniedLink) =>
    d.kind === 'keyword' ? d.matched_text ?? d.target : titleByPath(d.target) ?? d.target;

  // If an applied link is manually removed from the note body, clear its
  // dismissal so the plain-text mention can be suggested again.
  React.useEffect(() => {
    if (!notePath || deniedEntries.length === 0) return;
    const present = new Set(outbound.map((l) => l.targetTitle.toLowerCase()));
    for (const d of deniedEntries) {
      if (d.kind === 'outbound' && !present.has(d.target.toLowerCase())) {
        onRestore(d);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [outbound, deniedEntries]);

  // Only surface connections whose target/source note actually exists in the
  // active vault: locally loaded notes are immediately trusted, and unloaded
  // targets are verified through resolve_note_refs (which rejects deleted
  // rows and entries from another vault). Unresolved targets stay hidden.
  const visibleOutbound = outbound.filter(
    (l) => !denied.has(outboundKey(l)) && existsFor(l.targetTitle)
  );

  const visibleMentions = mentions.filter(
    (m) => !denied.has(mentionKey(m)) && mentionExists(m)
  );
  const visibleRelated = related.filter(
    (m) => !denied.has(semanticKey(m)) && existsFor(m.note_id)
  );
  const visibleBlocks = blocks.filter(
    (m) => !denied.has(blockKey(m)) && existsFor(m.note_id)
  );
  const visibleIncoming = incomingMentions.filter((m) => {
    const key = `backlink-${m.sourcePath.toLowerCase()}`;
    return !denied.has(key) && existsFor(m.sourcePath);
  });
  const visibleBacklinks = backlinks.filter((b) => {
    if (denied.has(backlinkKey(b)) || !existsFor(b.source_path)) return false;
    // Legacy backlink rows for unlinked mentions duplicate get_incoming_mentions.
    if (
      b.matched_text &&
      incomingMentions.some(
        (m) =>
          normalizePathLower(m.sourcePath) === normalizePathLower(b.source_path) &&
          m.startLine === b.start_line,
      )
    ) {
      return false;
    }
    return true;
  });

  // A note that is both an applied (outbound) link and an incoming backlink is
  // shown once — the backlink card gains the "Applied" pill + Unlink action and
  // the standalone outbound card is skipped, so the same note never overlaps.
  const outboundByTitle = new Map(
    visibleOutbound.map((l) => [l.targetTitle.toLowerCase(), l])
  );
  const backlinkTitleSet = new Set(
    visibleBacklinks.map((b) => b.source_title.toLowerCase())
  );
  const standaloneOutbound = visibleOutbound.filter(
    (l) => !backlinkTitleSet.has(l.targetTitle.toLowerCase())
  );

  const activeEntries: ActiveEntry[] = [
    ...standaloneOutbound.map((link, index) => ({
      kind: 'outbound' as const,
      key: `${outboundKey(link)}:${index}`,
      link,
    })),
    ...visibleMentions.map((mention, index) => ({
      kind: 'mention' as const,
      key: `${mentionKey(mention)}:${mention.start}:${mention.end}:${index}`,
      mention,
    })),
    ...visibleRelated.map((match, index) => ({
      kind: 'semantic' as const,
      key: `${semanticKey(match)}:${index}`,
      match,
    })),
    ...visibleBlocks.map((match, index) => ({
      kind: 'block' as const,
      key: `${blockKey(match)}:${index}`,
      match,
    })),
    ...visibleIncoming.map((mention, index) => ({
      kind: 'incoming' as const,
      key: `${incomingKey(mention)}:${index}`,
      mention,
    })),
    ...visibleBacklinks.map((backlink, index) => ({
      kind: 'backlink' as const,
      key: `${backlinkKey(backlink)}:${index}`,
      backlink,
    })),
  ];

  const total = keywords.length + activeEntries.length;

  const handleRefresh = () => {
    onRefresh();
  };

  const previewContext = useMemo(() => {
    const resolvedRefs = new Map<string, ResolvedNoteRef>();
    for (const [key, ref] of currentResolution) {
      if (ref && ref.exists) resolvedRefs.set(key, ref);
    }
    return { notes: allNotes, notePath, activeContent, onOpen: onWikiLinkClick, resolvedRefs };
  }, [allNotes, notePath, activeContent, onWikiLinkClick, currentResolution]);

  const mentionCandidates = useCallback(
    (mention: LinkMention): IncomingCandidate[] => {
      const titleKey = (mention.targetTitle ?? '').trim().toLowerCase();
      const idKey = normalizeQuery(mention.targetNoteId);
      const candidates = new Map<string, IncomingCandidate>();
      const loaded = [
        ...(titleKey ? findLoadedNotes(allNotes, titleKey) : []),
        ...(idKey ? findLoadedNotes(allNotes, idKey) : []),
      ];
      for (const note of loaded) {
        const titleMatches = Boolean(
          titleKey &&
            (note.title.trim().toLowerCase() === titleKey ||
              stripMdLower(basenameOf(note.name || note.relativePath)).toLowerCase() === titleKey),
        );
        const pathMatches = Boolean(
          idKey &&
            (normalizePathLower(note.path) === idKey ||
              stripMdLower(normalizePathLower(note.path)) === stripMdLower(idKey) ||
              normalizePathLower(note.relativePath) === idKey),
        );
        if (titleMatches || pathMatches) {
          candidates.set(note.path.toLowerCase(), {
            path: note.path,
            relativePath: note.relativePath || note.path,
            title: note.title,
          });
        }
      }
      const ref =
        refForQuery(mentionQuery(mention)) ?? (mention.targetNoteId ? refForQuery(mention.targetNoteId) : undefined);
      if (ref?.exists && ref.path) {
        candidates.set(ref.path.toLowerCase(), {
          path: ref.path,
          relativePath: ref.relativePath || ref.path,
          title: ref.title || mention.targetTitle || basenameOf(ref.path),
        });
      }
      return [...candidates.values()].sort((a, b) =>
        a.relativePath.localeCompare(b.relativePath),
      );
    },
    [allNotes, mentionQuery, refForQuery],
  );

  const renderEntry = (entry: ActiveEntry) => {
    switch (entry.kind) {
      case 'outbound': {
        const l = entry.link;
        const targetRef = refForQuery(l.targetTitle);
        return (
          <div
            key={entry.key}
            className={CARD_CLS}
            onClick={() => onWikiLinkClick(targetRef?.path || l.targetTitle, l.blockId)}
          >
            <TagPill kind="outbound" />
            <div className="flex-1 min-w-0">
              <div className="text-xs font-semibold text-slate-200 truncate">
                <NoteLink raw={`${l.targetTitle}${l.blockId ? `#${l.blockId}` : ''}`} context={previewContext} />
              </div>
              <div className="text-xs text-slate-500 truncate">
                {l.alias
                  ? `Linked via \u201c${l.alias}\u201d`
                  : l.blockId
                    ? `Links to ${l.blockId}`
                    : 'Existing wiki link'}
              </div>
            </div>
            <PrismButton
              onClick={(e) => {
                e.stopPropagation();
                onUnlinkLink(l);
              }}
              title="Unlink: remove the [[wikilink]] syntax, keep the text"
              className="flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-slate-800/50 border-slate-700 text-slate-400 hover:bg-amber-500/10 hover:border-amber-500/40 hover:text-amber-400"
              icon={<Unlink className="w-3 h-3" />}
            >
              Unlink
            </PrismButton>
            <PrismButton
              onClick={(e) => {
                e.stopPropagation();
                onDeny('outbound', l.targetTitle);
              }}
              title="Hide this applied link"
              className={DENY_CLS}
              icon={<X className="w-3 h-3" />}
            >
              Hide
            </PrismButton>
          </div>
        );
      }
      case 'mention': {
        const m = entry.mention;
        const title =
          (m.targetTitle && m.targetTitle.trim()) ||
          refForQuery(mentionQuery(m))?.title ||
          titleForId(m.targetNoteId);
        const stateKey = mentionStateKey(m);
        const found = m.ambiguous ? titleMatches.get(mentionQuery(m).toLowerCase()) : undefined;
        const hasMore = (found?.length ?? 0) > TITLE_MATCH_LIMIT;
        const candidates = !m.ambiguous
          ? []
          : found?.length
            ? found.slice(0, TITLE_MATCH_LIMIT).sort((a, b) => a.relativePath.localeCompare(b.relativePath))
            : mentionCandidates(m);
        const selectedPath = mentionTargets[stateKey] ?? '';
        const chosen = selectedPath
          ? candidates.find((candidate) => candidate.path === selectedPath)
          : undefined;
        const targetRef = refForQuery(mentionQuery(m)) ?? refForQuery(m.targetNoteId);
        return (
          <div
            key={entry.key}
            className={`${CARD_CLS} linkhub-mention${m.ambiguous ? ' linkhub-mention-ambiguous' : ''}`}
            data-ambiguous={m.ambiguous ? 'true' : undefined}
            onClick={() => onWikiLinkClick(targetRef?.path || title)}
          >
            <TagPill kind="keyword" />
            <div className="flex-1 min-w-0">
              <div className="text-xs font-semibold text-slate-200 truncate">
                &ldquo;@{m.matchedText}&rdquo;
              </div>
              <div className="text-xs text-slate-500 truncate">
                → <NoteLink raw={title} context={previewContext}/>
              </div>
              {m.ambiguous && candidates.length > 0 && (
                <select
                  aria-label={`Choose note for ${title}`}
                  className="linkhub-mention-target mt-1 max-w-full rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-xs text-slate-300"
                  value={selectedPath}
                  onClick={(event) => event.stopPropagation()}
                  onChange={(event) => {
                    const value = event.target.value;
                    setMentionTargets((prev) => ({ ...prev, [stateKey]: value }));
                  }}
                >
                  <option value="">{title} (title link)</option>
                  {candidates.map((candidate) => (
                    <option key={candidate.path} value={candidate.path}>
                      {candidate.relativePath || candidate.title}
                    </option>
                  ))}
                  {hasMore && (
                    <option disabled value="more">
                      More than {TITLE_MATCH_LIMIT} notes have this title; only {TITLE_MATCH_LIMIT} are listed.
                    </option>
                  )}
                </select>
              )}
            </div>
            <ActionButtons
              onApprove={() => onApproveMention(m, chosen)}
              onDeny={() => onDeny('keyword', m.targetNoteId, m.matchedText, m.start, m.end)}
            />
          </div>
        );
      }
      case 'semantic': {
        const m = entry.match;
        const ref = refForQuery(m.note_id);
        const title = ref?.title || titleByPath(m.note_id);
        return (
          <div key={entry.key} className={CARD_CLS} onClick={() => onWikiLinkClick(ref?.path || title)}>
            <TagPill kind="semantic" />
            <div className="flex-1 min-w-0">
              <div className="text-xs font-semibold text-slate-200 truncate"><NoteLink raw={title} context={previewContext}/></div>
              <div className="text-xs text-slate-500 truncate">
                {Math.round(m.score * 100)}% similar
              </div>
              {m.matched_text && (
                <div
                  className="mt-1 text-xs text-brand-300/80 line-clamp-2 whitespace-normal border-l-2 border-brand-500/40 pl-2 cursor-pointer"
                  title={
                    m.matched_block_id
                      ? 'Jump to the passage in this note that matched'
                      : 'The passage in this note that best matched'
                  }
                  onClick={(e) => {
                    e.stopPropagation();
                    onWikiLinkClick(ref?.path || title, m.matched_block_id ? `^${m.matched_block_id}` : undefined);
                  }}
                >
                  &ldquo;{m.matched_text.split('\n').join(' ').slice(0, 220)}
                  {m.matched_text.length > 220 ? '…' : ''}&rdquo;
                </div>
              )}
            </div>
            <ActionButtons
              onApprove={() => onApproveSemantic(m)}
              onDeny={() => onDeny('semantic', m.note_id)}
            />
          </div>
        );
      }
      case 'block': {
        const m = entry.match;
        const ref = refForQuery(m.note_id);
        const title = ref?.title || titleByPath(m.note_id);
        return (
          <div
            key={entry.key}
            className={CARD_CLS}
            onClick={() => onWikiLinkClick(ref?.path || title, `^${m.block_id}`)}
          >
            <TagPill kind="block" />
            <div className="flex-1 min-w-0">
              <div className="text-xs font-semibold text-slate-200 truncate"><NoteLink raw={title} context={previewContext}/></div>
              <div className="text-xs text-slate-500 line-clamp-2 whitespace-normal">
                {m.text.split('\n').join(' ')}
              </div>
              <div className="text-xs text-indigo-400/70 truncate">
                {Math.round(m.score * 100)}% · #{m.block_id}
              </div>
            </div>
            <ActionButtons
              onApprove={() => onApproveBlock(m)}
              onDeny={() => onDeny('block', m.note_id, m.block_id)}
            />
          </div>
        );
      }
      case 'incoming': {
        const m = entry.mention;
        const ref = refForQuery(m.sourcePath);
        return (
          <div
            key={entry.key}
            className={`${CARD_CLS} linkhub-incoming-mention`}
            onClick={() => onWikiLinkClick(ref?.path || m.sourcePath, undefined, m.startLine)}
          >
            <TagPill kind="mention" />
            <div className="flex-1 min-w-0">
              <div className="text-xs font-semibold text-slate-200 truncate">
                <NoteLink raw={m.sourceTitle || basenameOf(m.sourcePath)} context={previewContext}/>
              </div>
              <div className="text-xs text-slate-500 truncate">
                Mentioned via &ldquo;{m.matchedText}&rdquo; — not linked
                {m.startLine > 0 && ` · line ${m.startLine}${m.endLine > m.startLine ? `–${m.endLine}` : ''}`}
              </div>
            </div>
            <PrismButton
              onClick={(e) => {
                e.stopPropagation();
                onDeny('backlink', m.sourcePath, m.matchedText);
              }}
              title="Hide this incoming mention"
              className={DENY_CLS}
              icon={<X className="w-3 h-3" />}
            >
              Hide
            </PrismButton>
          </div>
        );
      }
      case 'backlink': {
        const b = entry.backlink;
        const mutual = outboundByTitle.get(b.source_title.toLowerCase());
        const ref = refForQuery(b.source_path);
        return (
          <div
            key={entry.key}
            className={CARD_CLS}
            onClick={() => onWikiLinkClick(ref?.path || b.source_path, undefined, b.start_line)}
          >
            {mutual && <TagPill kind="outbound" />}
            <TagPill kind="backlink" />
            <div className="flex-1 min-w-0">
              <div className="text-xs font-semibold text-slate-200 truncate"><NoteLink raw={b.source_title} context={previewContext}/></div>
              <div className="text-xs text-slate-500 truncate">
                {b.matched_text
                  ? `Mentioned via \u201c${b.matched_text}\u201d \u2014 not linked`
                  : 'Links to this note'}
                {b.start_line > 0 && ` · line ${b.start_line}${b.end_line > b.start_line ? `–${b.end_line}` : ''}`}
              </div>
            </div>
            {mutual && (
              <PrismButton
                onClick={(e) => {
                  e.stopPropagation();
                  onUnlinkLink(mutual);
                }}
                title="Unlink: remove the [[wikilink]] syntax, keep the text"
                className="flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-slate-800/50 border-slate-700 text-slate-400 hover:bg-amber-500/10 hover:border-amber-500/40 hover:text-amber-400"
                icon={<Unlink className="w-3 h-3" />}
              >
                Unlink
              </PrismButton>
            )}
            <PrismButton
              onClick={(e) => {
                e.stopPropagation();
                onDeny('backlink', b.source_path);
              }}
              title="Delete/hide this backlink"
              className={DENY_CLS}
              icon={<X className="w-3 h-3" />}
            >
              Delete
            </PrismButton>
          </div>
        );
      }
    }
  };

  const renderPaging = (
    shown: number,
    totalCount: number,
    onMore: () => void,
    label: string,
  ) => {
    if (totalCount <= shown) return null;
    const remaining = totalCount - shown;
    return (
      <div className="linkhub-paging flex items-center justify-between gap-2 pt-1">
        <span className="text-xs text-slate-500" aria-live="polite">
          Showing {shown} of {totalCount.toLocaleString()} {label}.
        </span>
        <PrismButton
          onClick={onMore}
          size="sm"
          aria-label={`Show more ${label} (${remaining} remaining)`}
          className="text-xs font-semibold text-brand-400 hover:text-brand-300"
        >
          Show more
        </PrismButton>
      </div>
    );
  };

  return (
    <div className="linkhub-panel relative h-full flex flex-col overflow-hidden bg-panel rounded-t-2xl">
      <div className="linkhub-header px-6 py-2 border-b border-slate-900/40 flex items-center justify-between shrink-0">
        <div className="linkhub-header-left flex items-center gap-3 min-w-0">
          <h3 className="ui-accent text-xs font-bold text-slate-400 uppercase tracking-wider flex items-center gap-1.5 shrink-0">
            <Link2 className="w-3.5 h-3.5 text-brand-400" filled /> Links
          </h3>
          <div ref={tabsRef} className="seg-control linkhub-tabs flex items-center gap-1" role="tablist" aria-label="Link filters">
            <button
              type="button"
              role="tab"
              id="linkhub-tab-active"
              data-tab="active"
              aria-selected={activeTab === 'active'}
              tabIndex={activeTab === 'active' ? 0 : -1}
              onClick={() => setActiveTab('active')}
              onKeyDown={handleTabKeyDown}
              className="seg-button"
            >
              Active
              {total > 0 && <span className="linkhub-count">{total}</span>}
            </button>
            <button
              type="button"
              role="tab"
              id="linkhub-tab-denied"
              data-tab="denied"
              aria-selected={activeTab === 'denied'}
              tabIndex={activeTab === 'denied' ? 0 : -1}
              onClick={() => setActiveTab('denied')}
              onKeyDown={handleTabKeyDown}
              className="seg-button"
            >
              Denied
              {deniedSuggestions.length > 0 && <span className="linkhub-count">{deniedSuggestions.length}</span>}
            </button>
            <button
              type="button"
              role="tab"
              id="linkhub-tab-hidden"
              data-tab="hidden"
              aria-selected={activeTab === 'hidden'}
              tabIndex={activeTab === 'hidden' ? 0 : -1}
              onClick={() => setActiveTab('hidden')}
              onKeyDown={handleTabKeyDown}
              className="seg-button"
            >
              Hidden
              {hiddenLinks.length > 0 && <span className="linkhub-count">{hiddenLinks.length}</span>}
            </button>
          </div>
        </div>
        <div className="linkhub-header-actions flex items-center gap-2 shrink-0">
          {isLoading && <span className="text-xs text-slate-500 italic whitespace-nowrap">Scanning…</span>}
          <PrismButton
            onClick={onCollapse}
            size="sm"
            title="Collapse links panel"
            aria-label="Collapse links panel"
            className="text-xs text-slate-600 hover:text-brand-400 transition-colors shrink-0"
            icon={<ChevronDown className="w-3.5 h-3.5" />}
          />
          <PrismButton
            onClick={handleRefresh}
            disabled={isLoading}
            size="sm"
            title="Refresh all link types"
            aria-label="Refresh all link types"
            className="linkhub-refresh inline-flex items-center gap-1.5 px-4 py-1 text-xs text-slate-500 hover:text-brand-400 transition-colors disabled:opacity-50 whitespace-nowrap shrink-0"
            icon={<RefreshCw className={`w-3 h-3 ${isLoading ? 'animate-spin' : ''}`} />}
          >
            Refresh
          </PrismButton>
        </div>
      </div>

      {/* Denied tab: dismissed suggestions (keyword/semantic/block), restore */}
      {activeTab === 'denied' && (
        <div
          role="tabpanel"
          id="linkhub-panel-denied"
          aria-labelledby="linkhub-tab-denied"
          className="px-6 py-3 flex-1 overflow-y-auto"
        >
          <div className="flex items-center justify-between mb-2 gap-2">
            <p className="text-xs text-slate-500">
              Dismissed suggestions for this note.
            </p>
            {deniedSuggestions.length > 0 && (
              <PrismButton
                onClick={() => deniedSuggestions.forEach((d) => onRestore(d))}
                className="text-xs text-violet-400 hover:text-violet-300 font-semibold shrink-0"
              >
                Restore all
              </PrismButton>
            )}
          </div>
          {deniedSuggestions.length === 0 ? (
            <div className="text-xs text-slate-500 flex items-center gap-1.5 py-1">
              <EyeOff className="w-3.5 h-3.5 text-slate-600 shrink-0" />
              <span>
                {!deniedLoaded ? 'Loading denied links…' : 'No denied suggestions for this note.'}
              </span>
            </div>
          ) : (
            <div className="space-y-1.5">
              {deniedSuggestions.slice(0, deniedLimit).map((d) => {
                const kind = d.kind as LinkKind;
                const pillKind: LinkKind = kind === 'block' || kind === 'semantic' ? kind : 'keyword';
                return (
                  <div
                    key={deniedKey(d)}
                    className="flex items-center gap-2 px-3 py-2 rounded-lg bg-slate-900/60 border border-slate-800"
                  >
                    <TagPill kind={pillKind} />
                    <span className="flex-1 min-w-0">
                      <span className="block text-xs text-slate-300 truncate">{labelForEntry(d)}</span>
                      <span className="block text-xs text-slate-600 uppercase tracking-wide mt-0.5">
                        {kind}
                      </span>
                    </span>
                    <PrismButton
                      onClick={() => onRestore(d)}
                      title="Restore this suggestion"
                      aria-label={`Restore ${labelForEntry(d)}`}
                      className="flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-emerald-500/10 border-emerald-500/40 text-emerald-400 hover:bg-emerald-500/20"
                      icon={<Eye className="w-3 h-3" />}
                    >
                      Restore
                    </PrismButton>
                  </div>
                );
              })}
              {renderPaging(deniedLimit, deniedSuggestions.length, () => setDeniedLimit((limit) => limit + PAGE_SIZE), 'denied suggestions')}
            </div>
          )}
        </div>
      )}

      {/* Hidden tab: hidden applied links (outbound/backlink), restore */}
      {activeTab === 'hidden' && (
        <div
          role="tabpanel"
          id="linkhub-panel-hidden"
          aria-labelledby="linkhub-tab-hidden"
          className="px-6 py-3 flex-1 overflow-y-auto"
        >
          <div className="flex items-center justify-between mb-2 gap-2">
            <p className="text-xs text-slate-500">
              Hidden applied links for this note.
            </p>
            {hiddenLinks.length > 0 && (
              <PrismButton
                onClick={() => hiddenLinks.forEach((d) => onRestore(d))}
                className="text-xs text-sky-400 hover:text-sky-300 font-semibold shrink-0"
              >
                Restore all
              </PrismButton>
            )}
          </div>
          {hiddenLinks.length === 0 ? (
            <div className="text-xs text-slate-500 flex items-center gap-1.5 py-1">
              <EyeOff className="w-3.5 h-3.5 text-slate-600 shrink-0" />
              <span>
                {!deniedLoaded ? 'Loading hidden links…' : 'No hidden links for this note.'}
              </span>
            </div>
          ) : (
            <div className="space-y-1.5">
              {hiddenLinks.slice(0, hiddenLimit).map((d) => {
                const kind = d.kind as LinkKind;
                const pillKind: LinkKind = kind === 'outbound' || kind === 'backlink' ? kind : 'keyword';
                return (
                  <div
                    key={deniedKey(d)}
                    className="flex items-center gap-2 px-3 py-2 rounded-lg bg-slate-900/60 border border-slate-800"
                  >
                    <TagPill kind={pillKind} />
                    <span className="flex-1 min-w-0">
                      <span className="block text-xs text-slate-300 truncate">{labelForEntry(d)}</span>
                      <span className="block text-xs text-slate-600 uppercase tracking-wide mt-0.5">
                        {kind}
                      </span>
                    </span>
                    <PrismButton
                      onClick={() => onRestore(d)}
                      title="Restore this link"
                      aria-label={`Restore ${labelForEntry(d)}`}
                      className="flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-emerald-500/10 border-emerald-500/40 text-emerald-400 hover:bg-emerald-500/20"
                      icon={<Eye className="w-3 h-3" />}
                    >
                      Restore
                    </PrismButton>
                  </div>
                );
              })}
              {renderPaging(hiddenLimit, hiddenLinks.length, () => setHiddenLimit((limit) => limit + PAGE_SIZE), 'hidden links')}
            </div>
          )}
        </div>
      )}

      {/* Topics tab removed — topic groups moved to the main Topics view (toolbar) */}

      {activeTab === 'active' && (
        <div
          role="tabpanel"
          id="linkhub-panel-active"
          aria-labelledby="linkhub-tab-active"
          className="px-6 py-3 flex-1 overflow-y-auto"
        >
        {/* Hidden local keywords: declared as `---keyword---` in the note body,
            hidden from the rendered note, and managed exclusively here. */}
        <div className="mb-4 pb-3 border-b border-slate-900/60">
          <div className="flex items-center justify-between mb-1.5">
            <span className="text-xs font-bold uppercase tracking-wider text-slate-500 flex items-center gap-1.5">
              <Zap className="w-3 h-3 text-amber-400" filled /> Keywords
            </span>
            <span className="text-xs text-slate-600 italic">hidden from the note</span>
          </div>
          {keywords.length > 0 ? (
            <div className="flex flex-wrap gap-1.5">
              {keywords.map((kw) => (
                <span
                  key={kw.toLowerCase()}
                  className="keyword-pill inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border bg-amber-500/10 border-amber-500/30 text-amber-300 text-xs font-semibold overflow-hidden"
                >
                  {kw}
                  <PrismButton
                    onClick={() => onDeleteKeyword(kw)}
                    size="sm"
                    title={`Delete keyword "${kw}" from the note`}
                    aria-label={`Delete keyword ${kw}`}
                    className="p-0.5 rounded-full text-amber-400/60 hover:text-red-400 hover:bg-red-500/20 transition-colors"
                    icon={<X className="w-3 h-3" />}
                  />
                </span>
              ))}
            </div>
          ) : (
            <p className="text-xs text-slate-600">
              No keywords yet.
            </p>
          )}
          <div
            className="linkhub-keyword-row flex items-center gap-1.5 mt-2"
            onKeyDown={(e) => {
              if (e.key === 'Enter') submitKeyword();
            }}
          >
            <PrismInput
              aria-label="Add keyword"
              value={keywordInput}
              onValueChange={setKeywordInput}
              placeholder="Add keyword… (e.g. productivity)"
              className="linkhub-keyword-input flex-1 min-w-0 bg-slate-950/70 border border-slate-800 rounded-md px-2 py-1 text-xs text-slate-200 placeholder:text-slate-600 outline-none focus:border-amber-500/40 transition-colors"
            />
            <PrismButton
              onClick={submitKeyword}
              title="Add a hidden local keyword to this note"
              className="linkhub-add flex items-center gap-1 px-2.5 py-1 text-xs font-bold rounded-md border transition-all"
              icon={<Check className="w-3 h-3" filled />}
            >
              Add
            </PrismButton>
          </div>
        </div>

        {incomingMentionsTruncated && (
          <div
            role="status"
            data-linkhub-truncated=""
            className="linkhub-truncated-note mb-3 rounded-md border border-slate-800 bg-slate-900/60 px-3 py-2 text-xs text-slate-400"
          >
            Incoming mentions are truncated: showing the first {incomingMentions.length}. More unlinked mentions exist in this vault.
          </div>
        )}

        {indexBuilding && (
          <div role="status" className="text-xs text-slate-500 flex items-center gap-1.5 py-1">
            <Info className="w-3.5 h-3.5 text-slate-600 shrink-0" />
            <span>The semantic index is still being built. Related notes will appear when it is ready.</span>
          </div>
        )}

        {error ? (
          <div className="text-xs text-slate-500 flex items-start gap-1.5 py-1">
            <Info className="w-3.5 h-3.5 text-slate-600 shrink-0 mt-0.5" />
            <div className="min-w-0">
              <div>{error.human}</div>
              <details className="mt-1 text-xs text-slate-600">
                <summary className="cursor-pointer hover:text-slate-400">Raw error</summary>
                <pre className="mt-1 max-h-24 overflow-auto whitespace-pre-wrap break-words font-mono">{error.raw}</pre>
              </details>
            </div>
          </div>
        ) : total === 0 && indexBuilding ? null : total === 0 ? (
          <div className="text-xs text-slate-500 flex items-center gap-1.5 py-1">
            <Link2 className="w-3.5 h-3.5 text-slate-600 shrink-0" />
            <span>
              {deniedEntries.length > 0
                ? 'All suggestions dismissed.'
                : !deniedLoaded
                  ? 'Loading denied links…'
                  : isLoading
                    ? 'Scanning for connections…'
                    : 'No links found.'}
            </span>
          </div>
        ) : (
          <div className="space-y-2 linkhub-list">
            {activeEntries.slice(0, activeLimit).map(renderEntry)}
            {renderPaging(activeLimit, activeEntries.length, () => setActiveLimit((limit) => limit + PAGE_SIZE), 'links')}
          </div>
        )}
      </div>
      )}
    </div>
  );
};
