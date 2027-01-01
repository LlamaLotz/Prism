import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type FocusEvent, type KeyboardEvent, type MouseEvent, type PointerEvent } from 'react';
import { createPortal } from 'react-dom';
import ReactMarkdown, { defaultUrlTransform, type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import type { ResearchCandidate } from '../../types';
import { openExternal } from '../../services/externalLinks';
import { plainPassage } from './plainPassage';
import { answerBlocks, blockRanges, CITATION, formatDate, isWebUrl, siteOf, UNCHECKED_HINT } from './researchModel';

const PREFIX = 'prism-src:';

/** Turns [n] into citation links and marks the unchecked statements. */
function answerMarks({ known, ranges }: { known: Set<number>; ranges: number[][] }) {
  const marked = (child: object) => ({
    type: 'uncheckedStatement',
    data: { hName: 'span', hProperties: { className: 'research-unchecked', title: UNCHECKED_HINT } },
    children: [child],
  });
  const cites = (value: string): any[] => {
    const out: any[] = [];
    let last = 0;
    for (const match of value.matchAll(CITATION)) {
      const numbers = match[1].split(',').map(Number);
      if (!numbers.every((n) => known.has(n))) continue;
      if (match.index > last) out.push({ type: 'text', value: value.slice(last, match.index) });
      for (const n of numbers) out.push({ type: 'link', url: PREFIX + n, children: [] });
      last = match.index + match[0].length;
    }
    if (last < value.length) out.push({ type: 'text', value: value.slice(last) });
    return out;
  };
  const split = (node: any): any[] => {
    const from: number | undefined = node.position?.start.offset;
    const to: number | undefined = node.position?.end.offset;
    const hit = from == null || to == null ? [] : ranges.filter(([a, b]) => a < to && b > from);
    const parts = node.type === 'text' ? cites(node.value) : [node];
    if (!hit.length) return parts;
    // Offsets match the text only where nothing was escaped; otherwise mark it whole.
    if (node.type !== 'text' || to! - from! !== node.value.length) return parts.map(marked);
    const cuts = [0, node.value.length, ...hit.flat().map((at) => at - from!)]
      .filter((at) => at >= 0 && at <= node.value.length)
      .sort((a, b) => a - b);
    return cuts.slice(1).flatMap((end, index) => {
      const start = cuts[index];
      if (end === start) return [];
      const inside = hit.some(([a, b]) => a <= from! + start && b >= from! + end);
      const pieces = cites(node.value.slice(start, end));
      return inside ? pieces.map(marked) : pieces;
    });
  };
  const walk = (parent: any) => {
    if (!parent.children || parent.type === 'link') return;
    parent.children = parent.children.flatMap((node: any) => {
      if (node.type === 'text' || node.type === 'inlineCode') return node.type === 'text' || ranges.length ? split(node) : [node];
      walk(node);
      return [node];
    });
  };
  return walk;
}

/** Only pages and mail, as in chat: anything else stays plain text. */
const safeHref = (href: string) => /^(https?:\/\/|mailto:)/i.test(href);

const components: Components = {
  a: ({ node: _node, href = '', children, ...props }) => href.startsWith(PREFIX)
    ? <button type="button" className="research-cite" data-cite={href.slice(PREFIX.length)} aria-label={`Source ${href.slice(PREFIX.length)}`}>{href.slice(PREFIX.length)}</button>
    : safeHref(href)
      ? <a href={href} {...props} target="_blank" rel="noreferrer">{children}</a>
      : <>{children}</>,
  // Nothing is fetched from another server to show an answer.
  img: ({ alt }) => <>{alt}</>,
  table: ({ node: _node, ...props }) => <div className="research-table" tabIndex={0}><table {...props} /></div>,
};
const transformUrl = (url: string) => (url.startsWith(PREFIX) || safeHref(url) ? url : defaultUrlTransform(url));

const Block = memo(function Block({ text, ranges, known }: { text: string; ranges: string; known: string }) {
  const plugins = useMemo(() => [
    remarkGfm,
    [answerMarks, {
      known: new Set(known.split(',').map(Number)),
      ranges: ranges ? ranges.split(',').map((range) => range.split('-').map(Number)) : [],
    }],
  ] as any[], [ranges, known]);
  return <ReactMarkdown remarkPlugins={plugins} components={components} urlTransform={transformUrl}>{text}</ReactMarkdown>;
});

interface Card { n: number; anchor: HTMLElement }

export function ResearchAnswer({ answer, candidates, unchecked, writing = false, onShowSource }: {
  answer: string;
  candidates: ResearchCandidate[];
  unchecked: number[][];
  writing?: boolean;
  /** Without it a click only shows the card. */
  onShowSource?: (key: string) => void;
}) {
  const visible = writing ? answer.replace(/\[[\d,\s]*$/, '') : answer;
  const blocks = useMemo(() => answerBlocks(visible), [visible]);
  const known = candidates.map((row) => row.n).filter((n) => n != null).join(',');
  const byN = useMemo(() => new Map(candidates.map((row) => [row.n, row])), [candidates]);
  const root = useRef<HTMLDivElement>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  const [card, setCard] = useState<Card | null>(null);
  const [pos, setPos] = useState({ left: 8, top: 8 });
  const timer = useRef(0);
  const pointer = useRef('mouse');
  const source = card ? byN.get(card.n) : undefined;
  const passage = source ? plainPassage(source.passages?.[0] || source.snippet || '') : '';

  const citeOf = (target: EventTarget) => (target as Element).closest?.<HTMLElement>('[data-cite]') ?? null;
  const later = (run: () => void, ms: number) => { window.clearTimeout(timer.current); timer.current = window.setTimeout(run, ms); };
  const keep = () => window.clearTimeout(timer.current);
  const show = (anchor: HTMLElement) => { keep(); setCard({ n: Number(anchor.dataset.cite), anchor }); };
  useEffect(() => keep, []);

  useLayoutEffect(() => {
    if (!card) return;
    const place = () => {
      const at = card.anchor.getBoundingClientRect();
      const width = cardRef.current?.offsetWidth ?? 300;
      const height = cardRef.current?.offsetHeight ?? 0;
      const below = at.bottom + 6;
      const top = below + height > window.innerHeight - 8 ? Math.max(8, at.top - height - 6) : below;
      const left = Math.max(8, Math.min(at.left - 12, window.innerWidth - width - 8));
      setPos((current) => (current.left === left && current.top === top ? current : { left, top }));
    };
    place();
    const outside = (event: Event) => {
      const target = event.target as Node;
      if (!cardRef.current?.contains(target) && !card.anchor.contains(target)) setCard(null);
    };
    // Escape closes the card before anything around it, wherever the focus is.
    const escape = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      const focused = document.activeElement;
      if (cardRef.current?.contains(focused) || root.current?.contains(focused)) card.anchor.focus();
      setCard(null);
    };
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    document.addEventListener('pointerdown', outside);
    document.addEventListener('keydown', escape, true);
    return () => {
      document.removeEventListener('keydown', escape, true);
      window.removeEventListener('scroll', place, true);
      window.removeEventListener('resize', place);
      document.removeEventListener('pointerdown', outside);
    };
  }, [card]);

  const click = (event: MouseEvent) => {
    const cite = citeOf(event.target);
    if (!cite) return;
    const row = byN.get(Number(cite.dataset.cite));
    if (!row) return;
    keep();
    if ((event.ctrlKey || event.metaKey) && isWebUrl(row.url)) {
      void openExternal(row.url!);
      return;
    }
    // By touch, or in a narrow column, the first step is the card.
    const narrow = (root.current?.clientWidth ?? 0) < 440;
    if (!onShowSource || pointer.current === 'touch' || (narrow && event.detail > 0)) { show(cite); return; }
    setCard(null);
    onShowSource(row.key);
  };
  const keyDown = (event: KeyboardEvent) => {
    if (!card) return;
    if (event.key === 'Tab' && !event.shiftKey && event.target === card.anchor) {
      // The card sits at the end of the document; Tab still goes into it.
      const first = cardRef.current?.querySelector<HTMLElement>('a, button');
      if (first) { event.preventDefault(); first.focus(); }
    }
  };
  const cardKeyDown = (event: KeyboardEvent) => {
    const items = Array.from(cardRef.current?.querySelectorAll<HTMLElement>('a, button') ?? []);
    const leaving = event.key === 'Tab' && document.activeElement === items[event.shiftKey ? 0 : items.length - 1];
    if (!leaving) return;
    event.preventDefault();
    event.stopPropagation();
    card?.anchor.focus();
  };
  const blur = (event: FocusEvent) => {
    const next = event.relatedTarget as Node | null;
    if (cardRef.current?.contains(next) || next === card?.anchor) return;
    later(() => setCard(null), 150);
  };

  return <div
    ref={root}
    className="research-answer"
    aria-busy={writing}
    onClick={click}
    onKeyDown={keyDown}
    onPointerDown={(event: PointerEvent) => { pointer.current = event.pointerType; }}
    onPointerOver={(event) => { const cite = citeOf(event.target); if (cite && event.pointerType === 'mouse') later(() => show(cite), 120); }}
    onPointerOut={(event) => { if (citeOf(event.target) && event.pointerType === 'mouse') later(() => setCard(null), 220); }}
    onFocus={(event) => { const cite = citeOf(event.target); if (cite) show(cite); }}
    onBlur={(event) => { if (citeOf(event.target)) blur(event); }}
  >
    {blocks.map((block) => <Block key={block.start} text={block.text} ranges={blockRanges(block, unchecked)} known={known} />)}
    {unchecked.length > 0 && <p className="research-legend"><span className="research-unchecked">Dotted underline</span>: a number that was not found in the cited source.</p>}
    {card && source && createPortal(<div
      ref={cardRef}
      className="research-card"
      role="dialog"
      aria-label={`Source ${card.n}`}
      style={pos}
      onPointerEnter={keep}
      onPointerLeave={(event) => { if (event.pointerType === 'mouse') later(() => setCard(null), 220); }}
      onKeyDown={cardKeyDown}
      onBlur={blur}
      onFocus={keep}
    >
      <strong>{source.title}</strong>
      <span className="research-card__meta">{[siteOf(source), formatDate(source.publishedAt)].filter(Boolean).join(' · ')}</span>
      {passage && <blockquote>{passage}</blockquote>}
      <span className="research-card__actions">
        {isWebUrl(source.url) && <a href={source.url} target="_blank" rel="noreferrer">Open page</a>}
        {onShowSource && <button type="button" className="research-link" onClick={() => { setCard(null); onShowSource(source.key); }}>Show in list</button>}
      </span>
    </div>, root.current?.closest('dialog') ?? document.body)}
  </div>;
}
