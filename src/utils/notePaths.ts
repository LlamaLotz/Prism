// Absolute note paths. The backend sends them in the platform's own form (on
// Windows with backslashes), and paths the app builds have to match.

let lastRoot = '';
let lastWindows = false;

/** A drive letter or UNC path, including the verbatim `\\?\` forms. */
export function isWindowsVaultPath(vaultPath: string): boolean {
  // Cached: this runs for every key of a large vault.
  if (vaultPath !== lastRoot) {
    lastRoot = vaultPath;
    lastWindows = /^([a-z]:|\\\\|\/\/)/i.test(vaultPath);
  }
  return lastWindows;
}

/**
 * The lookup key of a note path: two spellings of one file give one key. In a
 * Windows vault both slashes count as separators; elsewhere a backslash is part
 * of a file name.
 */
export function noteKey(path: string, vaultPath: string): string {
  let key = String(path ?? '');
  if (isWindowsVaultPath(vaultPath)) {
    if (key.includes('\\')) key = key.replace(/\\/g, '/');
    if (key.startsWith('//?/')) key = /^\/\/\?\/unc\//i.test(key) ? `//${key.slice(8)}` : key.slice(4);
  }
  return key.toLowerCase();
}

/** A saved path, possibly written with "/", in the form the backend uses. */
export function nativeNotePath(path: string, vaultPath: string): string {
  return isWindowsVaultPath(vaultPath) && vaultPath.includes('\\') ? path.replace(/\//g, '\\') : path;
}

/** The absolute path of a `/`-separated vault-relative path. */
export function absoluteNotePath(vaultPath: string, relativePath: string): string {
  const windows = isWindowsVaultPath(vaultPath);
  const root = vaultPath.replace(windows ? /[\\/]+$/ : /\/+$/, '');
  return windows && vaultPath.includes('\\')
    ? `${root}\\${relativePath.replace(/\//g, '\\')}`
    : `${root}/${relativePath}`;
}
