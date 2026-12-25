import { test, expect, type Page } from '@playwright/test';

const LIBRARY = '/tests/notebook/study-harness.html?library';

async function openLibrary(page: Page, theme: 'industrial' | 'gloss', mode: 'light' | 'dark') {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${LIBRARY}&theme=${theme}&mode=${mode}`);
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
}

/** Effective WCAG contrast of every book-cover text probe against its composited cover. */
function coverContrast(page: Page) {
  return page.locator('.notebook-library').evaluate((root) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d')!;
    const parse = (value: string) => {
      if (!value || value === 'none') return null;
      const rgba = value.match(/rgba?\(([^)]+)\)/);
      if (rgba) {
        const parts = rgba[1].split(/[ ,/]+/).filter(Boolean).map(Number);
        return { r: parts[0], g: parts[1], b: parts[2], a: parts[3] === undefined ? 1 : parts[3] };
      }
      if (!ctx || !CSS.supports('color', value)) return null;
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = '#010203';
      ctx.fillStyle = value;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
      return { r, g, b, a: a / 255 };
    };
    type Rgba = { r: number; g: number; b: number; a: number };
    const over = (top: Rgba, bottom: Rgba): Rgba => ({
      r: top.r * top.a + bottom.r * (1 - top.a),
      g: top.g * top.a + bottom.g * (1 - top.a),
      b: top.b * top.a + bottom.b * (1 - top.a),
      a: 1,
    });
    const luminance = ({ r, g, b }: Rgba) => {
      const channel = (c: number) => {
        const v = c / 255;
        return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
      };
      return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
    };
    const ratio = (a: Rgba, b: Rgba) => {
      const la = luminance(a);
      const lb = luminance(b);
      return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
    };
    const effective = (element: Element) => {
      const nodes: Element[] = [];
      for (let node: Element | null = element; node; node = node.parentElement) nodes.push(node);
      let backgrounds: Rgba[] = [{ r: 255, g: 255, b: 255, a: 1 }];
      while (nodes.length) {
        const node = nodes.pop()!;
        const style = getComputedStyle(node);
        const bg = parse(style.backgroundColor);
        if (bg) backgrounds = backgrounds.map((base) => over(bg, base));
        const stops = (style.backgroundImage.match(/(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\([^)]*\)/g) ?? [])
          .map(parse)
          .filter(Boolean) as Rgba[];
        if (stops.length) backgrounds = backgrounds.flatMap((base) => stops.map((stop) => over(stop, base)));
        backgrounds.sort((a, b) => luminance(a) - luminance(b));
        backgrounds = [backgrounds[0], backgrounds[backgrounds.length - 1]];
      }
      return backgrounds;
    };
    const probes = Array.from(root.querySelectorAll<HTMLElement>(
      '.notebook-book__caption strong, .notebook-book__caption small, .notebook-book .notebook-cover__number',
    ));
    return probes.map((probe) => {
      const fg = parse(getComputedStyle(probe).color);
      if (!fg) return 0;
      return Math.min(...effective(probe).map((bg) => ratio(fg, bg)));
    });
  });
}

async function uploadPngCover(page: Page, title: string) {
  await page.getByLabel(`Options for ${title}`, { exact: true }).click();
  await page.getByRole('button', { name: 'Choose cover image', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Notebook cover' })).toBeVisible();
  const png = await page.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 48; canvas.height = 48;
    const context = canvas.getContext('2d')!;
    context.fillStyle = '#654321'; context.fillRect(0, 0, 48, 48);
    return canvas.toDataURL('image/png').split(',')[1];
  });
  await page.getByLabel('Cover image', { exact: true }).setInputFiles({ name: 'cover.png', mimeType: 'image/png', buffer: Buffer.from(png, 'base64') });
  await expect(page.getByRole('dialog', { name: 'Notebook cover' })).toHaveCount(0);
}

for (const theme of ['industrial', 'gloss'] as const)
  for (const mode of ['light', 'dark'] as const) {
    test(`Books is the default 3D PerspectiveBook view with AA contrast ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(60000);
      await openLibrary(page, theme, mode);

      const books = page.getByRole('button', { name: 'Books', exact: true });
      const cards = page.getByRole('button', { name: 'Cards', exact: true });
      const grid = page.getByRole('button', { name: 'Grid', exact: true });
      await expect(books).toHaveAttribute('aria-pressed', 'true');
      await expect(cards).toHaveAttribute('aria-pressed', 'false');
      await expect(grid).toHaveAttribute('aria-pressed', 'false');
      await expect(page.locator('.notebook-covers--books')).toBeVisible();
      await expect(page.locator('.notebook-cover--book')).toHaveCount(6);
      await expect(page.locator('.notebook-cover--book')).toHaveCount(6);

      // First book: accent cover, textured grain, full 3D anatomy.
      const first = page.locator('.notebook-cover--book').first();
      const book = first.locator('.perspective-book');
      await expect(book).toHaveAttribute('data-slot', 'perspective-book');
      await expect(book).toHaveAttribute('data-cover', 'accent');
      await expect(book).toHaveAttribute('data-textured', 'true');
      await expect(book.locator('.perspective-book__cover')).toBeVisible();
      await expect(book.locator('.perspective-book__pages')).toBeAttached();
      await expect(book.locator('.perspective-book__back')).toBeAttached();
      await expect(book.locator('.perspective-book__spine')).toBeAttached();
      await expect(book.locator('.perspective-book__texture')).toBeAttached();
      await expect(book.locator('.perspective-book__cover-image')).toHaveCount(0);
      await expect(first.locator('.notebook-cover__number')).toHaveText('01');
      await expect(first.locator('.notebook-book__caption strong')).toHaveText('Learning across disciplines');
      await expect(first.locator('.notebook-book__caption small')).toContainText('2 sources');
      await expect(first.locator('.notebook-cover__art')).toHaveAttribute('data-cover', 'accent');

      const anatomy = await book.evaluate((element) => {
        const body = element.querySelector<HTMLElement>('.perspective-book__body')!;
        const cover = element.querySelector<HTMLElement>('.perspective-book__cover')!;
        const pages = element.querySelector<HTMLElement>('.perspective-book__pages')!;
        const back = element.querySelector<HTMLElement>('.perspective-book__back')!;
        const texture = element.querySelector<HTMLElement>('.perspective-book__texture')!;
        const coverStyle = getComputedStyle(cover);
        return {
          perspective: getComputedStyle(element).perspective,
          transformStyle: getComputedStyle(body).transformStyle,
          coverTransform: coverStyle.transform,
          pagesTransform: getComputedStyle(pages).transform,
          backTransform: getComputedStyle(back).transform,
          coverRadius: `${coverStyle.borderTopLeftRadius} ${coverStyle.borderTopRightRadius} ${coverStyle.borderBottomRightRadius}`,
          texture: getComputedStyle(texture).backgroundImage,
        };
      });
      expect(anatomy.perspective).toBe('900px');
      expect(anatomy.transformStyle).toBe('preserve-3d');
      expect(anatomy.coverTransform).toContain('matrix3d');
      expect(anatomy.pagesTransform).toContain('matrix3d');
      expect(anatomy.backTransform).toContain('matrix3d');
      expect(anatomy.texture).toContain('svg');
      if (theme === 'industrial') expect(anatomy.coverRadius).toBe('0px 2px 2px');
      else expect(anatomy.coverRadius).toBe('2px 10px 10px');

      // Cover text contrast (title, counts, edition number) >= 4.5:1 against
      // the composited cover art in every theme x mode pair.
      const ratios = await coverContrast(page);
      expect(ratios.length).toBeGreaterThanOrEqual(18);
      expect(Math.min(...ratios)).toBeGreaterThanOrEqual(4.5);

      // Library token contrast also holds.
      const tokenRatios = await page.locator('.notebook-library').evaluate((el) => {
        const linear = (s: string) => {
          const parts = s.match(/[\d.]+/g)!.slice(0, 3).map(Number).map((c) => {
            const v = c / 255;
            return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
          });
          return parts[0] * 0.2126 + parts[1] * 0.7152 + parts[2] * 0.0722;
        };
        const probe = document.createElement('span');
        el.append(probe);
        const value = (name: string) => { probe.style.color = `var(${name})`; return linear(getComputedStyle(probe).color); };
        const bg = value('--nb-panel');
        const list = ['--nb-text', '--nb-secondary'].map((name) => {
          const fg = value(name);
          return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
        });
        probe.remove();
        return list;
      });
      expect(Math.min(...tokenRatios)).toBeGreaterThanOrEqual(4.5);

      // Hover tilts the 3D body toward the reader (rotateY(-20deg) translateX(2px)).
      await first.hover();
      await expect.poll(() => book.locator('.perspective-book__body').evaluate((el) => getComputedStyle(el).transform), { timeout: 3000 }).toContain('matrix3d');
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await page.screenshot({ path: `output/playwright/perspective-books-${theme}-${mode}.png` });
      await expect(page.getByRole('button', { name: /^Add notebook/ })).toBeVisible();
    });
  }

