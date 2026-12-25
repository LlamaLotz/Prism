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
