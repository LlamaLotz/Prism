import { test, expect, type Page } from '@playwright/test';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { waitForAppRevealed } from '../notebook/helpers/appRevealed';

/**
 * Three-width visual/layout gate for the Glisse spacing fixes.
 *
 * This spec deliberately avoids pixel snapshots: it measures the rendered
 * boxes, scroll containers and visible chrome, and leaves screenshots under
 * test-results/layout/ as review evidence for every reported state.
 */

type Viewport = { width: number; height: number };
type Theme = { theme: 'gloss' | 'industrial'; mode: 'light' | 'dark'; variant?: 'pure-black' };

const VIEWPORTS: Viewport[] = [
  { width: 1440, height: 960 },
  { width: 900, height: 700 },
  { width: 390, height: 760 },
];

const GLOSS: Theme[] = [
  { theme: 'gloss', mode: 'light' },
  { theme: 'gloss', mode: 'dark' },
];

const PURE_BLACK: Theme[] = [
  { theme: 'gloss', mode: 'dark', variant: 'pure-black' },
  { theme: 'industrial', mode: 'dark', variant: 'pure-black' },
];

const ALL_THEMES: Theme[] = [
  ...GLOSS,
  { theme: 'industrial', mode: 'light' },
  { theme: 'industrial', mode: 'dark' },
  ...PURE_BLACK,
];

const label = (theme: Theme) => `${theme.theme}/${theme.mode}${theme.variant ? `-${theme.variant}` : ''}`;
const themeQuery = (theme: Theme) =>
  `theme=${theme.theme}&mode=${theme.mode}${theme.variant === 'pure-black' ? '&darkVariant=pure-black' : ''}`;

const LAYOUT_OUT = resolve(fileURLToPath(new URL('../..', import.meta.url)), 'test-results', 'layout');

async function shot(page: Page, viewport: Viewport, theme: Theme, state: string) {
  await page.screenshot({
    path: resolve(LAYOUT_OUT, `${viewport.width}x${viewport.height}`, `${theme.theme}-${theme.mode}${theme.variant ? `-${theme.variant}` : ''}-${state}.png`),
  });
}

async function setViewport(page: Page, viewport: Viewport) {
  await page.setViewportSize({ width: viewport.width, height: viewport.height });
  await page.waitForTimeout(220);
}

/**
 * The AI panel auto-expands below 1000px and takes the workspace width, so a
 * workspace surface test must toggle it off. Conversely the prompt-bar test
 * needs it on. State is read from the inert attribute rather than tracked in JS.
 */
async function setAiVisible(page: Page, visible: boolean) {
  const hidden = await page.locator('.ai-shell').evaluate((el) => el.hasAttribute('inert'));
  if (hidden === visible) {
    await page.keyboard.press('Control+Shift+A');
    await expect.poll(() => page.locator('.ai-shell').evaluate((el) => el.hasAttribute('inert'))).toBe(!visible);
    await page.waitForTimeout(320);
  }
}

async function bootEditor(page: Page, theme: Theme) {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`/tests/notebook/app-harness.html?${themeQuery(theme)}&view=editor`);
  await expect(page.locator('.sidebar-note-row').first()).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.editor-toolbar')).toBeVisible({ timeout: 45000 });
}

type Box = { left: number; right: number; top: number; bottom: number; width: number; height: number };

const overlaps = (a: Box, b: Box) =>
  a.left < b.right - 0.75 && b.left < a.right - 0.75 && a.top < b.bottom - 0.75 && b.top < a.bottom - 0.75;

const inside = (inner: Box, outer: Box, tolerance = 1) =>
  inner.left >= outer.left - tolerance &&
  inner.right <= outer.right + tolerance &&
  inner.top >= outer.top - tolerance &&
  inner.bottom <= outer.bottom + tolerance;

const gapAfter = (a: Box, b: Box) => b.left - a.right;

/* ------------------------------------------------------------------------- */
/* Settings: Gloss effects and Startup view                                   */
/* ------------------------------------------------------------------------- */

