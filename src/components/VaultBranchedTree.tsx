import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  ChevronRight,
  Edit3,
  FileText,
  Folder,
  FolderMinus,
  FolderOpen,
  MoreHorizontal,
  Pencil,
  Trash2,
} from './icons';
import type { NoteFile } from '../types';
import { SourceChooserCheckbox } from './SourceChooserCheckbox';
import { normalizeNoteSourceId, normalizeSourceId, normalizeSourcePath } from '../utils/sourcePaths';
import {
  folderHasChildren as vaultFolderHasChildren,
  folderItemCount,
  formatItemCount,
  type VaultFolderNode,
} from '../utils/vaultTree';
import './VaultBranchedTree.css';

/** The folder shape built by Sidebar's `buildVaultFolderTree`. */
export type { VaultFolderNode } from '../utils/vaultTree';

type VaultRow =
  | { kind: 'note'; key: string; note: NoteFile }
  | { kind: 'folder'; key: string; folder: VaultFolderNode };

type VaultFlatRow =
  | { kind: 'note'; key: string; note: NoteFile; depth: number }
  | { kind: 'folder'; key: string; folder: VaultFolderNode; depth: number }
  | { kind: 'load-more'; key: string; folder: VaultFolderNode; depth: number };

const VB_VIRTUAL_THRESHOLD = 250;
const VB_VIRTUAL_ROW_HEIGHT = 34;
const VB_VIRTUAL_OVERSCAN = 20;

interface TreeHandlers {
  activeNote: NoteFile | null;
  /** Every ancestor folder of the active note, as vault-relative paths. */
  activeFolderPaths: ReadonlySet<string>;
  collapsed: ReadonlySet<string>;
  draggingPath: string | null;
  dragOverFolder: string | null;
  suppressClickRef: React.RefObject<boolean>;
  onToggleFolder: (path: string) => void;
  onSelectFolder?: (path: string) => void;
  onSelectNote: (note: NoteFile) => void;
  onOpenNote: (note: NoteFile) => void;
  onNoteMenu: (note: NoteFile, trigger: HTMLButtonElement) => void;
  onDeleteFolder: (path: string) => void;
  onDeleteNote: (note: NoteFile) => void;
  onRenameNote: (note: NoteFile) => void;
  startPointerDrag: (
    event: React.PointerEvent,
    item: { type: 'note' | 'folder'; path: string },
    note?: NoteFile,
  ) => void;
  /** Notebook source chooser: checkboxes and folder mixed state. */
  sourceChooserMode?: boolean;
  selectedSourceIds?: ReadonlySet<string>;
  sourceIdByPath?: ReadonlyMap<string, string>;
  selectedSourcePaths?: ReadonlySet<string>;
  onToggleNoteSource?: (notePathOrId: string, checked: boolean) => void;
  isNoteSourceSelected?: (note: NoteFile) => boolean;
  folderSourceState?: (folder: VaultFolderNode) => { checked: boolean; indeterminate: boolean; disabled: boolean };
  onToggleFolderSources?: (folder: VaultFolderNode, checked: boolean) => void;
  /** Normalized vault-relative paths of notes cited outside the selection. */
  highlightedSourcePaths?: ReadonlySet<string>;
  /** Next note page offset per folder (`null` = final page). */
  folderNextOffsets?: ReadonlyMap<string, number | null> | null;
  /** Folders currently fetching a lazy note page. */
  folderLoading?: ReadonlySet<string> | null;
  /** Called when a folder expands; the app lazily fetches its direct notes. */
  onExpandFolder?: (relativePath: string) => void;
  /** Called when the "Load more…" sentinel needs the next note page. */
  onLoadMoreNotes?: (relativePath: string, offset: number) => void;
}

interface VaultBranchedTreeProps extends Omit<TreeHandlers, 'activeFolderPaths'> {
  rootNotes: NoteFile[];
  folders: VaultFolderNode[];
}

const ROW_HEIGHT = 30;
const INDENT = 18;
const TRUNK = 3;
const RADIUS = 7;

function folderHasChildren(folder: VaultFolderNode): boolean {
  return vaultFolderHasChildren(folder);
}

function countNotes(folder: VaultFolderNode): number {
  return folderItemCount(folder);
}

