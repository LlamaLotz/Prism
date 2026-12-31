import { test, expect, type Page } from '@playwright/test';

// Text typed while a save is queued, running or failed stays in the editor.
const URL = '/tests/notebook/app-harness.html';
const LOOSE = '/vault/Loose.md';
const OTHER = '/vault/Research/Field notes.md';

const row = (page: Page, path: string) => page.locator(`[data-note-path="${path}"]`);
const source = (page: Page) => page.locator('.cm-content');
const status = (page: Page) => page.locator('.editor-toolbar').getByRole('status').filter({ hasText: /Saved|Unsaved|Loading/ });
/** The editor's whole text; CodeMirror renders only part of a large note. */
const text = (page: Page) => page.evaluate(() => (document.querySelector('.cm-content') as any).cmTile.root.view.state.doc.toString() as string);
const cursor = (page: Page) => page.evaluate(() => (document.querySelector('.cm-content') as any).cmTile.root.view.state.selection.main.head as number);
const disk = (page: Page, path = LOOSE) => page.evaluate((path) => (window as any).fixtureNoteContents[path] as string, path);
const held = (page: Page) => page.evaluate(() => (window as any).fixtureHeldWrites.map((write: any) => write.content as string));
const writeCount = (page: Page) => page.evaluate(() => (window as any).fixtureCalls
  .filter((call: any) => call.command === 'write_file' || call.command === 'finish_note_save').length);
const hold = (page: Page) => page.evaluate(() => { (window as any).fixtureHoldWrites = true; });
const release = (page: Page) => page.evaluate(() => (window as any).fixtureHeldWrites.shift().release());
const fail = (page: Page) => page.evaluate(() => (window as any).fixtureHeldWrites.shift().fail());
const emit = (page: Page, event: string, payload: unknown) => page.evaluate(
  ({ event, payload }) => (window as any).fixtureEmit(event, payload), { event, payload });
/** Longer than the autosave delay. */
const pause = (page: Page) => page.waitForTimeout(1300);

/** Types at the end of the note and waits until that text is being saved. */
async function typeIntoSave(page: Page, typed: string) {
  await page.keyboard.insertText(typed);
  await expect.poll(async () => (await held(page)).at(-1)?.includes(typed) ?? false, { timeout: 8000 }).toBe(true);
}

