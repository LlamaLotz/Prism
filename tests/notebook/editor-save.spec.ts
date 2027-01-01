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

async function openLoose(page: Page, start?: string, query = '') {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}?view=editor${query}`);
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
  await failForGood(page);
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
  await failForGood(page);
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

const destroyed = (page: Page) => page.evaluate(() => (window as any).fixtureCalls
  .filter((call: any) => call.command === 'plugin:window|destroy').length as number);
const closeWindow = (page: Page) => emit(page, 'tauri://close-requested', null);
/** Lets every write through from now on, the waiting ones too. */
const holdOff = (page: Page) => page.evaluate(() => {
  (window as any).fixtureHoldWrites = false;
  for (const write of (window as any).fixtureHeldWrites.splice(0)) write.release();
});
/** Fails the running save for a reason that no retry would cure. */
const failForGood = (page: Page) => page.evaluate(() => (window as any).fixtureHeldWrites.shift().fail('disk full'));
const ok = (page: Page) => page.getByRole('alertdialog').getByRole('button', { name: 'OK', exact: true });
const tool = (page: Page, name: string) => page.evaluate(async (name) => {
  const { appController } = await import('/src/services/appController.ts');
  await appController.executeTool(name, {});
}, name);
const typeAtEnd = async (page: Page, typed: string) => {
  await source(page).click();
  await page.keyboard.press('Control+End');
  await page.keyboard.insertText(typed);
};
/** Releases every write still to come until the editor says "Saved". */
async function releaseUntilSaved(page: Page) {
  await expect.poll(async () => {
    if ((await held(page)).length) await release(page);
    await page.waitForTimeout(200);
    return (await held(page)).length === 0 && (await status(page).textContent()) === 'Saved';
  }, { timeout: 20000 }).toBe(true);
}
const dialogs = (page: Page) => page.getByRole('alertdialog').or(page.getByRole('dialog'));
const busy = (page: Page) => page.getByText('Prism is busy. Your text is kept');
const keepOpen = (page: Page) => page.getByRole('button', { name: 'Keep Prism open' });
const closeAnyway = (page: Page) => page.getByRole('button', { name: 'Close anyway' });
/** A close attempt whose save fails for good; the user keeps the window open. */
async function failOneClose(page: Page) {
  await page.keyboard.insertText(' one');
  await closeWindow(page);
  await expect.poll(() => held(page)).toHaveLength(1);
  await failForGood(page);
  await keepOpen(page).click();
  await expect(dialogs(page)).toHaveCount(0);
  expect(await destroyed(page)).toBe(0);
}

test.describe('closing the window', () => {
  test('every attempt saves what was typed, also after a failed one', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await failOneClose(page);
    await holdOff(page);
    await typeAtEnd(page, ' two');
    await closeWindow(page);
    await expect.poll(() => destroyed(page)).toBe(1);
    expect(await disk(page)).toContain(' one two');
  });

  test('a save that fails and lands on a retry closes the window by itself', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.keyboard.insertText(' one');
    await closeWindow(page);
    await expect.poll(() => held(page)).toHaveLength(1);
    await fail(page);
    await expect(closeAnyway(page)).toBeVisible();
    await expect(dialogs(page)).toHaveCount(1);
    await expect.poll(() => held(page), { timeout: 8000 }).toHaveLength(1);
    expect(await destroyed(page)).toBe(0);
    await release(page);
    await expect.poll(() => destroyed(page)).toBe(1);
    await expect(dialogs(page)).toHaveCount(0);
    expect(await disk(page)).toContain(' one');
  });

  test('a notice of a failed save that is already up gives way to one dialog', async ({ page }) => {
    await openLoose(page);
    await typeIntoSave(page, ' one');
    await failForGood(page);
    await expect(ok(page)).toBeVisible();
    await closeWindow(page);
    await expect.poll(() => held(page), { timeout: 8000 }).toHaveLength(1);
    await fail(page);
    await expect(closeAnyway(page)).toBeVisible();
    await expect(dialogs(page)).toHaveCount(1);
    await expect.poll(() => held(page), { timeout: 12000 }).toHaveLength(1);
    await release(page);
    await expect.poll(() => destroyed(page)).toBe(1);
  });

  test('"Close anyway" closes', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.keyboard.insertText(' one');
    await closeWindow(page);
    await expect.poll(() => held(page)).toHaveLength(1);
    await failForGood(page);
    await closeAnyway(page).click();
    await expect.poll(() => destroyed(page)).toBe(1);
  });

  test('a second press while the dialog is up waits briefly, then closes', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.keyboard.insertText(' one');
    await closeWindow(page);
    await expect.poll(() => held(page)).toHaveLength(1);
    await failForGood(page);
    await expect(closeAnyway(page)).toBeVisible();
    await closeWindow(page);
    await page.waitForTimeout(500);
    expect(await destroyed(page)).toBe(0);
    await expect.poll(() => destroyed(page), { timeout: 6000 }).toBe(1);
  });

  test("the title bar's close button works while a dialog is up", async ({ page }) => {
    await openLoose(page);
    const box = (await page.getByRole('button', { name: 'Close window' }).boundingBox())!;
    await typeIntoSave(page, ' one');
    await failForGood(page);
    await expect(ok(page)).toBeVisible();
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect.poll(() => page.evaluate(() => (window as any).fixtureCalls
      .filter((call: any) => call.command === 'plugin:window|close').length)).toBe(1);
  });

  test('a double press while the save takes a moment keeps the text', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.keyboard.insertText(' one');
    await closeWindow(page);
    await closeWindow(page);
    await page.waitForTimeout(500);
    expect(await destroyed(page)).toBe(0);
    await release(page);
    await expect.poll(() => destroyed(page)).toBeGreaterThan(0);
    expect(await disk(page)).toContain(' one');
  });

  test('a double press while the save never ends closes after about 2 s', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.keyboard.insertText(' one');
    await closeWindow(page);
    await closeWindow(page);
    await page.waitForTimeout(1200);
    expect(await destroyed(page)).toBe(0);
    await expect.poll(() => destroyed(page), { timeout: 4000 }).toBe(1);
  });

  test('a slow attempt says that it is saving', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.keyboard.insertText(' one');
    await closeWindow(page);
    await expect(page.getByText('Saving...')).toBeVisible({ timeout: 4000 });
    await release(page);
    await expect.poll(() => destroyed(page)).toBe(1);
    await expect(page.getByText('Saving...')).toHaveCount(0);
  });

  test('a fault while closing still closes', async ({ page }) => {
    await openLoose(page, undefined, '&slowsave');
    await page.evaluate(() => {
      const dispatch = window.dispatchEvent.bind(window);
      window.dispatchEvent = (event: Event) => {
        if (event.type === 'prism-editor-flush') throw new Error('fixture fault');
        return dispatch(event);
      };
    });
    await closeWindow(page);
    await expect.poll(() => destroyed(page)).toBe(1);
  });
});

test('closing the note saves what still waits for its autosave', async ({ page }) => {
  await openLoose(page, undefined, '&slowsave');
  await page.keyboard.insertText(' one');
  await tool(page, 'ui_close_note');
  await expect.poll(async () => (await held(page)).at(-1) ?? '').toContain(' one');
  await release(page);
  await expect.poll(() => disk(page)).toContain(' one');
});

test('closing the note during a slow save writes the newer text too', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await tool(page, 'ui_close_note');
  await release(page);
  await expect.poll(() => held(page)).toHaveLength(1);
  await release(page);
  await expect.poll(() => disk(page)).toContain(' one two');
});

test('the vault is switched only after the typed text is written', async ({ page }) => {
  await openLoose(page, undefined, '&slowsave&vault-switch');
  const opened = () => page.evaluate(() => (window as any).fixtureCalls
    .some((call: any) => call.command === 'open_vault' && call.args.vaultPath === '/vault2'));
  await page.keyboard.insertText(' one');
  await page.locator('.sidebar').getByRole('button', { name: 'Change vault folder' }).click();
  await expect.poll(async () => (await held(page)).at(-1) ?? '').toContain(' one');
  await page.waitForTimeout(700);
  expect(await opened()).toBe(false);
  await release(page);
  await expect.poll(opened).toBe(true);
  expect(await disk(page)).toContain(' one');
});

test('deleting the open note does not write it back', async ({ page }) => {
  await openLoose(page, undefined, '&slowsave');
  await holdOff(page);
  await page.keyboard.insertText(' one');
  await row(page, LOOSE).hover();
  await row(page, LOOSE).getByTitle('Delete Note').click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(row(page, LOOSE)).toHaveCount(0);
  await page.waitForTimeout(500);
  const commands = await page.evaluate(() => (window as any).fixtureCalls
    .map((call: any) => call.command).filter((command: string) => command === 'write_file' || command === 'delete_file'));
  expect(commands.at(-1)).toBe('delete_file');
});

test.describe('a large note that was changed outside the app', () => {
  const big = `# Large\n\n${'A line of a long note.\n'.repeat(52_000)}`;
  const theirs = `THEIRS\n${big}`;
  const changeOutside = (page: Page) => page.evaluate(({ path, theirs }) => {
    (window as any).fixtureNoteContents[path] = theirs;
    (window as any).fixtureRevisions = { [path]: 'outside' };
  }, { path: LOOSE, theirs });
  const copies = (page: Page) => page.evaluate(() => Object.entries((window as any).fixtureNoteContents as Record<string, string>)
    .filter(([path, content]) => path.includes('(conflict copy ') && content.length > 0)
    .map(([path, content]) => ({ path, content })));

  test('keeps both versions and says where the typed one is', async ({ page }) => {
    await openLoose(page, big);
    await holdOff(page);
    await changeOutside(page);
    await page.keyboard.insertText(' mine');
    await expect(page.getByRole('alertdialog')).toContainText(/Loose \(conflict copy \d{4}-\d\d-\d\d \d{4}\)\.md/, { timeout: 10000 });
    await ok(page).click();
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    const [copy] = await copies(page);
    expect(copy.path).toMatch(/^\/vault\/Loose \(conflict copy [\d -]+\)\.md$/);
    expect(copy.content.endsWith(' mine')).toBe(true);
    expect(await disk(page)).toBe(theirs);
    expect(await text(page)).toBe(theirs);
    await expect(status(page)).toHaveText('Saved');
    await expect(row(page, copy.path)).toHaveCount(1);
    await typeAtEnd(page, ' later');
    await expect.poll(async () => (await disk(page)).endsWith(' later'), { timeout: 8000 }).toBe(true);
    expect(await disk(page)).toContain('THEIRS');
  });

  test('takes a free name for the copy', async ({ page }) => {
    await openLoose(page, big);
    await holdOff(page);
    await changeOutside(page);
    await page.evaluate(() => {
      const two = (value: number) => String(value).padStart(2, '0');
      for (const later of [0, 60_000]) {
        const at = new Date(Date.now() + later);
        const stamp = `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())} ${two(at.getHours())}${two(at.getMinutes())}`;
        (window as any).fixtureNoteContents[`/vault/Loose (conflict copy ${stamp}).md`] = '';
      }
    });
    await page.keyboard.insertText(' mine');
    await expect(page.getByRole('alertdialog')).toContainText(/ \d{4} 2\)\.md/, { timeout: 10000 });
  });

  test('stays as it was when the copy cannot be written', async ({ page }) => {
    await openLoose(page, big);
    await holdOff(page);
    await changeOutside(page);
    await page.evaluate(() => { (window as any).fixtureCreateFails = true; });
    await page.keyboard.insertText(' mine');
    await expect(page.getByRole('alertdialog')).toContainText('CONFLICT', { timeout: 10000 });
    await ok(page).click();
    await expect(status(page)).toHaveText('Unsaved changes');
    expect((await text(page)).endsWith(' mine')).toBe(true);
    expect(await disk(page)).toBe(theirs);
  });
});

