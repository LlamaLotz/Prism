import { createContext, memo, useContext, useEffect, useMemo, useRef, useState, type ComponentPropsWithoutRef } from 'react';
import ReactMarkdown, { type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { Check, Copy } from '../icons';
import { copyText } from '../../utils/clipboard';
import { answerBlocks, isWebUrl } from '../research/researchModel';
import { citedNow, lookUpId, resolveCitations } from '../../services/citationLookup';
import { citationBrackets, citationLabel, citationTargets, hidePartialCitation, isCitationId, isUuid, splitCitation, UNAVAILABLE, type Cited } from '../../utils/citations';
import { parseWikiLinkTarget } from '../../utils/markdownParser';

const PREFIX = 'prism-cite:';
const VaultContext = createContext('');

// Text nodes only: code stays literal.
function citationLinks() {
  return (tree: any) => {
    const walk = (parent: any) => {
      if (!parent.children || parent.type === 'link') return;
      parent.children = parent.children.flatMap((node: any) => {
        if (node.type !== 'text') {
          walk(node);
          return [node];
        }
        // split() with one group alternates plain text and bracket contents.
        return node.value.split(/!?\[\[([^\]\n]+)\]\]/).map((value: string, index: number) =>
          index % 2 ? { type: 'link', url: PREFIX + encodeURIComponent(value), children: [] } : { type: 'text', value });
      });
    };
    walk(tree);
  };
}

function CitationLink({ target, cited }: { target: string; cited?: Cited }) {
  const vault = useContext(VaultContext);
  const [gone, setGone] = useState(false);
  const { targetTitle, blockId } = parseWikiLinkTarget(target);
  const byId = isCitationId(targetTitle);
  if (gone || cited?.state === 'missing' || (byId && !cited)) return <span className="study-citation-unavailable">{gone || cited ? UNAVAILABLE : 'source'}</span>;
  if (cited?.state === 'found' && cited.url && safeHref(cited.url)) return <a href={cited.url} target="_blank" rel="noreferrer">{cited.title}</a>;
  const open = async () => {
    // A note may have moved or gone since the answer was shown.
    const now: Cited | undefined = byId ? await lookUpId(vault, target).catch(() => cited) : cited;
    if (now?.state === 'missing') return setGone(true);
    let detail: { path: string; blockId?: string; line?: number } = now?.state === 'found'
      ? { path: now.path, blockId: now.blockId, line: now.line }
      : { path: targetTitle, blockId };
    if (blockId && isUuid(blockId)) {
      const block = await lookUpId(vault, blockId).catch(() => undefined);
      detail = { ...detail, blockId: undefined, ...(block?.state === 'found' ? { blockId: block.blockId, line: block.line } : {}) };
    }
    window.dispatchEvent(new CustomEvent('prism-open-citation', { detail: JSON.parse(JSON.stringify(detail)) }));
  };
  // A link, not a button: it wraps with the sentence and takes none of the panel's button styles.
  return <a href="#" className="study-citation-link" onClick={(event) => { event.preventDefault(); void open(); }}>{citationLabel(target, cited)}</a>;
}

/** Only web and mail addresses open from a chat; anything else stays text. */
const safeHref = (href: string) => /^(https?:\/\/|mailto:)/i.test(href);

const siteName = (url: string) => { try { return new URL(url).host; } catch { return url; } };

/**
 * A picture in a message is never fetched by itself: its address can be written
 * by a web page or a note the model read, and can carry text out.
 */
function RemoteImage({ src, alt }: { src: string; alt: string }) {
  const [allowed, setAllowed] = useState(false);
  if (allowed) return <img src={src} alt={alt} loading="lazy" referrerPolicy="no-referrer" />;
  return (
    <button type="button" className="study-md-media" onClick={(event) => { event.preventDefault(); event.stopPropagation(); setAllowed(true); }}>
      Load remote media: {alt ? `${alt} (${siteName(src)})` : siteName(src)}
    </button>
  );
}