/** Flattens the expanded branched tree for the virtualized >250-row window. */
function flattenBranchedRows(
  rootNotes: NoteFile[],
  folders: VaultFolderNode[],
  collapsed: ReadonlySet<string>,
  folderNextOffsets?: ReadonlyMap<string, number | null> | null,
): VaultFlatRow[] {
  const rows: VaultFlatRow[] = [];

  function walk(folder: VaultFolderNode, depth: number) {
    for (const note of folder.notes) {
      rows.push({ kind: 'note', key: `note:${note.path}`, note, depth });
    }
    for (const child of folder.children) {
      rows.push({
        kind: 'folder',
        key: `folder:${child.relativePath}`,
        folder: child,
        depth,
      });
      if (!collapsed.has(child.relativePath)) walk(child, depth + 1);
    }
    if (folderNextOffsets?.get(folder.relativePath) != null) {
      rows.push({
        kind: 'load-more',
        key: `load-more:${folder.relativePath}`,
        folder,
        depth,
      });
    }
  }

  for (const note of rootNotes) {
    rows.push({ kind: 'note', key: `note:${note.path}`, note, depth: 0 });
  }
  for (const child of folders) {
    rows.push({ kind: 'folder', key: `folder:${child.relativePath}`, folder: child, depth: 0 });
    if (!collapsed.has(child.relativePath)) walk(child, 1);
  }
  return rows;
}

/** All ancestor folder paths of a note, e.g. `A/B/Note.md` -> `A`, `A/B`. */
function ancestorFolders(note: NoteFile | null): Set<string> {
  const paths = new Set<string>();
  if (!note) return paths;
  const parts = note.relativePath.replace(/\\/g, '/').split('/').filter(Boolean);
  parts.pop();
  let path = '';
  for (const part of parts) {
    path = path ? `${path}/${part}` : part;
    paths.add(path);
  }
  return paths;
}

function rowIsActive(
  row: VaultRow,
  activeNote: NoteFile | null,
  activeFolderPaths: ReadonlySet<string>,
): boolean {
  return row.kind === 'note'
    ? activeNote?.path === row.note.path
    : activeFolderPaths.has(row.folder.relativePath);
}

