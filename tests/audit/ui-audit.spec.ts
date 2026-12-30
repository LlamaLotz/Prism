import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from '../notebook/helpers/appRevealed';

/**
 * Visual/geometry audit harness. Screenshots land in test-results/audit and
 * are evidence, not committed goldens. The assertions catch overflow, clipped
 * dialogs, missing actions and unnamed interactive controls.
 */

const THEMES = ['industrial', 'gloss'] as const;
const MODES = ['light', 'dark', 'dark-pure-black'] as const;
type AuditMode = (typeof MODES)[number];

const isPureBlack = (mode: string) => mode.includes('pure-black');
const modeParams = (mode: string) => (isPureBlack(mode) ? 'mode=dark&darkVariant=pure-black' : `mode=${mode}`);
const modeClasses = (mode: string) => (isPureBlack(mode) ? 'mode-dark dark-pure-black' : `mode-${mode}`);

const SECTIONS = [
  { id: 'general', label: 'Vault & Ingestion' },
  { id: 'ai', label: 'AI assistant' },
  { id: 'appearance', label: 'Appearance' },
  { id: 'graph', label: 'Graph' },
  { id: 'editor', label: 'Editor' },
  { id: 'linking', label: 'Linking & Search' },
  { id: 'system', label: 'System' },
];

