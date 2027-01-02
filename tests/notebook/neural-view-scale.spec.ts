import { test, expect } from '@playwright/test';

const url = '/tests/notebook/graph-scale-harness.html?view=neural&blocks&neuralNotes=10000&neuralBlocks=40000';
const neural = '[data-neural-graph]';

test.describe('Neural View 10k-note / 40k-block scale benchmark', () => {
  test.setTimeout(180000);

  test('opens 10,000 notes + 40,000 blocks, morphs smoothly, and settles to 0 fps at rest', async ({ page }) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(err.message));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(msg.text());
    });

    await page.setViewportSize({ width: 1280, height: 800 });

    const navStart = Date.now();
    await page.goto(url);
    const root = page.locator(neural);
    await expect(root).toBeVisible({ timeout: 60000 });
    await expect(root).toHaveAttribute('data-neural-ready', 'true', { timeout: 60000 });
    await expect(root).toHaveAttribute('data-neural-notes', '10000', { timeout: 60000 });
    await expect(root).toHaveAttribute('data-neural-blocks-count', '40000', { timeout: 60000 });
    await expect.poll(
      () => page.evaluate(() => (window as any).__prismAmbient?.frames ?? 0),
      { timeout: 60000 },
    ).toBeGreaterThan(0);
    const openAndUploadMs = Date.now() - navStart;

    // Wait for initial ambient rest (0 fps).
    await expect.poll(async () => {
      const before = await page.evaluate(() => (window as any).__prismAmbient?.frames as number);
      await page.waitForTimeout(800);
      return (await page.evaluate(() => (window as any).__prismAmbient?.frames as number)) - before;
    }, { timeout: 30000, intervals: [100] }).toBe(0);

    // Benchmark morphing through Brain -> Clusters -> Lifelines -> Galaxy.
    const morphTimings: Record<string, number> = {};
    for (const mode of ['brain', 'clusters', 'lifelines', 'galaxy'] as const) {
      const morphStart = Date.now();
      await root.locator(`[data-neural-layout-btn="${mode}"]`).click();
      await expect(root).toHaveAttribute('data-neural-layout', mode);
      await expect(root).toHaveAttribute('data-neural-morphing', 'false', { timeout: 20000 });
      morphTimings[mode] = Date.now() - morphStart;
    }

    // Confirm 0 fps at rest after morphs settle.
    await expect.poll(async () => {
      const before = await page.evaluate(() => (window as any).__prismAmbient?.frames as number);
      await page.waitForTimeout(1000);
      return (await page.evaluate(() => (window as any).__prismAmbient?.frames as number)) - before;
    }, { timeout: 30000, intervals: [100] }).toBe(0);
    const scheduledAtRest = await page.evaluate(() => (window as any).__prismAmbient?.scheduled as boolean);
    expect(scheduledAtRest).toBe(false);

    // Log exact benchmark measurements for verification output.
    console.log(
      `[neural-scale-bench] notes=10000 blocks=40000 openAndUploadMs=${openAndUploadMs} morphMs=${JSON.stringify(morphTimings)} restScheduled=${scheduledAtRest}`,
    );

    expect(errors).toEqual([]);
  });
});
