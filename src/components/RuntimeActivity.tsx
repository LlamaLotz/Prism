import { createContext, useCallback, useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { Activity, X } from './icons';
import { useEventDrivenPolling } from '../utils/useEventDrivenPolling';
import {
  getInlineApprovalVersion,
  isInlineApproval,
  knowledge,
  subscribeInlineApprovals,
  type CloudApproval,
  type KnowledgeJob,
} from '../services/knowledge';
import { appController } from '../services/appController';
import { vaultGate } from '../services/vaultGate';
import './runtime.css';
import { useDocumentImports } from './DocumentImports';
import { PrismButton } from './glisse';
import { toast } from '../services/toast';
import { appLogger } from '../services/appLogger';
import { listen } from '@tauri-apps/api/event';
import type { VaultRelocationProgress } from '../types';
import { baseNameOf } from '../utils/vaultTree';
import { recordRelocation } from '../services/relocationOutcome';

const ActivityContext = createContext({ count: 0, open: false, toggle: (_button: HTMLButtonElement) => {} });
export function JobsButton() {
  const { count, open, toggle } = useContext(ActivityContext);
  return <PrismButton size="sm" className="runtime-trigger" aria-label={`Jobs${count ? ` (${count})` : ''}`} title="Jobs" aria-expanded={open} aria-controls="runtime-jobs" onClick={e => toggle(e.currentTarget)} icon={<Activity size={16} aria-hidden="true" filled={open || count > 0} />}>
    {count > 0 && <span className="runtime-count">{count > 99 ? '99+' : count}</span>}
  </PrismButton>;
}
const taskLabel = (value: string) => ({ EMBED: 'Embeddings', INDEX: 'Indexing', CHAT: 'Chat', EXTRACT: 'Extraction', NOTEBOOK: 'Notebook' }[value.toUpperCase()] ?? value.replaceAll('_', ' ').toLowerCase());
const approvalKey = (approval: CloudApproval) => `${approval.destination}\u0000${approval.task}`;

/** What an approval means in everyday words. Each claim follows what the backend
    does for that task; where one code covers two things, the text says both. */
function describeApproval({ destination, task, scope }: CloudApproval): [happens: string, sent: string] {
  const size = scope.replace(/ of request content$/, '');
  switch (task) {
    case 'WEB_SEARCH':
      return ['Prism searches the web.', `The search words (${size}).`];
    case 'WEB_FETCH':
      // Saving sources is a plain download of each page: no request body, no cookies.
      return destination === 'The web pages of the sources you are saving'
        ? ['Prism opens the pages of the sources you are saving and keeps their text.', `Only the page addresses (${size}). None of your notes are sent.`]
        : ['Prism opens a web page and reads its text.', `The page address (${size}).`];
    case 'RESEARCH':
      return ['Prism reads a web page for research, or asks your AI model about it.', `The page address, or your question and the text found for it (${size}).`];
    case 'RESEARCH_RUN':
      return [
        'Prism searches the web, opens pages it finds and has your AI model read them. One answer covers the whole research run.',
        `Your research question (${size}). Your AI model also gets what is found${destination.includes('notebook sources') ? ' and the text of your selected notebook sources' : ''}.`,
      ];
    case 'EXTRACT':
      return ['Prism runs a separate program to read your source and turn it into a note.', 'That program can read the selected source and your vault. Prism cannot check each thing it sends over the internet.'];
    case 'NOTEBOOK':
      return ['Your notebook sends a request to an AI service.', `The whole request, which can include text from your notes and sources (${size}).`];
    case 'EMBED':
      return ['Prism has an AI service index text so you can search it by meaning.', `Text from your notes, or your search (${size}).`];
    case 'CHAT':
      return ['Prism asks an AI service for an answer.', `Your message, with any earlier conversation and note text it needs (${size}).`];
    default:
      return [`Prism sends a request for ${taskLabel(task).toLowerCase()} to an AI service.`, `The request, which may include text from your notes (${size}).`];
  }
}

/** The controller stays mounted even when navigation collapses. */
export function RuntimeActivity({ children }: { children?: ReactNode }) {
  const imports = useDocumentImports();
  const [approvals, setApprovals] = useState<CloudApproval[]>([]);
  const [jobs, setJobs] = useState<KnowledgeJob[]>([]);
  const [relocations, setRelocations] = useState<VaultRelocationProgress[]>([]);
  const [open, setOpen] = useState(false);
  const [approvalError, setApprovalError] = useState('');
  const [busy, setBusy] = useState(false);
  const [position, setPosition] = useState({ left: 12, top: 70 });
  const trigger = useRef<HTMLButtonElement | null>(null);
  const panel = useRef<HTMLElement>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const busyRef = useRef(false);
  const sessionAllowedRef = useRef<Set<string>>(new Set());
  // Subscribe to inline-approval ownership so a ResearchPanel's inline card
  // suppresses the duplicate global modal immediately.
  useSyncExternalStore(subscribeInlineApprovals, getInlineApprovalVersion, getInlineApprovalVersion);
  const visibleApprovals = approvals.filter((entry) => !isInlineApproval(entry.id));
  const approval = visibleApprovals[0];
  const active = jobs.filter(j => ['queued', 'running', 'waiting_for_approval'].includes(j.state));
  const activeJobCount = active.length + relocations.length;
  // Background virtual relocations (huge folder moves) stream progress here;
  // entries clear automatically on `done` and failures surface an actionable toast.
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    listen<VaultRelocationProgress>('vault-relocation-progress', (event) => {
      const payload = event.payload;
      if (!payload?.relocationId) return;
      recordRelocation(payload);
      if (payload.state === 'done' || payload.state === 'failed') {
        setRelocations((previous) => previous.filter((entry) => entry.relocationId !== payload.relocationId));
        if (payload.state === 'failed') {
          const name = baseNameOf(payload.oldRelativePath).replace(/\.md$/i, '');
          const inUse = /used by another process|os error (5|32|33)\b|access is denied|sharing violation/i.test(payload.error ?? '');
          appLogger.error(`Failed to move: ${payload.oldRelativePath}`, new Error(payload.error ?? 'unknown error'));
          toast.error(inUse
            ? `"${name}" was not renamed or moved because another program is using it. Nothing was lost. Close it there and try again.`
            : `"${name}" was not renamed or moved. Nothing was lost; try again.`, {
            key: `relocation-${payload.relocationId}`,
            title: 'Move failed',
          });
          window.dispatchEvent(new CustomEvent('prism-vault-relocation-failed', { detail: payload }));
        }
        return;
      }
      setRelocations((previous) => {
        const next = previous.filter((entry) => entry.relocationId !== payload.relocationId);
        next.push(payload);
        return next;
      });
    })
      .then((off) => {
        if (disposed) off();
        else stop = off;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      stop?.();
    };
  }, []);
  const aliveRef = useRef(true);
  useEffect(() => () => { aliveRef.current = false; }, []);
  const refreshActivity = useCallback(async () => {
    // Nothing to ask before a vault is open; the subscription below follows up.
    if (!vaultGate.isOpen()) return;
    try {
      const [a, j] = await Promise.all([knowledge.approvals(), knowledge.jobs()]);
      if (aliveRef.current) {
        setApprovals(a);
        setJobs(j);
        toast.dismissKey('jobs-error');
      }
    } catch {
      if (aliveRef.current) {
        toast.error('Unable to refresh activity. Retrying…', { key: 'jobs-error', title: 'Background jobs' });
      }
    }
  }, []);
  // Event-driven refresh with a 2.5 s fallback while jobs/approvals are active
  // (15 s idle); suspended entirely while the window is hidden.
  useEventDrivenPolling({
    active: active.length > 0 || approvals.length > 0,
    refresh: refreshActivity,
  });
  useEffect(() => vaultGate.subscribe((open) => {
    if (open) void refreshActivity();
    else { setJobs([]); setApprovals([]); }
  }), [refreshActivity]);
  const close = () => { setOpen(false); trigger.current?.focus(); };
  useEffect(() => {
    if (!open) return;
    const place = () => { const rect = trigger.current?.getBoundingClientRect(); setPosition({ left: Math.max(8, Math.min(rect?.left ?? 12, window.innerWidth - 368)), top: Math.min((rect?.bottom ?? 54) + 8, window.innerHeight - 150) }); };
    place(); panel.current?.focus();
    const outside = (event: PointerEvent) => { if (!panel.current?.contains(event.target as Node) && !trigger.current?.contains(event.target as Node) && !dialog.current?.open) setOpen(false); };
    window.addEventListener('resize', place); document.addEventListener('pointerdown', outside);
    return () => { window.removeEventListener('resize', place); document.removeEventListener('pointerdown', outside); };
  }, [open]);
  useEffect(() => {
    // Jobs panel is scriptable by the agent controller.
    return appController.registerPanel('jobs', { open: () => setOpen(true), close: () => setOpen(false), isOpen: () => open });
  }, [open]);
  async function resolve(approved: boolean, rememberForSession = false) {
    if (!approval || busyRef.current) return;
    busyRef.current = true;
    setBusy(true); setApprovalError('');
    try {
      await knowledge.approve(approval.id, approved);
      if (approved && rememberForSession) sessionAllowedRef.current.add(approvalKey(approval));
      setApprovals(current => current.filter(entry => entry.id !== approval.id));
    } catch (e) { setApprovalError(String(e)); }
    finally { busyRef.current = false; setBusy(false); }
  }
  useEffect(() => {
    if (!approval) return;
    if (sessionAllowedRef.current.has(approvalKey(approval))) {
      void resolve(true);
      return;
    }
    const previous = document.activeElement as HTMLElement | null;
    dialog.current?.showModal();
    // Do not preselect Deny (an accidental Enter must not reject); focus the
    // dialog container itself so the user makes an explicit choice.
    dialog.current?.focus();
    setApprovalError('');
    return () => { dialog.current?.close(); previous?.focus(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [approval?.id]);
  return <ActivityContext.Provider value={{ count: activeJobCount, open, toggle: button => { trigger.current = button; setOpen(value => !value); } }}>
    {children}
    {open && <aside id="runtime-jobs" ref={panel} tabIndex={-1} aria-label="Background jobs" className="runtime-panel runtime-surface" style={{ ...position, maxHeight: `min(560px, calc(100dvh - ${position.top + 12}px))` }} onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); close(); } }}>
      <header className="runtime-heading"><div><h2>Background jobs</h2><p>{activeJobCount ? `${activeJobCount} active` : 'All caught up'}</p></div><PrismButton className="runtime-button" aria-label="Close jobs" onClick={close} icon={<X size={16}/>} /></header>
      {relocations.map(reloc => {
        const name = baseNameOf(reloc.newRelativePath) || reloc.newRelativePath;
        const total = Math.max(1, reloc.totalItems);
        const moved = Math.min(total, Math.max(0, reloc.movedItems));
        return (
          <article className="runtime-job" key={reloc.relocationId} data-relocation-id={reloc.relocationId} data-relocation-state={reloc.state}>
            <div className="runtime-heading">
              <strong>{reloc.kind === 'folder' ? 'Moving folder' : 'Moving note'}</strong>
              <span className="runtime-state">{reloc.state.replaceAll('_', ' ')}</span>
            </div>
            <p>{`Moving ${name} (${moved.toLocaleString()} / ${total.toLocaleString()} items…)`}</p>
            <progress aria-label={`Move ${name} progress`} max={total} value={moved} />
          </article>
        );
      })}
      {imports.imports.map(item => <article className="runtime-job" key={`import:${item.id}`}><strong>{item.title}</strong><p>{item.state === 'review' ? 'Ready for review · no notes published' : item.state.replaceAll('_', ' ')}</p>{item.batchLabel && <p>Batch: {item.batchLabel}</p>}<PrismButton className="runtime-button" onClick={() => imports.review(item.id)}>Review import</PrismButton></article>)}
      {jobs.length === 0 && relocations.length === 0 && <p className="runtime-empty">No recent jobs.</p>}
      {jobs.map(job => <article className="runtime-job" key={job.id}>
        <div className="runtime-heading"><strong>{taskLabel(job.kind)}</strong><span className="runtime-state">{job.state.replaceAll('_', ' ')}</span></div>
        <progress aria-label={`${job.kind} progress`} max={1} value={job.progress} />
        {job.error && <p className="runtime-error">{job.error}</p>}
        {active.includes(job) && <PrismButton className="runtime-button" onClick={async () => { try { await knowledge.cancel(job.id); setJobs(await knowledge.jobs()); } catch(e) { toast.error(String(e), { key: 'jobs-action-error', title: 'Job action failed' }); } }}>Cancel</PrismButton>}
      </article>)}
    </aside>}
    {approval && <dialog ref={dialog} tabIndex={-1} aria-modal="true" aria-labelledby="cloud-title" aria-describedby="cloud-happens cloud-sent" className="runtime-dialog runtime-surface" onKeyDown={e => {
      if (e.key !== 'Tab') return;
      const buttons = Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
      if (!buttons.length) return;
      const first = buttons[0], last = buttons[buttons.length - 1];
      if (e.shiftKey && (document.activeElement === first || document.activeElement === dialog.current)) { e.preventDefault(); last?.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first?.focus(); }
      else if (!e.shiftKey && document.activeElement === dialog.current) { e.preventDefault(); first?.focus(); }
    }} onCancel={e => { e.preventDefault(); void resolve(false); }}>
      <h2 id="cloud-title">Allow this request?</h2>
      <dl className="runtime-details"><dt>What will happen</dt><dd id="cloud-happens">{describeApproval(approval)[0]}</dd><dt>Where</dt><dd>{approval.destination}</dd><dt>What is sent</dt><dd id="cloud-sent">{describeApproval(approval)[1]}</dd></dl>
      <p className="runtime-note">What is sent may be handled outside this computer. “Allow this request” covers this one only. “Allow for this session” also allows later requests of the same kind to the same place, without asking, until you close Prism.</p>
      <div className="runtime-actions">
        <PrismButton className="runtime-button" disabled={busy} onClick={() => void resolve(false)}>Deny</PrismButton>
        <PrismButton className="runtime-button runtime-primary" disabled={busy} onClick={() => void resolve(true)}>Allow this request</PrismButton>
        <PrismButton className="runtime-button" disabled={busy} onClick={() => void resolve(true, true)}>Allow for this session</PrismButton>
      </div>
      {approvalError && <p role="alert" className="runtime-error">{approvalError}</p>}
    </dialog>}
  </ActivityContext.Provider>;
}
