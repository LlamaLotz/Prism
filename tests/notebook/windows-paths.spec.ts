import { test, expect, type Page } from '@playwright/test';

// A Windows vault: the backend sends native paths with backslashes, and renames
// as vault-relative `/` paths. Both have to meet on one sidebar row.
const URL = '/tests/notebook/app-harness.html';
const ROOT = 'C:\\Users\\me\\vault';
const win = (relative: string) => `${ROOT}\\${relative.replace(/\//g, '\\')}`;

const boot = async (page: Page, search = '') => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}?windows&view=editor${search}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await expect(row(page, 'Loose.md')).toBeVisible();
  await expect(row(page, 'Research/Field notes.md')).toBeVisible();
  return errors;
};

const escaped = (value: string) => value.replace(/\\/g, '\\\\');
const row = (page: Page, relative: string) => page.locator(`[data-note-path="${escaped(win(relative))}"]`);
/** The sidebar's note rows, as sorted vault-relative paths in the backend's form. */
const rows = (page: Page) => page.locator('[data-note-path]').evaluateAll(
  (all, root) => all.map((el) => el.getAttribute('data-note-path')!.replace(`${root}\\`, '')).sort(),
  ROOT,
);
const initial = ['Drafts\\Field notes.md', 'Loose.md', 'Research\\Field notes.md'];

let revision = 0;
const delta = (page: Page, change: Record<string, unknown>) => page.evaluate(
  (payload) => (window as any).fixtureEmit('vault-tree-delta', payload),
  {
    vaultPath: ROOT, revision: ++revision, graphVersion: 1, kind: 'moved',
    addedNotes: [], removedPaths: [], movedEntries: [], addedFolders: [], removedFolders: [], ...change,
  },
);
const created = (page: Page, relative: string) => delta(page, {
  kind: 'created',
  addedNotes: [{ path: win(relative), relativePath: relative, title: relative.split('/').pop()!.replace(/\.md$/, ''), updatedAt: 2 }],
});
const renamed = (page: Page, from: string, to: string, kind = 'note') =>
  delta(page, { movedEntries: [{ kind, oldRelativePath: from, newRelativePath: to }] });
const deleted = (page: Page, relative: string) => delta(page, { kind: 'deleted', removedPaths: [win(relative)] });

const writes = (page: Page) => page.evaluate(() => (window as any).fixtureCalls
  .filter((call: any) => call.command === 'write_file')
  .map((call: any) => ({ path: call.args.filePath as string, content: call.args.content as string })));

const renameInApp = async (page: Page, relative: string, title: string) => {
  await row(page, relative).hover();
  await row(page, relative).getByTitle('Rename Note').click();
  await page.getByRole('dialog').getByRole('textbox').fill(title);
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
};

test('a note renamed and then deleted outside leaves no row, and the names can be used again', async ({ page }) => {
  const errors = await boot(page);
  for (let round = 0; round < 2; round += 1) {
    await created(page, 'Research/Plain ren.md');
    await expect(row(page, 'Research/Plain ren.md')).toBeVisible();
    await renamed(page, 'Research/Plain ren.md', 'Research/Plain ren2.md');
    await expect(row(page, 'Research/Plain ren2.md')).toBeVisible();
    await expect.poll(() => rows(page)).toEqual([...initial, 'Research\\Plain ren2.md'].sort());
    await deleted(page, 'Research/Plain ren2.md');
    await expect.poll(() => rows(page)).toEqual(initial);
  }
  expect(errors).toEqual([]);
});

test('the open note renamed outside keeps its unsaved text and saves to the new name', async ({ page }) => {
  const errors = await boot(page, '&slowsave');
  await row(page, 'Loose.md').click();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' draft-must-survive');
  await renamed(page, 'Loose.md', 'Looser.md');
  await expect(row(page, 'Looser.md')).toBeVisible();
  await expect(page.locator('.cm-content')).toContainText('draft-must-survive');
  await expect(page.locator('[data-note-deleted-banner]')).toHaveCount(0);
  await page.keyboard.press('Control+s');
  await expect.poll(async () => (await writes(page)).filter((w) => w.content.includes('draft-must-survive')).at(-1)?.path)
    .toBe(win('Looser.md'));
  // The old name is not written again, which would bring the file back.
  expect((await writes(page)).filter((w) => w.path !== win('Looser.md'))).toEqual([]);
  expect(await rows(page)).toEqual(['Drafts\\Field notes.md', 'Looser.md', 'Research\\Field notes.md']);
  expect(errors).toEqual([]);
});

