import { memo, useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import type { ResearchCandidate } from '../../types';
import { PrismButton } from '../glisse';
import { plainPassage } from './plainPassage';
import { formatDate, isWebUrl, plural, siteOf, tileSources } from './researchModel';

/** The first letter of the site. Icons are never loaded from other servers. */
function SiteMark({ candidate }: { candidate: ResearchCandidate }) {
  const name = isWebUrl(candidate.url) ? siteOf(candidate) : candidate.title;
  return <span className="research-mark" aria-hidden="true">{(name.match(/[\p{L}\p{N}]/u)?.[0] ?? '?').toUpperCase()}</span>;
}

const Row = memo(function Row({ candidate, selected, onSelect, onPreview }: {
  candidate: ResearchCandidate;
  selected: boolean;
  onSelect: (key: string, selected: boolean) => void;
  onPreview: (key: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const details = useId();
  const duplicate = !!candidate.duplicateOf;
  const passages = (candidate.passages?.length ? candidate.passages : [candidate.snippet ?? '']).map(plainPassage).filter(Boolean);
  const date = formatDate(candidate.publishedAt);
  return <li className="research-source" data-key={candidate.key} data-duplicate={duplicate || undefined} tabIndex={-1}>
    <input
      type="checkbox"
      checked={selected && !duplicate}
      disabled={duplicate}
      aria-label={`Select ${candidate.title}`}
      onChange={(event) => onSelect(candidate.key, event.target.checked)}
    />
    <span className="research-source__n">{candidate.n ?? ''}</span>
    <SiteMark candidate={candidate} />
    <div className="research-source__body">
      {isWebUrl(candidate.url)
        ? <a className="research-source__title" href={candidate.url} target="_blank" rel="noreferrer">{candidate.title}</a>
        : <span className="research-source__title">{candidate.title}</span>}
      <span className="research-source__meta">{[siteOf(candidate), date, duplicate ? 'Duplicate' : ''].filter(Boolean).join(' · ')}</span>
      {!open && passages[0] && <span className="research-source__line">{passages[0]}</span>}
      {open && <div id={details} className="research-source__details">
        {passages.map((passage, index) => <blockquote key={index}>{passage}</blockquote>)}
        <PrismButton type="button" onClick={() => onPreview(candidate.key)} aria-label={`Preview ${candidate.title}`}>Preview</PrismButton>
      </div>}
    </div>
    <button
      type="button"
      className="research-source__toggle"
      aria-expanded={open}
      aria-controls={open ? details : undefined}
      aria-label={`Details for ${candidate.title}`}
      onClick={() => setOpen((value) => !value)}
    >{open ? 'Less' : 'More'}</button>
  </li>;
});

export function ResearchSources({ candidates, answer, found, kept, loading, open, onOpenChange, focus, selected, onSelect, onPreview, actions }: {
  candidates: ResearchCandidate[];
  /** The finished answer, empty while it is still being written. */
  answer: string;
  /** Pages the searches returned; the list holds the best of them. */
  found: number;
  /** Sources the engine lists; 0 where it does not say. */
  kept: number;
  /** Sources are still being looked for. */
  loading: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Source to bring into view; `at` changes on every request. */
  focus: { key: string; at: number } | null;
  selected: Set<string>;
  onSelect: (key: string, selected: boolean) => void;
  onPreview: (key: string) => void;
  /** Shown under the list while something is selected. */
  actions: ReactNode;
}) {
  const [filter, setFilter] = useState('');
  const [citedOnly, setCitedOnly] = useState(false);
  const list = useRef<HTMLUListElement>(null);
  const listId = useId();
  const anyCited = candidates.some((row) => row.cited);
  const shown = useMemo(() => {
    const words = filter.trim().toLowerCase();
    return candidates.filter((row) => (!citedOnly || !anyCited || row.cited)
      && (!words || `${row.title} ${siteOf(row)} ${(row.passages ?? []).join(' ')}`.toLowerCase().includes(words)));
  }, [candidates, filter, citedOnly, anyCited]);
  const handled = useRef(0);
  const listed = kept || candidates.length;
  const tiles = useMemo(() => tileSources(candidates, answer), [candidates, answer]);

  useEffect(() => {
    if (!focus || !open || handled.current === focus.at) return;
    const row = Array.from(list.current?.children ?? []).find((item) => (item as HTMLElement).dataset.key === focus.key) as HTMLElement | undefined;
    if (!row) {
      // Hidden by the filter: show everything and come back.
      setFilter('');
      setCitedOnly(false);
      return;
    }
    handled.current = focus.at;
    row.scrollIntoView({ block: 'nearest' });
    row.focus({ preventScroll: true });
  }, [focus, open, shown]);

  if (!candidates.length) {
    return loading ? <div className="research-strip" aria-hidden="true">
      {[0, 1, 2, 3].map((index) => <span key={index} className="research-skeleton research-skeleton--tile" />)}
    </div> : null;
  }
  return <section className="research-sources" aria-label="Sources">
    {!open && <ul className="research-strip">
      {tiles.map((row) => <li key={row.key}>
        <button type="button" className="research-tile" onClick={() => onOpenChange(true)} title={row.title}>
          <span className="research-tile__title">{row.title}</span>
          <span className="research-tile__meta"><SiteMark candidate={row} /><span>{siteOf(row)}</span>{row.n != null && <span>{row.n}</span>}</span>
        </button>
      </li>)}
    </ul>}
    <button type="button" className="research-link research-sources__toggle" aria-expanded={open} aria-controls={open ? listId : undefined} onClick={() => onOpenChange(!open)}>
      {open ? 'Hide sources'
        : found <= listed ? `Show all ${plural(listed, 'source')}`
          : listed === 1 ? 'Show the best source' : `Show the ${listed} best sources`}
    </button>
    {open && <>
      <div className="research-sources__tools">
        <input type="search" aria-label="Filter sources" placeholder="Filter sources" value={filter} onChange={(event) => setFilter(event.target.value)} />
        <label><input type="checkbox" checked={citedOnly && anyCited} disabled={!anyCited} onChange={(event) => setCitedOnly(event.target.checked)} /> Cited only</label>
      </div>
      <ul ref={list} id={listId} className="research-source-list" aria-label="Research candidates">
        {shown.map((row) => <Row key={row.key} candidate={row} selected={selected.has(row.key)} onSelect={onSelect} onPreview={onPreview} />)}
      </ul>
      {!shown.length && <p className="research-muted">No source matches this filter.</p>}
    </>}
    {actions}
  </section>;
}
