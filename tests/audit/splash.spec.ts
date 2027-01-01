import { test, expect, type Page } from '@playwright/test';

/**
 * Startup splash: the recorded Liquid Glass Logo entrance, its resting frame and
 * every way of doing without it. Screenshots are evidence in
 * test-results/audit, not committed goldens.
 */

const HARNESS = '/tests/splash/harness.html';
const ICONS = ['blue-ac', 'grey-ac', 'white-ac', 'blue', 'grey', 'white', 'bw-ac'];
const UPLOAD =
  'data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><circle cx="32" cy="32" r="30" fill="red"/></svg>';

const container = '.splash-screen-container';

/** Files of the recordings actually requested (not the dev server's URL modules). */
function watchRecordings(page: Page) {
  const requested: string[] = [];
  page.on('request', (request) => {
    const address = new URL(request.url());
    if (address.pathname.endsWith('.webm') && address.search === '') {
      requested.push(address.pathname.split('/').pop()!);
    }
  });
  return requested;
}

/** Records the splash's states and every request for a WebGL context. */
async function probe(page: Page) {
  await page.addInitScript(() => {
    const state = {
      webgl: 0,
      presentations: [] as string[],
      firstFrame: null as null | Record<string, unknown>,
      errors: [] as string[],
    };
    Object.assign(window, { splashProbe: state });
    window.addEventListener('error', (event) => state.errors.push(String(event.message)));
    const original = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, type: string, ...rest: unknown[]) {
      if (type.includes('webgl')) state.webgl++;
      return (original as any).call(this, type, ...rest);
    } as typeof original;
    new MutationObserver(() => {
      const splash = document.querySelector('.splash-screen-container');
      if (!splash) return;
      state.firstFrame ??= {
        background: getComputedStyle(splash).backgroundColor,
        video: Boolean(splash.querySelector('video')),
        stillOpacity: getComputedStyle(splash.querySelector('.splash-still') ?? splash).opacity,
      };
      const now = splash.getAttribute('data-splash-presentation')!;
      if (state.presentations.at(-1) !== now) state.presentations.push(now);
    }).observe(document, { subtree: true, childList: true, attributes: true });
  });
}

const splashProbe = (page: Page) => page.evaluate(() => (window as any).splashProbe);
const setLoading = (page: Page, value: boolean) =>
  page.evaluate((v) => (window as any).splashHarness.setLoading(v), value);
const events = (page: Page) =>
  page.evaluate(() => (window as any).splashHarness.events as { type: string; t: number }[]);

/** Mean absolute difference (0-255) between two screenshots of the same size. */
function meanDifference(page: Page, first: Buffer, second: Buffer) {
  return page.evaluate(
    async ([a, b]) => {
      const pixels = async (data: string) => {
        const image = new Image();
        image.src = `data:image/png;base64,${data}`;
        await image.decode();
        const canvas = document.createElement('canvas');
        canvas.width = image.width;
        canvas.height = image.height;
        const context = canvas.getContext('2d')!;
        context.drawImage(image, 0, 0);
        return context.getImageData(0, 0, canvas.width, canvas.height).data;
      };
      const [x, y] = await Promise.all([pixels(a), pixels(b)]);
      if (x.length !== y.length) return 255;
      let sum = 0;
      for (let i = 0; i < x.length; i++) sum += Math.abs(x[i] - y[i]);
      return sum / x.length;
    },
    [first.toString('base64'), second.toString('base64')],
  );
}

