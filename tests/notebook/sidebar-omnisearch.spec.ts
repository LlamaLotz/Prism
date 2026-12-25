import { test, expect } from '@playwright/test';

const lastSearchQuery = (page: import('@playwright/test').Page) =>
  page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
    return calls.at(-1)?.args?.query ?? null;
  });

test('Instant Sidebar Omnisearch shows match context, jumps to blockId and runs hybrid trace on Enter', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });

  const input = page.getByLabel('Search notes');
  const contextLine = page.locator('[data-search-result] .sidebar-search-result__context');

  // Live typing uses the fast lexical mode.
  await input.fill('alias');
  await expect(page.locator('[data-search-result][data-match-kind="alias"]')).toBeVisible();
  await expect(contextLine.first()).toHaveText('Alias: Field notes Alias');
  await expect.poll(async () => (await lastSearchQuery(page))?.mode).toBe('lexical');
  expect(await lastSearchQuery(page)).toMatchObject({ text: 'alias', tag: null, mode: 'lexical', traceId: null });

  // Heading matches carry the heading breadcrumb with §.
  await input.fill('heading');
  const headingRow = page.locator('[data-search-result][data-match-kind="heading"]');
  await expect(headingRow).toBeVisible();
  await expect(headingRow.locator('.sidebar-search-result__context')).toHaveText('§ Field notes > Methods');

  // Content matches show their snippet.
  await input.fill('content');
  const contentRow = page.locator('[data-search-result][data-match-kind="content"]');
  await expect(contentRow).toBeVisible();
  await expect(contentRow.locator('.sidebar-search-result__context')).toHaveText('Content excerpt');

  // Tag matches show @tag and retain tag metadata.
  await input.fill('@research');
  const tagRow = page.locator('[data-search-result][data-match-kind="tag"]').first();
  await expect(tagRow).toBeVisible();
  await expect(tagRow.locator('.sidebar-search-result__context')).toHaveText('@research');

  // Block matches show ^blockId + snippet and clicking jumps to that block.
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = '# Loose\n\nIntro paragraph with a block marker ^b1\n';
  });
  await input.fill('block');
  const blockRow = page.locator('[data-search-result][data-match-kind="block"]');
  await expect(blockRow).toContainText('Loose');
  await expect(blockRow.locator('.sidebar-search-result__context')).toHaveText('^b1 · Block excerpt');
  await blockRow.click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await expect(page.locator('.cm-line.block-highlight')).toContainText('^b1');

  // Enter triggers the full hybrid search with a traceId.
  await input.fill('loose');
  await expect(page.locator('[data-search-result][data-match-kind="title"]')).toBeVisible();
  await input.press('Enter');
  await expect.poll(async () => (await lastSearchQuery(page))?.mode).toBe('hybrid');
  expect(await lastSearchQuery(page)).toMatchObject({ text: 'loose', tag: null, mode: 'hybrid' });
  expect((await lastSearchQuery(page))?.traceId).toBeTruthy();

  expect(errors).toEqual([]);
});

test('Show in graph is conditional on finished non-empty results and the # Tags pill stays gone', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const input = page.getByLabel('Search notes');
  const showInGraph = page.getByRole('button', { name: 'Show in graph', exact: true });

  // Removed permanently.
  await expect(page.locator('[data-sidebar-tag-filters]')).toHaveCount(0);
  await expect(page.locator('.sidebar-tag-toggle')).toHaveCount(0);
  await expect(page.locator('.sidebar-tag-chip')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Tags', exact: true })).toHaveCount(0);

  // Empty, zero-result and loading states never show Show in graph.
  await expect(showInGraph).toHaveCount(0);
  await input.fill('zzzz-no-such-note');
  await expect(page.getByText('No notes match your search.')).toBeVisible();
  await expect(showInGraph).toHaveCount(0);
  await input.fill('');
  await expect(showInGraph).toHaveCount(0);

  // Results make it appear with full contrast, and a tag click opens Graph on the topic cluster.
  await input.fill('@research');
  await expect(showInGraph).toBeVisible();
  expect(await showInGraph.evaluate((el) => getComputedStyle(el).opacity)).toBe('1');
  await showInGraph.click();
  await expect(page.locator('[data-region="graph"]')).toBeVisible();
  await expect(page.locator('[data-graph-focus-chip]')).toContainText('@research');
  await page.locator('[data-region="graph"]').getByRole('button', { name: 'Show graph layers' }).click();
  await expect(page.locator('[data-region="graph"]').getByRole('checkbox', { name: 'Topics', exact: true })).toBeChecked();
  expect(errors).toEqual([]);
});
