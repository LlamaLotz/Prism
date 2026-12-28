import { test, expect, type Page } from '@playwright/test';

const appUrl = '/tests/notebook/app-harness.html';

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

const savedSourceIds = (page: Page) =>
  page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'saveCollection',
    );
    return calls.at(-1)?.args?.payload?.sourceIds ?? null;
  });

// ---------------------------------------------------------------------------
// 1. Late ingestion-progress events never revert completed/error status
// ---------------------------------------------------------------------------

test('late ingestion-progress events after completion never revert status to ingesting', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  await expect
    .poll(() => page.evaluate(() => Boolean((window as any).fixtureIngestion)), { timeout: 15000 })
    .toBe(true);

  // Start a simulated run, then advance progress with real extractor lines.
  await page.evaluate(() => {
    (window as any).fixtureIngestion.updateProgress({
      status: 'ingesting',
      current: 0,
      total: 0,
      currentFileName: '',
    });
  });
  await expect
    .poll(() => page.evaluate(() => (window as any).fixtureIngestion.progress.status))
    .toBe('ingesting');

  await page.evaluate(() => {
    (window as any).fixtureEmit('ingestion-progress', '2/4 Sample.md');
  });
  await expect
    .poll(() =>
      page.evaluate(() => {
        const progress = (window as any).fixtureIngestion.progress;
        return {
          status: progress.status,
          current: progress.current,
          total: progress.total,
          fileMatches: progress.currentFileName.includes('Sample.md'),
        };
      }),
    )
    .toEqual({ status: 'ingesting', current: 2, total: 4, fileMatches: true });

  // "ALL ... COMPLETED SUCCESSFULLY!" pins the bar at 100% while the run is
  // still waiting for the authoritative IPC response.
  await page.evaluate(() => {
    (window as any).fixtureEmit('ingestion-progress', 'ALL 4 notes COMPLETED SUCCESSFULLY!');
  });
  await expect
    .poll(() =>
      page.evaluate(() => {
        const progress = (window as any).fixtureIngestion.progress;
        return { status: progress.status, atFull: progress.total > 0 && progress.current === progress.total };
      }),
    )
    .toEqual({ status: 'ingesting', atFull: true });

  // Run finishes.
  await page.evaluate(() => {
    (window as any).fixtureIngestion.updateProgress({ status: 'completed' });
  });
  await expect
    .poll(() => page.evaluate(() => (window as any).fixtureIngestion.progress.status))
    .toBe('completed');

  // Open the log panel so a status regression would be visible in the UI too.
  await page.locator('.sidebar').getByRole('button', { name: /Open \/ close ingestion logs/ }).click();
  const panel = page.locator('.ingestion-log-panel');
  await expect(panel).toBeVisible();
  await expect(panel.getByText('Completed', { exact: true }).first()).toBeVisible();

  // A buffered stdout line arrives late — it is appended to logs but must not
  // flip status or progress back to "Ingesting".
  await page.evaluate(() => {
    (window as any).fixtureEmit('ingestion-progress', '4/4 Late.md');
  });
  await expect
    .poll(() =>
      page.evaluate(() =>
        (window as any).fixtureIngestion.logs.some((entry: any) =>
          String(entry.message).includes('4/4 Late.md'),
        ),
      ),
    )
    .toBe(true);
  await page.waitForTimeout(200);
  expect(
    await page.evaluate(() => {
      const progress = (window as any).fixtureIngestion.progress;
      return { status: progress.status, atFull: progress.total > 0 && progress.current === progress.total };
    }),
  ).toEqual({ status: 'completed', atFull: true });
  await expect(panel.getByText('Ingesting', { exact: true })).toHaveCount(0);
  await expect(panel.getByText('Completed', { exact: true }).first()).toBeVisible();
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 2. Topics: no split controls, loading resolves, errors show Retry
// ---------------------------------------------------------------------------

test('Topics has zero Split with controls, recovers from load errors via Retry, and resolves loading', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=topics&theme=industrial&mode=dark&topicfail`);
  await waitSettled(page);
  const topics = page.locator('[data-region="topics"]');
  await expect(topics).toBeVisible({ timeout: 45000 });

  // Header has no split buttons.
  await expect(topics.getByRole('button', { name: 'Split with Notes', exact: true })).toHaveCount(0);
  await expect(topics.getByRole('button', { name: 'Split with Graph', exact: true })).toHaveCount(0);

  // Failure surfaces an inline retry banner instead of hanging on loading.
  const banner = topics.locator('[data-topics-error]');
  await expect(banner).toBeVisible();
  await expect(banner).toContainText('Topic index unavailable');
  await expect(banner.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  await expect(topics.getByText('Loading topics…', { exact: true })).toHaveCount(0);

  // Right-click menu exposes no Split with Notes / Split with Graph entries.
  await topics.locator('.topics-header').click({ button: 'right' });
  await expect(page.getByRole('menuitem', { name: 'Split with Notes', exact: true })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Split with Graph', exact: true })).toHaveCount(0);
  await page.keyboard.press('Escape');

  // Recover backend and retry: loading resolves cleanly with topic groups.
  await page.evaluate(() => (window as any).fixtureRecoverTopics());
  await banner.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(topics.getByText('Loading topics…', { exact: true })).toHaveCount(0);
  await expect(banner).toHaveCount(0);
  await expect(topics.locator('.topics-group-toggle').filter({ hasText: '@research' })).toBeVisible();
  await expect(topics.getByText(/2\/2 topics · 3 notes/)).toBeVisible();

  // In split mode the right-click menu only offers Close Topics Pane.
  await topics.locator('.topics-header').click({ button: 'right' });
  await expect(page.getByRole('menuitem', { name: 'Split with Notes', exact: true })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Split with Graph', exact: true })).toHaveCount(0);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 3. Research request -> Back to notebooks stays in the library
// ---------------------------------------------------------------------------

test('Back to notebooks after a Research request stays open in the Notebook Library', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=notebook&source-chooser&theme=industrial&mode=dark`);
  await waitSettled(page);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();

  // Trigger Research from the sidebar top bar.
  await page.locator('.sidebar').getByRole('button', { name: 'Research', exact: true }).click();
  await page
    .getByRole('menu', { name: 'Research options' })
    .getByRole('menuitem', { name: 'Discover Sources', exact: true })
    .click();
  await expect(page.locator('[data-research-sheet]')).toBeVisible({ timeout: 15000 });
  await page.getByRole('button', { name: 'Close research', exact: true }).click();
  await expect(page.locator('[data-research-sheet]')).toHaveCount(0);

  // Back to notebooks must render the library and stay there (never snap back
  // into the notebook because the consumed research request lingers).
  await page.getByRole('button', { name: 'Back to notebooks', exact: true }).click();
  const library = page.locator('.notebook-library');
  await expect(library).toBeVisible();
  await expect(page.getByRole('button', { name: 'Back to notebooks', exact: true })).toBeHidden();
  await page.waitForTimeout(700);
  await expect(library).toBeVisible();
  await expect(page.getByRole('button', { name: 'Back to notebooks', exact: true })).toBeHidden();
  await expect(page.locator('[data-research-sheet]')).toHaveCount(0);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 4. Note loading: refresh preserves content; errors show Retry banner
// ---------------------------------------------------------------------------

test('vault-changed refresh never blanks an already-loaded note', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  const noteRow = page.locator('[data-note-path="/vault/Loose.md"]');
  await expect(noteRow).toBeVisible({ timeout: 45000 });
  await noteRow.click();
  const content = page.locator('[data-region="editor"] .cm-content');
  await expect(content).toContainText('# Loose', { timeout: 15000 });
  await expect(content).toContainText('A fixture note for workspace layout and resizing.');
  await expect(page.locator('.editor-toolbar [role="status"]')).toHaveText('Saved');

  const readsBefore = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'read_note_chunk').length,
  );
  const indexesBefore = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'index_vault').length,
  );
  const metadataBefore = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'get_notes_metadata').length,
  );

  await page.evaluate(() => {
    (window as any).fixtureEmit('vault-changed', { path: '/vault/Loose.md', kind: 'modified' });
  });
  await expect
    .poll(
      () =>
        page.evaluate(
          () => (window as any).fixtureCalls.filter((call: any) => call.command === 'get_notes_metadata').length,
        ),
      { timeout: 10000 },
    )
    .toBeGreaterThan(metadataBefore);
  const indexesAfter = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'index_vault').length,
  );
  expect(indexesAfter).toBe(indexesBefore);

  // Let the reconciled notes state settle; the loaded content must survive.
  await page.waitForTimeout(300);
  await expect(content).toContainText('# Loose');
  await expect(content).toContainText('A fixture note for workspace layout and resizing.');
  await expect(page.locator('.editor-toolbar [role="status"]')).toHaveText('Saved');
  // Editor has its own vault-changed reload (one read). The App-level note
  // reconciliation must NOT wipe content to undefined and trigger another
  // lazy re-read or a blank frame.
  const readsAfter = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'read_note_chunk').length,
  );
  expect(readsAfter - readsBefore).toBeLessThanOrEqual(1);
  expect(errors).toEqual([]);
});

