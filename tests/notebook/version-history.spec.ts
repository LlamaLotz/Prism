import { test, expect, type Page } from '@playwright/test';

const URL = '/tests/notebook/app-harness.html';
const LOOSE = '/vault/Loose.md';
const FIELD = '/vault/Research/Field notes.md';

const source = (page: Page) => page.locator('.cm-content');
const card = (page: Page) => page.locator('.version-history-card');
const preview = (page: Page) => page.getByTestId('version-preview');
const position = (page: Page) => page.getByTestId('version-position');
const calls = (page: Page, command: string) => page.evaluate(
  (command) => (window as any).fixtureCalls.filter((call: any) => call.command === command).map((call: any) => call.args), command);
const disk = (page: Page, path = LOOSE) => page.evaluate((path) => (window as any).fixtureNoteContents[path] as string, path);
const versions = (page: Page, path = LOOSE) => page.evaluate(
  (path) => ((window as any).fixtureVersions ?? []).filter((v: any) => v.note_path === path).map((v: any) => v.content as string), path);

async function boot(page: Page, query = '') {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}?view=editor${query}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  return errors;
}

async function openNote(page: Page, text: string, query = '') {
  const errors = await boot(page, query);
  await page.evaluate(({ path, text }) => { (window as any).fixtureNoteContents[path] = text; }, { path: LOOSE, text });
  await page.locator(`[data-note-path="${LOOSE}"]`).click();
  await expect(source(page)).toContainText(text.slice(0, 7));
  return errors;
}

const seed = (page: Page, contents: string[]) => page.evaluate(({ path, contents }) => {
  (window as any).fixtureVersions = contents.map((content, i) => ({
    note_path: path, version_id: i || null, content,
    created_at: new Date(Date.UTC(2026, 0, 1) + i * 3_600_000).toISOString(),
  }));
}, { path: LOOSE, contents });

async function openHistory(page: Page) {
  await source(page).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Version History' }).click();
  await expect(card(page)).toBeVisible();
}