test('reduced motion disables the PerspectiveBook hover tilt', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await openLibrary(page, 'gloss', 'dark');
  const first = page.locator('.notebook-cover--book').first();
  const body = first.locator('.perspective-book__body');
  const before = await body.evaluate((el) => getComputedStyle(el).transform);
  await first.hover();
  await page.waitForTimeout(500);
  const after = await body.evaluate((el) => getComputedStyle(el).transform);
  expect(after).toBe(before);
  expect(after).not.toContain('matrix3d');
});

test('PerspectiveBook switches from textured color covers to clean image covers', async ({ page }) => {
  test.setTimeout(60000);
  await openLibrary(page, 'gloss', 'dark');
  const first = page.locator('.notebook-cover--book').first();
  const book = first.locator('.perspective-book');
  await expect(book).toHaveAttribute('data-cover', 'accent');
  await expect(book).toHaveAttribute('data-textured', 'true');
  await expect(book.locator('.perspective-book__texture')).toHaveCount(1);

  await uploadPngCover(page, 'Learning across disciplines');
  await expect(book).toHaveAttribute('data-cover', 'image');
  await expect(book).toHaveAttribute('data-textured', 'false');
  await expect(book.locator('.perspective-book__texture')).toHaveCount(0);
  await expect(first.locator('.notebook-cover__art')).toHaveAttribute('data-cover', 'image');
  const image = first.locator('img.perspective-book__cover-image');
  await expect(image).toBeVisible();
  expect(await image.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0)).toBe(true);
  // Photo cover carries a dark legibility scrim on the content plane.
  expect(await book.locator('.perspective-book__content').evaluate((el) => getComputedStyle(el).backgroundImage)).toContain('linear-gradient');
  expect(Math.min(...await coverContrast(page))).toBeGreaterThanOrEqual(4.5);

  // Back to a colour cover: texture returns and the photo element is gone.
  await page.getByLabel('Options for Learning across disciplines', { exact: true }).click();
  await page.getByRole('button', { name: 'Choose cover image', exact: true }).click();
  await page.getByRole('button', { name: 'Grey', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Notebook cover' })).toHaveCount(0);
  await expect(book).toHaveAttribute('data-cover', 'grey');
  await expect(book).toHaveAttribute('data-textured', 'true');
  await expect(book.locator('.perspective-book__texture')).toHaveCount(1);
  await expect(book.locator('.perspective-book__cover-image')).toHaveCount(0);
  await expect(first.locator('.notebook-cover__art')).toHaveAttribute('data-cover', 'grey');
});

test('Books, Cards and Grid switch cleanly and persist per archetype', async ({ page }) => {
  await openLibrary(page, 'industrial', 'dark');
  const storageKey = 'prism.notebook.library.v2:/vault:industrial';
  const books = page.getByRole('button', { name: 'Books', exact: true });
  const cards = page.getByRole('button', { name: 'Cards', exact: true });
  const grid = page.getByRole('button', { name: 'Grid', exact: true });
  await expect(books).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--books')).toBeVisible();

  await cards.click();
  await expect(cards).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--cards')).toBeVisible();
  await expect(page.getByRole('button', { name: /^Add notebook/ })).toBeVisible();
  expect(await page.evaluate((key) => localStorage.getItem(key), storageKey)).toBe('cards');
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
  await expect(cards).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--cards')).toBeVisible();

  await grid.click();
  await expect(grid).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--grid')).toBeVisible();
  expect(await page.evaluate((key) => localStorage.getItem(key), storageKey)).toBe('grid');
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
  await expect(grid).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--grid')).toBeVisible();

  await books.click();
  await expect(books).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--books')).toBeVisible();
  expect(await page.evaluate((key) => localStorage.getItem(key), storageKey)).toBe('books');
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
  await expect(books).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--books')).toBeVisible();
  await expect(page.locator('.notebook-cover--book')).toHaveCount(6);

  // The retired v1 key is ignored; a fresh viewer still defaults to Books.
  await page.evaluate(() => {
    localStorage.removeItem('prism.notebook.library.v2:/vault:industrial');
    localStorage.setItem('prism.notebook.library:/vault:industrial', 'cards');
  });
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Books', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.notebook-covers--books')).toBeVisible();
});
