import { test, expect, type Locator, type Page } from '@playwright/test';

const NOTEBOOK = '/tests/notebook/study-harness.html';

const relevance = { lexical: 0.5, domain: 0.5, freshness: 0.5, graphProximity: 0, finalScore: 0.5 };
const source = (n: number, extra: Record<string, unknown> = {}) => ({
  key: `web:${n}`, n, title: `Reef study ${n}`, url: `https://site${n}.example.org/reef`, domain: `site${n}.example.org`,
  snippet: `Snippet ${n}`, extractedChars: 900, relevance, duplicateOf: null, why: '',
  publishedAt: '2026-03-04', passages: [`Passage ${n} about coral restoration.`], cited: n < 3, fullText: true, ...extra,
});

const ANSWER = [
  'Outplanting nursery corals works best when heat-tolerant stock is used [1].',
  'Survival reached 66% after two years [2]. Costs vary widely [1][2].',
  '| Method | Cost |\n| --- | --- |\n| Nursery | high |\n| Larvae | low |',
].join('\n\n');

const saved = (id: string, extra: Record<string, unknown> = {}) => ({
  sessionId: id, jobId: `job-${id}`, query: 'How are coral reefs restored?', depth: 'discover', includeWeb: true,
  useSources: false, collectionId: 'c1', status: 'done', phase: 'done', progress: 1, addedKeys: [], error: null,
  created: 1_790_000_000, candidates: [source(1), source(2), source(3)], answer: ANSWER, answerState: 'done',
  answerError: null, queries: ['coral reef restoration 2026'], notices: [], followUpOf: null, unchecked: [],
  stats: { found: 84, sites: 30, read: 6, cited: 2, seconds: 12 }, followUps: ['What does it cost per hectare?'], ...extra,
});

test.beforeEach(async ({ page }) => {
  page.on('pageerror', (error) => { throw error; });
});

async function openPanel(page: Page, seed: unknown[] = [], suffix = ''): Promise<Locator> {
  await page.goto(NOTEBOOK + suffix);
  await page.evaluate((rows) => (window as any).fixtureSeedResearch(rows), seed);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await page.getByRole('button', { name: 'Research', exact: true }).click();
  await page.getByRole('menu', { name: 'Research options' }).getByRole('menuitem', { name: 'Quick research' }).click();
  return page.getByRole('region', { name: 'Research', exact: true });
}

const emit = (page: Page, event: string, payload: Record<string, unknown>, run = 1) => page.evaluate(
  ([event, payload]) => (window as any).fixtureEmit(event, payload),
  [event, { jobId: `job${run}`, sessionId: `ses${run}`, ...payload }] as const,
);
const patch = (page: Page, id: string, change: Record<string, unknown>) =>
  page.evaluate(([id, change]) => (window as any).fixtureResearchPatch(id, change), [id, change] as const);
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).fixtureCalls.filter((call: any) => call.command === command), command);

async function startRun(page: Page, panel: Locator) {
  await panel.getByLabel('Question').fill('How are coral reefs restored?');
  await panel.getByLabel('Question').press('Enter');
  await expect.poll(() => page.evaluate(() => (window as any).fixtureEventCount('research-answer'))).toBeGreaterThan(0);
}

