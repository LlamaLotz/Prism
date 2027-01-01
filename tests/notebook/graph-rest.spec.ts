import { test, expect, type Page } from '@playwright/test';

// The graphs draw only while something on screen changes: at rest, without the
// window's focus, while hidden and with reduced motion they cost nothing.
const url = '/tests/notebook/graph-rest-harness.html';

const frames = (page: Page) => page.evaluate(() => (window as any).__prismAmbient?.frames as number);
const scheduled = (page: Page) => page.evaluate(() => (window as any).__prismAmbient?.scheduled as boolean);
const set = (page: Page, settings: Record<string, unknown>) =>
  page.evaluate((next) => (window as any).graphSet(next), settings);

/** Waits until no frame has been drawn for a second. */
const atRest = async (page: Page) => {
  await expect.poll(async () => {
    const before = await frames(page);
    await page.waitForTimeout(1000);
    return (await frames(page)) - before;
  }, { timeout: 90000, intervals: [100] }).toBe(0);
  expect(await scheduled(page)).toBe(false);
};

const open = async (page: Page, view: string, extra = '') => {
  await page.goto(`${url}?view=${view}&rest=1500${extra}`);
  await expect(page.locator('[data-region="graph"] canvas').first()).toBeVisible({ timeout: 45000 });
  await expect.poll(() => frames(page), { timeout: 45000 }).toBeGreaterThan(0);
};

const picture = (page: Page) => page.locator('[data-region="graph"] canvas').first().screenshot();

const wakes = async (page: Page, change: () => Promise<unknown>) => {
  await atRest(page);
  const before = await frames(page);
  await change();
  await expect.poll(() => frames(page), { timeout: 15000 }).toBeGreaterThan(before);
};

const setHidden = (page: Page, hidden: boolean) => page.evaluate((value) => {
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
  document.dispatchEvent(new Event('visibilitychange'));
}, hidden);

for (const view of ['brain', '3d']) {
  test.describe(`${view} graph`, () => {
    test.setTimeout(240000);

    test('comes to rest and wakes for the pointer, data, theme and trace', async ({ page }) => {
      await open(page, view);
      await atRest(page);
      const still = await picture(page);
      await page.waitForTimeout(700);
      expect((await picture(page)).equals(still)).toBe(true);

      const box = (await page.locator('[data-region="graph"] canvas').first().boundingBox())!;
      await wakes(page, () => page.mouse.move(box.x + 30, box.y + 30));
      await wakes(page, () => set(page, { count: 70 }));
      await wakes(page, () => set(page, { themeMode: 'light' }));
      await wakes(page, () => set(page, { nodeColor: '#f97316' }));
      if (view === 'brain') await wakes(page, () => set(page, { size: 2 }));
      await wakes(page, () => set(page, { width: '60%' }));
      await wakes(page, () => set(page, { trace: 'running' }));
      // A running trace counts as activity for as long as it runs.
      await page.waitForTimeout(3000);
      const before = await frames(page);
      await page.waitForTimeout(1000);
      expect((await frames(page)) - before).toBeGreaterThan(0);
      await set(page, { trace: 'none' });
      await atRest(page);
    });

    test('draws nothing without focus or while hidden, and one frame for a change without focus', async ({ page }) => {
      await page.addInitScript(() => {
        (window as any).fixtureFocused = true;
        document.hasFocus = () => (window as any).fixtureFocused;
      });
      await open(page, view);
      await set(page, { autoRotate: true });
      const before = await frames(page);
      await page.waitForTimeout(2500);
      // Auto-rotate keeps turning, at rest too, while the window has focus.
      expect((await frames(page)) - before).toBeGreaterThan(3);

      await page.evaluate(() => {
        (window as any).fixtureFocused = false;
        window.dispatchEvent(new Event('blur'));
      });
      await atRest(page);
      await wakes(page, () => set(page, { themeMode: 'light' }));
      await atRest(page);

      await page.evaluate(() => {
        (window as any).fixtureFocused = true;
        window.dispatchEvent(new Event('focus'));
      });
      const turning = await frames(page);
      await expect.poll(() => frames(page), { timeout: 15000 }).toBeGreaterThan(turning + 3);

      await setHidden(page, true);
      await atRest(page);
      const hidden = await frames(page);
      await set(page, { themeMode: 'dark' });
      await page.waitForTimeout(1000);
      expect(await frames(page)).toBe(hidden);
      await setHidden(page, false);
      await expect.poll(() => frames(page), { timeout: 15000 }).toBeGreaterThan(hidden);
    });

    test('with reduced motion is still at once, and a change at rest is on screen', async ({ page }) => {
      await page.emulateMedia({ reducedMotion: 'reduce' });
      await open(page, view);
      await atRest(page);
      const changes: Array<Record<string, unknown>> = [
        { themeMode: 'light' }, { nodeColor: '#f97316' }, { count: 90 }, { trace: 'done' },
        ...(view === 'brain' ? [{ size: 2 }] : []),
      ];
      for (const change of changes) {
        const before = await picture(page);
        await set(page, change);
        await atRest(page);
        const after = await picture(page);
        expect(after.equals(before), `${JSON.stringify(change)} changes the picture`).toBe(false);
        // Drawing once more changes nothing: the picture was already current.
        const count = await frames(page);
        await page.evaluate(() => window.dispatchEvent(new Event('focus')));
        await expect.poll(() => frames(page), { timeout: 15000 }).toBeGreaterThan(count);
        await atRest(page);
        expect((await picture(page)).equals(after), `${JSON.stringify(change)} was fully drawn`).toBe(true);
      }
    });
  });
}

for (const motion of ['no-preference', 'reduce'] as const) {
  test(`a settled 2D graph asks for no frames, with a finished trace too (motion: ${motion})`, async ({ page }) => {
    test.setTimeout(120000);
    await page.emulateMedia({ reducedMotion: motion });
    await page.addInitScript(() => {
      const request = window.requestAnimationFrame.bind(window);
      (window as any).frameRequests = 0;
      window.requestAnimationFrame = (callback) => {
        (window as any).frameRequests += 1;
        return request(callback);
      };
    });
    await page.goto(`${url}?view=2d&rest=1500`);
    await expect(page.locator('g[data-node-id]').first()).toBeVisible({ timeout: 45000 });
    const requests = () => page.evaluate(() => (window as any).frameRequests as number);
    const idle = () => expect.poll(async () => {
      const before = await requests();
      await page.waitForTimeout(1000);
      return (await requests()) - before;
    }, { timeout: 60000, intervals: [100] }).toBe(0);
    const animations = () => page.evaluate(() =>
      document.getAnimations().filter((animation) => animation.playState === 'running').length);
    await idle();
    expect(await animations()).toBe(0);
    await set(page, { trace: 'done' });
    await expect(page.locator('.trace-flow').first()).toBeAttached();
    await expect(page.locator('.trace-neuron')).toHaveCount(2);
    await idle();
    await expect.poll(animations).toBe(0);

    // The trace marks follow the graph when it is zoomed at rest.
    const mark = page.locator('.trace-neuron').first();
    const before = await mark.getAttribute('transform');
    const box = (await page.locator('.graph-canvas').boundingBox())!;
    await page.mouse.move(box.x + 60, box.y + 60);
    await page.mouse.wheel(0, -400);
    await expect.poll(() => mark.getAttribute('transform')).not.toBe(before);
    await idle();
  });
}
