import { test, expect, type Page } from '@playwright/test';

const boot = async (page: Page, theme = 'industrial', mode = 'dark') => {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`/tests/notebook/app-harness.html?view=notebook&source-chooser&theme=${theme}&mode=${mode}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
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

    // Checking a single note adds only that note.
    await thiruvalluvar.check();
    await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's3']);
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

test('dropping notes and checked selections onto the Sources drop zone', async ({ page }) => {
  await boot(page);
  const zone = page.locator('[data-source-drop-zone]');
  await expect(zone).toBeVisible();
  await expect(zone).toContainText('Drop notes here to add as sources');

  // Native HTML5 drag: custom MIME payload + highlighted drop target + drop.
  const dragStart = await page.evaluate(() => {
    const source = document.querySelector('[data-note-path="/vault/Loose.md"]')!;
    const drop = document.querySelector('[data-source-drop-zone]')!;
    const dataTransfer = new DataTransfer();
    (window as any).__sourceDragTransfer = dataTransfer;
    source.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer }));
    const payload = dataTransfer.getData('application/x-prism-note-paths');
    drop.dispatchEvent(new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer }));
    drop.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer }));
    return payload;
  });
  expect(JSON.parse(dragStart)).toEqual(['Loose.md']);
  await expect(zone).toHaveAttribute('data-over', 'true');
  await expect(zone).toContainText('Release to add sources');

  await page.evaluate(() => {
    const source = document.querySelector('[data-note-path="/vault/Loose.md"]')!;
    const drop = document.querySelector('[data-source-drop-zone]')!;
    const dataTransfer = (window as any).__sourceDragTransfer as DataTransfer;
    drop.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer }));
    source.dispatchEvent(new DragEvent('dragend', { bubbles: true, cancelable: true, dataTransfer }));
  });
  await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's4']);
  await expect(page.getByText('Added 1 source to “Learning across disciplines”.', { exact: true })).toBeVisible();
  await expect(page.getByRole('checkbox', { name: 'Include Loose as notebook source' })).toBeChecked();
  await expect(page.getByText('Learning across disciplines · 2 sources', { exact: true })).toBeVisible();

  // Dragging a checked note carries the whole checked selection.
  await page.getByRole('checkbox', { name: 'Include Testing fundamentals as notebook source' }).check();
  await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's4', 's2']);
  const multiPayload = await page.evaluate(() => {
    const source = document.querySelector('[data-note-path="/vault/Loose.md"]')!;
    const dataTransfer = new DataTransfer();
    source.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer }));
    return dataTransfer.getData('application/x-prism-note-paths');
  });
  const draggedPaths = JSON.parse(multiPayload) as string[];
  expect(new Set(draggedPaths)).toEqual(new Set(['Loose.md', 'Literature/திருக்குறள்.md', 'Computer Science/Testing.md']));
  await page.evaluate(() => {
    document.querySelector('[data-note-path="/vault/Loose.md"]')!.dispatchEvent(
      new DragEvent('dragend', { bubbles: true, cancelable: true }),
    );
  });
  // The same drop is deduplicated by the notebook.
  const before = await savedSourceIds(page);
  await page.evaluate((paths) => {
    const drop = document.querySelector('[data-source-drop-zone]')!;
    const dataTransfer = new DataTransfer();
    dataTransfer.setData('application/x-prism-note-paths', JSON.stringify(paths));
    drop.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer }));
  }, draggedPaths);
  await expect(page.getByText('Those notes are already sources in this notebook.', { exact: true })).toBeVisible();
  expect(await savedSourceIds(page)).toEqual(before);

  // Pointer-drag fallback from the sidebar row highlights the zone and drops.
  await page.getByRole('checkbox', { name: 'Include Loose as notebook source' }).uncheck();
  await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's2']);
  const pointerStart = await page.evaluate(() => {
    const source = document.querySelector('[data-note-path="/vault/Loose.md"]') as HTMLElement;
    const drop = document.querySelector('[data-source-drop-zone]') as HTMLElement;
    source.scrollIntoView({ block: 'nearest' });
    const sourceRect = source.getBoundingClientRect();
    const dropRect = drop.getBoundingClientRect();
    const startX = sourceRect.left + 48;
    const startY = sourceRect.top + sourceRect.height / 2;
    const endX = dropRect.left + dropRect.width / 2;
    const endY = dropRect.top + dropRect.height / 2;
    (window as any).__sourcePointerEnd = { endX, endY };
    source.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, clientX: startX, clientY: startY }));
    window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, clientX: startX + 10, clientY: startY + 4 }));
    window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, clientX: endX, clientY: endY }));
    return { endX, endY };
  });
  expect(pointerStart.endX).toBeGreaterThan(0);
  await expect(zone).toHaveAttribute('data-over', 'true');
  await page.evaluate(() => {
    const { endX, endY } = (window as any).__sourcePointerEnd;
    window.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, clientX: endX, clientY: endY }));
  });
  await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's2', 's4']);
  await expect(zone).not.toHaveAttribute('data-over', 'true');
});