test('plays the recording once, ends on the still logo and leaves when boot is done', async ({ page }) => {
  await probe(page);
  const requested = watchRecordings(page);
  await page.goto(HARNESS);

  const video = page.locator('video.splash-video');
  await expect(video).toHaveAttribute('src', /^blob:/);
  expect(
    await video.evaluate((v: HTMLVideoElement) => [v.muted, v.loop, v.playsInline]),
  ).toEqual([true, false, true]);
  await expect(page.locator(container)).toHaveAttribute('data-splash-presentation', 'playing');
  await page.screenshot({ path: 'test-results/audit/splash-playing.png' });
  await expect(page.locator(container)).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 4000 });
  expect(await video.evaluate((v: HTMLVideoElement) => [v.ended, v.videoWidth, v.videoHeight, v.duration.toFixed(2)])).toEqual([
    true, 672, 672, '1.77',
  ]);
  await expect(page.locator('img.splash-still')).toHaveCSS('opacity', '1');
  await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'false');
  await expect(page.locator('.splash-version')).toHaveText(/^v\d+\.\d+\.\d+$/);

  // Boot is still running: the splash stays and the shine sweeps the logo.
  await expect(page.locator('.splash-logo-shine')).toHaveAttribute('data-active', 'true');
  await page.waitForTimeout(900);
  await expect(page.locator(container)).toHaveAttribute('data-fading', 'false');
  await page.screenshot({ path: 'test-results/audit/splash-rest-shine.png' });

  await setLoading(page, false);
  await expect(page.getByTestId('splash-finished')).toBeVisible({ timeout: 3000 });
  const state = await splashProbe(page);
  expect(state.presentations).toEqual(['loading', 'playing', 'rest']);
  expect(state.firstFrame).toEqual({ background: 'rgb(0, 0, 0)', video: true, stillOpacity: '0' });
  expect(state.webgl, 'WebGL contexts created at startup').toBe(0);
  expect(requested).toEqual(['blue-ac.webm']);
  const log = await events(page);
  const at = (type: string) => log.find((event) => event.type === type)!.t;
  expect(at('fadeStart') - at('loading')).toBeGreaterThanOrEqual(200);
  expect(at('finish') - at('fadeStart')).toBeGreaterThanOrEqual(400);
  expect(log.filter((event) => event.type === 'finish')).toHaveLength(1);
});

test('a boot that finishes first still sees the whole entrance', async ({ page }) => {
  await probe(page);
  await page.goto(`${HARNESS}?loading=0`);
  await expect(page.getByTestId('splash-finished')).toBeVisible({ timeout: 6000 });
  expect((await splashProbe(page)).presentations).toEqual(['loading', 'playing', 'rest']);
  const log = await events(page);
  const took = log.find((e) => e.type === 'finish')!.t - log.find((e) => e.type === 'mount')!.t;
  // 1.77 s of recording, 250 ms hold and a 420 ms fade.
  expect(took).toBeGreaterThan(2300);
  expect(took).toBeLessThan(3600);
  await expect(page.locator('.splash-logo-shine')).toHaveCount(0);
});

for (const icon of ICONS) {
  test(`plays the ${icon} recording for the ${icon} icon and nothing else`, async ({ page }) => {
    const requested = watchRecordings(page);
    await page.addInitScript((id) => localStorage.setItem('prism_splash_logo', id), icon);
    await page.goto(HARNESS);
    await expect(page.locator(container)).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 5000 });
    await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'false');
    await expect(page.locator('video')).toHaveAttribute('data-splash-logo', icon);
    await expect(page.locator('img.splash-still')).toHaveAttribute('src', new RegExp(`/${icon}\\.webp`));
    expect(requested).toEqual([`${icon}.webm`]);
    await page.locator('.splash-logo-host').screenshot({ path: `test-results/audit/splash-rest-${icon}.png` });
  });

  test(`the ${icon} recording ends on its still logo without a jump`, async ({ page }) => {
    await page.goto(`${HARNESS}?logo=${icon}`);
    await expect(page.locator(container)).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 5000 });
    await page.locator('.splash-logo-shine').evaluate((node) => ((node as HTMLElement).style.display = 'none'));
    const host = page.locator('.splash-logo-host');
    const still = await host.screenshot();
    await page.locator('img.splash-still').evaluate((node) => ((node as HTMLElement).style.visibility = 'hidden'));
    const lastFrame = await host.screenshot();
    const difference = await meanDifference(page, still, lastFrame);
    console.log(`SPLASH ${icon} last frame to still logo: ${difference.toFixed(3)}`);
    expect(difference).toBeLessThan(0.5);
    // Both must actually show the logo, or the comparison proves nothing.
    await page.locator('video').evaluate((node) => ((node as HTMLElement).style.visibility = 'hidden'));
    expect(await meanDifference(page, still, await host.screenshot())).toBeGreaterThan(1.5);
  });
}

test('the recording is black where the page is black', async ({ page }) => {
  await page.goto(HARNESS);
  await expect(page.locator(container)).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 5000 });
  await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'false');
  await page.locator('img.splash-still').evaluate((node) => ((node as HTMLElement).style.visibility = 'hidden'));
  const box = (await page.locator('video').boundingBox())!;
  // Straddles the recording's left edge: a lifted black would show as a step.
  const edge = await page.screenshot({ clip: { x: box.x - 20, y: box.y + 20, width: 40, height: 40 } });
  await page.locator('video').evaluate((node) => ((node as HTMLElement).style.display = 'none'));
  const without = await page.screenshot({ clip: { x: box.x - 20, y: box.y + 20, width: 40, height: 40 } });
  expect(await meanDifference(page, edge, without)).toBe(0);
});

