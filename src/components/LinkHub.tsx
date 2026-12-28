import { NoteLink } from './editor/NoteLink';
import React, { useMemo, useRef, useState } from 'react';
import { Sparkles, Zap, Link2, RefreshCw, Info, Check, X, ExternalLink, EyeOff, Eye, ChevronDown, Anchor, Unlink } from './icons';
import { NoteFile, WikiLink } from '../types';
import { LinkMention, BacklinkInfo, DeniedLink } from '../services/linkerService';
import { SemanticMatch, BlockMatch } from '../services/semantic';
import { ErrorDetails } from '../utils/errors';
import { PrismButton, PrismInput } from './glisse';

interface LinkHubProps {
  mentions: LinkMention[];
  backlinks: BacklinkInfo[];
  related: SemanticMatch[];
  blocks: BlockMatch[];
  outbound: WikiLink[];
  /** Hidden local keywords (`---kw---`) declared in the note body. */
  keywords: string[];
  onAddKeyword: (keyword: string) => void;
  onDeleteKeyword: (keyword: string) => void;
  notePath: string;
  dictionary: [string, string][];
  allNotes: NoteFile[];
  /** Large-vault paged mode: the full note list isn't loaded in memory, so
   *  don't filter connection entries against an empty in-memory set. */
  pagedVault?: boolean;
  activeContent?: string;
  isLoading: boolean;
  error: ErrorDetails | null;
  /** Persisted dismissals (denied suggestions) for the active note — owned by
   *  the Editor so the toolbar badge, approve flows and this panel agree. */
  deniedEntries: DeniedLink[];
  deniedLoaded: boolean;
  onWikiLinkClick: (targetTitle: string, blockId?: string, line?: number) => void;
  onApproveMention: (mention: LinkMention) => void;
  onApproveSemantic: (match: SemanticMatch) => void;
  onApproveBlock: (match: BlockMatch) => void;
  onUnlinkLink: (link: WikiLink) => void;
  onDeny: (kind: string, target: string, matchedText?: string | null, start?: number, end?: number) => void;
  onRestore: (entry?: DeniedLink) => void;
  onRefresh: () => void;
  /** Large-vault paged mode: explicitly embed/query this note on demand. */
  onRequestSemantic?: () => void;
  onCollapse: () => void;
}

type LinkKind = 'keyword' | 'semantic' | 'block' | 'backlink' | 'outbound';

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
};

const CARD_CLS =
  'flex items-center gap-2.5 bg-surface border border-border hover:border-brand-500/30 hover:bg-surface-hover p-2 rounded-lg cursor-pointer transition-all';

const APPROVE_CLS =
  'flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-emerald-500/10 border-emerald-500/40 text-emerald-400 hover:bg-emerald-500/20';

const DENY_CLS =
  'flex items-center gap-1 px-2 py-1 text-xs font-bold rounded-md border transition-all bg-slate-800/50 border-slate-700 text-slate-400 hover:bg-red-500/10 hover:border-red-500/40 hover:text-red-400';

/** One unified section for every kind of connection to the current note,
 *  differentiated by tag pills and driven by Approve / Deny / Refresh actions.
 *  Denied entries live in the Editor (props) so dismissing every suggestion
 *  also hides the toolbar's Review button. */
