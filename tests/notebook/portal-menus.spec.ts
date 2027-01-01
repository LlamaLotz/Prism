import { test, expect, type Locator, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';
import { HELPERS } from './helpers/contrast';

// Menus are portaled to <body>, outside the Glisse theme wrapper: their labels
// must follow Prism's theme there, whatever the system colour scheme says.
const MODES = { light: 'mode=light', dark: 'mode=dark', 'pure black': 'mode=dark&pure-black' };

async function lowLabels(surface: Locator) {
  await expect(surface).toBeVisible();
  await surface.evaluate((root) => Promise.all(root.getAnimations({ subtree: true })
    .filter((animation) => animation.effect?.getComputedTiming().iterations !== Infinity)
    .map((animation) => animation.finished.catch(() => {}))));
  return surface.evaluate((root, helpers) => new Function('root', `${helpers}
    const labels = [root, ...root.querySelectorAll('*')].filter((el) => !el.closest(':disabled, [aria-hidden="true"]') &&
      el.checkVisibility({ visibilityProperty: true }) && [...el.childNodes].some((node) => node.nodeType === 3 && node.textContent.trim()));
    const low = [];
    for (const el of labels) {
      const fg = parse(getComputedStyle(el).color);
      if (!fg || fg.a === 0) continue;
      const value = Math.min(...effectiveBackground(el).backgrounds.map((bg) => ratio(over(fg, bg), bg)));
      if (value < 4.5) low.push(el.textContent.trim().slice(0, 30) + ' ' + getComputedStyle(el).color + ' ' + value.toFixed(2));
    }
    return labels.length ? low : ['no labels'];`)(root), HELPERS) as Promise<string[]>;
}

async function check(page: Page, failures: string[], name: string, open: () => Promise<void>, surface: Locator) {
  await open();
  failures.push(...(await lowLabels(surface)).map((label) => `${name}: ${label}`));
  await page.keyboard.press('Escape');
  // Not every menu closes on Escape; each closes on a press outside.
  if (await surface.count()) await page.mouse.click(700, 600);
  await expect(surface).toHaveCount(0);
}

for (const theme of ['gloss', 'industrial']) {
  for (const [mode, query] of Object.entries(MODES)) {
    for (const os of ['same', 'opposite']) {
      test(`portaled menu labels: ${theme} ${mode}, system scheme ${os}`, async ({ page }) => {
        test.setTimeout(90000);
        const dark = mode !== 'light';
        await page.emulateMedia({ colorScheme: dark === (os === 'same') ? 'dark' : 'light' });
        const load = async (view: string) => {
          await page.goto(`/tests/notebook/app-harness.html?view=${view}&theme=${theme}&${query}`);
          await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
          await waitForAppRevealed(page);
        };
        const failures: string[] = [];
        await load('editor');
        const click = (locator: Locator) => () => locator.click();
        await check(page, failures, 'research', click(page.locator('.sidebar').getByRole('button', { name: 'Research', exact: true })),
          page.getByRole('menu', { name: 'Research options' }));
        await check(page, failures, 'create', click(page.getByRole('button', { name: 'Create note or folder' })),
          page.locator('body > .gloss-dropdown-surface'));
        for (const title of ['Prism', 'File', 'Edit', 'View']) {
          await check(page, failures, title, click(page.getByRole('menubar', { name: 'Application menu' }).getByRole('menuitem', { name: title, exact: true })),
            page.locator('body > .titlebar-menu-popover'));
        }
        await check(page, failures, 'model picker', click(page.getByRole('combobox', { name: 'Chat model' }).first()),
          page.locator('body > .model-picker__menu'));
        await load('notebook');
        await page.getByRole('button', { name: 'Open notebook', exact: true }).first().click();
        await check(page, failures, 'notebook research', click(page.locator('.study-workspace').getByRole('button', { name: 'Research', exact: true })),
          page.locator('body > .study-research-menu-body'));
        expect(failures).toEqual([]);
      });
    }
  }
}
