import { test, expect } from '@playwright/test';

test('Brain node size is set in Settings only and still reaches the Brain', async ({ page }) => {
  test.setTimeout(90000);
  page.on('pageerror', (error) => { throw error; });
  await page.addInitScript(() => localStorage.setItem('prism_graph_mode', '3d'));
  await page.goto('/tests/notebook/app-harness.html?view=graph&graph3d=brain&theme=industrial&mode=dark');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const brain = page.locator('[data-brain-graph]');
  await expect(brain).toHaveAttribute('data-brain-node-size', '1', { timeout: 30000 });
  await expect(page.getByRole('group', { name: 'Graph mode' })).toBeVisible();
  await expect(page.getByRole('button', { name: /node size/i })).toHaveCount(0);

  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const settings = page.locator('.settings-page-overlay');
  await settings.locator('.settings-page-nav').getByRole('button', { name: 'Graph', exact: true }).click();
  const slider = settings.getByRole('slider', { name: /node & link size/i });
  await slider.focus();
  await slider.press('End');
  await settings.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(brain).toHaveAttribute('data-brain-node-size', '2.5');
  await expect.poll(() => page.evaluate(() => (window as any).fixtureCalls
    .some((call: any) => JSON.stringify(call.args ?? {}).includes('"brainNodeSize":2.5')))).toBe(true);
});
