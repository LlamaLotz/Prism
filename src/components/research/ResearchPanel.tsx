import { useEffect, useRef, useState } from 'react';
import type { Collection } from '../../services/study';
import { claimInlineApproval, knowledge, releaseInlineApproval, type CloudApproval } from '../../services/knowledge';
import { researchRuntime, type ResearchPreview } from '../../services/researchRuntime';
import { appController } from '../../services/appController';
import type { ResearchCandidate, ResearchDepth } from '../../types';
import { CandidateCard } from './CandidateCard';
import { PrismButton, PrismGlass, PrismInput, PrismProgress, PrismSwitch } from '../glisse';
import './research.css';

export interface ResearchPanelProps {
  vaultPath: string;
  /** Fixed destination (Notebook collection). */
  collectionId?: string | null;
  /** When provided, the panel lets the user choose the destination notebook. */
  collections?: Collection[];
  initialQuery?: string;
  initialDepth?: ResearchDepth;
  includeWebDefault?: boolean;
  useSourcesDefault?: boolean;
  /** Sidebar runs start as soon as the panel opens. */
  autoStart?: boolean;
  onClose?: () => void;
  onAdded?: (collection: Collection) => void | Promise<void>;
  /** Called after researched sources are written into the vault as notes. */
  onVaultChanged?: () => void;
}

const PHASE_LABELS: Record<string, string> = {
  planning: 'Planning sources',
  searching: 'Searching',
  reading: 'Reading pages',
  'reading pages': 'Reading pages',
  dedupe: 'Checking duplicates',
  deduping: 'Checking duplicates',
  'checking duplicates': 'Checking duplicates',
  duplicates: 'Checking duplicates',
  ranking: 'Ranking results',
  scoring: 'Ranking results',
  done: 'Done',
  complete: 'Done',
  completed: 'Done',
};

export function phaseLabel(phase: string): string {
  const key = String(phase ?? '').trim().toLowerCase();
  return PHASE_LABELS[key] ?? (key ? key.replace(/[_-]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase()) : '');
}

function percent(progress: number): number {
  const value = Number.isFinite(progress) ? progress : 0;
  return Math.max(0, Math.min(100, Math.round(value <= 1 ? value * 100 : value)));
}

function errorDetail(error: unknown): string {
  const raw = String((error as { message?: string })?.message ?? error ?? '');
  return raw.replace(/^[A-Z_]+:\s*/, '').slice(0, 240);
}

