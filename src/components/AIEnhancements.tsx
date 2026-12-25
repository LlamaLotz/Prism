import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { knowledge, type AgentToolResponse } from '../services/knowledge';
import { requestServiceRecovery } from '../services/modelRecovery';

const ACTION_LABELS: Record<string, string> = {
  LINK_SUGGEST: 'Link Suggest',
  FORMAT: 'Format',
  AI_SCAN: 'AI Scan',
};

const MAX_NOTE_CHARS = 40_000;

export function AIEnhancements({
  path,
  content,
  onChanged,
  open: controlledOpen,
  onOpenChange,
  returnFocus,
  initialAction,
  selectionStart = null,
  selectionEnd = null,
}: {
  path: string;
  content: string;
  onChanged: () => Promise<void>;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  returnFocus?: HTMLElement | null;
  /** Menu submenu action to run as soon as the dialog opens. */
  initialAction?: { type: string; nonce: number } | null;
  /** Active CodeMirror selection (used for sections in notes over 40k chars). */
  selectionStart?: number | null;
  selectionEnd?: number | null;
}) {
  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen ?? internalOpen;
  const setOpen = (next: boolean) => {
    if (controlledOpen === undefined) setInternalOpen(next);
    onOpenChange?.(next);
  };
  const controlled = controlledOpen !== undefined;
  const [busy, setBusy] = useState(false);
  const [activeTask, setActiveTask] = useState<string | null>(null);
  const [error, setError] = useState('');
  const [proposal, setProposal] = useState<AgentToolResponse | null>(null);
  const [operation, setOperation] = useState<string | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const generation = useRef(0);
  const pending = useRef<string | null>(null);

  const hasSelection =
    typeof selectionStart === 'number' &&
    typeof selectionEnd === 'number' &&
    Number.isFinite(selectionStart) &&
    Number.isFinite(selectionEnd) &&
    selectionEnd > selectionStart &&
    selectionStart >= 0 &&
    selectionEnd <= content.length;
  const selectionLength = hasSelection ? selectionEnd! - selectionStart! : 0;
  const selectionAllowed = hasSelection && selectionLength <= MAX_NOTE_CHARS;
  const wholeNoteAllowed = content.length <= MAX_NOTE_CHARS;
  const canGenerate = wholeNoteAllowed || selectionAllowed;
  const activeLabel = ACTION_LABELS[activeTask ?? ''] ?? (activeTask ? activeTask.replaceAll('_', ' ') : '');
  const limitMessage = !canGenerate
    ? content.length > MAX_NOTE_CHARS && hasSelection
      ? `The selected section is ${selectionLength.toLocaleString()} characters. Select a section of 40,000 characters or fewer in the editor first. Standard local tools remain available.`
      : 'Whole-note AI is unavailable at this size. Select a section of 40,000 characters or fewer in the editor first. Standard local tools remain available.'
    : '';

  useEffect(() => {
    generation.current++;
    setProposal(null);
    if (pending.current) void knowledge.agentApprove(pending.current, false).catch(() => {});
    pending.current = null;
  }, [path, content]);
  useEffect(() => () => {
    generation.current++;
    if (pending.current) void knowledge.agentApprove(pending.current, false).catch(() => {});
  }, []);
  useEffect(() => {
    if (!open) return;
    const previous = returnFocus?.isConnected
      ? returnFocus
      : (document.activeElement as HTMLElement | null);
    dialog.current?.showModal();
    return () => {
      dialog.current?.close();
      const target = previous?.isConnected
        ? previous
        : document.querySelector<HTMLElement>('[aria-label="Tools"]');
      target?.focus();
    };
  }, [open, returnFocus]);

  const generate = async (task: string) => {
    if (busy) return;
    const revision = generation.current;
    setActiveTask(task);
    setBusy(true); setError(''); setProposal(null);
    try {
      if (!canGenerate) throw new Error(limitMessage);
      if (pending.current) await knowledge.agentApprove(pending.current, false);
      pending.current = null;
      const selectionArgs =
        content.length > MAX_NOTE_CHARS && selectionAllowed
          ? { selectionStart, selectionEnd }
          : {};
      const request = () => invoke<AgentToolResponse>('prepare_ai_enhancement', {
        task,
        path,
        expectedContent: content,
        ...selectionArgs,
      });
      let result: AgentToolResponse;
      try { result = await request(); }
      catch (error) {
        if (!String(error).includes('SERVICE_UNAVAILABLE:') || !await requestServiceRecovery(task) || revision !== generation.current) throw error;
        result = await request();
      }
      if (revision !== generation.current) {
        if (result.approvalId) await knowledge.agentApprove(result.approvalId, false);
        throw new Error('CONFLICT: Note changed. Generate a fresh preview.');
      }
      pending.current = result.approvalId; setProposal(result);
    } catch (error) { setError(String(error)); }
    finally { setBusy(false); }
  };
  const lastMenuAction = useRef(0);
  useEffect(() => {
    if (!open || !initialAction || initialAction.nonce === lastMenuAction.current) return;
    lastMenuAction.current = initialAction.nonce;
    void generate(initialAction.type);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, initialAction?.nonce]);

  const close = () => {
    generation.current++; setOpen(false); setProposal(null); setActiveTask(null);
    if (pending.current) void knowledge.agentApprove(pending.current, false).catch(() => {});
    pending.current = null;
  };
  return <>
    {!controlled && (
      <button className="editor-btn" onClick={() => setOpen(true)}>AI tools</button>
    )}
    <dialog ref={dialog} className="runtime-dialog runtime-surface document-dialog" aria-labelledby="enhancement-title" onCancel={close}>
      <h2 id="enhancement-title">Optional AI enhancements{activeLabel ? ` · ${activeLabel}` : ''}</h2>
      <p>Save your note first. Each action uses its selected provider and privacy policy. Review the proposed changes before applying them. AI scan adds suggested tags and a category tag.</p>
      {limitMessage && <p>{limitMessage}</p>}
      {selectionAllowed && content.length > MAX_NOTE_CHARS && (
        <p className="runtime-helper" role="status">Using selected section · {selectionLength.toLocaleString()} characters.</p>
      )}
      <div className="runtime-actions">
        <button className="runtime-button" disabled={busy || !canGenerate} title={canGenerate ? 'Prepare AI link suggestions for review.' : 'Select a section of 40,000 characters or fewer to enable AI.'} onClick={() => void generate('LINK_SUGGEST')}>AI link suggestions</button>
        <button className="runtime-button" disabled={busy || !canGenerate} title={canGenerate ? 'Prepare AI formatting for review.' : 'Select a section of 40,000 characters or fewer to enable AI.'} onClick={() => void generate('FORMAT')}>AI formatting</button>
        <button className="runtime-button" disabled={busy || !canGenerate} title={canGenerate ? 'Prepare an AI scan for suggested tags and category.' : 'Select a section of 40,000 characters or fewer to enable AI.'} onClick={() => void generate('AI_SCAN')}>AI scan</button>
      </div>
      {busy && <p role="status">{activeLabel || 'Preparing'} · Preparing… Privacy approval may be waiting in Jobs.</p>}
      {error && <p className="runtime-error" role="alert">{error}</p>}
      {proposal && <><h3>{activeLabel || 'AI'} preview</h3><pre>{proposal.preview}</pre></>}
      <div className="runtime-actions">
        <button autoFocus className="runtime-button" onClick={close}>Close</button>
        {proposal?.approvalId && <button className="runtime-button runtime-primary" disabled={busy} onClick={async () => {
          setBusy(true); setError('');
          try { const result = await knowledge.agentApprove(proposal.approvalId!, true); pending.current = null; setProposal(null); setOperation(result.result?.operationId ?? null); await onChanged(); }
          catch (error) { setError(String(error)); setProposal(null); }
          finally { setBusy(false); }
        }}>Approve changes</button>}
        {operation && <button className="runtime-button" disabled={busy} onClick={async () => {
          setBusy(true); setError('');
          try { await knowledge.agentUndoOperation(operation); setOperation(null); await onChanged(); }
          catch (error) { setError(String(error)); }
          finally { setBusy(false); }
        }}>Undo AI changes</button>}
      </div>
    </dialog>
  </>;
}
