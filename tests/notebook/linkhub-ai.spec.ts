import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

const bootEditor = async (page: Page, suffix: string, content: string) => {
  await page.goto(`/tests/notebook/app-harness.html?view=editor&research${suffix}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.evaluate((text) => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = text;
  }, content);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('Loose');
};

test('LinkHub keyword Deny is non-destructive and sequential Approve never corrupts UTF-16 emoji offsets', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));

  // Deny must only persist the dismissal; note text stays untouched.
  await bootEditor(page, '&mentions', '# Loose\n\n🧪 Field notes stay right here.\n');
  const approveOrDeny = page.locator('.linkhub-panel');
  await expect(approveOrDeny.getByRole('button', { name: 'Deny suggestion' }).first()).toBeVisible({ timeout: 10000 });
  await page.locator('.linkhub-panel').getByRole('button', { name: 'Deny suggestion' }).first().click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('🧪 Field notes stay right here.');
  await expect(page.locator('[data-region="editor"] .cm-content')).not.toContainText('[[');
  const deniedCalls = await page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'add_denied_link'));
  expect(deniedCalls.length).toBeGreaterThanOrEqual(1);

  // Two mentions after an emoji (non-BMP UTF-16 code unit shift).
  await page.goto('/tests/notebook/app-harness.html?view=editor&research&mentions');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = '# Loose\n\n🧪 Field notes explain transport. Later Field notes matter.\n';
  });
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  const approvals = page.locator('.linkhub-panel').getByRole('button', { name: 'Approve suggestion' });
  await expect(approvals).toHaveCount(2, { timeout: 10000 });
  await approvals.first().click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('🧪 [[Field notes]] explain transport.');
  await expect(approvals).toHaveCount(1);
  await approvals.first().click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('Later [[Field notes]] matter.');
  const text = await page.locator('[data-region="editor"] .cm-content').innerText();
  expect(text).toContain('🧪 [[Field notes]] explain transport. Later [[Field notes]] matter.');
  expect(text).not.toContain('[[Field notes]] Field notes');
  expect(errors).toEqual([]);
});
