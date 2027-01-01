import { test, expect } from '@playwright/test';
import { buildPodcastTranscript, defaultVoiceAssignments, reconcileVoiceAssignments } from '../../src/utils/podcast';

const openPodcast = async (page: import('@playwright/test').Page, query = 'podcastStudio') => {
  await page.goto(`/tests/notebook/study-harness.html?${query}`);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await page.getByRole('button', { name: 'A conversation about learning', exact: false }).click();
};

const transcriptDropdown = (page: import('@playwright/test').Page) => page.locator('details.study-podcast-transcript');

const openTranscript = async (page: import('@playwright/test').Page) => {
  const dropdown = transcriptDropdown(page);
  await dropdown.locator('> summary').click();
  await expect(dropdown).toHaveAttribute('open', '');
};

test('podcast transcript parsing extracts speaker turns and maps voices', () => {
  const parsed = buildPodcastTranscript({
    transcript: 'Host: Welcome back.\nGuest: Thanks for having me.\n**Host:** Let us begin.',
  });
  expect(parsed.speakers).toEqual(['Host', 'Guest']);
  expect(parsed.segments).toEqual([
    { speakerId: 'Host', text: 'Welcome back.' },
    { speakerId: 'Guest', text: 'Thanks for having me.' },
    { speakerId: 'Host', text: 'Let us begin.' },
  ]);

  const structured = buildPodcastTranscript({
    speakers: [{ id: 'Host' }, { id: 'Guest' }],
    segments: [
      { speakerId: 'Host', text: 'Hello' },
      { speakerId: 'Guest', text: 'Hi' },
    ],
  });
  expect(structured.speakers).toEqual(['Host', 'Guest']);
  expect(structured.segments).toHaveLength(2);

  const fallback = buildPodcastTranscript({ transcript: 'Just one voice.' });
  expect(fallback.speakers).toEqual(['Host']);
  expect(fallback.segments).toEqual([{ speakerId: 'Host', text: 'Just one voice.' }]);

  const voices = [
    { id: 'narrator-us', name: 'Alex', role: 'host', sampleAvailable: true },
    { id: 'guest-uk', name: 'Maya', role: 'guest', sampleAvailable: true },
    { id: 'guest-soft', name: 'Sam', role: 'guest', sampleAvailable: true },
  ];
  expect(defaultVoiceAssignments(['Host', 'Guest'], voices)).toEqual({
    Host: 'narrator-us',
    Guest: 'guest-uk',
  });
  expect(reconcileVoiceAssignments(['Host', 'Guest'], voices, { Host: 'guest-soft' })).toEqual({
    Host: 'guest-soft',
    Guest: 'guest-uk',
  });
});

