import { test, expect } from '@playwright/test';
test('URL method stays compatible with native adapter', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html');
  await page.getByPlaceholder('https://www.youtube.com/watch?v=...').fill('https://youtu.be/example');
  await page.getByLabel('Vault folder', { exact: true }).getByRole('option', { name: 'Notes/Deep', exact: true }).click();
  await page.getByRole('button', { name: 'Whisper', exact: true }).click();
  await page.getByLabel('Video visual analysis').selectOption('ocr_and_vision');
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'url',
        value: 'https://youtu.be/example',
        method: 'whisper',
        ocrMode: 'adaptive',
        videoVisualAnalysis: 'ocr_and_vision',
      },
      'Notes/Deep',
    ],
  ]);
});
test('multi-file OCR choice carries every selected file', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('tab', { name: 'Files / Folder' }).click();
  await page.getByRole('button', { name: 'Add files' }).click();
  await page.getByLabel('OCR parsing mode').selectOption('off');
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'files',
        files: ['/fixtures/document.pdf'],
        folders: [],
        includeSubfolders: true,
        ocrMode: 'off',
        videoVisualAnalysis: 'ocr',
      },
      '',
    ],
  ]);
});
test('folder ingestion carries the folder and subfolder preference', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('tab', { name: 'Files / Folder' }).click();
  await page.getByRole('button', { name: 'Add folder' }).click();
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'files',
        files: [],
        folders: ['/fixtures/folder'],
        includeSubfolders: true,
        ocrMode: 'adaptive',
        videoVisualAnalysis: 'ocr',
      },
      '',
    ],
  ]);
});
test('OCR and video visual analysis selectors expose clarified labels and send contract values', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('tab', { name: 'Files / Folder' }).click();
  await page.getByRole('button', { name: 'Add files' }).click();
  expect(await page.getByLabel('OCR parsing mode').locator('option').allTextContents()).toEqual([
    'Adaptive — Fast (OCR scanned pages & images only)',
    'On — Full OCR',
    'Off — Text layer only',
  ]);
  expect(await page.getByLabel('Video visual analysis').locator('option').allTextContents()).toEqual([
    'Off (Audio only)',
    'On-Screen OCR (Recommended — Fast Local Slides & Code)',
    'OCR + Vision AI (Slides, Diagrams & Visual Scenes)',
  ]);
  await page.getByLabel('OCR parsing mode').selectOption('on');
  await page.getByLabel('Video visual analysis').selectOption('ocr_and_vision');
  // Controls stay rounded-square, never pill-shaped.
  expect(
    await page.getByLabel('Video visual analysis').evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius)),
  ).toBeLessThanOrEqual(12);
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'files',
        files: ['/fixtures/document.pdf'],
        folders: [],
        includeSubfolders: true,
        ocrMode: 'on',
        videoVisualAnalysis: 'ocr_and_vision',
      },
      '',
    ],
  ]);
});