test('readFile failure shows a Retry banner instead of a silently empty Saved note', async ({ page }) => {
  test.setTimeout(120000);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark&readfail`);
  await waitSettled(page);
  const noteRow = page.locator('[data-note-path="/vault/Loose.md"]');
  await expect(noteRow).toBeVisible({ timeout: 45000 });
  const writesBefore = await page.evaluate(
    () => (window as any).fixtureCalls.filter((call: any) => call.command === 'write_file').length,
  );
  await noteRow.click();

  const banner = page.locator('[data-note-load-error]');
  await expect(banner).toBeVisible({ timeout: 10000 });
  await expect(banner).toHaveAttribute('role', 'alert');
  await expect(banner).toContainText('READ_FAILED');
  await expect(banner.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  // Not presented as a saved empty note; no empty write hit disk.
  await expect(page.locator('.editor-toolbar [role="status"]')).toHaveText('Load failed');
  await page.waitForTimeout(500);
  expect(
    await page.evaluate(
      () => (window as any).fixtureCalls.filter((call: any) => call.command === 'write_file').length,
    ),
  ).toBe(writesBefore);

  // Retry reads the note and recovers cleanly.
  await banner.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('# Loose', {
    timeout: 10000,
  });
  await expect(banner).toHaveCount(0);
  await expect(page.locator('.editor-toolbar [role="status"]')).toHaveText('Saved');
  expect(
    await page.evaluate(
      () => (window as any).fixtureCalls.filter((call: any) => call.command === 'write_file').length,
    ),
  ).toBe(writesBefore);
});

// ---------------------------------------------------------------------------
// 5. Notebook source checkboxes with mixed bare uuid / note:<uuid> responses
// ---------------------------------------------------------------------------

const MIXED_IDS = {
  kural: 'note:2f1c8a9e-1d4b-4c7e-9a51-111111111111',
  testing: 'note:7b3e2c4d-5f6a-4b8c-9d0e-222222222222',
  thiruvalluvar: 'note:9c4d3e5f-6a7b-4c9d-8e1f-333333333333',
  loose: 'note:1e5f4a6b-7c8d-4e0f-9a2b-444444444444',
};

for (const [theme, mode] of [
  ['industrial', 'dark'],
  ['gloss', 'light'],
] as const) {
  test(`notebook source checkboxes normalize mixed uuid / note:<uuid> responses (${theme} ${mode})`, async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(
      `${appUrl}?view=notebook&source-chooser&mixed-ids&theme=${theme}&mode=${mode}`,
    );
    await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
    await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();

    const kural = page.getByRole('checkbox', {
      name: 'Include திருக்குறள் · Virtue and learning as notebook source',
    });
    const thiruvalluvar = page.getByRole('checkbox', {
      name: 'Include Thiruvalluvar as notebook source',
    });
    const testing = page.getByRole('checkbox', {
      name: 'Include Testing fundamentals as notebook source',
    });

    // Collection stores one `note:<uuid>` and one legacy bare uuid; the notes
    // index returns bare uuids. Both must resolve to checked checkboxes.
    await expect(kural).toBeChecked();
    await expect(testing).toBeChecked();
    await expect(thiruvalluvar).not.toBeChecked();
    await expect(page.getByText('Learning across disciplines · 2 sources', { exact: true })).toBeVisible();

    await thiruvalluvar.check();
    await expect(thiruvalluvar).toBeChecked();
    await expect(page.getByText('Learning across disciplines · 3 sources', { exact: true })).toBeVisible();
    await expect.poll(() => savedSourceIds(page)).toEqual([
      MIXED_IDS.kural,
      MIXED_IDS.testing,
      MIXED_IDS.thiruvalluvar,
    ]);

    // Unchecking the previously bare uuid removes exactly that normalized id.
    await testing.uncheck();
    await expect(testing).not.toBeChecked();
    await expect(page.getByText('Learning across disciplines · 2 sources', { exact: true })).toBeVisible();
    await expect.poll(() => savedSourceIds(page)).toEqual([MIXED_IDS.kural, MIXED_IDS.thiruvalluvar]);

    // Checking a fourth note still produces distinct normalized entries.
    await page.getByRole('checkbox', { name: 'Include Loose as notebook source' }).check();
    await expect.poll(() => savedSourceIds(page)).toEqual([
      MIXED_IDS.kural,
      MIXED_IDS.thiruvalluvar,
      MIXED_IDS.loose,
    ]);
    const stored = await page.evaluate(() => {
      const call = (window as any).fixtureCalls.filter(
        (entry: any) => entry.command === 'study_request' && entry.args.action === 'saveCollection',
      ).at(-1);
      return call?.args?.payload?.sourceIds ?? [];
    });
    expect(new Set(stored).size).toBe(stored.length);
    expect(stored.every((id: string) => id.startsWith('note:'))).toBe(true);
  });
}
