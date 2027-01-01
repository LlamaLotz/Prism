import { test, expect, type Page } from '@playwright/test';

const SCENES = ['prism', 'solar-system', 'stars', 'clouds'] as const;
const THEMES = {
  'industrial light': 'theme=industrial&mode=light',
  'industrial dark': 'theme=industrial&mode=dark',
  'gloss light': 'theme=gloss&mode=light',
  'gloss dark': 'theme=gloss&mode=dark',
  'pure black': 'theme=gloss&mode=dark&pure-black',
};

const open = async (page: Page, query: string) => {
  await page.goto(`/tests/notebook/app-harness.html?view=editor&${query}`);
  await page.locator('.splash-screen-container').waitFor({ state: 'detached' });
  await page.getByText('No note selected').waitFor();
};
const painted = (page: Page) => page.locator('.app-backdrop canvas[data-painted]').waitFor({ state: 'attached' });

const stats = (page: Page) =>
  page.evaluate(() => {
    const s = (window as any).__prismAmbient;
    return s ? { frames: s.frames as number, scheduled: s.scheduled as boolean, drifting: s.drifting as boolean } : null;
  });

/** No frame was drawn or requested over half a second. */
const expectStill = async (page: Page) => {
  await expect.poll(async () => (await stats(page))!.scheduled).toBe(false);
  const before = (await stats(page))!.frames;
  await page.waitForTimeout(500);
  expect((await stats(page))!.frames).toBe(before);
};

const expectMoving = async (page: Page) => {
  const before = (await stats(page))!.frames;
  await expect.poll(async () => (await stats(page))!.frames).toBeGreaterThan(before + 5);
};

for (const scene of SCENES) {
  test(`${scene} draws its light once and moves its particles`, async ({ page }) => {
    await open(page, `bg=${scene}`);
    await painted(page);
    const backdrop = page.locator('.liquid-gloss-app > .app-backdrop');
    await expect(backdrop).toHaveAttribute('data-scene', scene);
    await expect(backdrop).toHaveAttribute('aria-hidden', 'true');
    await expect(backdrop).toHaveCSS('pointer-events', 'none');
    await expect(backdrop.locator('canvas')).toHaveCount(2);
    await expectMoving(page);
  });
}

test('none draws no canvas and never loads the backdrop code', async ({ page }) => {
  const requests: string[] = [];
  page.on('request', request => requests.push(request.url()));
  await open(page, 'bg=none');
  await page.waitForTimeout(500);
  await expect(page.locator('.app-backdrop')).toHaveCount(0);
  expect(requests.filter(url => /AppBackdrop|backdrop\.css/.test(url))).toEqual([]);
  expect(await stats(page)).toBeNull();
});

