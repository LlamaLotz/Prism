import { test, expect, type Page } from '@playwright/test';

// Every opened vault gets its embedding backfill, not only the first of a session.
const URL = '/tests/notebook/app-harness.html';

const calls = (page: Page) =>
  page.evaluate(() => (window as any).fixtureCalls.map((call: any) => [call.command, call.args?.vaultPath]));
const backfills = async (page: Page) =>
  (await calls(page)).filter(([command]: string[]) => command === 'backfill_embeddings').length;

test('a vault opened later is backfilled too, once it has been opened', async ({ page }) => {
  await page.goto(`${URL}?view=editor&slow-backfill&open-vault&open-gate&vault-switch`);
  await expect.poll(() => page.evaluate(() => (window as any).fixturePendingOpens()), { timeout: 45000 }).toBeGreaterThan(0);
  await page.evaluate(() => (window as any).fixtureReleaseOpens());
  await expect.poll(() => backfills(page), { timeout: 45000 }).toBe(1);

  await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).click();
  await expect.poll(() => page.evaluate(() => (window as any).fixturePendingOpens())).toBeGreaterThan(0);
  await page.waitForTimeout(1000);
  // The backend still has the first vault open: a backfill now would be its.
  expect(await backfills(page)).toBe(1);

  await page.evaluate(() => (window as any).fixtureReleaseOpens());
  await expect.poll(() => backfills(page), { timeout: 15000 }).toBe(2);
  const commands = await calls(page);
  const secondBackfill = commands.map(([command]: string[]) => command).lastIndexOf('backfill_embeddings');
  const secondTree = commands.findIndex(
    ([command, vault]: string[]) => command === 'get_vault_tree_snapshot' && vault === '/vault2',
  );
  expect(secondTree).toBeGreaterThan(-1);
  expect(secondBackfill).toBeGreaterThan(secondTree);
  await page.waitForTimeout(1000);
  expect(await backfills(page)).toBe(2);
});