test('an unknown icon and the default both play the default recording', async ({ page }) => {
  const requested = watchRecordings(page);
  await page.goto(`${HARNESS}?logo=retired-icon`);
  await expect(page.locator('video')).toHaveAttribute('data-splash-logo', 'blue-ac');
  await expect.poll(() => requested).toEqual(['blue-ac.webm']);
});

test('settings arriving before the first frame switch the icon, later ones do not', async ({ page }) => {
  await page.route('**/blue-ac.webm', async (route) => {
    if (new URL(route.request().url()).search) return route.continue();
    await new Promise((resolve) => setTimeout(resolve, 300));
    await route.continue();
  });
  await page.goto(HARNESS);
  await expect(page.locator('video')).toHaveAttribute('data-splash-logo', 'blue-ac');
  await page.evaluate(() => (window as any).splashHarness.setLogo('grey'));
  await expect(page.locator(container)).toHaveAttribute('data-splash-presentation', 'playing');
  await expect(page.locator('video')).toHaveAttribute('data-splash-logo', 'grey');
  await page.evaluate(() => (window as any).splashHarness.setLogo('white'));
  await expect(page.locator(container)).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 5000 });
  await expect(page.locator('img.splash-still')).toHaveAttribute('data-splash-logo', 'grey');
  await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'false');
});

/** The still logo faded in, and the splash left without waiting for any video. */
async function expectStill(page: Page, reason: string) {
  const splash = page.locator(container);
  await expect(splash).toHaveAttribute('data-splash-fallback', reason);
  await expect(splash).toHaveAttribute('data-splash-intro-done', 'true');
  await expect(page.locator('img.splash-still')).toHaveCSS('opacity', '1');
  await expect(page.locator('video')).toHaveCount(0);
  await setLoading(page, false);
  await expect(page.getByTestId('splash-finished')).toBeVisible({ timeout: 3000 });
  expect((await splashProbe(page)).webgl).toBe(0);
}

test('reduced motion shows the still logo and fetches no recording', async ({ page }) => {
  await probe(page);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const requested = watchRecordings(page);
  await page.goto(HARNESS);
  await page.screenshot({ path: 'test-results/audit/splash-reduced-motion.png' });
  await expectStill(page, 'reduced-motion');
  expect(requested).toEqual([]);
});

test('turning reduced motion on while it plays shows the still logo', async ({ page }) => {
  await probe(page);
  await page.goto(HARNESS);
  await expect(page.locator(container)).toHaveAttribute('data-splash-presentation', 'playing');
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expectStill(page, 'reduced-motion');
});

test('a web view without VP9 shows the still logo', async ({ page }) => {
  await probe(page);
  await page.addInitScript(() => {
    HTMLMediaElement.prototype.canPlayType = () => '';
  });
  await page.goto(HARNESS);
  await expectStill(page, 'unsupported');
});

test('a recording that cannot be loaded shows the still logo', async ({ page }) => {
  await probe(page);
  await page.route('**/*.webm', (route) =>
    new URL(route.request().url()).search ? route.continue() : route.fulfill({ status: 404 }),
  );
  await page.goto(HARNESS);
  await expectStill(page, 'error');
});

test('a damaged recording shows the still logo', async ({ page }) => {
  await probe(page);
  await page.route('**/*.webm', (route) =>
    new URL(route.request().url()).search
      ? route.continue()
      : route.fulfill({ status: 200, contentType: 'video/webm', body: 'not a video' }),
  );
  await page.goto(HARNESS);
  await expectStill(page, 'error');
});

test('refused autoplay shows the still logo', async ({ page }) => {
  await probe(page);
  await page.addInitScript(() => {
    HTMLMediaElement.prototype.play = () => Promise.reject(new DOMException('refused', 'NotAllowedError'));
  });
  await page.goto(HARNESS);
  await expectStill(page, 'autoplay');
});

test('no frame within 600 ms of the first paint shows the still logo', async ({ page }) => {
  await probe(page);
  // Never answered.
  await page.route('**/*.webm', (route) =>
    new URL(route.request().url()).search ? route.continue() : new Promise<void>(() => {}),
  );
  await page.goto(HARNESS);
  await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'timeout', { timeout: 3000 });
  const waited = await page.evaluate(
    () => performance.now() - (window as any).splashHarness.events.find((e: any) => e.type === 'mount').t,
  );
  expect(waited).toBeGreaterThanOrEqual(580);
  expect(waited).toBeLessThan(1500);
  await expectStill(page, 'timeout');
});

