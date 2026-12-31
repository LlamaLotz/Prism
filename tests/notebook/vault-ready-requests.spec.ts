import { test, expect, type Page } from '@playwright/test';

// The backend answers chats and background jobs only once a vault is open.
const URL = '/tests/notebook/app-harness.html';
const COMMANDS = ['list_chat_sessions', 'list_knowledge_jobs', 'list_approvals'];

const asked = (page: Page) => page.evaluate((commands) =>
  commands.map((command) => (window as any).fixtureCalls.filter((call: any) => call.command === command).length),
COMMANDS);

/** Keeps every toast that ever appears, also one that is dismissed again. */
async function recordErrors(page: Page) {
  await page.addInitScript(() => {
    const seen: string[] = [];
    (window as any).fixtureSeenErrors = seen;
    new MutationObserver(() => {
      const text = document.body?.textContent ?? '';
      for (const error of ['Open a vault first', 'Unable to refresh activity']) {
        if (text.includes(error) && !seen.includes(error)) seen.push(error);
      }
    }).observe(document, { subtree: true, childList: true, characterData: true });
  });
}
const seenErrors = (page: Page) => page.evaluate(() => (window as any).fixtureSeenErrors);

test('chats and jobs are asked for once the vault has opened, without an error before', async ({ page }) => {
  await recordErrors(page);
  await page.goto(`${URL}?view=editor&open-vault&open-gate`);
  await expect.poll(() => page.evaluate(() => (window as any).fixturePendingOpens?.() ?? 0), { timeout: 45000 }).toBeGreaterThan(0);
  await page.waitForTimeout(500);
  expect(await asked(page)).toEqual([0, 0, 0]);

  await page.evaluate(() => (window as any).fixtureReleaseOpens());
  await expect.poll(async () => Math.min(...await asked(page)), { timeout: 15000 }).toBeGreaterThan(0);
  expect(await seenErrors(page)).toEqual([]);
});

test('chats and jobs are read again after a vault switch', async ({ page }) => {
  await recordErrors(page);
  await page.goto(`${URL}?view=editor&open-vault&vault-switch`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await expect.poll(async () => Math.min(...await asked(page)), { timeout: 15000 }).toBeGreaterThan(0);

  await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).click();
  const askedAfterOpening = (command: string) => page.evaluate((name) => {
    const calls: any[] = (window as any).fixtureCalls;
    const opened = calls.findIndex((call) => call.command === 'open_vault' && call.args.vaultPath === '/vault2');
    return opened >= 0 && calls.slice(opened + 1).some((call) => call.command === name);
  }, command);
  for (const command of COMMANDS) {
    await expect.poll(() => askedAfterOpening(command), { timeout: 15000 }).toBe(true);
  }
  expect(await seenErrors(page)).toEqual([]);
});

test('without a configured vault nothing is asked and nothing fails', async ({ page }) => {
  await recordErrors(page);
  await page.goto(`${URL}?view=editor&open-vault&no-vault`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await page.waitForTimeout(1000);
  expect(await asked(page)).toEqual([0, 0, 0]);
  expect(await seenErrors(page)).toEqual([]);
});
