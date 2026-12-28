import { test, expect, type Page } from '@playwright/test';

const appUrl = '/tests/notebook/app-harness.html';

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

test('large-vault mode loads notes and folders through paged queries', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark&largevault`);
  await waitSettled(page);

  // Root note comes from list_notes, not from the index_vault payload.
  const loose = page.locator('[data-note-path="/vault/Loose.md"]');
  await expect(loose).toBeVisible({ timeout: 30000 });
  // Root folders come from the materialized folder page.
  const research = page.locator('[data-folder-path="Research"]');
  await expect(research).toBeVisible();
  await expect(research).toHaveAttribute('aria-expanded', 'false');

  const calls = await page.evaluate(() =>
    (window as any).fixtureCalls.map((call: any) => call.command),
  );
  expect(calls).toContain('list_notes');
  expect(calls).toContain('list_folders');

  // Expanding a folder fetches its notes from the paged endpoint.
  await research.getByText('Research', { exact: true }).click();
  await expect(research).toHaveAttribute('aria-expanded', 'true');
  const nested = page.locator('[data-note-path="/vault/Research/Field notes.md"]');
  await expect(nested).toBeVisible({ timeout: 15000 });

  // Selecting a paged note loads it normally in the editor.
  await loose.click();
  const content = page.locator('[data-region="editor"] .cm-content');
  await expect(content).toContainText('# Loose', { timeout: 15000 });
  expect(errors).toEqual([]);
});
