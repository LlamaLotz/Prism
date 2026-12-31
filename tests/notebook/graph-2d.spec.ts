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
  // The pointer may rest on a node, which keeps its label: move it off the graph.
  await page.mouse.move(box.x + 4, box.y + 4);
  await expect.poll(() => shownTexts(page)).toBe(1);
});

// Ordinary vaults stay live up to 800 nodes.
const ordinary = (nodes: number, search = '') => `${url}?nodes=${nodes}&graph=${nodes}${search}`;

// Records whether the status text ever showed, and counts node moves.
const watch = (page: Page) => page.addInitScript(() => {
  const seen = { preparing: false, moves: 0 };
  Object.assign(window, { seen });
  new MutationObserver((records) => {
    if (document.querySelector('[data-graph-preparing]')) seen.preparing = true;
    seen.moves += records.filter((r) => r.type === 'attributes' && (r.target as Element).matches('g[data-node-id]')).length;
  }).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['transform'] });
});
const seen = (page: Page) => page.evaluate(() => ({ ...(window as any).seen }) as { preparing: boolean; moves: number });

const firstPicture = async (page: Page, address: string) => {
  await page.goto(address);
  await expect(page.locator('circle.node-circle').first()).toBeVisible({ timeout: 90000 });
  await expect(preparing(page)).toHaveCount(0);
};

test('an ordinary vault of 800 nodes settles live, also after a reset', async ({ page }) => {
  test.setTimeout(240000);
  await watch(page);
  await firstPicture(page, ordinary(800));
  await expect.poll(async () => (await seen(page)).moves, { timeout: 60000 }).toBeGreaterThan(800 * 5);
  const before = (await seen(page)).moves;
  await page.getByTitle('Re-animate physics simulation').click();
  await expect.poll(async () => (await seen(page)).moves, { timeout: 60000 }).toBeGreaterThan(before + 800 * 5);
  expect((await seen(page)).preparing).toBe(false);
});

test('an ordinary vault of 801 nodes is shown still, also after a reset', async ({ page }) => {
  test.setTimeout(240000);
  await watch(page);
  await firstPicture(page, ordinary(801));
  expect((await seen(page)).preparing).toBe(true);
  const shown = (await seen(page)).moves;
  await page.waitForTimeout(3000);
  expect((await seen(page)).moves).toBe(shown);
  await page.getByTitle('Re-animate physics simulation').click();
  await expect(preparing(page)).toHaveCount(1);
  await expect(preparing(page)).toHaveCount(0, { timeout: 90000 });
  // One redraw.
  expect((await seen(page)).moves - shown).toBeLessThanOrEqual(801);
});

const places = (page: Page) => page.locator('g[data-node-id]').evaluateAll((all) => Object.fromEntries(all.map((g) => {
  const [, x, y] = /translate\(([^,]+), ?([^)]+)\)/.exec(g.getAttribute('transform')!)!;
  return [Number(/Note (\d+)/.exec(g.getAttribute('data-node-id')!)![1]), [Number(x), Number(y)] as [number, number]];
})) as Record<number, [number, number]>);

// Zooms in on the first of `candidates` near the middle of the pane, then drags
// it. Returns the positions before and after, in graph units.
const drag = async (page: Page, candidates: number[]) => {
  const pane = (await page.locator('[data-region="graph"] .graph-canvas').boundingBox())!;
  const circle = (i: number) => page.locator(`g[data-node-id="Note ${String(i).padStart(5, '0')}.md"] circle.node-circle`);
  let picked = -1;
  let box = { x: 0, y: 0, width: 0, height: 0 };
  for (const i of candidates) {
    box = (await circle(i).boundingBox())!;
    if (Math.abs(box.x - pane.x - pane.width / 2) < pane.width / 4 && Math.abs(box.y - pane.y - pane.height / 2) < pane.height / 4) {
      picked = i;
      break;
    }
  }
  expect(picked).toBeGreaterThanOrEqual(0);
  const scale = () => page.locator('g.graph-container').evaluate((g) => Number(/scale\(([\d.e-]+)\)/.exec(g.getAttribute('transform') ?? '')?.[1] ?? 1));
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  for (let i = 0; i < 40 && (await scale()) < 0.8; i += 1) await page.mouse.wheel(0, -100);
  box = (await circle(picked).boundingBox())!;
  const k = await scale();
  const before = await places(page);
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  for (let step = 1; step <= 20; step += 1) {
    await page.mouse.move(box.x + box.width / 2 + step * 10, box.y + box.height / 2 + step * 5);
    await page.waitForTimeout(50);
  }
  await page.mouse.up();
  // The local run ends on its own.
  await expect.poll(async () => {
    const moves = (await seen(page)).moves;
    await page.waitForTimeout(500);
    return (await seen(page)).moves - moves;
  }, { timeout: 60000 }).toBe(0);
  const after = await places(page);
  const shift = (i: number) => Math.hypot(after[i][0] - before[i][0], after[i][1] - before[i][1]);
  const moved = Object.keys(after).map(Number).filter((i) => shift(i) > 0);
  // The node ends where it was dropped.
  expect(Math.abs(after[picked][0] - before[picked][0] - 200 / k)).toBeLessThan(2);
  expect(Math.abs(after[picked][1] - before[picked][1] - 100 / k)).toBeLessThan(2);
  return { picked, moved, shift, distance: Math.hypot(200, 100) / k };
};

