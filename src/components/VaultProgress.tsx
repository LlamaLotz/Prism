import { PrismSpinner } from './glisse';
import { useBackgroundProgress } from '../services/backgroundProgress';

/** What the backend is busy with, at the foot of the sidebar. */
export function VaultProgress({ onRetry }: { onRetry?: () => void }) {
  const indexing = useBackgroundProgress((progress) => progress.indexing);
  const embeddingProgress = useBackgroundProgress((progress) => progress.embedding);
  const indexMaintenanceProgress = useBackgroundProgress((progress) => progress.maintenance);
  return (
    <>
      {/* Streaming vault index progress / failure status */}
      {indexing && (indexing.active || indexing.error) && (
        <div
          className="sidebar-index-status"
          data-sidebar-index-status=""
          data-sidebar-index-phase={indexing.phase}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {indexing.error ? (
              <>
                <span
                  className="sidebar-index-status__error"
                  title={`Index failed: ${indexing.error}`}
                >
                  Index failed: {indexing.error}
                </span>
                <button type="button" className="sidebar-index-status__retry" onClick={onRetry}>Retry</button>
              </>
            ) : (
              <>
                <PrismSpinner size="sm" />
                <span className="sidebar-index-status__text">
                  {indexing.phase === 'scanning'
                    ? 'Scanning vault…'
                    : indexing.phase === 'cleaning'
                      ? 'Finalizing index…'
                      : indexing.phase === 'linking'
                        ? `Linking notes… ${indexing.processed.toLocaleString()} / ${indexing.total.toLocaleString()}`
                        : `Indexing notes… ${indexing.processed.toLocaleString()}${indexing.total ? ` / ${indexing.total.toLocaleString()}` : ''}`}
                </span>
              </>
            )}
          </div>
          {indexing.active && indexing.phase === 'indexing' && indexing.total > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span style={{ width: `${Math.min(100, Math.round((indexing.processed / indexing.total) * 100))}%` }} />
            </div>
          )}
        </div>
      )}

      {/* Background embedding progress (keeps running after the splash) */}
      {embeddingProgress && embeddingProgress.state !== 'idle' && (
        <div
          className="sidebar-index-status"
          data-embedding-progress={embeddingProgress.state}
          data-embedded-notes={embeddingProgress.embeddedNotes}
          data-total-notes={embeddingProgress.totalNotes}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {embeddingProgress.state === 'running' && <PrismSpinner size="sm" />}
            <span className="sidebar-index-status__text">
              {embeddingProgress.state === 'running'
                ? `Embedding notes… ${embeddingProgress.embeddedNotes.toLocaleString()} / ${embeddingProgress.totalNotes.toLocaleString()}${
                    embeddingProgress.noteSectionsTotal && embeddingProgress.noteSectionsDone != null
                      ? ` (section ${embeddingProgress.noteSectionsDone.toLocaleString()} / ${embeddingProgress.noteSectionsTotal.toLocaleString()})`
                      : ''
                  }${embeddingProgress.failedNotes ? ` · ${embeddingProgress.failedNotes} failed` : ''}`
                : embeddingProgress.state === 'paused'
                  ? `Embeddings paused${embeddingProgress.reason ? `: ${embeddingProgress.reason}` : ''}`
                  : `Embeddings unavailable${embeddingProgress.reason ? `: ${embeddingProgress.reason}` : ''}`}
            </span>
          </div>
          {embeddingProgress.state === 'running' && embeddingProgress.totalNotes > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span
                style={{
                  width: `${Math.min(100, Math.round((embeddingProgress.embeddedNotes / embeddingProgress.totalNotes) * 100))}%`,
                }}
              />
            </div>
          )}
        </div>
      )}

      {/* Index maintenance progress (deferred indexes, backfills, reconciliation) */}
      {indexMaintenanceProgress && indexMaintenanceProgress.state !== 'done' && (
        <div
          className="sidebar-index-status"
          data-index-maintenance-progress={indexMaintenanceProgress.state}
          data-stage={indexMaintenanceProgress.stage}
          data-done={indexMaintenanceProgress.done}
          data-total={indexMaintenanceProgress.total}
          role="status"
          aria-live="polite"
        >
          <div className="sidebar-index-status__row">
            {indexMaintenanceProgress.state === 'running' && <PrismSpinner size="sm" />}
            <span className="sidebar-index-status__text">
              {indexMaintenanceProgress.state === 'failed'
                ? `Index maintenance failed (${indexMaintenanceProgress.stage})${indexMaintenanceProgress.message ? `: ${indexMaintenanceProgress.message}` : ''}`
                : `Index maintenance · ${indexMaintenanceProgress.stage} ${indexMaintenanceProgress.done.toLocaleString()} / ${indexMaintenanceProgress.total.toLocaleString()}`}
            </span>
          </div>
          {indexMaintenanceProgress.state === 'running' && indexMaintenanceProgress.total > 0 && (
            <div className="sidebar-index-status__bar" aria-hidden="true">
              <span
                style={{
                  width: `${Math.min(100, Math.round((indexMaintenanceProgress.done / indexMaintenanceProgress.total) * 100))}%`,
                }}
              />
            </div>
          )}
        </div>
      )}
    </>
  );
}
