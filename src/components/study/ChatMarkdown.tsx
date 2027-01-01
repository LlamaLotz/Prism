import { createContext, useContext, useEffect, useMemo, useState } from 'react';
import ReactMarkdown, { defaultUrlTransform, type Components } from 'react-markdown';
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
  if (cited?.state === 'found' && cited.url) return <a href={cited.url} target="_blank" rel="noreferrer">{cited.title}</a>;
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

const components: Components = {
  a: function ChatAnchor({ node: _node, href = '', children, ...props }) {
    const vault = useContext(VaultContext);
    if (!href.startsWith(PREFIX)) return <a href={href} {...props}>{children}</a>;
    const parts = splitCitation(decodeURIComponent(href.slice(PREFIX.length)), (target) => citedNow(vault, target));
    return <>{parts.map((part, index) => <span key={`${index}-${part.target}`}>{index > 0 && ', '}<CitationLink {...part} /></span>)}</>;
  },
};
const plugins = [citationLinks];
const transformUrl = (url: string) => (url.startsWith(PREFIX) ? url : defaultUrlTransform(url));

/** A chat answer with its citations shown as links to the cited notes. */
export function ChatMarkdown({ content, vaultPath, streaming = false }: { content: string; vaultPath: string; streaming?: boolean }) {
  const visible = streaming ? hidePartialCitation(content) : content;
  const targets = useMemo(() => citationBrackets(visible).flatMap(citationTargets), [visible]);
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
  return (
    <VaultContext.Provider value={vaultPath}>
      <ReactMarkdown remarkPlugins={plugins} components={current} urlTransform={transformUrl}>{visible}</ReactMarkdown>
    </VaultContext.Provider>
  );
}