// Lines whose ends are not on their nodes.
const loose = (page: Page) => page.evaluate(() => {
  const at = new Set([...document.querySelectorAll('g[data-node-id]')].map((g) => g.getAttribute('transform')!.replace(/[^\d.,-]/g, '')));
  return [...document.querySelectorAll('line[data-trace-link]')].filter((line) =>
    [1, 2].some((end) => !at.has(`${line.getAttribute(`x${end}`)},${line.getAttribute(`y${end}`)}`))).length;
});

test('dragging a node of a still graph takes its neighbour along', async ({ page }) => {
  test.setTimeout(240000);
  await watch(page);
  await firstPicture(page, ordinary(900, '&star=500'));
  // Each note above 500 is linked to one note only: itself minus 500.
  const { picked, moved, shift, distance } = await drag(page, Array.from({ length: 399 }, (_, i) => 501 + i));
  expect(moved.sort((a, b) => a - b)).toEqual([picked - 500, picked]);
  expect(shift(picked - 500)).toBeGreaterThan(distance / 4);
  expect(await loose(page)).toBe(0);
});

test('dragging a hub with 500 neighbours moves at most 60 of them', async ({ page }) => {
  test.setTimeout(240000);
  await watch(page);
  await firstPicture(page, ordinary(900, '&star=500'));
  const { moved, shift, distance } = await drag(page, [0]);
  const others = moved.filter((i) => i !== 0);
  expect(others.length).toBeGreaterThan(30);
  expect(others.length).toBeLessThanOrEqual(60);
  expect(others.every((i) => i <= 500)).toBe(true);
  expect(Math.max(...others.map(shift))).toBeGreaterThan(distance / 4);
  expect(await loose(page)).toBe(0);
});

