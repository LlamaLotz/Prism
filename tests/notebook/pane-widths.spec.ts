import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

// Every pane header control stays whole and reachable at any pane width.
const WIDTHS = Array.from({ length: 13 }, (_, i) => 300 + i * 50);

async function split(page: Page, theme: string, graph3d = 'regular') {
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.goto(`/tests/notebook/app-harness.html?theme=${theme}&view=graph&graph3d=${graph3d}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.keyboard.press('Control+Shift+A');
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('[data-workspace-pane="editor"] .editor-toolbar')).toBeVisible();
  await expect(page.locator('[data-workspace-pane="graph"] .graph-header')).toBeVisible();
}

/** Gives one pane the width; the other takes what is left. */
const size = (page: Page, pane: string, width: number) => page.evaluate(({ pane, width }) => {
  for (const element of document.querySelectorAll<HTMLElement>('[data-workspace-pane]')) {
    element.style.flex = element.dataset.workspacePane === pane ? `0 0 ${width}px` : '1 1 0';
  }
}, { pane, width });

const problems = (page: Page, header: string) => page.locator(header).evaluate((root) => {
  const bounds = root.getBoundingClientRect();
  const controls = [...root.querySelectorAll<HTMLElement>('button, [role="tab"], select, input')]
    .filter((el) => el.checkVisibility({ visibilityProperty: true }) && !el.parentElement?.closest('[role="menu"]'));
  const name = (el: Element) => el.getAttribute('aria-label') || el.textContent?.trim() || el.tagName;
  const found: string[] = [];
  const boxes = controls.map((el) => el.getBoundingClientRect());
  controls.forEach((el, i) => {
    const box = boxes[i];
    if (box.width < 23.5 || box.height < 23.5) found.push(`${name(el)} is ${Math.round(box.width)}x${Math.round(box.height)}`);
    if (box.left < bounds.left - 1 || box.right > bounds.right + 1 || box.top < bounds.top - 1 || box.bottom > bounds.bottom + 1) found.push(`${name(el)} leaves the header`);
    const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
    if (!hit || (!el.contains(hit) && !hit.contains(el))) found.push(`${name(el)} is covered or cut`);
    for (let j = i + 1; j < controls.length; j++) {
      const other = boxes[j];
      if (el.contains(controls[j]) || controls[j].contains(el)) continue;
      if (Math.min(box.right, other.right) - Math.max(box.left, other.left) > 1 &&
        Math.min(box.bottom, other.bottom) - Math.max(box.top, other.top) > 1) found.push(`${name(el)} overlaps ${name(controls[j])}`);
    }
  });
  return { count: controls.length, found };
});

async function measure(page: Page, pane: string, header: string, least: number) {
  const failures: string[] = [];
  for (const width of WIDTHS) {
    await size(page, pane, width);
    const { count, found } = await problems(page, header);
    if (count < least) failures.push(`${width}: only ${count} controls`);
    failures.push(...found.map((problem) => `${width}: ${problem}`));
  }
  expect(failures).toEqual([]);
}

for (const theme of ['industrial', 'gloss']) {
  test(`editor, links and 2D graph headers fit at every width (${theme})`, async ({ page }) => {
    test.setTimeout(120000);
    await split(page, theme);
    await measure(page, 'editor', '[data-workspace-pane="editor"] .editor-toolbar', 5);
    await measure(page, 'editor', '.linkhub-header', 5);
    await measure(page, 'graph', '[data-workspace-pane="graph"] .graph-header', 6);
  });
}

for (const graph3d of ['regular', 'brain']) {
  test(`3D ${graph3d} graph header fits at every width`, async ({ page }) => {
    test.setTimeout(120000);
    await split(page, 'gloss', graph3d);
    await page.getByRole('button', { name: '3D Graph', exact: true }).click();
    await expect(page.locator('[data-workspace-pane="graph"] .graph-header [title^="Reset camera"]')).toBeVisible({ timeout: 30000 });
    await measure(page, 'graph', '[data-workspace-pane="graph"] .graph-header', 6);
  });
}

test('undo and redo move into Tools in the narrowest pane', async ({ page }) => {
  test.setTimeout(90000);
  await split(page, 'gloss');
  const toolbar = page.locator('[data-workspace-pane="editor"] .editor-toolbar');
  await size(page, 'editor', 500);
  await expect(toolbar.getByRole('button', { name: 'Undo last edit' })).toBeVisible();
  await size(page, 'editor', 300);
  await expect(toolbar.getByRole('button', { name: 'Undo last edit' })).toBeHidden();
  await toolbar.getByRole('button', { name: 'Tools', exact: true }).click();
  const menu = page.getByRole('menu', { name: 'Tools' });
  await expect(menu.getByRole('button', { name: 'Undo', exact: true })).toBeVisible();
  await expect(menu.getByRole('button', { name: 'Redo', exact: true })).toBeVisible();
});
