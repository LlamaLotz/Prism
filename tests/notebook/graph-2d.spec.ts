import { test, expect, type Page } from '@playwright/test';

// The 2D graph of a huge vault: about 1,000 nodes that are laid out out of
// sight, shown fitted, and not redrawn tick by tick.
const url = '/tests/notebook/graph-scale-harness.html';
const large = `${url}?nodes=1000000&neighborhood=2500&dense`;

const banner = (page: Page) => page.locator('[data-graph-high-scale-banner]');
const preparing = (page: Page) => page.locator('[data-graph-preparing]');
const texts = (page: Page) => page.locator('[data-region="graph"] g[data-node-id] > text');
const shownTexts = (page: Page) =>
  texts(page).evaluateAll((all) => all.filter((t) => getComputedStyle(t).display !== 'none').length);

// Waits for the first picture of the graph.
const open = async (page: Page, search = '') => {
  await page.goto(`${large}${search}`);
  await expect(banner(page)).toBeVisible({ timeout: 90000 });
  await expect(page.locator('circle.node-circle').first()).toBeVisible({ timeout: 90000 });
};

const outside = (page: Page) => page.evaluate(() => {
  const pane = document.querySelector('[data-region="graph"] .graph-canvas')!.getBoundingClientRect();
  const circles = [...document.querySelectorAll('circle.node-circle')];
  const out = circles.filter((circle) => {
    const box = circle.getBoundingClientRect();
    return box.left < pane.left || box.right > pane.right || box.top < pane.top || box.bottom > pane.bottom;
  });
  return { total: circles.length, out: out.length };
});

test('the first picture is the whole network, and it is not redrawn after it', async ({ page }) => {
  test.setTimeout(180000);
  // Counts node moves from the moment the graph first shows.
  await page.addInitScript(() => {
    const seen = { shown: false, moves: 0, outsideAtFirst: -1 };
    Object.assign(window, { picture: seen });
    const look = () => {
      const pane = document.querySelector('[data-region="graph"] .graph-canvas');
      const circles = [...document.querySelectorAll('circle.node-circle')];
      if (!pane || !circles.length || getComputedStyle(circles[0]).visibility === 'hidden') {
        requestAnimationFrame(look);
        return;
      }
      // The fit is applied in the same task that shows the graph.
      const box = pane.getBoundingClientRect();
      seen.outsideAtFirst = circles.filter((circle) => {
        const c = circle.getBoundingClientRect();
        return c.left < box.left || c.right > box.right || c.top < box.top || c.bottom > box.bottom;
      }).length;
      seen.shown = true;
      new MutationObserver((records) => {
        seen.moves += records.filter((r) => (r.target as Element).matches('g[data-node-id]')).length;
      }).observe(document.querySelector('[data-region="graph"] svg g.nodes')!, {
        subtree: true, attributes: true, attributeFilter: ['transform'],
      });
    };
    requestAnimationFrame(look);
  });
  await open(page);
  await expect.poll(() => page.evaluate(() => (window as any).picture.shown)).toBe(true);
  await page.waitForTimeout(5000);
  const { moves, outsideAtFirst } = await page.evaluate(() => (window as any).picture);
  expect(outsideAtFirst).toBe(0);
  expect(moves).toBe(0);
  const now = await outside(page);
  expect(now.total).toBeGreaterThan(900);
  expect(now.out).toBe(0);
});

test('a short status text shows while the layout is prepared', async ({ page }) => {
  test.setTimeout(180000);
  await page.addInitScript(() => {
    const seen: string[] = [];
    new MutationObserver(() => {
      const text = document.querySelector('[data-graph-preparing]')?.textContent;
      if (text && !seen.includes(text)) seen.push(text);
    }).observe(document, { childList: true, subtree: true });
    Object.assign(window, { statuses: seen });
  });
  await open(page);
  await expect(preparing(page)).toHaveCount(0);
  expect(await page.evaluate(() => (window as any).statuses.join('|'))).toContain('Arranging');
});

test('labels are left out when too small to read and come back on zooming in', async ({ page }) => {
  test.setTimeout(180000);
  await open(page, '&active=3');
  await expect(preparing(page)).toHaveCount(0);
  // Only the open note keeps its label, at a readable size.
  await expect.poll(() => shownTexts(page)).toBe(1);
  const openLabel = page.locator('g[data-node-id$="/Note 3.md"] > text');
  expect((await openLabel.boundingBox())!.height).toBeGreaterThan(8);
  const box = (await page.locator('[data-region="graph"] .graph-canvas').boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  const scale = () => page.locator('g.graph-container').evaluate((g) => Number(/scale\(([\d.e-]+)\)/.exec(g.getAttribute('transform') ?? '')?.[1] ?? 1));
  for (let i = 0; i < 30 && (await scale()) < 0.7; i += 1) await page.mouse.wheel(0, -200);
  await expect.poll(() => shownTexts(page)).toBeGreaterThan(900);
  expect((await openLabel.getAttribute('transform')) ?? '').toBe('');
  for (let i = 0; i < 30 && (await scale()) > 0.3; i += 1) await page.mouse.wheel(0, 200);
  await expect.poll(() => shownTexts(page)).toBe(1);
});

test('dragging a node of a large graph moves only that node and its links', async ({ page }) => {
  test.setTimeout(180000);
  await open(page);
  await expect(preparing(page)).toHaveCount(0);
  const positions = () => page.locator('g[data-node-id]').evaluateAll(
    (all) => all.map((g) => g.getAttribute('transform')),
  );
  const before = await positions();
  const target = page.locator('g[data-node-id] circle.node-circle').last();
  const box = (await target.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + 60, box.y + 40, { steps: 5 });
  await page.mouse.up();
  await page.waitForTimeout(1000);
  const after = await positions();
  expect(after.filter((value, i) => value !== before[i])).toHaveLength(1);
});

for (const width of [1800, 1000, 620]) {
  test(`the banner does not cover the legend (${width}px)`, async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width, height: 800 });
    await page.goto(`${url}?nodes=1000000&neighborhood=60`);
    await expect(banner(page)).toBeVisible({ timeout: 60000 });
    await expect.poll(() => page.evaluate(() => {
      const a = document.querySelector('[data-graph-high-scale-banner]')!.getBoundingClientRect();
      const b = document.querySelector('[data-graph-legend]')!.getBoundingClientRect();
      const pane = document.querySelector('[data-region="graph"]')!.getBoundingClientRect();
      const apart = a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top;
      return apart && a.left >= pane.left && a.right <= pane.right;
    })).toBe(true);
  });
}

test('the Brain says what it is loading, and can be left meanwhile', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}?nodes=20000&view=brain&slow-binary=4000`);
  const loading = page.locator('[data-brain-loading]');
  await expect(loading).toHaveText('Loading 20,000 notes…', { timeout: 30000 });
  await expect(loading).toHaveCount(0, { timeout: 30000 });
  await page.reload();
  await expect(loading).toBeVisible({ timeout: 30000 });
  await page.getByTitle('2D Graph').click();
  await expect(banner(page)).toBeVisible({ timeout: 30000 });
  await page.waitForTimeout(5000);
  await expect(loading).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('the graph page says it is loading before the neighbourhood arrives', async ({ page }) => {
  await page.goto(`${url}?nodes=1000000&slow-neighborhood=3000`);
  await expect(page.locator('[data-graph-loading]')).toHaveText('Loading graph of 1,000,000 notes…', { timeout: 30000 });
  await expect(banner(page)).toBeVisible({ timeout: 30000 });
  await expect(page.locator('[data-graph-loading]')).toHaveCount(0);
});
