import { test, expect, type Locator, type Page } from '@playwright/test';

const APP = '/tests/notebook/app-harness.html';

const relevance = { lexical: 0.5, domain: 0.5, freshness: 0.5, graphProximity: 0, finalScore: 0.5 };
const source = (n: number, extra: Record<string, unknown> = {}) => ({
  key: `web:${n}`, n, title: `Reef study ${n}`, url: `https://site${n}.example.org/reef`, domain: `site${n}.example.org`,
  snippet: `Snippet ${n}`, extractedChars: 900, relevance, duplicateOf: null, why: '',
  publishedAt: '2026-03-04', passages: [`Passage ${n} about coral restoration.`], cited: n < 3, fullText: true, ...extra,
});
const ANSWER = 'Outplanting nursery corals works best [1].\n\nSurvival reached 66% after two years [2].';
const saved = (extra: Record<string, unknown> = {}) => ({
  sessionId: 'old', jobId: 'job-old', query: 'How are coral reefs restored?', depth: 'discover', includeWeb: true,
  useSources: false, collectionId: null, status: 'done', phase: 'done', progress: 1, addedKeys: [], error: null,
  created: 1_790_000_000, candidates: [source(1), source(2)], answer: ANSWER, answerState: 'done',
  answerError: null, queries: ['coral reef restoration'], notices: [], followUpOf: null, unchecked: [],
  stats: { found: 2, sites: 2, read: 2, cited: 2, seconds: 5 }, followUps: [], ...extra,
});

test.beforeEach(async ({ page }) => {
  page.on('pageerror', (error) => { throw error; });
});

async function boot(page: Page, query = '?view=editor') {
  await page.goto(`${APP}${query}&theme=industrial&mode=dark`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
}

const trigger = (page: Page) => page.locator('.sidebar').getByRole('button', { name: 'Research', exact: true });
async function press(page: Page, depth: 'Quick' | 'Deep' = 'Quick') {
  await trigger(page).click();
  await page.getByRole('menu', { name: 'Research options' }).getByRole('menuitem', { name: `${depth} research` }).click();
}
const popup = (page: Page) => page.getByRole('dialog', { name: 'Research', exact: true });
const sheet = (page: Page) => page.locator('[data-research-sheet]');
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).fixtureCalls.filter((call: any) => call.command === command), command);
const emit = (page: Page, event: string, payload: Record<string, unknown>) => page.evaluate(
  ([event, payload]) => (window as any).fixtureEmit(event, payload),
  [event, { jobId: 'job1', sessionId: 'ses1', ...payload }] as const,
);
const seed = (page: Page, row: unknown) => page.evaluate((row) => (window as any).fixtureSeedResearch([row]), row);

async function startRun(page: Page, panel: Locator) {
  await panel.getByLabel('Question').fill('How are coral reefs restored?');
  await panel.getByLabel('Question').press('Enter');
  await expect.poll(() => page.evaluate(() => (window as any).fixtureEventCount('research-answer'))).toBeGreaterThan(0);
}

async function openSaved(page: Page, extra: Record<string, unknown> = {}) {
  await seed(page, saved(extra));
  await press(page);
  await popup(page).getByRole('button', { name: /^How are coral reefs restored/ }).click();
  await expect(popup(page).getByRole('heading', { name: 'How are coral reefs restored?' })).toBeVisible();
  // Wait for the vertically centered dialog panel's height transition to settle
  // so immediate clicks do not land between moving mousedown and mouseup coordinates.
  await popup(page).locator('.research-dialog__panel').evaluate(async (el) => {
    const running = () => el.getAnimations({ subtree: false }).filter((a) => a.playState === 'running');
    const initial = running();
    if (initial.length > 0) {
      await Promise.allSettled(initial.map((a) => a.finished));
    }
    const nextFrame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    let prev = el.getBoundingClientRect().height;
    let stableFrames = 0;
    const deadline = performance.now() + 2000;
    while (stableFrames < 2 && performance.now() < deadline) {
      await nextFrame();
      const active = running();
      if (active.length > 0) {
        stableFrames = 0;
        await Promise.allSettled(active.map((a) => a.finished));
        prev = el.getBoundingClientRect().height;
        continue;
      }
      const next = el.getBoundingClientRect().height;
      stableFrames = next === prev ? stableFrames + 1 : 0;
      prev = next;
    }
  });
}

// --- Where each button goes --------------------------------------------------