for (const theme of ALL_THEMES) {
  test(`settings segmented controls ${label(theme)}`, async ({ page }) => {
    test.setTimeout(150000);
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(`/tests/settings/harness.html?${themeQuery(theme)}`);
      await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible();
      await page.locator('.settings-page-nav').getByRole('button', { name: 'Appearance', exact: true }).click();
      if (theme.theme === 'gloss') {
        await page.getByRole('button', { name: /Liquid Gloss/ }).click();
      }
      await page.waitForTimeout(160);

      const checkGroup = async (ariaLabel: string, state: string, requireSelectedPill: boolean) => {
        const group = page.locator(`[aria-label="${ariaLabel}"]`).first();
        await expect(group).toBeVisible();
        await group.scrollIntoViewIfNeeded();
        await page.waitForTimeout(80);
        const report = await group.evaluate((root, requirePill) => {
          const rect = (element: Element | null): Box | null => {
            if (!element) return null;
            const box = element.getBoundingClientRect();
            if (!box.width || !box.height) return null;
            return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
          };
          const track = (root.querySelector<HTMLElement>('.lg-tabs-list') ?? root) as HTMLElement;
          const trackRect = rect(track);
          const tabs = Array.from(root.querySelectorAll<HTMLElement>('.lg-tab, button[role="tab"], .seg-control-item, button'));
          const tabRects = tabs.map((tab) => ({ tab, box: rect(tab) })).filter((entry): entry is { tab: HTMLElement; box: Box } => entry.box !== null);
          const selected =
            root.querySelector<HTMLElement>('.lg-segmented-thumb, .lg-tab[data-active], .lg-tab[data-selected], .lg-tab[aria-selected="true"], [role="radio"][aria-checked="true"], [role="tab"][aria-selected="true"]') ??
            null;
          const selectedRect = rect(selected);
          const visibleTabs = tabRects.filter(({ box }) => box.width > 1 && box.height > 1);
          return {
            scrollContained: track.scrollWidth <= track.clientWidth + 1,
            trackRect,
            selectedRect,
            tabRects: visibleTabs.map(({ box }) => box),
            // Font metrics can differ by a pixel between machines; allow a
            // 2px metric delta while still catching a label that escapes.
            labelsFit: visibleTabs.map(({ tab }) => tab.scrollWidth <= tab.clientWidth + 2),
            labels: visibleTabs.map(({ tab }) => (tab.textContent ?? '').trim()),
          };
        }, requireSelectedPill);

        expect.soft(report.scrollContained, `${label(theme)} ${viewport.width} ${ariaLabel}: segmented control scrolls`).toBe(true);
        if (!report.trackRect) throw new Error(`No track for ${ariaLabel}`);
        for (const [index, tab] of report.tabRects.entries()) {
          expect
            .soft(inside(tab, report.trackRect, 1), `${label(theme)} ${viewport.width} ${ariaLabel}: tab ${report.labels[index] ?? index} outside track`)
            .toBe(true);
        }
        expect.soft(report.labelsFit.every(Boolean), `${label(theme)} ${viewport.width} ${ariaLabel}: label overflows its tab`).toBe(true);
        if (requireSelectedPill) {
          expect.soft(report.selectedRect, `${label(theme)} ${viewport.width} ${ariaLabel}: no selected pill`).not.toBeNull();
          if (report.selectedRect && report.trackRect) {
            expect
              .soft(inside(report.selectedRect, report.trackRect, 1), `${label(theme)} ${viewport.width} ${ariaLabel}: selected pill outside track`)
              .toBe(true);
          }
        }
        await shot(page, viewport, theme, state);
      };

      if (theme.theme === 'gloss') {
        await checkGroup('Gloss effects', 'settings-gloss-effects', true);
      }
      await checkGroup('Startup view', 'settings-startup-view', theme.theme === 'gloss');
    }
  });
}

/* ------------------------------------------------------------------------- */
/* Notebook library search                                                    */
/* ------------------------------------------------------------------------- */

for (const theme of ALL_THEMES) {
  test(`notebook library search ${label(theme)}`, async ({ page }) => {
    test.setTimeout(120000);
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(`/tests/notebook/study-harness.html?${themeQuery(theme)}&library`);
      await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible({ timeout: 45000 });
      const search = page.locator('.notebook-search');
      await expect(search).toBeVisible();
      const report = await search.evaluate((root) => {
        const rect = (element: Element | null) => {
          if (!element) return null;
          const box = element.getBoundingClientRect();
          if (!box.width || !box.height) return null;
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const input = root.querySelector<HTMLInputElement>('input');
        const field = (root.querySelector<HTMLElement>('.lg-input') ?? input) as HTMLElement | null;
        const icons = Array.from(root.querySelectorAll<SVGElement>('svg')).filter((svg) => {
          const box = svg.getBoundingClientRect();
          return box.width > 0 && box.height > 0;
        });
        const bordered = Array.from(root.querySelectorAll<HTMLElement>('*')).filter((element) => {
          const style = getComputedStyle(element);
          const box = element.getBoundingClientRect();
          return (
            box.width > 1 &&
            box.height > 1 &&
            parseFloat(style.borderTopWidth || '0') > 0 &&
            style.borderTopStyle !== 'none'
          );
        });
        return {
          iconRects: icons.map(rect).filter(Boolean),
          inputRect: rect(input),
          fieldRect: rect(field),
          inputPaddingLeft: field ? parseFloat(getComputedStyle(field).paddingLeft) : 0,
          inputHeight: input?.getBoundingClientRect().height ?? 0,
          borderedCount: bordered.length,
          fieldShadow: field ? getComputedStyle(field).boxShadow : 'none',
        };
      });
      expect.soft(report.iconRects.length, `${label(theme)} ${viewport.width}: notebook search icon count`).toBe(1);
      expect.soft(report.inputRect, `${label(theme)} ${viewport.width}: notebook search input missing`).not.toBeNull();
      if (report.iconRects[0] && report.inputRect && report.fieldRect) {
        const icon = report.iconRects[0] as Box;
        expect(soft(icon.right <= report.inputRect.left + report.inputPaddingLeft + 1, `${label(theme)} ${viewport.width}: placeholder starts under icon`)).toBe(true);
        // Native search is a sibling of the icon; Glisse places the input under
        // the icon and relies on its own inset. Only require the inset when the
        // input box actually starts before the icon ends.
        if (report.inputRect.left < icon.right) {
          expect.soft(report.inputPaddingLeft >= icon.width + 4, `${label(theme)} ${viewport.width}: input has no icon inset`).toBe(true);
        }
      }
      if (theme.theme === 'gloss') {
        // The Glisse field owns the single ring; the native input inside it
        // must not draw a second border.
        expect.soft(report.borderedCount, `${label(theme)} ${viewport.width}: notebook search has an inner border`).toBe(0);
        expect.soft(report.fieldShadow, `${label(theme)} ${viewport.width}: notebook search field has no ring`).not.toBe('none');
      } else {
        expect.soft(report.borderedCount, `${label(theme)} ${viewport.width}: notebook search border rings`).toBe(1);
      }
      await shot(page, viewport, theme, 'notebook-library-search');
    }
  });
}

