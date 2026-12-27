import { test, expect } from '@playwright/test';

test('Web tab shows dynamic YouTube and Web options only when detected; Enter and Ctrl+Enter submit', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/ingest/harness.html');
  await expect(page.getByRole('dialog', { name: 'Import content' })).toBeVisible();
  await expect(page.getByRole('tab', { name: 'Web', exact: true })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('tab', { name: 'Files', exact: true })).toHaveAttribute('aria-selected', 'false');
  await expect(page.getByRole('group', { name: 'Web input mode' }).getByRole('button', { name: 'Single', exact: true })).toHaveAttribute('aria-pressed', 'true');

  // Nothing detected yet: no dynamic option rows.
  await expect(page.getByRole('group', { name: 'YouTube transcript' })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'Video analysis' })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'Web pages' })).toHaveCount(0);

  // YouTube URL: transcript + video analysis appear, Web pages stays hidden.
  const input = page.getByPlaceholder('https://www.youtube.com/watch?v=...');
  await input.fill('https://www.youtube.com/watch?v=abc123');
  await expect(page.getByText('YouTube transcript', { exact: true })).toBeVisible();
  await expect(page.getByText('Video analysis', { exact: true })).toBeVisible();
  await expect(page.getByText('Web pages', { exact: true })).toHaveCount(0);
  const transcript = page.getByRole('group', { name: 'YouTube transcript' });
  await expect(transcript.getByRole('button')).toHaveText(['Captions', 'Whisper']);
  const video = page.getByRole('group', { name: 'Video analysis' });
  await expect(video.getByRole('button')).toHaveText(['Video & audio', 'Audio only']);
  await expect(page.getByRole('group', { name: 'Visual analysis mode' })).toHaveCount(0);
  await expect(page.getByText('AI vision', { exact: true })).toHaveCount(0);
  await transcript.getByRole('button', { name: 'Whisper', exact: true }).click();
  await video.getByRole('button', { name: 'Audio only', exact: true }).click();
  await input.press('Enter');
  await expect.poll(() => page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(1);
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toEqual({
    type: 'url',
    value: 'https://www.youtube.com/watch?v=abc123',
    method: 'whisper',
    ocrMode: 'adaptive',
    videoVisualAnalysis: 'off',
    webCrawlScope: 'single',
    maxSublinks: 15,
  });

  // Webpage URL: only Web pages appears, and + Sub-links sends webCrawlScope.
  await page.goto('/tests/ingest/harness.html');
  const webInput = page.getByPlaceholder('https://www.youtube.com/watch?v=...');
  await webInput.fill('https://example.com/article');
  await expect(page.getByText('Web pages', { exact: true })).toBeVisible();
  await expect(page.getByText('YouTube transcript', { exact: true })).toHaveCount(0);
  await page.getByRole('group', { name: 'Web pages' }).getByRole('button', { name: '+ Sub-links', exact: true }).click();
  await expect(page.getByRole('group', { name: 'Web pages' }).getByRole('button', { name: '+ Sub-links', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await webInput.press('Enter');
  await expect.poll(() => page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(1);
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    type: 'url',
    value: 'https://example.com/article',
    webCrawlScope: 'sublinks',
    maxSublinks: 15,
  });

  // Multiple mode: textarea with comma/newline splitting, detection summary and Ctrl+Enter.
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('group', { name: 'Web input mode' }).getByRole('button', { name: 'Multiple', exact: true }).click();
  const urls = page.getByLabel('URLs', { exact: true });
  await urls.fill('https://www.youtube.com/watch?v=abc\nhttps://example.com/a, https://example.com/b');
  await expect(page.locator('.ingest-detection')).toHaveText('1 YouTube · 2 Web');
  await expect(page.getByRole('group', { name: 'YouTube transcript' })).toBeVisible();
  await expect(page.getByRole('group', { name: 'Web pages' })).toBeVisible();
  await page.getByRole('group', { name: 'Web pages' }).getByRole('button', { name: '+ Sub-links', exact: true }).click();
  await urls.press('Control+Enter');
  await expect.poll(() => page.evaluate(() => (window as any).ingestFixture.calls.length)).toBe(1);
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toEqual({
    type: 'urls',
    urls: ['https://www.youtube.com/watch?v=abc', 'https://example.com/a', 'https://example.com/b'],
    method: 'yt-dlp',
    ocrMode: 'adaptive',
    videoVisualAnalysis: 'ocr',
    webCrawlScope: 'sublinks',
    maxSublinks: 15,
  });

  // Invalid entries are flagged and deduplicated.
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('group', { name: 'Web input mode' }).getByRole('button', { name: 'Multiple', exact: true }).click();
  const badUrls = page.getByLabel('URLs', { exact: true });
  await badUrls.fill('https://example.com/a, not-a-link\nhttps://example.com/a');
  await expect(page.locator('.ingest-detection')).toHaveText('1 Web');
  await expect(page.getByRole('alert')).toContainText('1 invalid link');
  await expect(page.getByRole('button', { name: 'Review import', exact: true })).toBeDisabled();
});

test('Files tab reveals OCR and video options only for detected source types; dropzone accepts drops and folders', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await expect(page.getByRole('group', { name: 'File selection mode' }).getByRole('button', { name: 'Single', exact: true })).toHaveAttribute('aria-pressed', 'true');
  // No selection: no OCR/video options.
  await expect(page.getByRole('group', { name: 'OCR' })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'Video analysis' })).toHaveCount(0);

  // PDF file: OCR options appear, video options stay hidden.
  await page.getByRole('button', { name: 'Choose a file' }).click();
  await expect(page.getByText('1 file · 0 folders')).toBeVisible();
  const ocr = page.getByRole('group', { name: 'OCR' });
  await expect(ocr).toBeVisible();
  await expect(ocr.getByRole('button')).toHaveText(['Adaptive', 'On', 'Off']);
  await expect(page.getByRole('group', { name: 'Video analysis' })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'Visual analysis mode' })).toHaveCount(0);
  await expect(page.getByText('AI vision', { exact: true })).toHaveCount(0);

  // Video file: Video analysis appears, OCR stays hidden; Audio only maps to off.
  await page.goto('/tests/ingest/harness.html?select=video');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.getByRole('button', { name: 'Choose a file' }).click();
  await expect(page.getByText('interview.mp4')).toBeVisible();
  await expect(page.getByRole('group', { name: 'OCR' })).toHaveCount(0);
  const video = page.getByRole('group', { name: 'Video analysis' });
  await expect(video).toBeVisible();
  await expect(page.getByRole('group', { name: 'Visual analysis mode' })).toHaveCount(0);
  await expect(page.getByText('AI vision', { exact: true })).toHaveCount(0);
  await video.getByRole('button', { name: 'Audio only', exact: true }).click();
  await page.getByRole('button', { name: 'Review import', exact: true }).click();
  expect(await page.evaluate(() => (window as any).ingestFixture.calls[0][0])).toMatchObject({
    type: 'files',
    files: ['/fixtures/interview.mp4'],
    videoVisualAnalysis: 'off',
  });

  // Folder selection shows both OCR and video options.
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.getByRole('button', { name: 'or select a folder' }).click();
  await expect(page.locator('.ingest-selected-name')).toHaveText('folder');
  await expect(page.getByRole('group', { name: 'OCR' })).toBeVisible();
  await expect(page.getByRole('group', { name: 'Video analysis' })).toBeVisible();

  // Drag-and-drop adds files and re-detects options.
  await page.goto('/tests/ingest/harness.html');
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await page.locator('.ingest-dropzone-wrap').evaluate((wrap) => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File(['video'], 'clip.mp4', { type: 'video/mp4' }));
    wrap.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer }));
    wrap.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer }));
  });
  await expect(page.getByText('clip.mp4')).toBeVisible();
  await expect(page.getByText('1 file · 0 folders')).toBeVisible();
  await expect(page.getByRole('group', { name: 'Video analysis' })).toBeVisible();
  await expect(page.getByRole('group', { name: 'OCR' })).toHaveCount(0);
});

