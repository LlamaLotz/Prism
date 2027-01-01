import { test, expect, type Page } from '@playwright/test';

// The backdrop behind the three graphs: fixed to the pane, drawn inside the 3D
// scenes, the same colours in 2D and 3D, and nothing at all for 'none'.
const url = '/tests/notebook/graph-rest-harness.html';
const SCENES = ['prism', 'solar-system', 'stars', 'clouds'] as const;

const set = (page: Page, settings: Record<string, unknown>) =>
  page.evaluate((next) => (window as any).graphSet(next), settings);
const frames = (page: Page) => page.evaluate(() => ((window as any).__prismAmbient?.frames ?? 0) as number);
const atRest = (page: Page, timeout = 90000) => expect.poll(async () => {
  const before = await frames(page);
  await page.waitForTimeout(1000);
  return (await frames(page)) - before;
}, { timeout, intervals: [100] }).toBe(0);

const canvas = (page: Page) => page.locator('[data-region="graph"] .graph-canvas');

/** Mean colour of a patch of the graph pane, as the screen shows it. */
const patch = async (page: Page, png: Buffer, x: number, y: number) => page.evaluate(
  async ([data, px, py]) => {
    const image = new Image();
    image.src = `data:image/png;base64,${data}`;
    await image.decode();
    const copy = document.createElement('canvas');
    copy.width = image.width;
    copy.height = image.height;
    const context = copy.getContext('2d')!;
    context.drawImage(image, 0, 0);
    const pixels = context.getImageData(Math.round(image.width * Number(px)), Math.round(image.height * Number(py)), 24, 24).data;
    const sum = [0, 0, 0];
    for (let i = 0; i < pixels.length; i += 4) for (let c = 0; c < 3; c += 1) sum[c] += pixels[i + c];
    return sum.map((value) => value / (pixels.length / 4));
  },
  [png.toString('base64'), x, y] as const,
);

const open = async (page: Page, view: string, extra: string) => {
  await page.goto(`${url}?view=${view}&rest=1500${extra}`);
  await expect(page.locator('[data-region="graph"] .graph-canvas')).toBeVisible({ timeout: 45000 });
};

// Corners and edges, away from the graph in the middle.
const SPOTS: Array<[number, number]> = [[0.02, 0.03], [0.93, 0.04], [0.22, 0.93], [0.94, 0.93], [0.06, 0.5]];

for (const mode of ['dark', 'light', 'black'] as const) {
  test(`every scene shows the same colours in 2D, 3D and Brain (${mode})`, async ({ page }) => {
    test.setTimeout(600000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    for (const scene of SCENES) {
      const colours: Record<string, number[][]> = {};
      for (const view of ['2d', '3d', 'brain']) {
        // A handful of nodes, so the spots stay clear of the graph itself.
        await open(page, view, `&mode=${mode}&scene=${scene}&nodes=12`);
        await atRest(page);
        const png = await canvas(page).screenshot();
        colours[view] = [];
        for (const [x, y] of SPOTS) colours[view].push(await patch(page, png, x, y));
      }
      for (const view of ['3d', 'brain']) {
        for (const [i, colour] of colours[view].entries()) {
          for (let c = 0; c < 3; c += 1) {
            expect(Math.abs(colour[c] - colours['2d'][i][c]), `${scene} ${view} spot ${i} channel ${c}: ${colour} vs 2D ${colours['2d'][i]}`)
              .toBeLessThan(6);
          }
        }
      }
    }
  });
}

for (const view of ['2d', 'brain']) {
  test(`${view}: 'none' is today's picture, and a scene drifts then rests`, async ({ page }) => {
    test.setTimeout(240000);
    await open(page, view, '&nodes=20');
    await atRest(page);
    const plain = await canvas(page).screenshot();
    await expect(page.locator('[data-graph-backdrop]:not([data-graph-backdrop="none"])')).toHaveCount(0);
    await set(page, { scene: 'stars' });
    await expect(page.locator('[data-graph-backdrop="stars"]')).toHaveCount(1);
    await page.mouse.move(5, 5);
    await page.mouse.move(40, 40);
    const before = await frames(page);
    await expect.poll(() => frames(page), { timeout: 20000 }).toBeGreaterThan(before + 3);
    await atRest(page);
    expect((await canvas(page).screenshot()).equals(plain)).toBe(false);
    await set(page, { scene: 'none' });
    await expect(page.locator('[data-graph-backdrop]:not([data-graph-backdrop="none"])')).toHaveCount(0);
    await atRest(page);
  });
}

test('3d: the backdrop never draws by itself', async ({ page }) => {
  test.setTimeout(240000);
  // Anything that drifts would keep going for ten minutes here.
  await page.goto(`${url}?view=3d&rest=600000&nodes=20&scene=stars`);
  await expect(canvas(page)).toBeVisible({ timeout: 45000 });
  await expect.poll(() => frames(page), { timeout: 45000 }).toBeGreaterThan(0);
  await atRest(page, 20000);
  await page.mouse.move(5, 5);
  await page.mouse.move(40, 40);
  await atRest(page, 20000);
  const before = await frames(page);
  await page.waitForTimeout(2000);
  expect(await frames(page)).toBe(before);
});

test('the 2D backdrop stays put while the graph zooms', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await open(page, '2d', '&scene=stars&nodes=12');
  await atRest(page);
  const layers = () => page.locator('[data-graph-backdrop], [data-graph-backdrop-particles]')
    .evaluateAll((all) => all.map((layer) => (layer as HTMLCanvasElement).toDataURL()));
  const before = await layers();
  const box = (await canvas(page).boundingBox())!;
  await page.mouse.move(box.x + 60, box.y + 60);
  await page.mouse.wheel(0, -400);
  await page.waitForTimeout(500);
  expect(await layers()).toEqual(before);
});

