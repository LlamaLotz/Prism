import React, { useEffect, useRef, useState } from 'react';
import { CheckCircle2, FolderOpen, File, AlertTriangle, Layers } from './icons';
import { listen } from '@tauri-apps/api/event';
import { documents, type BatchCommitResult, type BatchPrepareResult } from '../services/documents';
import { toast } from '../services/toast';
import { PrismButton, PrismModal, useGlisseTheme } from './glisse';

type BatchPhase = 'idle' | 'committing' | 'committed' | 'error';
const isVisionWarning = (warning: string) => /vision|visual|degrad|qwen|ocr_and_vision/i.test(warning);
interface DocumentImportProgress {
  id: string;
  batchId: string | null;
  phase: 'verifying' | 'publishing' | 'done' | 'error';
  completed: number;
  total: number;
  title?: string;
}

interface BatchImportReviewProps {
  batch: BatchPrepareResult | null;
  onClose: () => void;
  onReview: (id: string) => void;
  onPublished: () => void;
}

export const BatchImportReview: React.FC<BatchImportReviewProps> = ({
  batch,
  onClose,
  onReview,
  onPublished,
}) => {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const actionsRef = useRef<HTMLDivElement | null>(null);
  const commitRef = useRef<() => Promise<void>>(async () => {});
  const canCommitRef = useRef(false);
  const gloss = useGlisseTheme().active;
  const [phase, setPhase] = useState<BatchPhase>('idle');
  const [progress, setProgress] = useState<DocumentImportProgress | null>(null);
  const [result, setResult] = useState<BatchCommitResult | null>(null);
  const [error, setError] = useState('');
  const [imported, setImported] = useState<string[]>([]);

  useEffect(() => {
    if (!batch) return;
    setPhase('idle');
    setProgress(null);
    setResult(null);
    setError('');
    setImported([]);
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) dialog.showModal();
    if (dialog?.open) dialog.focus();
    else bodyRef.current?.focus();
    return () => {
      if (dialog?.isConnected && dialog.open) dialog.close();
    };
  }, [batch]);

  // Enter commits when the review surface has focus (outside inputs and
  // secondary controls); Ctrl/Cmd+Enter commits from anywhere in the modal.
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

  useEffect(() => {
    if (!batch || phase !== 'committing') return;
    let unlisten: (() => void) | undefined;
    void listen<DocumentImportProgress>('document-import-progress', (event) => {
      if (event.payload.batchId === batch.batchId) setProgress(event.payload);
    }).then((stop) => { unlisten = stop; }).catch(() => {});
    return () => { unlisten?.(); };
  }, [batch, phase]);

  if (!batch) {
    canCommitRef.current = false;
    commitRef.current = async () => {};
    return null;
  }

  const committing = phase === 'committing';
  const committed = phase === 'committed';
  const ready = batch.imports.filter((item) => !imported.includes(item.id)).length;
  const canCommitAll = !committing && ready > 0;
  const metaLine = `${ready} ${ready === 1 ? 'note' : 'notes'} ready` +
    (batch.skipped.length ? ` · ${batch.skipped.length} skipped` : '') +
    (batch.failures.length ? ` · ${batch.failures.length} failed` : '');

  const commitAll = async () => {
    if (committing) return;
    const readyCount = ready;
    setPhase('committing');
    setProgress(null);
    setError('');
    try {
      const outcome = await documents.commitBatch(batch.batchId);
      setResult(outcome);
      setImported((current) => [...new Set([...current, ...outcome.committed])]);
      if (outcome.committed.length > 0) onPublished();
      const fullSuccess = outcome.failed.length === 0 && outcome.skipped.length === 0 && outcome.committed.length === readyCount;
      const summary = `Imported ${outcome.committed.length} ${outcome.committed.length === 1 ? 'note' : 'notes'}` +
        (outcome.skipped.length ? ` · skipped ${outcome.skipped.length}` : '') +
        (outcome.failed.length ? ` · failed ${outcome.failed.length}` : '') + '.';
      if (outcome.failed.length > 0) toast.error(summary, { key: 'batch-import', title: 'Batch import finished with errors' });
      else if (outcome.skipped.length > 0) toast.warning(summary, { key: 'batch-import', title: 'Batch import finished' });
      else toast.success(summary, { key: 'batch-import' });
      setPhase('committed');
      if (fullSuccess) onClose();
    } catch (err) {
      const message = String(err);
      setError(message);
      toast.error(message, { key: 'batch-import', title: 'Batch import failed' });
      setPhase('error');
    }
  };
  commitRef.current = commitAll;
  canCommitRef.current = canCommitAll;

  const body = (
    <div ref={bodyRef} tabIndex={-1} data-review-surface className="document-import-review-body batch-import-review-body">
      <p id="batch-review-description" className="import-review-meta">{metaLine}</p>

      {committing && (
        <p role="status" aria-live="polite" className="runtime-local">
          {progress
            ? `Importing ${Math.max(progress.completed, 0)} of ${progress.total}${progress.title ? ` · ${progress.title}` : ''}`
            : 'Importing…'}
        </p>
      )}
      {error && <p className="runtime-error" role="alert">{error}</p>}

      {batch.failures.length > 0 && (
        <details className="batch-import-details" open>
          <summary>Files that could not be prepared ({batch.failures.length})</summary>
          <ul>
            {batch.failures.map((failure) => (
              <li key={`${failure.source}:${failure.error}`}>
                <strong>{failure.source}</strong> — {failure.error}
              </li>
            ))}
          </ul>
        </details>
      )}

      {batch.skipped.length > 0 && (
        <details className="batch-import-details">
          <summary>Skipped files ({batch.skipped.length})</summary>
          <ul>
            {batch.skipped.map((failure) => (
              <li key={`${failure.source}:${failure.error}`}>
                <strong>{failure.source}</strong> — {failure.error}
              </li>
            ))}
          </ul>
        </details>
      )}

      <div className="batch-import-list">
        {batch.imports.map((item) => {
          const isImported = imported.includes(item.id);
          return (
            <article className="runtime-job" key={item.id}>
              <div className="batch-import-row">
                {item.source.includes('/') || item.source.includes('\\') ? (
                  <FolderOpen className="w-4 h-4 batch-import-icon shrink-0" aria-hidden="true" />
                ) : (
                  <File className="w-4 h-4 batch-import-icon shrink-0" aria-hidden="true" />
                )}
                <div className="min-w-0 flex-1">
                  <strong>{item.title}</strong>
                  <p className="batch-import-destination">
                    {item.destination}.md{item.cached ? ' · cached' : ''}
                  </p>
                  <p className="batch-import-source" title={item.source}>
                    {item.source}
                  </p>
                  {(item.warnings ?? []).map((warning, index) => (
                    <p
                      key={`${item.id}:warning:${index}`}
                      className={isVisionWarning(warning) ? 'vision-degradation-note' : 'batch-import-warning'}
                      role="status"
                    >
                      {isVisionWarning(warning) ? <AlertTriangle className="w-3.5 h-3.5" aria-hidden="true" /> : null}
                      <span>{warning}</span>
                    </p>
                  ))}
                </div>
                {isImported ? (
                  <span className="batch-import-status is-done">
                    <CheckCircle2 className="w-3.5 h-3.5" filled /> imported
                  </span>
                ) : (
                  <button
                    className="runtime-button"
                    disabled={committing}
                    onClick={() => onReview(item.id)}
                  >
                    Review
                  </button>
                )}
              </div>
            </article>
          );
        })}
      </div>

      {result && (result.skipped.length > 0 || result.failed.length > 0) && (
        <div className="runtime-local">
          <p role="status">
            Committed {result.committed.length} {result.committed.length === 1 ? 'import' : 'imports'}.
            {result.skipped.length ? ` Skipped ${result.skipped.length}.` : ''}
            {result.failed.length ? ` Failed ${result.failed.length}.` : ''}
          </p>
          {result.skipped.length > 0 && (
            <ul>
              {result.skipped.map((item) => (
                <li key={`${item.source}:${item.error}`}>
                  {item.source} — {item.error}
                </li>
              ))}
            </ul>
          )}
          {result.failed.length > 0 && (
            <ul>
              {result.failed.map((item) => (
                <li key={`${item.source}:${item.error}`}>
                  {item.source} — {item.error}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );

  const actions = (
    <div ref={actionsRef} className="runtime-actions document-dialog-actions document-import-review-footer">
      {gloss
        ? <PrismButton id="batch-review-cancel" disabled={committing} onClick={onClose}>Cancel</PrismButton>
        : <button id="batch-review-cancel" className="runtime-button" disabled={committing} onClick={onClose}>Cancel</button>}
      {gloss
        ? <PrismButton variant="filled" disabled={!canCommitAll} onClick={() => void commitAll()}>{committing ? 'Committing…' : 'Confirm all'} <kbd aria-hidden="true" className="import-keycap">↵</kbd></PrismButton>
        : <button className="runtime-button runtime-primary" disabled={!canCommitAll} onClick={() => void commitAll()}>{committing ? 'Committing…' : 'Confirm all'} <kbd aria-hidden="true" className="import-keycap">↵</kbd></button>}
    </div>
  );

  if (gloss) {
    return <PrismModal
      open
      onOpenChange={open => { if (!open && !committing) onClose(); }}
      dismissible={!committing}
      aria-label="Review batch import"
      title={<><Layers size={16} aria-hidden="true" /> <span>Review batch import</span></>}
      className="batch-import-dialog"
      footer={actions}
    >
      {body}
    </PrismModal>;
  }
  return (
    <dialog
      ref={dialogRef}
      tabIndex={-1}
      className="runtime-dialog runtime-surface document-dialog batch-import-dialog document-import-review"
      aria-labelledby="batch-review-title"
      aria-describedby="batch-review-description"
      aria-busy={committing || undefined}
      onCancel={(event) => {
        event.preventDefault();
        if (!committing) onClose();
      }}
    >
      <header className="runtime-heading">
        <h2 id="batch-review-title"><Layers size={16} aria-hidden="true" /> <span>Review batch import</span></h2>
      </header>
      {body}
      {actions}
    </dialog>
  );
};
