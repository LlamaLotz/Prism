import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

const URL = '/tests/notebook/app-harness.html';

async function boot(page: Page, search = '?view=editor') {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${URL}${search}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  return errors;
}

test('first open uses the vault tree snapshot and never index_vault; folders load lazily', async ({ page }) => {
  const errors = await boot(page);
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible();
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible();
  const result = await page.evaluate(() => {
    const calls = (window as any).fixtureCalls;
    return {
      snapshots: calls.filter((call: any) => call.command === 'get_vault_tree_snapshot').length,
      indexVault: calls.filter((call: any) => call.command === 'index_vault').length,
      folderPages: calls.filter(
        (call: any) => call.command === 'get_vault_tree_snapshot' && call.args.parentRelativePath === 'Research',
      ).length,
    };
  });
  expect(result.snapshots).toBeGreaterThan(0);
  expect(result.folderPages).toBeGreaterThan(0);
  expect(result.indexVault).toBe(0);
  expect(errors).toEqual([]);
});

test('deleting the open note on disk keeps unsaved text and offers Restore or Discard', async ({ page }) => {
  const errors = await boot(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' draft-must-survive');
  await expect(page.locator('.cm-content')).toContainText('draft-must-survive');

  await page.evaluate(() => {
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault',
      revision: 1,
      graphVersion: 1,
      kind: 'deleted',
      addedNotes: [],
      removedPaths: ['/vault/Loose.md'],
      movedEntries: [],
      addedFolders: [],
      removedFolders: [],
    });
  });

  const banner = page.locator('[data-note-deleted-banner]');
  await expect(banner).toBeVisible();
  await expect(banner).toContainText('deleted on disk');
  await expect(page.locator('.cm-content')).toContainText('draft-must-survive');
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toHaveCount(0);

  await banner.getByRole('button', { name: 'Restore', exact: true }).click();
  await expect(banner).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as any).fixtureNoteContents['/vault/Loose.md'])).toContain(
    'draft-must-survive',
  );
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible();
  await expect(page.locator('.cm-content')).toContainText('draft-must-survive');
  expect(errors).toEqual([]);
});

test('discarding a deleted note draft closes it without recreating the file', async ({ page }) => {
  const errors = await boot(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' discard-this-draft');
  await expect(page.locator('.cm-content')).toContainText('discard-this-draft');
  await page.evaluate(() => {
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault',
      revision: 1,
      graphVersion: 1,
      kind: 'deleted',
      addedNotes: [],
      removedPaths: ['/vault/Loose.md'],
      movedEntries: [],
      addedFolders: [],
      removedFolders: [],
    });
  });
  const banner = page.locator('[data-note-deleted-banner]');
  await expect(banner).toBeVisible();
  const writesBefore = await page.evaluate(() =>
    (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'write_file' && String(call.args.content ?? '').includes('discard-this-draft'),
    ).length,
  );
  await banner.getByRole('button', { name: 'Discard', exact: true }).click();
  await expect(banner).toHaveCount(0);
  await expect(page.locator('.cm-content')).toHaveCount(0);
  await page.waitForTimeout(1400);
  const writesAfter = await page.evaluate(() =>
    (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'write_file' && String(call.args.content ?? '').includes('discard-this-draft'),
    ).length,
  );
  expect(writesAfter).toBe(writesBefore);
  expect(errors).toEqual([]);
});

test('duplicate note sends the live editor draft through duplicate_note', async ({ page }) => {
  const errors = await boot(page);
  const row = page.locator('[data-note-path="/vault/Loose.md"]');
  await row.click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' duplicate-live-text');
  await expect(page.locator('.cm-content')).toContainText('duplicate-live-text');
  await row.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Duplicate Note', exact: true }).click();
  await expect.poll(() =>
    page.evaluate(() => {
      const call = (window as any).fixtureCalls
        .filter((entry: any) => entry.command === 'duplicate_note')
        .at(-1);
      return call ? { sourcePath: call.args.sourcePath, content: call.args.content } : null;
    }),
  ).toMatchObject({ sourcePath: '/vault/Loose.md' });
  expect(await page.evaluate(() => {
    const call = (window as any).fixtureCalls
      .filter((entry: any) => entry.command === 'duplicate_note')
      .at(-1);
    return String(call?.args?.content ?? '').includes('duplicate-live-text');
  })).toBe(true);
  await expect(page.locator('[data-note-path="/vault/Loose copy.md"]')).toBeVisible();
  expect(errors).toEqual([]);
});