test('a late playing event does not discard a recording that is already running', async ({ page }) => {
  await page.addInitScript(() => {
    // The frames advance, but `playing` reaches the splash only after the deadline.
    HTMLMediaElement.prototype.play = function (this: HTMLMediaElement) {
      Object.defineProperty(this, 'currentTime', { get: () => 0.3 });
      setTimeout(() => this.dispatchEvent(new Event('playing')), 900);
      return Promise.resolve();
    };
  });
  await page.goto(HARNESS);
  await expect(page.locator(container)).toHaveAttribute('data-splash-presentation', 'playing', { timeout: 4000 });
  await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'false');
});

test('a recording that stalls half way cannot hold the splash', async ({ page }) => {
  await probe(page);
  await page.addInitScript(() => {
    // Reports that it plays, then never advances.
    HTMLMediaElement.prototype.play = function (this: HTMLMediaElement) {
      setTimeout(() => this.dispatchEvent(new Event('playing')), 50);
      return Promise.resolve();
    };
  });
  await page.goto(`${HARNESS}?loading=0`);
  await expect(page.getByTestId('splash-finished')).toBeVisible({ timeout: 5000 });
});

test('a hidden window shows the still logo', async ({ page }) => {
  await probe(page);
  await page.addInitScript(() => {
    Object.defineProperty(document, 'visibilityState', { get: () => 'hidden' });
  });
  await page.goto(HARNESS);
  await expectStill(page, 'hidden');
});

test('hiding the window while it plays shows the still logo', async ({ page }) => {
  await probe(page);
  await page.goto(HARNESS);
  await expect(page.locator(container)).toHaveAttribute('data-splash-presentation', 'playing');
  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { get: () => 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await expectStill(page, 'hidden');
});

test('an uploaded icon is shown as it is, without a recording', async ({ page }) => {
  await probe(page);
  await page.goto(`${HARNESS}?logo=${encodeURIComponent(UPLOAD)}`);
  await expect(page.locator('img.splash-upload')).toHaveAttribute('src', UPLOAD);
  await expect(page.locator(container)).toHaveAttribute('data-splash-fallback', 'upload');
  await setLoading(page, false);
  await expect(page.getByTestId('splash-finished')).toBeVisible({ timeout: 1500 });
});

test('unmounting half way stops the recording and leaves nothing behind', async ({ page }) => {
  await probe(page);
  const pageErrors: string[] = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));
  await page.goto(`${HARNESS}?strict=1&loading=0`);
  await expect(page.locator(container)).toHaveAttribute('data-splash-presentation', 'playing');
  const video = await page.locator('video').elementHandle();
  await page.evaluate(() => (window as any).splashHarness.setVisible(false));
  await expect(page.locator(container)).toHaveCount(0);
  expect(await video!.evaluate((v: HTMLVideoElement) => [v.paused, v.getAttribute('src')])).toEqual([true, null]);
  expect(await page.evaluate(() => document.documentElement.classList.contains('splash-mode'))).toBe(false);
  await page.waitForTimeout(3000);
  expect((await events(page)).map((event) => event.type)).not.toContain('finish');
  expect(pageErrors).toEqual([]);
});

for (const scale of [1, 1.25, 1.5, 2]) {
  test(`keeps the component's size and centre at ${scale * 100} % display scale`, async ({ browser, baseURL }) => {
    const page = await browser.newPage({ baseURL, deviceScaleFactor: scale, viewport: { width: 1200, height: 800 } });
    await page.goto(HARNESS);
    await expect(page.locator(container)).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 5000 });
    for (const [width, height, side] of [
      [1200, 800, 336],
      // Narrow: 90vw of 486 needed. Short: the 16rem minimum of 384 needed.
      [400, 800, (360 * 336) / 486],
      [1200, 300, (256 * 336) / 384],
    ]) {
      await page.setViewportSize({ width, height });
      const box = (await page.locator('video').boundingBox())!;
      expect(box.width).toBeCloseTo(side, 0);
      expect(box.height).toBeCloseTo(side, 0);
      expect(box.x + box.width / 2).toBeCloseTo(width / 2, 0);
      expect(box.y + box.height / 2).toBeCloseTo(height / 2, 0);
    }
    await page.setViewportSize({ width: 1200, height: 800 });
    await page.screenshot({ path: `test-results/audit/splash-rest-${scale * 100}.png` });
    await page.close();
  });
}
