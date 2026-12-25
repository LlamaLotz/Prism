import { test, expect, type Page } from '@playwright/test';

const url = '/tests/notebook/app-harness.html';
const graph = '[data-region="graph"]';

const boot = async (page: Page, search: string) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}${search}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  return errors;
};

const ingestTrace = async (page: Page, options: { nodes: any[]; edges?: any[]; selected?: string[]; queryAnchor?: string; queryNode?: boolean }) => {
  await page.evaluate(async ({ nodes, edges = [], selected, queryAnchor, queryNode = false }) => {
    const { traceRuntime } = await import('/src/services/traceRuntime.ts');
    const id = traceRuntime.begin('chat');
    const base = {
      version: 1 as const,
      traceId: id,
      level: 'note' as const,
      queryAnchor: queryAnchor ?? (nodes[0]?.notePath ?? nodes[0]?.id ?? '/vault/Loose.md'),
    };
    traceRuntime.ingest({
      ...base,
      seq: 0,
      phase: 'query',
      atMs: 0,
      done: false,
      nodes: queryNode
        ? [{ id: `query:${id}`, kind: 'query', title: 'Synthetic query' }]
        : (nodes[0] ? [nodes[0]] : []),
    });
    traceRuntime.ingest({
      ...base,
      seq: 1,
      phase: 'graph',
      atMs: 300,
      done: true,
      nodes,
      edges,
      selected,
      summary: 'Following connections',
    });
  }, options);
};

const startLiveTrace = async (page: Page, nodes: any[], edges: any[] = [], selected?: string[]) => {
  await ingestTrace(page, { nodes, edges, selected, queryAnchor: '/vault/Loose.md', queryNode: true });
};

