import { test, expect, type Page } from '@playwright/test';

// The graph page of a vault with far more notes than a force layout can show:
// bounded node count, bounded label textures, no long main-thread blocks, and
// nothing covering the banner.
const url = '/tests/notebook/graph-scale-harness.html';
const large = `${url}?nodes=1000000&neighborhood=2500`;

const banner = (page: Page) => page.locator('[data-graph-high-scale-banner]');
const nodeIds = (page: Page) =>
  page.locator('[data-region="graph"] g[data-node-id]').evaluateAll(
    (groups) => groups.map((group) => group.getAttribute('data-node-id') ?? ''),
  );

test('a huge vault draws at most 1,000 nodes, hubs included, and says how many notes', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto(`${large}&active=1234`);
  await expect(banner(page)).toBeVisible({ timeout: 60000 });
  const ids = await nodeIds(page);
  const notes = ids.filter((id) => !id.startsWith('folder:'));
  expect(ids.length).toBeLessThanOrEqual(1000);
  expect(notes.length).toBeGreaterThanOrEqual(400);
  expect(notes.length).toBeLessThanOrEqual(500);
  // The open note and the best connected ones stay.
  expect(notes).toContain('Area 34/Folder 01234/Note 1234.md');
  expect(notes).toContain('Area 0/Folder 00000/Note 0.md');
  await expect(banner(page)).toContainText(`Showing ${notes.length} of 1,000,000 notes`);
  await expect(banner(page)).toHaveAttribute('data-graph-hidden-notes', String(1_000_000 - notes.length));
});

// Counts the texture memory the label canvases take on the GPU.
const countLabelTextures = (page: Page) =>
  page.addInitScript(() => {
    const live = new Map<WebGLTexture, number>();
    let bound: WebGLTexture | null = null;
    let pending = 0;
    const stats = { live: 0, bytes: 0, peakBytes: 0, uploads: 0, freed: 0 };
    const update = () => {
      stats.live = live.size;
      stats.bytes = [...live.values()].reduce((sum, size) => sum + size, 0);
      stats.peakBytes = Math.max(stats.peakBytes, stats.bytes);
    };
    const gl = WebGL2RenderingContext.prototype as any;
    const wrap = (name: string, before: (args: any[]) => void) => {
      const original = gl[name];
      gl[name] = function (...args: any[]) {
        before(args);
        return original.apply(this, args);
      };
    };
    wrap('bindTexture', ([, texture]) => { bound = texture; });
    wrap('texStorage2D', ([, levels, , width, height]) => {
      pending = width * height * 4 * (levels > 1 ? 4 / 3 : 1);
    });
    // Label canvases are the only canvas uploads besides the two 128px
    // halo/ring sprites and the 1024px backdrop.
    wrap('texSubImage2D', (args) => {
      const source = args[args.length - 1];
      if (!(source instanceof HTMLCanvasElement) || !bound) return;
      if (source.width === source.height) return;
      live.set(bound, pending);
      stats.uploads += 1;
      update();
    });
    wrap('deleteTexture', ([texture]) => { if (live.delete(texture)) { stats.freed += 1; update(); } });
    Object.assign(window, { labelTextures: stats });
  });

const labelStats = (page: Page) =>
  page.evaluate(() => (window as any).labelTextures as { live: number; bytes: number; peakBytes: number; uploads: number; freed: number });

// Waits until no further label is uploaded.
const settledLabels = async (page: Page) => {
  await expect.poll(async () => (await labelStats(page)).live, { timeout: 90000 }).toBeGreaterThan(0);
  let last = -1;
  await expect.poll(async () => {
    const { live } = await labelStats(page);
    const same = live === last;
    last = live;
    return same;
  }, { timeout: 90000, intervals: [2000] }).toBe(true);
  return labelStats(page);
};

const BUDGET = 128 * 1024 * 1024;

test('3D label textures stay within their memory budget and are freed on unmount', async ({ page }) => {
  test.setTimeout(240000);
  await countLabelTextures(page);
  await page.goto(`${url}?nodes=2600&graph=${process.env.LABEL_NODES ?? 2600}&view=3d`);
  await page.evaluate(() => localStorage.setItem('prism_graph_folders', 'false'));
  const stats = await settledLabels(page);
  console.log('3D labels, large graph:', JSON.stringify(stats));
  expect(stats.peakBytes).toBeLessThanOrEqual(BUDGET);
  expect(stats.live).toBeGreaterThan(20);
  await page.evaluate(() => (window as any).fixtureUnmount());
  await expect.poll(async () => (await labelStats(page)).live).toBe(0);
});