test('the answer streams with citations, a card by mouse and keyboard, and the source in the list', async ({ page }) => {
  const panel = await openPanel(page);
  await startRun(page, panel);
  await expect(panel.getByRole('heading', { name: 'How are coral reefs restored?' })).toBeFocused();

  await emit(page, 'research-activity', { queries: ['a', 'b', 'c'], stats: { found: 84, sites: 30, read: 6, cited: 0, seconds: 3 }, notices: ['Exa is busy; used Parallel only.'] });
  await emit(page, 'research-phase', { phase: 'searching', progress: 0.2, detail: 'Waiting for Google\u2019s limit, 12 s' });
  await expect(panel.getByRole('status')).toHaveText('Searching 3 queries. Waiting for Google\u2019s limit, 12 s');
  await expect(panel.getByText('84 pages found from 30 sites')).toBeVisible();
  await expect(panel.getByText('Exa is busy; used Parallel only.')).toBeVisible();
  await panel.getByText('3 searches made').click();
  await expect(panel.getByRole('listitem').filter({ hasText: /^b$/ })).toBeVisible();

  await emit(page, 'research-candidates', { candidates: [source(1), source(2)] });
  await emit(page, 'research-phase', { phase: 'writing', progress: 0.8 });
  await emit(page, 'research-answer', { text: 'Outplanting works [1', done: false });
  await expect(panel.getByText('Outplanting works')).toHaveText('Outplanting works');
  await emit(page, 'research-answer', { text: ANSWER, done: false });
  await expect(panel.getByRole('table')).toBeVisible();

  await patch(page, 'ses1', { ...saved('ses1'), jobId: 'job1' });
  await emit(page, 'research-answer', { text: ANSWER, done: true });
  await emit(page, 'research-phase', { phase: 'done', progress: 1 });
  await expect(panel.getByRole('status')).toHaveText('Done');

  const cite = panel.getByRole('button', { name: 'Source 2' }).first();
  await cite.hover();
  const card = page.getByRole('dialog', { name: 'Source 2' });
  await expect(card.getByText('Passage 2 about coral restoration.')).toBeVisible();
  await expect(card.getByText('site2.example.org', { exact: false })).toBeVisible();
  await expect(card.getByRole('link', { name: 'Open page' })).toHaveAttribute('href', 'https://site2.example.org/reef');
  await page.mouse.move(2, 2);
  await expect(card).toHaveCount(0);

  await cite.focus();
  await expect(card).toBeVisible();
  await page.keyboard.press('Tab');
  await expect(card.getByRole('link', { name: 'Open page' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(card).toHaveCount(0);
  await expect(cite).toBeFocused();

  // Enter opens the source in the list; the panel stays open.
  await page.keyboard.press('Enter');
  await expect(panel.locator('.research-source[data-key="web:2"]')).toBeFocused();
  await expect(panel).toBeVisible();
});

test('several candidate events never move a source already shown', async ({ page }) => {
  const panel = await openPanel(page);
  await startRun(page, panel);
  await emit(page, 'research-candidates', { candidates: [source(5, { n: null }), source(9, { n: null })] });
  await panel.getByRole('button', { name: 'Show all 2 sources' }).click();
  const titles = panel.locator('.research-source__title');
  await expect(titles).toHaveText(['Reef study 5', 'Reef study 9']);
  await panel.getByRole('checkbox', { name: 'Select Reef study 9' }).check();

  await emit(page, 'research-candidates', { candidates: [source(2), source(9), source(1), source(5)] });
  await expect(titles).toHaveText(['Reef study 5', 'Reef study 9', 'Reef study 1', 'Reef study 2']);
  await expect(panel.getByRole('checkbox', { name: 'Select Reef study 9' })).toBeChecked();
});

test('a number missing from its sources is underlined and explained', async ({ page }) => {
  const from = ANSWER.indexOf('Survival');
  const to = ANSWER.indexOf('[2].') + 4;
  const panel = await openPanel(page, [saved('old', { unchecked: [[from, to]] })]);
  await panel.getByRole('button', { name: /How are coral reefs restored/ }).first().click();

  const marked = panel.locator('.research-answer span[title="This number was not found in the cited source."]');
  await expect(marked.first()).toContainText('Survival reached 66% after two years');
  await expect(panel.locator('.research-answer p').filter({ hasText: 'Outplanting' }).locator('[title]')).toHaveCount(0);
  await expect(marked.getByRole('button', { name: 'Source 2' })).toHaveCount(1);
});

test('a saved session reopens, can be copied, saved as a note and followed up', async ({ page }) => {
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
  const panel = await openPanel(page, [saved('old')]);
  const history = panel.getByRole('region', { name: 'Recent research' });
  await expect(history.getByText('84 pages found', { exact: false })).toBeVisible();
  await history.getByRole('button', { name: /^How are coral reefs restored/ }).click();
  await expect(panel.getByRole('table')).toBeVisible();
  await expect(panel.getByText('6 pages read in full', { exact: false })).toBeVisible();

  await panel.getByRole('button', { name: 'Copy' }).click();
  await expect(panel.getByText('Copied the answer with its sources.')).toBeVisible();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied).toContain('[2] Reef study 2 - https://site2.example.org/reef');

  await page.evaluate(() => window.addEventListener('prism-open-citation', (event) => { (window as any).opened = (event as CustomEvent).detail; }));
  await panel.getByRole('button', { name: 'Save as note' }).click();
  await expect(panel.getByText('Saved to Research/Coral reefs.md.')).toBeVisible();
  await panel.getByRole('button', { name: 'Open note' }).click();
  expect(await page.evaluate(() => (window as any).opened)).toEqual({ path: 'Research/Coral reefs.md' });
  expect(await calls(page, 'research_save_report')).toEqual([{ command: 'research_save_report', args: { vaultPath: '/vault', sessionId: 'old' } }]);

  await panel.getByRole('button', { name: 'What does it cost per hectare?' }).click();
  await expect(panel.getByRole('heading', { name: 'What does it cost per hectare?' })).toBeVisible();
  const [start] = await calls(page, 'research_start');
  expect(start.args).toMatchObject({ followUpOf: 'old', query: 'What does it cost per hectare?' });
  const earlier = panel.locator('details.research-earlier');
  await expect(earlier.getByRole('table')).toHaveCount(0);
  await earlier.getByText('How are coral reefs restored?').click();
  await expect(earlier.getByRole('table')).toBeVisible();
});

test('reopening the panel during a run picks the run up again', async ({ page }) => {
  const panel = await openPanel(page);
  await startRun(page, panel);
  await panel.getByRole('button', { name: 'Close research' }).click();
  await patch(page, 'ses1', { candidates: [source(1)], answer: 'Half an answer [1].', answerState: 'writing', phase: 'writing', created: 1_790_000_000 });

  await page.getByRole('button', { name: 'Research', exact: true }).click();
  await page.getByRole('menu', { name: 'Research options' }).getByRole('menuitem', { name: 'Quick research' }).click();
  await expect(panel.getByRole('status')).toHaveText('Writing the answer');
  await expect(panel.getByText('Half an answer')).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as any).fixtureEventCount('research-answer'))).toBeGreaterThan(0);
  await emit(page, 'research-answer', { text: 'Half an answer [1]. And the rest.', done: false });
  await expect(panel.getByText('And the rest.')).toBeVisible();
});