function NoteRow({
  note,
  active,
  rootActive,
  handlers,
}: {
  note: NoteFile;
  active: boolean;
  rootActive: boolean;
  handlers: TreeHandlers;
}) {
  const isDragging = handlers.draggingPath === note.path;
  const sourceMode = handlers.sourceChooserMode === true;
  const normalizedRel = normalizeSourcePath(note.relativePath || note.path);
  const directSourceId = handlers.sourceIdByPath?.get(normalizedRel);
  const directSelected = !!directSourceId && (
    !!handlers.selectedSourceIds?.has(directSourceId) ||
    !!handlers.selectedSourceIds?.has(normalizeSourceId(directSourceId)) ||
    !!handlers.selectedSourceIds?.has(normalizeNoteSourceId(note.relativePath || note.path))
  );
  const pathSelected = !!normalizedRel && !!handlers.selectedSourcePaths?.has(normalizedRel);
  const sourceSelected = sourceMode && (!!handlers.isNoteSourceSelected?.(note) || directSelected || pathSelected);
  const sourceNeeded =
    !!handlers.highlightedSourcePaths?.size &&
    handlers.highlightedSourcePaths.has(normalizeSourcePath(note.relativePath || note.path));
  return (
    <div
      className={`vb-row vb-note sidebar-note-row${active ? ' sidebar-note-row-active' : ''}${
        sourceNeeded ? ' vb-row--needed sidebar-note-row--needed' : ''
      }${isDragging ? ' vb-row--dragging' : ''}`}
      data-note-path={note.path}
      data-active={active ? '' : undefined}
      data-branch-root-active={rootActive ? '' : undefined}
      data-source-checked={sourceMode ? (sourceSelected ? 'true' : 'false') : undefined}
      data-source-needed={sourceNeeded ? 'true' : undefined}
      aria-current={active ? 'page' : undefined}
      tabIndex={0}
      title={sourceMode ? 'Check to add to the notebook' : 'Double-click to open in the full editor; drag to move'}
      onClick={() => {
        if (handlers.suppressClickRef.current) {
          handlers.suppressClickRef.current = false;
          return;
        }
        handlers.onSelectNote(note);
      }}
      onDoubleClick={() => handlers.onOpenNote(note)}
      onPointerDown={(event) => handlers.startPointerDrag(event, { type: 'note', path: note.path }, note)}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return;
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        if (handlers.suppressClickRef.current) {
          handlers.suppressClickRef.current = false;
          return;
        }
        handlers.onSelectNote(note);
      }}
    >
      {sourceMode && (
        <SourceChooserCheckbox
          checked={sourceSelected}
          ariaLabel={`Include ${note.title} as notebook source`}
          title={sourceSelected ? 'Included in this notebook' : 'Add to this notebook’s sources'}
          onChange={checked => handlers.onToggleNoteSource?.(note.relativePath || note.path, checked)}
        />
      )}
      <FileText className="vb-icon" aria-hidden="true" filled={active} />
      <span className="vb-label" title={note.title}>
        {note.title}
      </span>

      {sourceNeeded && <span className="sidebar-needed-pill">Needed</span>}

      {!sourceMode && <div className="vb-actions">
        <button
          type="button"
          className="vb-action"
          title="Edit note (open in editor)"
          aria-label={`Edit ${note.title}`}
          onClick={(event) => {
            event.stopPropagation();
            if (handlers.suppressClickRef.current) {
              handlers.suppressClickRef.current = false;
              return;
            }
            handlers.onOpenNote(note);
          }}
        >
          <Pencil aria-hidden="true" />
        </button>
        <button
          type="button"
          className="vb-action"
          data-secondary-action
          title="Rename Note"
          aria-label={`Rename ${note.title}`}
          onClick={(event) => {
            event.stopPropagation();
            if (handlers.suppressClickRef.current) {
              handlers.suppressClickRef.current = false;
              return;
            }
            handlers.onRenameNote(note);
          }}
        >
          <Edit3 aria-hidden="true" />
        </button>
        <button
          type="button"
          className="vb-action vb-action--danger"
          data-secondary-action
          title="Delete Note"
          aria-label={`Delete ${note.title}`}
          onClick={(event) => {
            event.stopPropagation();
            if (handlers.suppressClickRef.current) {
              handlers.suppressClickRef.current = false;
              return;
            }
            handlers.onDeleteNote(note);
          }}
        >
          <Trash2 aria-hidden="true" />
        </button>
        <button
          type="button"
          className="vb-action sidebar-compact-actions"
          aria-label={`Actions for ${note.title}`}
          title="Note actions"
          aria-haspopup="menu"
          onClick={(event) => {
            event.stopPropagation();
            if (handlers.suppressClickRef.current) {
              handlers.suppressClickRef.current = false;
              return;
            }
            handlers.onNoteMenu(note, event.currentTarget);
          }}
        >
          <MoreHorizontal aria-hidden="true" />
        </button>
      </div>}
    </div>
  );
}