for (const [name, query, visible] of [
  ['notes', '?view=editor', '[data-workspace-pane="editor"]'],
  ['graph', '?view=graph', '[data-workspace-pane="graph"]'],
  ['topics', '?view=topics', '[data-workspace-pane="topics"]'],
  ['split', '?view=split', '[data-workspace-pane="graph"]'],
  ['the notebook library', '?view=notebook', '.notebook-library'],
] as const) {
  test(`Sidebar Research from ${name} opens a popup and leaves the view alone`, async ({ page }) => {
    await boot(page, query);
    await expect(page.locator(visible).first()).toBeVisible();
    await press(page, 'Deep');

    await expect(popup(page)).toBeVisible();
    await expect(popup(page)).toHaveAttribute('aria-modal', 'true');
    await expect(popup(page).getByRole('radio', { name: 'Deep' })).toBeChecked();
    await expect(sheet(page)).toHaveCount(0);
    await expect(page.locator(visible).first()).toBeVisible();
    await expect(page.getByRole('button', { name: 'Back to notebooks' })).toHaveCount(0);

    await page.keyboard.press('Escape');
    await expect(popup(page)).toBeHidden();
    await expect(page.locator(visible).first()).toBeVisible();
    await expect(trigger(page)).toBeFocused();
  });
}

test('with a notebook open both buttons use the side sheet, and pressing again starts nothing', async ({ page }) => {
  await boot(page, '?view=notebook&source-chooser');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await press(page);
  await expect(sheet(page)).toBeVisible();
  await expect(popup(page)).toHaveCount(0);

  // Nothing has started: a second press may change the depth.
  const panel = sheet(page).getByRole('region', { name: 'Research', exact: true });
  await panel.getByLabel('Question').fill('Kept while switching');
  await press(page, 'Deep');
  await expect(panel.getByRole('radio', { name: 'Deep' })).toBeChecked();
  await expect(panel.getByLabel('Question')).toHaveValue('Kept while switching');

  await startRun(page, panel);
  await press(page, 'Quick');
  await expect(panel.getByRole('heading', { name: 'How are coral reefs restored?' })).toBeVisible();
  expect(await calls(page, 'research_start')).toHaveLength(1);

  await panel.getByRole('button', { name: 'Close research' }).click();
  await expect(sheet(page)).toHaveCount(0);
  await page.getByRole('region', { name: 'Study Notebook' }).getByRole('button', { name: 'Research', exact: true }).click();
  await page.getByRole('menu', { name: 'Research options' }).getByRole('menuitem', { name: 'Quick research' }).click();
  await expect(sheet(page)).toBeVisible();
  await expect(popup(page)).toHaveCount(0);
});

test('a second press on the popup changes only the depth, and only before a run', async ({ page }) => {
  await boot(page);
  await press(page);
  await popup(page).getByLabel('Question').fill('Typed and kept');
  await page.keyboard.press('Escape');
  await expect(popup(page)).toBeHidden();

  await press(page, 'Deep');
  await expect(popup(page).getByRole('radio', { name: 'Deep' })).toBeChecked();
  await expect(popup(page).getByLabel('Question')).toHaveValue('Typed and kept');

  await startRun(page, popup(page));
  await page.keyboard.press('Escape');
  await press(page, 'Quick');
  await expect(popup(page).getByRole('heading', { name: 'How are coral reefs restored?' })).toBeVisible();
  const starts = await calls(page, 'research_start');
  expect(starts).toHaveLength(1);
  expect(starts[0].args).toMatchObject({ depth: 'deep', includeWeb: true, useSources: false });
  expect(starts[0].args.collectionId).toBeUndefined();
});

// --- The run outlives the popup ----------------------------------------------

test('closing the popup during a run keeps it going and keeps its text', async ({ page }) => {
  await boot(page);
  await press(page);
  const panel = popup(page);
  await startRun(page, panel);
  await emit(page, 'research-answer', { text: 'Half an answer.', done: false });
  await panel.getByRole('button', { name: 'Close research' }).click();
  await expect(panel).toBeHidden();

  await emit(page, 'research-answer', { text: 'Half an answer. More arrived while closed.', done: false });
  await press(page);
  await expect(panel.getByText('More arrived while closed.')).toBeVisible();
  expect(await calls(page, 'research_cancel')).toHaveLength(0);
  expect(await calls(page, 'research_start')).toHaveLength(1);

  await panel.getByRole('button', { name: 'Stop' }).click();
  await expect(panel.getByText('Stopped. What was found so far is kept.')).toBeVisible();
  expect(await calls(page, 'research_cancel')).toHaveLength(1);
});