async function openLoose(page: Page, start?: string) {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}?view=editor`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  if (start) await page.evaluate(({ path, start }) => { (window as any).fixtureNoteContents[path] = start; }, { path: LOOSE, start });
  await row(page, LOOSE).click();
  await expect(source(page)).toContainText(start ? start.slice(0, 7) : 'fixture note');
  await source(page).click();
  await page.keyboard.press('Control+End');
  await hold(page);
  return errors;
}

test('text typed during a slow save stays, with the cursor where it was', async ({ page }) => {
  const errors = await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await page.keyboard.press('ArrowLeft');
  const at = await cursor(page);
  await release(page);
  await page.waitForTimeout(200);
  expect(await text(page)).toContain(' one two');
  expect(await cursor(page)).toBe(at);
  await expect(status(page)).toHaveText('Unsaved changes');
  await expect.poll(() => held(page)).toHaveLength(1);
  await release(page);
  await expect(status(page)).toHaveText('Saved');
  expect(await disk(page)).toContain(' one two');
  expect(await cursor(page)).toBe(at);
  // Undo still steps back through what was typed.
  await page.keyboard.press('Control+z');
  expect(await text(page)).not.toContain(' one two');
  expect(errors).toEqual([]);
});

test('saves queued behind a slow one are written once, as the newest text', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' a');
  await page.keyboard.insertText(' b');
  await pause(page);
  await page.keyboard.insertText(' c');
  await pause(page);
  expect(await held(page)).toHaveLength(1);
  await release(page);
  await expect.poll(() => held(page)).toHaveLength(1);
  expect((await held(page))[0]).toContain(' a b c');
  expect(await text(page)).toContain(' a b c');
  await expect(status(page)).toHaveText('Unsaved changes');
  await release(page);
  await expect(status(page)).toHaveText('Saved');
  expect(await disk(page)).toContain(' a b c');
  expect(await writeCount(page)).toBe(2);
});

for (const event of ['vault-changed', 'vault-tree-resync'] as const) {
  test(`a ${event} event during a running and a queued save does not load old text`, async ({ page }) => {
    await openLoose(page);
    const fire = () => emit(page, event, event === 'vault-changed'
      ? { path: LOOSE, kind: 'modified' }
      : { vaultPath: '/vault', revision: 1, reason: 'bulk' });
    await typeIntoSave(page, ' one');
    await fire();
    await page.waitForTimeout(500);
    expect(await text(page)).toContain(' one');
    await page.keyboard.insertText(' two');
    await pause(page);
    await fire();
    await page.waitForTimeout(500);
    expect(await text(page)).toContain(' one two');
    await expect(status(page)).toHaveText('Unsaved changes');
    await release(page);
    await expect.poll(() => held(page)).toHaveLength(1);
    await release(page);
    await expect(status(page)).toHaveText('Saved');
    expect(await disk(page)).toContain(' one two');
    expect(await text(page)).toContain(' one two');
  });
}

test('switching away and back during a slow save shows the typed text', async ({ page }) => {
  const errors = await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await row(page, OTHER).click();
  await expect(source(page)).toContainText('# Field notes');
  await row(page, LOOSE).click();
  await expect(source(page)).toContainText('fixture note');
  await page.waitForTimeout(500);
  expect(await text(page)).toContain(' one two');
  await expect(status(page)).toHaveText('Unsaved changes');
  await release(page);
  await expect.poll(() => held(page)).toHaveLength(1);
  await page.waitForTimeout(300);
  expect(await text(page)).toContain(' one two');
  await release(page);
  await expect(status(page)).toHaveText('Saved');
  expect(await disk(page)).toContain(' one two');
  expect(await text(page)).toContain(' one two');
  expect(await disk(page, OTHER)).toBeUndefined();
  expect(errors).toEqual([]);
});

test('a failed save keeps the text, and the next change saves all of it', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' one');
  await fail(page);
  await page.getByRole('alertdialog').getByRole('button', { name: 'OK', exact: true }).click();
  await expect(status(page)).toHaveText('Unsaved changes');
  // The dialog taking the focus did not start another save, nor another dialog.
  await page.waitForTimeout(500);
  expect(await held(page)).toHaveLength(0);
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await emit(page, 'vault-changed', { path: LOOSE, kind: 'modified' });
  await page.waitForTimeout(500);
  expect(await text(page)).toContain(' one');
  // Away and back: the disk still has the older text.
  await row(page, OTHER).click();
  await expect.poll(() => held(page)).toHaveLength(1);
  await fail(page);
  await page.getByRole('alertdialog').getByRole('button', { name: 'OK', exact: true }).click();
  await row(page, LOOSE).click();
  await expect(source(page)).toContainText('fixture note');
  await page.waitForTimeout(500);
  expect(await text(page)).toContain(' one');
  await expect(status(page)).toHaveText('Unsaved changes');
  await source(page).click();
  await page.keyboard.press('Control+End');
  await typeIntoSave(page, ' two');
  await release(page);
  await expect(status(page)).toHaveText('Saved');
  expect(await disk(page)).toContain(' one two');
});

test('saved is not shown while the written text is older than the editor', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await pause(page);
  // Back to exactly the text of the running save, with the newer one queued.
  await page.keyboard.press('Control+z');
  await page.keyboard.press('Control+z');
  await page.keyboard.insertText(' one');
  // Every write still to come: "Saved" only once the disk has the editor's text.
  await expect.poll(async () => {
    if ((await held(page)).length) await release(page);
    await page.waitForTimeout(100);
    const written = (await disk(page)) === (await text(page));
    const label = await status(page).textContent();
    expect(label === 'Saved' && !written).toBe(false);
    return written && label === 'Saved';
  }, { timeout: 15000 }).toBe(true);
  expect(await text(page)).not.toContain(' two');
});

for (const [name, size] of [['a large note', 300_000], ['a note saved in chunks', 1_200_000]] as const) {
  test(`text typed during a slow save of ${name} stays`, async ({ page }) => {
    await openLoose(page, `# Large\n\n${'A line of a long note.\n'.repeat(Math.ceil(size / 23))}`);
    await typeIntoSave(page, ' one');
    await page.keyboard.insertText(' two');
    await pause(page);
    const at = await cursor(page);
    await release(page);
    await page.waitForTimeout(500);
    expect((await text(page)).endsWith(' one two')).toBe(true);
    expect(await cursor(page)).toBe(at);
    await expect(status(page)).toHaveText('Unsaved changes');
    await expect.poll(() => held(page).then((all) => all.length), { timeout: 8000 }).toBe(1);
    await release(page);
    await expect(status(page)).toHaveText('Saved');
    expect((await disk(page)).endsWith(' one two')).toBe(true);
    expect((await text(page)).endsWith(' one two')).toBe(true);
  });
}

test('closing the window waits for the queued text to be written', async ({ page }) => {
  await openLoose(page);
  const destroyed = () => page.evaluate(() => (window as any).fixtureCalls
    .filter((call: any) => call.command === 'plugin:window|destroy').length);
  await typeIntoSave(page, ' one');
  // Still waiting for its autosave delay when the window is asked to close.
  await page.keyboard.insertText(' two');
  await emit(page, 'tauri://close-requested', null);
  await page.waitForTimeout(300);
  expect(await destroyed()).toBe(0);
  await release(page);
  await expect.poll(() => held(page)).toHaveLength(1);
  expect(await destroyed()).toBe(0);
  await release(page);
  await expect.poll(destroyed).toBe(1);
  expect(await disk(page)).toContain(' one two');
});

test('renaming the note while its save runs loses nothing', async ({ page }) => {
  const errors = await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await row(page, LOOSE).hover();
  await row(page, LOOSE).getByTitle('Rename Note').click();
  await page.getByRole('dialog').getByRole('textbox').fill('Looser');
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
  await page.waitForTimeout(500);
  // Every write still to come, the rename in between.
  const renamed = '/vault/Looser.md';
  await expect.poll(async () => {
    if ((await held(page)).length) await release(page);
    return (await row(page, renamed).count()) === 1 && (await held(page)).length === 0;
  }, { timeout: 15000 }).toBe(true);
  await source(page).click();
  await page.keyboard.press('Control+End');
  await typeIntoSave(page, ' three');
  await release(page);
  await expect(status(page)).toHaveText('Saved');
  expect(await text(page)).toContain(' one two three');
  expect(await disk(page, renamed)).toContain(' one two three');
  expect(errors).toEqual([]);
});