test('a failed answer keeps the sources, and an old session opens without one', async ({ page }) => {
  const old = saved('older', { query: 'An old question', created: 1_700_000_000 }) as Record<string, unknown>;
  for (const field of ['answer', 'answerState', 'answerError', 'queries', 'stats', 'followUps', 'notices', 'followUpOf', 'unchecked']) delete old[field];
  const failed = saved('failed', { answer: '', answerState: 'failed', answerError: 'No AI model is set up.', followUps: [] });
  const panel = await openPanel(page, [old, failed]);

  await panel.getByRole('button', { name: /^How are coral reefs restored/ }).first().click();
  await expect(panel.getByRole('alert')).toContainText('The answer could not be written. No AI model is set up.');
  await expect(panel.getByRole('button', { name: 'Open AI settings' })).toBeVisible();
  await expect(panel.getByRole('checkbox', { name: 'Select Reef study 1' })).toBeVisible();

  await panel.getByRole('button', { name: 'New research' }).click();
  await panel.getByRole('button', { name: /^An old question/ }).click();
  await expect(panel.getByText('This research was saved without an answer.')).toBeVisible();
  await expect(panel.getByRole('checkbox', { name: 'Select Reef study 3' })).toBeVisible();
});

test('the view follows the answer only while the reader is at the end', async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 600 });
  const panel = await openPanel(page);
  await startRun(page, panel);
  const text = (lines: number) => Array.from({ length: lines }, (_, i) => `Paragraph ${i + 1} of the answer.`).join('\n\n');
  const sheet = page.locator('.study-research-sheet__panel');
  const fromEnd = () => sheet.evaluate((node) => node.scrollHeight - node.scrollTop - node.clientHeight);
  await emit(page, 'research-phase', { phase: 'writing', progress: 0.8 });
  await emit(page, 'research-answer', { text: text(5), done: false });
  await expect(panel.getByText('Paragraph 5 of')).toBeVisible();
  await emit(page, 'research-answer', { text: text(40), done: false });
  await expect(panel.getByText('Paragraph 40 of')).toBeInViewport();
  await expect.poll(fromEnd).toBeLessThan(4);

  await sheet.evaluate((node) => { node.scrollTop = 0; });
  await emit(page, 'research-answer', { text: text(60), done: false });
  await expect(panel.getByText('Paragraph 60 of')).toBeAttached();
  expect(await sheet.evaluate((node) => node.scrollTop)).toBe(0);
});