test('a folder moved outside, then a note inside it deleted', async ({ page }) => {
  const errors = await boot(page);
  await renamed(page, 'Research', 'Drafts/Research', 'folder');
  await expect(row(page, 'Drafts/Research/Field notes.md')).toBeVisible();
  await deleted(page, 'Drafts/Research/Field notes.md');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Loose.md']);
  expect(errors).toEqual([]);
});

test('a note renamed in the app, then edited, renamed and deleted outside', async ({ page }) => {
  const errors = await boot(page);
  await row(page, 'Loose.md').click();
  await renameInApp(page, 'Loose.md', 'Mine');
  await expect(row(page, 'Mine.md')).toBeVisible();
  // The backend reports its own rename, then an outside edit of the file.
  await renamed(page, 'Loose.md', 'Mine.md');
  await created(page, 'Mine.md');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Mine.md', 'Research\\Field notes.md']);
  await renamed(page, 'Mine.md', 'Theirs.md');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Research\\Field notes.md', 'Theirs.md']);
  await deleted(page, 'Theirs.md');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Research\\Field notes.md']);
  await expect(page.locator('[data-note-deleted-banner]')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('a rename in the app that changes only letter case', async ({ page }) => {
  const errors = await boot(page);
  await row(page, 'Loose.md').click();
  await renameInApp(page, 'Loose.md', 'LOOSE');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'LOOSE.md', 'Research\\Field notes.md']);
  await renamed(page, 'Loose.md', 'LOOSE.md');
  await deleted(page, 'LOOSE.md');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Research\\Field notes.md']);
  expect(errors).toEqual([]);
});

test('a folder renamed in the app, then the open note with unsaved text deleted outside', async ({ page }) => {
  const errors = await boot(page, '&slowsave');
  await row(page, 'Research/Field notes.md').click();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' draft-in-folder');
  await page.locator('[data-folder-path="Research"]').first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Rename Folder' }).click();
  await page.getByRole('dialog').getByRole('textbox').fill('Studies');
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
  await expect(row(page, 'Studies/Field notes.md')).toBeVisible();
  await renamed(page, 'Research', 'Studies', 'folder');
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' and-more');
  await deleted(page, 'Studies/Field notes.md');
  await expect(page.locator('[data-note-deleted-banner]')).toBeVisible();
  await expect(page.locator('.cm-content')).toContainText('draft-in-folder');
  await expect(page.locator('.cm-content')).toContainText('and-more');
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Loose.md']);
  expect(errors).toEqual([]);
});

test('the open note with unsaved text renamed in the app keeps it, and the old name is not written', async ({ page }) => {
  const errors = await boot(page, '&slowsave');
  await row(page, 'Loose.md').click();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' draft-must-survive');
  await renameInApp(page, 'Loose.md', 'Mine');
  await expect(row(page, 'Mine.md')).toBeVisible();
  await renamed(page, 'Loose.md', 'Mine.md');
  await expect(page.locator('.cm-content')).toContainText('draft-must-survive');
  // And renamed once more, outside.
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' and-more');
  await renamed(page, 'Mine.md', 'Theirs.md');
  await expect(row(page, 'Theirs.md')).toBeVisible();
  await expect(page.locator('.cm-content')).toContainText('and-more');
  await page.keyboard.press('Control+s');
  await expect.poll(async () => (await writes(page)).filter((w) => w.content.includes('and-more')).at(-1)?.path)
    .toBe(win('Theirs.md'));
  // Saving before the rename is fine; afterwards it would bring the file back.
  const late = await page.evaluate((old) => {
    const calls = (window as any).fixtureCalls;
    const moved = calls.findIndex((call: any) => call.command === 'relocate_vault_entry');
    return calls.slice(moved).filter((call: any) => call.command === 'write_file' && call.args.filePath === old).length;
  }, win('Loose.md'));
  expect(late).toBe(0);
  await expect(page.locator('[data-note-deleted-banner]')).toHaveCount(0);
  await expect.poll(() => rows(page)).toEqual(['Drafts\\Field notes.md', 'Research\\Field notes.md', 'Theirs.md']);
  expect(errors).toEqual([]);
});