/** Local wall-clock stamp used as the vault folder segment (`YYYY-MM-DD HH-mm-ss`). */
export function localTimestamp(date: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}-${pad(date.getMinutes())}-${pad(date.getSeconds())}`;
}

export function ResearchPanel({
  vaultPath,
  collectionId,
  collections,
  initialQuery = '',
  initialDepth = 'discover',
  includeWebDefault = true,
  useSourcesDefault = false,
  autoStart = false,
  onClose,
  onAdded,
  onVaultChanged,
}: ResearchPanelProps) {
  const [topic, setTopic] = useState(initialQuery);
  const [includeWeb, setIncludeWeb] = useState(includeWebDefault);
  const [useSources, setUseSources] = useState(useSourcesDefault);
  const [depth, setDepth] = useState<ResearchDepth>(initialDepth);
  const [running, setRunning] = useState(false);
  const [phase, setPhase] = useState<{ phase: string; progress: number } | null>(null);
  const [candidates, setCandidates] = useState<ResearchCandidate[]>([]);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [destination, setDestination] = useState(collectionId ?? '');
  const [savingNotebook, setSavingNotebook] = useState(false);
  const [savingNotes, setSavingNotes] = useState(false);
  const [notebookSaved, setNotebookSaved] = useState<Record<string, Set<string>>>({});
  const [notesSaved, setNotesSaved] = useState<Set<string>>(() => new Set());
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');
  const [preview, setPreview] = useState<ResearchPreview | null>(null);
  const [approvals, setApprovals] = useState<CloudApproval[]>([]);
  const [urlInput, setUrlInput] = useState('');
  const [addingUrl, setAddingUrl] = useState(false);
  const previewDialog = useRef<HTMLDialogElement>(null);
  const previewClose = useRef<HTMLSpanElement>(null);
  const stopRef = useRef<(() => void) | null>(null);
  const jobIdRef = useRef<string | null>(null);
  const runToken = useRef(0);
  const alive = useRef(true);
  const started = useRef(false);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      stopRef.current?.();
      stopRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (collectionId) { setDestination(collectionId); return; }
    if (collections?.length) {
      setDestination((current) => collections.some((c) => c.id === current) ? current : collections[0].id);
    }
  }, [collectionId, collections]);

  // The Research panel owns its inline approval card: claim those approval ids
  // so RuntimeActivity does not open a duplicate global modal.
  const approvalKey = approvals.map((entry) => entry.id).join('|');
  useEffect(() => {
    const ids = approvalKey ? approvalKey.split('|') : [];
    ids.forEach((id) => claimInlineApproval(id));
    return () => { ids.forEach((id) => releaseInlineApproval(id)); };
  }, [approvalKey]);

  // Expose open/close to the app controller while mounted.
  useEffect(() => {
    return appController.registerPanel('research', {
      open: () => { /* Research is already open when this panel is mounted. */ },
      close: () => onClose?.(),
      isOpen: () => true,
    });
  }, [onClose]);

  const mergeCandidates = (rows: ResearchCandidate[]) => {
    if (!rows?.length) return;
    setCandidates((current) => {
      const merged = new Map(current.map((candidate) => [candidate.key, candidate]));
      rows.forEach((candidate) => merged.set(candidate.key, candidate));
      return [...merged.values()];
    });
  };

  async function start() {
    const query = topic.trim();
    if (!query || running) return;
    if (!vaultPath) { setError('Open a vault before starting research.'); return; }
    if (!includeWeb && !useSources) { setError('Enable web scanning or Use my sources to start research.'); return; }
    const targetCollection = collectionId || destination || undefined;
    if (useSources && !targetCollection) { setError('Choose a notebook to use your selected sources.'); return; }
    stopRef.current?.();
    stopRef.current = null;
    const token = ++runToken.current;
    setRunning(true);
    setError('');
    setNotice('');
    setPhase(null);
    setCandidates([]);
    setSelected(new Set());
    setNotebookSaved({});
    setNotesSaved(new Set());
    setPreview(null);
    try {
      const result = await researchRuntime.start({
        vaultPath,
        ...(targetCollection ? { collectionId: targetCollection } : {}),
        query,
        depth,
        includeWeb,
        useSources,
        requestId: crypto.randomUUID(),
      });
      if (!alive.current || token !== runToken.current) return;
      jobIdRef.current = result.jobId;
      stopRef.current = researchRuntime.subscribe(result.jobId, {
        onPhase: (payload) => {
          if (!alive.current || token !== runToken.current) return;
          jobIdRef.current = payload.jobId;
          setPhase({ phase: payload.phase, progress: payload.progress });
          const terminal = ['done', 'complete', 'completed', 'failed', 'cancelled'];
          if (!terminal.includes(payload.phase)) return;
          setRunning(false);
          if (payload.phase === 'failed') {
            // Phase events do not carry the error; the persisted session does.
            void researchRuntime.get(payload.sessionId).then((session) => {
              if (!alive.current || token !== runToken.current) return;
              setError(errorDetail(session.error) || 'Research failed.');
            }).catch(() => { if (alive.current && token === runToken.current) setError('Research failed.'); });
          }
        },
        onCandidates: (payload) => {
          if (!alive.current || token !== runToken.current) return;
          jobIdRef.current = payload.jobId;
          mergeCandidates(payload.candidates ?? []);
        },
      });
      // Recover anything emitted between the start call and registration.
      try {
        const session = await researchRuntime.get(result.sessionId);
        if (!alive.current || token !== runToken.current) return;
        mergeCandidates(session.candidates ?? []);
        if (session.phase) setPhase({ phase: session.phase, progress: session.progress });
        if (session.status === 'done' || session.status === 'failed' || session.status === 'cancelled') {
          setRunning(false);
          if (session.status === 'failed' && session.error) setError(errorDetail(session.error) || 'Research failed.');
        }
      } catch { /* Live phase/candidate events still drive the panel. */ }
    } catch (e) {
      if (!alive.current || token !== runToken.current) return;
      setRunning(false);
      const message = String((e as { message?: string })?.message ?? e ?? '');
      const detail = errorDetail(e);
      setError(detail ? `Research could not start. ${detail}` : 'Research could not start.');
      void message;
    }
  }

  async function cancel() {
    const jobId = jobIdRef.current;
    runToken.current++;
    stopRef.current?.();
    stopRef.current = null;
    jobIdRef.current = null;
    setRunning(false);
    setPhase(null);
    setCandidates([]);
    setSelected(new Set());
    setNotebookSaved({});
    setNotesSaved(new Set());
    setError('');
    setNotice('');
    if (jobId) {
      try { await researchRuntime.cancel(jobId); }
      catch (e) { if (alive.current) setError(`Could not cancel research. ${errorDetail(e)}`.trim()); }
    }
  }

  function selectCandidate(key: string, checked: boolean) {
    setSelected((current) => {
      const next = new Set(current);
      if (checked) next.add(key); else next.delete(key);
      return next;
    });
  }

  function selectableKeys(): string[] {
    return [...selected].filter((key) => {
      const candidate = candidates.find((row) => row.key === key);
      return candidate && !candidate.duplicateOf;
    });
  }

  async function saveToNotebook() {
    const target = destination;
    const keys = selectableKeys().filter((key) => !notebookSaved[target]?.has(key));
    if (!keys.length || !target) return;
    setSavingNotebook(true);
    setError('');
    setNotice('');
    try {
      const collection = await researchRuntime.addSources(vaultPath, target, keys);
      if (!alive.current) return;
      setNotebookSaved((current) => ({ ...current, [target]: new Set([...(current[target] ?? []), ...keys]) }));
      setNotice(`Added ${keys.length} source${keys.length === 1 ? '' : 's'} to “${collection.title}”.`);
      await onAdded?.(collection);
    } catch (e) {
      if (alive.current) setError(`Could not save sources. ${errorDetail(e)}`.trim());
    } finally {
      if (alive.current) setSavingNotebook(false);
    }
  }

  async function saveAsNotes() {
    const keys = selectableKeys().filter((key) => !notesSaved.has(key));
    if (!keys.length) return;
    setSavingNotes(true);
    setError('');
    setNotice('');
    try {
      const result = await researchRuntime.createNotes(vaultPath, keys, localTimestamp());
      if (!alive.current) return;
      setNotesSaved((current) => new Set([...current, ...keys]));
      const count = result.paths.length;
      setNotice(`Saved ${count} note${count === 1 ? '' : 's'} to ${result.folder}.`);
      onVaultChanged?.();
    } catch (e) {
      if (alive.current) setError(`Could not save notes. ${errorDetail(e)}`.trim());
    } finally {
      if (alive.current) setSavingNotes(false);
    }
  }

  async function addUrl() {
    const url = urlInput.trim();
    const target = collectionId || destination;
    if (!url) { setError('Enter a URL to add.'); return; }
    if (!/^https?:\/\//i.test(url)) { setError('Enter a valid http(s) URL.'); return; }
    if (!target) { setError('Choose a notebook before adding a URL.'); return; }
    setAddingUrl(true);
    setError('');
    setNotice('');
    try {
      const collection = await researchRuntime.addUrl(vaultPath, target, url);
      if (!alive.current) return;
      setUrlInput('');
      setNotice(`Added ${url} to “${collection.title}”.`);
      await onAdded?.(collection);
      onVaultChanged?.();
    } catch (e) {
      if (alive.current) setError(`Could not add URL. ${errorDetail(e)}`.trim());
    } finally {
      if (alive.current) setAddingUrl(false);
    }
  }

  async function openPreview(key: string) {
    setError('');
    try {
      const result = await researchRuntime.preview(key);
      if (alive.current) setPreview(result);
    } catch (e) {
      if (alive.current) setError(`Preview is unavailable. ${errorDetail(e)}`.trim());
    }
  }

  useEffect(() => {
    const dialog = previewDialog.current;
    if (!preview) {
      if (dialog?.open) dialog.close();
      return;
    }
    const previous = document.activeElement as HTMLElement | null;
    if (dialog && !dialog.open) dialog.showModal();
    const timer = window.setTimeout(() => previewClose.current?.querySelector<HTMLButtonElement>('button')?.focus(), 20);
    return () => {
      window.clearTimeout(timer);
      if (dialog?.isConnected && dialog.open) dialog.close();
      if (previous && previous !== document.body && previous.isConnected) previous.focus();
    };
  }, [preview]);

  useEffect(() => {
    if (!autoStart || started.current) return;
    started.current = true;
    if (topic.trim()) void start();
    // The panel is mounted per run; only the first mount should dispatch.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // External requests wait on privacy consent. Surfacing the pending approval
  // here keeps a run from looking stalled at its first phase.
  useEffect(() => {
    if (!running) { setApprovals([]); return; }
    let alivePoll = true;
    const poll = async () => {
      try {
        const rows = await knowledge.approvals();
        if (alivePoll) setApprovals(Array.isArray(rows) ? rows : []);
      } catch { /* Approval state is best-effort. */ }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 1500);
    return () => { alivePoll = false; window.clearInterval(timer); };
  }, [running]);

  async function resolveApproval(id: string, approved: boolean) {
    try {
      await knowledge.approve(id, approved);
      releaseInlineApproval(id);
      setApprovals((current) => current.filter((row) => row.id !== id));
    } catch (e) {
      setError(`Approval failed. ${errorDetail(e)}`.trim());
    }
  }

  const progress = phase ? percent(phase.progress) : 0;
  const selectable = selectableKeys();
  const notebookKeys = selectable.filter((key) => !notebookSaved[destination]?.has(key));
  const noteKeys = selectable.filter((key) => !notesSaved.has(key));
  const canSaveToNotebook = notebookKeys.length > 0 && !!destination && !savingNotebook;
  const canSaveAsNotes = noteKeys.length > 0 && !savingNotes;
  const doneEmpty = !running && !error && phase?.phase === 'done' && candidates.length === 0;
  const doneEmptyNow = doneEmpty;
  return <section className="research-panel" aria-label="Research">
    <header className="research-panel__head">
      <h3>Research {depth === 'deep' ? '· Deep' : ''}</h3>
      {onClose && <PrismButton type="button" className="research-panel__close" onClick={onClose} aria-label="Close research">Close</PrismButton>}
    </header>

    <div className="research-panel__depth" role="radiogroup" aria-label="Research depth">
      <button
        type="button"
        role="radio"
        aria-checked={depth === 'discover'}
        className={`research-depth-option${depth === 'discover' ? ' is-active' : ''}`}
        disabled={running}
        onClick={() => setDepth('discover')}
      >Discover</button>
      <button
        type="button"
        role="radio"
        aria-checked={depth === 'deep'}
        className={`research-depth-option${depth === 'deep' ? ' is-active' : ''}`}
        disabled={running}
        onClick={() => setDepth('deep')}
      >Deep Research</button>
    </div>

    <label className="research-panel__field">Topic
      <PrismInput
        aria-label="Topic"
        value={topic}
        disabled={running}
        onValueChange={setTopic}
        placeholder="What should Prism look for?"
      />
    </label>

    <div className="research-panel__options">
      <label><PrismSwitch aria-label="Include web" checked={includeWeb} disabled={running} onCheckedChange={setIncludeWeb} /> Include web</label>
      <label><PrismSwitch aria-label="Use my sources" checked={useSources} disabled={running} onCheckedChange={setUseSources} /> Use my sources</label>
    </div>

    <div className="research-panel__actions">
      {running
        ? <PrismButton type="button" onClick={() => void cancel()}>Cancel</PrismButton>
        : <PrismButton type="button" onClick={() => void start()} disabled={!topic.trim() || !vaultPath}>Start research</PrismButton>}
    </div>

    <div className="research-panel__url">
      <label className="research-panel__field">Add a source URL
        <PrismInput
          aria-label="Source URL"
          value={urlInput}
          disabled={addingUrl || running}
          onValueChange={setUrlInput}
          placeholder="https://example.com/article"
        />
      </label>
      <PrismButton type="button" onClick={() => void addUrl()} disabled={addingUrl || !urlInput.trim() || !(collectionId || destination)}>
        {addingUrl ? 'Adding URL…' : 'Add URL'}
      </PrismButton>
    </div>

    {(phase || running) && <div className="research-progress" role="status">
      <span>{phase ? phaseLabel(phase.phase) : 'Starting research…'}</span>
      {phase && <PrismProgress value={progress} max={100} aria-label="Research progress" />}
      {phase && <span>{progress}%</span>}
    </div>}

    {approvals.length > 0 && <div className="research-approval" role="status">
      <PrismGlass className="research-approval__glass" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
        <p>Prism needs your approval to contact <strong>{approvals[0].destination}</strong>. Progress stays on hold until you decide.</p>
        <div className="research-approval__actions">
          <PrismButton type="button" onClick={() => void resolveApproval(approvals[0].id, true)}>Approve</PrismButton>
          <PrismButton type="button" onClick={() => void resolveApproval(approvals[0].id, false)}>Deny</PrismButton>
        </div>
      </PrismGlass>
    </div>}
    {doneEmptyNow && <p className="research-notice" role="status">No new sources were found for this topic. Try a broader question.</p>}
    {error && <p className="research-error" role="alert">{error}</p>}

    {candidates.length > 0 && <ul className="research-candidates" aria-label="Research candidates">
      {candidates.map((candidate) => <li key={candidate.key}>
        <CandidateCard
          candidate={candidate}
          selected={selected.has(candidate.key)}
          onSelect={selectCandidate}
          onPreview={(key) => void openPreview(key)}
        />
      </li>)}
    </ul>}

    {(candidates.length > 0 || notice) && <footer className="research-footer">
      {collections && collections.length > 0 && <label className="research-panel__field">Save to notebook
        <select value={destination} onChange={(event) => setDestination(event.target.value)} disabled={savingNotebook}>
          <option value="">Select notebook</option>
          {collections.map((collection) => <option key={collection.id} value={collection.id}>{collection.title}</option>)}
        </select>
      </label>}
      <div className="research-footer__actions">
        <PrismButton type="button" onClick={() => void saveToNotebook()} disabled={!canSaveToNotebook}>
          Save to notebook
        </PrismButton>
        <PrismButton type="button" onClick={() => void saveAsNotes()} disabled={!canSaveAsNotes}>
          Save as notes
        </PrismButton>
      </div>
      <p className="research-panel__hint">Sources can be saved to a notebook and/or as vault notes.</p>
    </footer>}
    {notice && <p className="research-success" role="status">{notice}</p>}
    {collections && !collections.length && <p className="research-panel__hint">Create a notebook to keep researched sources, or save them as vault notes.</p>}

    <dialog
      ref={previewDialog}
      className="research-preview-dialog"
      aria-labelledby="research-preview-title"
      onCancel={(event) => { event.preventDefault(); setPreview(null); }}
    >
      {preview && <>
        <header className="research-preview-dialog__head">
          <h3 id="research-preview-title">{preview.title}</h3>
          <span ref={previewClose}><PrismButton type="button" onClick={() => setPreview(null)} aria-label="Close preview">Close</PrismButton></span>
        </header>
        <pre>{preview.text}</pre>
      </>}
    </dialog>
  </section>;
}