test('vault-tree-resync re-reads loaded pages while keeping open note, draft and folder expansion', async ({ page }) => {
  const errors = await boot(page);
  await expect(page.locator('[data-note-path="/vault/Research/Field notes.md"]')).toBeVisible();
  const research = page.locator('[data-folder-path="Research"]');
  await research.getByText('Research', { exact: true }).click();
  await expect(research).toHaveAttribute('aria-expanded', 'false');
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await page.locator('.cm-content').click();
  await page.keyboard.insertText(' resync-draft');
  await expect(page.locator('.cm-content')).toContainText('resync-draft');

  await page.evaluate(() => {
    const fixture = (window as any).fixtureVaultFiles();
    fixture.push({
      path: '/vault/After resync.md',
      relativePath: 'After resync.md',
      name: 'After resync.md',
      title: 'After resync',
      updatedAt: 2,
    });
    (window as any).fixtureSetVaultFiles(fixture);
    (window as any).fixtureEmit('vault-tree-resync', {
      vaultPath: '/vault',
      revision: 5,
      graphVersion: 1,
      reason: 'bulk',
    });
  });

  await expect(page.locator('[data-note-path="/vault/After resync.md"]')).toBeVisible();
  await expect(research).toHaveAttribute('aria-expanded', 'false');
  await expect(page.locator('.cm-content')).toContainText('resync-draft');
  await expect(page.locator('[data-note-deleted-banner]')).toHaveCount(0);
  const resyncCalls = await page.evaluate(() =>
    (window as any).fixtureCalls.filter(
      (call: any) =>
        call.command === 'get_vault_tree_snapshot' &&
        (call.args.parentRelativePath === '' || call.args.parentRelativePath === 'Research' || call.args.parentRelativePath === 'Drafts'),
    ).length,
  );
  expect(resyncCalls).toBeGreaterThan(0);
  expect(errors).toEqual([]);
});

