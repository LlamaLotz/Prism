import { test, expect, type Page } from '@playwright/test';

const url = '/tests/notebook/app-harness.html';

const boot = async (page: Page, search: string) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}${search}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  return errors;
};

test.describe('retrieval trace', () => {
  test('starts from the AI sidebar, opens split, and restores focus on clear', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=editor');

    // A note is open, so starting the trace must auto-open Split, not Graph.
    await page.getByText('Loose', { exact: true }).first().click();
    await page.getByRole('button', { name: /Trace retrieval/i }).click();
    await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud')).toBeVisible();
    await expect(page.locator('[data-trace-announcement]')).toHaveAttribute('aria-live', 'polite');

    // Skip advances to the terminal payload without requiring the timer.
    await page.getByRole('button', { name: 'Skip', exact: true }).first().click();
    await expect(page.locator('.trace-hud__phase')).toHaveText('Trace complete');
    await expect(page.locator('.trace-hud__selected')).toContainText('4 selected');
    await expect(page.locator('.trace-edge.is-selected').first()).toBeVisible();
    await expect(page.locator('.trace-edge.is-pending').first()).toBeVisible();

    await page.locator('.trace-hud').getByRole('button', { name: 'Clear retrieval trace' }).click();
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(page.locator('[data-trace-trigger="compact"]')).toBeFocused();

    expect(errors).toEqual([]);
  });

  test('runs from Graph without a note and keeps 3D parity', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=gloss&mode=dark&view=graph');

    await page.locator('.graph-trace-trigger').click();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud')).toBeVisible();

    await page.getByRole('button', { name: '3D Graph' }).click();
    await expect(page.locator('[data-trace-layer="3d"]')).toBeVisible();
    await expect(page.locator('.trace-beacon')).toBeVisible();

    await page.locator('.trace-hud').getByRole('button', { name: 'Clear retrieval trace' }).click();
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(page.locator('[data-trace-trigger="graph"]')).toBeFocused();

    expect(errors).toEqual([]);
  });

  test('reduced motion renders the complete static path', async ({ page }) => {
    test.setTimeout(90000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const errors = await boot(page, '?theme=industrial&mode=dark&view=graph');

    await page.locator('.graph-trace-trigger').click();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud__phase')).toHaveText('Trace complete');
    await expect(page.getByRole('button', { name: 'Skip', exact: true })).toHaveCount(0);
    await expect(page.locator('.trace-edge.is-selected').first()).toBeVisible();

    expect(errors).toEqual([]);
  });
});
