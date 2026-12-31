import { test, expect } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

test('Sidebar omnisearch parses @tag/#tag, runs lexical live search and conditional Show in graph', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);

  // Pure parser assertions (also cover normalizeVaultPath).
  const parsed = await page.evaluate(async () => {
    const { parseTagSearch, withTagSearch } = await import('/src/utils/tagSearch.ts');
    const { normalizeVaultPath } = await import('/src/types/index.ts');
    return {
      tagOnly: parseTagSearch('@physics'),
      mixed: parseTagSearch('#physics quantum mechanics'),
      plain: parseTagSearch('quantum mechanics'),
      build: withTagSearch('biology', 'cell membrane'),
      normalized: normalizeVaultPath('\\\\?\\C:\\Vaults\\Research\\'),
      unc: normalizeVaultPath('\\\\server\\share\\Vault\\'),
      verbatimUnc: normalizeVaultPath('\\\\?\\UNC\\server\\share\\Vault\\'),
    };
  });
  expect(parsed.tagOnly).toMatchObject({ text: '', tag: 'physics', tags: ['physics'] });
  expect(parsed.mixed).toMatchObject({ text: 'quantum mechanics', tag: 'physics' });
  expect(parsed.plain).toMatchObject({ text: 'quantum mechanics', tag: null });
  expect(parsed.build).toBe('@biology cell membrane');
  expect(parsed.normalized).toBe('c:/vaults/research');
  expect(parsed.unc).toBe(parsed.verbatimUnc);
  expect(parsed.unc).toBe('/server/share/vault');

  // The permanent # Tags pill/drawer is completely removed.
  await expect(page.locator('[data-sidebar-tag-filters]')).toHaveCount(0);
  await expect(page.locator('.sidebar-tag-chip')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Tags', exact: true })).toHaveCount(0);

  // Show in graph is not rendered while the search box is empty.
  const showInGraph = page.getByRole('button', { name: 'Show in graph', exact: true });
  await expect(showInGraph).toHaveCount(0);

  // Typing a tag token runs an instant lexical search (60ms debounce).
  await page.getByLabel('Search notes').fill('@research');
  await expect.poll(async () =>
    page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
      const last = calls.at(-1)?.args?.query;
      return last ? { text: last.text, tag: last.tag, mode: last.mode, traceId: last.traceId } : null;
    })
  ).toEqual({ text: '', tag: 'research', mode: 'lexical', traceId: null });

  // With >=1 match the full-contrast Show in graph action appears.
  await expect(showInGraph).toBeVisible();

  // Typing @tag / #tag tokens passes tag + remaining text to search_knowledge.
  await page.getByLabel('Search notes').fill('#physics quantum');
  await expect.poll(async () =>
    page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
      const last = calls.at(-1)?.args?.query;
      return last ? { text: last.text, tag: last.tag, mode: last.mode } : null;
    })
  ).toEqual({ text: 'quantum', tag: 'physics', mode: 'lexical' });

  // Zero matches hides Show in graph again.
  await page.getByLabel('Search notes').fill('nothing-matches-this');
  await expect(page.getByText('No notes match your search.')).toBeVisible();
  await expect(showInGraph).toHaveCount(0);

  // A plain keyword click triggers the hybrid trace search and opens the graph.
  await page.getByLabel('Search notes').fill('loose');
  await expect(showInGraph).toBeVisible();
  await showInGraph.click();
  await expect(page.locator('[data-region="graph"]')).toBeVisible();
  await expect.poll(async () =>
    page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
      const last = calls.at(-1)?.args?.query;
      return last ? { text: last.text, mode: last.mode, traced: !!last.traceId } : null;
    })
  ).toEqual({ text: 'loose', mode: 'hybrid', traced: true });

  // Enter triggers a hybrid search with a traceId, and @tag Show in graph focuses the topic cluster.
  await page.getByLabel('Search notes').fill('@research');
  await expect(showInGraph).toBeVisible();
  await page.getByLabel('Search notes').press('Enter');
  await expect.poll(async () =>
    page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
      const last = calls.at(-1)?.args?.query;
      return last ? { text: last.text, tag: last.tag, mode: last.mode, traced: !!last.traceId } : null;
    })
  ).toEqual({ text: '', tag: 'research', mode: 'hybrid', traced: true });

  await showInGraph.click();
  await expect(page.locator('[data-region="graph"]')).toBeVisible();
  await page.locator('[data-region="graph"]').getByRole('button', { name: 'Show graph layers' }).click();
  await expect(page.locator('[data-region="graph"]').getByRole('checkbox', { name: 'Topics', exact: true })).toBeChecked();
  await expect(page.locator('[data-graph-focus-chip]')).toContainText('@research');
  expect(errors).toEqual([]);
});

