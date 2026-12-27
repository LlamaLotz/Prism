import { openPdf } from '../services/research';
import { toast } from '../services/toast';
import { FolderPicker } from './FolderPicker';
import { AlertTriangle, FileText } from './icons';
import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import { documents, type ImportOptions, type ImportSummary, type ImportPreview, type PreviewOutput, type DocumentSource } from '../services/documents';
import { useEventDrivenPolling } from '../utils/useEventDrivenPolling';
import { knowledge } from '../services/knowledge';
import {
  GlisseTheme,
  PrismButton,
  PrismInput,
  PrismModal,
  PrismSelect,
  useGlisseTheme,
} from './glisse';
import './runtime.css';

const Context = createContext({ imports: [] as ImportSummary[], review: (_id: string) => {}, source: (_blockId: string) => {}, note: (_path: string) => {} });
export const useDocumentImports = () => useContext(Context);

/** Persists independently of the ingestion panel and collapsed navigation. */
export function DocumentImports({ children, onPublished, onRequestHandled, request, vaultPath, folders=[] }: { children: ReactNode; folders?:string[]; vaultPath?: string; onPublished: () => void; onRequestHandled?: () => void; request?: {id:string;ts:number}|null }) {
  const [imports, setImports] = useState<ImportSummary[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [block, setBlock] = useState<string | null>(null);
  useEffect(() => { if (request) setSelected(request.id); }, [request]);
  const aliveRef = useRef(true);
  useEffect(() => () => { aliveRef.current = false; }, []);
  const refreshImports = useCallback(async () => {
    try {
      const rows = await documents.list();
      if (aliveRef.current) setImports(rows);
    } catch {
      /* Runtime activity reports connection failures. */
    }
  }, []);
  // Event-driven refresh with a 2.5 s fallback only while pending imports
  // exist (15 s when idle); zero polling while the window is hidden.
  useEventDrivenPolling({ active: imports.length > 0, refresh: refreshImports });
  const finish = () => { setSelected(null); onRequestHandled?.(); };
  const notifyImported = (operation: { operationId: string; count: number }) => {
    toast.success(`Imported ${operation.count} ${operation.count === 1 ? 'note' : 'notes'}.`, {
      key: 'document-import',
      action: {
        label: 'Undo',
        onClick: async () => {
          try {
            await knowledge.agentUndoOperation(operation.operationId);
            toast.dismissKey('document-import-error');
            onPublished();
          } catch (error) {
            toast.error(String(error), { key: 'document-import-error', title: 'Undo failed' });
            throw error;
          }
        },
      },
    });
  };
  return <GlisseTheme><Context.Provider value={{ imports, review: setSelected, source: setBlock, note: setNote }}>
    {children}
    {selected && <ImportReview folders={folders} vaultPath={vaultPath} key={selected} id={selected} state={imports.find(i => i.id === selected)?.state ?? 'review'} close={finish} published={() => { setImports(rows => rows.filter(i => i.id !== selected)); onPublished(); }} onImported={notifyImported} />}
    {note && <NoteSources key={note} path={note} close={() => setNote(null)} choose={id => { setNote(null); setBlock(id); }} />}
    {block && <SourceDetails key={block} blockId={block} close={() => setBlock(null)} review={id => { setBlock(null); setSelected(id); }} />}
  </Context.Provider></GlisseTheme>;
}

function useModal(close: () => void, options: { initialFocus?: 'first' | 'dialog' } = {}) {
  const ref = useRef<HTMLDialogElement>(null);
  const closeRef = useRef(close);
  closeRef.current = close;
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    ref.current?.showModal();
    if (options.initialFocus === 'dialog') ref.current?.focus();
    else (ref.current?.querySelector<HTMLElement>('[data-autofocus]')
      ?? ref.current?.querySelector<HTMLButtonElement>('button'))?.focus();
    return () => { if (ref.current?.open) ref.current.close(); previous?.focus(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return { ref, onCancel: (e: React.SyntheticEvent) => { e.preventDefault(); closeRef.current(); }, onKeyDown: (e: React.KeyboardEvent<HTMLDialogElement>) => {
    if (e.key !== 'Tab') return;
    const controls = Array.from(e.currentTarget.querySelectorAll<HTMLElement>('button:not(:disabled),input:not(:disabled),select:not(:disabled),summary,a[href]')).filter(el => el.getClientRects().length);
    const first = controls[0], last = controls[controls.length - 1];
    if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last?.focus(); }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first?.focus(); }
  } };
}

function OutputPreview({ output, id, index }: { output: PreviewOutput; id: string; index: number }) {
  const [part, setPart] = useState(0), [text, setText] = useState(output.markdown), [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const load = async (next: number) => { setBusy(true); try { const page = await documents.preview(id, index, 1, next); setText(page.outputs[0]?.markdown ?? ''); setPart(next); setError(''); } catch (e) { setError(String(e)); } finally { setBusy(false); } };
  return <details className="document-output" open={index === 0}>
    <summary>{output.name}{output.conflict ? ' — conflict' : ''}</summary>
    <p>{output.path}</p>
    {output.conflict && <p className="runtime-error" role="alert">{output.conflict}</p>}
    <pre tabIndex={0} aria-label={`Markdown preview: ${output.name}`}>{text || '(Empty note)'}</pre>
    {output.totalChars > 8000 && <nav aria-label={`Preview pages: ${output.name}`} className="runtime-actions"><button className="runtime-button" disabled={busy || part === 0} onClick={() => void load(Math.max(0, part - 8000))}>Previous text</button><span>{part + 1}–{Math.min(part + 8000, output.totalChars)} of {output.totalChars} characters</span><button className="runtime-button" disabled={busy || part + 8000 >= output.totalChars} onClick={() => void load(part + 8000)}>Next text</button></nav>}
    {error && <p role="alert" className="runtime-error">{error}</p>}
  </details>;
}

type ImportPhase = 'idle' | 'importing' | 'imported' | 'error';
const needsFreshPreview = (message: string) => /CONFLICT|RECOVERY_REQUIRED/i.test(message);
/** Matches warnings emitted when ocr_and_vision falls back to on-screen OCR. */
export const isVisionDegradationWarning = (warning: string) => /vision|visual|degrad|qwen|ocr_and_vision/i.test(warning);

export function ImportReview({folders=[], id, state, close, published, onImported, vaultPath }: { folders?:string[]; id: string; vaultPath?: string; state: string; close: () => void; published: () => void; onImported: (op: { operationId: string; count: number }) => void }) {
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [options, setOptions] = useState<ImportOptions | null>(null);
  const [error, setError] = useState('');
  const [phase, setPhase] = useState<ImportPhase>('idle');
  const [working, setWorking] = useState(false);
  const [dirty, setDirty] = useState(false), [stale, setStale] = useState(false);
  const gloss = useGlisseTheme().active;
  const previousFocus = useRef<HTMLElement | null>(
    typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null,
  );
  const importing = phase === 'importing';
  const imported = phase === 'imported';
  const busy = importing || working;
  const descriptionId = 'document-review-description';
  const bodyRef = useRef<HTMLDivElement>(null);
  const actionsRef = useRef<HTMLDivElement>(null);
  const modal = useModal(() => { if (!busy) close(); }, { initialFocus: 'dialog' });
  useEffect(() => { let alive = true; void documents.preview(id).then(p => { if (alive) { setPreview(p); setOptions(p.options); } }).catch(e => { if (alive) setError(String(e)); }); return () => { alive = false; }; }, [id]);
  useEffect(() => {
    if (!gloss) return undefined;
    bodyRef.current?.focus();
    return () => {
      if (previousFocus.current?.isConnected) previousFocus.current.focus();
    };
  }, [gloss]);
  const change = (values: Partial<ImportOptions>) => { setOptions(o => o && ({ ...o, ...values })); setDirty(true); };
  const refresh = async () => { if (!options) return; setWorking(true); setError(''); try { await documents.update(id, options); const p = await documents.preview(id); setPreview(p); setOptions(p.options); setDirty(false); setStale(false); if (phase === 'error') setPhase('idle'); } catch (e) { setError(String(e)); } finally { setWorking(false); } };
  const commit = async () => {
    if (!preview || importing) return;
    const count = preview.total;
    setPhase('importing'); setError('');
    try {
      const result = await documents.commit(id, preview.token);
      if (!result.paths?.length) throw new Error('Import completed without publishing any notes.');
      if (vaultPath) window.dispatchEvent(new CustomEvent('study-import-published', {detail:{paths:result.paths,vault:vaultPath}}));
      published();
      setPhase('imported');
      onImported({ operationId: result.operationId, count: result.paths.length });
      close();
    } catch (e) {
      const message = String(e);
      setError(message);
      if (needsFreshPreview(message)) setStale(true);
      setPhase('error');
    }
  };
  const cancel = () => {
    if (busy) return;
    void knowledge.cancel(id).catch(() => {});
    close();
  };
  const page = async (offset: number) => { setWorking(true); try { setPreview(await documents.preview(id, offset)); setError(''); } catch (e) { setError(String(e)); } finally { setWorking(false); } };
  const controlsDisabled = busy || state !== 'review' || imported;
  const conflicts = preview ? (preview.conflicts ?? 0) + preview.outputs.filter(output => output.conflict).length : 0;
  const visionWarnings = preview ? preview.warnings.filter(isVisionDegradationWarning) : [];
  const otherWarnings = preview ? preview.warnings.filter(warning => !isVisionDegradationWarning(warning)) : [];
  const decision = (() => {
    if (!preview || !options) return 'Loading preview…';
    if (conflicts > 0) return `${conflicts} conflict${conflicts === 1 ? '' : 's'} to resolve`;
    if (dirty || stale || preview.needsRefresh) return 'Refresh preview to continue';
    if (preview.total === 0) return 'Nothing to import';
    if (importing) return 'Importing…';
    return `Ready · ${preview.total} ${preview.total === 1 ? 'note' : 'notes'}`;
  })();
  const canCommit = !!preview && !busy && state === 'review' && !dirty && !stale && !preview.needsRefresh && conflicts === 0 && preview.total > 0;
  const metaLine = preview && options
    ? `${preview.total} ${preview.total === 1 ? 'note' : 'notes'} · ${options.folder || 'Vault root'}`
    : 'Loading preview…';

  // Enter (outside inputs/secondary buttons) or Ctrl/Cmd+Enter anywhere in the
  // review commits immediately when the preview is ready and conflict-free.
  const commitRef = useRef<() => Promise<void>>(async () => {});
  const canCommitRef = useRef(false);
  commitRef.current = commit;
  canCommitRef.current = canCommit;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Enter') return;
      if (event.defaultPrevented || !canCommitRef.current) return;
      const target = event.target as HTMLElement | null;
      const surface = bodyRef.current?.closest('dialog, [role="dialog"][aria-modal="true"]') ?? null;
      const mine =
        target === surface ||
        target === bodyRef.current ||
        !!bodyRef.current?.contains(target) ||
        !!actionsRef.current?.contains(target);
      if (!mine) return;
      const mod = event.ctrlKey || event.metaKey;
      const editable = target?.closest?.('input, textarea, select, [contenteditable="true"], [contenteditable=""]');
      const secondary = target?.closest?.('button, a, summary');
      if (mod) {
        event.preventDefault();
        void commitRef.current();
        return;
      }
      if (editable || secondary) return;
      event.preventDefault();
      void commitRef.current();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const actions = <div ref={actionsRef} className="runtime-actions document-dialog-actions document-import-review-footer">
    <span className="document-dialog-decision">{decision}</span>
    {gloss
      ? <PrismButton id="document-review-cancel" disabled={busy} onClick={cancel}>Cancel</PrismButton>
      : <button id="document-review-cancel" className="runtime-button" disabled={busy} onClick={cancel}>Cancel</button>}
    {gloss
      ? <PrismButton variant="filled" disabled={!canCommit} onClick={() => void commit()}>Confirm import <kbd aria-hidden="true" className="import-keycap">↵</kbd></PrismButton>
      : <button className="runtime-button runtime-primary" disabled={!canCommit} onClick={() => void commit()}>Confirm import <kbd aria-hidden="true" className="import-keycap">↵</kbd></button>}
  </div>;
  const body = <div ref={bodyRef} tabIndex={-1} data-review-surface className="document-import-review-body">
    <p id={descriptionId} className="sr-only">Review extracted notes before importing them into the vault.</p>
    <p className="import-review-meta">{metaLine}</p>
    {importing && <p role="status" aria-live="polite" className="runtime-local">Importing {preview?.total ?? 0} {preview?.total === 1 ? 'note' : 'notes'} into the vault…</p>}
    {imported && <p role="status" aria-live="polite" className="runtime-local">Imported {preview?.total ?? 0} {preview?.total === 1 ? 'note' : 'notes'}.</p>}
    {error && <p className="runtime-error" role="alert">{error}</p>}
    {state === 'recovery_required' && <div className="runtime-local"><p>Publication was interrupted. Recovery versions are retained. Rollback checks every file first and stops if its state is ambiguous or changed.</p><button className="runtime-button" disabled={busy} onClick={async () => { setWorking(true); try { await documents.recover(id); published(); close(); } catch(e) { setError(String(e)); } finally { setWorking(false); } }}>Roll back interrupted import</button></div>}
    {!preview && !error && <p role="status">Loading preview…</p>}
    {preview && options && !imported && <>
      <details className="document-advanced">
        <summary>Advanced import settings</summary>
        <div className="document-options" role="group" aria-label="Output settings" aria-disabled={controlsDisabled || undefined}>
          <label className="document-field">Note name
            {gloss
              ? <PrismInput aria-label="Note name" value={options.name} onValueChange={name => change({ name })} disabled={controlsDisabled}/>
              : <input value={options.name} onChange={e => change({ name: e.target.value })} disabled={controlsDisabled}/>}
          </label>
          <FolderPicker folders={folders} value={options.folder} onChange={folder=>change({folder,requireExistingFolder:folders.includes(folder)})} allowCreate={!options.requireExistingFolder}/>
          <label className="document-field">Split document
            {gloss
              ? <PrismSelect
                  aria-label="Split document"
                  value={options.splitLevel == null ? '' : String(options.splitLevel)}
                  disabled={controlsDisabled}
                  items={[
                    { value: '', label: 'One note per source' },
                    ...[2, 1, 3, 4, 5, 6].map(level => ({ value: String(level), label: `Heading ${level} (H${level})` })),
                  ]}
                  onValueChange={value => change({ splitLevel: value ? Number(value) : null })}
                />
              : <select value={options.splitLevel ?? ''} disabled={controlsDisabled} onChange={e => change({ splitLevel: e.target.value ? Number(e.target.value) : null })}><option value="">One note per source</option>{[2, 1, 3, 4, 5, 6].map(level => <option value={level} key={level}>Heading {level} (H{level})</option>)}</select>}
          </label>
          <label className="document-checkbox"><input type="checkbox" checked={options.keepSource} onChange={e => change({ keepSource: e.target.checked })} />Keep source in vault (immutable local copy)</label>
          <label className="document-checkbox"><input type="checkbox" checked={options.separateCopy} onChange={e => change({ separateCopy: e.target.checked })} />Import a separate copy with new filenames</label>
          <div className="document-options-actions">
            {gloss
              ? <PrismButton disabled={busy} onClick={() => void refresh()}>Refresh preview</PrismButton>
              : <button className="runtime-button" disabled={busy} onClick={() => void refresh()}>Refresh preview</button>}
          </div>
        </div>
      </details>
      {(dirty || stale || preview.needsRefresh) && <p role="status" className="runtime-error">Refresh the preview before confirming.</p>}
      {visionWarnings.length > 0 && <div className="vision-degradation-warning" role="status"><AlertTriangle className="w-4 h-4" aria-hidden="true"/><div><strong>Vision analysis degraded to on-screen OCR</strong><ul>{visionWarnings.map((warning, i) => <li key={i}>{warning}</li>)}</ul></div></div>}
      {otherWarnings.length > 0 && <details><summary>Extraction warnings ({otherWarnings.length})</summary><ul>{otherWarnings.map((w, i) => <li key={i}>{w}</li>)}</ul></details>}
      {preview.retained.length > 0 && <details><summary>Previously generated notes retained ({preview.retainedTotal ?? preview.retained.length})</summary><ul>{preview.retained.map(path => <li key={path}>{path}</li>)}</ul></details>}
      <h3>Output outline · {preview.total} {preview.total === 1 ? 'note' : 'notes'}</h3>
      {preview.conflicts > 0 && <p className="runtime-error">{preview.conflicts} outputs have conflicts. Choose new destinations before confirming.</p>}
      {preview.outputs.map((output, index) => <div key={`${preview.token}:${output.path}`} className="document-output-row"><OutputPreview output={output} id={id} index={preview.offset + index} />{output.key !== 'root' && <button className="runtime-button" disabled={busy || options.excludedOutputs.includes(output.key)} onClick={() => change({ excludedOutputs: [...options.excludedOutputs, output.key] })}>Exclude {output.name}</button>}</div>)}
      {preview.skipped?.map(([key, name]) => <p key={key}>{name} — excluded <button className="runtime-button" disabled={busy} onClick={() => change({ excludedOutputs: options.excludedOutputs.filter(value => value !== key) })}>Include again</button></p>)}
      {Math.max(preview.total, preview.retainedTotal ?? 0, preview.skippedTotal ?? 0) > 100 && <nav className="runtime-actions" aria-label="Output pages"><button className="runtime-button" disabled={busy || preview.offset === 0} onClick={() => void page(Math.max(0, preview.offset - 100))}>Previous outputs</button><span>{preview.offset + 1}–{Math.min(preview.offset + 100, Math.max(preview.total, preview.retainedTotal ?? 0, preview.skippedTotal ?? 0))} of {Math.max(preview.total, preview.retainedTotal ?? 0, preview.skippedTotal ?? 0)}</span><button className="runtime-button" disabled={busy || preview.offset + 100 >= Math.max(preview.total, preview.retainedTotal ?? 0, preview.skippedTotal ?? 0)} onClick={() => void page(preview.offset + 100)}>Next outputs</button></nav>}
    </>}
  </div>;
  if (gloss) {
    return <PrismModal
      open
      onOpenChange={open => { if (!open) { if (!busy) close(); } }}
      dismissible={!busy}
      aria-label="Review document import"
      title={<><FileText size={16} aria-hidden="true" /> <span>Review document import</span></>}
      className="document-import-review"
      footer={actions}
    >
      {body}
    </PrismModal>;
  }
  return <dialog {...modal} tabIndex={-1} className="runtime-dialog runtime-surface document-dialog document-import-review" aria-labelledby="document-review-title" aria-describedby={descriptionId} aria-busy={importing || undefined}>
    <header className="runtime-heading"><h2 id="document-review-title"><FileText size={16} aria-hidden="true" /> <span>Review document import</span></h2></header>
    {body}
    {actions}
  </dialog>;
}

function SourceDetails({ blockId, close, review }: { blockId: string; close: () => void; review: (id:string) => void }) {
  const [source, setSource] = useState<DocumentSource | null>(null), [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const modal = useModal(close);
  useEffect(() => { let alive = true; void documents.source(blockId).then(s => { if (alive) setSource(s); }).catch(e => { if (alive) setError(String(e)); }); return () => { alive = false; }; }, [blockId]);
  return <dialog {...modal} className="runtime-dialog runtime-surface document-dialog" aria-labelledby="document-source-title"><header className="runtime-heading"><h2 id="document-source-title">Document source</h2><button className="runtime-button" onClick={close}>Close</button></header>
    {error && <p role="alert" className="runtime-error">{error}</p>}
    {source && <><dl className="runtime-details document-source-details"><dt>Title</dt><dd>{source.title}</dd><dt>Original</dt><dd>{source.source}</dd><dt>Extractor</dt><dd>{source.extractor} · {source.extractorVersion}</dd><dt>Revision</dt><dd>{source.revision}</dd><dt>Location</dt><dd>{source.location ? Object.entries(source.location).filter(([, v]) => v != null).map(([k, v]) => `${k}: ${Array.isArray(v) ? v.join('–') : v}`).join(' · ') : 'Not supplied by the extractor'}</dd></dl>
      {source.modified && <p>This note block has changed since import. The excerpt below is the stored source version.</p>}
      <pre tabIndex={0}>{source.excerpt}</pre><p>{source.retained ? 'Retained original' : 'Original reference'} · {source.sourceStatus.replaceAll('_', ' ')}</p>
      <div className="runtime-actions document-dialog-actions">
        {source.sourceStatus === 'web_snapshot' && <button className="runtime-button" disabled={busy} onClick={async () => { setBusy(true); try { const p = await documents.prepare('url', source.source, 'yt-dlp', source.revision); review(p.id); } catch(e) { setError(String(e)); } finally { setBusy(false); } }}>Reuse saved revision</button>}
        {/\.pdf$/i.test(source.source) && <button className="runtime-button runtime-primary" disabled={source.sourceStatus !== 'available'} onClick={() => { close(); openPdf({ blockId, page: source.location?.page }); }}>Open in Prism</button>}
        <button className="runtime-button" disabled={source.sourceStatus !== 'available'} onClick={() => void documents.openSource(blockId).catch(e => setError(String(e)))}>Open original</button>
        <button className="runtime-button" disabled={busy || (!source.source.startsWith('http') && source.sourceStatus !== 'available')} onClick={async () => { setBusy(true); try { const p = await documents.prepare(source.sourceStatus === 'web_snapshot' ? 'url' : 'file', source.source); review(p.id); } catch(e) { setError(String(e)); } finally { setBusy(false); } }}>{source.sourceStatus === 'web_snapshot' ? 'Refresh source (privacy approval applies)' : 'Prepare reimport'}</button>
      </div>
    </>}
  </dialog>;
}

export function DocumentSourcesButton({path}:{path:string}) { const {note}=useDocumentImports(); return <button className="editor-btn" title="Original document sources" onClick={() => note(path)}>Sources</button>; }
function NoteSources({path, close, choose}:{path:string;close:()=>void;choose:(id:string)=>void}) {
 const [page,setPage]=useState<Awaited<ReturnType<typeof documents.noteSources>>|null>(null),[error,setError]=useState('');
 const modal=useModal(close);
 useEffect(()=>{let alive=true;void documents.noteSources(path).then(p=>{if(alive)setPage(p);}).catch(e=>{if(alive)setError(String(e));});return()=>{alive=false;};},[path]);
 const load=async(offset:number)=>{try{setPage(await documents.noteSources(path,offset));setError('');}catch(e){setError(String(e));}};
 return <dialog {...modal} className="runtime-dialog runtime-surface document-dialog" aria-labelledby="note-sources-title"><header className="runtime-heading"><h2 id="note-sources-title">Original document sources</h2><button className="runtime-button" onClick={close}>Close</button></header>
 {error&&<p className="runtime-error" role="alert">{error}</p>}
 {page?.total===0&&<p>No original document provenance is recorded for this note. Existing notes are unchanged.</p>}
 {page?.entries.map(entry=><article className="runtime-job" key={entry.blockId}><p>Note line {entry.line} · {entry.excerpt}</p><button className="runtime-button" onClick={()=>choose(entry.blockId)}>Source details</button></article>)}
 {page&&page.total>100&&<nav className="runtime-actions"><button className="runtime-button" disabled={page.offset===0} onClick={()=>void load(Math.max(0,page.offset-100))}>Previous</button><button className="runtime-button" disabled={page.offset+100>=page.total} onClick={()=>void load(page.offset+100)}>Next</button></nav>}
 </dialog>;
}
