import { test, expect, type Page } from '@playwright/test';

/**
 * The real entry (index.html and src/main.tsx): the splash is on screen first,
 * plays once, and nothing the app does while it starts can restart it.
 */

/** A desktop bridge that answers with settings for a vault, late, and nothing else. */
async function fakeDesktop(page: Page) {
  await page.addInitScript(() => {
    let ids = 0;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback: () => ++ids,
        unregisterCallback: () => {},
        convertFileSrc: (path: string) => path,
        invoke: async (command: string) => {
          if (command === 'get_runtime_config') {
            await new Promise((resolve) => setTimeout(resolve, 900));
            return { vaultPath: '/vault' };
          }
          if (command.startsWith('plugin:')) return null;
          throw new Error(`Not in this fixture: ${command}`);
        },
      },
    });
  });
}

/** Counts what the start creates and plays. */
async function watchStart(page: Page) {
  await page.addInitScript(() => {
    const seen = { videos: 0, shells: 0, plays: [] as number[], firstFrame: 0, video: null as Element | null };
    Object.assign(window, { bootProbe: seen });
    const original = HTMLVideoElement.prototype.requestVideoFrameCallback;
    HTMLVideoElement.prototype.requestVideoFrameCallback = function (callback) {
      return original.call(this, (now, metadata) => {
        seen.firstFrame ||= performance.now();
        callback(now, metadata);
      });
    };
    document.addEventListener('playing', (event) => seen.plays.push((event.target as HTMLVideoElement).currentTime), true);
    new MutationObserver((records) => {
      for (const node of records.flatMap((record) => [...record.addedNodes])) {
        if (!(node instanceof Element)) continue;
        if (node.matches('video') || node.querySelector('video')) {
          seen.videos++;
          seen.video ??= node.matches('video') ? node : node.querySelector('video');
        }
        if (node.matches('.liquid-gloss-app') || node.querySelector('.liquid-gloss-app')) seen.shells++;
      }
    }).observe(document, { subtree: true, childList: true });
  });
}

const probe = (page: Page) =>
  page.evaluate(() => {
    const seen = (window as any).bootProbe;
    return { ...seen, video: undefined, sameVideo: seen.video === document.querySelector('video') };
  });

test('the recording plays once on one element while the settings arrive late, and the app mounts once', async ({ page }) => {
  await fakeDesktop(page);
  await watchStart(page);
  await page.goto('/');
  await expect.poll(() => probe(page).then((seen) => seen.shells), { timeout: 20000 }).toBe(1);
  await expect(page.locator('.splash-screen-container')).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 10000 });
  const seen = await probe(page);
  expect(seen.sameVideo).toBe(true);
  expect(seen.videos).toBe(1);
  // A busy machine can stall playback and resume it, which fires `playing`
  // again further on; only one start, and never a step back.
  expect(seen.plays.filter((at: number) => at < 0.05)).toHaveLength(1);
  expect(seen.plays).toEqual([...seen.plays].sort((a: number, b: number) => a - b));
  await expect(page.locator('.splash-screen-container')).toHaveCount(0, { timeout: 30000 });
  expect((await probe(page)).shells).toBe(1);
});

test('the app is imported only after the first presented frame', async ({ page }) => {
  await fakeDesktop(page);
  await watchStart(page);
  await page.goto('/');
  await expect(page.locator('.liquid-gloss-app')).toHaveCount(1, { timeout: 20000 });
  const times = await page.evaluate(() => ({
    frame: (window as any).bootProbe.firstFrame as number,
    app: performance.getEntriesByType('resource').find((entry) => entry.name.includes('/src/appRoot.tsx'))!.startTime,
  }));
  expect(times.frame).toBeGreaterThan(0);
  expect(times.app).toBeGreaterThanOrEqual(times.frame);
});

test('no frame of the start shows a white box', async ({ page }) => {
  await fakeDesktop(page);
  const session = await page.context().newCDPSession(page);
  const frames: string[] = [];
  // The empty tab before navigation is white; start from a black one instead.
  await page.goto('data:text/html,<body style="background:black">');
  session.on('Page.screencastFrame', (frame) => {
    frames.push(frame.data);
    void session.send('Page.screencastFrameAck', { sessionId: frame.sessionId }).catch(() => {});
  });
  await session.send('Page.startScreencast', { format: 'png', everyNthFrame: 1 });
  await page.goto('/');
  await expect(page.locator('.splash-screen-container')).toHaveAttribute('data-splash-intro-done', 'true', { timeout: 10000 });
  await session.send('Page.stopScreencast');
  expect(frames.length).toBeGreaterThan(5);
  const white = await page.evaluate(async (shots) => {
    let worst = 0;
    for (const shot of shots) {
      const image = new Image();
      image.src = `data:image/png;base64,${shot}`;
      await image.decode();
      const canvas = document.createElement('canvas');
      canvas.width = image.width;
      canvas.height = image.height;
      const context = canvas.getContext('2d')!;
      context.drawImage(image, 0, 0);
      // The middle third holds the logo; the corner is bare page.
      for (const [x, y, w, h] of [[image.width / 3, image.height / 3, image.width / 3, image.height / 3], [0, 0, 60, 60]]) {
        const data = context.getImageData(x, y, w, h).data;
        let count = 0;
        for (let i = 0; i < data.length; i += 4) if (data[i] > 230 && data[i + 1] > 230 && data[i + 2] > 230) count++;
        worst = Math.max(worst, count / (data.length / 4));
      }
    }
    return worst;
  }, frames);
  expect(white).toBeLessThan(0.25);
});

test('an app that cannot be loaded gives an error with Retry, not an endless splash', async ({ page }) => {
  await fakeDesktop(page);
  await page.route('**/src/appRoot.tsx*', (route) => route.abort());
  await page.goto('/');
  await expect(page.getByRole('alert')).toContainText('Prism could not start');
  await expect(page.locator('.splash-screen-container')).toHaveCount(0);
  await page.unroute('**/src/appRoot.tsx*');
  await page.getByRole('button', { name: 'Retry' }).click();
  await expect(page.locator('.liquid-gloss-app')).toHaveCount(1, { timeout: 20000 });
});
