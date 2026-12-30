import { test, expect, type Page } from '@playwright/test';

// The app shell must only load a graph for a vault the backend has activated and
// whose size is known.
const URL = '/tests/notebook/app-harness.html';

const open = async (page: Page, search: string) => {
  await page.goto(`${URL}?view=editor${search}`);
};
const settled = (page: Page) =>
  expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
const openGraph = async (page: Page) => {
  await page.keyboard.press('Control+2');
  await expect(page.locator('[data-region="graph"]')).toBeVisible({ timeout: 15000 });
};
const calls = (page: Page, command: string) =>
  page.evaluate((name) => (window as any).fixtureCalls.filter((call: any) => call.command === name).length, command);
const loads = (page: Page) => page.evaluate(() => (window as any).fixtureGraphLoads as Array<{ backend: string }>);

test('a vault of unknown size never asks for the whole graph, and loads once the size is known', async ({ page }) => {
  await open(page, '&graph-scale&graph-reconciling');
  await settled(page);
  await openGraph(page);
  await page.waitForTimeout(1500);
  expect(await calls(page, 'get_graph')).toBe(0);
  await page.evaluate(() =>
    (window as any).fixtureEmit('vault-tree-resync', { vaultPath: '/vault', revision: 2, graphVersion: 1, reason: 'bulk' }),
  );
  await expect.poll(async () => (await loads(page)).length, { timeout: 15000 }).toBeGreaterThan(0);
  expect(await calls(page, 'get_graph')).toBe(0);
});

test('after a vault switch nothing is loaded until the new vault is active', async ({ page }) => {
  await open(page, '&graph-scale&graph-gate&vault-switch');
  await expect.poll(() => calls(page, 'get_vault_tree_snapshot'), { timeout: 45000 }).toBeGreaterThan(0);
  await page.evaluate(() => (window as any).fixtureActivateVault());
  await settled(page);
  await openGraph(page);
  await expect.poll(async () => (await loads(page)).length, { timeout: 15000 }).toBeGreaterThan(0);
  const before = (await loads(page)).length;

  await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).click();
  await expect
    .poll(() => page.evaluate(() => (window as any).fixtureSettings.vaultPath && (window as any).fixtureCalls.some(
      (call: any) => call.command === 'get_vault_tree_snapshot' && call.args.vaultPath === '/vault2',
    )))
    .toBe(true);
  await page.waitForTimeout(1500);
  // The backend still holds the old vault, so its graph must not be requested.
  expect((await loads(page)).slice(before)).toEqual([]);
  expect(await calls(page, 'get_graph')).toBe(0);

  await page.evaluate(() => (window as any).fixtureActivateVault());
  await expect.poll(async () => (await loads(page)).length, { timeout: 15000 }).toBeGreaterThan(before);
  expect((await loads(page)).slice(before).every((load) => load.backend === '/vault2')).toBe(true);
});

test('a real empty vault still loads its graph', async ({ page }) => {
  await open(page, '&empty');
  await settled(page);
  await openGraph(page);
  await expect.poll(() => calls(page, 'get_graph'), { timeout: 15000 }).toBeGreaterThan(0);
});

test('a backend without a graph version command still loads the graph of a small vault', async ({ page }) => {
  await open(page, '&no-graph-version');
  await settled(page);
  await openGraph(page);
  await expect.poll(() => calls(page, 'get_graph'), { timeout: 15000 }).toBeGreaterThan(0);
});

test('switching between small vaults reloads the graph from the new vault even at the same version', async ({ page }) => {
  await open(page, '&graph-gate&vault-switch');
  await expect.poll(() => calls(page, 'get_vault_tree_snapshot'), { timeout: 45000 }).toBeGreaterThan(0);
  await page.evaluate(() => (window as any).fixtureActivateVault());
  await settled(page);
  await openGraph(page);
  await expect.poll(async () => (await loads(page)).length, { timeout: 15000 }).toBeGreaterThan(0);
  const before = (await loads(page)).length;

  await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).click();
  await page.waitForTimeout(1500);
  expect((await loads(page)).slice(before)).toEqual([]);

  await page.evaluate(() => (window as any).fixtureActivateVault());
  await expect.poll(async () => (await loads(page)).slice(before).map((load) => load.backend), { timeout: 15000 })
    .toContain('/vault2');
});