async function auditSettings(page: Page, theme: string, mode: AuditMode) {
  await page.goto(`/tests/settings/harness.html?theme=${theme}&${modeParams(mode)}`);
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible();

  const check = async (label: string) => {
    const result = await overlay.evaluate((el, sectionLabel) => {
      const root = document.documentElement;
      const overlayRect = el.getBoundingClientRect();
      const content = el.querySelector<HTMLElement>('.max-w-3xl');
      const contentRect = content?.getBoundingClientRect();
      const save = Array.from(el.querySelectorAll<HTMLButtonElement>('button'))
        .find((button) => /Save Changes|Saving|Saved/.test(button.textContent ?? ''));
      const saveRect = save?.getBoundingClientRect();
      const unnamed = Array.from(el.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], summary'))
        .filter((node) => node.getClientRects().length > 0)
        .filter((node) => {
          if (node instanceof HTMLInputElement && node.type === 'hidden') return false;
          const aria = node.getAttribute('aria-label') || node.getAttribute('aria-labelledby');
          const title = node.getAttribute('title');
          const text = (node.textContent ?? '').trim();
          const labels = node instanceof HTMLInputElement || node instanceof HTMLSelectElement || node instanceof HTMLTextAreaElement
            ? node.labels?.length ?? 0
            : 0;
          return !aria && !title && !text && !labels;
        })
        .slice(0, 8)
        .map((node) => `${node.tagName.toLowerCase()}:${node.getAttribute('type') ?? ''}`);
      const offscreen = Array.from(el.querySelectorAll<HTMLElement>('*'))
        .filter((node) => {
          // Horizontal section tabs are deliberately scrollable on compact
          // widths; offscreen tab buttons are reachable, not clipped content.
          if (node.closest('.settings-page-nav nav')) return false;
          const rect = node.getBoundingClientRect();
          return rect.width > 1 && (rect.right > innerWidth + 1 || rect.left < -1);
        })
        .slice(0, 10)
        .map((node) => `${node.tagName.toLowerCase()}.${String(node.className).split(' ')[0]}`);
      return {
        sectionLabel,
        hOverflow: root.scrollWidth > innerWidth + 1,
        overlayFits: overlayRect.left >= -1 && overlayRect.right <= innerWidth + 1 && overlayRect.top >= -1 && overlayRect.bottom <= innerHeight + 1,
        contentFits: !contentRect || (contentRect.left >= overlayRect.left - 1 && contentRect.right <= overlayRect.right + 1),
        saveVisible: !!saveRect && saveRect.bottom <= innerHeight + 1 && saveRect.top >= 0,
        offscreen,
        unnamed,
      };
    }, label);

    console.log(`AUDIT settings ${theme}/${mode} ${label} ${JSON.stringify(result)}`);
    expect.soft(result.hOverflow, `${theme}/${mode} ${label}: document horizontal overflow`).toBe(false);
    expect.soft(result.overlayFits, `${theme}/${mode} ${label}: settings overlay outside viewport`).toBe(true);
    expect.soft(result.contentFits, `${theme}/${mode} ${label}: settings content outside overlay`).toBe(true);
    expect.soft(result.saveVisible, `${theme}/${mode} ${label}: save action not visible`).toBe(true);
    expect.soft(result.offscreen, `${theme}/${mode} ${label}: offscreen elements`).toEqual([]);
    expect.soft(result.unnamed, `${theme}/${mode} ${label}: unnamed controls`).toEqual([]);
  };

  for (const section of SECTIONS) {
    await page.locator('.settings-page-nav').getByRole('button', { name: section.label, exact: true }).click();
    await page.waitForTimeout(120);
    await page.screenshot({ path: `test-results/audit/settings-${theme}-${mode}-${section.id}-desktop.png` });
    await check(section.label);
  }

  await page.setViewportSize({ width: 900, height: 700 });
  for (const section of SECTIONS) {
    await page.locator('.settings-page-nav').getByRole('button', { name: section.label, exact: true }).click();
    await page.waitForTimeout(120);
    await page.screenshot({ path: `test-results/audit/settings-${theme}-${mode}-${section.id}-narrow.png` });
    await check(`${section.label} narrow`);
  }

  await page.setViewportSize({ width: 720, height: 800 });
  for (const section of SECTIONS) {
    await page.locator('.settings-page-nav').getByRole('button', { name: section.label, exact: true }).click();
    await page.waitForTimeout(120);
    await page.screenshot({ path: `test-results/audit/settings-${theme}-${mode}-${section.id}-compact.png` });
    await check(`${section.label} compact`);
  }

  // Expanded advanced routing is the longest AI block; verify it stays inside
  // the viewport with every route select present.
  await page.setViewportSize({ width: 390, height: 760 });
  await page.locator('.settings-page-nav').getByRole('button', { name: 'AI assistant', exact: true }).click();
  await page.locator('summary').filter({ hasText: 'Advanced AI settings' }).click();
  await expect(page.getByRole('heading', { name: 'Provider by feature' })).toBeVisible();
  await page.waitForTimeout(120);
  await page.screenshot({ path: `test-results/audit/settings-${theme}-${mode}-ai-advanced-narrow.png` });
  await check('AI advanced expanded narrow');

  // The accent picker is a fixed-width popover anchored to a right-hand
  // control; it must flip inwards rather than run off the viewport.
  await page.locator('.settings-page-nav').getByRole('button', { name: 'Appearance', exact: true }).click();
  await page.getByTitle('Custom color').first().click();
  const popover = page.locator('.settings-palette-popover');
  await expect(popover).toBeVisible();
  await page.screenshot({ path: `test-results/audit/settings-${theme}-${mode}-palette-narrow.png` });
  const popoverFits = await popover.evaluate((el) => {
    const rect = el.getBoundingClientRect();
    return rect.left >= -1 && rect.right <= innerWidth + 1 && rect.top >= -1 && rect.bottom <= innerHeight + 1;
  });
  expect(popoverFits, `${theme}/${mode} accent palette outside viewport`).toBe(true);
}

