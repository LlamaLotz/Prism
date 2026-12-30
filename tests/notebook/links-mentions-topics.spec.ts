import { test, expect, type Page } from '@playwright/test';

const editorContent = (page: Page) => page.locator('[data-region="editor"] .cm-content');

const bootEditorWithLoose = async (page: Page, query: string, content: string) => {
  await page.goto(`/tests/notebook/app-harness.html?view=editor&research${query}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.evaluate((text) => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = text;
  }, content);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(editorContent(page)).toContainText('Loose', { timeout: 15000 });
};

const resolveCalls = (page: Page) =>
  page.evaluate(() =>
    (window as any).fixtureCalls
      .filter((call: any) => call.command === 'resolve_note_refs')
      .map((call: any) => call.args),
  );

test('unloaded-note links are verified through resolve_note_refs while deleted and foreign links stay hidden', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await bootEditorWithLoose(
    page,
    '&unloaded',
    '# Loose\n\n[[Hidden Note]] and [[Deleted Note]].\n',
  );
  const hub = page.locator('.linkhub-panel');
  await expect(hub).toBeVisible({ timeout: 15000 });
  await expect(hub).toContainText('Hidden Note', { timeout: 10000 });
  await expect(hub).not.toContainText('Deleted');
  await expect.poll(async () => {
    const calls = await resolveCalls(page);
    const targets = calls.flatMap((args: any) => args.targets ?? []);
    return targets.includes('Hidden Note') && targets.includes('Deleted Note');
  }).toBe(true);
  const calls = await resolveCalls(page);
  for (const args of calls) {
    expect(Array.isArray(args.targets)).toBe(true);
    expect(args.targets.length).toBeLessThanOrEqual(1000);
    expect(args.vaultPath).toBe('/vault');
  }
  expect(errors).toEqual([]);
});

test('all link targets beyond 1000 are resolved in contract-sized batches', async ({ page }) => {
  test.setTimeout(120000);
  const links = Array.from({ length: 1205 }, (_, index) => `[[Bulk ${index + 1}]]`).join('\n');
  await bootEditorWithLoose(page, '', `# Loose\n\n${links}\n`);
  await expect.poll(async () => {
    const calls = await resolveCalls(page);
    return calls.some((args: any) => (args.targets ?? []).includes('Bulk 1200'));
  }, { timeout: 15000 }).toBe(true);
  const calls = await resolveCalls(page);
  expect(calls.length).toBeGreaterThanOrEqual(2);
  for (const args of calls) {
    expect(args.targets.length).toBeLessThanOrEqual(1000);
  }
  const allTargets = calls.flatMap((args: any) => args.targets ?? []);
  expect(allTargets).toContain('Bulk 1');
  expect(allTargets).toContain('Bulk 1205');
});

test('incoming unlinked mentions render from getIncomingMentions with a visible truncated note', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await bootEditorWithLoose(page, '&incoming', '# Loose\n\nSome text.\n');
  const hub = page.locator('.linkhub-panel');
  await expect(hub.locator('.linkhub-incoming-mention')).toBeVisible({ timeout: 10000 });
  await expect(hub.locator('.linkhub-incoming-mention')).toContainText('Field notes');
  await expect(hub.locator('.linkhub-incoming-mention')).toContainText('Loose');
  const notice = hub.locator('[data-linkhub-truncated]');
  await expect(notice).toBeVisible();
  await expect(notice).toContainText(/truncated/i);
  expect(errors).toEqual([]);
});