test('podcast studio maps voices, previews, tracks progress and exports MP3', async ({ page }) => {
  await openPodcast(page, 'podcastStudio&podcastManual');
  await expect(page.getByText('Ready · Chatterbox-Nano 110M (Local)', { exact: true })).toBeVisible();

  const hostVoice = page.getByLabel('Voice for Host', { exact: true });
  const guestVoice = page.getByLabel('Voice for Guest', { exact: true });
  await expect(hostVoice).toHaveValue('narrator-us');
  await expect(guestVoice).toHaveValue('guest-uk');

  // Speaker-colored turns come from the parsed transcript, shown once the dropdown is opened.
  await openTranscript(page);
  const turns = page.locator('.study-podcast-turn');
  await expect(turns).toHaveCount(3);
  await expect(turns.first()).toContainText('Host');
  await expect(turns.first()).toContainText('Welcome to the learning show.');
  await expect(turns.nth(1)).toContainText('Guest');
  expect(await turns.first().evaluate(el => getComputedStyle(el).borderLeftColor)).not.toBe(
    await turns.nth(1).evaluate(el => getComputedStyle(el).borderLeftColor),
  );

  // Reassign Guest's voice and preview it.
  await guestVoice.selectOption('guest-soft');
  await page.getByRole('button', { name: 'Preview voice for Guest' }).click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as any).fixtureCalls.filter((call: any) => call.command === 'study_preview_voice').at(-1)?.args.request.voiceId,
      ),
    )
    .toBe('guest-soft');
  await expect(page.getByRole('button', { name: 'Preview voice for Guest' })).toBeEnabled();

  // Generate with live progress (stage + currentSegment / totalSegments).
  const generate = page.getByRole('button', { name: 'Generate Podcast Audio' });
  await expect(generate).toBeEnabled();
  await generate.click();
  await expect(page.getByRole('progressbar', { name: 'Podcast audio progress' })).toBeVisible();
  await expect(page.getByText('Synthesizing podcast segment 1 of 3', { exact: true })).toBeVisible();
  await expect(page.getByText('1 / 3', { exact: true })).toBeVisible();
  await page.evaluate(() => (window as any).fixturePodcastProgress(2, 3));
  await expect(page.getByText('Synthesizing podcast segment 2 of 3', { exact: true })).toBeVisible();
  await expect(page.getByText('2 / 3', { exact: true })).toBeVisible();
  const ariaNow = await page.getByRole('progressbar', { name: 'Podcast audio progress' }).getAttribute('aria-valuenow');
  expect(Number(ariaNow)).toBeGreaterThan(0);

  await page.evaluate(() => (window as any).fixtureFinishPodcast());
  await expect(page.getByText(/Podcast audio ready · 5:12 · 4\.8 MB/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Regenerate Audio' })).toBeVisible();
  const player = page.locator('.study-podcast-player audio');
  await expect(player).toBeVisible();
  expect(await player.evaluate((el: HTMLAudioElement) => el.controls)).toBe(true);
  expect((await player.getAttribute('src'))?.startsWith('blob:')).toBe(true);

  const request = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'study_generate_podcast_audio').at(-1)?.args.request,
  );
  expect(request.vaultPath).toBe('/vault');
  expect(request.artifactId).toBe('podcast');
  expect(request.speakers).toEqual([
    { speakerId: 'Host', voiceId: 'narrator-us' },
    { speakerId: 'Guest', voiceId: 'guest-soft' },
  ]);
  expect(typeof request.requestId).toBe('string');

  // Working MP3 export from the material actions menu.
  await page.getByLabel('Material actions').filter({ visible: true }).click();
  const exportButton = page.getByRole('button', { name: 'Export MP3' });
  await expect(exportButton).toBeEnabled();
  await exportButton.click();
  await expect(page.getByText('Export saved.', { exact: true })).toBeVisible();
  expect(
    await page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'study_export').at(-1)?.args),
  ).toEqual({ vaultPath: '/vault', id: 'podcast', format: 'mp3' });
});

test('podcast generation can be cancelled and returns to an idle studio', async ({ page }) => {
  await openPodcast(page, 'podcastStudio&podcastManual');
  await page.getByRole('button', { name: 'Generate Podcast Audio' }).click();
  await expect(page.getByText('Synthesizing podcast segment 1 of 3', { exact: true })).toBeVisible();
  const cancel = page.getByRole('button', { name: 'Cancel', exact: true });
  await expect(cancel).toBeVisible();
  await cancel.click();
  await expect(page.getByText('Audio generation cancelled.', { exact: true })).toBeVisible();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as any).fixtureCalls.filter((call: any) => call.command === 'cancel_knowledge_job').at(-1)?.args.id,
      ),
    )
    .toBe('podcast-job');
  await expect(page.getByRole('button', { name: 'Generate Podcast Audio' })).toBeEnabled();
  await expect(page.locator('.study-podcast-player audio')).toHaveCount(0);
});