function FolderRow({
  folder,
  active,
  rootActive,
  handlers,
}: {
  folder: VaultFolderNode;
  active: boolean;
  rootActive: boolean;
  handlers: TreeHandlers;
}) {
  const hasChildren = folderHasChildren(folder);
  const isCollapsed = handlers.collapsed.has(folder.relativePath);
  const isOpen = hasChildren && !isCollapsed;
  const total = countNotes(folder);
  const isDropTarget = handlers.dragOverFolder === folder.relativePath;
  const isDragging = handlers.draggingPath === folder.relativePath;
  const sourceMode = handlers.sourceChooserMode === true;
  const folderChoice = sourceMode ? handlers.folderSourceState?.(folder) : null;

  return (
    <div
      className={[
        'vb-row',
        'vb-folder',
        active ? 'vb-row--active' : '',
        isDropTarget ? 'vb-row--drop' : '',
        isDragging ? 'vb-row--dragging' : '',
      ]
        .filter(Boolean)
        .join(' ')}
      data-folder-path={folder.relativePath}
      data-open={isOpen ? '' : undefined}
      data-branch-root-active={rootActive ? '' : undefined}
      data-source-checked={folderChoice ? (folderChoice.checked ? 'true' : folderChoice.indeterminate ? 'mixed' : 'false') : undefined}
      aria-expanded={hasChildren ? isOpen : undefined}
      tabIndex={0}
      title={sourceMode ? `${isCollapsed ? 'Expand' : 'Collapse'} ${folder.name}` : `${isCollapsed ? 'Expand' : 'Collapse'} ${folder.name}; drag to move or nest`}
      onClick={() => {
        if (handlers.suppressClickRef.current) {
          handlers.suppressClickRef.current = false;
          return;
        }
        // Source chooser rule: folder rows only expand/collapse, never select
        // the notes beneath them.
        if (!sourceMode) handlers.onSelectFolder?.(folder.relativePath);
        handlers.onToggleFolder(folder.relativePath);
      }}
      onPointerDown={(event) =>
        handlers.startPointerDrag(event, { type: 'folder', path: folder.relativePath })
      }
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return;
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        if (handlers.suppressClickRef.current) {
          handlers.suppressClickRef.current = false;
          return;
        }
        if (!sourceMode) handlers.onSelectFolder?.(folder.relativePath);
        handlers.onToggleFolder(folder.relativePath);
      }}
    >
      {sourceMode && folderChoice && (
        <SourceChooserCheckbox
          checked={folderChoice.checked}
          indeterminate={folderChoice.indeterminate}
          disabled={folderChoice.disabled}
          ariaLabel={`Include all notes in ${folder.name} as notebook sources`}
          title={folderChoice.checked ? `Remove all notes in ${folder.name}` : `Add all notes in ${folder.name}`}
          onChange={checked => handlers.onToggleFolderSources?.(folder, checked)}
        />
      )}
      {hasChildren ? (
        <ChevronRight className="vb-chevron" aria-hidden="true" filled={isOpen} />
      ) : (
        <span className="vb-chevron vb-chevron--empty" aria-hidden="true" />
      )}
      {isOpen ? (
        <FolderOpen className="vb-icon vb-icon--open" aria-hidden="true" filled />
      ) : (
        <Folder className="vb-icon" aria-hidden="true" />
      )}
      <span className="vb-label" title={folder.name}>
        {folder.name}
      </span>
      <span className="vb-count sidebar-secondary-label">
        {formatItemCount(total)}
      </span>

      {!sourceMode && <div className="vb-actions">
        <button
          type="button"
          className="vb-action vb-action--danger"
          title={`Delete Folder "${folder.name}" (all contents)`}
          aria-label={`Delete folder ${folder.name}`}
          onClick={(event) => {
            event.stopPropagation();
            if (handlers.suppressClickRef.current) {
              handlers.suppressClickRef.current = false;
              return;
            }
            handlers.onDeleteFolder(folder.relativePath);
          }}
        >
          <FolderMinus aria-hidden="true" />
        </button>
      </div>}
    </div>
  );
}

interface BranchGroupProps extends TreeHandlers {
  depth: number;
  folder?: VaultFolderNode;
  rootNotes?: NoteFile[];
  rootFolders?: VaultFolderNode[];
}

/**
 * One level of the branched tree. The SVG rail is measured from the rendered
 * rows, so nested folders can expand without corrupting the branch geometry.
 */
