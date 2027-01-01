import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { deleteTrashItem, emptyTrash, listTrash, restoreTrashItem, type TrashItem } from '../services/trash';
import { toast } from '../services/toast';
import { createErrorDetails } from '../utils/errors';
import { useDialog } from './DialogProvider';

const BUTTON = 'gloss-text-button text-xs font-medium px-3 py-1.5 rounded-lg border transition-colors disabled:opacity-50';
const PLAIN = `${BUTTON} bg-slate-800 hover:bg-slate-700 text-slate-200 border-slate-700`;
const DANGER = `${BUTTON} bg-transparent hover:bg-red-500/10 text-red-500 border-red-500/40`;

const formatSize = (bytes: number): string => {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
};

const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });

const describe = (item: TrashItem): string => {
  const slash = item.originalPath.lastIndexOf('/');
  const parts = [
    slash < 0 ? 'Top of the vault' : `In ${item.originalPath.slice(0, slash)}`,
    `Deleted ${when.format(item.deletedAt * 1000)}`,
    formatSize(item.size),
  ];
  if (item.kind === 'folder') parts.unshift(`Folder with ${item.noteCount} note${item.noteCount === 1 ? '' : 's'}`);
  return parts.join(' · ');
};

const message = (error: unknown, fallback: string) => createErrorDetails(error, fallback).human;

/** Settings > Vault: the deleted notes and folders of the open vault. */
export function RecentlyDeleted() {
  const { confirm } = useDialog();
  /** `null` while the first load runs. */
  const [items, setItems] = useState<TrashItem[] | null>(null);
  const [loadError, setLoadError] = useState('');
  const [busy, setBusy] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const list = useRef<HTMLUListElement>(null);
  /** The one row whose buttons Tab reaches; the arrow keys move between rows. */
  const [active, setActive] = useState(0);
  const tabRow = Math.min(active, (items?.length ?? 1) - 1);
  /** The row that takes focus once the one acted on is gone. */
  const focusRow = useRef<number | null>(null);

  const load = useCallback(async () => {
    setLoadError('');
    // The web preview has no vault to ask.
    if (!('__TAURI_INTERNALS__' in window)) {
      setItems([]);
      return;
    }
    try {
      setItems((await listTrash()) ?? []);
    } catch (error) {
      setLoadError(message(error, 'Recently deleted could not be read.'));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    const row = focusRow.current;
    if (row === null || busy) return;
    focusRow.current = null;
    const rows = list.current?.children;
    const next = rows?.[Math.min(row, rows.length - 1)]?.querySelector('button');
    (next ?? heading.current)?.focus();
  }, [items, busy]);

  const act = async (row: number, change: () => Promise<unknown>, failed: string) => {
    setBusy(true);
    try {
      await change();
    } catch (error) {
      toast.error(message(error, failed), { key: 'trash-error', title: 'Recently deleted' });
    }
    focusRow.current = row;
    await load();
    setBusy(false);
  };

  const restore = (item: TrashItem, row: number) =>
    act(
      row,
      async () => {
        const back = await restoreTrashItem(item.id);
        toast.success(`Restored “${back.title}”.`, { key: 'trash-restored' });
      },
      'Could not restore it.',
    );

  const remove = async (item: TrashItem, row: number) => {
    const ok = await confirm(`Delete "${item.title}" for good?\n\nIt cannot be restored after this.`, {
      title: 'Delete for good',
      confirmLabel: 'Delete for good',
      danger: true,
    });
    if (ok) await act(row, () => deleteTrashItem(item.id), 'Could not delete it.');
  };

  const empty = async () => {
    const count = items?.length ?? 0;
    const ok = await confirm(
      `Delete ${count === 1 ? 'the 1 item' : `all ${count} items`} in Recently deleted for good?\n\nThey cannot be restored after this.`,
      { title: 'Empty Recently deleted', confirmLabel: 'Empty', danger: true },
    );
    if (ok) await act(0, emptyTrash, 'Could not empty Recently deleted.');
  };

  const moveFocus = (event: KeyboardEvent<HTMLUListElement>) => {
    const rows = [...(list.current?.children ?? [])];
    const row = rows.findIndex((entry) => entry.contains(event.target as Node));
    if (row < 0 || event.altKey || event.ctrlKey || event.metaKey) return;
    const buttons = (index: number) => [...rows[index].querySelectorAll('button')];
    const column = buttons(row).indexOf(event.target as HTMLButtonElement);
    const to = { ArrowUp: row - 1, ArrowDown: row + 1, Home: 0, End: rows.length - 1 }[event.key];
    const side = { ArrowLeft: column - 1, ArrowRight: column + 1 }[event.key];
    const next = to !== undefined ? rows[to] && buttons(to)[column] : side !== undefined ? buttons(row)[side] : undefined;
    if (to === undefined && side === undefined) return;
    event.preventDefault();
    next?.focus();
  };

  return (
    <section aria-labelledby="recently-deleted-title" className="mt-5 rounded-xl border border-slate-800 bg-slate-900/40 p-5">
      <div className="flex items-start justify-between gap-4 mb-3">
        <div>
          <h3 id="recently-deleted-title" ref={heading} tabIndex={-1} className="text-sm font-medium text-slate-300">
            Recently deleted
          </h3>
          <p className="text-xs text-slate-500 mt-1">
            Deleted notes and folders stay here for 30 days. Older ones are removed when the vault is opened.
          </p>
        </div>
        {!!items?.length && (
          <button type="button" className={DANGER} disabled={busy} onClick={() => void empty()}>
            Empty
          </button>
        )}
      </div>
      {loadError ? (
        <div role="alert" className="flex items-center justify-between gap-3 text-xs text-slate-300">
          <span>{loadError}</span>
          <button type="button" className={PLAIN} onClick={() => void load()}>
            Try again
          </button>
        </div>
      ) : items === null ? (
        <p role="status" className="text-xs text-slate-500">Loading...</p>
      ) : items.length === 0 ? (
        <p className="text-xs text-slate-500">Nothing here.</p>
      ) : (
        <ul ref={list} aria-label="Recently deleted items" onKeyDown={moveFocus} className="max-h-80 overflow-y-auto divide-y divide-slate-800">
          {items.map((item, row) => (
            <li
              key={item.id}
              onFocus={() => setActive(row)}
              className="flex flex-wrap items-center justify-between gap-2 py-2 pr-1"
              style={{ contentVisibility: 'auto', containIntrinsicSize: 'auto 52px' }}
            >
              <div className="min-w-0 flex-1 basis-48">
                <div className="text-sm text-slate-200 truncate" title={item.originalPath}>{item.title}</div>
                <div className="text-xs text-slate-500 break-words">{describe(item)}</div>
              </div>
              <div className="flex gap-2">
                <button
                  type="button"
                  className={PLAIN}
                  tabIndex={row === tabRow ? 0 : -1}
                  disabled={busy}
                  aria-label={`Restore ${item.title}`}
                  onClick={() => void restore(item, row)}
                >
                  Restore
                </button>
                <button
                  type="button"
                  className={DANGER}
                  tabIndex={row === tabRow ? 0 : -1}
                  disabled={busy}
                  aria-label={`Delete ${item.title} for good`}
                  onClick={() => void remove(item, row)}
                >
                  Delete for good
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
