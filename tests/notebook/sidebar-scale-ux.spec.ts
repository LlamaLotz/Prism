import { test, expect, type Page } from '@playwright/test';

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

test('sidebar pins notes and folders to a Pinned section at the top', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=dark');
  await waitSettled(page);

  // Folders render before notes at the same tree level.
  const folderBeforeNote = await page.evaluate(() => {
    const folder = document.querySelector('.sidebar-tree [data-folder-path="Drafts"]');
    const note = document.querySelector('.sidebar-tree [data-note-path="/vault/Loose.md"]');
    if (!folder || !note) return false;
    return Boolean(folder.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING);
  });
  expect(folderBeforeNote).toBe(true);

  // Pin a note via its context menu.
  await page.locator('[data-note-path="/vault/Loose.md"]').click({ button: 'right' });
  const menu = page.getByRole('menu', { name: 'Vault actions' });
  await expect(menu).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: 'Pin to top', exact: true })).toBeVisible();
  await menu.getByRole('menuitem', { name: 'Pin to top', exact: true }).click();
  await expect(page.locator('[data-pinned-section]')).toBeVisible();
  await expect(page.locator('[data-pinned-section] [data-note-path="/vault/Loose.md"]')).toHaveCount(1);
  // Pinned note moved out of the regular tree (no duplicate row).
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toHaveCount(1);

  // Pin a folder via its context menu.
  await page.locator('[data-folder-path="Research"]').click({ button: 'right' });
  await page.getByRole('menu', { name: 'Vault actions' }).getByRole('menuitem', { name: 'Pin to top', exact: true }).click();
  await expect(page.locator('[data-pinned-section] [data-folder-path="Research"]')).toHaveCount(1);
  await expect(page.locator('[data-folder-path="Research"]')).toHaveCount(1);

  // Unpin the note: it returns to the regular tree and leaves the pinned section.
  await page.locator('[data-pinned-section] [data-note-path="/vault/Loose.md"]').click({ button: 'right' });
  await page.getByRole('menu', { name: 'Vault actions' }).getByRole('menuitem', { name: 'Unpin from top', exact: true }).click();
  await expect(page.locator('[data-pinned-section] [data-note-path="/vault/Loose.md"]')).toHaveCount(0);
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toHaveCount(1);
  expect(errors).toEqual([]);
});

test('large-vault sidebar loads more notes seamlessly on scroll with folders first', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=dark&largevault&manynotes');
  await waitSettled(page);

  // Folders render above root notes.
  const folder = page.locator('[data-folder-path="Projects"]');
  await expect(folder).toBeVisible({ timeout: 30000 });
  const folderBeforeNote = await page.evaluate(() => {
    const folderRow = document.querySelector('.sidebar-tree [data-folder-path="Projects"]');
    const noteRow = document.querySelector('.sidebar-tree [data-note-path="/vault/Loose.md"]');
    if (!folderRow || !noteRow) return false;
    return Boolean(folderRow.compareDocumentPosition(noteRow) & Node.DOCUMENT_POSITION_FOLLOWING);
  });
  expect(folderBeforeNote).toBe(true);

  await folder.getByText('Projects', { exact: true }).click();
  await expect(page.locator('[data-note-path="/vault/Projects/Note 001.md"]')).toBeVisible({ timeout: 15000 });
  // First page only (100 notes), no visible "Load more" button.
  await expect(page.getByRole('button', { name: /Load more notes/i })).toHaveCount(0);
  await expect(page.locator('[data-note-path^="/vault/Projects/Note "]')).toHaveCount(100);

  // Scrolling to the bottom of the sidebar tree auto-loads the next page.
  await page.locator('.sidebar-tree').evaluate((el) => {
    el.scrollTop = el.scrollHeight;
  });
  await expect(page.locator('[data-note-path="/vault/Projects/Note 101.md"]')).toHaveCount(1, { timeout: 15000 });
  await expect(page.locator('[data-note-path^="/vault/Projects/Note "]')).toHaveCount(200);
  await expect(page.getByRole('button', { name: /Load more notes/i })).toHaveCount(0);
  expect(errors).toEqual([]);
});
