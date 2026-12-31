import { test, expect, type Page } from '@playwright/test';

// The scan of the open note: it waits for the note's text, its late answers
// never reach another note, and a note is embedded once.
const A = '/vault/Loose.md';
const B = '/vault/Research/Field notes.md';
// Returned as related to A only; it has to be a note that exists.
const RELATED = 'Drafts/Field notes';
const TEXT = '# Loose\n\nA paragraph about tides.\n';

const boot = async (page: Page, query = '') => {
  await page.goto(`/tests/notebook/app-harness.html?view=editor&research${query}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.evaluate(([path, text]) => {
    (window as any).fixtureNoteContents[path] = text;
  }, [A, TEXT]);
};
const open = (page: Page, path: string) => page.locator(`[data-note-path="${path}"]`).click();
const openFolderNote = async (page: Page) => {
  const row = page.locator(`[data-note-path="${B}"]`);
  if (!(await row.isVisible())) await page.locator('.sidebar').getByText('Research', { exact: true }).first().click();
  await row.click();
};
const calls = (page: Page, command: string) =>
  page.evaluate(
    (name) => (window as any).fixtureCalls.filter((call: any) => call.command === name).map((call: any) => call.args),
    command,
  );
const set = (page: Page, values: Record<string, unknown>) =>
  page.evaluate((next) => Object.assign(window, next), values);

for (const [name, text] of [['a note', TEXT], ['an empty note', '']] as const) {
  test(`the first scan of ${name} waits for its text and runs once`, async ({ page }) => {
    test.setTimeout(120000);
    await boot(page, '&noembedding');
    await page.evaluate(([path, value]) => { (window as any).fixtureNoteContents[path] = value; }, [A, text]);
    await set(page, { fixtureReadDelayMs: 1500 });
    await open(page, A);
    await expect.poll(async () => (await calls(page, 'scan_note_mentions')).length, { timeout: 15000 }).toBeGreaterThan(0);
    await page.waitForTimeout(2500);
    expect((await calls(page, 'scan_note_mentions')).map((args: any) => args.content)).toEqual([text]);
    expect((await calls(page, 'generate_and_store_embedding')).map((args: any) => args.content)).toEqual([text]);
  });
}

test('related and block search share one embedding', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&noembedding');
  await open(page, A);
  await expect.poll(async () => (await calls(page, 'find_block_related_notes')).length, { timeout: 15000 }).toBe(2);
  await expect.poll(async () => (await calls(page, 'find_semantic_related_notes')).length).toBe(2);
  await page.waitForTimeout(1000);
  expect(await calls(page, 'generate_and_store_embedding')).toHaveLength(1);
});

test('a late semantic answer is not shown for the note opened meanwhile', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page);
  await set(page, { fixtureRelated: { [A]: RELATED }, fixtureSemanticDelayMs: { [A]: 2500 } });
  await open(page, A);
  await expect.poll(async () => (await calls(page, 'find_semantic_related_notes')).length, { timeout: 15000 }).toBe(1);
  await openFolderNote(page);
  await page.waitForTimeout(4000);
  await expect(page.locator('.linkhub-panel')).toBeVisible();
  await expect(page.locator('.linkhub-panel')).not.toContainText('90% similar');
});

test('the answer is shown when the note stays open', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page);
  await set(page, { fixtureRelated: { [A]: RELATED } });
  await open(page, A);
  await expect(page.locator('.linkhub-panel')).toContainText('90% similar', { timeout: 15000 });
});

test('no embedding is started for a note that was closed before the answer', async ({ page }) => {
  test.setTimeout(120000);
  await boot(page, '&noembedding');
  await set(page, { fixtureSemanticDelayMs: { [A]: 2500 } });
  await open(page, A);
  await expect.poll(async () => (await calls(page, 'find_semantic_related_notes')).length, { timeout: 15000 }).toBe(1);
  await openFolderNote(page);
  await page.waitForTimeout(4000);
  expect((await calls(page, 'generate_and_store_embedding')).map((args: any) => args.noteId)).toEqual([B]);
});
