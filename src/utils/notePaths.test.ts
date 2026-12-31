import { describe, expect, it } from 'vitest';
import { absoluteNotePath, isWindowsVaultPath, nativeNotePath, noteKey } from './notePaths';

const drive = 'C:\\Users\\me\\vault';
const unc = '\\\\server\\share\\vault';
const verbatim = '\\\\?\\C:\\Users\\me\\vault';
const posix = '/home/me/vault';

describe('isWindowsVaultPath', () => {
  it('knows drive letter, UNC and verbatim paths from POSIX ones', () => {
    for (const path of [drive, unc, verbatim, 'd:/notes', 'C:\\']) expect(isWindowsVaultPath(path)).toBe(true);
    for (const path of [posix, '/home/me/C:', '/', '', 'vault']) expect(isWindowsVaultPath(path)).toBe(false);
  });
});

describe('noteKey', () => {
  it('is the same for both slash forms and any letter case on Windows', () => {
    expect(noteKey(`${drive}\\A\\Note.md`, drive)).toBe(noteKey('c:/users/me/vault/a/note.md', drive));
    expect(noteKey(`${unc}\\A\\Note.md`, unc)).toBe(noteKey('//server/share/vault/A/Note.md', unc));
  });

  it('ignores the verbatim prefix', () => {
    expect(noteKey(`${verbatim}\\Note.md`, verbatim)).toBe(noteKey(`${drive}\\Note.md`, verbatim));
    expect(noteKey('\\\\?\\UNC\\server\\share\\Note.md', unc)).toBe(noteKey('//server/share/Note.md', unc));
  });

  it('keeps a backslash in a POSIX file name', () => {
    expect(noteKey(`${posix}/a\\b.md`, posix)).not.toBe(noteKey(`${posix}/a/b.md`, posix));
    expect(noteKey(`${posix}/Note.md`, posix)).toBe(`${posix}/note.md`);
  });
});

describe('absoluteNotePath', () => {
  it('uses the form of the vault path', () => {
    expect(absoluteNotePath(drive, 'A/B/Note.md')).toBe(`${drive}\\A\\B\\Note.md`);
    expect(absoluteNotePath(`${drive}\\`, 'Note.md')).toBe(`${drive}\\Note.md`);
    expect(absoluteNotePath('C:\\', 'Note.md')).toBe('C:\\Note.md');
    expect(absoluteNotePath(unc, 'A/Note.md')).toBe(`${unc}\\A\\Note.md`);
    expect(absoluteNotePath(verbatim, 'A/Note.md')).toBe(`${verbatim}\\A\\Note.md`);
    expect(absoluteNotePath('C:/notes/', 'A/Note.md')).toBe('C:/notes/A/Note.md');
    expect(absoluteNotePath(`${posix}/`, 'A/Note.md')).toBe(`${posix}/A/Note.md`);
    expect(absoluteNotePath('/home/my\\dir', 'Note.md')).toBe('/home/my\\dir/Note.md');
  });
});

describe('nativeNotePath', () => {
  it('turns a saved "/" path into the vault form, and leaves POSIX alone', () => {
    expect(nativeNotePath('C:/Users/me/vault/A/Note.md', drive)).toBe(`${drive}\\A\\Note.md`);
    expect(nativeNotePath(`${posix}/a\\b.md`, posix)).toBe(`${posix}/a\\b.md`);
  });
});