test('research settings keep the Exa key out of the field and save the SearXNG address', async ({ page }) => {
  await page.goto('/tests/notebook/app-harness.html?view=notebook&theme=industrial&mode=dark');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await page.getByRole('region', { name: 'Study Notebook' }).getByRole('button', { name: 'Research', exact: true }).click();
  await page.getByRole('menu', { name: 'Research options' }).getByRole('menuitem', { name: 'Quick research' }).click();
  await page.getByRole('region', { name: 'Research', exact: true }).getByLabel('More', { exact: true }).click();
  await page.getByRole('menuitem', { name: 'Research settings' }).click();

  const settings = page.locator('.settings-page-overlay').getByRole('region', { name: 'Research', exact: true });
  await expect(settings.getByRole('heading', { name: 'Research', exact: true })).toBeFocused();
  await expect(settings.getByRole('heading', { name: 'Research', exact: true })).toBeInViewport();
  const key = settings.getByLabel('Exa key (optional)');
  await expect(key).toBeInViewport();
  await expect(key).toHaveAttribute('type', 'password');
  await key.fill('exa-test-key');
  await settings.getByRole('button', { name: 'Save key' }).click();
  await expect(key).toHaveValue('');
  await expect(settings.getByRole('button', { name: 'Remove key' })).toBeVisible();
  expect(await calls(page, 'research_set_search_key')).toEqual([{ command: 'research_set_search_key', args: { provider: 'exa', key: 'exa-test-key' } }]);

  await settings.getByLabel('SearXNG address (optional)').fill('https://search.example.org');
  await page.locator('.settings-page-overlay').getByRole('button', { name: 'Save', exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).fixtureCalls
    .some((call: any) => JSON.stringify(call.args ?? {}).includes('"researchSearxngUrl":"https://search.example.org"')))).toBe(true);
});

test('blocks of an answer are spaced, and excerpts show without Markdown', async ({ page }) => {
  const answer = 'Intro [1].\n\n- one\n- two\n\nAfter the list.\n\n## Heading\n\n- three\n\n| A | B |\n| - | - |\n| 1 | 2 |';
  const raw = '## 2. Picks\n| Pick | Battery |\n| --- | --- |\n| [A1](https://example.org/a1) | 10 h |';
  const panel = await openPanel(page, [saved('gaps', {
    answer, candidates: [source(1, { passages: [raw] })], stats: { found: 1, sites: 1, read: 0, cited: 1, seconds: 2 },
  })]);
  await panel.getByRole('button', { name: /^How are coral reefs restored/ }).first().click();
  await expect(panel.getByRole('table')).toBeVisible();
  await expect(panel.getByText('read in full', { exact: false })).toHaveCount(0);

  const gaps = await panel.locator('.research-answer').evaluate((root) => {
    const rects = Array.from(root.children).map((child) => child.getBoundingClientRect());
    return rects.slice(1).map((rect, i) => Math.round(rect.top - rects[i].bottom));
  });
  expect(gaps.length).toBe(5);
  for (const gap of gaps) expect(gap, JSON.stringify(gaps)).toBeGreaterThanOrEqual(12);

  const clean = '2. Picks Pick · Battery A1 · 10 h';
  await panel.getByRole('button', { name: 'Source 1' }).focus();
  await expect(page.getByRole('dialog', { name: 'Source 1' }).locator('blockquote')).toHaveText(clean);
  await page.keyboard.press('Escape');
  await panel.getByRole('button', { name: 'Show all 1 source' }).click();
  await expect(panel.locator('.research-source__line')).toHaveText(clean);
});

