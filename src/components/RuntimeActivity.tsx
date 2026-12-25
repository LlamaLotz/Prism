import { createContext, useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Activity, X } from './icons';
import {
  getInlineApprovalVersion,
  isInlineApproval,
  knowledge,
  subscribeInlineApprovals,
  type CloudApproval,
  type KnowledgeJob,
} from '../services/knowledge';
import { appController } from '../services/appController';
import './runtime.css';
import { useDocumentImports } from './DocumentImports';
import { PrismButton } from './glisse';

const ActivityContext = createContext({ count: 0, open: false, toggle: (_button: HTMLButtonElement) => {} });
export function JobsButton() {
  const { count, open, toggle } = useContext(ActivityContext);
  return <PrismButton size="sm" className="runtime-trigger" aria-label={`Jobs${count ? ` (${count})` : ''}`} title="Jobs" aria-expanded={open} aria-controls="runtime-jobs" onClick={e => toggle(e.currentTarget)} icon={<Activity size={16} aria-hidden="true" filled={open || count > 0} />}>
    {count > 0 && <span className="runtime-count">{count > 99 ? '99+' : count}</span>}
  </PrismButton>;
}
const taskLabel = (value: string) => ({ EMBED: 'Embeddings', INDEX: 'Indexing', CHAT: 'Chat', EXTRACT: 'Extraction', NOTEBOOK: 'Notebook' }[value.toUpperCase()] ?? value.replaceAll('_', ' ').toLowerCase());
const approvalKey = (approval: CloudApproval) => `${approval.destination}\u0000${approval.task}`;

/** The controller stays mounted even when navigation collapses. */
export function RuntimeActivity({ children }: { children?: ReactNode }) {
  const imports = useDocumentImports();
  const [approvals, setApprovals] = useState<CloudApproval[]>([]);
  const [jobs, setJobs] = useState<KnowledgeJob[]>([]);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState('');
  const [loadError, setLoadError] = useState('');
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
  useEffect(() => {
    let alive = true;
    const refresh = async () => {
      try { const [a, j] = await Promise.all([knowledge.approvals(), knowledge.jobs()]); if (alive) { setApprovals(a); setJobs(j); setLoadError(''); } }
      catch { if (alive) setLoadError('Unable to refresh activity. Retrying…'); }
    };
    const subscription = listen('knowledge-event', refresh);
    const timer = window.setInterval(refresh, 2000);
    void refresh();
    return () => { alive = false; clearInterval(timer); void subscription.then(stop => stop()).catch(() => {}); };
  }, []);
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
  return <ActivityContext.Provider value={{ count: active.length, open, toggle: button => { trigger.current = button; setOpen(value => !value); } }}>
    {children}
    {open && <aside id="runtime-jobs" ref={panel} tabIndex={-1} aria-label="Background jobs" className="runtime-panel runtime-surface" style={{ ...position, maxHeight: `min(560px, calc(100dvh - ${position.top + 12}px))` }} onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); close(); } }}>
      <header className="runtime-heading"><div><h2>Background jobs</h2><p>{active.length ? `${active.length} active` : 'All caught up'}</p></div><PrismButton className="runtime-button" aria-label="Close jobs" onClick={close} icon={<X size={16}/>} /></header>
      {imports.imports.map(item => <article className="runtime-job" key={`import:${item.id}`}><strong>{item.title}</strong><p>{item.state === 'review' ? 'Ready for review · no notes published' : item.state.replaceAll('_', ' ')}</p>{item.batchLabel && <p>Batch: {item.batchLabel}</p>}<PrismButton className="runtime-button" onClick={() => imports.review(item.id)}>Review import</PrismButton></article>)}
      {jobs.length === 0 && <p className="runtime-empty">No recent jobs. Indexing and AI activity will appear here.</p>}
      {jobs.map(job => <article className="runtime-job" key={job.id}>
        <div className="runtime-heading"><strong>{taskLabel(job.kind)}</strong><span className="runtime-state">{job.state.replaceAll('_', ' ')}</span></div>
        <progress aria-label={`${job.kind} progress`} max={1} value={job.progress} />
        {job.error && <p className="runtime-error">{job.error}</p>}
        {active.includes(job) && <PrismButton className="runtime-button" onClick={async () => { try { await knowledge.cancel(job.id); setJobs(await knowledge.jobs()); } catch(e) { setError(String(e)); } }}>Cancel</PrismButton>}
      </article>)}
      {(error || loadError) && <p role="alert" className="runtime-error">{error || loadError}</p>}
    </aside>}
    {approval && <dialog ref={dialog} tabIndex={-1} aria-modal="true" aria-labelledby="cloud-title" aria-describedby="cloud-scope" className="runtime-dialog runtime-surface" onKeyDown={e => {
      if (e.key !== 'Tab') return;
      const buttons = Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
      if (!buttons.length) return;
      const first = buttons[0], last = buttons[buttons.length - 1];
      if (e.shiftKey && (document.activeElement === first || document.activeElement === dialog.current)) { e.preventDefault(); last?.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first?.focus(); }
      else if (!e.shiftKey && document.activeElement === dialog.current) { e.preventDefault(); first?.focus(); }
    }} onCancel={e => { e.preventDefault(); void resolve(false); }}>
      <h2 id="cloud-title">Allow external processing?</h2>
      <dl className="runtime-details"><dt>Destination</dt><dd>{approval.destination}</dd><dt>Task</dt><dd>{taskLabel(approval.task)}</dd><dt>Content scope</dt><dd id="cloud-scope">{approval.scope}</dd></dl>
      <p>This approval applies only to this request. Your configured provider may process its content outside this device.</p>
      <div className="runtime-actions">
        <PrismButton className="runtime-button" disabled={busy} onClick={() => void resolve(false)}>Deny</PrismButton>
        <PrismButton className="runtime-button runtime-primary" disabled={busy} onClick={() => void resolve(true)}>Allow this request</PrismButton>
        <PrismButton className="runtime-button" disabled={busy} onClick={() => void resolve(true, true)}>Allow for this session</PrismButton>
      </div>
      {approvalError && <p role="alert" className="runtime-error">{approvalError}</p>}
    </dialog>}
  </ActivityContext.Provider>;
}