test.describe('a save that found the database busy', () => {
  test('is tried again until it lands, without another dialog', async ({ page }) => {
    await openLoose(page);
    await typeIntoSave(page, ' one');
    await fail(page);
    await expect(busy(page)).toBeVisible();
    await expect.poll(() => held(page), { timeout: 5000 }).toHaveLength(1);
    await fail(page);
    await expect.poll(() => held(page), { timeout: 9000 }).toHaveLength(1);
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    await expect(status(page)).toHaveText('Unsaved changes');
    await release(page);
    await expect(status(page)).toHaveText('Saved');
    await expect(busy(page)).toHaveCount(0);
    expect(await disk(page)).toContain(' one');
  });

  test('leaves the keyboard with the writer', async ({ page }) => {
    await openLoose(page);
    await typeIntoSave(page, ' one');
    await fail(page);
    await expect(busy(page)).toBeVisible();
    await page.keyboard.insertText(' two');
    expect(await text(page)).toContain(' one two');
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    await releaseUntilSaved(page);
    await expect(busy(page)).toHaveCount(0);
    expect(await disk(page)).toContain(' one two');
  });

  test('is reported in a dialog when it lasts half a minute', async ({ page }) => {
    await page.clock.install();
    await openLoose(page);
    await typeIntoSave(page, ' one');
    await fail(page);
    await expect(busy(page)).toBeVisible();
    await page.clock.fastForward(31_000);
    await expect(page.getByRole('alertdialog')).toContainText('database is locked');
    await expect(busy(page)).toHaveCount(0);
  });

  test('is tried again for a note that is no longer open', async ({ page }) => {
    await openLoose(page);
    await typeIntoSave(page, ' one');
    await row(page, OTHER).click();
    await expect(source(page)).toContainText('# Field notes');
    await fail(page);
    await expect.poll(() => held(page), { timeout: 5000 }).toHaveLength(1);
    await release(page);
    await expect.poll(() => disk(page)).toContain(' one');
    await expect(source(page)).toContainText('# Field notes');
  });

  test('is not tried again once newer text is written', async ({ page }) => {
    await openLoose(page);
    await typeIntoSave(page, ' one');
    await fail(page);
    await expect(busy(page)).toBeVisible();
    await source(page).click();
    await page.keyboard.press('Control+End');
    await page.keyboard.insertText(' two');
    await releaseUntilSaved(page);
    expect(await disk(page)).toContain(' one two');
    const writes = await writeCount(page);
    await page.waitForTimeout(3000);
    expect(await writeCount(page)).toBe(writes);
  });
});