test('an answer links only to pages and mail; other links stay plain text', async ({ page }) => {
  const answer = 'Read [the paper](https://example.org/paper), [write to the team](mailto:team@example.org), '
    + 'not [the script](javascript:alert(1)), [a data page](data:text/html,hi) or [a local file](file:///C:/secret).';
  const panel = await openPanel(page, [saved('links', { answer, followUps: [] })]);
  await panel.getByRole('button', { name: /^How are coral reefs restored/ }).first().click();

  const links = panel.locator('.research-answer a');
  await expect(links).toHaveCount(2);
  await expect(links.nth(0)).toHaveAttribute('href', 'https://example.org/paper');
  await expect(links.nth(0)).toHaveAttribute('rel', 'noreferrer');
  await expect(links.nth(1)).toHaveAttribute('href', 'mailto:team@example.org');
  await expect(panel.locator('.research-answer')).toContainText('not the script, a data page or a local file.');
  for (const label of ['the script', 'a data page', 'a local file']) {
    await expect(panel.locator('.research-answer').getByRole('link', { name: label })).toHaveCount(0);
  }
  expect(await panel.locator('.research-answer').evaluate((root) => root.querySelectorAll('a[href^="javascript"], a[href^="data:"], a[href^="file:"]').length)).toBe(0);
});

