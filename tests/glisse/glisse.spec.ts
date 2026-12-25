import { test, expect, type Page } from '@playwright/test';

const harness = (theme: string, mode: 'dark' | 'light') =>
  `/tests/glisse/harness.html?theme=${theme}&mode=${mode}`;

const openHarness = async (page: Page, theme: string, mode: 'dark' | 'light') => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(harness(theme, mode));
  await expect(page.locator('.harness-stage')).toBeVisible({ timeout: 30000 });
  await page.evaluate(() => document.fonts?.ready);
  return errors;
};

test.describe('glisse theme adapter', () => {
  for (const mode of ['dark', 'light'] as const) {
    test(`gloss ${mode} renders Glisse controls and maps Prism tokens`, async ({ page }) => {
      const errors = await openHarness(page, 'gloss', mode);
      const state = await page.evaluate(() => {
        const root = document.querySelector('[data-glisse-theme]') as HTMLElement;
        const style = getComputedStyle(root);
        const workspace = document.querySelector('.liquid-gloss-app') as HTMLElement;
        return {
          theme: root.getAttribute('data-theme'),
          backdrop: workspace.hasAttribute('data-glisse-backdrop'),
          providerBackdrop: root.hasAttribute('data-glisse-backdrop'),
          fill: style.getPropertyValue('--lg-fill').trim(),
          on: style.getPropertyValue('--lg-on').trim(),
          foreground: style.getPropertyValue('--lg-foreground').trim(),
          glass: style.getPropertyValue('--lg-glass').trim(),
          surface: style.getPropertyValue('--lg-surface').trim(),
          edge: style.getPropertyValue('--lg-edge').trim(),
          selection: style.getPropertyValue('--lg-selection').trim(),
          fieldGlass: style.getPropertyValue('--lg-field-glass').trim(),
          destructive: style.getPropertyValue('--lg-destructive').trim(),
          ring: style.getPropertyValue('--lg-ring').trim(),
          cornerShape: style.getPropertyValue('--lg-corner-shape').trim(),
          pressStretch: style.getPropertyValue('--lg-press-stretch').trim(),
          filterDefs: document.querySelectorAll('svg.glisse-squircle-defs').length,
          filterOnce: document.querySelectorAll('#glisse-squircle').length,
        };
      });

      expect(state.theme).toBe(mode);
      expect(state.backdrop).toBe(true);
      expect(state.providerBackdrop).toBe(true);
      for (const [name, value] of Object.entries(state)) {
        if (name.startsWith('field') || name === 'fill' || name === 'on' || name === 'foreground' || name === 'glass' || name === 'surface' || name === 'edge' || name === 'selection' || name === 'destructive' || name === 'ring') {
          expect(value, `${name} should resolve`).not.toBe('');
        }
      }
      expect(state.cornerShape).toBe('squircle');
      expect(state.pressStretch).toBe('none');
      expect(state.filterDefs).toBe(1);
      expect(state.filterOnce).toBe(1);

      await expect(page.locator('[data-glisse-control]').first()).toBeVisible();
      await expect(page.locator('.lg-button').first()).toBeVisible();
      await expect(page.locator('.prism-button')).toHaveCount(0);
      expect(errors).toEqual([]);

      await page.screenshot({ path: test.info().outputPath(`gloss-${mode}.png`), fullPage: true });
      await page.locator('.harness-controls').screenshot({ path: test.info().outputPath(`gloss-${mode}-controls.png`) });
    });
  }

  test('filled and destructive Glisse buttons use brand contrast and stay isolated', async ({ page }) => {
    for (const mode of ['dark', 'light'] as const) {
      await openHarness(page, 'gloss', mode);
      const result = await page.evaluate(() => {
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = 1;
      const ctx = canvas.getContext('2d')!;
      const parse = (value: string) => {
        ctx.fillStyle = '#010203';
        ctx.fillStyle = value;
        ctx.fillRect(0, 0, 1, 1);
        const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
        return [r, g, b, a / 255] as [number, number, number, number];
      };
      const luminance = ([r, g, b]: number[]) => {
        const channel = (c: number) => {
          const v = c / 255;
          return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
        };
        return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
      };
      const contrast = (a: number[], b: number[]) => {
        const la = luminance(a);
        const lb = luminance(b);
        return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
      };
      const brand = parse(getComputedStyle(document.documentElement).getPropertyValue('--color-brand-contrast').trim());
      const read = (id: string) => {
        const button = document.getElementById(id) as HTMLElement;
        const style = getComputedStyle(button);
        const ink = parse(style.color);
        const background = parse(style.backgroundColor);
        return {
          ink,
          background,
          brand,
          matchesBrand:
            Math.round(ink[0]) === Math.round(brand[0]) &&
            Math.round(ink[1]) === Math.round(brand[1]) &&
            Math.round(ink[2]) === Math.round(brand[2]),
          ratio: contrast(ink, background),
          borderWidth: style.borderTopWidth,
          borderStyle: style.borderTopStyle,
          radius: parseFloat(style.borderTopLeftRadius),
          transitionProperty: style.transitionProperty,
        };
      };
      return { filled: read('filled-button'), destructive: read('destructive-button') };
    });

    // Filled buttons follow the accent's computed contrast ink.
    expect(result.filled.matchesBrand).toBe(true);
    expect(result.filled.ratio).toBeGreaterThanOrEqual(4.5);
    // Destructive buttons always use white ink on the error fill, never the
    // accent's black/white contrast token (which turned black on red).
    expect(result.destructive.ink.slice(0, 3).map(Math.round)).toEqual([255, 255, 255]);
    expect(result.destructive.matchesBrand).toBe(false);
    expect(result.destructive.ratio).toBeGreaterThanOrEqual(4.5);
    for (const button of [result.filled, result.destructive]) {
      // Prism's global button skin must not leak into the Glisse subtree.
      expect(button.borderWidth).toBe('0px');
      expect(button.borderStyle).toBe('none');
      expect(button.transitionProperty).toBe('background-color');
      expect(button.radius).toBeGreaterThan(10);
      expect(button.radius).toBeLessThan(100);
    }
    }
  });

  test('industrial and glass keep the existing Prism controls', async ({ page }) => {
    for (const theme of ['industrial', 'glass']) {
      const errors = await openHarness(page, theme, 'dark');
      await expect(page.locator('.lg-button')).toHaveCount(0);
      await expect(page.locator('[data-glisse-control]')).toHaveCount(0);
      await expect(page.locator('.prism-button')).toHaveCount(3);
      await expect(page.locator('.prism-switch')).toHaveCount(1);
      await expect(page.locator('.prism-input')).toHaveCount(1);
      await expect(page.locator('.liquid-gloss-app[data-glisse-backdrop]')).toHaveCount(0);
      // The provider does not activate Glisse outside gloss.
      await expect(page.locator('[data-glisse-theme]')).toHaveAttribute('data-theme', 'dark');
      await expect(page.locator('.glisse-squircle-defs')).toHaveCount(1);
      expect(errors).toEqual([]);
    }
  });

  test('squircle is native where supported and the fallback is background-only and bounded', async ({ page }) => {
    await openHarness(page, 'gloss', 'dark');
    const result = await page.evaluate(() => {
      const filter = document.getElementById('glisse-squircle');
      const surface = document.querySelector('.harness-surface') as HTMLElement;
      const background = surface.querySelector('.glisse-squircle-bg') as HTMLElement;
      const neighbor = document.querySelector('[data-testid="neighbor"]') as HTMLElement;
      const surfaceStyle = getComputedStyle(surface);
      const backgroundStyle = getComputedStyle(background);
      const neighborStyle = getComputedStyle(neighbor);
      return {
        svgCount: document.querySelectorAll('svg.glisse-squircle-defs').length,
        filterCount: document.querySelectorAll('#glisse-squircle').length,
        filterX: filter?.getAttribute('x'),
        filterY: filter?.getAttribute('y'),
        filterWidth: filter?.getAttribute('width'),
        filterHeight: filter?.getAttribute('height'),
        native: CSS.supports('corner-shape', 'squircle'),
        surfaceCornerShape: surfaceStyle.getPropertyValue('corner-shape').trim(),
        surfaceFilter: surfaceStyle.getPropertyValue('filter').trim(),
        backgroundDisplay: backgroundStyle.display,
        backgroundFilter: backgroundStyle.getPropertyValue('filter').trim(),
        backgroundPosition: backgroundStyle.position,
        neighborFilter: neighborStyle.getPropertyValue('filter').trim(),
        neighborCornerShape: neighborStyle.getPropertyValue('corner-shape').trim(),
      };
    });

    expect(result.svgCount).toBe(1);
    expect(result.filterCount).toBe(1);
    expect(result.filterX).toBe('0');
    expect(result.filterY).toBe('0');
    expect(result.filterWidth).toBe('100%');
    expect(result.filterHeight).toBe('100%');
    expect(result.surfaceFilter).toBe('none');
    expect(result.neighborFilter).toBe('none');

    if (result.native) {
      // Chromium canonicalises `squircle` to `superellipse(2)`.
      expect(['squircle', 'superellipse(2)']).toContain(result.surfaceCornerShape);
      expect(result.backgroundDisplay).toBe('none');
    } else {
      expect(result.backgroundDisplay).toBe('block');
      expect(result.backgroundPosition).toBe('absolute');
      expect(result.backgroundFilter).toContain('url(');
      expect(result.backgroundFilter).toContain('glisse-squircle');
    }

    // The fallback layer lives inside the large surface and is clipped to it.
    await page.screenshot({ path: test.info().outputPath('gloss-dark-squircle.png'), fullPage: true });
  });
});
