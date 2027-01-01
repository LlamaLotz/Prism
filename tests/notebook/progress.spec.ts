import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';
import { countRenders, renders, resetRenders } from './helpers/renderCounts';

/** Sends what the backend sends while it works, every fifth event with a new count. */
const emit = (page: Page, step: number) => page.evaluate((i) => {
  const send = (window as any).fixtureEmit as (event: string, payload: unknown) => void;
  const done = 1 + Math.floor(i / 5);
  send('embedding-progress', { state: 'running', embeddedNotes: done, totalNotes: 10, failedNotes: 0, reason: null });
  send('index-maintenance-progress', { stage: 'backfill', done, total: 10, state: 'running', message: null });
  send('vault-index-progress', { vaultPath: '/vault', phase: 'linking', processed: done, total: 10 });
  send('ingestion-progress', `working on ${done}/10`);
}, step);

/** Running spinner animations, split by whether their spinner is painted. */
const spinnerAnimations = (page: Page) => page.evaluate(() => {
  const visible: string[] = [];
  const hidden: string[] = [];
  for (const animation of document.getAnimations()) {
    if (animation.playState !== 'running') continue;
    const target = (animation.effect as KeyframeEffect | null)?.target;
    if (!(target instanceof Element) || !target.closest('.lg-spinner')) continue;
    const style = getComputedStyle(target);
    const painted = target.getClientRects().length > 0 && style.visibility !== 'hidden' && style.opacity !== '0';
    (painted ? visible : hidden).push((animation as CSSAnimation).animationName);
  }
  return { visible, hidden };
});

test('background progress redraws its own rows and nothing else', async ({ page }) => {
  await countRenders(page);
  await page.goto('/tests/notebook/app-harness.html');
  await waitForAppRevealed(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').first().click();
  await expect(page.locator('.editor-mode-group')).toBeVisible();
  await page.waitForTimeout(2000);
  // The sidebar's clock ticks once a second on its own: not a report's doing.
  await page.evaluate(() => document.querySelector('.sidebar-status-copy')?.remove());
  await emit(page, 0);
  await expect(page.locator('[data-embedding-progress="running"]')).toBeVisible();
  await page.evaluate(() => {
    const outside: string[] = [];
    (window as any).__outside = outside;
    new MutationObserver((records) => {
      for (const record of records) {
        const element = record.target instanceof Element ? record.target : record.target.parentElement;
        if (element?.closest('.sidebar-index-status')) continue;
        outside.push(`${element?.tagName}.${element?.getAttribute('class')?.slice(0, 60)} ${record.attributeName ?? record.type}`);
      }
    }).observe(document.documentElement, { subtree: true, attributes: true, childList: true, characterData: true });
  });
  await resetRenders(page);
  for (let i = 1; i <= 20; i += 1) {
    await emit(page, i);
    await page.waitForTimeout(100);
  }
  await expect(page.locator('[data-embedding-progress]')).toHaveAttribute('data-embedded-notes', '5');
  await page.waitForTimeout(500);

  const counted: Record<string, number> = {};
  for (const name of ['App', 'Sidebar', 'TitleBar', 'Editor', 'PrismButton']) counted[name] = await renders(page, name);
  const outside: string[] = await page.evaluate(() => (window as any).__outside);
  expect(counted).toEqual({ App: 0, Sidebar: 0, TitleBar: 0, Editor: 0, PrismButton: 0 });
  expect(outside).toEqual([]);
});

test('gloss progress spinners only animate where they show', async ({ page }) => {
  await page.goto('/tests/notebook/app-harness.html?theme=gloss&mode=dark');
  await waitForAppRevealed(page);
  await emit(page, 0);
  await expect(page.locator('[data-embedding-progress="running"]')).toBeVisible();
  await page.waitForTimeout(500);
  const spinners = await spinnerAnimations(page);
  expect(spinners.visible.length).toBeGreaterThan(0);
  expect(spinners.hidden).toEqual([]);
});

test('a long note shows its section progress in the embedding row', async ({ page }) => {
  await page.goto('/tests/notebook/app-harness.html');
  await waitForAppRevealed(page);
  const text = page.locator('[data-embedding-progress="running"] .sidebar-index-status__text');
  await page.evaluate(() => {
    const send = (window as any).fixtureEmit as (event: string, payload: unknown) => void;
    send('embedding-progress', {
      state: 'running', embeddedNotes: 5, totalNotes: 10, failedNotes: 0, reason: null,
      noteSectionsDone: 12, noteSectionsTotal: 40,
    });
  });
  await expect(text).toHaveText('Embedding notes… 5 / 10 (section 12 / 40)');
  await page.evaluate(() => {
    const send = (window as any).fixtureEmit as (event: string, payload: unknown) => void;
    send('embedding-progress', {
      state: 'running', embeddedNotes: 5, totalNotes: 10, failedNotes: 2, reason: null,
      noteSectionsDone: 13, noteSectionsTotal: 40,
    });
  });
  await expect(text).toHaveText('Embedding notes… 5 / 10 (section 13 / 40) · 2 failed');
});
