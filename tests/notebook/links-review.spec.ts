import { test, expect, type Page } from '@playwright/test';

const editorContent = (page: Page) => page.locator('[data-region="editor"] .cm-content');
const hubOf = (page: Page) => page.locator('.linkhub-panel');

const boot = async (page: Page, query: string, content: string) => {
  await page.goto(`/tests/notebook/app-harness.html?view=editor&research${query}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.evaluate((text) => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = text;
  }, content);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(editorContent(page)).toContainText('Loose', { timeout: 15000 });
};

const bootTopics = async (page: Page, query: string) => {
  await page.goto(`/tests/notebook/app-harness.html?view=topics${query}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const region = page.locator('[data-region="topics"]');
  await expect(region).toBeVisible({ timeout: 45000 });
  return region;
};

const callCount = (page: Page, command: string) =>
  page.evaluate(
    (name) => (window as any).fixtureCalls.filter((call: any) => call.command === name).length,
    command,
  );

const resync = (page: Page, times = 1) =>
  page.evaluate((count) => {
    for (let index = 0; index < count; index += 1) {
      (window as any).fixtureEmit('vault-tree-resync', {
        vaultPath: '/vault', revision: 100 + index, graphVersion: 100 + index, reason: 'bulk',
      });
    }
  }, times);

test('a bulk resync reloads the open note, backlinks, mentions and link caches', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '', '# Loose\n\n[[Late Note]] here.\n');
  const hub = hubOf(page);
  await expect(hub).toBeVisible({ timeout: 15000 });
  await expect.poll(() => callCount(page, 'resolve_note_refs')).toBeGreaterThan(0);
  await page.waitForTimeout(600);
  await expect(hub.locator('.linkhub-list')).not.toContainText('Late Note');
  const before = {
    incoming: await callCount(page, 'get_incoming_mentions'),
    backlinks: await callCount(page, 'get_backlinks_for_note'),
  };
  await page.evaluate(() => {
    (window as any).fixtureAddResolvable({
      path: '/vault/Archive/Late Note.md', relativePath: 'Archive/Late Note.md', name: 'Late Note.md', title: 'Late Note', updatedAt: 1,
    });
    (window as any).fixtureNoteContents['/vault/Loose.md'] = '# Loose\n\n[[Late Note]] here. BULK_EDIT\n';
  });
  await resync(page, 5);
  await expect(editorContent(page)).toContainText('BULK_EDIT', { timeout: 10000 });
  await expect(hub.locator('.linkhub-list')).toContainText('Late Note', { timeout: 10000 });
  await page.waitForTimeout(800);
  // Five events in one burst cause one reload.
  expect(await callCount(page, 'get_incoming_mentions')).toBe(before.incoming + 1);
  expect(await callCount(page, 'get_backlinks_for_note') - before.backlinks).toBeLessThanOrEqual(2);
});

test('a bulk resync keeps unsaved edits', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&slowsave', '# Loose\n\nOriginal.\n');
  await editorContent(page).click();
  await page.keyboard.press('Control+End');
  await page.keyboard.type('UNSAVED_TEXT');
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = '# Loose\n\nFrom disk.\n';
  });
  await resync(page);
  await page.waitForTimeout(1200);
  await expect(editorContent(page)).toContainText('UNSAVED_TEXT');
  await expect(editorContent(page)).not.toContainText('From disk.');
});

test('a bulk resync reloads Topics', async ({ page }) => {
  test.setTimeout(120000);
  const region = await bootTopics(page, '&duptopics');
  await expect(region.locator('.topics-group-toggle').filter({ hasText: '@dups' })).toBeVisible({ timeout: 15000 });
  await page.evaluate(() => {
    const w = window as any;
    w.fixtureSetTopicGroups([...w.fixtureTopicGroups(), ['fresh', [['/vault/Loose.md', 'Loose']]]]);
  });
  await resync(page);
  await expect(region.locator('.topics-group-toggle').filter({ hasText: '@fresh' })).toBeVisible({ timeout: 10000 });
});

test('Topics keeps rows, loaded pages and scroll position while reloading after a save', async ({ page }) => {
  test.setTimeout(120000);
  const region = await bootTopics(page, '&manytopics');
  await region.getByLabel('Filter topics').fill('big');
  await region.locator('.topics-group-toggle').filter({ hasText: '@big' }).click();
  await expect(region.locator('.topics-note-row').first()).toBeVisible({ timeout: 10000 });
  await region.getByRole('button', { name: /Load more notes/ }).evaluate((el) => (el as HTMLButtonElement).click());
  await expect(region.getByRole('button', { name: /Load more notes/ })).toHaveCount(0, { timeout: 10000 });
  const scroll = region.locator('.topics-scroll');
  await scroll.evaluate((el) => { el.scrollTop = 6000; el.dispatchEvent(new Event('scroll')); });
  await page.waitForTimeout(200);
  const before = await callCount(page, 'get_topic_notes');
  await page.evaluate(() => {
    (window as any).fixtureTopicDelayMs = 600;
    (window as any).fixtureEmit('vault-changed', { path: '/vault/Loose.md', kind: 'modify' });
  });
  // Sample while the reload is in flight.
  for (let index = 0; index < 8; index += 1) {
    await page.waitForTimeout(150);
    await expect(region.getByText('Loading notes…')).toHaveCount(0, { timeout: 1 });
    expect(await scroll.evaluate((el) => el.scrollTop)).toBe(6000);
  }
  await expect.poll(() => callCount(page, 'get_topic_notes')).toBe(before + 2);
  await page.waitForTimeout(1000);
  expect(await scroll.evaluate((el) => el.scrollTop)).toBe(6000);
  await expect(region.getByRole('button', { name: /Load more notes/ })).toHaveCount(0);
  await expect(region.locator('.topics-group-toggle[aria-expanded="true"]')).toHaveCount(1);
});