test('Topics virtualizes long summary and note lists, pages more, and filters server-side', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=topics&manytopics');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const region = page.locator('[data-region="topics"]');
  await expect(region).toBeVisible({ timeout: 45000 });
  await expect(region.getByText('200+/241 topics · 500 notes')).toBeVisible({ timeout: 15000 });
  const groupCount = await region.locator('.topics-group').count();
  expect(groupCount).toBeGreaterThan(0);
  expect(groupCount).toBeLessThan(60);

  await region.locator('.topics-scroll').evaluate((el) => {
    el.scrollTop = el.scrollHeight;
    el.dispatchEvent(new Event('scroll'));
  });
  await expect(region.getByText('241/241 topics · 500 notes')).toBeVisible({ timeout: 10000 });

  await region.getByLabel('Filter topics').fill('big');
  await expect(region.locator('.topics-group-toggle').filter({ hasText: '@big' })).toBeVisible({ timeout: 10000 });
  await expect(region.locator('.topics-group-toggle').filter({ hasText: '@topic-000' })).toHaveCount(0);
  await region.locator('.topics-group-toggle').filter({ hasText: '@big' }).click();
  await expect(region.locator('.topics-note-row').first()).toBeVisible({ timeout: 10000 });
  const noteCount = await region.locator('.topics-note-row').count();
  expect(noteCount).toBeGreaterThan(0);
  expect(noteCount).toBeLessThan(100);
  const loadMoreNotes = region.getByRole('button', { name: /Load more notes/ });
  await expect(loadMoreNotes).toHaveCount(1);
  await loadMoreNotes.evaluate((el) => (el as HTMLButtonElement).click());
  await expect(region.getByRole('button', { name: /Load more notes/ })).toHaveCount(0, { timeout: 10000 });
  const afterCount = await region.locator('.topics-note-row').count();
  expect(afterCount).toBeLessThan(150);
  expect(errors).toEqual([]);
});

test('Link Hub pages long link lists and keeps keyboard tab navigation', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const links = Array.from({ length: 250 }, (_, index) => `[[Bulk ${index + 1}]]`).join('\n');
  await bootEditorWithLoose(page, '&bulklinks', `# Loose\n\n${links}\n`);
  const hub = page.locator('.linkhub-panel');
  await expect(hub.getByText('Showing 100 of 250 links.')).toBeVisible({ timeout: 15000 });
  const rendered = await hub.locator('.linkhub-list > div').count();
  expect(rendered).toBeLessThanOrEqual(101);
  await hub.getByRole('button', { name: /Show more links/ }).click();
  await expect(hub.getByText('Showing 200 of 250 links.')).toBeVisible({ timeout: 10000 });
  const after = await hub.locator('.linkhub-list > div').count();
  expect(after).toBeGreaterThan(100);
  expect(after).toBeLessThanOrEqual(201);

  const activeTab = hub.getByRole('tab', { name: /Active/ });
  await activeTab.focus();
  await expect(activeTab).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(hub.getByRole('tab', { name: /Denied/ })).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.press('ArrowRight');
  await expect(hub.getByRole('tab', { name: /Hidden/ })).toHaveAttribute('aria-selected', 'true');
  expect(errors).toEqual([]);
});

test('Topics opens notes by path when duplicate titles share a tag', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=topics&duptopics');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const region = page.locator('[data-region="topics"]');
  await expect(region).toBeVisible({ timeout: 45000 });
  await page.evaluate(() => {
    const contents = (window as any).fixtureNoteContents;
    contents['/vault/A/Shared.md'] = '# Shared\n\nA_SIDE_MARKER text.\n';
    contents['/vault/B/Shared.md'] = '# Shared\n\nB_SIDE_MARKER text.\n';
  });
  const toggle = region.locator('.topics-group-toggle').filter({ hasText: '@dups' });
  await expect(toggle).toBeVisible({ timeout: 15000 });
  await toggle.click();
  const rows = region.locator('.topics-note-row[data-note-title="Shared"]');
  await expect(rows).toHaveCount(2, { timeout: 10000 });
  const paths = await rows.evaluateAll((nodes) => nodes.map((node) => node.getAttribute('data-note-path')));
  expect(paths).toEqual(['/vault/A/Shared.md', '/vault/B/Shared.md']);
  await rows.nth(1).click();
  await expect(editorContent(page)).toContainText('B_SIDE_MARKER', { timeout: 15000 });
  await expect(editorContent(page)).not.toContainText('A_SIDE_MARKER');
  expect(errors).toEqual([]);
});