// The link counts of a real huge vault: the fitted network has to be visible.
test.describe('with the link counts of a real huge vault', () => {
  test.use({ viewport: { width: 1400, height: 960 } });

  test('the fitted network fills the pane and every node can be seen', async ({ page }) => {
    test.setTimeout(180000);
    await page.goto(`${url}?nodes=1000000&neighborhood=2500&real`);
    await expect(banner(page)).toBeVisible({ timeout: 90000 });
    await expect(page.locator('circle.node-circle').first()).toBeVisible({ timeout: 90000 });
    await expect(preparing(page)).toHaveCount(0);
    const picture = await page.evaluate(() => {
      const pane = document.querySelector('[data-region="graph"] .graph-canvas')!.getBoundingClientRect();
      const circles = [...document.querySelectorAll<SVGCircleElement>('circle.node-circle')];
      const scale = Number(/scale\(([\d.e-]+)\)/.exec(document.querySelector('g.graph-container')!.getAttribute('transform')!)![1]);
      const across = circles.map((circle) => circle.getBoundingClientRect().width);
      const boxes = circles.map((circle) => circle.getBoundingClientRect());
      const span = (from: number[], to: number[]) => Math.max(...to) - Math.min(...from);
      return {
        nodes: circles.length,
        links: document.querySelectorAll('line[data-trace-link]').length,
        outside: boxes.filter((b) => b.left < pane.left || b.right > pane.right || b.top < pane.top || b.bottom > pane.bottom).length,
        scale,
        smallest: Math.min(...across),
        wide: span(boxes.map((b) => b.left), boxes.map((b) => b.right)) / pane.width,
        high: span(boxes.map((b) => b.top), boxes.map((b) => b.bottom)) / pane.height,
      };
    });
    console.log('fitted:', JSON.stringify(picture));
    await page.screenshot({ path: process.env.SHOT ?? test.info().outputPath('fitted.png') });
    expect(picture.nodes).toBe(999);
    expect(picture.links).toBe(988);
    expect(picture.outside).toBe(0);
    expect(picture.smallest).toBeGreaterThanOrEqual(3);
    expect(picture.scale).toBeGreaterThan(0.15);
    // Not a small clump with a few parts far away: the middle 90% of the nodes
    // fill a good part of what the whole network spans.
    const core = await page.locator('circle.node-circle').evaluateAll((all) => {
      const size = (values: number[]) => {
        const sorted = [...values].sort((a, b) => a - b);
        return (sorted[Math.floor(sorted.length * 0.95)] - sorted[Math.floor(sorted.length * 0.05)]) / (sorted[sorted.length - 1] - sorted[0]);
      };
      const boxes = all.map((c) => c.getBoundingClientRect());
      return Math.min(size(boxes.map((b) => b.x)), size(boxes.map((b) => b.y)));
    });
    console.log('core share:', core);
    expect(core).toBeGreaterThan(0.5);
    expect(Math.max(picture.wide, picture.high)).toBeGreaterThan(0.6);
    // Linked nodes are near each other compared with the size of the whole.
    const link = await page.evaluate(() => {
      const lines = [...document.querySelectorAll('line[data-trace-link]')];
      const lengths = lines.map((l) => Math.hypot(
        Number(l.getAttribute('x2')) - Number(l.getAttribute('x1')),
        Number(l.getAttribute('y2')) - Number(l.getAttribute('y1')),
      )).sort((a, b) => a - b);
      const xs = lines.flatMap((l) => [Number(l.getAttribute('x1')), Number(l.getAttribute('x2'))]);
      return lengths[Math.floor(lengths.length / 2)] / (Math.max(...xs) - Math.min(...xs));
    });
    console.log('median link / width:', link);
    expect(link).toBeLessThan(0.4);
  });

  test('nodes stay visible zoomed all the way out', async ({ page }) => {
    test.setTimeout(180000);
    await page.goto(`${url}?nodes=1000000&neighborhood=2500&real`);
    await expect(banner(page)).toBeVisible({ timeout: 90000 });
    await expect(page.locator('circle.node-circle').first()).toBeVisible({ timeout: 90000 });
    await expect(preparing(page)).toHaveCount(0);
    const pane = (await page.locator('[data-region="graph"] .graph-canvas').boundingBox())!;
    await page.mouse.move(pane.x + pane.width / 2, pane.y + pane.height / 2);
    for (let i = 0; i < 15; i += 1) await page.mouse.wheel(0, 300);
    // What is painted: the circle and its stroke, both at the zoom's scale.
    const painted = () => page.locator('circle.node-circle').evaluateAll((all) => {
      const scale = Number(/scale\(([\d.e-]+)\)/.exec(document.querySelector('g.graph-container')!.getAttribute('transform')!)![1]);
      return Math.min(...all.map((circle) =>
        circle.getBoundingClientRect().width + parseFloat(getComputedStyle(circle).strokeWidth) * scale));
    });
    await expect.poll(painted).toBeGreaterThanOrEqual(3);
    await expect(page.locator('line[data-trace-link]').first()).toHaveCSS('stroke-width', '4px');
  });
});

// Positions saved by a build that spread the network over tens of thousands of
// pixels must not be used again, and the next save replaces them.
for (const [name, search, readable] of [
  ['a huge vault', '?nodes=1000000&neighborhood=2500&real', 0.15],
  ['a small live graph', '?nodes=30&graph=30', 0.4],
] as const) {
  test(`old spread-out saved positions are not used (${name})`, async ({ page }) => {
    test.setTimeout(180000);
    await page.goto(`${url}${search}&old-layout`);
    await expect(page.locator('circle.node-circle').first()).toBeVisible({ timeout: 90000 });
    await expect(preparing(page)).toHaveCount(0);
    const scale = () => page.locator('g.graph-container').evaluate((g) => Number(/scale\(([\d.e-]+)\)/.exec(g.getAttribute('transform') ?? '')?.[1] ?? 0));
    await expect.poll(scale, { timeout: 60000 }).toBeGreaterThan(readable);
    const widest = () => page.evaluate(() => Math.max(...Object.values(
      JSON.parse(localStorage.getItem('prism_graph_positions')!) as Record<string, { x: number; y: number }>,
    ).map((p) => Math.hypot(p.x - 700, p.y - 400))));
    await expect.poll(widest, { timeout: 60000 }).toBeLessThan(4000);
  });
}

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
