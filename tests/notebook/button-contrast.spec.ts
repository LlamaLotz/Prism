import { test, expect, type Locator, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

test.setTimeout(120000);

interface ContrastSample {
  color: string;
  background: string;
  ratio: number;
}

/** Composites the element's text color over its real ancestor background. */
async function measureContrast(page: Page, target: Locator): Promise<ContrastSample> {
  return target.evaluate((element) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d')!;
    const parse = (value: string) => {
      if (!value || value === 'none' || value === 'transparent') return null;
      if (!CSS.supports('color', value)) return null;
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = '#010203';
      ctx.fillStyle = value;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
      return { r, g, b, a: a / 255 };
    };
    const over = (
      top: { r: number; g: number; b: number; a: number },
      bottom: { r: number; g: number; b: number; a: number },
    ) => ({
      r: top.r * top.a + bottom.r * (1 - top.a),
      g: top.g * top.a + bottom.g * (1 - top.a),
      b: top.b * top.a + bottom.b * (1 - top.a),
      a: 1,
    });
    const lum = ({ r, g, b }: { r: number; g: number; b: number }) => {
      const channel = (value: number) => {
        const v = value / 255;
        return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
      };
      return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
    };
    const ratio = (
      a: { r: number; g: number; b: number },
      b: { r: number; g: number; b: number },
    ) => {
      const la = lum(a);
      const lb = lum(b);
      return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
    };
    const ancestors: Element[] = [];
    for (let node: Element | null = element; node; node = node.parentElement) {
      ancestors.unshift(node);
    }
    let backgrounds = [{ r: 255, g: 255, b: 255, a: 1 }];
    for (const node of ancestors) {
      const style = getComputedStyle(node);
      const bg = parse(style.backgroundColor);
      if (bg && bg.a > 0) backgrounds = backgrounds.map((base) => over(bg, base));
      const stops = (style.backgroundImage.match(/rgba?\([^)]*\)|color\([^)]*\)|oklab\([^)]*\)|oklch\([^)]*\)/g) || [])
        .map(parse)
        .filter((entry): entry is { r: number; g: number; b: number; a: number } => !!entry);
      if (stops.length) {
        backgrounds = backgrounds.flatMap((base) => stops.map((stop) => over(stop, base)));
      }
      backgrounds.sort((a, b) => lum(a) - lum(b));
      backgrounds = [backgrounds[0], backgrounds[backgrounds.length - 1]];
    }
    const style = getComputedStyle(element);
    const fg = parse(style.color);
    if (!fg) throw new Error(`Unparseable text color: ${style.color}`);
    const effective = Math.min(
      ...backgrounds.map((bg) => ratio(fg.a < 1 ? over(fg, bg) : fg, bg)),
    );
    return {
      color: style.color,
      background: style.backgroundColor,
      ratio: Math.round(effective * 100) / 100,
    };
  });
}

async function bootEditor(page: Page, theme: string, mode: string) {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(
    `/tests/notebook/app-harness.html?view=editor&theme=${theme}&mode=${mode}&structure-model=ready`,
  );
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] =
      '# Research\n\nIntro.\n\n## Alpha\n\nFirst topic paragraph with enough words.\n\n## Beta\n\nSecond topic paragraph with supporting detail.\n';
  });
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  const editor = page.locator('[data-region="editor"]');
  await expect(editor.locator('.cm-content')).toContainText('Research');
  return { editor, errors };
}

async function openToolsAction(editor: Locator, group: string, action: string) {
  const tools = editor.getByRole('button', { name: 'Tools', exact: true });
  if (!(await tools.isVisible().catch(() => false))) {
    await editor.locator('.editor-overflow > summary').click();
  }
  await tools.click();
  await editor.getByRole('menu', { name: 'Tools' }).getByRole('button', { name: group, exact: true }).click();
  await editor.getByRole('menu', { name: group }).getByRole('button', { name: action, exact: true }).click();
}

for (const theme of ['industrial', 'gloss']) {
  for (const mode of ['dark', 'light']) {
    test(`Split note primary button keeps >= 4.5:1 contrast in ${theme} ${mode}`, async ({ page }) => {
      const { editor, errors } = await bootEditor(page, theme, mode);
      await openToolsAction(editor, 'Split', 'Split note');
      const dialog = page.getByRole('dialog', { name: 'Split note' });
      await expect(dialog).toBeVisible();
      await dialog.getByRole('radio', { name: 'Topics' }).check();
      await dialog.getByRole('button', { name: 'Preview split' }).click();
      const split = dialog.getByRole('button', { name: 'Split note', exact: true });
      await expect(split).toBeEnabled({ timeout: 15000 });
      await expect(split).toHaveClass(/structure-button--primary/);
      // Wait for the disabled -> enabled color transition to settle before sampling.
      await split.evaluate((el) =>
        Promise.all(
          el.getAnimations()
            .filter((animation) => animation.effect?.getComputedTiming().iterations !== Infinity)
            .map((animation) => animation.finished.catch(() => {})),
        ),
      );
      const sample = await measureContrast(page, split);
      expect(sample.ratio, JSON.stringify(sample)).toBeGreaterThanOrEqual(4.5);
      expect(errors).toEqual([]);
    });

    test(`destructive button keeps white ink >= 4.5:1 on error fill in ${theme} ${mode}`, async ({ page }) => {
      await page.goto(`/tests/glisse/harness.html?theme=${theme}&mode=${mode}`);
      const destructive = page.locator('#destructive-button');
      await expect(destructive).toBeVisible({ timeout: 30000 });
      const sample = await measureContrast(page, destructive);
      expect(sample.color).toBe('rgb(255, 255, 255)');
      expect(sample.ratio, JSON.stringify(sample)).toBeGreaterThanOrEqual(4.5);
    });
  }
}
