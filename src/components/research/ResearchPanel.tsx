import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { Collection } from '../../services/study';
import { claimInlineApproval, knowledge, releaseInlineApproval, type CloudApproval } from '../../services/knowledge';
import { askForResearchSettings, researchRuntime, type ResearchPreview, type ResearchSaveShortfall } from '../../services/researchRuntime';
import { appController } from '../../services/appController';
import { copyText } from '../../utils/clipboard';
import { toast } from '../../services/toast';
import type { ResearchDepth, ResearchSummary } from '../../types';
import { PrismButton } from '../glisse';
import { ChevronDown, MoreHorizontal, Plus } from '../icons';
import { useDialog } from '../DialogProvider';
import { StudyMenu } from '../study/StudyMenu';
import { ResearchAnswer } from './ResearchAnswer';
import { ResearchHistory } from './ResearchHistory';
import { ResearchMenuItems } from './ResearchMenuItems';
import { ResearchSources } from './ResearchSources';
import {
  answerWithSources, counts, errorDetail, isRunning, localTimestamp, mergeCandidates,
  mergeSnapshot, normalizeSession, plural, statusLine, type Session,
} from './researchModel';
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
  /** Opens the AI settings, where the research settings are too. */
  onOpenSettings?: () => void;
  /** The popup outside a notebook: results are saved as notes in the vault. */
  vault?: boolean;
  /** False while the panel is kept mounted but off screen. */
  visible?: boolean;
  /** A Research button pressed again: it may only change the depth. */
  depthRequest?: { depth: ResearchDepth; key: number } | null;
  /** Opens a saved note (vault popup). */
  onOpenNote?: (path: string) => void;
}

const DEPTHS: Array<[ResearchDepth, string]> = [['discover', 'Quick'], ['deep', 'Deep']];
const NEEDS_SETTINGS = /model|provider|exa|searxng|api key|settings/i;

/** The scrolling box the panel sits in, and whether it is scrolled to its end. */
function scroller(from: HTMLElement | null): HTMLElement | null {
  for (let node = from?.parentElement; node; node = node.parentElement) {
    if (/auto|scroll/.test(getComputedStyle(node).overflowY)) return node;
  }
  return null;
}

function provisional(query: string, depth: ResearchDepth, includeWeb: boolean, useSources: boolean, collectionId: string | null): Session {
  return normalizeSession({
    sessionId: '', jobId: '', query, depth, includeWeb, useSources, collectionId,
    status: 'running', phase: '', progress: 0, candidates: [], addedKeys: [], error: null, created: Date.now(),
  });
}