test('Vision-capable video ingestion exposes OCR, AI vision, and Vision + OCR modes and restores the last mode', async ({ page }) => {
  test.setTimeout(120000);
  const openVideoModal = async () => {
    await page.getByRole('tab', { name: 'Files', exact: true }).click();
    await page.getByRole('button', { name: 'Choose a file' }).click();
  };
  const lastRequest = () => page.evaluate(() => (window as any).ingestFixture.calls[0][0]);

  // Default is OCR; AI vision sends 'vision'; Audio only hides the modes and Video & audio restores the last choice.
  await page.goto('/tests/ingest/harness.html?select=video&vision');
  await openVideoModal();
  const visualMode = page.getByRole('group', { name: 'Visual analysis mode' });
  await expect(visualMode).toBeVisible();
  await expect(visualMode.getByRole('button')).toHaveText(['OCR', 'AI vision', 'Vision + OCR']);
  await expect(visualMode.getByRole('button', { name: 'OCR', exact: true })).toHaveAttribute('aria-pressed', 'true');
  // Controls stay rounded-square, never pill-shaped.
  expect(
    await visualMode.getByRole('button', { name: 'AI vision', exact: true }).evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius)),
  ).toBeLessThanOrEqual(12);
  await visualMode.getByRole('button', { name: 'AI vision', exact: true }).click();
  await expect(visualMode.getByRole('button', { name: 'AI vision', exact: true })).toHaveAttribute('aria-pressed', 'true');
  const video = page.getByRole('group', { name: 'Video analysis' });
  await video.getByRole('button', { name: 'Audio only', exact: true }).click();
  await expect(page.getByRole('group', { name: 'Visual analysis mode' })).toHaveCount(0);
  await video.getByRole('button', { name: 'Video & audio', exact: true }).click();
  await expect(
    page.getByRole('group', { name: 'Visual analysis mode' }).getByRole('button', { name: 'AI vision', exact: true }),
  ).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: 'Review import', exact: true }).click();
  expect(await lastRequest()).toMatchObject({
    type: 'files',
    videoVisualAnalysis: 'vision',
  });

  // Vision + OCR sends 'ocr_and_vision'.
  await page.goto('/tests/ingest/harness.html?select=video&vision');
  await openVideoModal();
  await page.getByRole('group', { name: 'Visual analysis mode' }).getByRole('button', { name: 'Vision + OCR', exact: true }).click();
  await page.getByRole('button', { name: 'Review import', exact: true }).click();
  expect(await lastRequest()).toMatchObject({
    type: 'files',
    videoVisualAnalysis: 'ocr_and_vision',
  });

  // Audio only sends 'off' and hides the visual analysis modes.
  await page.goto('/tests/ingest/harness.html?select=video&vision');
  await openVideoModal();
  await expect(page.getByRole('group', { name: 'Visual analysis mode' })).toBeVisible();
  await page.getByRole('group', { name: 'Video analysis' }).getByRole('button', { name: 'Audio only', exact: true }).click();
  await expect(page.getByRole('group', { name: 'Visual analysis mode' })).toHaveCount(0);
  await page.getByRole('button', { name: 'Review import', exact: true }).click();
  expect(await lastRequest()).toMatchObject({
    type: 'files',
    videoVisualAnalysis: 'off',
  });
});

