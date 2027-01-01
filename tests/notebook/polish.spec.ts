import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

async function open(page: Page, query: string) {
  await page.goto(`/tests/notebook/app-harness.html?${query}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
}

for (const theme of ['industrial', 'gloss']) {
  test(`${theme}: a sidebar name has the whole row until the row is pointed at`, async ({ page }) => {
    await open(page, `view=editor&theme=${theme}`);
    const row = page.locator('[data-note-path="/vault/Loose.md"]');
    const name = row.getByText('Loose', { exact: true });
    await expect(name).toHaveAttribute('title', 'Loose');
    // Room between the end of the name's box and the end of the row.
    const spare = () => row.evaluate((el) => el.getBoundingClientRect().right -
      el.querySelector('[title="Loose"]')!.getBoundingClientRect().right);
    expect(await spare()).toBeLessThan(24);
    await row.hover();
    await expect(row.getByTitle('Rename Note')).toBeVisible();
    expect(await spare()).toBeGreaterThan(40);
    if (theme === 'industrial') await expect(page.getByRole('button', { name: 'Change vault folder' }).first()).toHaveCSS('padding-left', '6px');
  });
}

test('a note without properties shows one slim line', async ({ page }) => {
  await open(page, 'view=editor');
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  const properties = page.locator('.note-properties');
  await expect(properties.locator('summary')).toHaveText('Add property');
  expect((await properties.boundingBox())!.height).toBeLessThanOrEqual(34);
  await properties.locator('summary').click();
  await page.getByLabel('Status').fill('Draft');
  await page.getByLabel('Status').blur();
  await expect(properties.locator('summary')).toHaveText('Properties');
});

test('the notebook caption sits under the books and its idle arrow is off', async ({ page }) => {
  await open(page, 'view=notebook');
  const caption = page.locator('.notebook-library__caption');
  await expect(caption.getByRole('button', { name: 'Previous notebook' })).toBeDisabled();
  await expect(caption.getByRole('button', { name: 'Previous notebook' })).toHaveCSS('opacity', '0.4');
  const left = async (selector: string) => (await page.locator(selector).first().boundingBox())!.x;
  expect(Math.abs((await left('.notebook-library__caption')) + 8 - (await left('.notebook-covers--books') + 8))).toBeLessThan(2);
  const button = (await caption.getByRole('button', { name: 'Previous notebook' }).boundingBox())!;
  expect(button.x - (await left('.notebook-covers--books'))).toBeLessThan(24);
});

for (const mode of ['light', 'dark']) {
  test(`the graph legend dot has the colour of the notes, ${mode}`, async ({ page }) => {
    await page.goto(`/tests/notebook/graph-scale-harness.html?graph=20&mode=${mode}`);
    const note = page.locator('g.nodes circle.node-circle').first();
    await expect(note).toBeAttached({ timeout: 45000 });
    // As rgb, whichever way each was written.
    const fill = await note.evaluate((el) => getComputedStyle(el).fill);
    const dot = page.locator('[data-graph-legend]').getByText('Existing Notes').locator('xpath=preceding-sibling::div');
    await expect(dot).toHaveCSS('background-color', fill);
  });
}

test('the collapsed sidebar offers Research with the same two choices', async ({ page }) => {
  await open(page, 'view=editor');
  await page.getByTitle('Collapse sidebar').click();
  const rail = page.locator('.sidebar-collapsed-rail');
  const research = rail.getByRole('button', { name: 'Research', exact: true });
  await research.click();
  await expect(page.getByRole('menuitem', { name: 'Deep research' })).toBeVisible();
  await page.screenshot({ path: 'test-results/rail-research.png' });
  await page.getByRole('menuitem', { name: 'Quick research' }).click();
  await expect(page.getByRole('dialog', { name: /research/i })).toBeVisible({ timeout: 30000 });
});