test('no frames at rest, on blur, when hidden or with reduced motion; a pointer move resumes', async ({ page }) => {
  await page.clock.install();
  await open(page, 'bg=stars');
  await painted(page);
  await page.mouse.move(600, 400);
  await expectMoving(page);

  await page.clock.fastForward(21_000);
  await expectStill(page);
  await page.mouse.move(610, 410);
  await expectMoving(page);

  await page.evaluate(() => window.dispatchEvent(new Event('blur')));
  await expectStill(page);
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expectMoving(page);

  const setHidden = (hidden: boolean) => page.evaluate(value => {
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
  await setHidden(true);
  await expectStill(page);
  await setHidden(false);
  await expectMoving(page);

  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expectStill(page);
  await page.mouse.move(620, 420);
  await expectStill(page);
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await expectMoving(page);
});

test('only screens with nothing on them are see-through', async ({ page }) => {
  await open(page, 'bg=prism');
  const pane = page.locator('.workspace-pane').first();
  await expect(pane).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await page.getByText('Field notes', { exact: true }).first().click();
  await expect(page.getByText('No note selected')).toHaveCount(0);
  await expect(pane).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
});

/**
 * The backdrop is a canvas, which style-based contrast audits cannot see. Read
 * the colour of every text over it, hide the text, and compare each with the
 * worst pixel that is then behind it.
 */
async function lowestContrast(page: Page) {
  const texts = await page.evaluate(() => {
    const roots = document.querySelectorAll('.backdrop-open, .liquid-gloss-header, .vault-shell');
    const found: Array<{ text: string; color: string; x: number; y: number; w: number; h: number }> = [];
    for (const root of roots) {
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const parent = node.parentElement!;
        const style = getComputedStyle(parent);
        if (!node.textContent!.trim() || !parent.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
        // Glisse keeps an unpainted copy of some labels.
        if (/, 0\)$|\/ 0\)$/.test(style.color) || style.color === 'transparent') continue;
        if (parent.closest('[hidden], [inert], .sr-only, button:disabled, option')) continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const r of range.getClientRects()) {
          if (r.width < 2 || r.height < 2 || r.right > innerWidth || r.bottom > innerHeight) continue;
          found.push({ text: node.textContent!.trim(), color: style.color, x: r.x, y: r.y, w: r.width, h: r.height });
        }
      }
    }
    return found;
  });
  await page.addStyleTag({
    content: `*, *::before, *::after { color: transparent !important; -webkit-text-fill-color: transparent !important; transition: none !important; caret-color: transparent !important; text-shadow: none !important; }
      .app-shell-reveal svg, .app-shell-reveal img { visibility: hidden !important; }
      ::placeholder { color: transparent !important; }
      /* Specks a few pixels wide pass behind text; they are not its background. */
      .app-backdrop-particles { visibility: hidden !important; }`,
  });
  const shot = (await page.screenshot()).toString('base64');
  return page.evaluate(async ({ shot, texts }) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${shot}`)).blob());
    const canvas = new OffscreenCanvas(image.width, image.height);
    const ctx = canvas.getContext('2d', { willReadFrequently: true })!;
    ctx.drawImage(image, 0, 0);
    const probe = new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true })!;
    const rgba = (color: string, behind: ArrayLike<number>) => {
      probe.fillStyle = `rgb(${behind[0]},${behind[1]},${behind[2]})`;
      probe.fillRect(0, 0, 1, 1);
      probe.fillStyle = color;
      probe.fillRect(0, 0, 1, 1);
      return probe.getImageData(0, 0, 1, 1).data;
    };
    const luminance = (p: ArrayLike<number>) => {
      const c = (v: number) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4);
      return 0.2126 * c(p[0]) + 0.7152 * c(p[1]) + 0.0722 * c(p[2]);
    };
    let worst = { ratio: 99, text: '' };
    for (const t of texts) {
      const data = ctx.getImageData(Math.floor(t.x), Math.floor(t.y), Math.ceil(t.w), Math.ceil(t.h)).data;
      for (let i = 0; i < data.length; i += 4) {
        const behind = data.subarray(i, i + 3);
        const a = luminance(rgba(t.color, behind)), b = luminance(behind);
        const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
        if (ratio < worst.ratio) worst = { ratio, text: `${t.text} ${t.color} [${behind}] ${Math.round(t.x)},${Math.round(t.y)}` };
      }
    }
    return { ...worst, count: texts.length };
  }, { shot, texts });
}

for (const scene of SCENES) {
  for (const [theme, query] of Object.entries(THEMES)) {
    test(`text keeps 4.5:1 over ${scene} in ${theme}`, async ({ page }) => {
      await open(page, `bg=${scene}&${query}`);
      await painted(page);
      const worst = await lowestContrast(page);
      expect(worst.count).toBeGreaterThan(5);
      expect(worst.ratio, worst.text).toBeGreaterThanOrEqual(4.5);
    });
  }
}

for (const theme of ['gloss', 'industrial']) test(`settings offer both backdrops in ${theme}, also when narrow`, async ({ page }) => {
  const choices = (group: string) => {
    const box = overlay.getByRole(theme === 'gloss' ? 'radiogroup' : 'group', { name: group });
    return box.getByRole(theme === 'gloss' ? 'radio' : 'button');
  };
  await open(page, `theme=${theme}`);
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  const section = (name: string) =>
    overlay.locator('.settings-page-nav').getByRole('button', { name, exact: true }).click();

  await section('Appearance');
  const app = choices('App backdrop');
  await expect(app).toHaveText(['None', 'Prism light', 'Solar', 'Stars', 'Clouds']);
  await app.filter({ hasText: 'Prism light' }).click();

  await section('Graph');
  const graph = choices('Graph backdrop');
  await expect(graph).toHaveText(['None', 'Match app', 'Prism light', 'Solar', 'Stars', 'Clouds']);
  await expect(graph.filter({ hasText: 'Prism light' }))
    .toHaveAttribute(theme === 'gloss' ? 'aria-checked' : 'aria-pressed', 'true');
  await graph.filter({ hasText: 'Match app' }).click();

  await overlay.getByRole('button', { name: 'Save', exact: true }).click();
  await expect.poll(() => page.evaluate(() => {
    const call = (window as any).fixtureCalls.filter((c: any) => c.command === 'save_runtime_config').at(-1);
    const a = call?.args.config.appearance;
    return a ? `${a.backgroundEnvironment} ${a.graphBackdrop}` : '';
  })).toBe('prism match');

  for (const width of [640, 420]) {
    await page.setViewportSize({ width, height: 800 });
    for (const tab of await graph.all()) {
      const box = (await tab.boundingBox())!;
      expect(box.x, `${width}px`).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width, `${width}px`).toBeLessThanOrEqual(width);
      expect(await tab.evaluate(el => el.scrollWidth <= el.clientWidth + 1), `${width}px label fits`).toBe(true);
    }
  }
});

test('Industrial draws no particles while nothing of them shows', async ({ page }) => {
  await open(page, 'bg=stars&theme=industrial');
  await painted(page);
  await page.mouse.move(600, 400);
  await expectMoving(page);
  await page.getByText('Field notes', { exact: true }).first().click();
  await expect(page.getByText('No note selected')).toHaveCount(0);
  await page.mouse.move(610, 410);
  await expectStill(page);
});

for (const theme of ['industrial', 'gloss']) {
  test(`${theme}: nothing is drawn behind Settings, and drawing resumes after it`, async ({ page }) => {
    await open(page, `bg=stars&theme=${theme}`);
    await painted(page);
    await page.mouse.move(600, 400);
    await expectMoving(page);
    await page.getByRole('button', { name: 'Open Settings' }).click();
    const overlay = page.locator('.settings-page-overlay');
    await expect(overlay).toBeVisible();
    await expect(overlay).toHaveCSS('background-color', /^rgb\(/);
    await page.mouse.move(610, 410);
    await expectStill(page);
    await page.keyboard.press('Escape');
    await expect(overlay).toHaveCount(0);
    await page.mouse.move(600, 400);
    await expectMoving(page);
  });
}

test('the app goes on without a backdrop whose code cannot be loaded', async ({ page }) => {
  await page.route(/AppBackdrop/, (route) => route.abort());
  await open(page, 'bg=stars');
  await expect(page.locator('.app-backdrop')).toHaveCount(0);
  await page.getByText('Field notes', { exact: true }).first().click();
  await expect(page.locator('.editor-toolbar')).toBeVisible();
});
