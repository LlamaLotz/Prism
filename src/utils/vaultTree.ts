import type { NoteFile, VaultTreeFolderEntry, VaultTreeNoteEntry } from '../types';
export type { VaultTreeFolderEntry, VaultTreeNoteEntry } from '../types';

/** Matches the backend MAX_VAULT_FOLDER_DEPTH (raised from the legacy 5). */
export const MAX_VAULT_FOLDER_DEPTH = 32;

/** Internal metadata directories that never count as vault items. */
export const IGNORED_VAULT_FOLDER_NAMES = ['.prism', '.git', 'note metadata'] as const;

/**
 * True when any path segment is dot-prefixed (`.prism`, `.git`, …) or is the
 * extractor's `note metadata` sidecar folder. Case-insensitive.
 */
export function isIgnoredVaultPath(path: string): boolean {
  const normalized = String(path ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
  if (!normalized) return false;
  for (const segment of normalized.split('/')) {
    if (!segment) continue;
    const lower = segment.toLowerCase();
    if (lower === 'note metadata' || segment.startsWith('.')) return true;
  }
  return false;
}

/** Normalizes a vault-relative path to `/` separators with no edges. */
export function normalizeVaultRelativePath(path: string): string {
  return String(path ?? '')
    .replace(/\\/g, '/')
    .replace(/^\/+|\/+$/g, '')
    .replace(/\/+/g, '/');
}

/** Parent folder of a vault-relative path (`''` for root). */
export function parentRelativePathOf(relativePath: string): string {
  const normalized = normalizeVaultRelativePath(relativePath);
  const slash = normalized.lastIndexOf('/');
  return slash >= 0 ? normalized.slice(0, slash) : '';
}

/** Basename of a vault-relative path. */
export function baseNameOf(relativePath: string): string {
  const normalized = normalizeVaultRelativePath(relativePath);
  const slash = normalized.lastIndexOf('/');
  return slash >= 0 ? normalized.slice(slash + 1) : normalized;
}

/** Folder nesting depth for a vault-relative path (root-level folder = 1). */
export function vaultFolderDepth(relativePath: string): number {
  const normalized = normalizeVaultRelativePath(relativePath);
  if (!normalized) return 0;
  return normalized.split('/').filter(Boolean).length;
}

export interface VaultFolderNode {
  name: string;
  /** POSIX-style relative path of this folder (e.g. `Projects/Book`). */
  relativePath: string;
  children: VaultFolderNode[];
  notes: NoteFile[];
  /**
   * Authoritative direct-children count from `get_vault_tree_snapshot`
   * (direct subfolders + direct `.md` notes). Undefined in the small/local
   * tree path where it is derived from loaded children + notes.
   */
  directItemCount?: number;
  directFolderCount?: number;
  directNoteCount?: number;
}

/** Direct items only (folders count as items; no recursive descendant sum). */
export function folderItemCount(folder: VaultFolderNode): number {
  if (typeof folder.directItemCount === 'number' && Number.isFinite(folder.directItemCount)) {
    return Math.max(0, folder.directItemCount);
  }
  return folder.notes.length + folder.children.length;
}

export function folderHasChildren(folder: VaultFolderNode): boolean {
  return folderItemCount(folder) > 0 || folder.notes.length > 0 || folder.children.length > 0;
}

/** Exact sidebar/inline folder count copy: `0 items`, `1 item`, `40 items`. */
export function formatItemCount(count: number): string {
  const safe = Number.isFinite(count) ? Math.max(0, Math.round(count)) : 0;
  return `${safe} ${safe === 1 ? 'item' : 'items'}`;
}

export function folderItemLabel(folder: VaultFolderNode): string {
  return formatItemCount(folderItemCount(folder));
}

/**
 * Groups notes into a nested folder tree.
 *
 * - `onDiskFolders` (POSIX-style relative paths, incl. empty ones) seeds the
 *   tree so empty folders still render; notes are then dropped into their
 *   folder chain. Notes directly in the vault root come back as `rootNotes`.
 * - Internal folders (`.prism`, `.git`, `note metadata`, any dot-folder) are
 *   excluded from both folders and notes so they never inflate item counts.
 * - Optional `folderEntries` supplies authoritative direct children counts from
 *   `get_vault_tree_snapshot` for large paged vaults.
 */
export function buildVaultFolderTree(
  notes: NoteFile[],
  onDiskFolders: string[],
  folderEntries?: readonly VaultTreeFolderEntry[] | null,
): { rootNotes: NoteFile[]; folders: VaultFolderNode[] } {
  const folderMap = new Map<string, VaultFolderNode>();
  const entryMap = new Map<string, VaultTreeFolderEntry>();
  // Track children by parent path in a Set so building a folder with tens of
  // thousands of direct subfolders stays O(n) instead of quadratic.
  const childSets = new Map<string, Set<string>>();
  const rootNotes: NoteFile[] = [];

  const ensureFolder = (rawPath: string): VaultFolderNode | null => {
    const path = normalizeVaultRelativePath(rawPath);
    if (!path || isIgnoredVaultPath(path)) return null;
    const existing = folderMap.get(path);
    if (existing) return existing;
    const slashIdx = path.lastIndexOf('/');
    const name = slashIdx >= 0 ? path.slice(slashIdx + 1) : path;
    const node: VaultFolderNode = { name, relativePath: path, children: [], notes: [] };
    folderMap.set(path, node);
    if (slashIdx >= 0) {
      const parentPath = path.slice(0, slashIdx);
      const parent = ensureFolder(parentPath);
      if (parent) {
        let children = childSets.get(parentPath);
        if (!children) {
          children = new Set<string>();
          childSets.set(parentPath, children);
        }
        if (!children.has(path)) {
          children.add(path);
          parent.children.push(node);
        }
      }
    }
    return node;
  };

  for (const entry of folderEntries ?? []) {
    if (!entry?.relativePath || isIgnoredVaultPath(entry.relativePath)) continue;
    const rel = normalizeVaultRelativePath(entry.relativePath);
    entryMap.set(rel, entry);
    ensureFolder(rel);
  }
  for (const folder of onDiskFolders ?? []) {
    if (!folder || isIgnoredVaultPath(folder)) continue;
    ensureFolder(folder);
  }

  for (const note of notes ?? []) {
    const rel = normalizeVaultRelativePath(note.relativePath || note.path);
    if (!rel || isIgnoredVaultPath(rel)) continue;
    const parts = rel.split('/').filter(Boolean);
    const fileName = parts.pop();
    if (!fileName) continue;
    if (parts.length === 0) {
      rootNotes.push(note);
      continue;
    }
    const folder = ensureFolder(parts.join('/'));
    if (folder) folder.notes.push(note);
  }

  for (const [path, meta] of entryMap) {
    const node = folderMap.get(path);
    if (!node) continue;
    const directFolderCount = Math.max(0, Number(meta.directFolderCount) || 0);
    const directNoteCount = Math.max(0, Number(meta.directNoteCount) || 0);
    node.directFolderCount = directFolderCount;
    node.directNoteCount = directNoteCount;
    node.directItemCount = Math.max(
      0,
      Number.isFinite(meta.directItemCount)
        ? Number(meta.directItemCount)
        : directFolderCount + directNoteCount,
    );
  }

  const folders = Array.from(folderMap.values())
    .filter((folder) => !folder.relativePath.includes('/'))
    .sort((a, b) => a.name.localeCompare(b.name));

  const sortRecursive = (folder: VaultFolderNode) => {
    folder.children.sort((a, b) => a.name.localeCompare(b.name));
    folder.children.forEach(sortRecursive);
  };
  folders.forEach(sortRecursive);

  return { rootNotes, folders };
}

/** Converts a snapshot note entry to the app's NoteFile shape (content lazy). */
export function snapshotNoteToNoteFile(entry: VaultTreeNoteEntry): NoteFile {
  const relativePath = String(entry.relativePath ?? '').replace(/\\/g, '/');
  const name = relativePath.split('/').pop() ?? `${entry.title}.md`;
  return {
    path: entry.path,
    relativePath,
    name,
    title: entry.title,
    updatedAt: entry.updatedAt,
  };
}

/** Ensures an arbitrary reported folder list is normalized and filtered. */
export function sanitizeVaultFolders(folders: readonly string[]): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const raw of folders) {
    const rel = normalizeVaultRelativePath(raw);
    if (!rel || seen.has(rel) || isIgnoredVaultPath(rel)) continue;
    seen.add(rel);
    result.push(rel);
  }
  return result;
}

/** True when a vault has enough notes to require paged tree state. */
export const MASSIVE_VAULT_THRESHOLD = 10_000;
/** Above this count the editor skips pulling the full vault dictionary. */
export const LARGE_DICTIONARY_SKIP_THRESHOLD = 25_000;
/** Skip the sequential H1 sync read loop above this note count. */
export const STARTUP_H1_SYNC_LIMIT = 500;