/**
 * WCAG contrast of the node pixels against the same spot with no graph. Nodes
 * are the coloured pixels the graph adds; links are grey and labels white.
 */
const nodeContrast = (page: Page, withGraph: Buffer, empty: Buffer) => page.evaluate(
  async ([a, b]) => {
    const pixels = async (data: string) => {
      const image = new Image();
      image.src = `data:image/png;base64,${data}`;
      await image.decode();
      const copy = document.createElement('canvas');
      copy.width = image.width;
      copy.height = image.height;
      const context = copy.getContext('2d')!;
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, image.width, image.height).data;
    };
    const [graph, ground] = [await pixels(a), await pixels(b)];
    const luminance = (data: Uint8ClampedArray, i: number) => [0.2126, 0.7152, 0.0722].reduce((sum, weight, c) => {
      const value = data[i + c] / 255;
      return sum + weight * (value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
    }, 0);
    const found: number[] = [];
    for (let i = 0; i < graph.length; i += 4) {
      const coloured = Math.max(graph[i], graph[i + 1], graph[i + 2]) - Math.min(graph[i], graph[i + 1], graph[i + 2]);
      const added = Math.max(...[0, 1, 2].map((c) => Math.abs(graph[i + c] - ground[i + c])));
      if (coloured < 60 || added < 30) continue;
      const [high, low] = [luminance(graph, i), luminance(ground, i)].sort((x, y) => y - x);
      found.push((high + 0.05) / (low + 0.05));
    }
    found.sort((x, y) => x - y);
    return { count: found.length, median: found[Math.floor(found.length / 2)] ?? 1 };
  },
  [withGraph.toString('base64'), empty.toString('base64')] as const,
);

for (const view of ['2d', '3d', 'brain']) {
  test(`${view}: nodes stand out against every scene in the light theme`, async ({ page }) => {
    test.setTimeout(420000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    for (const scene of ['none', ...SCENES]) {
      const shots: Buffer[] = [];
      for (const nodes of [60, 0]) {
        await open(page, view, `&mode=light&scene=${scene}&nodes=${nodes}`);
        await atRest(page);
        shots.push(await canvas(page).screenshot());
      }
      const { count, median } = await nodeContrast(page, shots[0], shots[1]);
      console.log(`${view} ${scene}: ${count} node pixels, median contrast ${median.toFixed(2)}`);
      expect(count, `${scene}: coloured node pixels`).toBeGreaterThan(60);
      expect(median, `${scene}: node contrast`).toBeGreaterThanOrEqual(3);
    }
  });
}