function BranchGroup({ depth, folder, rootNotes, rootFolders, ...handlers }: BranchGroupProps) {
  const groupRef = useRef<HTMLDivElement>(null);
  const [metrics, setMetrics] = useState<{ height: number; centers: number[] }>({
    height: 0,
    centers: [],
  });

  const rows = useMemo<VaultRow[]>(() => {
    if (folder) {
      return [
        ...folder.notes.map((note) => ({ kind: 'note' as const, key: note.path, note })),
        ...folder.children.map((child) => ({
          kind: 'folder' as const,
          key: child.relativePath,
          folder: child,
        })),
      ];
    }
    return [
      ...(rootNotes ?? []).map((note) => ({ kind: 'note' as const, key: note.path, note })),
      ...(rootFolders ?? []).map((child) => ({
        kind: 'folder' as const,
        key: child.relativePath,
        folder: child,
      })),
    ];
  }, [folder, rootNotes, rootFolders]);

  useLayoutEffect(() => {
    const group = groupRef.current;
    if (!group) return;
    let frame = 0;

    const measure = () => {
      frame = 0;
      const groupRect = group.getBoundingClientRect();
      const nodes = Array.from(group.children).filter(
        (child): child is HTMLElement =>
          child instanceof HTMLElement && child.classList.contains('vb-node'),
      );
      const centers = nodes.map((node) => {
        const row = node.firstElementChild;
        if (!(row instanceof HTMLElement)) return 0;
        const rect = row.getBoundingClientRect();
        return rect.top - groupRect.top + rect.height / 2;
      });
      const height = groupRect.height;
      setMetrics((previous) => {
        if (
          previous.height === height &&
          previous.centers.length === centers.length &&
          previous.centers.every((value, index) => Math.abs(value - centers[index]) < 0.25)
        ) {
          return previous;
        }
        return { height, centers };
      });
    };

    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(measure);
    };

    measure();
    const observer = new ResizeObserver(schedule);
    observer.observe(group);
    // `.vb-children` expands/collapses with a 300ms grid-template-rows
    // transition. ResizeObserver can miss the final settled frame, so re-measure
    // when that transition ends to keep the rail flush with the last curve.
    const onTransitionEnd = (event: TransitionEvent) => {
      const target = event.target;
      if (
        event.propertyName !== 'grid-template-rows' ||
        !(target instanceof HTMLElement) ||
        !target.classList.contains('vb-children')
      ) {
        return;
      }
      schedule();
    };
    group.addEventListener('transitionend', onTransitionEnd);
    return () => {
      observer.disconnect();
      group.removeEventListener('transitionend', onTransitionEnd);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [rows, handlers.collapsed]);

  const { height, centers } = metrics;
  // The layout effect runs after render, so rows can briefly outnumber (or
  // undershoot) the previous measurement. Only draw pairs we know about.
  const visibleCenters = centers.slice(0, rows.length);
  const lastCenter = visibleCenters[visibleCenters.length - 1] ?? 0;
  const radius = Math.min(RADIUS, ROW_HEIGHT / 2 - 2);
  const endX = INDENT - 8;
  const branch = (center: number) =>
    `M ${TRUNK} ${center - radius} A ${radius} ${radius} 0 0 0 ${TRUNK + radius} ${center} H ${endX}`;
  const reach = (center: number) =>
    `M ${TRUNK} 0 V ${center - radius} A ${radius} ${radius} 0 0 0 ${TRUNK + radius} ${center} H ${endX}`;
  const reachLength = (center: number) =>
    center - radius + (Math.PI * radius) / 2 + (endX - TRUNK - radius);

  return (
    <div ref={groupRef} className="vb-group">
      {rows.length > 0 && (
        <svg className="vb-lines" width={INDENT} height={Math.max(0, height)} aria-hidden="true">
          {visibleCenters.length > 0 && lastCenter > radius && (
            <path
              className="vb-base"
              d={`M ${TRUNK} 0 V ${Math.max(0, lastCenter - radius)}`}
            />
          )}
          {visibleCenters.map((center, index) => (
            <path key={`base-${rows[index].key}`} className="vb-base" d={branch(center)} />
          ))}
          {visibleCenters.map((center, index) => {
            const active = rowIsActive(rows[index], handlers.activeNote, handlers.activeFolderPaths);
            const length = reachLength(center);
            return (
              <path
                key={`reach-${rows[index].key}`}
                className="vb-reach"
                d={reach(center)}
                style={{
                  strokeDasharray: length,
                  strokeDashoffset: active ? 0 : length,
                }}
              />
            );
          })}
        </svg>
      )}

      {rows.map((row) => {
        const active = rowIsActive(row, handlers.activeNote, handlers.activeFolderPaths);
        const rootActive = depth === 0 && active;
        if (row.kind === 'note') {
          return (
            <div className="vb-node" key={row.key}>
              <NoteRow note={row.note} active={active} rootActive={rootActive} handlers={handlers} />
            </div>
          );
        }

        const isCollapsed = handlers.collapsed.has(row.folder.relativePath);
        return (
          <div
            className="vb-node"
            key={row.key}
            data-open={folderHasChildren(row.folder) && !isCollapsed ? '' : undefined}
            data-folder-drop-target={row.folder.relativePath}
          >
            <FolderRow
              folder={row.folder}
              active={active}
              rootActive={rootActive}
              handlers={handlers}
            />
            {folderHasChildren(row.folder) && (
              <div
                className="vb-children"
                aria-hidden={isCollapsed || undefined}
                inert={isCollapsed || undefined}
              >
                <div className="vb-children-inner">
                  <BranchGroup {...handlers} folder={row.folder} depth={depth + 1} />
                </div>
              </div>
            )}
          </div>
        );
      })}
      {folder && handlers.folderNextOffsets?.get(folder.relativePath) != null && (
        <div className="vb-node vb-load-more-row">
          <button
            type="button"
            className="vb-load-more"
            disabled={handlers.folderLoading?.has(folder.relativePath) ?? false}
            onClick={(event) => {
              event.stopPropagation();
              const nextOffset = handlers.folderNextOffsets?.get(folder.relativePath);
              if (nextOffset != null) handlers.onLoadMoreNotes?.(folder.relativePath, nextOffset);
            }}
          >
            {handlers.folderLoading?.has(folder.relativePath)
              ? 'Loading more…'
              : `Load more from ${folder.name}…`}
          </button>
        </div>
      )}
    </div>
  );
}

/**
 * Liquid Gloss folder tree. The vault tree is deliberately a two-level menu; this
 * keeps its rail, branch, fold and trace motion while rendering the vault's
 * arbitrary-depth folder/note tree.
 */
export const VaultBranchedTree: React.FC<VaultBranchedTreeProps> = ({
  rootNotes,
  folders,
  ...treeHandlers
}) => {
  const activeFolderPaths = useMemo(
    () => ancestorFolders(treeHandlers.activeNote),
    [treeHandlers.activeNote?.relativePath],
  );
  const navRef = useRef<HTMLElement | null>(null);
  const [virtualScroll, setVirtualScroll] = useState({ top: 0, height: 640 });
  const flatRows = useMemo(
    () => flattenBranchedRows(rootNotes, folders, treeHandlers.collapsed, treeHandlers.folderNextOffsets),
    [rootNotes, folders, treeHandlers.collapsed, treeHandlers.folderNextOffsets],
  );
  const useVirtual = flatRows.length > VB_VIRTUAL_THRESHOLD;

  useEffect(() => {
    if (!useVirtual) return;
    const scroller = navRef.current?.closest('.sidebar-tree') as HTMLElement | null;
    if (!scroller) return;
    const sync = () => setVirtualScroll({ top: scroller.scrollTop, height: scroller.clientHeight || 640 });
    sync();
    let frame = 0;
    const onScroll = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        sync();
      });
    };
    scroller.addEventListener('scroll', onScroll, { passive: true });
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(sync) : null;
    observer?.observe(scroller);
    return () => {
      if (frame) cancelAnimationFrame(frame);
      scroller.removeEventListener('scroll', onScroll);
      observer?.disconnect();
    };
  }, [useVirtual]);

  const handlers: TreeHandlers = { ...treeHandlers, activeFolderPaths };

  const start = useVirtual
    ? Math.max(0, Math.floor(virtualScroll.top / VB_VIRTUAL_ROW_HEIGHT) - VB_VIRTUAL_OVERSCAN)
    : 0;
  const end = useVirtual
    ? Math.min(
        flatRows.length,
        Math.ceil((virtualScroll.top + virtualScroll.height) / VB_VIRTUAL_ROW_HEIGHT) + VB_VIRTUAL_OVERSCAN,
      )
    : 0;

  const onExpandFolderRef = useRef(treeHandlers.onExpandFolder);
  onExpandFolderRef.current = treeHandlers.onExpandFolder;
  useEffect(() => {
    if (!onExpandFolderRef.current) return;
    const rows = useVirtual ? flatRows.slice(start, end) : flatRows;
    for (const row of rows) {
      if (row.kind === 'folder' && !treeHandlers.collapsed.has(row.folder.relativePath)) {
        onExpandFolderRef.current(row.folder.relativePath);
      }
    }
  }, [useVirtual, flatRows, start, end, treeHandlers.collapsed]);

  // Auto-load the next page when the virtual window nears the bottom of an
  // expanded folder that still has more direct notes.
  const loadingMoreRef = useRef<Map<string, { offset: number; at: number }>>(new Map());
  useEffect(() => {
    if (!useVirtual || !treeHandlers.onLoadMoreNotes || !treeHandlers.folderNextOffsets) return;
    if (end < flatRows.length - 8) return;
    const tailIndex = Math.min(flatRows.length - 1, Math.max(0, end));
    let nextRow: VaultFlatRow | undefined = flatRows[tailIndex];
    if (nextRow && nextRow.kind !== 'load-more') {
      for (let k = tailIndex; k >= Math.max(0, tailIndex - 4); k -= 1) {
        if (flatRows[k]?.kind === 'load-more') {
          nextRow = flatRows[k];
          break;
        }
      }
    }
    if (!nextRow || nextRow.kind !== 'load-more') return;
    const rel = nextRow.folder.relativePath;
    const nextOffset = treeHandlers.folderNextOffsets.get(rel);
    if (nextOffset == null || treeHandlers.folderLoading?.has(rel)) {
      return;
    }
    const previous = loadingMoreRef.current.get(rel);
    const now = Date.now();
    if (previous && previous.offset === nextOffset && now - previous.at < 600) {
      return;
    }
    loadingMoreRef.current.set(rel, { offset: nextOffset, at: now });
    treeHandlers.onLoadMoreNotes(rel, nextOffset);
  }, [
    useVirtual,
    flatRows,
    end,
    treeHandlers.onLoadMoreNotes,
    treeHandlers.folderNextOffsets,
    treeHandlers.folderLoading,
  ]);

  // The active row's `.vb-reach` SVG path highlights the exact vertical stem
  // down to `center - radius` and curves cleanly into the row, so no separate
  // vertical marker pill is rendered (it would overhang past the last curve).
  return (
    <nav ref={navRef} className="vault-branched" aria-label="Vault files">
      {useVirtual ? (
        <div
          data-virtual-tree="branched"
          style={{ position: 'relative', height: flatRows.length * VB_VIRTUAL_ROW_HEIGHT }}
        >
          {flatRows.slice(start, end).map((row, offset) => {
            const index = start + offset;
            const active =
              row.kind === 'note'
                ? handlers.activeNote?.path === row.note.path
                : row.kind === 'folder'
                  ? rowIsActive({ kind: 'folder', key: row.key, folder: row.folder }, handlers.activeNote, handlers.activeFolderPaths)
                  : false;
            const rootActive = row.depth === 0 && active;
            const guides: React.ReactNode[] = [];
            for (let d = 0; d < row.depth; d += 1) {
              guides.push(
                <span
                  key={`v${d}`}
                  aria-hidden="true"
                  style={{
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    left: d * INDENT + TRUNK - 1,
                    width: 1.5,
                    background: 'var(--vb-line)',
                    pointerEvents: 'none',
                  }}
                />,
              );
            }
            if (row.depth > 0) {
              guides.push(
                <span
                  key="h"
                  aria-hidden="true"
                  style={{
                    position: 'absolute',
                    top: VB_VIRTUAL_ROW_HEIGHT / 2,
                    left: (row.depth - 1) * INDENT + TRUNK - 1,
                    width: 10,
                    height: 1.5,
                    background: 'var(--vb-line)',
                    pointerEvents: 'none',
                  }}
                />,
              );
            }
            return (
              <div
                key={row.key}
                data-virtual-row={row.kind}
                style={{
                  position: 'absolute',
                  top: index * VB_VIRTUAL_ROW_HEIGHT,
                  left: 0,
                  right: 0,
                  height: VB_VIRTUAL_ROW_HEIGHT,
                  paddingLeft: row.depth * INDENT,
                }}
              >
                {guides}
                {row.kind === 'note' ? (
                  <div className="vb-node">
                    <NoteRow note={row.note} active={active} rootActive={rootActive} handlers={handlers} />
                  </div>
                ) : row.kind === 'folder' ? (
                  <div
                    className="vb-node"
                    data-open={
                      folderHasChildren(row.folder) && !handlers.collapsed.has(row.folder.relativePath)
                        ? ''
                        : undefined
                    }
                    data-folder-drop-target={row.folder.relativePath}
                  >
                    <FolderRow
                      folder={row.folder}
                      active={active}
                      rootActive={rootActive}
                      handlers={handlers}
                    />
                  </div>
                ) : (
                  <button
                    type="button"
                    className="vb-load-more"
                    disabled={handlers.folderLoading?.has(row.folder.relativePath) ?? false}
                    onClick={(event) => {
                      event.stopPropagation();
                      const nextOffset = handlers.folderNextOffsets?.get(row.folder.relativePath);
                      if (nextOffset != null) handlers.onLoadMoreNotes?.(row.folder.relativePath, nextOffset);
                    }}
                  >
                    {handlers.folderLoading?.has(row.folder.relativePath)
                      ? 'Loading more…'
                      : `Load more from ${row.folder.name}…`}
                  </button>
                )}
              </div>
            );
          })}
        </div>
      ) : (
        <BranchGroup {...handlers} rootNotes={rootNotes} rootFolders={folders} depth={0} />
      )}
    </nav>
  );
};