test('podcast studio unlocks controls in the download-needed TTS state and synthesizes on demand', async ({ page }) => {
  await openPodcast(page, 'podcastStudio&ttsMissing');
  await expect(page.getByText('Download needed on first run', { exact: true })).toBeVisible();

  // Controls stay usable while the model auto-downloads on first use.
  const hostVoice = page.getByLabel('Voice for Host', { exact: true });
  const guestVoice = page.getByLabel('Voice for Guest', { exact: true });
  await expect(hostVoice).toBeEnabled();
  await expect(guestVoice).toBeEnabled();
  await expect(hostVoice).toHaveValue('narrator-us');
  await expect(guestVoice).toHaveValue('guest-uk');
  await expect(page.getByRole('button', { name: 'Preview voice for Host' })).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Preview voice for Guest' })).toBeEnabled();

  const generate = page.getByRole('button', { name: 'Generate Podcast Audio' });
  await expect(generate).toBeEnabled();
  await generate.click();
  await expect.poll(() => page.evaluate(() =>
    (window as any).fixtureCalls.filter((call: any) => call.command === 'study_generate_podcast_audio').length,
  )).toBe(1);
  const request = await page.evaluate(() =>
    (window as any).fixtureCalls.filter((call: any) => call.command === 'study_generate_podcast_audio').at(-1)?.args.request,
  );
  expect(request.artifactId).toBe('podcast');
  expect(request.speakers).toEqual([
    { speakerId: 'Host', voiceId: 'narrator-us' },
    { speakerId: 'Guest', voiceId: 'guest-uk' },
  ]);
  await expect(page.getByText(/Podcast audio ready/).first()).toBeVisible({ timeout: 10000 });
});

test('podcast studio shows on-demand voice download progress and refreshes status when ready', async ({ page }) => {
  await openPodcast(page, 'podcastStudio');
  await expect(page.getByText('Ready · Chatterbox-Nano 110M (Local)', { exact: true })).toBeVisible();
  const before = await page.evaluate(() =>
    (window as any).fixtureCalls.filter((call: any) => call.command === 'get_podcast_tts_status').length,
  );
  await page.evaluate(() => {
    (window as any).fixtureEmit('podcast-tts-progress', {
      state: 'downloading', downloadedBytes: 45, totalBytes: 100, fileIndex: 1, totalFiles: 3,
      message: 'Downloading voice model',
    });
  });
  await expect(page.locator('.study-tts-badge')).toHaveText('Downloading voice model… 45%');
  const progress = page.getByRole('progressbar', { name: 'Voice model download progress' });
  await expect(progress).toBeVisible();
  await expect(progress).toHaveAttribute('aria-valuenow', '45');
  await expect(page.getByRole('button', { name: 'Generate Podcast Audio' })).toBeEnabled();

  await page.evaluate(() => {
    (window as any).fixtureEmit('podcast-tts-progress', { state: 'ready' });
  });
  await expect.poll(() => page.evaluate(() =>
    (window as any).fixtureCalls.filter((call: any) => call.command === 'get_podcast_tts_status').length,
  )).toBeGreaterThan(before);
  await expect(page.locator('.study-tts-badge')).toHaveText('Ready · Chatterbox-Nano 110M (Local)');
});

test('podcast transcript dropdown is closed at first and shows the turn count', async ({ page }) => {
  await openPodcast(page, 'podcastStudio');
  const dropdown = transcriptDropdown(page);
  await expect(dropdown).toBeVisible();
  await expect(dropdown).not.toHaveAttribute('open', '');
  await expect(dropdown.locator('> summary')).toContainText('Transcript');
  await expect(dropdown.locator('> summary')).toContainText('3 turns');
  await expect(page.getByRole('region', { name: 'Podcast transcript turns' })).toHaveCount(0);
  await expect(page.locator('.study-podcast-turn')).toHaveCount(0);
});

test('podcast transcript dropdown opens and closes by mouse and keyboard', async ({ page }) => {
  await openPodcast(page, 'podcastStudio');
  const dropdown = transcriptDropdown(page);
  const summary = dropdown.locator('> summary');
  const turns = page.locator('.study-podcast-turn');

  await summary.click();
  await expect(dropdown).toHaveAttribute('open', '');
  await expect(turns).toHaveCount(3);
  await expect(page.getByRole('region', { name: 'Podcast transcript turns' })).toBeVisible();
  expect(await turns.first().locator('p').evaluate(el => getComputedStyle(el).marginTop)).toBe('0px');
  await summary.click();
  await expect(dropdown).not.toHaveAttribute('open', '');
  await expect(turns).toHaveCount(0);

  await summary.focus();
  await expect(summary).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(dropdown).toHaveAttribute('open', '');
  await expect(turns).toHaveCount(3);
  await page.keyboard.press('Space');
  await expect(dropdown).not.toHaveAttribute('open', '');
});

