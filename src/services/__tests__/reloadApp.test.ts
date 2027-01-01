import { beforeEach, expect, test, vi } from 'vitest';
import { reloadWhenSaved } from '../reloadApp';
import { materialDrafts } from '../../components/study/materialSession';
import { settleSaves } from '../noteIO';

vi.mock('../noteIO', () => ({ settleSaves: vi.fn() }));

const flushed = vi.fn();
beforeEach(() => {
  materialDrafts.clear();
  flushed.mockClear();
  vi.stubGlobal('window', { dispatchEvent: (event: Event) => flushed(event.type) });
});

test('reloads only after the typed text is on disk', async () => {
  vi.mocked(settleSaves).mockResolvedValue(true);
  const reload = vi.fn();
  expect(await reloadWhenSaved(reload)).toBeNull();
  expect(flushed).toHaveBeenCalledWith('prism-editor-flush');
  expect(reload).toHaveBeenCalledOnce();
});

test('does not reload over text that could not be saved', async () => {
  vi.mocked(settleSaves).mockResolvedValue(false);
  const reload = vi.fn();
  expect(await reloadWhenSaved(reload)).toMatch(/not saved/);
  materialDrafts.set('draft', { body: {}, title: '', version: 1, undo: [] });
  vi.mocked(settleSaves).mockResolvedValue(true);
  expect(await reloadWhenSaved(reload)).toMatch(/study materials/);
  expect(reload).not.toHaveBeenCalled();
});
