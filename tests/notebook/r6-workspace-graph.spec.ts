import { test, expect, type Page } from '@playwright/test';

const APP = '/tests/notebook/app-harness.html';
const editorPane = '[data-workspace-pane="editor"]';
const graphPane = '[data-workspace-pane="graph"]';
const topicsPane = '[data-workspace-pane="topics"]';
const splitWorkspace = '.note-graph-workspace[data-split="true"]';

const collectErrors = (page: Page): string[] => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  return errors;
};

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

const boot = async (page: Page, view: string, extra = '') => {
  await page.goto(`${APP}?theme=industrial&mode=dark&view=${view}${extra}`);
  await waitSettled(page);
};

const notesButton = (page: Page) =>
  page.getByRole('button', { name: 'Notes', exact: true });

const selectViewFromMenu = async (page: Page, label: 'Graph' | 'Topics' | 'Notebook') => {
  await page.getByRole('button', { name: /^More/ }).click();
  const menu = page.getByRole('menu', { name: 'More' });
  await expect(menu).toBeVisible();
  await menu.getByRole('menuitemradio', { name: label, exact: true }).click();
  await expect(menu).toHaveCount(0);
};

/** Emits a live retrieval trace the same way the AI query pipeline does. */
const startLiveTrace = async (page: Page) => {
  await page.evaluate(async () => {
    const { traceRuntime } = await import('/src/services/traceRuntime.ts');
    const id = traceRuntime.begin('chat');
    const base = { version: 1 as const, traceId: id, level: 'note' as const, queryAnchor: '/vault/Loose.md' };
    traceRuntime.ingest({
      ...base,
      seq: 0,
      phase: 'query',
      atMs: 0,
      done: false,
      nodes: [{ id: `query:${id}`, kind: 'query', title: 'Synthetic query' }],
    });
    traceRuntime.ingest({
      ...base,
      seq: 1,
      phase: 'graph',
      atMs: 300,
      done: true,
      nodes: [
        {
          id: '/vault/Loose.md',
          kind: 'note',
          title: 'Loose',
          notePath: '/vault/Loose.md',
          reason: 'selected',
          score: 0.92,
        },
      ],
      edges: [],
      selected: ['/vault/Loose.md'],
      summary: 'Following connections',
    });
  });
};

const expectSingleWorkspace = async (page: Page, expected: 'editor' | 'topics' | 'notebook') => {
  await expect(page.locator(splitWorkspace)).toHaveCount(0);
  await expect(page.locator(graphPane)).toBeHidden();
  if (expected === 'notebook') {
    await expect(page.locator('[data-region="notebook"]')).toBeVisible({ timeout: 30000 });
    await expect(page.locator(editorPane)).toBeHidden();
    await expect(page.locator(topicsPane)).toBeHidden();
  } else {
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', expected);
    await expect(page.locator(expected === 'editor' ? editorPane : topicsPane)).toBeVisible();
  }
  await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
  await expect(page.locator('[data-trace-announcement]')).toHaveText('');
};