test('graph data is not loaded while no graph pane is visible', async ({ page }) => {
  const errors = await boot(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await page.waitForTimeout(1200);
  const graphCallsHidden = await page.evaluate(() =>
    (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'get_graph' || call.command === 'get_graph_version',
    ).length,
  );
  expect(graphCallsHidden).toBe(0);

  await page.keyboard.press('Control+2');
  await expect(page.locator('[data-region="graph"]')).toBeVisible({ timeout: 15000 });
  await expect.poll(() =>
    page.evaluate(() =>
      (window as any).fixtureCalls.filter(
        (call: any) => call.command === 'get_graph' || call.command === 'get_graph_version',
      ).length,
    ),
  ).toBeGreaterThan(0);
  expect(errors).toEqual([]);
});

test('loadNotebookIndex skips knowledge events while notebook is closed and debounces bursts', async ({ page }) => {
  const errors = await boot(page);
  const countCollections = () => page.evaluate(() =>
    (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'collections',
    ).length,
  );
  const before = await countCollections();
  await page.evaluate(() => {
    for (let index = 0; index < 4; index += 1) (window as any).fixtureEmit('knowledge-event', {});
  });
  await page.waitForTimeout(700);
  expect(await countCollections()).toBe(before);

  await page.keyboard.press('Control+5');
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible({ timeout: 15000 });
  await page.waitForTimeout(300);
  const afterOpen = await countCollections();
  expect(afterOpen).toBeGreaterThanOrEqual(before);
  await page.evaluate(() => {
    for (let index = 0; index < 5; index += 1) (window as any).fixtureEmit('knowledge-event', {});
  });
  await page.waitForTimeout(900);
  const afterEvents = await countCollections();
  expect(afterEvents - afterOpen).toBeLessThanOrEqual(1);
  expect(afterEvents).toBeGreaterThanOrEqual(afterOpen);
  expect(errors).toEqual([]);
});

test('sidebar search is stable across note changes, uses requestGroup sidebar and ignores CANCELLED', async ({ page }) => {
  const errors = await boot(page, '?view=editor&cancel-error');
  const input = page.getByLabel('Search notes');
  await input.fill('loose');
  await expect(page.locator('[data-search-result][data-match-kind="title"]')).toBeVisible();
  const searchCalls = () => page.evaluate(() =>
    (window as any).fixtureCalls
      .filter((call: any) => call.command === 'search_knowledge' && call.args.query.text === 'loose')
      .length,
  );
  expect(await searchCalls()).toBe(1);
  expect(await page.evaluate(() =>
    (window as any).fixtureCalls
      .filter((call: any) => call.command === 'search_knowledge')
      .at(-1)?.args?.query?.requestGroup,
  )).toBe('sidebar');

  await page.evaluate(() => {
    (window as any).fixtureEmit('vault-tree-delta', {
      vaultPath: '/vault',
      revision: 1,
      graphVersion: 1,
      kind: 'created',
      addedNotes: [
        { path: '/vault/New Note.md', relativePath: 'New Note.md', title: 'New Note', updatedAt: 2 },
      ],
      removedPaths: [],
      movedEntries: [],
      addedFolders: [],
      removedFolders: [],
    });
  });
  await page.waitForTimeout(400);
  expect(await searchCalls()).toBe(1);

  await input.fill('cancel');
  await page.waitForTimeout(400);
  await expect(page.locator('body')).not.toContainText('CANCELLED');
  expect(errors).toEqual([]);
});

test('notebook source chooser resolves paged source ids and folder totals', async ({ page }) => {
  const errors = await boot(page, '?view=notebook&source-chooser&paged-sources');
  await expect(page.locator('.sidebar')).toBeVisible();
  await waitForAppRevealed(page);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
  await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible();

  // The note index only returned the first source; sourceIdsForPaths still
  // resolves Loose.md -> s4 so its checkbox reflects the selection.
  const looseCheckbox = page.getByRole('checkbox', { name: 'Include Loose as notebook source' });
  await expect(looseCheckbox).toBeChecked();
  const literature = page.getByRole('checkbox', { name: 'Include all notes in Literature as notebook sources' });
  await expect(literature).not.toBeChecked();
  await expect.poll(() => literature.evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(true);

  const calls = await page.evaluate(() => {
    const list = (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'sourceIdsForPaths',
    );
    return {
      pathsCalls: list.length,
      requested: list.flatMap((call: any) => call.args.payload.paths),
    };
  });
  expect(calls.pathsCalls).toBeGreaterThan(0);
  expect(calls.requested).toContain('Loose.md');
  expect(await page.evaluate(() =>
    (window as any).fixtureCalls.some(
      (call: any) => call.command === 'study_request' && call.args.action === 'folderSourceIds' && call.args.payload.folder === 'Literature',
    ),
  )).toBe(true);

  const savedSourceIds = () => page.evaluate(() => {
    const list = (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'saveCollection',
    );
    return list.at(-1)?.args?.payload?.sourceIds ?? null;
  });

  // Checking the folder adds every note below it, including the one the paged
  // `notes` call did not return; unchecking removes them all again.
  await literature.click();
  await expect.poll(savedSourceIds).toEqual(['note:s1', 'note:s4', 'note:s3']);
  await literature.click();
  await expect.poll(savedSourceIds).toEqual(['note:s4']);
  expect(errors).toEqual([]);
});

test('the 15s hard limit releases the splash through its normal fade', async ({ page }) => {
  test.setTimeout(60000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.addInitScript(() => {
    (window as any).__splashFaded = false;
    const seen = (node: Node | null) => {
      if (node instanceof Element) {
        if (node.classList.contains('splash-screen-container') && node.getAttribute('data-fading') === 'true') {
          (window as any).__splashFaded = true;
        }
        for (const child of Array.from(node.querySelectorAll('.splash-screen-container[data-fading="true"]'))) {
          if (child) (window as any).__splashFaded = true;
        }
      }
    };
    const observe = () => {
      seen(document.body);
      const observer = new MutationObserver((mutations) => {
        for (const mutation of mutations) {
          if (mutation.type === 'attributes') seen(mutation.target as Node);
          mutation.addedNodes.forEach(seen);
        }
      });
      observer.observe(document.documentElement, {
        subtree: true,
        childList: true,
        attributes: true,
        attributeFilter: ['data-fading', 'class'],
      });
    };
    if (document.documentElement) observe();
    else window.addEventListener('DOMContentLoaded', observe, { once: true });
  });
  await page.goto(`${URL}?hang-boot`);
  const splash = page.locator('.splash-screen-container');
  await expect(splash).toBeVisible();
  await expect(splash).toHaveCount(0, { timeout: 22000 });
  expect(await page.evaluate(() => (window as any).__splashFaded)).toBe(true);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 10000 });
  await waitForAppRevealed(page);
  expect(errors).toEqual([]);
});

test('splash is ready without waiting for embedding backfill and shows background progress', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const started = Date.now();
  await page.goto(`${URL}?view=editor&slow-backfill`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 12000 });
  expect(Date.now() - started).toBeLessThan(14000);
  await expect.poll(() => page.evaluate(() =>
    (window as any).fixtureCalls.filter((call: any) => call.command === 'backfill_embeddings').length,
  )).toBeGreaterThan(0);

  await page.evaluate(() => {
    (window as any).fixtureEmit('embedding-progress', {
      state: 'running',
      embeddedNotes: 1200,
      totalNotes: 1000000,
      failedNotes: 3,
      reason: null,
    });
    (window as any).fixtureEmit('index-maintenance-progress', {
      stage: 'deferred_indexes',
      done: 2,
      total: 5,
      state: 'running',
      message: null,
    });
  });
  const embedding = page.locator('[data-embedding-progress="running"]');
  await expect(embedding).toBeVisible();
  await expect(embedding).toContainText('1,200');
  await expect(page.locator('[data-index-maintenance-progress="running"]')).toBeVisible();
  await expect(page.locator('[data-index-maintenance-progress="running"]')).toContainText('deferred_indexes');
  expect(errors).toEqual([]);
});
