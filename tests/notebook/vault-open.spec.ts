import { test, expect, type Page } from '@playwright/test';

// Opening a vault must never load every note: the app opens it, then reads the
// tree page by page.
const URL = '/tests/notebook/app-harness.html';
const open = (page: Page, flags: string) => page.goto(`${URL}?view=editor&open-vault${flags}`);
const settled = (page: Page) =>
  expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
const calls = (page: Page, command: string) =>
  page.evaluate((name) => (window as any).fixtureCalls.filter((call: any) => call.command === name).length, command);
const status = (page: Page) => page.locator('[data-sidebar-index-status]').first();
const loose = (page: Page) => page.locator('[data-note-path="/vault/Loose.md"]');

test('a backend that answers VAULT_CHANGED until opened is opened, never fully indexed', async ({ page }) => {
  await open(page, '');
  await settled(page);
  await expect(loose(page)).toBeVisible();
  expect(await calls(page, 'open_vault')).toBeGreaterThan(0);
  expect(await calls(page, 'index_vault')).toBe(0);
});

test('a vault that cannot be opened shows the error and retries without a full index', async ({ page }) => {
  await open(page, '&open-missing');
  await settled(page);
  await expect(status(page)).toContainText('Vault folder does not exist', { timeout: 15000 });
  const before = await calls(page, 'open_vault');
  await page.locator('.sidebar-index-status__retry').click();
  await expect.poll(() => calls(page, 'open_vault')).toBeGreaterThan(before);
  expect(await calls(page, 'index_vault')).toBe(0);
});

test('the first index of a new vault shows progress, then fills the sidebar', async ({ page }) => {
  await open(page, '&first-index');
  await settled(page);
  await expect(status(page)).toBeVisible();
  await expect(page.getByText('Notes will appear here as indexing progresses.')).toBeVisible();
  await page.evaluate(() =>
    (window as any).fixtureEmit('vault-index-progress', { vaultPath: '/vault', phase: 'indexing', processed: 2, total: 800, folders: null }),
  );
  await expect(status(page)).toContainText('Indexing notes… 2 / 800');
  // The size is still unknown, so a watcher event must not load the whole list.
  await page.evaluate(() => (window as any).fixtureEmit('vault-changed', { path: '/vault/Loose.md', kind: 'modified' }));
  await page.waitForTimeout(900);
  expect(await calls(page, 'index_vault')).toBe(0);
  await page.evaluate(() => (window as any).fixtureFinishIndex());
  await expect(loose(page)).toBeVisible({ timeout: 15000 });
  await expect(page.locator('[data-sidebar-index-status]')).toHaveCount(0);
  expect(await calls(page, 'index_vault')).toBe(0);
});

test('a failed background index shows the error and Retry opens the vault again', async ({ page }) => {
  await open(page, '&first-index');
  await settled(page);
  await expect(status(page)).toBeVisible();
  await page.evaluate(() =>
    (window as any).fixtureEmit('vault-index-progress', { vaultPath: '/vault', phase: 'error', processed: 0, total: 0, folders: null, error: 'disk gone' }),
  );
  await expect(status(page)).toContainText('Index failed: disk gone');
  const before = await calls(page, 'open_vault');
  await page.locator('.sidebar-index-status__retry').click();
  await expect.poll(() => calls(page, 'open_vault')).toBeGreaterThan(before);
  await expect(status(page)).not.toContainText('disk gone');
});

test('switching A -> B -> A quickly ends on A with only its rows', async ({ page }) => {
  await open(page, '&open-gate&vault-switch');
  const pending = () => page.evaluate(() => (window as any).fixturePendingOpens() as number);
  await expect.poll(pending, { timeout: 45000 }).toBeGreaterThan(0);
  await page.evaluate(() => (window as any).fixtureReleaseOpens());
  await settled(page);
  await expect(loose(page)).toBeVisible();
  const change = async (folder: string) => {
    await page.evaluate((next) => { (window as any).fixtureNextFolder = next; }, folder);
    await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).first().click();
    await expect
      .poll(() => page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'open_vault').at(-1)?.args.vaultPath))
      .toBe(folder);
  };
  await change('/vault2');
  await change('/vault');
  await page.evaluate(() => (window as any).fixtureReleaseOpens());
  await expect(loose(page)).toBeVisible({ timeout: 15000 });
  await page.waitForTimeout(500);
  expect(await page.evaluate(() => (window as any).fixtureOpenedVault())).toBe('/vault');
  // `vault-switch` also holds the first vault's folder pages until released.
  await page.evaluate(() => (window as any).fixtureReleaseVaultOne());
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible();
  await expect(page.locator('[data-note-path^="/vault2/"]')).toHaveCount(0);
  await expect(page.locator('.sidebar-index-status__error')).toHaveCount(0);
  expect(await calls(page, 'index_vault')).toBe(0);
});

test('only the Refresh action asks the backend to rescan the vault', async ({ page }) => {
  await open(page, '');
  await settled(page);
  await expect(loose(page)).toBeVisible();
  const rescans = () => page.evaluate(() => (window as any).fixtureCalls.filter(
    (call: any) => call.command === 'get_vault_tree_snapshot' && call.args.rescan).length);
  await page.evaluate(() => (window as any).fixtureEmit('vault-tree-resync', { vaultPath: '/vault', revision: 2, graphVersion: 1, reason: 'bulk' }));
  await page.waitForTimeout(600);
  expect(await rescans()).toBe(0);
  await page.locator('.sidebar').getByRole('button', { name: 'Sync / Refresh Notes' }).click();
  await expect.poll(rescans).toBe(1);
});