test('FolderPicker is a compact 36px combobox with a padded 32px-row searchable popover', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/ingest/harness.html');
  const dialog = page.getByRole('dialog', { name: 'Import content' });
  const trigger = page.getByRole('combobox', { name: 'Vault folder', exact: true });
  await expect(trigger).toBeVisible();
  // The dialog panel scales in over 180ms; wait for the entrance animation to
  // finish so slow Linux runners do not measure the trigger mid-transform.
  await dialog.locator('.dialog-panel').evaluate(async (panel) => {
    await Promise.all(panel.getAnimations().map((animation) => animation.finished.catch(() => {})));
  });
  const triggerBox = await trigger.boundingBox();
  expect(triggerBox!.height).toBeGreaterThanOrEqual(36);
  expect(triggerBox!.height).toBeLessThanOrEqual(38);
  expect(await page.getByRole('listbox', { name: 'Vault folder' }).count()).toBe(0);

  await trigger.click();
  const listbox = page.getByRole('listbox', { name: 'Vault folder' });
  await expect(listbox).toBeVisible();
  const search = page.getByRole('combobox', { name: 'Search vault folder', exact: true });
  await expect(search).toBeFocused();
  const popover = page.locator('.folder-picker-popover');
  expect(await popover.evaluate((el) => getComputedStyle(el).paddingTop)).toBe('6px');
  expect(await popover.evaluate((el) => getComputedStyle(el).paddingLeft)).toBe('6px');
  const optionBox = await page.getByRole('option', { name: 'Notes/Deep', exact: true }).boundingBox();
  expect(Math.round(optionBox!.height)).toBe(32);
  // Search filters options live.
  await search.fill('Deep');
  await expect(page.getByRole('option', { name: 'Notes/Deep', exact: true })).toBeVisible();
  await expect(page.getByRole('option', { name: 'Research', exact: true })).toHaveCount(0);
  // Esc closes only the popover and returns focus to the trigger.
  await search.press('Escape');
  await expect(listbox).toHaveCount(0);
  await expect(dialog).toBeVisible();
  await expect(trigger).toBeFocused();

  // Arrow/Enter selection updates the compact trigger.
  await trigger.click();
  const searchAgain = page.getByRole('combobox', { name: 'Search vault folder', exact: true });
  await expect(searchAgain).toBeFocused();
  await searchAgain.fill('Deep');
  await searchAgain.press('Enter');
  await expect(trigger).toContainText('Notes/Deep');
  await expect(listbox).toHaveCount(0);
});