for (const theme of THEMES) {
  for (const mode of MODES) {
    test(`settings audit ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(120000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await auditSettings(page, theme, mode);
    });
  }
}

async function dialogGeometry(page: Page, name: string | RegExp) {
  const dialog = page.getByRole('dialog', { name });
  await expect(dialog).toBeVisible();
  return dialog.evaluate((el) => {
    const rect = el.getBoundingClientRect();
    const unnamed = Array.from(el.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], summary'))
      .filter((node) => node.getClientRects().length > 0)
      .filter((node) => {
        const aria = node.getAttribute('aria-label') || node.getAttribute('aria-labelledby');
        const text = (node.textContent ?? '').trim();
        const labels = node instanceof HTMLInputElement || node instanceof HTMLSelectElement || node instanceof HTMLTextAreaElement
          ? node.labels?.length ?? 0
          : 0;
        return !aria && !text && !labels;
      })
      .slice(0, 8)
      .map((node) => `${node.tagName.toLowerCase()}:${node.getAttribute('type') ?? ''}`);
    return {
      fits: rect.left >= -1 && rect.right <= innerWidth + 1 && rect.top >= -1 && rect.bottom <= innerHeight + 1,
      overflow: el.scrollWidth > el.clientWidth + 1,
      unnamed,
    };
  });
}

for (const theme of THEMES) {
  for (const mode of MODES) {
    test(`import audit ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(120000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(`/tests/notebook/runtime-harness.html?documents&noapproval&theme=${theme}&${modeParams(mode)}`);
      await page.getByRole('button', { name: /Jobs/ }).click();
      await page.getByRole('button', { name: 'Review import', exact: true }).click();
      await page.screenshot({ path: `test-results/audit/import-${theme}-${mode}-review-desktop.png` });
      const desktop = await dialogGeometry(page, 'Review document import');
      expect(desktop.fits).toBe(true);
      expect(desktop.overflow).toBe(false);
      expect(desktop.unnamed).toEqual([]);
      await expect(page.getByRole('dialog', { name: 'Review document import' }).getByText('Ready · 1 note')).toBeVisible();

      await page.setViewportSize({ width: 390, height: 760 });
      await page.screenshot({ path: `test-results/audit/import-${theme}-${mode}-review-narrow.png` });
      const narrow = await dialogGeometry(page, 'Review document import');
      expect(narrow.fits).toBe(true);
      expect(narrow.overflow).toBe(false);

      // Source details path.
      await page.setViewportSize({ width: 1440, height: 900 });
      // The compact review keeps the job open and uses Cancel import as its
      // dismissal; the old header close control no longer exists.
      await page.locator('#document-review-cancel').click();
      await expect(page.getByRole('dialog', { name: 'Review document import' })).toHaveCount(0);
      await page.getByRole('button', { name: 'Sources', exact: true }).click();
      const sources = page.getByRole('dialog', { name: 'Original document sources' });
      await expect(sources).toBeVisible();
      await sources.getByRole('button', { name: 'Source details' }).click();
      await page.screenshot({ path: `test-results/audit/import-${theme}-${mode}-source-details.png` });
      const source = await dialogGeometry(page, 'Document source');
      expect(source.fits).toBe(true);
      expect(source.overflow).toBe(false);
      expect(source.unnamed).toEqual([]);
    });

    test(`batch import audit ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(120000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(`/tests/notebook/runtime-harness.html?batch&noapproval&theme=${theme}&${modeParams(mode)}`);
      await page.screenshot({ path: `test-results/audit/import-${theme}-${mode}-batch-desktop.png` });
      const desktop = await dialogGeometry(page, 'Review batch import');
      expect(desktop.fits).toBe(true);
      expect(desktop.overflow).toBe(false);
      expect(desktop.unnamed).toEqual([]);

      await page.setViewportSize({ width: 390, height: 760 });
      await page.screenshot({ path: `test-results/audit/import-${theme}-${mode}-batch-narrow.png` });
      const narrow = await dialogGeometry(page, 'Review batch import');
      expect(narrow.fits).toBe(true);
      expect(narrow.overflow).toBe(false);
    });
  }
}

async function bootApp(page: Page, theme: string, mode: AuditMode, view: string) {
  await page.goto(`/tests/notebook/app-harness.html?theme=${theme}&${modeParams(mode)}&view=${view}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
}

async function appOverflow(page: Page) {
  return page.evaluate(() => ({
    hOverflow: document.documentElement.scrollWidth > innerWidth + 1,
    panels: Array.from(document.querySelectorAll<HTMLElement>('.sidebar, .workspace-shell, .ai-shell')).map((el) => {
      const r = el.getBoundingClientRect();
      return { cls: el.className.split(' ')[0], left: Math.round(r.left), right: Math.round(r.right), top: Math.round(r.top), bottom: Math.round(r.bottom) };
    }),
  }));
}

for (const theme of THEMES) {
  for (const mode of MODES) {
    test(`app surfaces audit ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(180000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await bootApp(page, theme, mode, 'editor');
      await page.screenshot({ path: `test-results/audit/app-${theme}-${mode}-shell-desktop.png` });
      const shell = await appOverflow(page);
      expect(shell.hOverflow).toBe(false);

      await page.locator('[data-note-path="/vault/Loose.md"]').click();
      await page.waitForTimeout(400);
      await page.screenshot({ path: `test-results/audit/app-${theme}-${mode}-editor-desktop.png` });

      await page.keyboard.press('Control+2');
      await page.waitForTimeout(700);
      await page.screenshot({ path: `test-results/audit/app-${theme}-${mode}-graph2d-desktop.png` });
      await page.getByRole('button', { name: '3D Graph' }).click();
      await page.waitForTimeout(1200);
      await page.screenshot({ path: `test-results/audit/app-${theme}-${mode}-graph3d-desktop.png` });

      await page.keyboard.press('Control+5');
      await page.waitForTimeout(900);
      await page.screenshot({ path: `test-results/audit/app-${theme}-${mode}-notebook-desktop.png` });

      await page.setViewportSize({ width: 900, height: 700 });
      await page.waitForTimeout(500);
      await page.screenshot({ path: `test-results/audit/app-${theme}-${mode}-notebook-narrow.png` });
      const narrow = await appOverflow(page);
      expect(narrow.hOverflow).toBe(false);
    });
  }
}

for (const theme of THEMES) {
  for (const mode of MODES) {
    test(`ingest modal audit ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(120000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto('/tests/ingest/harness.html');
      await page.evaluate(({ theme, mode }) => {
        document.documentElement.className = `theme-${theme} ${mode}`;
      }, { theme, mode: modeClasses(mode) });
      const dialog = page.getByRole('dialog', { name: 'Import content' });
      await expect(dialog).toBeVisible();
      await page.screenshot({ path: `test-results/audit/ingest-${theme}-${mode}-desktop.png` });

      const geometry = await dialog.evaluate((el) => {
        const panel = el.querySelector<HTMLElement>('.ingest-modal')!;
        const rect = panel.getBoundingClientRect();
        const body = el.querySelector<HTMLElement>('.ingest-modal-body');
        const footer = el.querySelector<HTMLElement>('.ingest-modal-footer');
        return {
          fits: rect.left >= -1 && rect.right <= innerWidth + 1 && rect.top >= -1 && rect.bottom <= innerHeight + 1,
          bodyScrolls: !!body && body.scrollHeight >= body.clientHeight,
          footerVisible: !!footer && footer.getBoundingClientRect().bottom <= innerHeight + 1,
          overflow: panel.scrollWidth > panel.clientWidth + 1,
        };
      });
      expect(geometry.fits).toBe(true);
      expect(geometry.footerVisible).toBe(true);

      const tabs = page.getByRole('tablist', { name: 'Import source' });
      const urlTab = tabs.getByRole('tab', { name: /Web/ });
      const filesTab = tabs.getByRole('tab', { name: /Files/ });
      await expect(urlTab).toHaveAttribute('aria-selected', 'true');
      await urlTab.focus();
      await page.keyboard.press('ArrowRight');
      await expect(filesTab).toHaveAttribute('aria-selected', 'true');
      await expect(filesTab).toBeFocused();
      await urlTab.click();

      await page.getByPlaceholder('https://www.youtube.com/watch?v=...').fill('not-a-url');
      await expect(page.getByRole('alert')).toContainText('full http(s) URL');
      await expect(page.getByRole('button', { name: 'Review import', exact: true })).toBeDisabled();
      await page.getByPlaceholder('https://www.youtube.com/watch?v=...').fill('https://example.com/article');
      await expect(page.getByRole('button', { name: 'Review import', exact: true })).toBeEnabled();

      await filesTab.click();
      await page.getByRole('button', { name: 'Choose a file' }).click();
      await expect(page.getByText('1 file · 0 folders')).toBeVisible();

      await page.setViewportSize({ width: 390, height: 760 });
      await page.waitForTimeout(200);
      await page.screenshot({ path: `test-results/audit/ingest-${theme}-${mode}-narrow.png` });
      const narrow = await dialog.evaluate((el) => {
        const panel = el.querySelector<HTMLElement>('.ingest-modal')!;
        const rect = panel.getBoundingClientRect();
        return {
          fits: rect.left >= -1 && rect.right <= innerWidth + 1 && rect.top >= -1 && rect.bottom <= innerHeight + 1,
          overflow: panel.scrollWidth > panel.clientWidth + 1,
        };
      });
      expect(narrow.fits).toBe(true);
      expect(narrow.overflow).toBe(false);

      await page.getByRole('button', { name: 'Review import', exact: true }).click();
      expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toHaveLength(1);
    });
  }
}
