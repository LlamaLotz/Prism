import { test, expect, type Page } from '@playwright/test';

const url = '/tests/notebook/app-harness.html';

const boot = async (page: Page, search: string) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}${search}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  return errors;
};

test.describe('retrieval trace', () => {
  test('starts from the AI sidebar, opens split, and restores focus on clear', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=editor');

    // A note is open, so starting the trace must auto-open Split, not Graph.
    await page.getByText('Loose', { exact: true }).first().click();
    const composer = page.getByRole('textbox', { name: 'Message', exact: true });
    await composer.focus();
    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      const { buildMockTrace } = await import('/src/services/retrievalTrace.ts');
      const id = traceRuntime.begin('chat');
      const note = { path: '/vault/Loose.md', relativePath: 'Loose.md', name: 'Loose.md', title: 'Loose', updatedAt: 1 };
      traceRuntime.ingestAll(buildMockTrace({ traceId: id, notes: [note], activeNote: note }), { replay: true });
    });
    await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud')).toBeVisible();
    await expect(page.locator('[data-trace-announcement]')).toHaveAttribute('aria-live', 'polite');

    // Skip advances to the terminal payload without requiring the timer.
    await page.getByRole('button', { name: 'Skip', exact: true }).first().click();
    await expect(page.locator('.trace-hud__phase')).toHaveText('Trace complete');
    await expect(page.locator('.trace-hud__selected')).toContainText('4 selected');
    await expect(page.locator('.trace-edge.is-selected').first()).toBeVisible();
    await expect(page.locator('.trace-edge.is-pending').first()).toBeVisible();

    await page.locator('.trace-hud').getByRole('button', { name: 'Clear retrieval trace' }).click();
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(composer).toBeFocused();

    expect(errors).toEqual([]);
  });

  test('runs from Graph without a note and keeps 3D parity', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=gloss&mode=dark&view=graph');

    await page.locator('.graph-trace-trigger').click();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud')).toBeVisible();

    await page.getByRole('button', { name: '3D Graph' }).click();
    await expect(page.locator('[data-trace-layer="3d"]')).toBeVisible();
    await expect(page.locator('.trace-beacon')).toBeVisible();

    await page.locator('.trace-hud').getByRole('button', { name: 'Clear retrieval trace' }).click();
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(page.locator('[data-trace-trigger="graph"]')).toBeFocused();

    expect(errors).toEqual([]);
  });

  test('reduced motion renders the complete static path', async ({ page }) => {
    test.setTimeout(90000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const errors = await boot(page, '?theme=industrial&mode=dark&view=graph');

    await page.locator('.graph-trace-trigger').click();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud__phase')).toHaveText('Trace complete');
    await expect(page.getByRole('button', { name: 'Skip', exact: true })).toHaveCount(0);
    await expect(page.locator('.trace-edge.is-selected').first()).toBeVisible();

    expect(errors).toEqual([]);
  });
});

test.describe('retrieval trace live integration', () => {
  test('paces live events instead of jumping to the newest payload', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=graph');

    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      const id = traceRuntime.begin('chat');
      const base = { version: 1 as const, traceId: id, level: 'note' as const, queryAnchor: `query:${id}` };
      traceRuntime.ingest({
        ...base, seq: 0, phase: 'query', atMs: 0, done: false,
        nodes: [{ id: `query:${id}`, kind: 'query', title: 'Live query' }],
      });
      traceRuntime.ingest({
        ...base, seq: 1, phase: 'lexical', atMs: 900, done: false,
        nodes: [{ id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'lexical' }],
      });
    });

    await expect(page.locator('[data-trace-layer]')).toBeVisible();
    // Both events are already in the runtime buffer; the view must still show
    // the first one until the paced queue advances.
    await expect(page.locator('.trace-hud__phase')).toHaveText('Reading the request');
    await expect.poll(() => page.locator('.trace-hud__phase').innerText(), { timeout: 3000 }).toBe('Scanning terms');

    expect(errors).toEqual([]);
  });

  test('renders block nodes as satellites on their real parent note', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=graph');

    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      const id = traceRuntime.begin('agent');
      const base = { version: 1 as const, traceId: id, level: 'note' as const, queryAnchor: '/vault/Loose.md' };
      traceRuntime.ingest({
        ...base, seq: 0, phase: 'query', atMs: 0, done: false,
        nodes: [{ id: `query:${id}`, kind: 'query', title: 'Read this paragraph' }],
      });
      traceRuntime.ingest({
        ...base, seq: 1, phase: 'tool_search', atMs: 400, done: true,
        nodes: [
          { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'read' },
          {
            id: '/vault/Loose.md#b1',
            kind: 'block',
            title: 'Loose',
            notePath: '/vault/Loose.md',
            parentId: '/vault/Loose.md',
            blockId: 'b1',
            headingPath: ['Loose', 'Intro'],
            page: 3,
            reason: 'read',
          },
        ],
        edges: [{ source: '/vault/Loose.md', target: '/vault/Loose.md#b1', kind: 'contains' }],
        summary: 'Reading a paragraph',
      });
    });

    await expect(page.locator('.trace-node.is-block')).toBeVisible({ timeout: 5000 });
    await expect(page.locator('.trace-node.is-block .trace-node__label')).toContainText(/Intro|p\.3/);
    await expect(page.locator('.trace-block-link')).toHaveCount(1);
    await expect(page.locator('.graph-container g.trace-visited').filter({ hasText: 'Loose' }).first()).toBeVisible();

    expect(errors).toEqual([]);
  });
});

test('weights real 2D node radius by trace score', async ({ page }) => {
  test.setTimeout(90000);
  const errors = await boot(page, '?theme=industrial&mode=dark&view=graph');

  const start = async (score: number) => {
    await page.evaluate(async (value) => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      const id = traceRuntime.begin('chat');
      const base = { version: 1 as const, traceId: id, level: 'note' as const, queryAnchor: '/vault/Loose.md' };
      traceRuntime.ingest({
        ...base, seq: 0, phase: 'query', atMs: 0, done: false,
        nodes: [{ id: `query:${id}`, kind: 'query', title: 'Score test' }],
      });
      traceRuntime.ingest({
        ...base, seq: 1, phase: 'semantic', atMs: 300, done: true,
        nodes: [{ id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', score: value, reason: 'semantic' }],
        summary: 'Matching meaning',
      });
    }, score);
    await expect(page.locator('.graph-container g.trace-visited').filter({ hasText: 'Loose' }).first()).toBeVisible({ timeout: 5000 });
    await expect(page.locator('.trace-node-halo').first()).toBeVisible();
  };

  const radius = async () => Number(await page
    .locator('.graph-container g.trace-visited')
    .filter({ hasText: 'Loose' })
    .first()
    .locator('circle.node-circle')
    .getAttribute('r'));

  await start(0.95);
  const high = await radius();

  await page.evaluate(async () => {
    const { traceRuntime } = await import('/src/services/traceRuntime.ts');
    traceRuntime.clear();
  });
  await start(0.1);
  await expect.poll(radius, { timeout: 5000 }).toBeLessThan(high);

  expect(errors).toEqual([]);
});
