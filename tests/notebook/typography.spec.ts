import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

/**
 * Theme typography contract:
 * - Industrial owns Michroma (display), Cal Sans (headings), Geo (accents).
 * - Liquid Gloss owns Momo Trust Display (display), Faustina (headings).
 * - Inter stays the body/control face; note writing/reading follows
 *   --font-editor (falling back to --font-sans), code stays on --font-mono.
 * - Note content never inherits theme display or heading faces.
 */

const library = async (page: Page, theme: string, mode: string) => {
  await page.goto(
    `/tests/notebook/study-harness.html?theme=${theme}&mode=${mode}&library`,
  );
  await expect(page.locator('.notebook-library h1')).toBeVisible();
};

const style = (page: Page, selector: string) =>
  page.locator(selector).first().evaluate((el) => {
    const cs = getComputedStyle(el);
    return {
      font: cs.fontFamily,
      weight: cs.fontWeight,
      shadow: cs.textShadow,
      size: cs.fontSize,
    };
  });

test.describe('theme typography', () => {
  for (const mode of ['dark', 'light']) {
    test(`Industrial ${mode} uses Michroma, Cal Sans and Geo`, async ({ page }) => {
      await library(page, 'industrial', mode);

      const title = await style(page, '.notebook-library h1');
      expect(title.font).toContain('Michroma');
      expect(title.weight).toBe('400');
      expect(title.shadow).toBe('none');

      const eyebrow = await style(page, '.study-eyebrow');
      expect(eyebrow.font).toContain('Geo');

      const coverTitle = await style(page, '.notebook-cover__caption strong');
      expect(coverTitle.font).toContain('Cal Sans');

      const captionTitle = await style(page, '.notebook-library__caption h2');
      expect(captionTitle.font).toContain('Cal Sans');

      const body = await style(page, '.study-muted');
      expect(body.font).toContain('Inter');

      const coverMeta = await style(page, '.notebook-cover__caption small');
      expect(coverMeta.font).toContain('Inter');

      const tokens = await page.evaluate(() => {
        const cs = getComputedStyle(document.documentElement);
        return {
          display: cs.getPropertyValue('--font-display').trim(),
          heading: cs.getPropertyValue('--font-heading').trim(),
          accent: cs.getPropertyValue('--font-accent').trim(),
          mono: cs.getPropertyValue('--font-mono').trim(),
        };
      });
      expect(tokens.display).toContain('Michroma');
      expect(tokens.heading).toContain('Cal Sans');
      expect(tokens.accent).toContain('Geo');
      expect(tokens.mono).toContain('JetBrains Mono');
    });

    test(`Liquid Gloss ${mode} uses Momo Trust Display and Faustina`, async ({ page }) => {
      await library(page, 'gloss', mode);

      const title = await style(page, '.notebook-library h1');
      expect(title.font).toContain('Momo Trust Display');
      expect(title.weight).toBe('400');
      expect(title.shadow).toBe('none');

      const coverTitle = await style(page, '.notebook-cover__caption strong');
      expect(coverTitle.font).toContain('Faustina');

      const captionTitle = await style(page, '.notebook-library__caption h2');
      expect(captionTitle.font).toContain('Faustina');

      const coverNumber = await style(page, '.notebook-cover__number');
      expect(coverNumber.font).toContain('Faustina');

      const eyebrow = await style(page, '.study-eyebrow');
      expect(eyebrow.font).toContain('Inter');
      const body = await style(page, '.study-muted');
      expect(body.font).toContain('Inter');

      const mono = await page.evaluate(() =>
        getComputedStyle(document.documentElement)
          .getPropertyValue('--font-mono')
          .trim(),
      );
      expect(mono).toContain('JetBrains Mono');
    });
  }

  test('Settings headings follow the active archetype', async ({ page }) => {
    await page.goto('/tests/settings/harness.html?theme=industrial&mode=dark');
    await expect(page.locator('#settings-title')).toBeVisible();
    expect((await style(page, '#settings-title')).font).toContain('Cal Sans');
    expect((await style(page, 'h3.ui-heading')).font).toContain('Cal Sans');

    await page.goto('/tests/settings/harness.html?theme=gloss&mode=dark');
    await expect(page.locator('#settings-title')).toBeVisible();
    expect((await style(page, '#settings-title')).font).toContain('Faustina');
    expect((await style(page, 'h3.ui-heading')).font).toContain('Faustina');
  });

  for (const theme of ['industrial', 'gloss']) {
    test(`${theme} note writing and reading follow the editor/UI face without theme display faces`, async ({ page }) => {
      test.setTimeout(90000);
      await page.goto(
        `/tests/notebook/app-harness.html?theme=${theme}&mode=dark&view=editor`,
      );
      await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
      await waitForAppRevealed(page);
      await page.locator('[data-note-path="/vault/Loose.md"]').click();
      const editor = page.locator('[data-region="editor"]');
      await expect(editor.locator('.cm-content')).toContainText('Loose');

      const scroller = await style(page, '.cm-scroller');
      expect(scroller.font).toContain('Inter');
      for (const themeFace of ['Michroma', 'Momo Trust Display', 'Cal Sans', 'Faustina']) {
        expect(scroller.font).not.toContain(themeFace);
      }

      // Industrial renders native mode buttons; Gloss routes them through
      // the segmented radio control.
      const readControl = theme === 'gloss'
        ? editor.getByRole('radio', { name: 'Read', exact: true })
        : editor.getByRole('button', { name: 'Read', exact: true });
      await readControl.click();
      await expect(editor.locator('.rich-markdown')).toContainText('Loose');
      const heading = await style(page, '.rich-markdown h1');
      expect(heading.font).toContain('Inter');
      for (const themeFace of ['Michroma', 'Momo Trust Display', 'Cal Sans', 'Faustina']) {
        expect(heading.font).not.toContain(themeFace);
      }
    });
  }
});
