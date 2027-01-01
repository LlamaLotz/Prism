import { test, expect } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';
import { countRenders, renders, resetRenders as reset } from './helpers/renderCounts';

test('opening a folder and typing leave the rest of the app alone', async ({ page }) => {
  await countRenders(page);
  await page.goto('/tests/notebook/app-harness.html');
  await waitForAppRevealed(page);
  await page.waitForTimeout(2000);

  await reset(page);
  await page.locator('[data-folder-path="Research"]').first().click();
  await page.waitForTimeout(800);
  expect(await renders(page, 'Sidebar')).toBeGreaterThan(0);
  expect(await renders(page, 'TitleBar')).toBe(0);
  expect(await renders(page, 'StudyWorkspace')).toBe(0);
  // The sidebar draws again, but only the buttons that look different with it.
  expect(await renders(page, 'Button')).toBeLessThan(20);

  await page.locator('[data-note-path="/vault/Loose.md"]').first().click();
  const editor = page.locator('.cm-content');
  await editor.click();
  await page.waitForTimeout(1500);
  await reset(page);
  await page.keyboard.type('the quick brown fox ', { delay: 100 });
  await page.waitForTimeout(800);
  expect(await renders(page, 'Editor')).toBeGreaterThan(0);
  // Once when the note first becomes unsaved, not once for every key.
  expect(await renders(page, 'App')).toBeLessThanOrEqual(4);
  expect(await renders(page, 'Sidebar')).toBeLessThanOrEqual(4);
  expect(await renders(page, 'Editor')).toBeLessThanOrEqual(28);
});
