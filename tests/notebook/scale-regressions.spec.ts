import { test, expect, type Page } from '@playwright/test';

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

test('large-vault root excludes nested notes until their folder is expanded', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=dark&largevault');
  await waitSettled(page);

  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible({ timeout: 30000 });
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toHaveCount(0);
  await page.locator('[data-folder-path="Research"]').getByText('Research', { exact: true }).click();
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible({ timeout: 15000 });
  expect(errors).toEqual([]);
});

test('index progress reconciles the paged sidebar without collapsing expanded folders', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=dark&largevault&manynotes');
  await waitSettled(page);

  const folder = page.locator('[data-folder-path="Projects"]');
  await expect(folder).toBeVisible({ timeout: 30000 });
  await folder.getByText('Projects', { exact: true }).click();
  await expect(page.locator('[data-note-path="/vault/Projects/Note 001.md"]')).toBeVisible({ timeout: 15000 });
  await expect(page.locator('[data-note-path^="/vault/Projects/Note "]')).toHaveCount(100);

  await page.evaluate(() => {
    const tree = document.querySelector('.sidebar-tree') as HTMLElement | null;
    if (tree) tree.scrollTop = 240;
    const emit = (window as any).fixtureEmit;
    for (let i = 1; i <= 4; i += 1) {
      emit('vault-index-progress', {
        vaultPath: '/vault',
        phase: 'indexing',
        processed: i * 2500,
        total: 10000,
      });
    }
  });
  await page.waitForTimeout(2000);
  await expect(folder).toHaveAttribute('aria-expanded', 'true');
  await expect(page.locator('[data-note-path^="/vault/Projects/Note "]')).toHaveCount(100);
  await expect(page.locator('[data-sidebar-index-status]')).toBeVisible();
  expect(errors).toEqual([]);
});

test('selecting notes and plain typing do not reload the vault graph', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=dark&manynotes');
  await waitSettled(page);

  const graphCalls = () =>
    page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'get_graph').length);
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible({ timeout: 30000 });
  await expect(page.locator('[data-note-path="/vault/Projects/Note 001.md"]')).toBeVisible({ timeout: 30000 });
  await expect.poll(graphCalls, { timeout: 10000 }).toBeGreaterThan(0);
  await page.waitForTimeout(300);
  const before = await graphCalls();

  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await page.locator('[data-note-path="/vault/Projects/Note 001.md"]').click({ timeout: 15000 });
  await page.locator('[data-note-path="/vault/Projects/Note 002.md"]').click();
  await page.waitForTimeout(1200);
  expect(await graphCalls()).toBe(before);

  const editor = page.locator('[data-region="editor"] .cm-content');
  await editor.click();
  await page.keyboard.type(' plain typing without links');
  await page.waitForTimeout(2600);
  expect(await graphCalls()).toBe(before);
  expect(errors).toEqual([]);
});
