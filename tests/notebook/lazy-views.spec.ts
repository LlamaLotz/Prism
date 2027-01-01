import { test, expect } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

/** A view's script that does not arrive: the page says so and can start over. */
test('a view that failed to load is offered a reload, which brings it back', async ({ page }) => {
  let failed = 0;
  await page.route('**/src/components/SettingsPage.tsx*', (route) => {
    // Only the first request fails; Chromium remembers that for this page.
    if (failed++) return route.continue();
    return route.abort();
  });
  await page.goto('/tests/notebook/app-harness.html');
  await waitForAppRevealed(page);
  await page.keyboard.press('Control+,');
  await expect(page.getByRole('heading', { name: 'Settings could not be displayed' })).toBeVisible();
  await page.getByRole('button', { name: 'Reload Prism' }).click();
  await waitForAppRevealed(page);
  await page.keyboard.press('Control+,');
  await expect(page.locator('.settings-page-overlay')).toBeVisible();
});

test('the graph and three.js are not loaded by a start that shows notes', async ({ page }) => {
  const asked: string[] = [];
  page.on('request', (request) => asked.push(new URL(request.url()).pathname));
  await page.goto('/tests/notebook/app-harness.html');
  await waitForAppRevealed(page);
  // The views preloaded in idle time have arrived once this one has.
  await expect.poll(() => asked.some((path) => path.endsWith('/BatchImportReview.tsx'))).toBe(true);
  expect(asked.filter((path) => /GraphView3D|GraphBrain3D|\/three\.js|three_examples/.test(path))).toEqual([]);
});