test('changing the vault closes the popup and drops its state', async ({ page }) => {
  await boot(page, '?view=editor&vault-switch');
  await press(page);
  await popup(page).getByLabel('Question').fill('About the first vault');
  await page.keyboard.press('Escape');

  await page.locator('.sidebar').getByRole('button', { name: /vault/i }).first().click();
  await expect.poll(async () => (await calls(page, 'select_folder')).length).toBeGreaterThan(0);
  await expect(popup(page)).toHaveCount(0);
  await press(page);
  await expect(popup(page).getByLabel('Question')).toHaveValue('');
});

// --- Saving ------------------------------------------------------------------

test('selected sources are saved as notes once, and the saved note opens', async ({ page }) => {
  await boot(page, '?view=graph');
  await openSaved(page);
  const panel = popup(page);

  await panel.getByRole('button', { name: /^Show all/ }).click();
  await panel.getByRole('checkbox', { name: 'Select Reef study 1' }).check();
  const save = panel.getByRole('button', { name: 'Save as notes' });
  await expect(save).toHaveClass(/research-primary/);
  await expect(panel.getByRole('button', { name: 'Save to notebook' })).not.toHaveClass(/research-primary/);
  const before = (await calls(page, 'get_vault_tree_snapshot')).length;
  await save.click();
  await expect(panel.getByText(/Saved 1 note to Researched Sources\//)).toBeVisible();
  await expect(save).toBeDisabled();
  expect(await calls(page, 'research_create_notes')).toHaveLength(1);
  await expect.poll(async () => (await calls(page, 'get_vault_tree_snapshot')).length).toBeGreaterThan(before);

  await panel.getByRole('button', { name: 'Open note' }).click();
  await expect(panel).toBeHidden();
  await expect(page.locator('[data-workspace-pane="editor"]')).toContainText('Saved from research.');
});

const shortfall = (page: Page, value: unknown) => page.evaluate((value) => { (window as any).fixtureShortfall = value; }, value);

test('a save says which pages hold only the excerpt or could not be read', async ({ page }) => {
  await boot(page);
  await openSaved(page, { candidates: [source(1), source(2), source(3), source(4)] });
  const panel = popup(page);
  await shortfall(page, { excerpts: 1, unreadKeys: ['web:4'] });
  await panel.getByRole('button', { name: /^Show all/ }).click();
  for (const n of [1, 2, 3, 4]) await panel.getByRole('checkbox', { name: `Select Reef study ${n}` }).check();
  await panel.getByRole('button', { name: 'Save as notes' }).click();
  await expect(panel.getByRole('status').filter({ hasText: 'Saved 3 notes' }))
    .toContainText(/Saved 3 notes to Researched Sources\/[^.]+\. 1 holds only the search excerpt\. 1 page could not be read\./);
  // The unread page can be tried again.
  await expect(panel.getByRole('button', { name: 'Save as notes' })).toBeEnabled();
});

test('a save with nothing readable claims no success', async ({ page }) => {
  await boot(page);
  await openSaved(page);
  const panel = popup(page);
  await shortfall(page, { excerpts: 0, unreadKeys: ['web:1'] });
  await panel.getByRole('button', { name: /^Show all/ }).click();
  await panel.getByRole('checkbox', { name: 'Select Reef study 1' }).check();
  await panel.getByRole('button', { name: 'Save as notes' }).click();
  await expect(panel.getByRole('alert')).toHaveText('1 page could not be read. No note was saved.');
  await expect(panel.getByText(/Saved \d/)).toHaveCount(0);
  await expect(panel.getByRole('button', { name: 'Open note' })).toHaveCount(0);
  await expect(panel.getByRole('button', { name: 'Save as notes' })).toBeEnabled();
});

test('a page that cannot be read is not added by its address', async ({ page }) => {
  await boot(page, '?view=editor&empty');
  await press(page);
  const panel = popup(page);
  await panel.getByLabel('More', { exact: true }).click();
  await page.getByRole('menuitem', { name: 'Add a URL' }).click();
  await panel.getByLabel('Source URL').fill('https://example.org/walled');
  await panel.getByRole('button', { name: 'Add URL', exact: true }).click();
  await expect(panel.getByRole('alert')).toHaveText('Could not add URL. The site did not let Prism read this page.');
  await expect(panel.getByText(/Saved the page/)).toHaveCount(0);
});

test('the answer is saved as a note once', async ({ page }) => {

  await boot(page);
  await openSaved(page);
  const panel = popup(page);
  const save = panel.getByRole('button', { name: 'Save as note', exact: true });
  await expect(save).toHaveClass(/research-primary/);
  await save.click();
  await expect.poll(async () => (await calls(page, 'research_save_report')).length).toBe(1);
  await expect(panel.getByRole('status').filter({ hasText: 'Saved to Researched Sources/Report.md.' })).toBeVisible();
  await expect(save).toBeDisabled();
  await page.keyboard.press('Escape');
  await press(page);
  await expect(save).toBeDisabled();
  expect(await calls(page, 'research_save_report')).toHaveLength(1);
  await panel.getByRole('button', { name: 'Open note' }).click();
  await expect(panel).toBeHidden();
  await expect(page.locator('[data-workspace-pane="editor"]')).toContainText('Saved from research.');
});

test('a URL is saved straight into the vault, and the same page is not saved twice', async ({ page }) => {
  await boot(page, '?view=editor&empty');
  await press(page);
  const panel = popup(page);
  await expect(panel.getByText('Sources', { exact: true })).toHaveCount(0);

  const addUrl = async (url: string) => {
    if (!(await panel.getByLabel('Source URL').isVisible())) {
      await panel.getByLabel('More', { exact: true }).click();
      await page.getByRole('menuitem', { name: 'Add a URL' }).click();
    }
    await panel.getByLabel('Source URL').fill(url);
    await panel.getByRole('button', { name: 'Add URL', exact: true }).click();
  };
  await addUrl('https://example.org/reef');
  await expect(panel.getByText('Saved the page to Researched Sources/Saved page 1.md.')).toBeVisible();
  await addUrl('https://example.org/reef');
  await expect(panel.getByText('This page is already saved as Researched Sources/Saved page 1.md.')).toBeVisible();
  await addUrl('http://127.0.0.1/secret');
  await expect(panel.getByRole('alert')).toContainText('Could not add URL. Blocked non-public address');
  expect(await calls(page, 'research_add_url')).toHaveLength(0);

  await addUrl('https://example.org/reef');
  await panel.getByRole('button', { name: 'Open note' }).click();
  await expect(panel).toBeHidden();
  await expect(page.locator('[data-workspace-pane="editor"]')).toContainText('Saved from research.');
});

// --- Focus and Escape --------------------------------------------------------

test('focus stays inside, and Escape closes the inner menu and card first', async ({ page }) => {
  await boot(page);
  await openSaved(page);
  const panel = popup(page);
  const inside = () => page.evaluate(() => !!document.activeElement?.closest('dialog.research-dialog'));

  for (let i = 0; i < 25; i++) {
    await page.keyboard.press(i % 5 === 4 ? 'Shift+Tab' : 'Tab');
    expect(await inside()).toBe(true);
  }

  await panel.getByLabel('More', { exact: true }).click();
  await expect(page.getByRole('menuitem', { name: 'Add a URL' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menuitem', { name: 'Add a URL' })).toHaveCount(0);
  await expect(panel).toBeVisible();

  await panel.getByRole('button', { name: 'Source 1' }).first().focus();
  const card = page.getByRole('dialog', { name: 'Source 1' });
  await expect(card).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(card).toHaveCount(0);
  await expect(panel).toBeVisible();

  // A card opened by the pointer while the focus is elsewhere.
  await panel.getByRole('heading', { name: 'How are coral reefs restored?' }).focus();
  await panel.getByRole('button', { name: 'Source 2' }).first().hover();
  await expect(page.getByRole('dialog', { name: 'Source 2' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: 'Source 2' })).toHaveCount(0);
  await expect(panel).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();
  await expect(trigger(page)).toBeFocused();
});

test('a click outside closes the popup', async ({ page }) => {
  await boot(page);
  await press(page);
  await expect(popup(page)).toBeVisible();
  await page.mouse.click(8, 500);
  await expect(popup(page)).toBeHidden();
  await expect(trigger(page)).toBeFocused();
});

// --- States ------------------------------------------------------------------

test('no results, a failed run and a missing model read sensibly', async ({ page }) => {
  await boot(page);
  await openSaved(page, { candidates: [], answer: '', answerState: 'none' });
  const panel = popup(page);
  await expect(panel.getByText('No sources found. Try a broader question.')).toBeVisible();

  await panel.getByRole('button', { name: 'New research' }).click();
  await startRun(page, panel);
  await page.evaluate(() => (window as any).fixtureResearchPatch('ses1', { status: 'failed', phase: 'failed', error: 'No AI model is set up.' }));
  await emit(page, 'research-phase', { phase: 'failed', progress: 1 });
  await expect(panel.getByRole('alert')).toContainText('No AI model is set up.');
  await panel.getByRole('button', { name: 'Open AI settings' }).click();
  await expect(panel).toBeHidden();
  await expect(page.locator('.settings-page-overlay')).toBeVisible();
});

test('the popup is only as tall as its content until results arrive, then grows to full height', async ({ page }) => {
  await boot(page);
  await press(page);
  const dialog = popup(page);
  const panel = dialog.locator('.research-dialog__panel');
  const height = async () => Math.round((await panel.boundingBox())!.height);
  const headerTop = () => dialog.locator('.research-head').evaluate((head) => {
    const box = head.getBoundingClientRect();
    const frame = head.closest('.research-dialog__panel')!.getBoundingClientRect();
    return Math.round(box.top - frame.top);
  });
  const full = Math.round(Math.min(960 * 0.86, 900));

  const idle = await height();
  expect(idle).toBeGreaterThanOrEqual(300);
  expect(idle).toBeLessThan(full - 200);
  expect(await headerTop()).toBeLessThanOrEqual(2);

  await startRun(page, dialog);
  await emit(page, 'research-answer', { text: 'Outplanting nursery corals works best [1].\n\n'.repeat(8), done: false });
  await expect.poll(height).toBeGreaterThan(idle + 40);
  const grown = await height();
  expect(grown).toBeLessThan(full - 20);
  expect(await headerTop()).toBeLessThanOrEqual(2);

  await emit(page, 'research-answer', { text: 'Outplanting nursery corals works best [1].\n\n'.repeat(40), done: true });
  await expect.poll(height).toBe(full);
  expect(await headerTop()).toBeLessThanOrEqual(2);
  expect(await panel.evaluate((node) => getComputedStyle(node).transitionProperty)).toContain('height');
});

test('a narrow window with a long title has no sideways scroll and does not jump', async ({ page }) => {
  await boot(page);
  const long = `${'A very long research title without any mercy '.repeat(5)}${'x'.repeat(120)}`;
  await openSaved(page, { candidates: [source(1, { title: long })] });
  // At this width the sidebar is a rail, so the popup is opened first.
  await page.setViewportSize({ width: 640, height: 700 });
  const panel = popup(page);
  const box = () => panel.locator('.research-dialog__panel').boundingBox();
  const headTop = () => panel.locator('.research-head').evaluate((head) => {
    const rect = head.getBoundingClientRect();
    return Math.round(rect.top - head.closest('.research-dialog__panel')!.getBoundingClientRect().top);
  });
  const before = (await box())!;
  const topBefore = await headTop();
  await panel.getByRole('button', { name: /^Show (all|the) / }).click();
  const after = (await box())!;
  // More sources make the panel taller; its width, its place across the
  // window and the header pinned to its top stay where they were.
  expect(after.x).toBeCloseTo(before.x, 1);
  expect(after.width).toBeCloseTo(before.width, 1);
  expect(after.y).toBeGreaterThanOrEqual(0);
  expect(after.y + after.height).toBeLessThanOrEqual(700);
  expect(await headTop()).toBe(topBefore);
  expect(after.x).toBeGreaterThanOrEqual(0);
  expect(after.x + after.width).toBeLessThanOrEqual(640);
  expect(await panel.locator('.research-dialog__panel').evaluate((node) => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(0);
});

test('popup header and textarea use symmetric, compact left and right padding', async ({ page }) => {
  await boot(page);
  await press(page);
  const dialog = popup(page);
  await expect(dialog).toBeVisible();

  const gaps = await dialog.evaluate((root) => {
    const panel = root.querySelector('.research-dialog__panel')!.getBoundingClientRect();
    const head = root.querySelector('.research-head')!.getBoundingClientRect();
    const textarea = root.querySelector('.research-ask textarea')!.getBoundingClientRect();
    return {
      head: { leftGap: head.left - panel.left, rightGap: panel.right - head.right },
      textarea: { leftGap: textarea.left - panel.left, rightGap: panel.right - textarea.right },
    };
  });

  for (const part of [gaps.head, gaps.textarea]) {
    expect(part.leftGap).toBeGreaterThanOrEqual(20);
    expect(part.leftGap).toBeLessThanOrEqual(32);
    expect(part.rightGap).toBeGreaterThanOrEqual(20);
    expect(part.rightGap).toBeLessThanOrEqual(32);
    expect(Math.abs(part.leftGap - part.rightGap)).toBeLessThanOrEqual(2);
  }
});
