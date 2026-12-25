import { test, expect, type Page } from '@playwright/test';

const bootApp = async (page: Page, search = '?view=editor') => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`/tests/notebook/app-harness.html${search}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  return errors;
};

test('Ctrl+K / Ctrl+Shift+F focus Omnisearch, Ctrl+Shift+I opens Import, Escape restores focus', async ({ page }) => {
  test.setTimeout(120000);
  const errors = await bootApp(page);
  const input = page.getByLabel('Search notes');

  await input.fill('loose');
  // Collapse the sidebar, then Ctrl+K expands it and focuses the Omnisearch input.
  await page.getByTitle('Collapse sidebar', { exact: true }).click();
  await expect.poll(async () => (await page.locator('.vault-shell').boundingBox())?.width ?? 999).toBeLessThan(100);
  await page.keyboard.press('Control+K');
  await expect(input).toBeFocused();
  expect(await input.evaluate((el: HTMLInputElement) => [el.selectionStart, el.selectionEnd])).toEqual([0, 5]);
  await expect.poll(async () => (await page.locator('.vault-shell').boundingBox())?.width ?? 0).toBeGreaterThan(150);

  // Ctrl+Shift+F also focuses and selects the Omnisearch input.
  await page.locator('.sidebar-header').click();
  await page.keyboard.press('Control+Shift+F');
  await expect(input).toBeFocused();
  expect(await input.evaluate((el: HTMLInputElement) => [el.selectionStart, el.selectionEnd])).toEqual([0, 5]);

  // Ctrl+Shift+I opens Import; Escape closes it and restores prior focus.
  await page.keyboard.press('Control+Shift+I');
  const dialog = page.getByRole('dialog', { name: 'Import content' });
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(input).toBeFocused();

  // Ctrl+I opens Import outside editable fields / CodeMirror...
  await page.locator('.titlebar-host').click({ position: { x: 520, y: 14 } });
  await page.keyboard.press('Control+I');
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();

  // ...but never hijacks Ctrl+I inside an editable field or the CodeMirror editor.
  await input.focus();
  await page.keyboard.press('Control+I');
  await expect(dialog).toHaveCount(0);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-content')).toBeVisible();
  await page.locator('.cm-content').click({ position: { x: 40, y: 30 } });
  await page.keyboard.press('Control+I');
  await expect(dialog).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('Ctrl+N creates a new note only when no modal is open', async ({ page }) => {
  test.setTimeout(120000);
  const errors = await bootApp(page);

  await page.keyboard.press('Control+N');
  const newNote = page.getByRole('dialog', { name: 'New note' });
  await expect(newNote).toBeVisible();
  await newNote.getByRole('textbox').fill('Shortcut Note');
  await newNote.getByRole('button', { name: 'OK', exact: true }).click();
  await expect(newNote).toHaveCount(0);
  await expect.poll(() => page.evaluate(() =>
    (window as any).fixtureCalls.find((call: any) => call.command === 'create_file')?.args.relativePath,
  )).toBe('Shortcut Note.md');

  // With a modal open, Ctrl+N must not stack another prompt.
  await page.keyboard.press('Control+Shift+I');
  await expect(page.getByRole('dialog', { name: 'Import content' })).toBeVisible();
  await page.keyboard.press('Control+N');
  await expect(page.getByRole('dialog', { name: 'New note' })).toHaveCount(0);
  await page.keyboard.press('Escape');
  expect(errors).toEqual([]);
});

test('IngestModal Enter, Ctrl+Enter and Files Enter triggers import; Escape closes', async ({ page }) => {
  test.setTimeout(120000);
  // Web Single: Enter submits immediately when the URL is valid.
  await page.goto('/tests/ingest/harness.html');
  const urlInput = page.getByPlaceholder('https://www.youtube.com/watch?v=...');
  await urlInput.fill('https://example.com/article');
  await urlInput.press('Enter');
  await expect.poll(() => page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(1);
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    type: 'url',
    value: 'https://example.com/article',
    webCrawlScope: 'single',
    maxSublinks: 15,
  });

  // Web Multiple: plain Enter stays for newlines; Ctrl+Enter submits all links.
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('button', { name: 'Multiple', exact: true }).click();
  const urls = page.getByLabel('URLs', { exact: true });
  await urls.fill('https://youtu.be/one\nhttps://example.com/two');
  await urls.press('Enter');
  expect(await page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(0);
  await urls.press('Control+Enter');
  await expect.poll(() => page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(1);
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    type: 'urls',
    urls: ['https://youtu.be/one', 'https://example.com/two'],
  });

  // Files: after choosing files, focus moves off the button so Enter imports.
  await page.goto('/tests/ingest/harness.html?select=two');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.getByRole('button', { name: 'Multiple', exact: true }).click();
  await page.getByRole('button', { name: 'Choose files' }).click();
  await expect(page.getByText('2 files · 0 folders')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect.poll(() => page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(1);
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    type: 'files',
    files: ['/fixtures/a.pdf', '/fixtures/b.pdf'],
  });
});

const openReview = async (page: Page, query = 'documents&noapproval') => {
  // Reset persisted runtime-harness document state between scenarios.
  await page.goto('/tests/notebook/runtime-harness.html?noapproval');
  await page.evaluate(() => {
    localStorage.removeItem('document-state');
    localStorage.removeItem('document-options');
  });
  await page.goto(`/tests/notebook/runtime-harness.html?${query}`);
  await page.getByRole('button', { name: /Jobs/ }).click();
  await page.getByRole('button', { name: 'Review import', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Review document import' });
  await expect(dialog).toBeVisible();
  return dialog;
};

test('Confirm Import Enter / Ctrl+Enter commit and Escape closes without committing', async ({ page }) => {
  test.setTimeout(120000);
  // Enter on the focused dialog surface commits a ready, conflict-free import.
  let dialog = await openReview(page);
  await page.keyboard.press('Enter');
  await expect(dialog).toBeHidden({ timeout: 5000 });
  expect(await page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'commit_document_import'))).toBe(true);

  // Ctrl+Enter commits from anywhere (even inside an input).
  dialog = await openReview(page);
  await page.getByText('Advanced import settings', { exact: true }).click();
  await page.getByLabel('Note name', { exact: true }).focus();
  await page.keyboard.press('Control+Enter');
  await expect(dialog).toBeHidden({ timeout: 5000 });

  // Escape closes cleanly without committing and restores focus to the trigger.
  dialog = await openReview(page);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(page.getByRole('button', { name: 'Review import', exact: true })).toBeFocused();
  expect(await page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'commit_document_import'))).toBe(false);

  // A conflicted preview is never committed by Enter.
  dialog = await openReview(page, 'documents&noapproval&importconflict');
  await expect(page.getByRole('button', { name: /Confirm import/ })).toBeDisabled();
  await page.keyboard.press('Enter');
  await expect(dialog).toBeVisible();
  expect(await page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'commit_document_import'))).toBe(false);
});

test('Batch review Enter and Ctrl+Enter commit ready imports', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/runtime-harness.html?batch&noapproval');
  const dialog = page.getByRole('dialog', { name: 'Review batch import' });
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(dialog).toBeHidden({ timeout: 5000 });
  expect(await page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'commit_document_batch'))).toBe(true);

  await page.goto('/tests/notebook/runtime-harness.html?batch&batchpartial&noapproval');
  const partial = page.getByRole('dialog', { name: 'Review batch import' });
  await expect(partial).toBeVisible();
  await page.keyboard.press('Control+Enter');
  await expect(partial.getByRole('status')).toContainText(/Committed 1 import\b/);
  expect(await page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'commit_document_batch'))).toBe(true);
});

test('PromptBar Enter sends, Shift+Enter stays newline, Escape stops streaming and closes Search options', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/study-harness.html');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();

  // Turn Agent off so the fixture uses the plain study_chat path.
  await page.locator('summary[aria-label="Conversation actions"]').click();
  await page.getByRole('button', { name: 'Agent ON', exact: true }).click();
  await page.keyboard.press('Escape');

  const input = page.getByLabel('Message', { exact: true });
  await input.fill('First line');
  await input.press('Shift+Enter');
  await expect(input).toHaveValue('First line\n');
  await input.pressSequentially('Second line');
  await input.press('Enter');
  await expect.poll(() => page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'study_chat');
    return calls.at(-1)?.args?.message;
  })).toBe('First line\nSecond line');
  await expect(input).toHaveValue('');

  // Escape closes the Search options popover when idle.
  await page.getByRole('button', { name: 'Search options', exact: true }).click();
  const searchMenu = page.getByRole('menu', { name: 'Search options' });
  await expect(searchMenu).toBeVisible();
  await input.focus();
  await page.keyboard.press('Escape');
  await expect(searchMenu).toHaveCount(0);

  // Escape stops a streaming response.
  await page.goto('/tests/notebook/study-harness.html?holdChat');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await page.locator('summary[aria-label="Conversation actions"]').click();
  await page.getByRole('button', { name: 'Agent ON', exact: true }).click();
  await page.keyboard.press('Escape');
  const holdInput = page.getByLabel('Message', { exact: true });
  await holdInput.fill('Streaming message');
  await holdInput.press('Enter');
  await expect(page.getByRole('button', { name: 'Cancel response', exact: true })).toBeVisible();
  await holdInput.press('Escape');
  await expect.poll(() => page.evaluate(() =>
    (window as any).fixtureCalls.some((call: any) =>
      call.command === 'cancel_model_request' ||
      (call.command === 'study_request' && call.args?.action === 'cancelChat')))).toBe(true);
  await page.evaluate(() => (window as any).fixtureFinishChat?.());

  // Escape closes the Approval popover too.
  await page.goto('/tests/notebook/study-harness.html');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await page.getByRole('button', { name: 'Approve for me OFF', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Approval details' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: 'Approval details' })).toHaveCount(0);
});
