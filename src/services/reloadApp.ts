import { hasUnsavedMaterials } from '../components/study/materialSession';
import { settleSaves } from './noteIO';

/**
 * Reloads the page, once typed text is on disk. Returns why not, if it stayed.
 */
export async function reloadWhenSaved(reload = () => window.location.reload()): Promise<string | null> {
  if (hasUnsavedMaterials()) return 'Edits to study materials are not saved. Save them first, then reload.';
  window.dispatchEvent(new Event('prism-editor-flush'));
  const saved = await Promise.race([
    settleSaves(),
    new Promise<boolean>((resolve) => setTimeout(() => resolve(false), 10_000)),
  ]);
  if (!saved) return 'Some text is not saved yet. Try again in a moment.';
  reload();
  return null;
}