test('text typed while a restored version is being saved stays', async ({ page }) => {
  await openLoose(page);
  await page.evaluate((path) => {
    (window as any).fixtureVersions = [{ note_path: path, version_id: 1, content: '# Loose\n\nOLD VERSION\n', created_at: '2026-01-01 10:00:00' }];
  }, LOOSE);
  await source(page).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Version History' }).click();
  await page.getByRole('button', { name: 'Restore Version' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Restore', exact: true }).click();
  await expect.poll(async () => (await held(page)).at(-1) ?? '').toContain('OLD VERSION');
  await page.waitForTimeout(200);
  // The history panel lies over the editor until the restore has finished.
  await page.evaluate(() => {
    const view = (document.querySelector('.cm-content') as any).cmTile.root.view;
    view.focus();
    view.dispatch({ selection: { anchor: view.state.doc.length } });
  });
  await page.keyboard.insertText(' after');
  await releaseUntilSaved(page);
  expect(await text(page)).toContain('OLD VERSION');
  expect(await text(page)).toContain(' after');
  expect(await disk(page)).toContain('OLD VERSION');
  expect(await disk(page)).toContain(' after');
});

test('text typed while an accepted link suggestion is being saved stays', async ({ page }) => {
  await openLoose(page, '# Loose\n\nField notes explain flow.\n', '&research&mentions');
  const hub = page.locator('.linkhub-panel');
  const picker = hub.getByLabel('Choose note for Field notes');
  if (await picker.count()) await picker.selectOption({ index: 1 });
  const approve = hub.getByRole('button', { name: 'Approve suggestion' }).first();
  await approve.scrollIntoViewIfNeeded();
  await approve.click();
  await expect.poll(async () => (await held(page)).at(-1) ?? '').toContain('[[');
  await typeAtEnd(page, ' after');
  await releaseUntilSaved(page);
  for (const written of [await text(page), await disk(page)]) {
    expect(written).toContain('[[');
    expect(written).toContain(' after');
  }
});

test('text typed while an auto-linked save runs stays', async ({ page }) => {
  await openLoose(page, '# Loose\n\nHidden Note explains flow.\n', '&unloaded&mentions&autolink');
  await expect(page.locator('.linkhub-panel').getByRole('button', { name: 'Approve suggestion' }).first()).toBeAttached();
  await page.keyboard.insertText('one');
  await expect.poll(async () => (await held(page)).at(-1) ?? '', { timeout: 8000 }).toContain('[[Hidden Note]]');
  await page.keyboard.insertText(' two');
  await releaseUntilSaved(page);
  for (const written of [await text(page), await disk(page)]) {
    expect(written).toContain('[[Hidden Note]] explains flow.');
    expect(written).toContain('one two');
  }
});

const IN_USE = 'The process cannot access the file because it is being used by another process. (os error 32)';
const notMoved = (page: Page) => page.getByText(/was not renamed or moved because another program is using it\. Nothing was lost/);
const progress = (page: Page, state: 'done' | 'failed', kind: 'note' | 'folder', from: string, to: string) => page.evaluate(
  (payload) => (window as any).fixtureEmit('vault-relocation-progress', payload),
  { relocationId: 'r1', vaultPath: '/vault', kind, oldRelativePath: from, newRelativePath: to, state, movedItems: 0, totalItems: 1, error: state === 'failed' ? IN_USE : null });
/**
 * What the backend does when a move fails: the files are back at the old place,
 * then it says so. `delta` is false when all it can ask for is a re-read.
 */
async function putBack(page: Page, kind: 'note' | 'folder', from: string, to: string, delta = true) {
  await page.evaluate(({ kind, from, to, delta }) => {
    const fixture = window as any;
    const inside = (rel: string) => (kind === 'note' ? rel === to : rel.startsWith(`${to}/`));
    fixture.fixtureSetVaultFiles(fixture.fixtureVaultFiles().map((file: any) => {
      if (!inside(file.relativePath)) return file;
      const relativePath = from + file.relativePath.slice(to.length);
      const path = `/vault/${relativePath}`;
      const contents = fixture.fixtureNoteContents;
      if (contents[file.path] !== undefined) { contents[path] = contents[file.path]; delete contents[file.path]; }
      if (!delta) fixture.fixtureMissing = [...(fixture.fixtureMissing ?? []), file.path];
      const name = relativePath.split('/').pop();
      return { ...file, path, relativePath, name, title: name.replace(/\.md$/, '') };
    }));
    if (delta) {
      fixture.fixtureEmit('vault-tree-delta', {
        vaultPath: '/vault', revision: 50, kind: 'moved',
        movedEntries: [{ kind, oldRelativePath: to, newRelativePath: from }],
      });
    } else {
      fixture.fixtureEmit('vault-tree-resync', { vaultPath: '/vault', revision: 50, reason: 'bulk' });
    }
  }, { kind, from, to, delta });
  await progress(page, 'failed', kind, from, to);
}
const writtenUnder = (page: Page, prefix: string) => page.evaluate((prefix) => (window as any).fixtureCalls
  .filter((call: any) => call.command === 'write_file' && call.args.filePath.startsWith(prefix))
  .map((call: any) => call.args.filePath), prefix);
const existing = (page: Page, prefix: string) => page.evaluate((prefix) => Object.keys((window as any).fixtureNoteContents)
  .filter((path) => path.startsWith(prefix)), prefix);
const renameDialog = async (page: Page, name: string) => {
  await page.getByRole('dialog').getByRole('textbox').fill(name);
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
};
async function renameNote(page: Page, path: string, name: string) {
  await row(page, path).hover();
  await row(page, path).getByTitle('Rename Note').click();
  await renameDialog(page, name);
  await expect(row(page, `/vault/${name}.md`)).toHaveCount(1);
}
/** One save runs, one waits behind it and one still waits for its delay. */
async function typeDuringMove(page: Page) {
  await source(page).click();
  await page.keyboard.press('Control+End');
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await pause(page);
  await page.keyboard.insertText(' three');
}
const failInUse = (page: Page) => page.evaluate((error) => (window as any).fixtureHeldWrites.shift().fail(error), IN_USE);

test('a rename that fails is followed back, with everything typed meanwhile', async ({ page }) => {
  const errors = await openLoose(page, undefined, '&overlay-rename');
  await holdOff(page);
  await renameNote(page, LOOSE, 'Looser');
  await hold(page);
  await typeDuringMove(page);
  await putBack(page, 'note', 'Loose.md', 'Looser.md');
  await failInUse(page);
  await releaseUntilSaved(page);
  await expect(row(page, LOOSE)).toHaveCount(1);
  await expect.poll(() => disk(page)).toContain(' one two three');
  expect(await text(page)).toContain(' one two three');
  expect(await existing(page, '/vault/Looser')).toEqual([]);
  await expect(notMoved(page)).toHaveCount(1);
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  expect(errors).toEqual([]);
});

for (const [name, delta] of [['is followed back', true], ['only asks for a re-read', false]] as const) {
  test(`a folder rename that fails and ${name} keeps the open note's text`, async ({ page }) => {
    const errors = await openLoose(page, undefined, '&overlay-rename');
    await row(page, OTHER).click();
    await expect(source(page)).toContainText('# Field notes');
    await holdOff(page);
    await page.locator('[data-folder-path="Research"]').first().click({ button: 'right' });
    await page.getByRole('menuitem', { name: /Rename/ }).click();
    await renameDialog(page, 'Later');
    const moved = '/vault/Later/Field notes.md';
    await expect(row(page, moved)).toHaveCount(1);
    await hold(page);
    await typeDuringMove(page);
    await putBack(page, 'folder', 'Research', 'Later', delta);
    await failInUse(page);
    await releaseUntilSaved(page);
    await expect.poll(() => disk(page, OTHER)).toContain(' one two three');
    expect(await text(page)).toContain(' one two three');
    expect(await existing(page, '/vault/Later')).toEqual([]);
    await expect(notMoved(page)).toHaveCount(1);
    expect(errors).toEqual([]);
  });
}

test('an outside rename during a save does not bring the old name back', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.keyboard.insertText(' two');
  await pause(page);
  await page.evaluate(() => {
    const fixture = window as any;
    fixture.fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault', revision: 50, kind: 'moved',
      movedEntries: [{ kind: 'note', oldRelativePath: 'Loose.md', newRelativePath: 'Elsewhere.md' }],
    });
    fixture.fixtureHeldWrites.shift().fail('The system cannot find the file specified. (os error 2)');
  });
  await releaseUntilSaved(page);
  await expect.poll(() => disk(page, '/vault/Elsewhere.md')).toContain(' one two');
  expect(await existing(page, LOOSE)).toEqual([]);
});