test('ambiguous mentions let the user pick a specific duplicate-title note', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await bootEditorWithLoose(page, '&mentions', '# Loose\n\nField notes explain flow.\n');
  const hub = page.locator('.linkhub-panel');
  const picker = hub.getByLabel('Choose note for Field notes');
  await expect(picker).toBeVisible({ timeout: 10000 });
  await expect(picker.locator('option')).toHaveCount(3);
  await picker.selectOption('/vault/Drafts/Field notes.md');
  const approve = hub.getByRole('button', { name: 'Approve suggestion' });
  await approve.scrollIntoViewIfNeeded();
  await approve.click();
  await expect(editorContent(page)).toContainText('[[Drafts/Field notes|@Field notes]] explain flow.', { timeout: 10000 });
  expect(errors).toEqual([]);
});

const waitForMentionScanWith = async (page: Page, needle: string) => {
  await expect.poll(async () =>
    page.evaluate(
      (text) =>
        (window as any).fixtureCalls.some(
          (call: any) =>
            call.command === 'scan_note_mentions' &&
            String(call.args?.content ?? '').includes(text),
        ),
      needle,
    ),
  { timeout: 10000 }).toBe(true);
};

test('mention reply offsets are mapped through edits made while the scan was pending', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&research&mentions');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = '# Loose\n\nField notes explain flow.\n';
    (window as any).fixtureHoldMentionCalls = true;
  });
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(editorContent(page)).toContainText('Field notes', { timeout: 15000 });

  // Position the cursor at the start before holding the content scan reply.
  await editorContent(page).click();
  await page.keyboard.press('Control+Home');
  await waitForMentionScanWith(page, 'Field notes');

  // Edit above the mention while the scan reply is still held in flight.
  await page.keyboard.type('Z');
  await expect(editorContent(page)).toContainText('Z# Loose');
  await page.evaluate(() => {
    (window as any).fixtureReleaseMentions?.();
  });

  const approvals = page.locator('.linkhub-panel').getByRole('button', { name: 'Approve suggestion' });
  await expect(approvals).toHaveCount(1, { timeout: 10000 });
  await approvals.click();
  await expect(editorContent(page)).toContainText('Z# Loose');
  await expect(editorContent(page)).toContainText('[[Field notes]] explain flow.');
  const text = await editorContent(page).innerText();
  expect(text).toContain('Z# Loose');
  expect(text).not.toContain('[[Field notes]]Field notes');

  const scanCall = await page.evaluate(() =>
    (window as any).fixtureCalls.find((call: any) => call.command === 'scan_note_mentions')?.args,
  );
  expect(scanCall).toBeTruthy();
  expect(scanCall.dictionary).toBeUndefined();
  expect(scanCall.notePath).toBe('/vault/Loose.md');
  expect(errors).toEqual([]);
});

test('an older mention reply is discarded after a newer scan supersedes it', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&research&mentions');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] = '# Loose\n\nField notes explain flow.\n';
    (window as any).fixtureHoldMentionCalls = true;
  });
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(editorContent(page)).toContainText('Field notes', { timeout: 15000 });
  await waitForMentionScanWith(page, 'Field notes');

  // Change the content so the next debounced scan returns no suggestions.
  await editorContent(page).click();
  await page.keyboard.press('Control+A');
  await page.keyboard.insertText('# Loose\n\nNothing here.\n');
  await expect(editorContent(page)).toContainText('Nothing here.');
  // Wait for the newer scan to complete before releasing the old reply.
  await waitForMentionScanWith(page, 'Nothing here');
  await page.waitForTimeout(250);
  await page.evaluate(() => {
    (window as any).fixtureReleaseMentions?.();
  });
  await page.waitForTimeout(400);
  await expect(page.locator('.linkhub-panel').getByRole('button', { name: 'Approve suggestion' })).toHaveCount(0);
  expect(errors).toEqual([]);
});