test.describe('retrieval trace', () => {
  test('strict panel gating: never plays or auto-opens when a note is open in Notes view', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=editor');

    await page.getByText('Loose', { exact: true }).first().click();
    await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible();
    // Note is open in Notes (editor)-only layout: starting a trace must not
    // hijack layout into Graph/Split nor animate the graph.
    await startLiveTrace(page, [
      { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.92 },
    ]);
    await page.waitForTimeout(900);
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(page.locator('.note-graph-workspace[data-split="true"]')).toHaveCount(0);
    await expect(page.locator(graph)).toHaveCount(0);
    await expect(page.locator('[data-trace-announcement]')).toHaveText('');
    await expect(page.locator('.agent-hud, [data-agent-hud]')).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('strict panel gating: never plays in Split view while a note is open', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=split');
    await page.getByText('Loose', { exact: true }).first().click();
    await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
    await startLiveTrace(page, [
      { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'semantic', score: 0.8 },
    ]);
    await page.waitForTimeout(700);
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(page.locator(`${graph} g.trace-visited`)).toHaveCount(0);
    await expect(page.locator(`${graph} g.trace-dim`)).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('plays in Graph-only view even when a note remains open after closing the editor pane', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=split');
    await page.getByText('Loose', { exact: true }).first().click();
    await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
    await page.getByRole('button', { name: 'Close editor pane' }).click();
    // Graph-only layout, active note still selected in state.
    await expect(page.locator('.note-graph-workspace[data-split="true"]')).toHaveCount(0);
    await expect(page.locator(graph)).toBeVisible();

    await ingestTrace(page, {
      nodes: [
        { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.94 },
        { id: '/vault/A/Note.md', kind: 'note', title: 'Note', notePath: '/vault/A/Note.md', reason: 'semantic', score: 0.48 },
      ],
      edges: [{ source: '/vault/Loose.md', target: '/vault/A/Note.md', kind: 'semantic', score: 0.55 }],
      selected: ['/vault/Loose.md'],
      queryAnchor: '/vault/Loose.md',
    });
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible({ timeout: 5000 });
    await expect(page.locator(`${graph} g.trace-origin`).filter({ hasText: 'Loose' }).first()).toBeVisible();
    await expect(page.locator('.trace-neuron--origin')).toBeVisible();
    await expect(page.locator('.trace-neuron--firing')).toBeVisible();
    await expect(page.locator(`${graph} g.trace-firing`)).toHaveCount(1);
    // No synthetic query beacon ever appears.
    await expect(page.locator('.trace-beacon')).toHaveCount(0);
    await expect(page.locator(`${graph} g[data-node-id^="query:"]`)).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('graph-only trace from the scroll trigger anchors on a real node with no synthetic query node', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=gloss&mode=dark&view=graph');

    await page.locator('.graph-trace-trigger').click();
    await expect(page.locator('[data-trace-layer="2d"]')).toBeVisible();
    await expect(page.locator('.trace-hud')).toHaveCount(0);
    await expect(page.locator('.trace-compact')).toHaveCount(0);
    await expect(page.locator('.trace-beacon')).toHaveCount(0);
    await expect(page.locator('.trace-neuron--origin')).toHaveCount(1);
    await expect(page.locator(`${graph} g.trace-origin`)).toHaveCount(1);
    // buildMockTrace never emits a synthetic query node and always uses a real note path.
    const mock = await page.evaluate(async () => {
      const { buildMockTrace } = await import('/src/services/retrievalTrace.ts');
      const trace = buildMockTrace({
        traceId: 'trace-check',
        notes: [{ path: '/vault/Loose.md', relativePath: 'Loose.md', name: 'Loose.md', title: 'Loose', updatedAt: 1 }],
        activeNote: null,
      });
      return {
        queryKinds: trace.flatMap((event) => event.nodes ?? []).filter((node) => node.kind === 'query').length,
        anchors: trace.map((event) => event.queryAnchor),
      };
    });
    expect(mock.queryKinds).toBe(0);
    expect(mock.anchors.every((anchor) => typeof anchor === 'string' && !anchor.startsWith('query:'))).toBe(true);

    await page.getByRole('button', { name: '3D Graph' }).click();
    await expect(page.locator('[data-trace-layer="3d"]')).toBeVisible();
    await expect(page.locator(`${graph} canvas`).first()).toBeVisible();
    await expect(page.locator('.trace-neuron--origin')).toBeVisible();
    await expect(page.locator('.trace-beacon')).toHaveCount(0);

    await page.keyboard.press('Escape');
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
    await expect(page.locator('[data-trace-announcement]')).toContainText('Trace complete');
    await expect(page.locator('.trace-hud')).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Skip', exact: true })).toHaveCount(0);
    await expect(page.locator(`${graph} g.trace-visited`).filter({ hasText: 'Loose' }).first()).toBeVisible();
    const halo = page.locator(`${graph} .trace-node-halo`).first();
    await expect(halo).toBeVisible();
    expect(await halo.evaluate((el) => getComputedStyle(el).animationName)).toBe('none');
    expect(await page.locator('.trace-neuron__halo').first().evaluate((el) => getComputedStyle(el).animationName)).toBe('none');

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
      const base = { version: 1 as const, traceId: id, level: 'note' as const, queryAnchor: '/vault/Loose.md' };
      traceRuntime.ingest({
        ...base, seq: 0, phase: 'query', atMs: 0, done: false,
        nodes: [{ id: `/query:${id}`, kind: 'query', title: 'Live query' }],
      });
      traceRuntime.ingest({
        ...base, seq: 1, phase: 'lexical', atMs: 900, done: false,
        nodes: [{ id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'lexical' }],
      });
    });

    await expect(page.locator('[data-trace-layer]')).toBeVisible();
    await expect(page.locator('[data-trace-announcement]')).toContainText('Reading the request');
    await expect.poll(() => page.locator('[data-trace-announcement]').innerText(), { timeout: 3000 }).toContain('Scanning terms');
    await expect(page.locator('.trace-hud')).toHaveCount(0);

    // Only the traced note keeps full visibility; the rest of the graph dims.
    const untouched = page.locator(`${graph} .nodes > g[data-node-id="A/Note.md"]`);
    await expect(untouched).toHaveClass(/trace-dim/);
    expect(await untouched.evaluate((el) => Number(getComputedStyle(el).opacity))).toBeLessThan(0.5);

    // A new query replaces the previous trace: its marks disappear immediately.
    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      traceRuntime.begin('chat');
    });
    await expect(page.locator(`${graph} g.trace-visited`)).toHaveCount(0);
    await expect(untouched).not.toHaveClass(/trace-dim/);

    expect(errors).toEqual([]);
  });

  test('animates trace-flow over a real graph link and clears on empty canvas', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?theme=industrial&mode=dark&view=graph');

    await startLiveTrace(
      page,
      [
        { id: '/vault/A/Note.md', kind: 'note', title: 'Note', notePath: '/vault/A/Note.md', reason: 'selected', score: 0.92 },
        { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.84 },
      ],
      [{ source: '/vault/A/Note.md', target: '/vault/Loose.md', kind: 'explicit', score: 0.7 }],
      ['/vault/A/Note.md', '/vault/Loose.md'],
    );

    const flow = page.locator(`${graph} .graph-container .trace-flow.is-selected`).first();
    await expect(flow).toBeVisible({ timeout: 5000 });
    await expect(page.locator(`${graph} .links line.trace-selected-path`).first()).toBeVisible();
    expect(await flow.evaluate((el) => getComputedStyle(el).animationName)).toContain('trace-flow-dash');

    await page.locator(`${graph} .graph-canvas > svg`).click({ position: { x: 8, y: 8 } });
    await expect(page.locator('[data-trace-layer]')).toHaveCount(0);
    await expect(page.locator(`${graph} .trace-flow`)).toHaveCount(0);
    await expect(page.locator(`${graph} g.trace-visited`)).toHaveCount(0);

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
        nodes: [{ id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected' }],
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

    await expect(page.locator('.trace-hud')).toHaveCount(0);
    await expect(page.locator('.trace-node.is-block')).toBeVisible({ timeout: 5000 });
    await expect(page.locator('.trace-node.is-block .trace-node__label')).toContainText(/Intro|p\.3/);
    await expect(page.locator('.trace-block-link')).toHaveCount(1);
    await expect(page.locator(`${graph} .graph-container g.trace-visited`).filter({ hasText: 'Loose' }).first()).toBeVisible();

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
    await expect(page.locator(`${graph} .graph-container g.trace-visited`).filter({ hasText: 'Loose' }).first()).toBeVisible({ timeout: 5000 });
    await expect(page.locator(`${graph} .trace-node-halo`).first()).toBeVisible();
    // Live events are paced by TraceProvider: wait until the scored semantic
    // event has been revealed before measuring its real node radius.
    await expect.poll(() => page.locator('[data-trace-announcement]').innerText(), { timeout: 5000 }).toContain('Matching meaning');
  };

  const radius = async () => Number(await page
    .locator(`${graph} .graph-container g.trace-visited`)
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
