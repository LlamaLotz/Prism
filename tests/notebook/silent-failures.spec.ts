import { test, expect, type Page } from '@playwright/test';

// A failure the person would otherwise take for success is said out loud.
const STUDY = '/tests/notebook/study-harness.html';
const APP = '/tests/notebook/app-harness.html';
const failing = (page: Page, commands: Record<string, string>) =>
  page.addInitScript((commands) => { (window as any).fixtureFail = commands; }, commands);
const alert = (page: Page, text: string) => page.getByRole('alert').filter({ hasText: text });

test('stored materials that cannot be listed', async ({ page }) => {
  await failing(page, { artifacts: 'database disk image is malformed' });
  await page.goto(STUDY);
  await expect(alert(page, 'Could not load your stored materials.')).toBeVisible();
});

for (const [reason, shown] of [['Access is denied. (os error 5)', 1], ['The system cannot find the file specified. (os error 2)', 0]] as const) {
  test(`saved podcast audio that fails with "${reason}"`, async ({ page }) => {
    await failing(page, { study_podcast_audio: reason });
    await page.goto(`${STUDY}?podcastStudio`);
    await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
    await page.getByRole('button', { name: 'A conversation about learning', exact: false }).click();
    await expect(page.getByRole('button', { name: 'Generate Podcast Audio' })).toBeVisible();
    await expect.poll(() => page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'study_podcast_audio'))).toBe(true);
    await expect(alert(page, 'The saved audio for this podcast could not be loaded.')).toHaveCount(shown);
  });
}

test('recent research that cannot be listed', async ({ page }) => {
  await failing(page, { research_list: 'database is locked' });
  await page.goto(`${APP}?view=editor`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await page.getByRole('button', { name: 'Research', exact: true }).first().click();
  await page.getByRole('menuitem', { name: 'Quick research' }).click();
  await expect(alert(page, 'Could not load your recent research.')).toBeVisible();
});

test('paste and copy path that the clipboard refuses', async ({ page }) => {
  await page.addInitScript(() => {
    const refuse = () => Promise.reject(new Error('denied'));
    Object.defineProperty(navigator, 'clipboard', { value: { readText: refuse, writeText: refuse } });
  });
  await page.goto(`${APP}?view=editor`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await page.locator('.cm-content').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Paste' }).click();
  await expect(alert(page, 'Could not read the clipboard.')).toBeVisible();
  await page.getByRole('button', { name: 'Tools', exact: true }).click();
  await page.getByRole('menu', { name: 'Tools' }).getByRole('button', { name: 'Note', exact: true }).click();
  await page.getByRole('menu', { name: 'Note' }).getByRole('button', { name: 'Note metadata' }).click();
  await page.getByTitle('Copy full path').click();
  await expect(alert(page, 'Could not copy the path.')).toBeVisible();
});
