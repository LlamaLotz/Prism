import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

const URL = '/tests/notebook/app-harness.html';

async function boot(page: Page, search = '?view=editor') {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}${search}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  return errors;
}

const emitDeleted = (page: Page, path: string) =>
  page.evaluate((removedPath) => {
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault',
      revision: 1,
      graphVersion: 1,
      kind: 'deleted',
      addedNotes: [],
      removedPaths: [removedPath],
      movedEntries: [],
      addedFolders: [],
      removedFolders: [],
    });
  }, path);

const writeDraft = async (page: Page, text: string) => {
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(text);
  await expect(page.locator('.cm-content')).toContainText(text);
};

test('deleted note draft survives switching to another note and can be restored', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page);
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible();
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await writeDraft(page, ' switch-draft');
  await emitDeleted(page, '/vault/Loose.md');
  await expect(page.locator('[data-note-deleted-banner]')).toBeVisible();

  await page.locator('[data-note-path="/vault/Research/Field notes.md"]').click();
  await expect(page.locator('.cm-content')).toContainText('Field notes');
  const banner = page.locator('[data-note-deleted-banner]');
  const restoredOffer = await Promise.race([
    banner.waitFor({ state: 'visible', timeout: 3000 }).then(() => 'banner').catch(() => null),
    page.getByText(/deleted on disk/i).last().waitFor({ state: 'visible', timeout: 3000 }).then(() => 'toast').catch(() => null),
  ]);
  expect(restoredOffer).not.toBeNull();
  expect(await page.evaluate(() =>
    String((window as any).fixtureNoteContents['/vault/Loose.md'] ?? '').includes('switch-draft'),
  )).toBe(false);

  await banner.getByRole('button', { name: 'Restore', exact: true }).click();
  await expect.poll(() =>
    page.evaluate(() => String((window as any).fixtureNoteContents['/vault/Loose.md'] ?? '')),
  ).toContain('switch-draft');
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible();
  expect(errors).toEqual([]);
});

test('deleted note draft survives a layout switch', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await writeDraft(page, ' layout-draft');
  await emitDeleted(page, '/vault/Loose.md');
  await expect(page.locator('[data-note-deleted-banner]')).toBeVisible();

  await page.keyboard.press('Control+2');
  await expect(page.locator('[data-region="graph"]')).toBeVisible({ timeout: 15000 });
  await page.keyboard.press('Control+1');
  await expect(page.locator('.cm-editor')).toBeVisible({ timeout: 15000 });
  await expect(page.locator('.cm-content')).toContainText('layout-draft');
  expect(errors).toEqual([]);
});

test('deleted note draft survives leaving the window and returning to the app', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await writeDraft(page, ' reload-draft');
  await emitDeleted(page, '/vault/Loose.md');
  await expect(page.locator('[data-note-deleted-banner]')).toBeVisible();
  await page.evaluate(() => {
    const files = (window as any).fixtureVaultFiles().filter(
      (file: any) => file.path !== '/vault/Loose.md',
    );
    (window as any).fixtureSetVaultFiles(files);
  });
  await page.reload();
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await expect(page.locator('[data-note-deleted-banner]')).toBeVisible({ timeout: 10000 });
  await page.locator('[data-note-deleted-banner]').getByRole('button', { name: 'Restore', exact: true }).click();
  await expect.poll(() =>
    page.evaluate(() => String((window as any).fixtureNoteContents['/vault/Loose.md'] ?? '')),
  ).toContain('reload-draft');
  expect(errors).toEqual([]);
});

test('scrolling twelve pages in one folder keeps earlier pages and scroll position', async ({ page }) => {
  test.setTimeout(180000);
  const errors = await boot(page, '?view=editor&huge-folder');
  await expect(page.locator('[data-folder-path="Big"]')).toBeVisible({ timeout: 20000 });
  const tree = page.locator('.sidebar-tree');
  const folderPageCalls = () =>
    page.evaluate(() =>
      (window as any).fixtureCalls.filter(
        (call: any) => call.command === 'get_vault_tree_snapshot' && call.args.parentRelativePath === 'Big',
      ).length,
    );
  await expect.poll(folderPageCalls, { timeout: 15000 }).toBeGreaterThanOrEqual(1);
  for (let loadedPages = 1; loadedPages < 12; loadedPages += 1) {
    await tree.evaluate((element) => { element.scrollTop = element.scrollHeight; });
    await expect.poll(folderPageCalls, { timeout: 20000 }).toBeGreaterThanOrEqual(loadedPages + 1);
  }
  await page.waitForTimeout(300);
  const scrollTop = await tree.evaluate((element) => element.scrollTop);
  expect(scrollTop).toBeGreaterThan(10000);
  await tree.evaluate((element) => { element.scrollTop = 0; });
  await expect(page.locator('[data-note-path="/vault/Big/Note 00001.md"]')).toBeVisible({ timeout: 10000 });
  expect(errors).toEqual([]);
});