async function restore(page: Page) {
  await card(page).getByRole('button', { name: 'Restore version' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Restore', exact: true }).click();
}

async function typeAtEnd(page: Page, text: string) {
  await source(page).click();
  await page.keyboard.press('Control+End');
  await page.keyboard.insertText(text);
}

test('the ruler opens on the newest version and steps through texts one at a time', async ({ page }) => {
  const errors = await openNote(page, '# Loose\n\nnow\n');
  await seed(page, Array.from({ length: 300 }, (_, i) => `# Loose\n\ntext ${i}\n`));
  await openHistory(page);
  await expect(position(page)).toContainText('Version 300 of 300');
  await expect(preview(page)).toContainText('text 299');
  await expect(page.getByTestId('version-counts')).toHaveText('+1 / −1');
  const track = card(page).locator('.timeline-track');
  await track.focus();
  await page.keyboard.press('ArrowLeft');
  await expect(position(page)).toContainText('Version 299 of 300');
  await expect(preview(page)).toContainText('text 298');
  await track.evaluate((el) => { el.scrollLeft = 0; });
  await expect(position(page)).toContainText('Original');
  await expect(preview(page)).toContainText('text 0');
  // Only the versions looked at were fetched.
  expect((await calls(page, 'reconstruct_note_version')).length).toBeLessThanOrEqual(4);
  expect(errors).toEqual([]);
});

test('a late answer for a version scrubbed past is ignored', async ({ page }) => {
  await openNote(page, '# Loose\n\nnow\n');
  await seed(page, ['# Loose\n\nfirst\n', '# Loose\n\nsecond\n', '# Loose\n\nthird\n']);
  await page.evaluate(() => { (window as any).fixtureVersionDelays = { 1: 1500 }; });
  await openHistory(page);
  await expect(preview(page)).toContainText('third');
  await card(page).locator('.timeline-track').focus();
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => (await calls(page, 'reconstruct_note_version')).length).toBe(2);
  await page.keyboard.press('ArrowRight');
  await page.waitForTimeout(1900);
  await expect(position(page)).toContainText('Version 3 of 3');
  await expect(preview(page)).toContainText('third');
});

test('the comparison marks lines with signs, not by colour alone', async ({ page }) => {
  await openNote(page, '# Loose\n\nkept\nonly current\n');
  await seed(page, ['# Loose\n\nkept\nonly old\n']);
  await openHistory(page);
  await card(page).getByRole('button', { name: 'Compare with current' }).click();
  const added = preview(page).locator('[data-change="added"]');
  const removed = preview(page).locator('[data-change="removed"]');
  await expect(added).toContainText('only old');
  await expect(added).toContainText('+');
  await expect(removed).toContainText('only current');
  await expect(removed).toContainText('−');
  await expect(removed.locator('.version-history-line-text')).toHaveCSS('text-decoration-line', 'line-through');
});

test('restore saves the unsaved typing as a version first', async ({ page }) => {
  await openNote(page, '# Loose\n\nnow\n', '&slowsave');
  await seed(page, ['# Loose\n\nOLD\n']);
  await typeAtEnd(page, 'typed, not saved');
  await openHistory(page);
  await restore(page);
  await expect(card(page)).toHaveCount(0);
  expect(await disk(page)).toBe('# Loose\n\nOLD\n');
  expect(await versions(page)).toEqual(['# Loose\n\nOLD\n', '# Loose\n\nnow\ntyped, not saved', '# Loose\n\nOLD\n']);
});

test('restore stops when the current text cannot be saved to history', async ({ page }) => {
  await openNote(page, '# Loose\n\nnow\n', '&slowsave');
  await seed(page, ['# Loose\n\nOLD\n']);
  await openHistory(page);
  await page.evaluate(() => { (window as any).fixtureRecordFails = true; });
  await restore(page);
  await expect(card(page).getByRole('alert')).toContainText('so nothing was restored');
  await expect(source(page)).toContainText('now');
  expect(await disk(page)).toBe('# Loose\n\nnow\n');
});

test('a failed checkpoint is told once and does not block saving', async ({ page }) => {
  await openNote(page, '# Loose\n\nnow\n');
  await page.evaluate(() => { (window as any).fixtureRecordFails = true; });
  const notice = page.getByText('could not be saved to its history');
  await typeAtEnd(page, 'one');
  await page.keyboard.press('Control+s');
  await expect(notice).toHaveCount(1);
  await expect.poll(() => disk(page)).toContain('one');
  await page.getByRole('button', { name: /Dismiss/ }).first().click();
  await expect(notice).toHaveCount(0);
  await page.keyboard.insertText(' two');
  await page.keyboard.press('Control+s');
  await expect.poll(() => disk(page)).toContain('one two');
  await expect.poll(async () => (await calls(page, 'record_note_version')).length).toBe(2);
  await expect(notice).toHaveCount(0);
});

test('a note over the history limit says so', async ({ page }) => {
  await openNote(page, `# Loose\n\n${'long line of a large note\n'.repeat(21_000)}`);
  await openHistory(page);
  await expect(card(page)).toContainText('larger than 512 KB, so no versions of it are saved');
  await page.keyboard.press('Escape');
  await page.keyboard.press('Control+s');
  expect(await calls(page, 'record_note_version')).toEqual([]);
});

test('a history that cannot be read says so', async ({ page }) => {
  await openNote(page, '# Loose\n\nnow\n');
  await page.evaluate(() => { (window as any).fixtureHistoryFails = true; });
  await openHistory(page);
  await expect(card(page)).toContainText('Could not load version history.');
});

const NOTICE = 'Updated the heading of 1 note to match its file name. The old text is in version history.';

test('heading sync saves the old text before it changes a note, and says so once', async ({ page }) => {
  await boot(page, '&h1-sync&slow-folders');
  await expect(page.getByText(NOTICE)).toBeVisible({ timeout: 15000 });
  expect(await disk(page, FIELD)).toBe('# Field notes\n\nBody text\n');
  expect(await versions(page, FIELD)).toEqual(['# Wrong heading\n\nBody text\n']);
  const order = await page.evaluate(() => (window as any).fixtureCalls
    .filter((call: any) => ['record_note_version', 'begin_note_save', 'write_file'].includes(call.command)
      && (call.args.notePath ?? call.args.path ?? call.args.filePath) === '/vault/Research/Field notes.md')
    .map((call: any) => call.command));
  expect(order).toEqual(['record_note_version', 'begin_note_save']);
});

for (const [name, setup] of [
  ['its old text cannot be saved', () => { (window as any).fixtureRecordFails = true; }],
  ['the file changes meanwhile', () => {
    // Another program writes between the read and the rewrite.
    const revisions: Record<string, string> = {};
    let reads = 0;
    Object.defineProperty(revisions, '/vault/Research/Field notes.md', { get: () => `changed-${++reads}` });
    (window as any).fixtureRevisions = revisions;
  }],
] as const) {
  test(`heading sync leaves a note alone when ${name}`, async ({ page }) => {
    await page.addInitScript(setup);
    await boot(page, '&h1-sync&slow-folders');
    await expect.poll(async () => (await calls(page, 'record_note_version')).length, { timeout: 15000 }).toBeGreaterThan(0);
    await page.waitForTimeout(2000);
    expect(await disk(page, FIELD)).toBe('# Wrong heading\n\nBody text\n');
    await expect(page.getByText(NOTICE)).toHaveCount(0);
  });
}

test('the Tools button is dimmed with the rest of the editor behind version history', async ({ page }) => {
  await openNote(page, '# Loose\n\nnow\n');
  await openHistory(page);
  // The scrim lets clicks through, so it is made hittable to ask what is on top.
  const covered = await page.locator('.editor-tools-trigger').evaluate((button) => {
    const scrim = document.querySelector<HTMLElement>('.version-history-scrim')!;
    scrim.style.pointerEvents = 'auto';
    const box = button.getBoundingClientRect();
    return document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === scrim;
  });
  expect(covered).toBe(true);
});
