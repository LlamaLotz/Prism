import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

const boot = async (page: Page, theme = 'industrial', mode = 'dark') => {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`/tests/notebook/app-harness.html?view=notebook&source-chooser&theme=${theme}&mode=${mode}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
  await expect(page.locator('[data-note-path="/vault/Literature/Thiruvalluvar.md"]')).toBeVisible();
  await expect(page.getByRole('checkbox', { name: 'Include Thiruvalluvar as notebook source' })).toBeVisible();
};

const savedSourceIds = (page: Page) =>
  page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'saveCollection',
    );
    return calls.at(-1)?.args.payload.sourceIds ?? null;
  });

for (const [theme, mode] of [
  ['industrial', 'dark'],
  ['gloss', 'light'],
] as const) {
  test(`source chooser checkboxes, folder expand rule and indeterminate folder (${theme} ${mode})`, async ({ page }) => {
    await boot(page, theme, mode);

    const thirukkural = page.getByRole('checkbox', { name: 'Include திருக்குறள் · Virtue and learning as notebook source' });
    const thiruvalluvar = page.getByRole('checkbox', { name: 'Include Thiruvalluvar as notebook source' });
    const literature = page.getByRole('checkbox', { name: 'Include all notes in Literature as notebook sources' });
    const folderRow = page.locator('[data-folder-path="Literature"]');

    // Existing source is checked from the active notebook; the other note is not.
    await expect(thirukkural).toBeChecked();
    await expect(thiruvalluvar).not.toBeChecked();
    // Some (not all) notes in Literature are checked -> mixed folder state.
    await expect(literature).not.toBeChecked();
    expect(await literature.evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(true);

    const savesBefore = await page.evaluate(
      () => (window as any).fixtureCalls.filter((c: any) => c.command === 'study_request' && c.args.action === 'saveCollection').length,
    );

    // Clicking a folder row only expands/collapses: never selects its notes.
    await folderRow.getByText('Literature', { exact: true }).click();
    await expect(folderRow).toHaveAttribute('aria-expanded', 'false');
    await expect(thiruvalluvar).toHaveCount(0);
    await folderRow.getByText('Literature', { exact: true }).click();
    await expect(folderRow).toHaveAttribute('aria-expanded', 'true');
    await expect(thiruvalluvar).not.toBeChecked();
    await expect(thirukkural).toBeChecked();
    // Keyboard Space/Enter on the focused folder row toggles it without checking children.
    await folderRow.focus();
    await page.keyboard.press('Space');
    await expect(folderRow).toHaveAttribute('aria-expanded', 'false');
    await page.keyboard.press('Enter');
    await expect(folderRow).toHaveAttribute('aria-expanded', 'true');
    await expect(thiruvalluvar).not.toBeChecked();
    const savesAfterExpand = await page.evaluate(
      () => (window as any).fixtureCalls.filter((c: any) => c.command === 'study_request' && c.args.action === 'saveCollection').length,
    );
    expect(savesAfterExpand).toBe(savesBefore);

    // Checking a single note adds only that note, persisted as distinct
    // normalized `note:<id>` entries.
    await thiruvalluvar.check();
    await expect.poll(() => savedSourceIds(page)).toEqual(['note:s1', 'note:s3']);
    await expect(page.getByText('Learning across disciplines · 2 sources', { exact: true })).toBeVisible();
    await expect(literature).toBeChecked();
    expect(await literature.evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(false);

    // Explicitly clicking the fully-checked folder checkbox unchecks its notes;
    // it must not toggle the folder's expanded state.
    await literature.click();
    await expect.poll(() => savedSourceIds(page)).toEqual([]);
    await expect(thirukkural).not.toBeChecked();
    await expect(thiruvalluvar).not.toBeChecked();
    await expect(folderRow).toHaveAttribute('aria-expanded', 'true');
    await expect(page.getByText('Learning across disciplines · 0 sources', { exact: true })).toBeVisible();

    // Search/tag filtering stays usable while picking sources.
    await page.getByLabel('Search notes').fill('Thiruvalluvar');
    await expect(page.locator('[data-note-path="/vault/Literature/Thiruvalluvar.md"]')).toBeVisible();
    await expect(page.getByRole('checkbox', { name: 'Include Thiruvalluvar as notebook source' })).toBeVisible();
  });
}

test('notebook sources are checkbox-only with no drag-and-drop or drop zone', async ({ page }) => {
  await boot(page);

  // Dragging notes into the notebook was removed outright.
  await expect(page.locator('[data-source-drop-zone]')).toHaveCount(0);
  await expect(page.locator('.study-source-dropzone')).toHaveCount(0);
  await expect(page.getByText('Drop notes here to add as sources')).toHaveCount(0);
  await expect(page.getByText(/Drop notes here|Release to add sources/)).toHaveCount(0);

  const looseRow = page.locator('[data-note-path="/vault/Loose.md"]');
  expect(await looseRow.evaluate((el) => (el as HTMLElement).draggable)).toBe(false);
  const payload = await page.evaluate(() => {
    const source = document.querySelector('[data-note-path="/vault/Loose.md"]')!;
    const dataTransfer = new DataTransfer();
    source.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer }));
    return {
      custom: dataTransfer.getData('application/x-prism-note-paths'),
      text: dataTransfer.getData('text/plain'),
    };
  });
  expect(payload).toEqual({ custom: '', text: '' });

  // Pointer dragging a source-chooser row never mutates the notebook either.
  const savesBefore = await page.evaluate(
    () => (window as any).fixtureCalls.filter((c: any) => c.command === 'study_request' && c.args.action === 'saveCollection').length,
  );
  await page.evaluate(() => {
    const source = document.querySelector('[data-note-path="/vault/Loose.md"]') as HTMLElement;
    const rect = source.getBoundingClientRect();
    const startX = rect.left + 48;
    const startY = rect.top + rect.height / 2;
    source.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, clientX: startX, clientY: startY }));
    window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, clientX: startX + 20, clientY: startY + 10 }));
    window.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, clientX: startX + 20, clientY: startY + 10 }));
  });
  await page.waitForTimeout(200);
  expect(
    await page.evaluate(
      () => (window as any).fixtureCalls.filter((c: any) => c.command === 'study_request' && c.args.action === 'saveCollection').length,
    ),
  ).toBe(savesBefore);

  // Checkboxes still work for single-note selection and unselection.
  const loose = page.getByRole('checkbox', { name: 'Include Loose as notebook source' });
  await loose.check();
  await expect.poll(() => savedSourceIds(page)).toEqual(['note:s1', 'note:s4']);
  await expect(loose).toBeChecked();
  await expect(page.getByText('Learning across disciplines · 2 sources', { exact: true })).toBeVisible();
  await loose.uncheck();
  await expect.poll(() => savedSourceIds(page)).toEqual(['note:s1']);
  await expect(loose).not.toBeChecked();
  await expect(page.getByText('Learning across disciplines · 1 source', { exact: true })).toBeVisible();
});