/** Copies what it is given and says so for a moment. */
export function CopyButton({ label, text, className }: { label: string; text: () => string | Promise<string>; className?: string }) {
  const [done, setDone] = useState(false);
  const timer = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const copy = async () => {
    if (!await copyText(await text())) return;
    setDone(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setDone(false), 1500);
  };
  return (
    <button type="button" className={className} aria-label={label} title={done ? 'Copied' : label} onClick={() => void copy()}>
      {done ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
    </button>
  );
}

function CodeBlock({ node: _node, children, ...props }: ComponentPropsWithoutRef<'pre'> & { node?: unknown }) {
  const pre = useRef<HTMLPreElement>(null);
  return (
    <div className="study-md-code">
      <pre ref={pre} {...props}>{children}</pre>
      <CopyButton className="study-md-copy" label="Copy code" text={() => (pre.current?.textContent ?? '').replace(/\n$/, '')} />
    </div>
  );
}

const hasPicture = (node: any): boolean => node?.tagName === 'img' || !!node?.children?.some(hasPicture);

const components: Components = {
  a: function ChatAnchor({ node, href = '', children, ...props }) {
    const vault = useContext(VaultContext);
    if (href.startsWith(PREFIX)) {
      const parts = splitCitation(decodeURIComponent(href.slice(PREFIX.length)), (target) => citedNow(vault, target));
      return <>{parts.map((part, index) => <span key={`${index}-${part.target}`}>{index > 0 && ', '}<CitationLink {...part} /></span>)}</>;
    }
    if (!safeHref(href)) return <>{children}</>;
    const link = <a {...props} href={href} target="_blank" rel="noreferrer">{hasPicture(node) ? siteName(href) : children}</a>;
    // A button cannot sit inside a link, so a linked picture gets the link beside it.
    return hasPicture(node) ? <>{children} {link}</> : link;
  },
  img: ({ src, alt = '' }) => typeof src === 'string' && isWebUrl(src) ? <RemoteImage src={src} alt={alt} /> : <>{alt}</>,
  table: ({ node: _node, ...props }) => <div className="study-md-table" tabIndex={0}><table {...props} /></div>,
  pre: CodeBlock,
};
// A single tilde means "about" far more often than it means strikethrough.
const basicPlugins: any[] = [[remarkGfm, { singleTilde: false }]];
const plugins: any[] = [...basicPlugins, citationLinks];
// Addresses are checked where they are drawn.
const transformUrl = (url: string) => url;

/** Your own message: the same rules for pictures and links, without citations. */
export const UserMarkdown = memo(function UserMarkdown({ content }: { content: string }) {
  return <ReactMarkdown remarkPlugins={basicPlugins} components={components} urlTransform={transformUrl}>{content}</ReactMarkdown>;
});

const Block = memo(function Block({ text, vaultPath }: { text: string; vaultPath: string }) {
  const targets = useMemo(() => citationBrackets(text).flatMap(citationTargets), [text]);
  const wanted = targets.join('\n');
  const [resolved, setResolved] = useState('');
  useEffect(() => {
    if (!wanted) return;
    let alive = true;
    void resolveCitations(vaultPath, targets).then(() => { if (alive) setResolved(wanted); });
    return () => { alive = false; };
  }, [vaultPath, wanted]);
  // The links read the cache while rendering; a new map makes them do so again.
  const current = useMemo(() => ({ ...components }), [resolved]);
  return <ReactMarkdown remarkPlugins={plugins} components={current} urlTransform={transformUrl}>{text}</ReactMarkdown>;
});

// Link and footnote definitions apply to the whole answer, so it cannot be cut up.
const DEFINITION = /^ {0,3}\[[^\]\n]+\]:/m;

/** A chat answer with its citations shown as links to the cited notes. */
export const ChatMarkdown = memo(function ChatMarkdown({ content, vaultPath, streaming = false }: { content: string; vaultPath: string; streaming?: boolean }) {
  const visible = streaming ? hidePartialCitation(content) : content;
  // Block by block, so a growing answer only parses its last one again.
  const blocks = useMemo(() => DEFINITION.test(visible) ? [{ text: visible, start: 0 }] : answerBlocks(visible), [visible]);
  return (
    <VaultContext.Provider value={vaultPath}>
      {blocks.map((block) => <Block key={block.start} text={block.text} vaultPath={vaultPath} />)}
    </VaultContext.Provider>
  );
});