test('late folder responses from the previous vault are ignored after switching vaults', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page, '?view=editor&vault-switch');
  await expect(page.locator('[data-folder-path="Research"]')).toBeVisible();
  await expect.poll(() =>
    page.evaluate(() =>
      (window as any).fixtureCalls.some(
        (call: any) =>
          call.command === 'get_vault_tree_snapshot' &&
          call.args.vaultPath === '/vault' &&
          call.args.parentRelativePath === 'Research',
      ),
    ),
  ).toBe(true);

  await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).click();
  await expect.poll(() =>
    page.evaluate(() =>
      (window as any).fixtureCalls.some(
        (call: any) => call.command === 'get_vault_tree_snapshot' && call.args.vaultPath === '/vault2',
      ),
    ),
  ).toBe(true);
  await expect(page.locator('[data-note-path="/vault2/Research/Two.md"]')).toBeVisible({ timeout: 10000 });

  await page.evaluate(() => (window as any).fixtureReleaseVaultOne());
  await page.waitForTimeout(500);
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('vault-tree-resync is processed even when its revision trails a delta revision', async ({ page }) => {
  const errors = await boot(page);
  await page.evaluate(() => {
    const files = (window as any).fixtureVaultFiles();
    files.push({
      path: '/vault/After lower resync.md',
      relativePath: 'After lower resync.md',
      name: 'After lower resync.md',
      title: 'After lower resync',
      updatedAt: 2,
    });
    (window as any).fixtureSetVaultFiles(files);
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault',
      revision: 100,
      graphVersion: 1,
      kind: 'reconciled',
      addedNotes: [],
      removedPaths: [],
      movedEntries: [],
      addedFolders: [],
      removedFolders: [],
    });
    (window as any).fixtureEmit('vault-tree-resync', {
      vaultPath: '/vault',
      revision: 5,
      graphVersion: 1,
      reason: 'bulk',
    });
  });
  await expect(page.locator('[data-note-path="/vault/After lower resync.md"]')).toBeVisible({ timeout: 8000 });
  expect(errors).toEqual([]);
});

test('folder source state refreshes after notes are added to the folder', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page, '?view=notebook&source-chooser');
  await expect(page.locator('.sidebar')).toBeVisible();
  await waitForAppRevealed(page);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
  const literature = page.getByRole('checkbox', { name: 'Include all notes in Literature as notebook sources' });
  await expect(literature).not.toBeChecked();
  await expect.poll(() => literature.evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(true);

  await literature.click();
  await expect(literature).toBeChecked();
  const savedSourceIds = () => page.evaluate(() => {
    const list = (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'saveCollection',
    );
    return list.at(-1)?.args?.payload?.sourceIds ?? null;
  });
  await expect.poll(savedSourceIds).toEqual(['note:s1', 'note:s3']);

  await page.evaluate(() => {
    (window as any).fixtureAddSource({
      id: 's5',
      title: 'New note',
      path: 'Literature/New.md',
      text: 'New source.',
      hash: 'h5',
      missing: false,
    });
    const files = (window as any).fixtureVaultFiles();
    files.push({
      path: '/vault/Literature/New.md',
      relativePath: 'Literature/New.md',
      name: 'New.md',
      title: 'New note',
      updatedAt: 2,
    });
    (window as any).fixtureSetVaultFiles(files);
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault',
      revision: 1,
      graphVersion: 1,
      kind: 'created',
      addedNotes: [
        { path: '/vault/Literature/New.md', relativePath: 'Literature/New.md', title: 'New note', updatedAt: 2 },
      ],
      removedPaths: [],
      movedEntries: [],
      addedFolders: [],
      removedFolders: [],
    });
  });

  await expect(literature).not.toBeChecked({ timeout: 8000 });
  await expect.poll(() => literature.evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(true);
  await literature.click();
  await expect.poll(savedSourceIds).toEqual(['note:s1', 'note:s3', 'note:s5']);
  await literature.click();
  await expect.poll(savedSourceIds).toEqual([]);
  expect(errors).toEqual([]);
});

test('new notes insert relative to the same folder instead of the whole notes array', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page);
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible();

  // Add a root note so the global notes array is no longer title-sorted.
  await page.locator('.sidebar-tree').click({ button: 'right', position: { x: 20, y: 250 } });
  await page.getByRole('menuitem', { name: 'New Note', exact: true }).click();
  await page.getByRole('dialog').getByRole('textbox').fill('Aaa root');
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
  await expect(page.locator('[data-note-path="/vault/Aaa root.md"]')).toBeVisible();

  await page.locator('[data-folder-path="Research"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'New Note Here', exact: true }).click();
  await page.getByRole('dialog').getByRole('textbox').fill('G note');
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
  const field = page.locator('[data-note-path="/vault/Research/Field notes.md"]');
  const gNote = page.locator('[data-note-path="/vault/Research/G note.md"]');
  await expect(gNote).toBeVisible();
  const fieldBox = await field.boundingBox();
  const gBox = await gNote.boundingBox();
  expect(fieldBox, 'Field notes row visible').not.toBeNull();
  expect(gBox, 'G note row visible').not.toBeNull();
  expect(fieldBox!.y).toBeLessThan(gBox!.y);
  expect(errors).toEqual([]);
});