for (const width of [320, 1100]) {
  test(`a long recent question stays clear of its menu at ${width} px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 });
    const panel = await openPanel(page, [saved('long', { query: 'Which restoration method gives the best survival per dollar '.repeat(4) })]);
    const row = panel.getByRole('region', { name: 'Recent research' }).getByRole('listitem');
    const text = (await row.locator('.research-history__open span').boundingBox())!;
    const menu = (await row.getByLabel(/^Actions for/).boundingBox())!;
    expect(menu.x - (text.x + text.width)).toBeGreaterThanOrEqual(8);
    expect(await row.locator('.research-history__open span').evaluate((node) => node.scrollWidth > node.clientWidth)).toBe(true);
  });
}

test('tiles switch to the cited sources once the answer is done', async ({ page }) => {
  const panel = await openPanel(page);
  await startRun(page, panel);
  const rows = [1, 2, 3, 4, 5, 6].map((n) => source(n));
  const titles = panel.locator('.research-tile__title');
  await emit(page, 'research-candidates', { candidates: rows });
  await emit(page, 'research-phase', { phase: 'writing', progress: 0.8 });
  await emit(page, 'research-answer', { text: 'First [6]. Then [5].', done: false });
  await expect(titles).toHaveText(['Reef study 1', 'Reef study 2', 'Reef study 3', 'Reef study 4']);
  await patch(page, 'ses1', { ...saved('ses1', { candidates: rows, answer: 'First [6]. Then [5].' }), jobId: 'job1' });
  await emit(page, 'research-phase', { phase: 'done', progress: 1 });
  await expect(titles).toHaveText(['Reef study 6', 'Reef study 5', 'Reef study 1', 'Reef study 2']);
});

test('the finished list is the engine\u2019s, and what left it leaves the selection', async ({ page }) => {
  const panel = await openPanel(page);
  await startRun(page, panel);
  await emit(page, 'research-candidates', { candidates: [1, 2, 3].map((n) => source(n, { n: null })) });
  await panel.getByRole('button', { name: 'Show all 3 sources' }).click();
  await panel.getByRole('checkbox', { name: 'Select Reef study 1' }).check();
  await panel.getByRole('checkbox', { name: 'Select Reef study 2' }).check();

  await emit(page, 'research-candidates', { candidates: [source(3), source(2)] });
  await expect(panel.locator('.research-source__title')).toHaveText(['Reef study 2', 'Reef study 3']);
  await expect(panel.getByText('1 selected')).toBeVisible();

  const stats = { found: 90, sites: 40, read: 0, cited: 0, seconds: 5, kept: 2 };
  await patch(page, 'ses1', { ...saved('ses1', { candidates: [source(3), source(2)], answer: 'Yes [3].', stats }), jobId: 'job1' });
  await emit(page, 'research-phase', { phase: 'done', progress: 1 });
  await expect(panel.locator('.research-source__title')).toHaveText(['Reef study 3', 'Reef study 2']);
  await expect(panel.getByRole('checkbox', { name: 'Select Reef study 2' })).toBeChecked();
  await panel.getByRole('button', { name: 'Hide sources' }).click();
  await expect(panel.getByRole('button', { name: 'Show the 2 best sources' })).toBeVisible();
});

test('recent research is deleted only after confirming', async ({ page }) => {
  const panel = await openPanel(page, [saved('old')]);
  await panel.getByLabel('Actions for How are coral reefs restored?').click();
  await page.getByRole('menuitem', { name: 'Delete' }).click();
  await page.getByRole('button', { name: 'Delete research' }).click();
  await expect(panel.getByRole('region', { name: 'Recent research' })).toHaveCount(0);
  expect(await calls(page, 'research_delete')).toHaveLength(1);
});

test('the consent request names the destination', async ({ page }) => {
  const panel = await openPanel(page);
  await page.evaluate(() => (window as any).fixtureApprovals.push({ id: 'ap1', destination: 'Exa and Parallel', summary: '', kind: 'web' }));
  await startRun(page, panel);
  await expect(panel.getByText('Allow Prism to contact Exa and Parallel?')).toBeVisible();
});

test('120 sources stay filterable and scroll inside their list', async ({ page }) => {
  const many = Array.from({ length: 120 }, (_, i) => source(i + 1, { cited: i < 2 }));
  const panel = await openPanel(page, [saved('many', { candidates: many, stats: { found: 120, sites: 120, read: 1, cited: 2, seconds: 9 } })]);
  await panel.getByRole('button', { name: /^How are coral reefs restored/ }).first().click();
  await expect(panel.getByText('1 page read in full', { exact: false })).toBeVisible();
  await panel.getByRole('button', { name: 'Show all 120 sources' }).click();

  const list = panel.getByRole('list', { name: 'Research candidates' });
  await expect(list.locator('.research-source')).toHaveCount(120);
  expect(await list.evaluate((node) => node.scrollHeight > node.clientHeight && node.clientHeight <= 520)).toBe(true);
  await panel.getByRole('searchbox', { name: 'Filter sources' }).fill('study 117');
  await expect(list.locator('.research-source')).toHaveCount(1);
  await panel.getByRole('searchbox', { name: 'Filter sources' }).fill('');
  await panel.getByRole('checkbox', { name: 'Cited only' }).check();
  await expect(list.locator('.research-source')).toHaveCount(2);

  // A citation to a source the filter hides brings it back.
  await panel.getByRole('searchbox', { name: 'Filter sources' }).fill('study 117');
  await panel.getByRole('button', { name: 'Source 2' }).first().click();
  await expect(panel.locator('.research-source[data-key="web:2"]')).toBeFocused();
});

for (const theme of ['industrial', 'gloss']) {
  for (const mode of ['light', 'dark']) {
    test(`320 px without sideways scroll, ${theme} ${mode}`, async ({ page }) => {
      await page.setViewportSize({ width: 320, height: 800 });
      const long = saved('long', {
        query: 'Which restoration method gives the best survival per dollar across https://example.org/a-very-long-unbroken-address-that-cannot-wrap-anywhere?',
        candidates: [source(1, { title: 'Supercalifragilisticexpialidocious'.repeat(4) }), source(2), source(3)],
        notices: ['Exa is busy; used Parallel only.'],
      });
      const panel = await openPanel(page, [long], `?theme=${theme}&mode=${mode}`);
      await panel.getByRole('button', { name: /^Which restoration/ }).first().click();
      await panel.getByRole('button', { name: 'Show the 3 best sources' }).click();
      await panel.getByRole('checkbox', { name: 'Select Reef study 2' }).check();
      await panel.getByRole('button', { name: 'Details for Reef study 2' }).click();
      const overflow = await page.evaluate(() => {
        const sheet = document.querySelector('.study-research-sheet__panel') as HTMLElement;
        return sheet.scrollWidth - sheet.clientWidth;
      });
      expect(overflow).toBeLessThanOrEqual(0);

      // By a narrow column the citation shows its card first.
      await panel.getByRole('button', { name: 'Source 1' }).first().click();
      const card = page.getByRole('dialog', { name: 'Source 1' });
      await expect(card).toBeVisible();
      const box = (await card.boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(320);
    });
  }
}