test('typing does not refetch incoming mentions; manual refresh does', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '', '# Loose\n\nSome text.\n');
  const hub = hubOf(page);
  await expect(hub).toBeVisible({ timeout: 15000 });
  await expect.poll(() => callCount(page, 'get_incoming_mentions')).toBeGreaterThan(0);
  await page.waitForTimeout(800);
  const incoming = await callCount(page, 'get_incoming_mentions');
  const scans = await callCount(page, 'scan_note_mentions');
  await editorContent(page).click();
  await page.keyboard.press('Control+End');
  for (const word of ['one ', 'two ']) {
    await page.keyboard.type(word);
    await page.waitForTimeout(1200);
  }
  expect(await callCount(page, 'scan_note_mentions')).toBeGreaterThan(scans);
  expect(await callCount(page, 'get_incoming_mentions')).toBe(incoming);
  await hub.getByRole('button', { name: 'Refresh all link types' }).click();
  await expect.poll(() => callCount(page, 'get_incoming_mentions')).toBe(incoming + 1);
});

test('the suggestion badge counts verified unloaded related notes and ignores deleted ones', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&unloadedrelated', '# Loose\n\nSome text.\n');
  await expect(hubOf(page)).toContainText('91% similar', { timeout: 15000 });
  await expect(hubOf(page)).not.toContainText('87% similar');
  const editor = page.locator('[data-region="editor"]');
  await editor.getByRole('button', { name: 'Tools', exact: true }).click();
  await editor.getByRole('menu', { name: 'Tools' }).getByRole('button', { name: 'Links', exact: true }).click();
  await expect(page.locator('[title*="(1 suggestion)"]')).toHaveCount(1, { timeout: 10000 });
});

test('an ambiguous mention lists unloaded notes, says when there are more, and writes a verified link', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&mentions&titlematches=60', '# Loose\n\nfield notes explain flow.\n');
  const picker = hubOf(page).getByLabel('Choose note for Field notes');
  await expect(picker).toBeVisible({ timeout: 10000 });
  // Title link + 50 candidates + the "more" note.
  await expect(picker.locator('option')).toHaveCount(52, { timeout: 10000 });
  await expect(picker.locator('option').last()).toContainText('More than 50');
  await picker.selectOption('/vault/Archive/Field notes 10.md');
  await hubOf(page).getByRole('button', { name: 'Approve suggestion' }).click();
  await expect(editorContent(page)).toContainText('[[Archive/Field notes 10|@field notes]] explain flow.', { timeout: 10000 });
});

test('without find_notes_by_title the loaded candidates are still offered', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&mentions&notitlelookup', '# Loose\n\nField notes explain flow.\n');
  const picker = hubOf(page).getByLabel('Choose note for Field notes');
  await expect(picker).toBeVisible({ timeout: 10000 });
  await expect(picker.locator('option')).toHaveCount(3);
});

test('a chosen root note that would resolve elsewhere inserts nothing and says so', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&mentions&rootdup', '# Loose\n\nShared ideas.\n');
  // From Folder/, the bare title resolves to the sibling, not the root note.
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Folder/Source.md'] = '# Source\n\nShared ideas.\n';
    const w = window as any;
    w.fixtureSetVaultFiles([...w.fixtureVaultFiles(), {
      path: '/vault/Folder/Source.md', relativePath: 'Folder/Source.md', name: 'Source.md', title: 'Source', updatedAt: 1,
    }]);
    w.fixtureEmit('vault-changed', { path: '/vault/Folder/Source.md', kind: 'create' });
  });
  await page.locator('[data-folder-path="Folder"]').first().click();
  await page.locator('[data-note-path="/vault/Folder/Source.md"]').click();
  await expect(editorContent(page)).toContainText('Shared ideas.', { timeout: 15000 });
  const picker = hubOf(page).getByLabel('Choose note for Shared');
  await expect(picker).toBeVisible({ timeout: 10000 });
  await picker.selectOption('/vault/Shared.md');
  await hubOf(page).getByRole('button', { name: 'Approve suggestion' }).click();
  await expect(page.getByText(/would open a different note/)).toBeVisible({ timeout: 10000 });
  await expect(editorContent(page)).not.toContainText('[[');
});

test('Copy [[Wikilink]] in Topics is path-qualified when the title repeats', async ({ page, context }) => {
  test.setTimeout(120000);
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const region = await bootTopics(page, '&duptopics');
  await region.locator('.topics-group-toggle').filter({ hasText: '@dups' }).click();
  const rows = region.locator('.topics-note-row[data-note-title="Shared"]');
  await expect(rows).toHaveCount(2, { timeout: 10000 });
  await rows.nth(1).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Copy [[Wikilink]]' }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('[[B/Shared]]');

  await region.locator('.topics-group-toggle').filter({ hasText: '@loose' }).click();
  await region.locator('.topics-note-row[data-note-title="Loose"]').first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Copy [[Wikilink]]' }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('[[Loose]]');
});
