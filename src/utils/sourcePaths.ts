/**
 * Normalizes a vault-relative note path for source-chooser matching across
 * sidebar `NoteFile.relativePath` values and `StudySource.path` values.
 * Forward slashes, no leading/trailing slashes, lowercase for Windows parity.
 */
export function normalizeSourcePath(value: string | null | undefined): string {
  return String(value ?? '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\/+/, '')
    .replace(/^\/+/, '')
    .replace(/\/+$/, '')
    .toLowerCase();
}

/** Matches a note reference against a candidate vault-relative path. */
export function sameSourcePath(a: string | null | undefined, b: string | null | undefined): boolean {
  const left = normalizeSourcePath(a);
  return !!left && left === normalizeSourcePath(b);
}

/**
 * Normalizes a note source ID to the persisted `note:<id>` form. The backend
 * `notes` index returns bare IDs while collections store prefixed source IDs,
 * so all note-source comparisons and saves route through this single helper.
 */
export function normalizeNoteSourceId(id: string | null | undefined): string {
  const value = String(id ?? '').trim();
  if (!value) return '';
  return value.startsWith('note:') ? value : `note:${value}`;
}

/** Normalizes any source ID (note/web/doc), prefixing bare note IDs only. */
export function normalizeSourceId(id: string | null | undefined): string {
  const value = String(id ?? '').trim();
  if (!value) return '';
  return /^(note|web|doc):/.test(value) ? value : normalizeNoteSourceId(value);
}
