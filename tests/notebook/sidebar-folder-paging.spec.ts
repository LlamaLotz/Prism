import { test, expect, type Page } from '@playwright/test';

// A vault with thousands of folders, every one expanded (the default).
const URL = '/tests/notebook/app-harness.html';
const FOLDERS = 3000;

async function boot(page: Page, search: string) {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}${search}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await expect(page.locator('[data-note-path="/vault/Folder 00001/Deep 00001.md"]')).toBeVisible({ timeout: 20000 });
  return errors;
}

const folderPageCalls = (page: Page) => page.evaluate(() =>
  (window as any).fixtureCalls.filter(
    (call: any) => call.command === 'get_vault_tree_snapshot' && call.args.parentRelativePath,
  ).length,
);

/** Scrolls to the end until the last folder's note is in; pages add rows on the way. */
async function scrollToLastFolder(page: Page) {
  const last = String(FOLDERS).padStart(5, '0');
  const note = page.locator(`[data-note-path="/vault/Folder ${last}/Deep ${last}.md"]`);
  await expect(async () => {
    await page.locator('.sidebar-tree').evaluate((element) => { element.scrollTop = element.scrollHeight; });
    await expect(note).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 30000 });
}

/** Resolves once no folder page is running or newly asked for. */
async function folderPagesSettled(page: Page) {
  let previous = -1;
  await expect.poll(async () => {
    const calls = await folderPageCalls(page);
    const running = await page.evaluate(() => (window as any).fixtureFolderPageLoad.running);
    const settled = running === 0 && calls === previous;
    previous = calls;
    return settled;
  }, { timeout: 30000, intervals: [500] }).toBe(true);
}

for (const theme of ['industrial', 'gloss']) {
  test(`searching a ${theme} tree with thousands of folders asks for no folder pages`, async ({ page }) => {
    test.setTimeout(120000);
    const errors = await boot(page, `?view=editor&many-folders=${FOLDERS}&theme=${theme}`);
    await folderPagesSettled(page);
    const before = await folderPageCalls(page);
    // Only the rows on screen (plus the overscan) were asked for.
    expect(before).toBeLessThan(100);

    const input = page.getByLabel('Search notes');
    await input.fill('deep');
    await expect(page.locator('.sidebar-tree [data-folder-path]')).toHaveCount(0);
    await folderPagesSettled(page);
    expect(await folderPageCalls(page)).toBe(before);

    // Clearing the search brings the tree back, and lazy loading still works.
    await input.fill('');
    await expect(page.locator('[data-folder-path="Folder 00001"]')).toBeVisible();
    await scrollToLastFolder(page);
    await folderPagesSettled(page);
    expect(await folderPageCalls(page)).toBeLessThan(250);
    expect(errors).toEqual([]);
  });
}

test('only a few folder pages run at once, and folders scrolled past are dropped', async ({ page }) => {
  test.setTimeout(120000);
  const errors = await boot(page, `?view=editor&many-folders=${FOLDERS}&slow-folders`);
  const tree = page.locator('.sidebar-tree');
  for (const fraction of [0.2, 0.4, 0.6, 0.8, 1]) {
    await tree.evaluate((element, at) => { element.scrollTop = element.scrollHeight * at; }, fraction);
    await page.waitForTimeout(100);
  }
  await scrollToLastFolder(page);
  await folderPagesSettled(page);
  const load = await page.evaluate(() => (window as any).fixtureFolderPageLoad);
  expect(load.peak).toBeLessThanOrEqual(4);
  // Five screens were passed; only the last one had to be completed.
  expect(await folderPageCalls(page)).toBeLessThan(120);
  expect(errors).toEqual([]);
});
