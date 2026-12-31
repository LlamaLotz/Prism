import { expect, test, type Page } from '@playwright/test';

const URL = '/tests/notebook/app-harness.html';

/** Six open folders of 900 notes, with a status row and its spinner showing. */
async function openTree(page: Page, theme: 'gloss' | 'industrial') {
  await page.goto(`${URL}?view=editor&scroll-tree&theme=${theme}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 12000 });
  const tree = page.locator('.sidebar-tree');
  await expect(tree.locator('[data-note-path]').first()).toBeVisible();
  // Every folder has its page once the tree is this tall.
  await expect.poll(() => tree.evaluate((element) => element.scrollHeight), { timeout: 12000 }).toBeGreaterThan(5400 * 30);
  await page.evaluate(() => (window as any).fixtureEmit('embedding-progress', {
    state: 'running', embeddedNotes: 1200, totalNotes: 5400, failedNotes: 0, reason: null,
  }));
  await expect(page.locator('[data-embedding-progress="running"]')).toBeVisible();
  await page.waitForTimeout(1500);
}

/** Scrolls the tree in steps of a few rows, one frame or more apart. */
const scrollSteps = (page: Page, steps: number, by: number) => page.locator('.sidebar-tree').evaluate(
  async (element, { steps, by }) => {
    const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve(null)));
    for (let step = 0; step < steps; step += 1) {
      element.scrollTop += by;
      await frame();
      await frame();
    }
  },
  { steps, by },
);

for (const theme of ['industrial', 'gloss'] as const) {
  test(`${theme}: scrolling renders rows only, not the rest of the sidebar`, async ({ page }) => {
    await openTree(page, theme);
    // React gives an element a new props object each time its owner renders it.
    await page.evaluate(() => {
      const propsOf = (element: any) => element[Object.keys(element).find((key) => key.startsWith('__reactProps'))!];
      const fixed = [
        '[data-region="sidebar"]', '.sidebar-header', '.sidebar-header button', '.sidebar-note-search',
        '[data-embedding-progress]', '.sidebar-tree',
      ].map((selector) => ({ selector, element: document.querySelector(selector)! }));
      const before = fixed.map((entry) => propsOf(entry.element));
      let measured = 0;
      const read = window.getComputedStyle.bind(window);
      window.getComputedStyle = ((element: Element, pseudo?: string | null) => {
        // Glisse's `widthOf` is what a button that was given new content calls
        // as it renders. Its other reads run on idle time and are not counted.
        if (element.closest('[data-region="sidebar"]') && new Error().stack!.includes('widthOf')) measured += 1;
        return read(element, pseudo);
      }) as typeof window.getComputedStyle;
      Object.assign(window, {
        scrollReport: () => ({
          rendered: fixed.filter((entry, index) => propsOf(entry.element) !== before[index]).map((entry) => entry.selector),
          measured,
        }),
      });
    });

    await scrollSteps(page, 40, 170);

    // The window did move.
    await expect(page.locator('.sidebar-tree [data-note-path$="Page 1-0200.md"]')).toBeVisible();
    expect(await page.evaluate(() => (window as any).scrollReport())).toEqual({ rendered: [], measured: 0 });
  });

  test(`${theme}: a row that stays in view is not rendered again by a scroll`, async ({ page }) => {
    await openTree(page, theme);
    await scrollSteps(page, 4, 500);
    await page.evaluate(() => {
      const tree = document.querySelector('.sidebar-tree')!;
      const top = tree.getBoundingClientRect().top;
      const rows = [...tree.querySelectorAll<any>('[data-note-path]')]
        .filter((row) => row.getBoundingClientRect().top > top + 200).slice(0, 5);
      const propsOf = (element: any) => element[Object.keys(element).find((key) => key.startsWith('__reactProps'))!];
      const before = rows.map(propsOf);
      Object.assign(window, {
        rowReport: () => rows.map((row, index) => (!row.isConnected ? 'removed' : propsOf(row) === before[index] ? 'kept' : 'rendered')),
      });
    });
    // Three rows further: the range of rows changes, these five stay in view.
    await scrollSteps(page, 3, 36);
    expect(await page.evaluate(() => (window as any).rowReport())).toEqual(Array(5).fill('kept'));
  });
}