test.describe('R6 workspace, split view, graph & log window', () => {
  test('AI queries never auto-switch to Graph from Notes (no note), Topics, or Notebook', async ({ page }) => {
    test.setTimeout(180000);
    const errors = collectErrors(page);

    for (const view of ['editor', 'topics', 'notebook'] as const) {
      await boot(page, view);
      if (view === 'notebook') {
        await expect(page.locator('[data-region="notebook"]')).toBeVisible({ timeout: 45000 });
      }
      // Notes view starts with no active note open; Topics and Notebook have
      // no graph pane visible either. A live trace must stay parked and never
      // change the workspace layout.
      await startLiveTrace(page);
      await page.waitForTimeout(900);
      await expectSingleWorkspace(page, view);
      // The trace state itself is still recorded (idle) for the AI sidebar.
      const traceId = await page.evaluate(async () => {
        const { traceRuntime } = await import('/src/services/traceRuntime.ts');
        return traceRuntime.getSnapshot().traceId;
      });
      expect(traceId).toBeTruthy();
    }

    expect(errors).toEqual([]);
  });

  test('symmetric 6-way split transitions across Notes, Graph and Topics', async ({ page }) => {
    test.setTimeout(240000);
    const errors = collectErrors(page);

    // Notes (with a note open) -> Topics => Notes + Topics split.
    await boot(page, 'editor');
    await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible({ timeout: 45000 });
    await page.locator('[data-note-path="/vault/Loose.md"]').click();
    await expect(page.locator(`${editorPane} [data-region="editor"] .cm-content`)).toContainText('Loose', {
      timeout: 15000,
    });
    await selectViewFromMenu(page, 'Topics');
    await expect(page.locator(splitWorkspace)).toBeVisible();
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+topics');
    await expect(page.locator(editorPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeVisible();
    await expect(page.locator(graphPane)).toBeHidden();

    // Header × on the Topics pane collapses back to the remaining single pane.
    await page.locator(topicsPane).getByRole('button', { name: 'Close topics pane', exact: true }).click();
    await expect(page.locator(splitWorkspace)).toHaveCount(0);
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor');
    await expect(page.locator(editorPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeHidden();

    // Graph -> Topics => Graph + Topics split.
    await boot(page, 'graph');
    await expect(page.locator(graphPane)).toBeVisible({ timeout: 30000 });
    await selectViewFromMenu(page, 'Topics');
    await expect(page.locator(splitWorkspace)).toBeVisible();
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'graph+topics');
    await expect(page.locator(graphPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeVisible();
    await expect(page.locator(editorPane)).toBeHidden();

    // Graph -> Notes (no note selected yet, vault has notes) => Notes + Graph split.
    await boot(page, 'graph');
    await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible({ timeout: 30000 });
    await notesButton(page).click();
    await expect(page.locator(splitWorkspace)).toBeVisible();
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+graph');
    await expect(page.locator(editorPane)).toBeVisible();
    await expect(page.locator(graphPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeHidden();

    // Topics -> Notes => Notes + Topics split.
    await boot(page, 'topics');
    await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 45000 });
    await notesButton(page).click();
    await expect(page.locator(splitWorkspace)).toBeVisible();
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+topics');
    await expect(page.locator(editorPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeVisible();
    await expect(page.locator(graphPane)).toBeHidden();

    // Topics -> Graph => Graph + Topics split.
    await boot(page, 'topics');
    await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 45000 });
    await selectViewFromMenu(page, 'Graph');
    await expect(page.locator(splitWorkspace)).toBeVisible();
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'graph+topics');
    await expect(page.locator(graphPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeVisible();
    await expect(page.locator(editorPane)).toBeHidden();

    // Third-pane switch: Notes + Topics split -> click Graph => Notes + Graph.
    await boot(page, 'editor');
    await expect(page.locator('[data-note-path="/vault/Loose.md"]')).toBeVisible({ timeout: 45000 });
    await page.locator('[data-note-path="/vault/Loose.md"]').click();
    await expect(page.locator(`${editorPane} [data-region="editor"] .cm-content`)).toContainText('Loose', {
      timeout: 15000,
    });
    await selectViewFromMenu(page, 'Topics');
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+topics');
    await selectViewFromMenu(page, 'Graph');
    await expect(page.locator(splitWorkspace)).toBeVisible();
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+graph');
    await expect(page.locator(editorPane)).toBeVisible();
    await expect(page.locator(graphPane)).toBeVisible();
    await expect(page.locator(topicsPane)).toBeHidden();

    // Right-click Close Graph Pane collapses back to the remaining Notes pane.
    await page.locator(`${graphPane} .graph-canvas`).click({ button: 'right', position: { x: 8, y: 8 } });
    const graphMenu = page.getByRole('menu', { name: 'Graph actions' });
    await expect(graphMenu).toBeVisible();
    await graphMenu.getByRole('menuitem', { name: 'Close Graph Pane', exact: true }).click();
    await expect(page.locator(splitWorkspace)).toHaveCount(0);
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor');
    await expect(page.locator(editorPane)).toBeVisible();
    await expect(page.locator(graphPane)).toBeHidden();

    expect(errors).toEqual([]);
  });

  test('detached ingestion log window is detected via __PRISM_WINDOW__ and applies theme + typography', async ({ page }) => {
    test.setTimeout(120000);
    const errors = collectErrors(page);
    const seeded = {
      logs: [
        { id: 'r6-seed-1', timestamp: '10:00:00.000', level: 'success', message: 'Seeded detached log line' },
      ],
      progress: { current: 1, total: 2, currentFileName: 'seeded.pdf', status: 'ingesting' },
      updatedAt: Date.now(),
    };
    await page.addInitScript((snapshot) => {
      Object.defineProperty(window, '__PRISM_WINDOW__', {
        value: 'ingestion-log',
        configurable: true,
      });
      localStorage.setItem('prism_ingestion_log_snapshot_v1', JSON.stringify(snapshot));
      localStorage.setItem(
        'prism_appearance_cache',
        JSON.stringify({
          themeStyle: 'gloss',
          themeMode: 'light',
          darkVariant: 'default',
          accentColor: '#1D4ED8',
          hoverGlowColor: '#1D4ED8',
          glossEffects: 'balanced',
          uiFont: 'faustina',
          editorFont: 'faustina',
          monoFont: 'fira-code',
        }),
      );
    }, seeded);

    // No `?window=ingestion-log` query: only the injected __PRISM_WINDOW__ identifies it.
    await page.goto('/');
    const heading = page.getByRole('heading', { name: 'Ingestion log', exact: true });
    await expect(heading).toBeVisible({ timeout: 30000 });
    await expect(page.locator('[data-region="ingestion-log-window"]')).toBeVisible();
    await expect(page.locator('.sidebar')).toHaveCount(0);
    await expect(page.locator('html')).toHaveClass(/theme-gloss/);
    await expect(page.locator('html')).toHaveClass(/mode-light/);
    await expect(page.getByText('Seeded detached log line')).toBeVisible();
    await expect(page.getByRole('progressbar', { name: 'Ingestion progress' })).toHaveAttribute('aria-valuenow', '50');

    const typography = await page.evaluate(() => ({
      sans: document.documentElement.style.getPropertyValue('--font-sans'),
      editor: document.documentElement.style.getPropertyValue('--font-editor'),
      mono: document.documentElement.style.getPropertyValue('--font-mono'),
    }));
    expect(typography.sans).toContain('Faustina');
    expect(typography.editor).toContain('Faustina');
    expect(typography.mono).toContain('Fira Code');
    expect(errors).toEqual([]);
  });

  test('detached ingestion log mirrors live primary logs exactly once and clears both windows', async ({ page, context }) => {
    test.setTimeout(150000);
    const errors = collectErrors(page);
    await boot(page, 'editor');

    await expect
      .poll(() => page.evaluate(() => (window as any).fixtureEventCount?.('ingestion-progress') ?? 0), {
        timeout: 15000,
      })
      .toBeGreaterThan(0);
    // React StrictMode cleans up its first dev listener; wait for a single one.
    await expect
      .poll(() => page.evaluate(() => (window as any).fixtureEventCount?.('ingestion-progress') ?? 0), {
        timeout: 10000,
      })
      .toBe(1);

    const detached = await context.newPage();
    const detachedErrors = collectErrors(detached);
    await detached.goto('/?window=ingestion-log');
    await expect(detached.locator('[data-region="ingestion-log-window"]')).toBeVisible({ timeout: 30000 });
    await expect(detached.getByRole('heading', { name: 'Ingestion log', exact: true })).toBeVisible();

    const entries = detached.locator('.ingestion-log-window__entry');

    // Clear any boot-time extractor probe line so the mirror counts below are exact.
    await detached.getByRole('button', { name: /Clear/ }).click();
    await expect(entries).toHaveCount(0);
    await expect
      .poll(() =>
        page.evaluate(() => {
          const raw = localStorage.getItem('prism_ingestion_log_snapshot_v1');
          return raw ? (JSON.parse(raw).logs.length as number) : 0;
        }),
      )
      .toBe(0);

    // Two native extractor events arrive in the main window; the detached
    // follower receives each BroadcastChannel mirror exactly once.
    await page.evaluate(() => {
      (window as any).fixtureEmit('ingestion-progress', '1/3 Testing.md');
      (window as any).fixtureEmit('ingestion-error', 'warn: fixture extractor warning');
    });

    await expect(detached.getByText('1/3 Testing.md')).toHaveCount(1, { timeout: 10000 });
    await expect(detached.getByText('warn: fixture extractor warning')).toHaveCount(1);
    await expect(
      entries.filter({ hasText: /1\/3 Testing\.md|warn: fixture extractor warning/ }),
    ).toHaveCount(2);
    await expect(entries).toHaveCount(2);
    // 2 entries total means no duplicate ids/messages were appended.
    await expect(detached.locator('.ingestion-log-window__count')).toContainText('2 / 2 entries');
    await expect(detached.getByRole('progressbar', { name: 'Ingestion progress' })).toHaveAttribute(
      'aria-valuenow',
      '33',
    );

    // Clear in the detached window clears the mirrored snapshot and the
    // primary window's log state, and live sync keeps working afterwards.
    await detached.getByRole('button', { name: /Clear/ }).click();
    await expect(entries).toHaveCount(0);
    await expect(detached.getByText('No matching log entries.')).toBeVisible();
    await expect
      .poll(() =>
        page.evaluate(() => {
          const raw = localStorage.getItem('prism_ingestion_log_snapshot_v1');
          if (!raw) return -1;
          return JSON.parse(raw).logs.length as number;
        }),
      )
      .toBe(0);

    await page.evaluate(() => (window as any).fixtureEmit('ingestion-error', 'another warning line'));
    await expect(detached.getByText('another warning line')).toHaveCount(1, { timeout: 10000 });
    await expect(entries).toHaveCount(1);

    expect(errors).toEqual([]);
    expect(detachedErrors).toEqual([]);
  });

  test('sidebar note rows render a single pencil action without duplicate Edit note button', async ({ page }) => {
    test.setTimeout(90000);
    const errors = collectErrors(page);
    await boot(page, 'editor');
    const row = page.locator('[data-note-path="/vault/Loose.md"]');
    await expect(row).toBeVisible({ timeout: 45000 });
    await row.hover();

    await expect(row.getByTitle('Edit note (open in editor)')).toHaveCount(0);
    await expect(row.getByRole('button', { name: 'Edit Loose', exact: true })).toHaveCount(0);
    await expect(row.getByTitle('Rename Note')).toBeVisible();
    await expect(row.getByTitle('Delete Note')).toBeVisible();
    // The compact overflow menu is present in the DOM (shown at narrow widths).
    await expect(row.locator('button.sidebar-compact-actions')).toHaveCount(1);

    const glyphs = await row.evaluate((element) =>
      Array.from(element.querySelectorAll<SVGElement>('button svg')).map((svg) => ({
        name: svg.getAttribute('data-icon-name'),
        markup: svg.innerHTML,
      })),
    );
    expect(glyphs.map((glyph) => glyph.name)).toEqual(['Edit3', 'Trash2', 'MoreHorizontal']);
    // In Industrial (pixelart), Pencil and Edit3 render the identical glyph;
    // removing the duplicate Edit note action leaves three unique icons.
    expect(new Set(glyphs.map((glyph) => glyph.markup)).size).toBe(glyphs.length);
    expect(errors).toEqual([]);
  });
});
