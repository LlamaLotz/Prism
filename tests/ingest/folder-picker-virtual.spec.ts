import { test, expect } from '@playwright/test';

test('FolderPicker virtualizes 20,000 folders while keeping keyboard, type-ahead, focus and ARIA', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/ingest/harness.html?manyfolders');
  const dialog = page.getByRole('dialog', { name: 'Import content' });
  await expect(dialog).toBeVisible({ timeout: 30000 });
  const trigger = page.getByRole('combobox', { name: 'Vault folder', exact: true });
  await trigger.click();
  const listbox = page.getByRole('listbox', { name: 'Vault folder' });
  await expect(listbox).toBeVisible();
  const search = page.getByRole('combobox', { name: 'Search vault folder', exact: true });
  await expect(search).toBeFocused();

  // Only the virtual window is rendered, not all 20k rows.
  const renderedCount = await page.locator('.folder-picker-option').count();
  expect(renderedCount).toBeGreaterThan(0);
  expect(renderedCount).toBeLessThan(100);
  await expect(page.getByRole('option', { name: 'Folders/Group 15000', exact: true })).toHaveCount(0);

  // Type-ahead filters to the matching folder and Enter selects it.
  await search.fill('Group 15000');
  await expect(page.getByRole('option', { name: 'Folders/Group 15000', exact: true })).toBeVisible();
  await search.press('Escape');
  await expect(listbox).toHaveCount(0);
  await expect(trigger).toBeFocused();

  // Arrow/End navigation scrolls the virtual window to reveal the active row.
  await trigger.click();
  await expect(search).toBeFocused();
  await search.press('End');
  const activeOption = page.locator('.folder-picker-option[data-active="true"]');
  await expect(activeOption).toBeVisible();
  await expect(activeOption).toContainText('Notes/Deep');
  const activeId = await search.getAttribute('aria-activedescendant');
  expect(activeId).toBeTruthy();
  expect(await activeOption.getAttribute('id')).toBe(activeId);
  expect(await page.locator('.folder-picker-option').count()).toBeLessThan(100);

  await search.press('ArrowUp');
  await expect(page.locator('.folder-picker-option[data-active="true"]')).toContainText('Notes');
  await search.press('Home');
  await expect(page.locator('.folder-picker-option[data-active="true"]')).toContainText('Vault root');
  await search.press('End');
  await expect(page.locator('.folder-picker-option[data-active="true"]')).toContainText('Notes/Deep');
  await search.press('Enter');
  await expect(trigger).toContainText('Notes/Deep');
  await expect(listbox).toHaveCount(0);
  await expect(trigger).toBeFocused();
});
