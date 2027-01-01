import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { ArrowLeft, ArrowRight, BookOpen, Grid2X2, Layers, Plus, Search, MoreHorizontal, ImagePlus, Pencil, Trash2 } from '../icons';
import type { Artifact, Collection } from '../../services/study';
import { PrismButton, PrismSearchField, PrismToolbar } from '../glisse';
import { StudyMenu } from './StudyMenu';
import { useContextMenu } from '../../services/contextMenuBus';
import { PerspectiveBook, type PerspectiveBookCoverStyle } from './PerspectiveBook';
import './notebook-library.css';

type LibraryMode = 'books' | 'cards' | 'grid';

/** "1 source" / "2 sources" — count-aware noun for notebook metadata. */
const pluralize = (count: number, singular: string, plural: string) =>
  `${count} ${count === 1 ? singular : plural}`;

const readMode = (storageKey: string): LibraryMode => {
  try {
    const stored = localStorage.getItem(storageKey);
    return stored === 'books' || stored === 'cards' || stored === 'grid' ? stored : 'books';
  } catch {
    return 'books';
  }
};

async function imageCover(file: File): Promise<string> {
  if (!['image/png', 'image/jpeg', 'image/webp'].includes(file.type) || file.size > 10 * 1024 * 1024) throw new Error('Choose a PNG, JPEG, or WebP image under 10 MB.');
  const bitmap = await createImageBitmap(file).catch(() => { throw new Error('This image could not be read. Choose a valid PNG, JPEG, or WebP image.'); });
  try {
    const scale = Math.min(1, 1200 / Math.max(bitmap.width, bitmap.height));
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(bitmap.width * scale)); canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const context = canvas.getContext('2d'); if (!context) throw new Error('Image processing is unavailable.');
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    const data = canvas.toDataURL('image/webp', .85);
    // WebKit may fall back to PNG when WebP encoding is unavailable.
    if (!/^data:image\/(webp|png);base64,/.test(data) || data.length > 2_800_000) throw new Error('This image is too large. Choose a smaller image.');
    return data;
  } finally { bitmap.close(); }
}
export function NotebookLibrary({ vaultPath, notebooks, materials, onOpen, onCreate, onRename, onDelete, onCover, busy = false }: {
  vaultPath: string; notebooks: Collection[]; materials: Artifact[]; onOpen: (id: string) => void; onCreate: () => void; onRename: (notebook: Collection) => Promise<void>; onDelete: (notebook: Collection) => Promise<void>; onCover: (notebook: Collection, cover: string) => Promise<void>; busy?: boolean;
}) {
  const [appearance, setAppearance] = useState(() => document.documentElement.className);
  useEffect(() => { const observer = new MutationObserver(() => setAppearance(document.documentElement.className)); observer.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] }); return () => observer.disconnect(); }, []);
  const industrial = appearance.includes('theme-industrial');
  const gloss = appearance.includes('theme-gloss');
  const archetype = industrial ? 'industrial' : 'gloss';
  const key = `prism.notebook.library.v2:${vaultPath}:${archetype}`;
  const [coverFor, setCoverFor] = useState<Collection | null>(null);
  const [coverError, setCoverError] = useState('');
  const [savingCover, setSavingCover] = useState(false);
  const coverDialog = useRef<HTMLDialogElement>(null);
  const returnFocus = useRef<HTMLElement | null>(null);
  const track = useRef<HTMLDivElement>(null);
  const restoreFocus = () => requestAnimationFrame(() => {
    const target = returnFocus.current;
    if (target?.isConnected && target.getClientRects().length) target.focus();
    else (track.current?.querySelector<HTMLElement>('[data-selected="true"] summary') ?? track.current?.querySelector<HTMLElement>('.notebook-cover__menu summary') ?? track.current?.querySelector<HTMLButtonElement>('.notebook-add-card'))?.focus();
  });
  const menuAction = async (target: HTMLElement, action: () => Promise<void>) => {
    returnFocus.current = target.closest('details')?.querySelector('summary') ?? null;
    try { await action(); } finally { restoreFocus(); }
  };
  useEffect(() => { if (coverFor) { setCoverError(''); coverDialog.current?.showModal(); return () => { coverDialog.current?.close(); restoreFocus(); }; } }, [coverFor]);
  const saveCover = async (value: string | File) => { if (!coverFor || savingCover) return; setSavingCover(true); setCoverError(''); try { await onCover(coverFor, typeof value === 'string' ? value : await imageCover(value)); setCoverFor(null); } catch (e) { setCoverError(String(e)); } finally { setSavingCover(false); } };
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState('');
  const [mode, setMode] = useState<LibraryMode>(() => readMode(key));
  const drag = useRef<{ x: number; y: number; moved: boolean } | null>(null);
  useEffect(() => { setMode(readMode(key)); }, [key]);
  const rows = notebooks.filter(n => n.title.toLocaleLowerCase().includes(query.toLocaleLowerCase()));
  const index = selected === '__new__' ? rows.length : Math.max(0, rows.findIndex(n => n.id === selected));
  const active = rows[index];
  // The add card is the third fan slot: it follows the selected cover and the
  // next one, and clamps there so it never slides off the shelf. When there are
  // fewer notebooks it moves closer, and selecting it centres it.
  const addDistance = Math.min(rows.length - index, 2);
  const select = (next: number) => { const i = Math.max(0, Math.min(rows.length, next)); setSelected(rows[i]?.id ?? '__new__'); };
  useEffect(() => {
    if (mode !== 'cards') return;
    const el = track.current;
    if (!el || getComputedStyle(el).overflowX !== 'auto') return;
    const selectedEl = el.querySelector<HTMLElement>('[data-selected="true"]');
    if (!selectedEl || index === 0) {
      const reset = () => { if (el.scrollLeft !== 0) el.scrollLeft = 0; };
      reset();
      requestAnimationFrame(reset);
      const timer = window.setTimeout(reset, 80);
      return () => window.clearTimeout(timer);
    }
    selectedEl.scrollIntoView({ block: 'nearest', inline: 'center', behavior: 'instant' });
  }, [selected, index, mode]);
  const changeMode = (value: LibraryMode) => { setMode(value); try { localStorage.setItem(key, value); } catch { /* in-memory preference still works */ } };
  const showCaption = mode === 'cards' || mode === 'books';
  useContextMenu('notebook', (event, target) => {
    if (!target) return null;
    const card = target.closest?.('[data-notebook-id]') as HTMLElement | null;
    if (!card) return null;
    const notebook = notebooks.find((entry) => entry.id === card.dataset.notebookId);
    if (!notebook) return 'suppress';
    return {
      ariaLabel: 'Notebook actions',
      items: [
        { kind: 'item', id: 'open-notebook', label: 'Open Notebook', icon: BookOpen, onSelect: () => onOpen(notebook.id) },
        { kind: 'separator', id: 'sep-open' },
        { kind: 'item', id: 'rename-notebook', label: 'Rename Notebook', icon: Pencil, onSelect: () => { void onRename(notebook); } },
        { kind: 'item', id: 'change-cover', label: 'Change Cover…', icon: ImagePlus, onSelect: () => { setCoverFor(notebook); } },
        { kind: 'separator', id: 'sep-danger' },
        { kind: 'item', id: 'delete-notebook', label: 'Delete Notebook', icon: Trash2, danger: true, onSelect: () => { void onDelete(notebook); } },
      ],
    };
  });
  return <section className={notebooks.length ? 'notebook-library' : 'notebook-library backdrop-open'} aria-label="Notebook library">
    <header className="notebook-library__header"><div><h1 className="ui-display"><BookOpen size={24} aria-hidden="true" /> <span>Notebooks</span></h1></div></header>
    <div className="notebook-library__controls"><label className="notebook-search">{!gloss && <Search size={17}/>}<PrismSearchField aria-label="Search notebooks" placeholder="Search notebooks…" value={query} onValueChange={setQuery}/></label><PrismToolbar aria-label="Library presentation" items={[[{label:'Books', icon:<BookOpen size={16} filled={mode === 'books'}/>, pressed:mode === 'books', onSelect:() => changeMode('books')},{label:'Cards', icon:<Layers size={16} filled={mode === 'cards'}/>, pressed:mode === 'cards', onSelect:() => changeMode('cards')},{label:'Grid', icon:<Grid2X2 size={16} filled={mode === 'grid'}/>, pressed:mode === 'grid', onSelect:() => changeMode('grid')}]]}/></div>
    {!rows.length && (query ? <p className="study-muted">No matching notebooks.</p> : <div className="study-empty"><h2 className="ui-display">Start your first notebook</h2><p className="study-muted">Add notes to begin.</p></div>)}
      <div ref={track} className={`notebook-covers notebook-covers--${mode}`} data-mode={mode} data-industrial={industrial} role="group" aria-label="Notebook covers" tabIndex={mode === 'grid' ? -1 : 0}
        onKeyDown={e => { if (mode === 'grid' || e.target !== e.currentTarget) return; if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') { e.preventDefault(); select(index + (e.key === 'ArrowRight' ? 1 : -1)); } if (e.key === 'Enter' && e.target === e.currentTarget) active ? onOpen(active.id) : onCreate(); }}
        onPointerDown={e => { if ((e.target as HTMLElement).closest('details')) return; if (mode === 'cards') drag.current = { x: e.clientX, y: e.clientY, moved: false }; }}
        onPointerMove={e => { if (!drag.current) return; if (Math.abs(e.clientX - drag.current.x) > 12 && Math.abs(e.clientX - drag.current.x) > Math.abs(e.clientY - drag.current.y)) drag.current.moved = true; }}
        onPointerUp={e => { const start = drag.current; if (start?.moved) { select(index + Math.round((start.x - e.clientX) / 120 || (start.x > e.clientX ? 1 : -1))); e.preventDefault(); } setTimeout(() => { drag.current = null; }, 0); }} onPointerCancel={() => { drag.current = null; }}>
        {rows.map((notebook, i) => { const distance = i - index; const count = materials.filter(a => a.collectionId === notebook.id).length; const cover = notebook.cover ?? 'accent'; const coverIsImage = /^data:image\/(webp|png);base64,/.test(cover); const offstage = !industrial && mode === 'cards' && Math.abs(distance) > 1; const hue = (i * 53 + 198) % 360; const coverStyle: PerspectiveBookCoverStyle = coverIsImage ? 'image' : cover === 'black' || cover === 'grey' ? cover : 'accent'; return <article key={notebook.id} data-notebook-id={notebook.id} className={`notebook-cover${mode === 'books' ? ' notebook-cover--book' : ''}`} data-selected={i === index} data-offstage={offstage || undefined} style={{ '--cover-distance': distance, '--cover-depth': Math.abs(distance), '--cover-hue': hue, zIndex: rows.length + 1 - Math.abs(distance) } as CSSProperties}>
          {mode === 'books' ? <>
            <PerspectiveBook className="notebook-book" size="default" textured={!coverIsImage} coverStyle={coverStyle} coverImage={coverIsImage ? cover : undefined} hue={hue}>
              <span className="notebook-cover__art notebook-book__art" data-cover={coverIsImage ? 'image' : cover} aria-hidden="true">{!coverIsImage && <BookOpen size={18}/>}</span>
              <span className="notebook-cover__number">{String(i + 1).padStart(2, '0')}</span>
              <span className="notebook-cover__caption notebook-book__caption"><strong>{notebook.title}</strong><small>{pluralize(notebook.sourceIds.length, 'source', 'sources')} · {pluralize(count, 'material', 'materials')}</small></span>
            </PerspectiveBook>
            <button type="button" className="notebook-cover__open notebook-cover__open--overlay" tabIndex={i === index ? 0 : -1} aria-label={`${notebook.title}, ${pluralize(notebook.sourceIds.length, 'source', 'sources')}, ${pluralize(count, 'material', 'materials')}`} onClick={() => onOpen(notebook.id)} />
          </> : <button className="notebook-cover__open" tabIndex={mode === 'grid' || i === index ? 0 : -1} aria-label={`${notebook.title}, ${pluralize(notebook.sourceIds.length, 'source', 'sources')}, ${pluralize(count, 'material', 'materials')}`} onClick={() => { if (drag.current?.moved) return; if (mode === 'grid' || i === index) onOpen(notebook.id); else setSelected(notebook.id); }}>
            <span className="notebook-cover__art" data-cover={coverIsImage ? 'image' : cover} aria-hidden="true">{coverIsImage ? <img src={cover} alt=""/> : <BookOpen size={40}/>}<span className="notebook-cover__number">{String(i + 1).padStart(2, '0')}</span></span><span className="notebook-cover__caption"><strong>{notebook.title}</strong><small>{pluralize(notebook.sourceIds.length, 'source', 'sources')} · {pluralize(count, 'material', 'materials')}</small></span>
          </button>}
          <StudyMenu
            className="notebook-cover__menu"
            label={`Options for ${notebook.title}`}
            icon={<MoreHorizontal size={20} />}
            placement="above"
            summaryTabIndex={mode === 'grid' || i === index ? 0 : -1}
            onOpenChange={(open) => { if (open) setSelected(notebook.id); }}
          >
            <PrismButton disabled={busy} onClick={e => void menuAction(e.currentTarget, () => onRename(notebook))}>Rename</PrismButton>
            <PrismButton disabled={busy} onClick={() => { returnFocus.current = null; setCoverFor(notebook); }}>Choose cover image</PrismButton>
            <PrismButton disabled={busy} onClick={e => void menuAction(e.currentTarget, () => onDelete(notebook))}>Delete notebook</PrismButton>
          </StudyMenu>
        </article>; })}
        <button className="notebook-add-card" disabled={busy} data-selected={index === rows.length} style={{ '--cover-distance': addDistance, '--cover-depth': Math.abs(addDistance), '--add-gap': addDistance === 0 ? '0px' : undefined, '--add-tilt': addDistance === 0 ? '0deg' : undefined, '--add-depth': addDistance === 0 ? 0 : undefined, zIndex: rows.length + 2 } as CSSProperties} tabIndex={0} onClick={() => { if (drag.current?.moved) return; onCreate(); }}><Plus size={32}/><strong>Add notebook</strong></button>
      </div>
      {showCaption && <footer className="notebook-library__caption"><PrismButton aria-label="Previous notebook" disabled={index === 0} onClick={() => select(index - 1)} icon={<ArrowLeft size={18}/>} /><div><h2>{active?.title ?? 'Add notebook'}</h2><p className="study-muted">{active ? `${pluralize(active.sourceIds.length, 'source', 'sources')} · ${pluralize(materials.filter(a => a.collectionId === active.id).length, 'material', 'materials')}` : 'Pick sources to begin.'}</p>{active && <PrismButton onClick={() => onOpen(active.id)} icon={<ArrowRight size={15}/>}>Open notebook</PrismButton>}</div><PrismButton aria-label="Next notebook" disabled={index === rows.length} onClick={() => select(index + 1)} icon={<ArrowRight size={18}/>} /></footer>}
      <dialog ref={coverDialog} className="study-generation-dialog notebook-cover-dialog" aria-labelledby="notebook-cover-title" onCancel={e => { if (savingCover) e.preventDefault(); else setCoverFor(null); }}>
        <h2 id="notebook-cover-title">Notebook cover</h2><p className="study-muted">Choose a cover for {coverFor?.title}.</p>
        <div className="notebook-cover-choices">{['accent', 'black', 'grey'].map(value => <PrismButton key={value} disabled={savingCover} aria-pressed={(coverFor?.cover ?? 'accent') === value} onClick={() => void saveCover(value)}>{value === 'accent' ? 'Accent colour' : value === 'black' ? 'Black' : 'Grey'}</PrismButton>)}</div>
        <label className="study-field"><span><ImagePlus size={16}/> Choose image</span><input type="file" aria-label="Cover image" accept="image/png,image/jpeg,image/webp" disabled={savingCover} onChange={e => { const file = e.target.files?.[0]; e.target.value = ''; if (file) void saveCover(file); }}/></label>
        <p className="study-muted">PNG, JPEG or WebP · up to 10 MB.</p>
        {coverError && <p role="alert">{coverError}</p>}{savingCover && <p role="status">Saving cover…</p>}
        <PrismButton disabled={savingCover} onClick={() => setCoverFor(null)}>Cancel</PrismButton>
      </dialog>
  </section>;
}
