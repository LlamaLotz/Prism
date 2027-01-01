import { test, expect, type Page } from '@playwright/test';

// Deleted notes and folders can be brought back: the toast's Undo and the list
// in Settings > Vault.
const URL = '/tests/notebook/app-harness.html';
const LOOSE = '/vault/Loose.md';

const row = (page: Page, path: string) => page.locator(`[data-note-path="${path}"]`);
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).fixtureCalls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const dialog = (page: Page) => page.getByRole('alertdialog');
const deletedToast = (page: Page, title: string) => page.locator('.toast').filter({ hasText: `Deleted “${title}”.` });
const section = (page: Page) => page.getByRole('region', { name: 'Recently deleted' });

async function open(page: Page, query = '') {
  await page.goto(`${URL}?view=editor${query}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
}

async function deleteNote(page: Page, path: string) {
  await row(page, path).hover();
  await row(page, path).getByTitle('Delete Note').click();
  await dialog(page).getByRole('button', { name: 'Delete', exact: true }).click();
}

async function openSettings(page: Page) {
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  await expect(section(page)).toBeVisible();
}

test('a deleted note comes back with Undo, from the keyboard', async ({ page }) => {
  await open(page);
  await row(page, LOOSE).click();
  await row(page, LOOSE).hover();
  await row(page, LOOSE).getByTitle('Delete Note').click();
  await expect(dialog(page)).toContainText('You can restore it from Recently deleted for 30 days.');
  await expect(dialog(page)).not.toContainText('cannot be undone');
  await dialog(page).getByRole('button', { name: 'Delete', exact: true }).click();

  await expect(row(page, LOOSE)).toHaveCount(0);
  const undo = deletedToast(page, 'Loose').getByRole('button', { name: 'Undo' });
  await undo.focus();
  await expect(undo).toBeFocused();
  await page.keyboard.press('Enter');

  await expect(row(page, LOOSE)).toBeVisible();
  await expect(page.locator('.cm-content')).toContainText('fixture note');
  await expect(deletedToast(page, 'Loose')).toHaveCount(0);
  expect(await calls(page, 'restore_trash_item')).toEqual([{ id: 't1' }]);
});

test('the Undo toast leaves after about ten seconds', async ({ page }) => {
  await open(page);
  await deleteNote(page, LOOSE);
  await expect(deletedToast(page, 'Loose')).toBeVisible();
  await page.mouse.move(0, 0);
  await page.waitForTimeout(6000);
  await expect(deletedToast(page, 'Loose')).toBeVisible();
  await expect(deletedToast(page, 'Loose')).toHaveCount(0, { timeout: 8000 });
});

test('a deleted folder comes back with Undo', async ({ page }) => {
  await open(page);
  await page.locator('.sidebar').getByText('Research', { exact: true }).first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Delete Folder…' }).click();
  await expect(dialog(page)).toContainText('1 note');
  await expect(dialog(page)).toContainText('You can restore it from Recently deleted for 30 days.');
  await dialog(page).getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(row(page, '/vault/Research/Field notes.md')).toHaveCount(0);
  await deletedToast(page, 'Research').getByRole('button', { name: 'Undo' }).click();
  await expect(page.locator('.sidebar').getByText('Research', { exact: true }).first()).toBeVisible();
});

test('a note whose typed text cannot be written is not deleted', async ({ page }) => {
  await open(page, '&slowsave');
  await row(page, LOOSE).click();
  await expect(page.locator('.cm-content')).toContainText('fixture note');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Control+End');
  await page.evaluate(() => { (window as any).fixtureHoldWrites = true; });
  await page.keyboard.insertText(' typed');
  await deleteNote(page, LOOSE);
  await expect.poll(() => page.evaluate(() => (window as any).fixtureHeldWrites.length)).toBe(1);
  expect(await calls(page, 'delete_file')).toEqual([]);
  // Every save of the text fails, the queued ones too.
  await expect(async () => {
    await page.evaluate(() => (window as any).fixtureHeldWrites.splice(0).forEach((write: any) => write.fail()));
    await expect(dialog(page).filter({ hasText: 'Nothing was deleted.' })).toBeVisible({ timeout: 500 });
  }).toPass();
  await expect(dialog(page)).toContainText('Nothing was deleted.');
  expect(await calls(page, 'delete_file')).toEqual([]);
  await expect(row(page, LOOSE)).toBeVisible();
});

test('the Settings list restores, deletes for good and empties', async ({ page }) => {
  await open(page);
  await openSettings(page);
  await expect(section(page)).toContainText('for 30 days');
  await expect(section(page)).toContainText('Nothing here.');
  await page.keyboard.press('Escape');
  await deleteNote(page, LOOSE);
  await deleteNote(page, '/vault/Research/Field notes.md');
  await deleteNote(page, '/vault/Drafts/Field notes.md');
  await openSettings(page);
  const items = section(page).getByRole('listitem');
  await expect(items).toHaveCount(3);
  await expect(items.nth(2)).toContainText('Loose');
  await expect(items.nth(2)).toContainText('Top of the vault');
  await expect(items.nth(0)).toContainText('In Drafts');

  await items.nth(2).getByRole('button', { name: 'Restore Loose' }).focus();
  await page.keyboard.press('Enter');
  await expect(items).toHaveCount(2);
  // Focus stays in the list.
  await expect(items.nth(1).getByRole('button', { name: /Restore/ })).toBeFocused();

  await items.nth(0).getByRole('button', { name: /for good/ }).click();
  await expect(dialog(page)).toContainText('cannot be restored');
  await dialog(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(items).toHaveCount(2);
  await items.nth(0).getByRole('button', { name: /for good/ }).click();
  await dialog(page).getByRole('button', { name: 'Delete for good' }).click();
  await expect(items).toHaveCount(1);

  await section(page).getByRole('button', { name: 'Empty', exact: true }).click();
  await dialog(page).getByRole('button', { name: 'Empty', exact: true }).click();
  await expect(section(page)).toContainText('Nothing here.');
  expect(await calls(page, 'empty_trash')).toHaveLength(1);
});

test('the list says when it cannot be read and can try again', async ({ page }) => {
  await open(page, '&trash-error&trash=1');
  await openSettings(page);
  await expect(section(page).getByRole('alert')).toContainText('could not be read');
  await section(page).getByRole('button', { name: 'Try again' }).click();
  await expect(section(page).getByRole('listitem')).toHaveCount(1);
});

test('the list works with 1,000 entries', async ({ page }) => {
  await open(page, '&trash=1000');
  const started = Date.now();
  await openSettings(page);
  await expect(section(page).getByRole('listitem')).toHaveCount(1000);
  console.log(`1,000 entries shown in ${Date.now() - started} ms`);
  await section(page).getByRole('button', { name: 'Restore Old note 1000', exact: true }).click();
  await expect(section(page).getByRole('listitem')).toHaveCount(999);
});

const SHOTS = process.env.PRISM_SHOTS;
for (const theme of ['industrial', 'gloss']) {
  for (const [name, mode] of [['light', '&mode=light'], ['dark', '&mode=dark'], ['pure-black', '&mode=dark&pure-black']]) {
    test(`looks right: ${theme} ${name}`, async ({ page }) => {
      await open(page, `&theme=${theme}${mode}&trash=4`);
      await deleteNote(page, LOOSE);
      await expect(deletedToast(page, 'Loose')).toBeVisible();
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/${theme}-${name}-toast.png` });
      await openSettings(page);
      await expect(section(page).getByRole('listitem')).toHaveCount(5);
      const box = (await section(page).boundingBox())!;
      expect(box.width).toBeGreaterThan(300);
      if (SHOTS) await section(page).screenshot({ path: `${SHOTS}/${theme}-${name}-settings.png` });
    });
  }
}

test('the deleted list is one Tab stop, with arrow keys between its rows', async ({ page }) => {
  await open(page, '&trash=3');
  await openSettings(page);
  const restore = section(page).getByRole('button', { name: /^Restore / });
  const remove = section(page).getByRole('button', { name: /^Delete .* for good$/ });
  await expect(restore).toHaveCount(3);
  const tabbable = () => section(page).locator('li button[tabindex="0"]').count();
  expect(await tabbable()).toBe(2);

  await restore.nth(0).focus();
  await page.keyboard.press('ArrowDown');
  await expect(restore.nth(1)).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(remove.nth(1)).toBeFocused();
  await page.keyboard.press('End');
  await expect(remove.nth(2)).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(restore.nth(2)).toBeFocused();
  expect(await tabbable()).toBe(2);
  // Tab reaches the other button of this row and then leaves the list.
  await page.keyboard.press('Tab');
  await expect(remove.nth(2)).toBeFocused();
  await page.keyboard.press('Tab');
  expect(await section(page).locator(':focus').count()).toBe(0);
  await page.keyboard.press('Shift+Tab');
  await expect(remove.nth(2)).toBeFocused();
});