test('new notes respect a saved custom folder order', async ({ page }) => {
  test.setTimeout(90000);
  await page.addInitScript(() => {
    localStorage.setItem(
      'prism_order_/vault',
      JSON.stringify(['/vault/Research/Field notes.md', '/vault/Loose.md']),
    );
  });
  const errors = await boot(page);
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible();
  await page.locator('[data-folder-path="Research"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'New Note Here', exact: true }).click();
  await page.getByRole('dialog').getByRole('textbox').fill('Alpha note');
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
  const field = page.locator('[data-note-path="/vault/Research/Field notes.md"]');
  const alpha = page.locator('[data-note-path="/vault/Research/Alpha note.md"]');
  await expect(alpha).toBeVisible();
  const fieldBox = await field.boundingBox();
  const alphaBox = await alpha.boundingBox();
  expect(fieldBox!.y).toBeLessThan(alphaBox!.y);
  expect(errors).toEqual([]);
});

test('opening an unloaded note from the notebook resolves and opens it', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page, '?view=notebook&many-root-notes');
  await expect(page.locator('.sidebar')).toBeVisible();
  await waitForAppRevealed(page);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
  const artifact = page.locator('[data-artifact-id="a1"]');
  await expect(artifact).toBeVisible({ timeout: 15000 });
  await artifact.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Save as note', exact: true }).click();
  await page.getByRole('button', { name: 'Open', exact: true }).click();
  await expect(page.locator('.cm-content')).toContainText('Note 03000', { timeout: 15000 });
  expect(errors).toEqual([]);
});

test('startup H1 sync covers all notes of a small vault, including unloaded folders', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page, '?view=editor&h1-sync&slow-folders');
  await expect.poll(() =>
    page.evaluate(() => String((window as any).fixtureNoteContents['/vault/Research/Field notes.md'] ?? '')),
  { timeout: 10000 }).toContain('# Field notes');
  expect(await page.evaluate(() =>
    (window as any).fixtureCalls.some(
      (call: any) => call.command === 'begin_note_save' && call.args.path === '/vault/Research/Field notes.md',
    ),
  )).toBe(true);
  expect(errors).toEqual([]);
});

test('sourceIdsForPaths is retried after a transient failure', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page, '?view=notebook&source-chooser&paged-sources&source-fail-first');
  await expect(page.locator('.sidebar')).toBeVisible();
  await waitForAppRevealed(page);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible();
  await expect(page.getByRole('checkbox', { name: 'Include Loose as notebook source' })).toBeChecked({ timeout: 10000 });
  expect(errors).toEqual([]);
});

test('a second deleted note never replaces the first unsaved draft', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page);
  const emit = (path: string, revision: number) => page.evaluate(([removedPath, rev]) => {
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault', revision: rev, graphVersion: 1, kind: 'deleted', addedNotes: [],
      removedPaths: [removedPath], movedEntries: [], addedFolders: [], removedFolders: [],
    });
  }, [path, revision] as const);
  const saved = (path: string) =>
    page.evaluate((key) => String((window as any).fixtureNoteContents[key] ?? ''), path);
  const banner = page.locator('[data-note-deleted-banner]');

  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await writeDraft(page, ' first-draft');
  await emit('/vault/Loose.md', 1);
  await expect(banner).toContainText('Loose');

  await page.locator('[data-note-path="/vault/Research/Field notes.md"]').click();
  await expect(page.locator('.cm-content')).toContainText('Field notes');
  await writeDraft(page, ' second-draft');
  await emit('/vault/Research/Field notes.md', 2);
  await expect(banner).toContainText('Field notes');

  await banner.getByRole('button', { name: 'Restore', exact: true }).click();
  await expect.poll(() => saved('/vault/Research/Field notes.md')).toContain('second-draft');
  await expect(banner).toContainText('Loose');
  await banner.getByRole('button', { name: 'Restore', exact: true }).click();
  await expect.poll(() => saved('/vault/Loose.md')).toContain('first-draft');
  await expect(banner).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('vault changes are applied while animation frames are paused (minimised window)', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page);
  await page.evaluate(() => {
    window.requestAnimationFrame = () => 0;
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault', revision: 1, graphVersion: 1, kind: 'created',
      addedNotes: [{ path: '/vault/While hidden.md', relativePath: 'While hidden.md', title: 'While hidden', updatedAt: 1 }],
      removedPaths: [], movedEntries: [], addedFolders: [], removedFolders: [],
    });
  });
  await expect(page.locator('[data-note-path="/vault/While hidden.md"]')).toBeVisible();
  expect(errors).toEqual([]);
});