test('TopicsView filters, sorts, renames/merges tags and jumps to Graph focus', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=topics');
  const region = page.locator('[data-region="topics"]');
  await expect(region).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);

  // Live filter + sorting.
  const researchToggle = region.locator('.topics-group-toggle').filter({ hasText: '@research' });
  const looseToggle = region.locator('.topics-group-toggle').filter({ hasText: '@loose' });
  await expect(researchToggle).toBeVisible();
  await region.getByLabel('Filter topics').fill('loose');
  await expect(looseToggle).toBeVisible();
  await expect(researchToggle).toHaveCount(0);
  await region.getByLabel('Filter topics').fill('');
  await region.getByRole('button', { name: 'Most Notes', exact: true }).click();
  await expect(region.getByRole('button', { name: 'Most Notes', exact: true })).toHaveAttribute('aria-pressed', 'true');

  // Inline rename/merge calls rename_topic_tag and refreshes the groups.
  await region.getByRole('button', { name: 'Rename or merge @loose' }).click();
  await region.getByLabel('New tag for @loose').fill('loose-renamed');
  await region.getByRole('button', { name: 'Save tag' }).click();
  await expect(page.getByText(/Renamed @loose to @loose-renamed/)).toBeVisible();
  expect(await page.evaluate(() =>
    (window as any).fixtureCalls.find((call: any) => call.command === 'rename_topic_tag')?.args
  )).toEqual({ request: { oldTag: 'loose', newTag: 'loose-renamed' } });
  await expect(region.locator('.topics-group-toggle').filter({ hasText: '@loose-renamed' })).toBeVisible();

  // View in Graph enables the Topics layer and focuses the renamed topic hub.
  await region.getByRole('button', { name: 'View @loose-renamed in Graph' }).click();
  await expect(page.locator('[data-region="graph"]')).toBeVisible();
  await page.locator('[data-region="graph"]').getByRole('button', { name: 'Show graph layers' }).click();
  await expect(page.locator('[data-region="graph"]').getByRole('checkbox', { name: 'Topics', exact: true })).toBeChecked();
  const chip = page.locator('[data-graph-focus-chip]');
  await expect(chip).toContainText('@loose-renamed');

  // Focus-chip quick jumps go to Topics view and Sidebar tag search.
  await chip.getByRole('button', { name: 'Search notes', exact: true }).click();
  await expect(page.getByRole('textbox', { name: 'Search notes', exact: true })).toHaveValue('@loose-renamed');
  await chip.getByRole('button', { name: 'Topics view', exact: true }).click();
  await expect(page.locator('[data-region="topics"]')).toBeVisible();
  await expect(page.getByLabel('Filter topics')).toHaveValue('loose-renamed');
  expect(errors).toEqual([]);
});

test('TopicsView reloads on a bulk resync of its own vault only', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=topics');
  await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  const summaryCalls = () =>
    page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'get_topic_summaries').length);
  const before = await summaryCalls();
  await page.evaluate(() =>
    (window as any).fixtureEmit('vault-tree-resync', { vaultPath: '/other-vault', revision: 2, graphVersion: 2, reason: 'bulk' }),
  );
  await page.waitForTimeout(1200);
  expect(await summaryCalls()).toBe(before);
  await page.evaluate(() =>
    (window as any).fixtureEmit('vault-tree-resync', { vaultPath: '/vault', revision: 3, graphVersion: 3, reason: 'bulk' }),
  );
  await expect.poll(summaryCalls, { timeout: 10000 }).toBeGreaterThan(before);
  expect(errors).toEqual([]);
});

test('TopicsView says topics are still being counted and asks again until they are', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.addInitScript(() => { (window as any).fixtureTopicCounting = 3; });
  await page.goto('/tests/notebook/app-harness.html?view=topics');
  await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  const counting = page.getByText('Still counting topics');
  await expect(counting).toBeVisible();
  const summaryCalls = () =>
    page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'get_topic_summaries').length);
  await expect(counting).toHaveCount(0, { timeout: 20000 });
  const done = await summaryCalls();
  expect(done).toBeGreaterThanOrEqual(4);
  await page.waitForTimeout(4500);
  expect(await summaryCalls()).toBe(done);
  // An index under way changes the topics while the page is open.
  await page.evaluate(() =>
    (window as any).fixtureEmit('vault-index-progress', { vaultPath: '/vault', phase: 'indexing', processed: 10, total: 100 }),
  );
  await expect.poll(summaryCalls, { timeout: 10000 }).toBeGreaterThan(done);
  expect(errors).toEqual([]);
});
