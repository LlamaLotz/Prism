import { test, expect } from '@playwright/test';

test('URL method stays compatible with native adapter', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html?vision');
  await page.getByPlaceholder('https://www.youtube.com/watch?v=...').fill('https://youtu.be/example');
  const folderCombo = page.getByRole('combobox', { name: 'Vault folder', exact: true });
  await folderCombo.click();
  await page.getByRole('option', { name: 'Notes/Deep', exact: true }).click();
  await page.getByRole('button', { name: 'Whisper', exact: true }).click();
  await page.getByRole('group', { name: 'Visual analysis mode' }).getByRole('button', { name: 'AI vision', exact: true }).click();
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'url',
        value: 'https://youtu.be/example',
        method: 'whisper',
        ocrMode: 'adaptive',
        videoVisualAnalysis: 'vision',
        webCrawlScope: 'single',
        maxSublinks: 15,
      },
      'Notes/Deep',
    ],
  ]);
});

test('video visual analysis defaults to OCR and supports Vision + OCR', async ({ page }) => {
  // Default without clicking the visual analysis mode group: OCR.
  await page.goto('/tests/ingest/harness.html?vision');
  await page.getByPlaceholder('https://www.youtube.com/watch?v=...').fill('https://youtu.be/default');
  const visualMode = page.getByRole('group', { name: 'Visual analysis mode' });
  await expect(visualMode.getByRole('button')).toHaveText(['OCR', 'AI vision', 'Vision + OCR']);
  await expect(visualMode.getByRole('button', { name: 'OCR', exact: true })).toHaveAttribute('aria-pressed', 'true');
  // Controls stay rounded-square, never pill-shaped.
  expect(
    await visualMode.getByRole('button', { name: 'AI vision', exact: true }).evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius)),
  ).toBeLessThanOrEqual(12);
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    videoVisualAnalysis: 'ocr',
  });

  // Vision + OCR sends 'ocr_and_vision'.
  await page.goto('/tests/ingest/harness.html?vision');
  await page.getByPlaceholder('https://www.youtube.com/watch?v=...').fill('https://youtu.be/combined');
  await page.getByRole('group', { name: 'Visual analysis mode' }).getByRole('button', { name: 'Vision + OCR', exact: true }).click();
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    videoVisualAnalysis: 'ocr_and_vision',
  });
});

test('multi-file OCR choice carries every selected file', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html?select=two');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.getByRole('button', { name: 'Multiple', exact: true }).click();
  await page.getByRole('button', { name: 'Choose files' }).click();
  await page.getByRole('group', { name: 'OCR' }).getByRole('button', { name: 'Off', exact: true }).click();
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'files',
        files: ['/fixtures/a.pdf', '/fixtures/b.pdf'],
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
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.getByRole('button', { name: 'or select a folder' }).click();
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

test('dynamic OCR and video analysis controls expose clarified labels and send contract values', async ({ page }) => {
  await page.goto('/tests/ingest/harness.html?select=mixed');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.getByRole('button', { name: 'Multiple', exact: true }).click();
  await page.getByRole('button', { name: 'Choose files' }).click();

  const ocr = page.getByRole('group', { name: 'OCR' });
  expect(await ocr.getByRole('button').allTextContents()).toEqual(['Adaptive', 'On', 'Off']);
  const video = page.getByRole('group', { name: 'Video analysis' });
  expect(await video.getByRole('button').allTextContents()).toEqual(['Video & audio', 'Audio only']);
  await ocr.getByRole('button', { name: 'On', exact: true }).click();
  // Controls stay rounded-square, never pill-shaped.
  expect(
    await ocr.getByRole('button', { name: 'On', exact: true }).evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius)),
  ).toBeLessThanOrEqual(12);
  await page.getByRole('button', { name: 'Review import' }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls)).toEqual([
    [
      {
        type: 'files',
        files: ['/fixtures/document.pdf', '/fixtures/interview.mp4'],
        folders: [],
        includeSubfolders: true,
        ocrMode: 'on',
        videoVisualAnalysis: 'ocr',
      },
      '',
    ],
  ]);
});