test.describe('the heading after a rename', () => {
  /** Another note is open, so the renamed one has to be read from disk. */
  async function openOther(page: Page, content: string) {
    await page.goto(`${URL}?view=editor&overlay-rename`);
    await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
    await page.evaluate(({ path, content }) => { (window as any).fixtureNoteContents[path] = content; }, { path: LOOSE, content });
    await row(page, OTHER).click();
    await expect(source(page)).toContainText('# Field notes');
  }
  const RENAMED = '/vault/Looser.md';

  test('is not written when the note cannot be read', async ({ page }) => {
    await openOther(page, '# Loose\n\nbody\n');
    await page.evaluate((path) => { (window as any).fixtureMissing = [path]; }, RENAMED);
    await renameNote(page, LOOSE, 'Looser');
    await progress(page, 'done', 'note', 'Loose.md', 'Looser.md');
    await page.waitForTimeout(700);
    expect(await writtenUnder(page, RENAMED)).toEqual([]);
    expect(await disk(page, RENAMED)).toBe('# Loose\n\nbody\n');
  });

  test('is written once the move has finished', async ({ page }) => {
    await openOther(page, '# Loose\n\nbody\n');
    await renameNote(page, LOOSE, 'Looser');
    await page.waitForTimeout(700);
    expect(await writtenUnder(page, RENAMED)).toEqual([]);
    await progress(page, 'done', 'note', 'Loose.md', 'Looser.md');
    await expect.poll(() => disk(page, RENAMED)).toBe('# Looser\n\nbody\n');
  });

  test('goes into a note that is really empty', async ({ page }) => {
    await openOther(page, '');
    await renameNote(page, LOOSE, 'Looser');
    await progress(page, 'done', 'note', 'Loose.md', 'Looser.md');
    await expect.poll(() => disk(page, RENAMED)).toContain('# Looser');
  });

  test('is never written when the move fails late', async ({ page }) => {
    await openLoose(page, '# Loose\n\nbody\n', '&overlay-rename');
    await holdOff(page);
    await renameNote(page, LOOSE, 'Looser');
    await page.waitForTimeout(1000);
    await putBack(page, 'note', 'Loose.md', 'Looser.md');
    await expect(row(page, LOOSE)).toHaveCount(1);
    await expect(row(page, RENAMED)).toHaveCount(0);
    await page.waitForTimeout(700);
    expect(await writtenUnder(page, RENAMED)).toEqual([]);
    expect(await disk(page)).toBe('# Loose\n\nbody\n');
    expect(await text(page)).toBe('# Loose\n\nbody\n');
    await typeAtEnd(page, 'more');
    await expect.poll(() => disk(page)).toContain('more');
    expect(await writtenUnder(page, RENAMED)).toEqual([]);
  });

  test('keeps what is typed while the note is being renamed', async ({ page }) => {
    await openLoose(page, '# Loose\n\nbody\n', '&overlay-rename');
    await holdOff(page);
    await renameNote(page, LOOSE, 'Looser');
    await typeAtEnd(page, 'typed');
    await progress(page, 'done', 'note', 'Loose.md', 'Looser.md');
    await expect.poll(() => disk(page, RENAMED)).toBe('# Looser\n\nbody\ntyped');
    expect(await text(page)).toBe('# Looser\n\nbody\ntyped');
  });
});

test('a save of a note that is gone says so in plain words', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' one');
  await page.evaluate(() => (window as any).fixtureHeldWrites.shift().fail('Path is outside the active vault'));
  await expect(page.getByRole('alertdialog')).toContainText('no longer exists at that place');
  await expect(page.getByRole('alertdialog')).toContainText('Your text is kept');
});

test('a retried save whose conflict copy cannot be written says so and keeps the text', async ({ page }) => {
  await openLoose(page);
  await typeIntoSave(page, ' mine');
  await fail(page);
  await expect(busy(page)).toBeVisible();
  await expect.poll(() => held(page), { timeout: 5000 }).toHaveLength(1);
  await page.evaluate(() => {
    (window as any).fixtureCreateFails = true;
    (window as any).fixtureHeldWrites.shift().fail('CONFLICT: Note changed on disk');
  });
  await expect(page.getByRole('alert').filter({ hasText: 'Your text is kept in Prism, not saved' })).toContainText('Loose');
  await expect(status(page)).toHaveText('Unsaved changes');
  expect(await text(page)).toContain(' mine');
  expect((await disk(page)) ?? '').not.toContain(' mine');
});
