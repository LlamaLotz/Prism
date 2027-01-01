import { test, expect, type Page } from '@playwright/test';

// What one frame of the 3D graph costs, and that the cheaper drawing still
// answers the pointer.
const url = '/tests/notebook/graph-rest-harness.html?view=3d&rest=1500';

const frames = (page: Page) => page.evaluate(() => ((window as any).__prismAmbient?.frames ?? 0) as number);
const atRest = (page: Page) => expect.poll(async () => {
  const before = await frames(page);
  await page.waitForTimeout(1000);
  return (await frames(page)) - before;
}, { timeout: 90000, intervals: [100] }).toBe(0);
const canvas = (page: Page) => page.locator('[data-region="graph"] .graph-canvas');

test('a frame takes far fewer draw calls than there are notes, links and glows', async ({ page }) => {
  test.setTimeout(240000);
  await page.addInitScript(() => {
    (window as any).draws = 0;
    const proto = WebGL2RenderingContext.prototype as any;
    for (const name of ['drawArrays', 'drawElements', 'drawArraysInstanced', 'drawElementsInstanced']) {
      const original = proto[name];
      proto[name] = function (...args: unknown[]) {
        (window as any).draws += 1;
        return original.apply(this, args);
      };
    }
  });
  await page.goto(`${url}&nodes=400`);
  await expect(canvas(page)).toBeVisible({ timeout: 45000 });
  await atRest(page);
  const before = { draws: await page.evaluate(() => (window as any).draws), frames: await frames(page) };
  const box = (await canvas(page).boundingBox())!;
  await page.mouse.move(box.x + 30, box.y + 30);
  await page.mouse.down();
  for (let i = 1; i <= 10; i += 1) await page.mouse.move(box.x + 30 + i * 8, box.y + 30);
  await page.mouse.up();
  await atRest(page);
  const drawn = (await frames(page)) - before.frames;
  const perFrame = ((await page.evaluate(() => (window as any).draws)) - before.draws) / drawn;
  // 400 labels stay one call each; notes, glows and links no longer do.
  expect(perFrame).toBeLessThan(600);
});

test('the 2D layout stops once nothing visibly moves', async ({ page }) => {
  test.setTimeout(240000);
  await page.addInitScript(() => {
    (window as any).layoutSteps = 0;
    new MutationObserver((all) => {
      if (all.some((m) => (m.target as Element).parentElement?.classList.contains('nodes'))) (window as any).layoutSteps += 1;
    }).observe(document, { subtree: true, attributes: true, attributeFilter: ['transform'] });
  });
  await page.goto('/tests/notebook/graph-rest-harness.html?view=2d&nodes=200');
  await expect(page.locator('.nodes > g')).toHaveCount(200, { timeout: 45000 });
  const steps = () => page.evaluate(() => (window as any).layoutSteps as number);
  await expect.poll(async () => {
    const before = await steps();
    await page.waitForTimeout(2000);
    return (await steps()) - before;
  }, { timeout: 120000, intervals: [100] }).toBe(0);
  // Cooling all the way down draws about 95 steps, most of them moving nothing.
  expect(await steps()).toBeGreaterThan(5);
  expect(await steps()).toBeLessThan(75);
});

test('hovering a note still picks and highlights it', async ({ page }) => {
  test.setTimeout(240000);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(`${url}&nodes=20`);
  await expect(canvas(page)).toBeVisible({ timeout: 45000 });
  await atRest(page);
  const shot = await canvas(page).screenshot();
  // The middle of the largest bright note.
  const spot = await page.evaluate(async (data) => {
    const image = new Image();
    image.src = `data:image/png;base64,${data}`;
    await image.decode();
    const copy = document.createElement('canvas');
    copy.width = image.width;
    copy.height = image.height;
    const context = copy.getContext('2d')!;
    context.drawImage(image, 0, 0);
    const pixels = context.getImageData(0, 0, image.width, image.height).data;
    const bright = (x: number, y: number) => {
      const i = (y * image.width + x) * 4;
      return pixels[i + 1] > 180 && pixels[i + 2] > 200;
    };
    let best = { x: 0, y: 0, score: 0 };
    for (let y = 60; y < image.height - 60; y += 1) {
      for (let x = 6; x < image.width - 6; x += 1) {
        if (!bright(x, y)) continue;
        let score = 0;
        for (let dy = -5; dy <= 5; dy += 1) for (let dx = -5; dx <= 5; dx += 1) score += bright(x + dx, y + dy) ? 1 : 0;
        if (score > best.score) best = { x, y, score };
      }
    }
    return { x: best.x / image.width, y: best.y / image.height };
  }, shot.toString('base64'));
  const box = (await canvas(page).boundingBox())!;
  const around = { x: box.x + spot.x * box.width - 20, y: box.y + spot.y * box.height - 20, width: 40, height: 40 };
  const plain = await page.screenshot({ clip: around });
  await page.mouse.move(around.x + 20, around.y + 20);
  await page.mouse.move(around.x + 21, around.y + 20);
  await expect(canvas(page).getByText(/^Note \d+$/)).toBeVisible({ timeout: 15000 });
  await atRest(page);
  expect((await page.screenshot({ clip: around })).equals(plain)).toBe(false);
});