function soft(condition: boolean, message: string) {
  expect.soft(condition, message).toBe(true);
  return condition;
}

/* ------------------------------------------------------------------------- */
/* Prompt bar controls                                                        */
/* ------------------------------------------------------------------------- */

for (const theme of ALL_THEMES) {
  test(`prompt bar controls ${label(theme)}`, async ({ page }) => {
    test.setTimeout(150000);
    await bootEditor(page, theme);
    await setAiVisible(page, true);
    // New conversations start in agent mode, so the composer carries the
    // agent/approval control alongside the model, search and send controls.
    await expect(page.locator('.prompt-bar [data-approval-control]').first()).toBeVisible({ timeout: 15000 });

    for (const viewport of VIEWPORTS) {
      await setViewport(page, viewport);
      await setAiVisible(page, true);
      const prompt = page.locator('.prompt-bar');
      await expect(prompt).toBeVisible({ timeout: 20000 });
      const report = await prompt.evaluate((root) => {
        const rect = (selector: string) => {
          const element = root.querySelector<HTMLElement>(selector);
          if (!element) return null;
          const box = element.getBoundingClientRect();
          if (!box.width || !box.height) return null;
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const controls = root.querySelector<HTMLElement>('.prompt-bar__controls');
        return {
          bounds: controls
            ? (() => {
                const box = controls.getBoundingClientRect();
                return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
              })()
            : null,
          model: rect('.model-picker__trigger'),
          agent: rect('[data-approval-control] button'),
          search: rect('.ai-search-control button[aria-label="Web search"]'),
          chevron: rect('.ai-search-control button[aria-label="Search options"]'),
          send: rect('.prompt-bar__send'),
        };
      });
      const named = {
        model: report.model,
        agent: report.agent,
        search: report.search,
        chevron: report.chevron,
        send: report.send,
      } as const;
      for (const [name, box] of Object.entries(named)) {
        expect.soft(box, `${label(theme)} ${viewport.width}: prompt ${name} missing`).not.toBeNull();
      }
      const boxes = Object.entries(named).filter((entry): entry is [string, Box] => entry[1] !== null);
      expect.soft(boxes.length, `${label(theme)} ${viewport.width}: prompt controls missing`).toBe(5);
      for (let i = 0; i < boxes.length; i++) {
        for (let j = i + 1; j < boxes.length; j++) {
          expect
            .soft(!overlaps(boxes[i][1], boxes[j][1]), `${label(theme)} ${viewport.width}: prompt ${boxes[i][0]} overlaps ${boxes[j][0]}`)
            .toBe(true);
        }
      }
      const ordered = boxes.slice().sort((a, b) => a[1].left - b[1].left);
      for (let i = 0; i < ordered.length - 1; i++) {
        const [leftName, leftBox] = ordered[i];
        const [rightName, rightBox] = ordered[i + 1];
        const gap = gapAfter(leftBox, rightBox);
        const splitSearch = leftName === 'search' && rightName === 'chevron';
        expect
          .soft(gap >= (splitSearch ? 0 : 1), `${label(theme)} ${viewport.width}: prompt ${leftName}/${rightName} gap ${gap.toFixed(1)}`)
          .toBe(true);
      }
      if (report.bounds) {
        for (const [name, box] of boxes) {
          expect.soft(inside(box, report.bounds, 1), `${label(theme)} ${viewport.width}: prompt ${name} escapes controls`).toBe(true);
        }
      }
      await shot(page, viewport, theme, 'prompt-bar');
    }
  });
}

/* ------------------------------------------------------------------------- */
/* Jobs badge: the runtime harness seeds one running job by default.          */
/* ------------------------------------------------------------------------- */

for (const theme of ALL_THEMES) {
  test(`jobs badge geometry ${label(theme)}`, async ({ page }) => {
    test.setTimeout(90000);
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(`/tests/notebook/runtime-harness.html?${themeQuery(theme)}`);
      const nav = page.locator('nav[aria-label="Navigation"]');
      const trigger = nav.locator('.runtime-trigger:visible').first();
      await expect(trigger).toBeVisible({ timeout: 45000 });
      await expect(trigger.locator('.runtime-count:visible').first()).toBeVisible();
      const report = await nav.evaluate((nav) => {
        const rect = (element: Element) => {
          const box = element.getBoundingClientRect();
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const trigger = Array.from(nav.querySelectorAll<HTMLElement>('.runtime-trigger'))
          .find((element) => element.getClientRects().length > 0 && !element.closest('[aria-hidden="true"]'));
        const badge = Array.from(nav.querySelectorAll<HTMLElement>('.runtime-count'))
          .find((element) => element.getClientRects().length > 0 && !element.closest('[aria-hidden="true"]'));
        return { nav: rect(nav), trigger: trigger ? rect(trigger) : null, badge: badge ? rect(badge) : null };
      });
      expect.soft(report.trigger, `${label(theme)} ${viewport.width}: jobs trigger missing`).not.toBeNull();
      expect.soft(report.badge, `${label(theme)} ${viewport.width}: jobs badge missing`).not.toBeNull();
      if (report.nav && report.badge) {
        expect.soft(inside(report.badge, report.nav, 1), `${label(theme)} ${viewport.width}: jobs badge outside header bounds`).toBe(true);
      }
      await shot(page, viewport, theme, 'sidebar-header-jobs-badge');
    }
  });
}

/* ------------------------------------------------------------------------- */
/* App surfaces: sidebar search/header/tree, editor mode, tools, topics       */
/* ------------------------------------------------------------------------- */

for (const theme of ALL_THEMES) {
  test(`app surface geometry ${label(theme)}`, async ({ page }) => {
    test.setTimeout(240000);
    await bootEditor(page, theme);

    for (const viewport of VIEWPORTS) {
      await setViewport(page, viewport);
      await page.keyboard.press('Control+1');
      await page.waitForTimeout(180);

      /* Workspace-only states: close the auto-expanded AI panel. */
      await setAiVisible(page, false);
      await expect(page.locator('.editor-toolbar')).toBeVisible({ timeout: 20000 });

      const modeReport = await page.locator('.editor-mode-group').evaluate((root) => {
        const rect = (element: Element | null) => {
          if (!element) return null;
          const box = element.getBoundingClientRect();
          if (!box.width || !box.height) return null;
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const track = (root.querySelector<HTMLElement>('.lg-tabs-list') ?? root) as HTMLElement;
        const tabs = Array.from(root.querySelectorAll<HTMLElement>('.lg-tab, .seg-button, [role="tab"]'));
        const selected = root.querySelector<HTMLElement>('.lg-segmented-thumb, .lg-tab[data-active], .lg-tab[data-selected], [role="radio"][aria-checked="true"], [role="tab"][aria-selected="true"], .seg-button[aria-pressed="true"]');
        return {
          track: rect(track),
          tabs: tabs.map(rect).filter(Boolean) as Box[],
          selected: rect(selected),
          scrollContained: track.scrollWidth <= track.clientWidth + 1,
          labelsFit: tabs.every((tab) => tab.scrollWidth <= tab.clientWidth + 2),
        };
      });
      expect.soft(modeReport.scrollContained, `${label(theme)} ${viewport.width}: editor mode track scrolls`).toBe(true);
      expect.soft(modeReport.labelsFit, `${label(theme)} ${viewport.width}: editor mode label overflow`).toBe(true);
      if (modeReport.track) {
        for (const tab of modeReport.tabs) {
          expect.soft(inside(tab, modeReport.track, 1), `${label(theme)} ${viewport.width}: editor mode tab outside track`).toBe(true);
        }
        for (let i = 1; i < modeReport.tabs.length; i++) {
          expect
            .soft(modeReport.tabs[i].left >= modeReport.tabs[i - 1].right - 1, `${label(theme)} ${viewport.width}: editor mode tabs overlap`)
            .toBe(true);
        }
        expect.soft(modeReport.selected, `${label(theme)} ${viewport.width}: editor mode has no selected pill`).not.toBeNull();
        if (modeReport.selected) {
          expect.soft(inside(modeReport.selected, modeReport.track, 1), `${label(theme)} ${viewport.width}: editor selected pill outside track`).toBe(true);
        }
      }
      await shot(page, viewport, theme, 'editor-mode-segmented');

      const sidebarExpanded = await page.locator('.vault-shell').evaluate((el) => {
        const header = el.querySelector<HTMLElement>('.sidebar-header');
        if (!header) return false;
        const box = header.getBoundingClientRect();
        return box.width > 1 && box.height > 1 && getComputedStyle(header).visibility !== 'hidden';
      });

      if (!sidebarExpanded) {
        const rail = page.locator('.sidebar-collapsed-rail');
        await expect(rail).toBeVisible();
        const railButtons = await rail.locator('button').evaluateAll((buttons) =>
          buttons.map((button) => {
            const box = button.getBoundingClientRect();
            return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
          }).filter((box) => box.width > 0 && box.height > 0),
        );
        for (let i = 1; i < railButtons.length; i++) {
          expect.soft(railButtons[i].top >= railButtons[i - 1].bottom - 1, `${label(theme)} ${viewport.width}: collapsed rail buttons overlap`).toBe(true);
        }
        await shot(page, viewport, theme, 'sidebar-header');
        await shot(page, viewport, theme, 'vault-tree');
        await shot(page, viewport, theme, 'sidebar-note-search');
      } else {
        const noteSearch = page.locator('.sidebar-note-search');
        await expect(noteSearch).toBeVisible();
        const searchReport = await noteSearch.evaluate((root) => {
          const rect = (element: Element | null) => {
            if (!element) return null;
            const box = element.getBoundingClientRect();
            if (!box.width || !box.height) return null;
            return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
          };
          const icon = root.querySelector<HTMLElement>('.sidebar-note-search__icon');
          const input = root.querySelector<HTMLInputElement>('input');
          const field = (root.querySelector<HTMLElement>('.lg-input') ?? input) as HTMLElement | null;
          const rings = Array.from(root.querySelectorAll<HTMLElement>('*')).filter((element) => {
            const style = getComputedStyle(element);
            const box = element.getBoundingClientRect();
            if (box.width <= 1 || box.height <= 1) return false;
            const border = parseFloat(style.borderTopWidth || '0') > 0 && style.borderTopStyle !== 'none';
            const shadow = style.boxShadow && style.boxShadow !== 'none';
            return border || shadow;
          });
          return {
            icon: rect(icon),
            field: rect(field),
            input: rect(input),
            paddingLeft: field ? parseFloat(getComputedStyle(field).paddingLeft) : 0,
            inputHeight: input?.getBoundingClientRect().height ?? 0,
            ringCount: rings.length,
          };
        });
        expect.soft(searchReport.ringCount, `${label(theme)} ${viewport.width}: sidebar search border rings`).toBe(1);
        expect.soft(Math.abs(searchReport.inputHeight - 32) <= 1, `${label(theme)} ${viewport.width}: sidebar search height ${searchReport.inputHeight}`).toBe(true);
        if (searchReport.icon && searchReport.field && searchReport.input) {
          expect.soft(searchReport.icon.right <= searchReport.input.left + searchReport.paddingLeft + 1, `${label(theme)} ${viewport.width}: sidebar icon overlaps text box`).toBe(true);
          expect.soft(searchReport.paddingLeft >= searchReport.icon.width + 4, `${label(theme)} ${viewport.width}: sidebar input lacks icon inset`).toBe(true);
        }
        await shot(page, viewport, theme, 'sidebar-note-search');

        const headerReport = await page.locator('.sidebar-header').evaluate((header) => {
          const rect = (element: Element | null) => {
            if (!element) return null;
            const box = element.getBoundingClientRect();
            if (!box.width || !box.height) return null;
            return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
          };
          const buttons = Array.from(header.querySelectorAll<HTMLElement>('button'))
            .filter((button) => !button.closest('[aria-hidden="true"]') && Number(getComputedStyle(button).opacity) > 0.5)
            .map(rect)
            .filter(Boolean) as Box[];
          const badge = rect(header.querySelector<HTMLElement>('.runtime-count'));
          return { header: rect(header), buttons, badge };
        });
        for (let i = 1; i < headerReport.buttons.length; i++) {
          expect.soft(headerReport.buttons[i].left >= headerReport.buttons[i - 1].right - 1, `${label(theme)} ${viewport.width}: sidebar header buttons overlap`).toBe(true);
        }
        if (headerReport.badge && headerReport.header) {
          expect.soft(inside(headerReport.badge, headerReport.header, 1), `${label(theme)} ${viewport.width}: Jobs badge outside header`).toBe(true);
        }
        await shot(page, viewport, theme, 'sidebar-header');

        const tree = page.locator('.vault-branched');
        if (await tree.count()) {
          const treeReport = await tree.evaluate((root) => {
            const rect = (element: Element) => {
              const box = element.getBoundingClientRect();
              return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
            };
            const rows = Array.from(root.querySelectorAll<HTMLElement>('.vb-row')).filter((row) => row.getBoundingClientRect().height > 1);
            const groups = Array.from(root.querySelectorAll<HTMLElement>('.vb-group'));
            // The branch rail is a fixed-width SVG column. Its right edge must
            // end before the row icon boxes; this checks the geometry without
            // depending on SVG path internals.
            const railClear = groups.every((group) => {
              const rail = group.querySelector<HTMLElement>(':scope > .vb-lines');
              const icons = Array.from(group.querySelectorAll<HTMLElement>('.vb-icon'))
                .map((icon) => icon.getBoundingClientRect())
                .filter((box) => box.width > 0);
              if (!rail || !icons.length) return true;
              const railRight = rail.getBoundingClientRect().right;
              return railRight <= Math.min(...icons.map((icon) => icon.left)) + 1;
            });
            return {
              rows: rows.map(rect),
              labels: rows.map((row) => {
                const label = row.querySelector<HTMLElement>('.vb-label');
                const box = label?.getBoundingClientRect();
                return label && box
                  ? {
                      inside: box.left >= row.getBoundingClientRect().left - 1 && box.right <= row.getBoundingClientRect().right + 1,
                      overflow: getComputedStyle(label).overflow,
                      textOverflow: getComputedStyle(label).textOverflow,
                      rowScrolls: row.scrollWidth > row.clientWidth + 1,
                    }
                  : null;
              }),
              railClear,
            };
          });
          expect.soft(treeReport.rows.length, `${label(theme)} ${viewport.width}: vault tree has no rows`).toBeGreaterThan(0);
          for (const row of treeReport.rows) {
            expect.soft(Math.abs(row.height - 30) <= 1, `${label(theme)} ${viewport.width}: vault row height ${row.height}`).toBe(true);
          }
          for (const entry of treeReport.labels) {
            if (!entry) continue;
            expect.soft(entry.inside, `${label(theme)} ${viewport.width}: vault label escapes row`).toBe(true);
            expect.soft(!entry.rowScrolls, `${label(theme)} ${viewport.width}: vault row overflows horizontally`).toBe(true);
            expect.soft(entry.overflow === 'hidden' && entry.textOverflow === 'ellipsis', `${label(theme)} ${viewport.width}: vault label is not truncated`).toBe(true);
          }
          expect.soft(treeReport.railClear, `${label(theme)} ${viewport.width}: branch rail overlaps row icon boxes`).toBe(true);
          test.info().annotations.push({
            type: 'screenshot-review',
            description: `${label(theme)} ${viewport.width}: vault branch rails and row icons are also reviewed in vault-tree.png`,
          });
        } else {
          // Industrial keeps the classic flat list; it has no branch-line SVG.
          const classicRows = page.locator('.sidebar-tree .sidebar-note-row');
          await expect(classicRows.first()).toBeVisible();
          const classic = await classicRows.evaluateAll((rows) =>
            rows.map((row) => ({
              scrolls: row.scrollWidth > row.clientWidth + 1,
              label: row.querySelector<HTMLElement>('.truncate')?.getBoundingClientRect().toJSON() ?? null,
              row: row.getBoundingClientRect().toJSON(),
            })),
          );
          for (const entry of classic) {
            expect.soft(!entry.scrolls, `${label(theme)} ${viewport.width}: industrial vault row overflows horizontally`).toBe(true);
            if (entry.label) {
              expect.soft(entry.label.right <= entry.row.right + 1, `${label(theme)} ${viewport.width}: industrial vault label escapes row`).toBe(true);
            }
          }
        }
        await shot(page, viewport, theme, 'vault-tree');
      }

      /* Tools menu: bounded, scrollable, final item reachable. */
      const toolsTrigger = page.locator('.editor-toolbar').getByRole('button', { name: 'Tools', exact: true });
      await toolsTrigger.click();
      const toolsMenu = page.getByRole('menu', { name: 'Tools' });
      await expect(toolsMenu).toBeVisible({ timeout: 10000 });
      const menuReport = await toolsMenu.evaluate((root) => {
        const rect = (element: Element) => {
          const box = element.getBoundingClientRect();
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const card = (root.querySelector<HTMLElement>('.lg-menu-card, .prism-menu-list') ?? root) as HTMLElement;
        const scroller = (root.querySelector<HTMLElement>('.lg-menu-content') ?? card) as HTMLElement;
        const items = Array.from(root.querySelectorAll<HTMLElement>('[role="menuitem"], .editor-menu-item'));
        const last = items[items.length - 1];
        // Scroll the menu's own overflow pane, never the page, so the final
        // row is reachable without moving the popover off-screen.
        if (scroller.scrollHeight > scroller.clientHeight) scroller.scrollTop = scroller.scrollHeight;
        const cardBox = rect(card);
        const lastBox = last ? rect(last) : null;
        const style = getComputedStyle(scroller);
        return {
          card: cardBox,
          last: lastBox,
          maxHeight: style.maxHeight,
          scrollerScrolls: scroller.scrollHeight > scroller.clientHeight,
          itemCount: items.length,
        };
      });
      expect.soft(menuReport.itemCount, `${label(theme)} ${viewport.width}: Tools menu empty`).toBeGreaterThan(0);
      expect.soft(menuReport.card.right <= viewport.width + 1 && menuReport.card.left >= -1, `${label(theme)} ${viewport.width}: Tools menu escapes horizontally`).toBe(true);
      expect.soft(menuReport.card.bottom <= viewport.height + 1 && menuReport.card.top >= -1, `${label(theme)} ${viewport.width}: Tools menu escapes vertically`).toBe(true);
      expect.soft(menuReport.maxHeight !== 'none', `${label(theme)} ${viewport.width}: Tools menu has no max height`).toBe(true);
      expect.soft(menuReport.last && menuReport.last.bottom <= viewport.height + 1 && menuReport.last.top >= -1, `${label(theme)} ${viewport.width}: final Tools item is clipped`).toBe(true);
      await shot(page, viewport, theme, 'editor-tools-menu');
      await page.keyboard.press('Escape');

      /* Topics uses the panel width and flat rows. */
      await page.keyboard.press('Control+3');
      await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 15000 });
      const expand = page.getByRole('button', { name: 'Expand all', exact: true });
      if (await expand.count()) await expand.click();
      await page.waitForTimeout(120);
      const topicsReport = await page.locator('[data-region="topics"]').evaluate((root) => {
        const rect = (element: Element) => {
          const box = element.getBoundingClientRect();
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const scroller = root.querySelector<HTMLElement>('.topics-scroll');
        const list = root.querySelector<HTMLElement>('.topics-list');
        const rows = Array.from(root.querySelectorAll<HTMLElement>('.topics-note-row'));
        return {
          scroller: scroller ? rect(scroller) : null,
          list: list ? rect(list) : null,
          rowCount: rows.length,
          rows: rows.map((row) => {
            const style = getComputedStyle(row);
            return {
              border: parseFloat(style.borderTopWidth || '0'),
              radius: parseFloat(style.borderTopLeftRadius || '0'),
              background: style.backgroundColor,
              parent: row.parentElement?.className ?? '',
            };
          }),
        };
      });
      if (topicsReport.scroller && topicsReport.list) {
        expect.soft(topicsReport.list.width >= topicsReport.scroller.width * 0.8, `${label(theme)} ${viewport.width}: Topics list is a narrow band`).toBe(true);
      }
      expect.soft(topicsReport.rowCount, `${label(theme)} ${viewport.width}: Topics has no note rows`).toBeGreaterThan(0);
      for (const row of topicsReport.rows) {
        expect.soft(row.border === 0 && row.radius === 0, `${label(theme)} ${viewport.width}: Topics note row is not flat`).toBe(true);
        expect.soft(row.background === 'rgba(0, 0, 0, 0)' || row.background === 'transparent', `${label(theme)} ${viewport.width}: Topics note row is a filled capsule`).toBe(true);
      }
      await shot(page, viewport, theme, 'topics');
      await page.keyboard.press('Control+1');
      await page.waitForTimeout(150);
    }
  });
}

/* ------------------------------------------------------------------------- */
/* Ingestion log filters                                                      */
/* ------------------------------------------------------------------------- */

for (const theme of [{ theme: 'gloss', mode: 'light' }, { theme: 'gloss', mode: 'dark' }, { theme: 'industrial', mode: 'dark' }] as Theme[]) {
  test(`ingestion log filters ${label(theme)}`, async ({ page }) => {
    test.setTimeout(150000);
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(`/tests/notebook/app-harness.html?${themeQuery(theme)}&view=editor`);
      await expect(page.locator('.titlebar-host')).toBeVisible({ timeout: 45000 });
      const badge = page.locator('button[title="Open ingestion log (drag to move)"]');
      const panel = page.locator('.ingestion-log-panel');
      if (!(await panel.count())) {
        if (!(await badge.count())) {
          await page.locator('.titlebar-menu').filter({ hasText: 'View' }).click();
          await page.getByRole('menuitem', { name: 'Ingestion Logs', exact: true }).press('Enter');
        }
        await expect(badge).toBeVisible({ timeout: 10000 });
        await badge.click();
      }
      await expect(panel).toBeVisible({ timeout: 10000 });
      const filters = panel.locator('[role="group"][aria-label="Filter log entries"]');
      await expect(filters).toBeVisible();
      const report = await filters.evaluate((root) => {
        const rect = (element: Element) => {
          const box = element.getBoundingClientRect();
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const row = root.getBoundingClientRect();
        const buttons = Array.from(root.querySelectorAll<HTMLButtonElement>('button'));
        return {
          row: { left: row.left, right: row.right, top: row.top, bottom: row.bottom, width: row.width, height: row.height },
          buttons: buttons.map((button) => ({ label: button.textContent?.trim(), box: rect(button), visible: button.getClientRects().length > 0 })),
        };
      });
      expect.soft(report.buttons.map((button) => button.label), `${label(theme)} ${viewport.width}: filter labels`).toEqual(['All', 'Info', 'Success', 'Warn', 'Error']);
      for (const button of report.buttons) {
        expect.soft(button.visible, `${label(theme)} ${viewport.width}: filter ${button.label} hidden`).toBe(true);
        expect
          .soft(
            button.box.left >= report.row.left - 1 &&
              button.box.right <= report.row.right + 1 &&
              button.box.top >= report.row.top - 1 &&
              button.box.bottom <= report.row.bottom + 1,
            `${label(theme)} ${viewport.width}: filter ${button.label} clipped by filter row`,
          )
          .toBe(true);
      }
      expect.soft(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), `${label(theme)} ${viewport.width}: page horizontal overflow`).toBe(true);
      await shot(page, viewport, theme, 'ingestion-log-filters');
    }
  });
}

/* ------------------------------------------------------------------------- */
/* Import review                                                              */
/* ------------------------------------------------------------------------- */

for (const theme of ALL_THEMES) {
  test(`import review geometry ${label(theme)}`, async ({ page }) => {
    test.setTimeout(150000);
    for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 760 }] ) {
      await page.setViewportSize(viewport);
      await page.goto(`/tests/notebook/runtime-harness.html?documents&noapproval&${themeQuery(theme)}`);
      await page.getByRole('button', { name: /Jobs/ }).click();
      await page.getByRole('button', { name: 'Review import', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Review document import' });
      await expect(dialog).toBeVisible({ timeout: 15000 });
      await page.waitForTimeout(160);

      // Make the preview unbreakable so the scroll contract is measured, not
      // assumed from whatever fixture content happened to be short.
      const preview = dialog.locator('.document-output pre').first();
      await expect(preview).toBeVisible();
      await preview.evaluate((pre) => {
        pre.textContent = 'layout-preview-' + 'x'.repeat(2500);
      });
      const report = await dialog.evaluate((dialogElement) => {
        const rect = (element: Element) => {
          const box = element.getBoundingClientRect();
          return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
        };
        const footer = dialogElement.querySelector<HTMLElement>('.document-import-review-footer, .document-dialog-actions');
        const pre = dialogElement.querySelector<HTMLElement>('.document-output pre');
        const body = dialogElement.querySelector<HTMLElement>('.document-import-review-body, .lg-modal-body');
        if (pre) pre.scrollLeft = Math.max(0, pre.scrollWidth - pre.clientWidth);
        return {
          dialog: rect(dialogElement),
          footer: footer ? rect(footer) : null,
          pre: pre ? rect(pre) : null,
          preScroll: pre
            ? {
                overflowX: getComputedStyle(pre).overflowX,
                whiteSpace: getComputedStyle(pre).whiteSpace,
                scrollWidth: pre.scrollWidth,
                clientWidth: pre.clientWidth,
                scrollLeft: pre.scrollLeft,
              }
            : null,
          bodyScrolls: body ? body.scrollHeight >= body.clientHeight : false,
          dialogOverflow: dialogElement.scrollWidth > dialogElement.clientWidth + 1,
          pageOverflow: document.documentElement.scrollWidth > innerWidth + 1,
        };
      });
      expect.soft(report.dialog.left >= -1 && report.dialog.right <= viewport.width + 1, `${label(theme)} ${viewport.width}: import dialog escaped horizontally`).toBe(true);
      expect.soft(report.dialog.top >= -1 && report.dialog.bottom <= viewport.height + 1, `${label(theme)} ${viewport.width}: import dialog escaped vertically`).toBe(true);
      expect.soft(report.footer, `${label(theme)} ${viewport.width}: import footer missing`).not.toBeNull();
      if (report.footer) {
        expect
          .soft(report.footer.top >= -1 && report.footer.bottom <= viewport.height + 1, `${label(theme)} ${viewport.width}: import footer clipped`)
          .toBe(true);
      }
      expect.soft(report.dialogOverflow, `${label(theme)} ${viewport.width}: import dialog has horizontal overflow`).toBe(false);
      expect.soft(report.pageOverflow, `${label(theme)} ${viewport.width}: page horizontal overflow`).toBe(false);
      expect.soft(report.preScroll, `${label(theme)} ${viewport.width}: import preview missing`).not.toBeNull();
      if (report.preScroll) {
        expect.soft(['auto', 'scroll'].includes(report.preScroll.overflowX), `${label(theme)} ${viewport.width}: import preview does not scroll horizontally`).toBe(true);
        expect.soft(report.preScroll.whiteSpace === 'pre', `${label(theme)} ${viewport.width}: import preview wraps long lines`).toBe(true);
        expect.soft(report.preScroll.scrollWidth > report.preScroll.clientWidth + 1, `${label(theme)} ${viewport.width}: import preview did not overflow its own pane`).toBe(true);
        expect.soft(report.preScroll.scrollLeft > 0, `${label(theme)} ${viewport.width}: import preview did not scroll horizontally`).toBe(true);
      }
      await shot(page, viewport, theme, viewport.width === 390 ? 'import-review-narrow' : 'import-review-desktop');
    }
  });
}
