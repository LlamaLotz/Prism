/**
 * Typography runtime: bundled font catalog, custom font IPC (docs/IPC_CONTRACT.md
 * → Custom Fonts) and the CSS-variable applier for `Appearance → Typography`.
 *
 * Custom fonts live in the desktop app's font store; loading them into the
 * document goes through the standard FontFace API (`document.fonts`) so note
 * text, settings chrome and the CodeMirror editor all pick them up live.
 */
import { invoke } from '@tauri-apps/api/core';
import type {
  AppSettings,
  CustomFontData,
  CustomFontDeleteResponse,
  CustomFontEntry,
  CustomFontFormat,
  CustomFontListResponse,
} from '../types';

export interface FontOptionDefinition {
  id: string;
  label: string;
  /** Font family name (without quotes) for bundled faces. */
  family?: string;
  /** Full CSS font-family stack used when this option is applied. */
  stack?: string;
}

export const CUSTOM_FONT_PREFIX = 'custom:';

const SANS_FALLBACK = 'system-ui, -apple-system, sans-serif';
const MONO_FALLBACK = 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';

/** Bundled UI faces declared by `src/index.css` `@font-face` rules. */
export const BUNDLED_UI_FONTS: FontOptionDefinition[] = [
  { id: 'theme-default', label: 'Theme Default' },
  { id: 'inter', label: 'Inter', family: 'Inter', stack: `'Inter', ${SANS_FALLBACK}` },
  { id: 'cal-sans', label: 'Cal Sans', family: 'Cal Sans', stack: `'Cal Sans', 'Inter', ${SANS_FALLBACK}` },
  { id: 'faustina', label: 'Faustina', family: 'Faustina', stack: `'Faustina', Georgia, serif` },
  { id: 'geo', label: 'Geo', family: 'Geo', stack: `'Geo', 'Inter', ${SANS_FALLBACK}` },
  { id: 'michroma', label: 'Michroma', family: 'Michroma', stack: `'Michroma', 'Inter', ${SANS_FALLBACK}` },
  {
    id: 'momo-trust-display',
    label: 'Momo Trust Display',
    family: 'Momo Trust Display',
    stack: `'Momo Trust Display', 'Inter', ${SANS_FALLBACK}`,
  },
  { id: 'system-ui', label: 'System UI', stack: SANS_FALLBACK },
];

/** Bundled faces for the note editor (write + read). */
export const BUNDLED_EDITOR_FONTS: FontOptionDefinition[] = [
  { id: 'match-ui', label: 'Match UI' },
  { id: 'inter', label: 'Inter', family: 'Inter', stack: `'Inter', ${SANS_FALLBACK}` },
  { id: 'faustina', label: 'Faustina', family: 'Faustina', stack: `'Faustina', Georgia, serif` },
  {
    id: 'jetbrains-mono',
    label: 'JetBrains Mono',
    family: 'JetBrains Mono',
    stack: `'JetBrains Mono', ${MONO_FALLBACK}`,
  },
  { id: 'fira-code', label: 'Fira Code', family: 'Fira Code', stack: `'Fira Code', ${MONO_FALLBACK}` },
  { id: 'cal-sans', label: 'Cal Sans', family: 'Cal Sans', stack: `'Cal Sans', 'Inter', ${SANS_FALLBACK}` },
  { id: 'system-ui', label: 'System UI', stack: SANS_FALLBACK },
];

/** Bundled monospace faces for code, inline code and mono controls. */
export const BUNDLED_MONO_FONTS: FontOptionDefinition[] = [
  {
    id: 'jetbrains-mono',
    label: 'JetBrains Mono',
    family: 'JetBrains Mono',
    stack: `'JetBrains Mono', ${MONO_FALLBACK}`,
  },
  { id: 'fira-code', label: 'Fira Code', family: 'Fira Code', stack: `'Fira Code', ${MONO_FALLBACK}` },
  { id: 'system-mono', label: 'System Mono', stack: MONO_FALLBACK },
];