test('Single URLs route through prepare_document_import and multiple URLs through prepare_document_batch', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await page.keyboard.press('Control+Shift+I');
  const dialog = page.getByRole('dialog', { name: 'Import content' });
  await expect(dialog).toBeVisible();

  // Single webpage with + Sub-links -> prepare_document_import.
  const input = dialog.getByPlaceholder('https://www.youtube.com/watch?v=...');
  await input.fill('https://example.com/article');
  await dialog.getByRole('group', { name: 'Web pages' }).getByRole('button', { name: '+ Sub-links', exact: true }).click();
  await input.press('Enter');
  await expect.poll(() => page.evaluate(() => {
    const call = (window as any).fixtureCalls.find((entry: any) => entry.command === 'prepare_document_import');
    return call?.args?.request ?? null;
  })).toMatchObject({
    kind: 'url',
    value: 'https://example.com/article',
    webCrawlScope: 'sublinks',
    maxSublinks: 15,
  });

  // Multiple URLs (mixed YouTube + Web) -> prepare_document_batch({ urls, ... }).
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  await page.keyboard.press('Control+Shift+I');
  const dialog2 = page.getByRole('dialog', { name: 'Import content' });
  await dialog2.getByRole('group', { name: 'Web input mode' }).getByRole('button', { name: 'Multiple', exact: true }).click();
  const urls = dialog2.getByLabel('URLs', { exact: true });
  await urls.fill('https://www.youtube.com/watch?v=abc\nhttps://example.com/article');
  await dialog2.getByRole('group', { name: 'Web pages' }).getByRole('button', { name: '+ Sub-links', exact: true }).click();
  await urls.press('Control+Enter');
  await expect.poll(() => page.evaluate(() => {
    const call = (window as any).fixtureCalls.find((entry: any) => entry.command === 'prepare_document_batch');
    return call?.args?.request ?? null;
  })).toMatchObject({
    files: [],
    folders: [],
    urls: ['https://www.youtube.com/watch?v=abc', 'https://example.com/article'],
    webCrawlScope: 'sublinks',
    maxSublinks: 15,
  });
});
