import { test, expect, type Page } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';

/**
 * Wave A: theme-aware dual icon system.
 *
 * - Liquid Gloss (`theme-gloss`) renders Solar icons (`data-icon-pack="solar"`).
 * - Industrial Precision (`theme-industrial`) renders Pixelarticons
 *   (`data-icon-pack="pixelart"`).
 *
 * Every icon must have a non-zero bounding box while visible, switching the
 * root archetype must re-render the icon set reactively (one module-level
 * MutationObserver, no reload), and the retired lucide-react dependency must
 * stay gone from `src/` and the package manifest.
 */

const HARNESS = '/tests/notebook/study-harness.html';

interface ProbedIcon {
  pack: string | null;
  name: string | null;
  width: number;
  height: number;
  visible: boolean;
}

const probeIcons = (page: Page): Promise<ProbedIcon[]> =>
  page.evaluate(() => {
    const icons = Array.from(document.querySelectorAll<SVGSVGElement>('svg[data-icon-pack]'));
    return icons.map((el) => {
      const rect = el.getBoundingClientRect();
      const style = getComputedStyle(el);
      return {
        pack: el.getAttribute('data-icon-pack'),
        name: el.getAttribute('data-icon-name'),
        width: rect.width,
        height: rect.height,
        visible:
          el.getClientRects().length > 0 &&
          style.display !== 'none' &&
          style.visibility !== 'hidden',
      };
    });
  });

const expectIconsUsePack = async (page: Page, pack: 'solar' | 'pixelart') => {
  const icons = await probeIcons(page);
  const visible = icons.filter((icon) => icon.visible);
  const wrongPack = icons.filter((icon) => icon.pack !== pack);

  expect(icons.length, 'icons rendered in the DOM').toBeGreaterThan(0);
  expect(visible.length, 'visible icons on screen').toBeGreaterThanOrEqual(5);
  expect(
    wrongPack.map((icon) => `${icon.name}:${icon.pack}`),
    `every icon should use the ${pack} pack`,
  ).toEqual([]);
  expect(icons.filter((icon) => !icon.name).length, 'icons with data-icon-name').toBe(0);

  for (const icon of visible) {
    expect(icon.width, `${icon.name} width`).toBeGreaterThan(0);
    expect(icon.height, `${icon.name} height`).toBeGreaterThan(0);
  }
};

const collectRuntimeErrors = (page: Page) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(`console: ${message.text()}`);
  });
  return errors;
};

const setRootTheme = (page: Page, themeClass: 'theme-gloss' | 'theme-industrial' | '') =>
  page.evaluate((next) => {
    const root = document.documentElement;
    root.classList.remove('theme-gloss', 'theme-industrial');
    if (next) root.classList.add(next);
  }, themeClass);

const waitForEveryIconPack = (page: Page, pack: 'solar' | 'pixelart') =>
  expect
    .poll(
      async () => {
        const icons = await probeIcons(page);
        return icons.length > 0 && icons.every((icon) => icon.pack === pack);
      },
      { message: `waiting for every icon to switch to ${pack}` },
    )
    .toBe(true);

for (const theme of ['gloss', 'industrial'] as const) {
  const pack = theme === 'gloss' ? 'solar' : 'pixelart';

  test(`${theme} renders ${pack} icons across the library and workspace`, async ({ page }) => {
    test.setTimeout(60000);
    const errors = collectRuntimeErrors(page);

    await page.goto(`${HARNESS}?theme=${theme}&mode=dark&library`);
    await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
    await expectIconsUsePack(page, pack);

    // The active Books view is filled: Solar Bold in Gloss, Pixelarticons
    // Sharp in Industrial. Cards and Grid stay resting (Linear / Sharp).
    await expect(
      page.getByRole('button', { name: 'Books', exact: true }).locator('svg[data-icon-name]'),
    ).toHaveAttribute('data-icon', theme === 'gloss' ? 'notebook-2-bold' : 'book-open-sharp');
    await expect(
      page.getByRole('button', { name: 'Cards', exact: true }).locator('svg[data-icon-name]'),
    ).toHaveAttribute('data-icon', theme === 'gloss' ? 'layers-linear' : 'blocks-sharp');
    await expect(
      page.getByRole('button', { name: 'Grid', exact: true }).locator('svg[data-icon-name]'),
    ).toHaveAttribute('data-icon', theme === 'gloss' ? 'grid-2x2-linear' : 'grid-2x2-2-sharp');

    // Open a notebook so panels, chat controls and material tools also render.
    await page.getByRole('button', { name: 'Open notebook', exact: true }).first().click();
    await expect(page.locator('.study-panel')).toHaveCount(3);
    await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
    await waitForEveryIconPack(page, pack);
    await expectIconsUsePack(page, pack);

    expect(errors).toEqual([]);
  });
}

test('switching the root theme updates icons reactively with no runtime errors', async ({ page }) => {
  test.setTimeout(60000);
  const errors = collectRuntimeErrors(page);

  await page.goto(`${HARNESS}?theme=gloss&mode=dark&library`);
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
  await expectIconsUsePack(page, 'solar');

  await setRootTheme(page, 'theme-industrial');
  await waitForEveryIconPack(page, 'pixelart');
  await expectIconsUsePack(page, 'pixelart');

  // With neither theme class present the shell falls back to Industrial.
  await setRootTheme(page, '');
  await waitForEveryIconPack(page, 'pixelart');
  await expectIconsUsePack(page, 'pixelart');

  await setRootTheme(page, 'theme-gloss');
  await waitForEveryIconPack(page, 'solar');
  await expectIconsUsePack(page, 'solar');

  // Filled/active controls resolve to Bold in Gloss and Sharp/Solid in
  // Industrial: the selected Books view is filled, Cards and Grid are resting.
  await expect(
    page.getByRole('button', { name: 'Books', exact: true }).locator('svg[data-icon-name]'),
  ).toHaveAttribute('data-icon', 'notebook-2-bold');
  await expect(
    page.getByRole('button', { name: 'Cards', exact: true }).locator('svg[data-icon-name]'),
  ).toHaveAttribute('data-icon', 'layers-linear');
  await expect(
    page.getByRole('button', { name: 'Grid', exact: true }).locator('svg[data-icon-name]'),
  ).toHaveAttribute('data-icon', 'grid-2x2-linear');

  expect(errors).toEqual([]);
});

test('src/ and package.json contain no lucide-react references', () => {
  const root = process.cwd();
  const sourceFiles: string[] = [];
  const walk = (dir: string) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (/\.(ts|tsx|js|jsx|css|html)$/.test(entry.name)) sourceFiles.push(full);
    }
  };
  walk(path.join(root, 'src'));

  const offenders = sourceFiles.filter((file) =>
    fs.readFileSync(file, 'utf8').includes('lucide-react'),
  );
  expect(offenders.map((file) => path.relative(root, file))).toEqual([]);

  const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
  expect(pkg.dependencies?.['lucide-react']).toBeUndefined();
  expect(pkg.devDependencies?.['lucide-react']).toBeUndefined();
  expect(pkg.dependencies?.['@icons-d2/react']).toBeTruthy();
});