test.describe('on a 150% screen', () => {
  test.use({ deviceScaleFactor: 1.5 });

  for (const [count, titles] of [[40, 'long'], [300, 'long'], [1000, 'long'], [1700, 'short']] as const) {
    test(`a vault of ${count} notes keeps a label on every node in 3D`, async ({ page }) => {
      test.setTimeout(240000);
      await countLabelTextures(page);
      await page.goto(`${url}?nodes=${count}&graph=${count}&titles=${titles}&view=3d`);
      const stats = await settledLabels(page);
      console.log(`3D labels, ${count} notes:`, JSON.stringify(stats));
      expect(stats.live).toBe(count);
      expect(stats.peakBytes).toBeLessThanOrEqual(BUDGET);
    });
  }

  test('hovering a node adds a sharp label and rebuilds no other', async ({ page }) => {
    test.setTimeout(240000);
    await countLabelTextures(page);
    await page.goto(`${url}?nodes=300&graph=300&view=3d`);
    const before = await settledLabels(page);
    const box = (await page.locator('[data-region="graph"] canvas').first().boundingBox())!;
    let hovered = before;
    for (let step = 0; step < 400 && hovered.uploads === before.uploads; step += 1) {
      await page.mouse.move(
        box.x + box.width * (0.3 + 0.02 * (step % 20)),
        box.y + box.height * (0.3 + 0.02 * Math.floor(step / 20)),
      );
      await page.waitForTimeout(100);
      hovered = await labelStats(page);
    }
    expect(hovered.uploads - before.uploads).toBe(1);
    expect(hovered.freed).toBe(before.freed);
    expect(hovered.bytes).toBeGreaterThan(before.bytes);
  });
});

// Longest main-thread task and frame rate while the 2D graph lays itself out.
for (const motion of ['no-preference', 'reduce'] as const) {
  test(`2D lays out a huge vault without blocking the page (motion: ${motion})`, async ({ page }) => {
    test.setTimeout(180000);
    await page.emulateMedia({ reducedMotion: motion });
    await page.addInitScript(() => {
      const blocks: Array<{ start: number; duration: number }> = [];
      new PerformanceObserver((list) => {
        for (const { startTime, duration } of list.getEntries()) blocks.push({ start: startTime, duration });
      }).observe({ type: 'longtask' });
      Object.assign(window, { longTasks: blocks });
    });
    await page.goto(large);
    await expect(banner(page)).toBeVisible({ timeout: 90000 });
    const frames = await page.evaluate(() => new Promise<number>((resolve) => {
      let count = 0;
      const started = performance.now();
      const frame = () => {
        count += 1;
        const elapsed = performance.now() - started;
        if (elapsed < 3000) requestAnimationFrame(frame);
        else resolve((count * 1000) / elapsed);
      };
      requestAnimationFrame(frame);
    }));
    // The layout is drawn: every node has left the origin.
    await expect.poll(() => page.locator('g[data-node-id]').evaluateAll(
      (groups) => groups.length > 0 && groups.every((group) => group.getAttribute('transform')),
    ), { timeout: 60000 }).toBe(true);
    await expect(page.locator('rect.node-label-bg')).toHaveCount(await page.locator('g[data-node-id]').count(), { timeout: 30000 });
    // From the moment the neighbourhood arrives: loading the page does not count.
    const longest = await page.evaluate(() => Math.max(0, ...(window as any).longTasks
      .filter((task: any) => task.start >= (window as any).fixtureAnsweredAt)
      .map((task: any) => task.duration)));
    console.log(`2D ${motion}: longest task ${Math.round(longest)} ms, ${frames.toFixed(1)} fps while settling`);
    expect(longest).toBeLessThan(100);
  });
}

// The status panel of background jobs sits in the same corner as the banner.
const clickable = (page: Page, selector: string) =>
  page.locator(selector).evaluate((element) => {
    const box = element.getBoundingClientRect();
    return [0.1, 0.5, 0.9].every((x) =>
      element.contains(document.elementFromPoint(box.left + box.width * x, box.top + box.height / 2)));
  });

for (const [view, width] of [['2d', 1280], ['2d', 620], ['3d', 1280], ['3d', 620]] as const) {
  test(`the banner button and the status panel do not cover each other (${view}, ${width}px)`, async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width, height: 720 });
    await page.goto(`${url}?nodes=1000000&neighborhood=60&status${view === '3d' ? '&view=3d' : ''}`);
    await expect(banner(page)).toBeVisible({ timeout: 60000 });
    await expect(page.locator('.ingestion-log-badge')).toBeVisible();
    await expect.poll(() => clickable(page, '[data-graph-high-scale-banner] button')).toBe(true);
    await expect.poll(() => clickable(page, '.ingestion-log-badge')).toBe(true);
    // Also after the panel was dragged over the banner's place.
    const badge = (await page.locator('.ingestion-log-badge').boundingBox())!;
    const target = (await banner(page).boundingBox())!;
    await page.mouse.move(badge.x + 20, badge.y + badge.height / 2);
    await page.mouse.down();
    await page.mouse.move(target.x + target.width - badge.width + 20, target.y + target.height / 2, { steps: 4 });
    await page.mouse.up();
    await expect.poll(() => clickable(page, '[data-graph-high-scale-banner] button')).toBe(true);
    await expect.poll(() => clickable(page, '.ingestion-log-badge')).toBe(true);
  });
}