export const LinkHub: React.FC<LinkHubProps> = ({
  mentions,
  backlinks,
  related,
  blocks,
  outbound,
  keywords,
  onAddKeyword,
  onDeleteKeyword,
  notePath,
  dictionary,
  allNotes,
  pagedVault = false,
  activeContent = '',
  isLoading,
  error,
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
  onRequestSemantic,
  onCollapse,
}) => {
  const previewContext = { notes: allNotes, notePath, activeContent, onOpen: onWikiLinkClick };
  // Three-tab navigation: active suggestions/links vs denied suggestions
  // (keyword/semantic/block) vs hidden applied links (outbound/backlink).
  const [activeTab, setActiveTab] = useState<'active' | 'denied' | 'hidden'>('active');
  // Manual local-keyword entry (hidden from the note, managed here).
  const [keywordInput, setKeywordInput] = useState('');
  const tabsRef = useRef<HTMLDivElement>(null);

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
  const semanticKey = (m: SemanticMatch) => `semantic-${m.note_id}`;
  const blockKey = (m: BlockMatch) => `block-${m.note_id}-${m.block_id}`;
  const outboundKey = (l: WikiLink) => `outbound-${l.targetTitle.toLowerCase()}`;
  const backlinkKey = (b: BacklinkInfo) => `backlink-${b.source_path.toLowerCase()}`;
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

  const titleForId = (id: string) => {
    const needle = String(id ?? '').toLowerCase();
    const note = allNotes.find((n) =>
      n.path.toLowerCase() === needle ||
      n.relativePath.toLowerCase() === needle ||
      n.title.toLowerCase() === needle
    );
    if (note) return note.title;
    const entry = dictionary.find(([path, label]) =>
      path?.toLowerCase() === needle || label?.toLowerCase() === needle
    );
    if (entry) return entry[1];
    if (pagedVault && /[\\/]/.test(id)) {
      return id.replace(/\\/g, '/').split('/').pop()?.replace(/\.md$/i, '') || id;
    }
    return id;
  };
  const titleByPath = (path: string) =>
    allNotes.find((n) => n.path === path)?.title ??
    path.split(/[\\/]/).pop()?.replace(/\.md$/i, '') ??
    path;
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
  // current vault (`allNotes`). Notes from other vaults — or notes that were
  // deleted (stale SQLite rows) — would otherwise show as ghost suggestions.
  const knownPaths = useMemo(
    () => new Set(allNotes.map((n) => n.path.toLowerCase())),
    [allNotes]
  );
  const knownTitles = useMemo(
    () => new Set(allNotes.map((n) => n.title.toLowerCase())),
    [allNotes]
  );

  const visibleOutbound = outbound.filter(
    (l) => !denied.has(outboundKey(l)) && (pagedVault || knownTitles.has(l.targetTitle.toLowerCase()))
  );

  const visibleMentions = mentions.filter(
    (m) => !denied.has(mentionKey(m)) && (pagedVault || knownPaths.has(m.targetNoteId.toLowerCase()))
  );
  const visibleRelated = related.filter(
    (m) => !denied.has(semanticKey(m)) && (pagedVault || knownPaths.has(m.note_id.toLowerCase()))
  );
  const visibleBlocks = blocks.filter(
    (m) => !denied.has(blockKey(m)) && (pagedVault || knownPaths.has(m.note_id.toLowerCase()))
  );
  const visibleBacklinks = backlinks.filter(
    (b) => !denied.has(backlinkKey(b)) && (pagedVault || knownPaths.has(b.source_path.toLowerCase()))
  );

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
  const total =
    keywords.length +
    visibleMentions.length +
    visibleRelated.length +
    visibleBlocks.length +
    visibleBacklinks.length +
    standaloneOutbound.length;

  const handleRefresh = () => {
    onRefresh();
  };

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
              <span className="linkhub-count">{total}</span>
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
              <span className="linkhub-count">{deniedSuggestions.length}</span>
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
              <span className="linkhub-count">{hiddenLinks.length}</span>
            </button>
          </div>
        </div>
        <div className="linkhub-header-actions flex items-center gap-2 shrink-0">
          {isLoading && <span className="text-xs text-slate-500 italic whitespace-nowrap">Scanning…</span>}
          {pagedVault && onRequestSemantic && (
            <PrismButton
              onClick={onRequestSemantic}
              disabled={isLoading}
              size="sm"
              title="Embed this note on demand and find semantic matches"
              aria-label="Find semantic matches"
              className="linkhub-semantic inline-flex items-center gap-1.5 px-2.5 py-1 text-xs text-slate-400 hover:text-brand-400 border border-slate-800 rounded transition-colors disabled:opacity-50 whitespace-nowrap shrink-0"
              icon={<Sparkles className="w-3 h-3" />}
            >
              Semantic
            </PrismButton>
          )}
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
              {deniedSuggestions.map((d) => {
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
              {hiddenLinks.map((d) => {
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
        ) : total === 0 ? (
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
          <div className="space-y-2">
            {standaloneOutbound.map((l) => (
              <div
                key={outboundKey(l)}
                className={CARD_CLS}
                onClick={() => onWikiLinkClick(l.targetTitle, l.blockId)}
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
            ))}

            {visibleMentions.map((m) => {
              const title = titleForId(m.targetNoteId);
              return (
                <div key={`${mentionKey(m)}:${m.start}:${m.end}`} className={CARD_CLS} onClick={() => onWikiLinkClick(title)}>
                  <TagPill kind="keyword" />
                  <div className="flex-1 min-w-0">
                    <div className="text-xs font-semibold text-slate-200 truncate">
                      &ldquo;@{m.matchedText}&rdquo;
                    </div>
                    <div className="text-xs text-slate-500 truncate">→ <NoteLink raw={title} context={previewContext}/></div>
                  </div>
                  <ActionButtons
                    onApprove={() => onApproveMention(m)}
                    onDeny={() => onDeny('keyword', m.targetNoteId, m.matchedText, m.start, m.end)}
                  />
                </div>
              );
            })}

            {visibleRelated.map((m) => {
              const title = titleByPath(m.note_id);
              return (
                <div key={semanticKey(m)} className={CARD_CLS} onClick={() => onWikiLinkClick(title)}>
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
                          onWikiLinkClick(title, m.matched_block_id ? `^${m.matched_block_id}` : undefined);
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
            })}

            {visibleBlocks.map((m) => {
              const title = titleByPath(m.note_id);
              return (
                <div
                  key={blockKey(m)}
                  className={CARD_CLS}
                  onClick={() => onWikiLinkClick(title, `^${m.block_id}`)}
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
            })}

            {visibleBacklinks.map((b) => {
              const mutual = outboundByTitle.get(b.source_title.toLowerCase());
              return (
              <div
                key={backlinkKey(b)}
                className={CARD_CLS}
                onClick={() => onWikiLinkClick(b.source_title, undefined, b.start_line)}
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
            })}
          </div>
        )}
      </div>
      )}
    </div>
  );
};