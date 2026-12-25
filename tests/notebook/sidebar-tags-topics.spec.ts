import { test, expect } from '@playwright/test';

test('Sidebar parses @tag/#tag search and quick tag chips with Show in Graph', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });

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
    };
  });
  expect(parsed.tagOnly).toMatchObject({ text: '', tag: 'physics', tags: ['physics'] });
  expect(parsed.mixed).toMatchObject({ text: 'quantum mechanics', tag: 'physics' });
  expect(parsed.plain).toMatchObject({ text: 'quantum mechanics', tag: null });
  expect(parsed.build).toBe('@biology cell membrane');
  expect(parsed.normalized).toBe('c:/vaults/research');

  // Tag filter chips populate from get_topic_groups and filter immediately.
  await expect(page.locator('[data-sidebar-tag-filters]')).toBeVisible();
  await page.locator('.sidebar-tag-chip').filter({ hasText: '@research' }).click();
  await expect(page.getByLabel('Search notes')).toHaveValue('@research');
  await expect.poll(async () =>
    page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
      const last = calls.at(-1)?.args?.query;
      return last ? { text: last.text, tag: last.tag } : null;
    })
  ).toEqual({ text: '', tag: 'research' });

  // Typing @tag / #tag tokens passes tag + remaining text to search_knowledge.
  await page.getByLabel('Search notes').fill('#physics quantum');
  await expect.poll(async () =>
    page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'search_knowledge');
      const last = calls.at(-1)?.args?.query;
      return last ? { text: last.text, tag: last.tag } : null;
    })
  ).toEqual({ text: 'quantum', tag: 'physics' });

  // The active tag enables Show in Graph, which switches to graph with Topics on and focused.
  await page.getByLabel('Search notes').fill('@research');
  await expect(page.getByRole('button', { name: 'Show in Graph', exact: true })).toBeEnabled();
  await page.getByRole('button', { name: 'Show in Graph', exact: true }).click();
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
  await expect(region.getByText(/Renamed @loose to @loose-renamed/)).toBeVisible();
  expect(await page.evaluate(() =>
    (window as any).fixtureCalls.find((call: any) => call.command === 'rename_topic_tag')?.args
  )).toEqual({ request: { oldTag: 'loose', newTag: 'loose-renamed' } });
  await expect(region.locator('.topics-group-toggle').filter({ hasText: '@loose-renamed' })).toBeVisible();

  // View in Graph enables the Topics layer and focuses the renamed topic hub.
  await region.getByRole('button', { name: 'View loose-renamed in Graph' }).click();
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
