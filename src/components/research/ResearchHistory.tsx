import type { ResearchSummary } from '../../types';
import { MoreHorizontal } from '../icons';
import { StudyMenu } from '../study/StudyMenu';
import { ResearchMenuItems } from './ResearchMenuItems';
import { PrismButton } from '../glisse';
import { formatWhen, isRunning, plural } from './researchModel';

export function ResearchHistory({ rows, onOpen, onDelete }: {
  rows: ResearchSummary[];
  onOpen: (row: ResearchSummary) => void;
  onDelete: (row: ResearchSummary) => void;
}) {
  if (!rows.length) return null;
  return <section className="research-history" aria-label="Recent research">
    <h4>Recent research</h4>
    <ul>
      {rows.map((row) => <li key={row.sessionId}>
        <button type="button" className="research-history__open" onClick={() => onOpen(row)}>
          <span>{row.query}</span>
          <small>{[
            formatWhen(row.created),
            `${plural(row.stats?.found ?? 0, 'page')} found`,
            isRunning(row.status) ? 'Running' : row.status === 'failed' ? 'Failed' : row.status === 'cancelled' ? 'Stopped' : '',
          ].filter(Boolean).join(' · ')}</small>
        </button>
        <StudyMenu label={`Actions for ${row.query}`} icon={<MoreHorizontal size={16} aria-hidden="true" />}>
          <ResearchMenuItems><PrismButton type="button" role="menuitem" onClick={() => onDelete(row)}>Delete</PrismButton></ResearchMenuItems>
        </StudyMenu>
      </li>)}
    </ul>
  </section>;
}