function shortfall({ excerpts = 0, unreadKeys = [] }: ResearchSaveShortfall): string {
  return [
    excerpts ? `${excerpts} ${excerpts === 1 ? 'holds' : 'hold'} only the search excerpt.` : '',
    unreadKeys.length ? `${plural(unreadKeys.length, 'page')} could not be read.` : '',
  ].filter(Boolean).join(' ');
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
  onOpenSettings,
  vault = false,
  visible = true,
  depthRequest,
  onOpenNote,
}: ResearchPanelProps) {
  const dialogs = useDialog();
  const [topic, setTopic] = useState(initialQuery);
  const [followUp, setFollowUp] = useState('');
  const [includeWeb, setIncludeWeb] = useState(includeWebDefault);
  const [useSources, setUseSources] = useState(useSourcesDefault);
  const [depth, setDepth] = useState<ResearchDepth>(initialDepth);
  const [session, setSession] = useState<Session | null>(null);
  const [thread, setThread] = useState<Session[]>([]);
  const [history, setHistory] = useState<ResearchSummary[]>([]);
  const [detail, setDetail] = useState('');
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [destination, setDestination] = useState(collectionId ?? '');
  const [savingNotebook, setSavingNotebook] = useState(false);
  const [savingNotes, setSavingNotes] = useState(false);
  const [notebookSaved, setNotebookSaved] = useState<Record<string, Set<string>>>({});
  // What is already in the vault, per research, so nothing is saved twice.
  const [notesSaved, setNotesSaved] = useState<Set<string>>(() => new Set());
  const [reports, setReports] = useState<Record<string, string>>({});
  const [savingReport, setSavingReport] = useState(false);
  const [listOpen, setListOpen] = useState(false);
  const [focusSource, setFocusSource] = useState<{ key: string; at: number } | null>(null);
  const [{ text: notice, path: noticePath }, setNote] = useState({ text: '', path: '' });
  const setNotice = (text: string, path = '') => setNote({ text, path });
  const [error, setError] = useState('');
  const [preview, setPreview] = useState<ResearchPreview | null>(null);
  const [approvals, setApprovals] = useState<CloudApproval[]>([]);
  const [urlOpen, setUrlOpen] = useState(false);
  const [urlInput, setUrlInput] = useState('');
  const [addingUrl, setAddingUrl] = useState(false);
  const panelRef = useRef<HTMLElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const question = useRef<HTMLTextAreaElement>(null);
  const urlField = useRef<HTMLInputElement>(null);
  const previewDialog = useRef<HTMLDialogElement>(null);
  const previewClose = useRef<HTMLSpanElement>(null);
  const stopRef = useRef<(() => void) | null>(null);
  const follow = useRef(false);
  const runToken = useRef(0);
  const stopped = useRef(new Set<number>());
  const alive = useRef(true);
  const started = useRef(false);
  const focusNext = useRef<'heading' | 'question' | null>(null);

  const running = !!session && isRunning(session.status);
  const live = (token: number) => alive.current && token === runToken.current;

  const unwatch = () => { stopRef.current?.(); stopRef.current = null; };

  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; unwatch(); };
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
    // Off screen, the app-wide approval dialog has to ask instead.
    const ids = visible && approvalKey ? approvalKey.split('|') : [];
    ids.forEach((id) => claimInlineApproval(id));
    return () => { ids.forEach((id) => releaseInlineApproval(id)); };
  }, [approvalKey, visible]);

  // Expose open/close to the app controller while mounted.
  useEffect(() => {
    // The popup stays mounted when closed and must not take the notebook's place.
    if (vault) return;
    return appController.registerPanel('research', {
      open: () => { /* Research is already open when this panel is mounted. */ },
      close: () => onClose?.(),
      isOpen: () => true,
    });
  }, [onClose, vault]);

  const resetResults = () => {
    setSelected(new Set());
    setNotebookSaved({});
    setListOpen(false);
    setFocusSource(null);
    setNotice('');
    setError('');
    setPreview(null);
    setDetail('');
    setFollowUp('');
    setApprovals([]);
  };

  const update = (change: (current: Session) => Session) => setSession((current) => current && change(current));

  async function refresh(sessionId: string, token: number) {
    try {
      const snapshot = normalizeSession(await researchRuntime.get(sessionId));
      if (live(token)) update((current) => mergeSnapshot(current, snapshot));
    } catch { /* Events still drive the panel. */ }
  }

  function watch(jobId: string, sessionId: string, token: number) {
    unwatch();
    stopRef.current = researchRuntime.subscribe(jobId, {
      onReady: () => void refresh(sessionId, token),
      onPhase: (payload) => {
        if (!live(token)) return;
        const phase = String(payload.phase).toLowerCase();
        const status = phase === 'done' || phase === 'failed' || phase === 'cancelled' ? phase : 'running';
        setDetail(payload.detail ?? '');
        update((current) => ({ ...current, phase, status, progress: payload.progress }));
        // Events carry neither the error nor what is only known at the end.
        if (status !== 'running') void refresh(sessionId, token);
      },
      onActivity: ({ queries, stats, notices }) => {
        if (live(token)) update((current) => ({ ...current, queries, stats, notices }));
      },
      onCandidates: (payload) => {
        if (live(token)) update((current) => ({ ...current, candidates: mergeCandidates(current.candidates, payload.candidates ?? []) }));
      },
      onAnswer: ({ text, done }) => {
        if (!live(token)) return;
        // Measured before the text grows: follow only a reader who is at the end.
        const box = scroller(panelRef.current);
        follow.current = !!box && box.scrollHeight - box.scrollTop - box.clientHeight < 48;
        update((current) => ({ ...current, answer: text, answerState: done ? 'done' : 'writing' }));
      },
    });
  }

  useLayoutEffect(() => {
    if (!follow.current) return;
    follow.current = false;
    const box = scroller(panelRef.current);
    if (box) box.scrollTop = box.scrollHeight;
  }, [session?.answer]);

  async function start(text: string, followUpOf?: Session) {
    const query = text.trim();
    if (!query || running) return;
    if (!vaultPath) { setError('Open a vault before starting research.'); return; }
    const web = vault || includeWeb;
    const own = !vault && useSources;
    if (!web && !own) { setError('Turn on Web or My notebook sources in the Sources menu.'); return; }
    const targetCollection = vault ? undefined : collectionId || destination || undefined;
    if (own && !targetCollection) { setError('Choose a notebook to use your selected sources.'); return; }
    unwatch();
    const token = ++runToken.current;
    const previous = session;
    const earlier = thread;
    resetResults();
    setTopic(query);
    setThread(followUpOf ? [...thread, followUpOf] : []);
    setSession(provisional(query, depth, web, own, targetCollection ?? null));
    focusNext.current = 'heading';
    try {
      const result = await researchRuntime.start({
        vaultPath,
        ...(targetCollection ? { collectionId: targetCollection } : {}),
        query,
        depth,
        includeWeb: web,
        useSources: own,
        requestId: crypto.randomUUID(),
        ...(followUpOf ? { followUpOf: followUpOf.sessionId } : {}),
      });
      if (stopped.current.has(token)) { await researchRuntime.cancel(result.jobId); return; }
      if (!live(token)) return;
      update((current) => ({ ...current, ...result }));
      watch(result.jobId, result.sessionId, token);
    } catch (e) {
      if (!live(token)) return;
      setSession(followUpOf ? previous : null);
      setThread(earlier);
      setError(`Research could not start. ${errorDetail(e)}`.trim());
    }
  }

  async function cancel() {
    if (!session) return;
    if (!session.jobId) {
      stopped.current.add(runToken.current);
      runToken.current++;
      setSession(null);
      focusNext.current = 'question';
      return;
    }
    const { jobId, sessionId } = session;
    unwatch();
    const token = ++runToken.current;
    setApprovals([]);
    setDetail('');
    update((current) => ({ ...current, status: 'cancelled', phase: 'cancelled' }));
    focusNext.current = 'heading';
    try {
      await researchRuntime.cancel(jobId);
      await refresh(sessionId, token);
    } catch (e) {
      if (!live(token)) return;
      setError(`Could not stop research. ${errorDetail(e)}`.trim());
      update((current) => ({ ...current, status: 'running', phase: '' }));
      watch(jobId, sessionId, token);
    }
  }

  async function openSession(sessionId: string) {
    unwatch();
    const token = ++runToken.current;
    try {
      const next = normalizeSession(await researchRuntime.get(sessionId));
      const earlier: Session[] = [];
      for (let id = next.followUpOf; id && earlier.length < 5;) {
        try {
          const row = normalizeSession(await researchRuntime.get(id));
          earlier.unshift(row);
          id = row.followUpOf;
        } catch { break; }
      }
      if (!live(token)) return;
      resetResults();
      setThread(earlier);
      setSession(next);
      setTopic(next.query);
      setDepth(next.depth);
      setIncludeWeb(next.includeWeb);
      setUseSources(next.useSources);
      if (next.collectionId) setNotebookSaved({ [next.collectionId]: new Set(next.addedKeys) });
      setListOpen(!isRunning(next.status) && next.answerState !== 'done' && next.candidates.length > 0);
      focusNext.current = 'heading';
      if (isRunning(next.status)) watch(next.jobId, sessionId, token);
    } catch (e) {
      if (live(token)) setError(`Could not open this research. ${errorDetail(e)}`.trim());
    }
  }

  function newResearch() {
    unwatch();
    runToken.current++;
    resetResults();
    setSession(null);
    setThread([]);
    setTopic('');
    focusNext.current = 'question';
  }

  useEffect(() => {
    if (!focusNext.current) return;
    (focusNext.current === 'heading' ? heading.current : question.current)?.focus({ preventScroll: true });
    focusNext.current = null;
  });

  // The list is read whenever the question field is on screen.
  const asking = !session;
  useEffect(() => {
    if (!asking || !vaultPath) return;
    let current = true;
    void researchRuntime.list(vaultPath).then((rows) => { if (current && Array.isArray(rows)) setHistory(rows); }).catch(() => { if (current) toast.error('Could not load your recent research.', { key: 'research-history' }); });
    return () => { current = false; };
  }, [asking, vaultPath]);

  /** A run still going from before the panel was closed is picked up again. */
  function pickUp() {
    const token = runToken.current;
    if (!vaultPath) return;
    void researchRuntime.list(vaultPath).then((rows) => {
      const active = Array.isArray(rows) ? rows.find((row) => isRunning(row.status)) : undefined;
      if (active && live(token)) void openSession(active.sessionId);
    }).catch(() => {});
  }

  const shown = useRef(visible);
  useEffect(() => {
    const was = shown.current;
    shown.current = visible;
    if (visible && !was && !session) pickUp();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visible]);

  useEffect(() => {
    if (depthRequest && !session) setDepth(depthRequest.depth);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [depthRequest?.key]);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    if (autoStart && initialQuery.trim()) { void start(initialQuery); return; }
    pickUp();
    // The panel is mounted per run; only the first mount should dispatch.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function remove(row: ResearchSummary) {
    const ok = await dialogs.confirm(`Delete “${row.query}” from recent research? Saved notes and sources stay.`, { title: 'Delete research', confirmLabel: 'Delete research', danger: true });
    if (!ok) return;
    try {
      await researchRuntime.remove(vaultPath, row.sessionId);
      if (!alive.current) return;
      setHistory((current) => current.filter((item) => item.sessionId !== row.sessionId));
      question.current?.focus();
    } catch (e) {
      if (alive.current) setError(`Could not delete. ${errorDetail(e)}`.trim());
    }
  }

  const selectCandidate = useCallback((key: string, checked: boolean) => {
    setSelected((current) => {
      const next = new Set(current);
      if (checked) next.add(key); else next.delete(key);
      return next;
    });
  }, []);

  const openPreview = useCallback(async (key: string) => {
    setError('');
    try {
      const result = await researchRuntime.preview(key);
      if (alive.current) setPreview(result);
    } catch (e) {
      if (alive.current) setError(`Preview is unavailable. ${errorDetail(e)}`.trim());
    }
  }, []);
  const previewRow = useCallback((key: string) => void openPreview(key), [openPreview]);

  const showSource = useCallback((key: string) => {
    setListOpen(true);
    setFocusSource({ key, at: Date.now() });
  }, []);

  // A source that left the list leaves the selection with it.
  const rows = session?.candidates;
  useEffect(() => {
    setSelected((current) => {
      const left = [...current].filter((key) => rows?.some((row) => row.key === key));
      return left.length === current.size ? current : new Set(left);
    });
  }, [rows]);

  const candidates = rows ?? [];
  const sessionId = session?.sessionId ?? '';
  const savedKey = (key: string) => `${sessionId} ${key}`;
  const report = reports[sessionId] ?? null;
  const chosen = candidates.filter((row) => selected.has(row.key) && !row.duplicateOf).map((row) => row.key);
  const notebookKeys = chosen.filter((key) => !notebookSaved[destination]?.has(key));
  const noteKeys = chosen.filter((key) => !notesSaved.has(savedKey(key)));

  async function saveToNotebook() {
    const target = destination;
    const keys = notebookKeys;
    if (!keys.length || !target) return;
    setSavingNotebook(true);
    setError('');
    setNotice('');
    try {
      const collection = await researchRuntime.addSources(vaultPath, target, keys);
      if (!alive.current) return;
      const added = keys.filter((key) => !collection.unreadKeys?.includes(key));
      if (!added.length) {
        setError(`${shortfall(collection)} Nothing was added.`);
        return;
      }
      setNotebookSaved((current) => ({ ...current, [target]: new Set([...(current[target] ?? []), ...added]) }));
      setNotice([`Added ${plural(added.length, 'source')} to “${collection.title}”.`, shortfall(collection)].filter(Boolean).join(' '));
      await onAdded?.(collection);
    } catch (e) {
      if (alive.current) setError(`Could not save sources. ${errorDetail(e)}`.trim());
    } finally {
      if (alive.current) setSavingNotebook(false);
    }
  }

  async function saveAsNotes() {
    const keys = noteKeys;
    if (!keys.length) return;
    setSavingNotes(true);
    setError('');
    setNotice('');
    try {
      const result = await researchRuntime.createNotes(vaultPath, keys, localTimestamp());
      if (!alive.current) return;
      if (!result.paths.length) {
        setError(`${shortfall(result)} No note was saved.`);
        return;
      }
      const written = keys.filter((key) => !result.unreadKeys?.includes(key));
      setNotesSaved((current) => new Set([...current, ...written.map(savedKey)]));
      setNotice([`Saved ${plural(result.paths.length, 'note')} to ${result.folder}.`, shortfall(result)].filter(Boolean).join(' '), result.paths[0]);
      onVaultChanged?.();
    } catch (e) {
      if (alive.current) setError(`Could not save notes. ${errorDetail(e)}`.trim());
    } finally {
      if (alive.current) setSavingNotes(false);
    }
  }

  async function copyAnswer() {
    if (!session) return;
    const ok = await copyText(answerWithSources(session));
    if (ok) setNotice('Copied the answer with its sources.');
    else setError('Could not copy. Select the text and copy it yourself.');
  }

  async function saveReport() {
    if (!session) return;
    setSavingReport(true);
    setError('');
    setNotice('');
    try {
      const result = await researchRuntime.saveReport(vaultPath, session.sessionId);
      if (!alive.current) return;
      setReports((current) => ({ ...current, [session.sessionId]: result.path }));
      onVaultChanged?.();
    } catch (e) {
      if (alive.current) setError(`Could not save the note. ${errorDetail(e)}`.trim());
    } finally {
      if (alive.current) setSavingReport(false);
    }
  }

  async function addUrl() {
    const url = urlInput.trim();
    const target = collectionId || destination;
    if (!url) { setError('Enter a URL to add.'); return; }
    if (!/^https?:\/\//i.test(url)) { setError('Enter a valid http(s) URL.'); return; }
    if (!vault && !target) { setError('Choose a notebook before adding a URL.'); return; }
    setAddingUrl(true);
    setError('');
    setNotice('');
    try {
      if (vault) {
        const saved = await researchRuntime.addUrlNote(vaultPath, url);
        if (!alive.current) return;
        setUrlInput('');
        setNotice(saved.existing ? `This page is already saved as ${saved.path}.` : `Saved the page to ${saved.path}.`, saved.path);
        if (!saved.existing) onVaultChanged?.();
        return;
      }
      const collection = await researchRuntime.addUrl(vaultPath, target!, url);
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

  useEffect(() => { if (urlOpen) urlField.current?.focus(); }, [urlOpen]);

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

  const enter = (run: () => void) => (event: KeyboardEvent) => {
    if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing) return;
    event.preventDefault();
    run();
  };

  const depthKeys = (event: KeyboardEvent) => {
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
    event.preventDefault();
    const next = depth === 'deep' ? 'discover' : 'deep';
    setDepth(next);
    (event.currentTarget as HTMLElement).querySelector<HTMLElement>(`[data-depth="${next}"]`)?.focus();
  };

  const depthChoice = <div className="research-depth" role="radiogroup" aria-label="Research depth" onKeyDown={depthKeys}>
    {DEPTHS.map(([value, label]) => <button
      key={value}
      type="button"
      role="radio"
      data-depth={value}
      aria-checked={depth === value}
      tabIndex={depth === value ? 0 : -1}
      title={value === 'deep' ? 'Looks for gaps and searches again. Takes longer.' : 'One round of searches.'}
      onClick={() => setDepth(value)}
    >{label}</button>)}
  </div>;

  const sourcesMenu = <StudyMenu className="research-sources-menu" label="Sources" icon={<><span>Sources</span><ChevronDown size={14} aria-hidden="true" /></>}>
    <ResearchMenuItems>
      <PrismButton type="button" role="menuitemcheckbox" aria-checked={includeWeb} onClick={() => setIncludeWeb((value) => !value)}>Web<span className="study-menu-state">{includeWeb ? 'On' : 'Off'}</span></PrismButton>
      <PrismButton type="button" role="menuitemcheckbox" aria-checked={useSources} onClick={() => setUseSources((value) => !value)}>My notebook sources<span className="study-menu-state">{useSources ? 'On' : 'Off'}</span></PrismButton>
    </ResearchMenuItems>
  </StudyMenu>;

  const askAgain = (label: string) => <PrismButton type="button" onClick={() => void start(session!.query, thread[thread.length - 1])}>{label}</PrismButton>;
  const settingsButton = onOpenSettings && <PrismButton type="button" onClick={onOpenSettings}>Open AI settings</PrismButton>;
  const offline = typeof navigator !== 'undefined' && navigator.onLine === false;
  const offlineHint = offline ? 'You are offline. Connect to the internet and try again. ' : '';

  const noticeLine = notice && <p className="research-message" role="status">
    {notice}
    {noticePath && onOpenNote && <button type="button" className="research-link" onClick={() => onOpenNote(noticePath)}>Open note</button>}
  </p>;

  function runView(current: Session) {
    const { found, sites } = counts(current);
    const finished = !running;
    const hasSources = current.candidates.length > 0;
    const status = running ? statusLine(current)
      : current.status === 'failed' ? 'Research failed' : current.status === 'cancelled' ? 'Stopped' : 'Done';
    const summary = [
      found ? `${plural(found, 'page')} found${sites ? ` from ${plural(sites, 'site')}` : ''}` : '',
      finished && current.stats.read ? `${plural(current.stats.read, 'page')} read in full` : '',
      finished && current.stats.seconds ? `${Math.round(current.stats.seconds)} s` : '',
    ].filter(Boolean).join(' · ');
    const saveNotesButton = <PrismButton type="button" className={vault ? 'research-primary' : undefined} onClick={() => void saveAsNotes()} disabled={!noteKeys.length || savingNotes}>Save as notes</PrismButton>;
    const actions = chosen.length > 0 && <div className="research-selection" role="group" aria-label="Selected sources">
      <span>{chosen.length} selected</span>
      {vault && saveNotesButton}
      {collections && collections.length > 0 && <label>{vault ? 'Notebook' : 'Save to notebook'}
        <select value={destination} onChange={(event) => setDestination(event.target.value)} disabled={savingNotebook}>
          <option value="">Select notebook</option>
          {collections.map((collection) => <option key={collection.id} value={collection.id}>{collection.title}</option>)}
        </select>
      </label>}
      <PrismButton type="button" onClick={() => void saveToNotebook()} disabled={!notebookKeys.length || !destination || savingNotebook}>Save to notebook</PrismButton>
      {!vault && saveNotesButton}
      <PrismButton type="button" onClick={() => setSelected(new Set())}>Clear</PrismButton>
      {collections && !collections.length && <small>Create a notebook to keep sources there, or save them as notes.</small>}
    </div>;

    return <>
      {thread.map((turn) => <EarlierTurn key={turn.sessionId} turn={turn} />)}
      <h2 ref={heading} className="research-question" tabIndex={-1}>{current.query}</h2>

      <div className="research-status">
        {running && <span className="research-status__mark" aria-hidden="true" />}
        <span role="status" aria-live="polite">{status}{running && detail ? `. ${detail}` : ''}</span>
        {summary && <span className="research-muted">{summary}</span>}
        {running && <PrismButton type="button" onClick={() => void cancel()}>Stop</PrismButton>}
      </div>
      {current.queries.length > 0 && <details className="research-queries">
        <summary>{plural(current.queries.length, 'search', 'searches')} made</summary>
        <ol>{current.queries.map((query, index) => <li key={index}>{query}</li>)}</ol>
      </details>}
      {current.notices.map((line) => <p key={line} className="research-muted">{line}</p>)}

      {approvals.length > 0 && <div className="research-message" role="status">
        <p>Allow Prism to contact <strong>{approvals[0].destination}</strong>?</p>
        <div className="research-row">
          <PrismButton type="button" onClick={() => void resolveApproval(approvals[0].id, true)}>Approve</PrismButton>
          <PrismButton type="button" onClick={() => void resolveApproval(approvals[0].id, false)}>Deny</PrismButton>
        </div>
      </div>}

      {current.status === 'failed' && <div className="research-message research-message--error" role="alert">
        <p>{offlineHint}{errorDetail(current.error) || 'Research failed.'}</p>
        <div className="research-row">{askAgain('Try again')}{NEEDS_SETTINGS.test(current.error ?? '') && settingsButton}</div>
      </div>}
      {current.status === 'cancelled' && <div className="research-message">
        <p>{hasSources || current.answer ? 'Stopped. What was found so far is kept.' : 'Stopped before anything was found.'}</p>
        <div className="research-row">{askAgain('Run again')}</div>
      </div>}
      {current.status === 'done' && !hasSources && !current.answer && <div className="research-message" role="status">
        <p>{offlineHint}No sources found. Try a broader question{vault ? '.' : ', or turn on Web in the Sources menu.'}</p>
        <div className="research-row">{askAgain('Try again')}{!vault && sourcesMenu}</div>
      </div>}

      <ResearchSources
        key={current.sessionId}
        candidates={current.candidates}
        answer={finished ? current.answer : ''}
        found={found}
        kept={current.stats.kept ?? 0}
        loading={running}
        open={listOpen}
        onOpenChange={setListOpen}
        focus={focusSource}
        selected={selected}
        onSelect={selectCandidate}
        onPreview={previewRow}
        actions={actions}
      />
      {noticeLine}

      {current.answer && <ResearchAnswer
        answer={current.answer}
        candidates={current.candidates}
        unchecked={current.unchecked}
        writing={running}
        onShowSource={showSource}
      />}
      {running && current.phase === 'writing' && !current.answer && <div className="research-skeleton-lines" aria-hidden="true">
        <span className="research-skeleton" /><span className="research-skeleton" /><span className="research-skeleton" />
      </div>}

      {finished && current.answerState === 'failed' && current.status !== 'failed' && <div className="research-message research-message--error" role="alert">
        <p>{offlineHint}The answer could not be written. {errorDetail(current.answerError)}{hasSources ? ' The sources above can still be read and saved.' : ''}</p>
        <div className="research-row">{askAgain('Try again')}{NEEDS_SETTINGS.test(current.answerError ?? '') && settingsButton}</div>
      </div>}
      {finished && current.status === 'done' && current.answerState === 'none' && hasSources && <div className="research-message">
        <p>This research was saved without an answer.</p>
        <div className="research-row">{askAgain('Ask again')}</div>
      </div>}

      {finished && current.answer && <div className="research-row">
        <PrismButton type="button" onClick={() => void copyAnswer()}>Copy</PrismButton>
        <PrismButton type="button" className={vault ? 'research-primary' : undefined} onClick={() => void saveReport()} disabled={savingReport || !!report}>Save as note</PrismButton>
      </div>}
      {report && <p className="research-message" role="status">
        Saved to {report}. <button type="button" className="research-link" onClick={() => onOpenNote ? onOpenNote(report) : window.dispatchEvent(new CustomEvent('prism-open-citation', { detail: { path: report } }))}>Open note</button>
      </p>}

      {finished && current.sessionId && <section className="research-follow" aria-label="Follow-up">
        {current.followUps.length > 0 && <ul>
          {current.followUps.map((text) => <li key={text}><button type="button" onClick={() => void start(text, current)}><span>{text}</span><Plus size={16} aria-hidden="true" /></button></li>)}
        </ul>}
        <div className="research-follow__field">
          <textarea aria-label="Follow-up question" placeholder="Ask a follow-up" rows={2} value={followUp} onChange={(event) => setFollowUp(event.target.value)} onKeyDown={enter(() => void start(followUp, current))} />
          <PrismButton type="button" onClick={() => void start(followUp, current)} disabled={!followUp.trim()}>Ask</PrismButton>
        </div>
      </section>}
    </>;
  }

  return <section ref={panelRef} className="research-panel" aria-label="Research">
    <header className="research-head">
      <h3>Research</h3>
      {session && <PrismButton type="button" onClick={newResearch} aria-label="New research" title="New research" icon={<Plus size={15} aria-hidden="true" />}>New</PrismButton>}
      <StudyMenu label="More" icon={<MoreHorizontal size={18} aria-hidden="true" />}>
        <ResearchMenuItems>
          <PrismButton type="button" role="menuitem" onClick={() => setUrlOpen(true)}>Add a URL</PrismButton>
          {onOpenSettings && <PrismButton type="button" role="menuitem" onClick={() => { askForResearchSettings(); onOpenSettings(); }}>Research settings</PrismButton>}
        </ResearchMenuItems>
      </StudyMenu>
      {onClose && <PrismButton type="button" onClick={onClose} aria-label="Close research">Close</PrismButton>}
    </header>

    {urlOpen && <form className="research-url" onSubmit={(event) => { event.preventDefault(); void addUrl(); }} onKeyDown={(event) => { if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); setUrlOpen(false); } }}>
      <input ref={urlField} aria-label="Source URL" placeholder="https://example.com/article" value={urlInput} disabled={addingUrl} onChange={(event) => setUrlInput(event.target.value)} />
      <PrismButton type="button" onClick={() => void addUrl()} disabled={addingUrl || !urlInput.trim() || !(vault || collectionId || destination)}>{addingUrl ? 'Adding URL…' : 'Add URL'}</PrismButton>
      <PrismButton type="button" onClick={() => setUrlOpen(false)}>Done</PrismButton>
      {vault ? <small>The page is saved as a note in your vault.</small> : !(collectionId || destination) && <small>Create a notebook to add pages to it.</small>}
    </form>}

    {error && <p className="research-message research-message--error" role="alert">{error}</p>}
    {!session && noticeLine}

    {session ? runView(session) : <>
      <div className="research-ask">
        <textarea
          ref={question}
          aria-label="Question"
          placeholder="What do you want to find out?"
          rows={3}
          value={topic}
          onChange={(event) => setTopic(event.target.value)}
          onKeyDown={enter(() => void start(topic))}
        />
        <div className="research-ask__controls">
          {depthChoice}
          {!vault && sourcesMenu}
          <PrismButton type="button" className="research-ask__go" onClick={() => void start(topic)} disabled={!topic.trim() || !vaultPath}>Research</PrismButton>
        </div>
      </div>
      <ResearchHistory rows={history} onOpen={(row) => void openSession(row.sessionId)} onDelete={(row) => void remove(row)} />
    </>}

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

/** An earlier question of the thread, closed until asked for. */
function EarlierTurn({ turn }: { turn: Session }) {
  const [open, setOpen] = useState(false);
  return <details className="research-earlier" onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>{turn.query}</summary>
    {open && (turn.answer
      ? <ResearchAnswer answer={turn.answer} candidates={turn.candidates} unchecked={turn.unchecked} />
      : <p className="research-muted">No answer was written for this question.</p>)}
  </details>;
}