function hasTauriBridge(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

/** Lists imported custom fonts. Safe no-op (`[]`) outside the desktop app. */
export async function listCustomFonts(): Promise<CustomFontEntry[]> {
  if (!hasTauriBridge()) return [];
  try {
    const response = await invoke<CustomFontListResponse>('list_custom_fonts');
    const fonts = Array.isArray(response?.fonts) ? response.fonts : [];
    return fonts.filter(
      (font): font is CustomFontEntry =>
        !!font && typeof font.id === 'string' && typeof font.family === 'string',
    );
  } catch (error) {
    console.warn('[fonts] list_custom_fonts failed', error);
    return [];
  }
}

/**
 * Imports a `.ttf`, `.otf` or `.woff2` font. When `path` is omitted the
 * backend opens the native OS file picker; cancelling returns `null`.
 */
export async function importCustomFont(path?: string | null): Promise<CustomFontEntry | null> {
  if (!hasTauriBridge()) return null;
  try {
    const entry = await invoke<CustomFontEntry | null>('import_custom_font', {
      request: { path: path ?? null },
    });
    if (!entry || typeof entry.id !== 'string' || typeof entry.family !== 'string') return null;
    return entry;
  } catch (error) {
    console.warn('[fonts] import_custom_font failed', error);
    throw error;
  }
}

/** Reads the stored bytes of a custom font as base64. */
export async function readCustomFontData(id: string): Promise<CustomFontData | null> {
  if (!hasTauriBridge() || !id) return null;
  try {
    const data = await invoke<CustomFontData>('read_custom_font_data', { request: { id } });
    if (!data || typeof data.dataBase64 !== 'string') return null;
    return data;
  } catch (error) {
    console.warn('[fonts] read_custom_font_data failed', error);
    return null;
  }
}

/** Deletes a custom font from the desktop font store. Safe no-op without Tauri. */
export async function deleteCustomFont(id: string): Promise<boolean> {
  if (!hasTauriBridge() || !id) return false;
  try {
    const response = await invoke<CustomFontDeleteResponse>('delete_custom_font', {
      request: { id },
    });
    return response?.ok !== false;
  } catch (error) {
    console.warn('[fonts] delete_custom_font failed', error);
    return false;
  }
}

export function isCustomFontId(value?: string | null): boolean {
  return typeof value === 'string' && value.startsWith(CUSTOM_FONT_PREFIX);
}

/** Returns the custom font store id from a `custom:<id>` preference value. */
export function customFontIdOf(value?: string | null): string | null {
  if (!isCustomFontId(value)) return null;
  const id = String(value).slice(CUSTOM_FONT_PREFIX.length);
  return id || null;
}

function quoteFamily(family: string): string {
  return `'${family.replace(/\\/g, '\\\\').replace(/'/g, "\\'")}'`;
}

/** CSS stack for an imported custom font family. */
export function customFontStack(family: string, kind: 'ui' | 'editor' | 'mono'): string {
  const fallback = kind === 'mono' ? MONO_FALLBACK : SANS_FALLBACK;
  return `${quoteFamily(family)}, ${fallback}`;
}

/** Select options grouped into bundled and custom fonts for one typography slot. */
export function fontOptionsFor(
  kind: 'ui' | 'editor' | 'mono',
  customFonts: CustomFontEntry[],
): { bundled: FontOptionDefinition[]; custom: FontOptionDefinition[] } {
  const bundled =
    kind === 'ui' ? BUNDLED_UI_FONTS : kind === 'editor' ? BUNDLED_EDITOR_FONTS : BUNDLED_MONO_FONTS;
  const custom = (Array.isArray(customFonts) ? customFonts : [])
    .filter((font) => !!font?.id && !!font?.family)
    .map<FontOptionDefinition>((font) => ({
      id: `${CUSTOM_FONT_PREFIX}${font.id}`,
      label: font.family,
      family: font.family,
      stack: customFontStack(font.family, kind),
    }));
  return { bundled, custom };
}

/**
 * Resolves a stored typography preference into a CSS font-family stack.
 * Returns `null` when the preference leaves the theme/archetype default intact.
 */
export function resolveFontStack(
  value: string | undefined | null,
  kind: 'ui' | 'editor' | 'mono',
  customFonts: CustomFontEntry[] = [],
): string | null {
  const raw = String(value ?? '').trim();
  if (!raw) return null;
  if (kind === 'ui' && raw === 'theme-default') return null;
  if (kind === 'editor' && raw === 'match-ui') return 'var(--font-sans)';

  const customId = customFontIdOf(raw);
  if (customId) {
    const font = customFonts.find((entry) => entry.id === customId);
    return font ? customFontStack(font.family, kind) : null;
  }

  const bundled =
    kind === 'ui' ? BUNDLED_UI_FONTS : kind === 'editor' ? BUNDLED_EDITOR_FONTS : BUNDLED_MONO_FONTS;
  const found = bundled.find((entry) => entry.id === raw);
  return found?.stack ?? null;
}

/**
 * Applies the saved typography preferences to the document root.
 * Inline custom properties override the archetype tokens; removing them when
 * back on the theme default restores Industrial/Gloss display + heading faces.
 */
export function applyTypographySettings(
  appearance: Pick<AppSettings['appearance'], 'uiFont' | 'editorFont' | 'monoFont'> | null | undefined,
  customFonts: CustomFontEntry[] = [],
): void {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  const prefs = appearance ?? {};

  const uiStack = resolveFontStack(prefs.uiFont, 'ui', customFonts);
  if (uiStack) {
    root.style.setProperty('--font-sans', uiStack);
    root.style.setProperty('--font-heading', uiStack);
    root.style.setProperty('--font-display', uiStack);
  } else {
    // Removing every inline override lets the active archetype's own
    // --font-sans / --font-heading / --font-display voices restore cleanly.
    root.style.removeProperty('--font-sans');
    root.style.removeProperty('--font-heading');
    root.style.removeProperty('--font-display');
  }

  const editorStack = resolveFontStack(prefs.editorFont, 'editor', customFonts);
  if (editorStack) root.style.setProperty('--font-editor', editorStack);
  else root.style.removeProperty('--font-editor');

  const monoStack = resolveFontStack(prefs.monoFont, 'mono', customFonts);
  if (monoStack) root.style.setProperty('--font-mono', monoStack);
  else root.style.removeProperty('--font-mono');
}

/** Decodes standard base64 into raw font bytes. */
export function decodeBase64ToBytes(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

const loadedCustomFonts = new Map<string, FontFace>();

/**
 * Fetches and registers every not-yet-loaded custom font with the browser's
 * FontFace API. Loaded ids are cached so changing another setting never
 * re-reads or re-parses the same font file.
 */
export async function loadCustomFontsIntoDocument(fonts: CustomFontEntry[]): Promise<void> {
  if (typeof document === 'undefined' || !document.fonts || typeof FontFace === 'undefined') return;
  const list = Array.isArray(fonts) ? fonts : [];
  for (const font of list) {
    if (!font?.id || !font.family || loadedCustomFonts.has(font.id)) continue;
    try {
      const data = await readCustomFontData(font.id);
      if (!data?.dataBase64) continue;
      const bytes = decodeBase64ToBytes(data.dataBase64);
      const face = new FontFace(font.family, bytes.buffer);
      const loaded = await face.load();
      document.fonts.add(loaded);
      loadedCustomFonts.set(font.id, loaded);
    } catch (error) {
      console.warn(`[fonts] Could not load custom font "${font.family}"`, error);
    }
  }
}

/** Removes a previously loaded custom font face (used after deleting it). */
export function unloadCustomFontFromDocument(id: string): void {
  const face = loadedCustomFonts.get(id);
  if (typeof document !== 'undefined' && document.fonts && face) {
    try {
      document.fonts.delete(face);
    } catch {
      /* FontFaceSet may already have dropped it. */
    }
  }
  loadedCustomFonts.delete(id);
}

/** True when the custom font id has been registered with `document.fonts`. */
export function isCustomFontLoaded(id: string): boolean {
  return loadedCustomFonts.has(id);
}

export type CustomFontFormatLabel = CustomFontFormat;

export const customFonts = {
  list: listCustomFonts,
  import: importCustomFont,
  read: readCustomFontData,
  delete: deleteCustomFont,
  load: loadCustomFontsIntoDocument,
  unload: unloadCustomFontFromDocument,
};