test('an opened podcast transcript stays open through generation progress', async ({ page }) => {
  await openPodcast(page, 'podcastStudio&podcastManual');
  await openTranscript(page);
  await page.getByRole('button', { name: 'Generate Podcast Audio' }).click();
  await expect(page.getByText('Synthesizing podcast segment 1 of 3', { exact: true })).toBeVisible();
  await page.evaluate(() => (window as any).fixturePodcastProgress(2, 3));
  await expect(page.getByText('Synthesizing podcast segment 2 of 3', { exact: true })).toBeVisible();
  await expect(transcriptDropdown(page)).toHaveAttribute('open', '');
  await expect(page.locator('.study-podcast-turn')).toHaveCount(3);

  await page.evaluate(() => (window as any).fixtureFinishPodcast());
  await expect(page.getByText(/Podcast audio ready/).first()).toBeVisible();
  await expect(transcriptDropdown(page)).toHaveAttribute('open', '');
});

test('a long podcast transcript scrolls inside a capped list', async ({ page }) => {
  await openPodcast(page, 'podcastLong');
  await openTranscript(page);
  const summary = transcriptDropdown(page).locator('> summary');
  await expect(summary).toContainText('100 turns');
  const list = page.getByRole('region', { name: 'Podcast transcript turns' });
  await expect(page.locator('.study-podcast-turn')).toHaveCount(100);
  await expect(list).toHaveAttribute('tabindex', '0');

  const box = await list.boundingBox();
  const viewport = page.viewportSize();
  expect(box).not.toBeNull();
  expect(box!.height).toBeLessThanOrEqual(520);
  expect(box!.height).toBeLessThanOrEqual((viewport?.height ?? 720) * 0.6 + 1);
  const overflow = await list.evaluate((el: HTMLElement) => ({
    scrollable: el.scrollHeight > el.clientHeight,
    overscroll: getComputedStyle(el).overscrollBehaviorY,
  }));
  expect(overflow.scrollable).toBe(true);
  expect(overflow.overscroll).toBe('contain');
  await list.focus();
  await page.keyboard.press('PageDown');
  await expect.poll(() => list.evaluate((el: HTMLElement) => el.scrollTop)).toBeGreaterThan(0);
});

test('an opened podcast transcript does not scroll the page sideways at 320 px', async ({ page }) => {
  await openPodcast(page, 'podcastLong');
  await page.setViewportSize({ width: 320, height: 700 });
  await openTranscript(page);
  await expect(page.locator('.study-podcast-turn')).toHaveCount(100);
  const widths = await page.evaluate(() => ({
    scroll: document.documentElement.scrollWidth,
    client: document.documentElement.clientWidth,
  }));
  expect(widths.scroll).toBeLessThanOrEqual(widths.client);
});

test('a podcast without transcript text shows the message and no dropdown', async ({ page }) => {
  await openPodcast(page, 'podcastStudio&podcastEmpty');
  await expect(page.getByText('This episode has no transcript text yet.', { exact: true })).toBeVisible();
  await expect(transcriptDropdown(page)).toHaveCount(0);
});

test('an opened podcast transcript stays open when switching tabs and coming back to the material', async ({ page }) => {
  await openPodcast(page, 'podcastStudio');
  await openTranscript(page);
  await page.setViewportSize({ width: 420, height: 850 });
  await page.getByRole('button', { name: 'Chat', exact: true }).click();
  await page.getByRole('button', { name: 'Tools', exact: true }).first().click();
  await expect(transcriptDropdown(page)).toHaveAttribute('open', '');
  await expect(page.locator('.study-podcast-turn')).toHaveCount(3);

  // Leaving the material for the studio list and reopening it keeps the dropdown open too.
  await page.locator('.study-viewer-back').getByRole('button', { name: 'Tools', exact: true }).click();
  await page.getByRole('button', { name: 'A conversation about learning', exact: false }).click();
  await expect(transcriptDropdown(page)).toHaveAttribute('open', '');
  await expect(page.locator('.study-podcast-turn')).toHaveCount(3);
});
