import { test, expect, type Page } from '@playwright/test';

const appUrl = '/tests/notebook/app-harness.html';
const graph = '[data-region="graph"]';

const collectErrors = (page: Page): string[] => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  return errors;
};

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

const openSettings = async (page: Page, section: string) => {
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 15000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: section, exact: true }).click();
  return overlay;
};

const rowByText = (overlay: ReturnType<Page['locator']>, text: string) =>
  overlay.locator('.settings-field-row').filter({ hasText: text });

const startTwoNoteTrace = async (page: Page) => {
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
      nodes: [
        { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.92 },
      ],
    });
    traceRuntime.ingest({
      ...base,
      seq: 1,
      phase: 'graph',
      atMs: 300,
      done: true,
      nodes: [
        { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.92 },
        { id: '/vault/A/Note.md', kind: 'note', title: 'Note', notePath: '/vault/A/Note.md', reason: 'semantic', score: 0.6 },
      ],
      edges: [{ source: '/vault/Loose.md', target: '/vault/A/Note.md', kind: 'explicit', score: 0.7 }],
      selected: ['/vault/Loose.md'],
      summary: 'Following connections',
    });
  });
};

interface CanvasStats {
  width: number;
  height: number;
  corners: number[][];
  warm: number;
  cool: number;
  vividWarm: number;
  vividCool: number;
  neutral: number;
  coloured: number;
  nonBlack: number;
  avgNeutralChroma: number;
  avgNeutralBlueRed: number;
}

const sampleCanvas = async (page: Page, selector: string): Promise<CanvasStats> => {
  const canvas = page.locator(selector);
  await expect(canvas).toBeVisible();
  const png = await canvas.screenshot();
  return page.evaluate(async (data) => {
    const img = new Image();
    img.src = `data:image/png;base64,${data}`;
    await img.decode();
    const surface = document.createElement('canvas');
    surface.width = img.width;
    surface.height = img.height;
    const ctx = surface.getContext('2d')!;
    ctx.drawImage(img, 0, 0);
    const pixels = ctx.getImageData(0, 0, img.width, img.height).data;
    let warm = 0;
    let cool = 0;
    let vividWarm = 0;
    let vividCool = 0;
    let neutral = 0;
    let coloured = 0;
    let nonBlack = 0;
    let neutralChromaSum = 0;
    let neutralBlueRedSum = 0;
    for (let y = 0; y < img.height; y += 2) {
      for (let x = 0; x < img.width; x += 2) {
        const i = (y * img.width + x) * 4;
        const r = pixels[i];
        const g = pixels[i + 1];
        const b = pixels[i + 2];
        const max = Math.max(r, g, b);
        const min = Math.min(r, g, b);
        const chroma = max - min;
        if (max > 10) nonBlack += 1;
        if (r > 60 && r > g * 1.15 && r > b * 1.15) warm += 1;
        if (b > 60 && b > r * 1.15 && g > r * 1.1) cool += 1;
        if (max > 90 && chroma > 50 && r > g * 1.15 && r > b * 1.15) vividWarm += 1;
        if (max > 90 && chroma > 50 && b > r * 1.15 && g > r * 1.1) vividCool += 1;
        if (max > 12 && chroma <= 28) {
          neutral += 1;
          neutralChromaSum += chroma;
          neutralBlueRedSum += b - r;
        }
        if (max > 40 && chroma > 45) coloured += 1;
      }
    }
    const inset = 12;
    const corners = [
      { x: inset, y: inset },
      { x: img.width - 1 - inset, y: inset },
      { x: inset, y: img.height - 1 - inset },
      { x: img.width - 1 - inset, y: img.height - 1 - inset },
    ].map(({ x, y }) => Array.from(ctx.getImageData(x, y, 1, 1).data).slice(0, 3));
    return {
      width: img.width,
      height: img.height,
      corners,
      warm,
      cool,
      vividWarm,
      vividCool,
      neutral,
      coloured,
      nonBlack,
      avgNeutralChroma: neutral ? neutralChromaSum / neutral : 0,
      avgNeutralBlueRed: neutral ? neutralBlueRedSum / neutral : 0,
    };
  }, png.toString('base64'));
};

// ---------------------------------------------------------------------------
// 1. Zero synthetic 3D trace overlay dots in Brain and Regular 3D
// ---------------------------------------------------------------------------

test('3D Brain and Regular 3D render zero synthetic RetrievalTraceOverlay dots during an active trace', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
    } catch {
      /* ignore */
    }
  });

  for (const style of ['brain', 'regular'] as const) {
    await page.goto(
      `${appUrl}?view=graph&theme=industrial&mode=dark&graph3d=${style}${style === 'brain' ? '&braindisplay=nodes' : ''}`,
    );
    await waitSettled(page);
    await expect(page.locator(`${graph}`)).toBeVisible({ timeout: 30000 });
    if (style === 'brain') {
      await expect(page.locator('[data-brain-graph] canvas')).toBeVisible({ timeout: 15000 });
    } else {
      await expect(page.locator(`${graph} .graph-canvas canvas`).first()).toBeVisible({ timeout: 15000 });
    }

    await startTwoNoteTrace(page);
    await expect(page.locator('[data-trace-announcement]')).toContainText('Following connections', { timeout: 10000 });

    // No synthetic SVG overlay layer (never any `¶` block dots, bullseyes or
    // dashed overlay edges) is mounted over either 3D renderer.
    await expect(page.locator(`${graph} [data-trace-layer]`)).toHaveCount(0);
    await expect(page.locator(`${graph} .trace-node`)).toHaveCount(0);
    await expect(page.locator(`${graph} .trace-halo`)).toHaveCount(0);
    await expect(page.locator(`${graph} .trace-neuron`)).toHaveCount(0);
    await expect(page.locator(`${graph} .trace-edge`)).toHaveCount(0);
    // The real renderer remains mounted while the trace runs natively.
    if (style === 'brain') {
      await expect(page.locator('[data-brain-graph] canvas')).toBeVisible();
    } else {
      await expect(page.locator(`${graph} .graph-canvas canvas`).first()).toBeVisible();
    }

    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      traceRuntime.clear();
    });
    await expect(page.locator('[data-trace-announcement]')).toHaveText('');
  }
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 2. Brain Graph follows the user accent color (coral #f87171)
// ---------------------------------------------------------------------------

test('Brain Graph note nodes and note links follow a coral user accent instead of staying cyan', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
    } catch {
      /* ignore */
    }
  });
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark&graph3d=brain&braindisplay=nodes`);
  await waitSettled(page);
  const brain = page.locator('[data-brain-graph]');
  await expect(brain.locator('canvas')).toBeVisible({ timeout: 30000 });
  await expect(brain).toHaveAttribute('data-node-color', '#38bdf8');
  await page.waitForTimeout(900);
  const before = await sampleCanvas(page, '[data-brain-graph] canvas');
  expect(before.vividCool, 'default sky accent renders vivid cool/cyan brain pixels').toBeGreaterThan(before.vividWarm);

  // Geometry: domain hues stay within ±18° of coral; wiki tracts/pulse sparks
  // use the accent directly while folder/topic hubs keep their own tints.
  const geometry = await page.evaluate(async () => {
    const mod = await import('/src/components/graph/brainGeometry.ts');
    const scaffold = mod.generateBrainScaffold();
    const nodes: any[] = [
      { id: 'N1.md', title: 'N1', kind: 'note', exists: true, linksCount: 2 },
      { id: 'N2.md', title: 'N2', kind: 'note', exists: true, linksCount: 1 },
      { id: 'folder:F', title: '📁 F', kind: 'folder', folderPath: 'F', exists: true, linksCount: 2 },
      { id: 'topic:t', title: '@t', kind: 'topic', tag: 't', exists: true, linksCount: 1 },
    ];
    const links: any[] = [
      { source: 'N1.md', target: 'N2.md', kind: 'link' },
      { source: 'folder:F', target: 'N1.md', kind: 'contains' },
      { source: 'topic:t', target: 'N2.md', kind: 'topic' },
    ];
    const placement = mod.placeNotesInBrain(nodes, links, { nodeColor: '#f87171', scaffold });
    const tracts = mod.buildSynapticTracts(placement, links, { maxTracts: 10, segments: 2 });
    const hueOf = (r: number, g: number, b: number) => {
      const max = Math.max(r, g, b);
      const min = Math.min(r, g, b);
      const d = max - min;
      if (d === 0) return 0;
      let h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
      h *= 60;
      return (h + 360) % 360;
    };
    const hueDistanceToZero = (h: number) => Math.min(h, 360 - h);
    const noteHues: number[] = [];
    for (let i = 0; i < placement.count; i += 1) {
      if (placement.kinds[i] !== 'note') continue;
      noteHues.push(hueOf(placement.colors[i * 3], placement.colors[i * 3 + 1], placement.colors[i * 3 + 2]));
    }
    let wikiPulseMatchesAccent = false;
    const accent = [248 / 255, 113 / 255, 113 / 255];
    const folderId = placement.indexById.get('folder:F')!;
    const topicId = placement.indexById.get('topic:t')!;
    const n1 = placement.indexById.get('N1.md')!;
    const n2 = placement.indexById.get('N2.md')!;
    const near = (index: number, x: number, y: number, z: number) =>
      Math.hypot(placement.positions[index * 3] - x, placement.positions[index * 3 + 1] - y, placement.positions[index * 3 + 2] - z) < 0.02;
    for (let t = 0; t < tracts.pulseCount; t += 1) {
      const sx = tracts.pulseStarts[t * 3];
      const sy = tracts.pulseStarts[t * 3 + 1];
      const sz = tracts.pulseStarts[t * 3 + 2];
      const ex = tracts.pulseEnds[t * 3];
      const ey = tracts.pulseEnds[t * 3 + 1];
      const ez = tracts.pulseEnds[t * 3 + 2];
      const wikiLink =
        (near(n1, sx, sy, sz) && near(n2, ex, ey, ez)) ||
        (near(n2, sx, sy, sz) && near(n1, ex, ey, ez));
      if (!wikiLink) continue;
      const col = [tracts.pulseColors[t * 3], tracts.pulseColors[t * 3 + 1], tracts.pulseColors[t * 3 + 2]];
      if (col.every((channel, index) => Math.abs(channel - accent[index]) < 0.02)) {
        wikiPulseMatchesAccent = true;
      }
    }
    const color = (index: number) => [
      placement.colors[index * 3],
      placement.colors[index * 3 + 1],
      placement.colors[index * 3 + 2],
    ];
    return {
      noteHues,
      wikiPulseMatchesAccent,
      folderColor: color(folderId),
      topicColor: color(topicId),
    };
  });
  expect(geometry.noteHues.length).toBeGreaterThan(0);
  for (const hue of geometry.noteHues) {
    const distance = Math.min(hue, 360 - hue);
    expect(distance, `note hue ${hue} stays within ±18° of coral`).toBeLessThanOrEqual(18.5);
  }
  expect(geometry.wikiPulseMatchesAccent, 'note-to-note pulse sparks use the effective accent').toBe(true);
  expect(geometry.folderColor[0]).toBeGreaterThan(0.5);
  expect(geometry.folderColor[2]).toBeGreaterThan(0.85);
  expect(geometry.topicColor[1]).toBeGreaterThan(0.65);

  // UI: Appearance -> Accent color -> coral (#f87171) recolors the Brain live.
  const overlay = await openSettings(page, 'Appearance');
  const accentRow = rowByText(overlay, 'Accent color');
  await accentRow.locator('button[title="#F87171"]').click();
  await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
  await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible({ timeout: 20000 });
  await overlay.getByRole('button', { name: 'Close settings', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });

  await expect(brain).toHaveAttribute('data-node-color', '#f87171', { timeout: 10000 });
  await page.waitForTimeout(1000);
  const after = await sampleCanvas(page, '[data-brain-graph] canvas');
  expect(
    after.vividWarm,
    `coral brain renders vivid warm pixels (vivid warm ${after.vividWarm}, vivid cool ${after.vividCool}, before vivid warm ${before.vividWarm})`,
  ).toBeGreaterThan(after.vividCool);
  expect(after.vividWarm).toBeGreaterThan(before.vividWarm + 10);
  expect(errors).toEqual([]);
});

test('Brain Graph respects an explicitly customized Graph node color over the app accent', async ({ page }) => {
  test.setTimeout(150000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
    } catch {
      /* ignore */
    }
  });
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark&graph3d=brain&braindisplay=nodes`);
  await waitSettled(page);
  const brain = page.locator('[data-brain-graph]');
  await expect(brain.locator('canvas')).toBeVisible({ timeout: 30000 });

  // Set accent coral first, then explicitly pick emerald for Graph node color.
  let overlay = await openSettings(page, 'Appearance');
  await rowByText(overlay, 'Accent color').locator('button[title="#F87171"]').click();
  await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
  await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible({ timeout: 20000 });
  await overlay.getByRole('button', { name: 'Close settings', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(brain).toHaveAttribute('data-node-color', '#f87171', { timeout: 10000 });

  overlay = await openSettings(page, 'Graph');
  await rowByText(overlay, 'Graph node color').locator('button[title="#34D399"]').click();
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(brain).toHaveAttribute('data-node-color', '#34d399', { timeout: 10000 });
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 3. Bioluminescence OFF: visible unsaturated cortical dust on Pure Black
// ---------------------------------------------------------------------------

test('3D Brain with Bioluminescence OFF keeps unsaturated cortical dust visible on Pure Black and toggles live', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
    } catch {
      /* ignore */
    }
  });
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark&variant=pure-black&graph3d=brain&braindisplay=living&graphbackdrop=none`);
  await waitSettled(page);
  const brain = page.locator('[data-brain-graph]');
  const canvas = brain.locator('canvas');
  await expect(canvas).toBeVisible({ timeout: 30000 });
  await expect(brain).toHaveAttribute('data-bioluminescence', 'true');
  await page.waitForTimeout(600);
  await canvas.evaluate((el) => { (window as any).__r4BrainCanvas = el; });

  // Live toggle OFF through Settings -> Graph.
  let overlay = await openSettings(page, 'Graph');
  const bioRow = rowByText(overlay, 'Bioluminescence');
  const bioSwitch = bioRow.getByRole('switch', { name: 'Bioluminescence', exact: true });
  await expect(bioSwitch).toHaveAttribute('aria-checked', 'true');
  await bioSwitch.click();
  await expect(bioSwitch).toHaveAttribute('aria-checked', 'false');
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(brain).toHaveAttribute('data-bioluminescence', 'false');
  // Geometry/materials are updated in place (same canvas element).
  expect(await page.evaluate(() => (window as any).__r4BrainCanvas === document.querySelector('[data-brain-graph] canvas'))).toBe(true);
  await page.waitForTimeout(900);

  const off = await sampleCanvas(page, '[data-brain-graph] canvas');
  // Pure Black canvas corners stay #000-ish while the cortical silhouette is
  // clearly present (non-black neutral dust, far more than the 2 real notes).
  for (const corner of off.corners) {
    expect(Math.max(...corner), `pure black corner ${corner.join(',')} stays near #000000`).toBeLessThanOrEqual(8);
  }
  expect(off.neutral, `neutral cortical dust pixels visible (neutral ${off.neutral}, nonBlack ${off.nonBlack})`).toBeGreaterThan(2500);
  expect(off.neutral).toBeGreaterThan(off.coloured * 6);
  expect(off.avgNeutralChroma, `dust is unsaturated (avg chroma ${off.avgNeutralChroma.toFixed(2)})`).toBeLessThanOrEqual(24);
  expect(off.avgNeutralBlueRed, `dust has no blue/cyan cast (avg b-r ${off.avgNeutralBlueRed.toFixed(2)})`).toBeLessThanOrEqual(22);

  // Toggle back ON in place without rebuilding.
  overlay = await openSettings(page, 'Graph');
  const onRow = rowByText(overlay, 'Bioluminescence');
  const onSwitch = onRow.getByRole('switch', { name: 'Bioluminescence', exact: true });
  await expect(onSwitch).toHaveAttribute('aria-checked', 'false');
  await onSwitch.click();
  await expect(onSwitch).toHaveAttribute('aria-checked', 'true');
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(brain).toHaveAttribute('data-bioluminescence', 'true');
  expect(await page.evaluate(() => (window as any).__r4BrainCanvas === document.querySelector('[data-brain-graph] canvas'))).toBe(true);
  await expect(brain.locator('canvas')).toBeVisible();
  await page.waitForTimeout(600);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 4. Closing the AI Assistant sidebar clears active trace highlights
// ---------------------------------------------------------------------------

test('closing the AI Assistant sidebar clears active graph trace highlights', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark`);
  await waitSettled(page);
  await expect(page.locator('.study-assistant')).toBeVisible({ timeout: 30000 });
  const aiToggle = page.getByRole('button', { name: 'AI assistant', exact: true });
  await expect(aiToggle).toHaveAttribute('aria-pressed', 'true');

  await startTwoNoteTrace(page);
  await expect(page.locator('[data-trace-announcement]')).toContainText('Following connections', { timeout: 10000 });
  await expect(page.locator(`${graph} [data-trace-layer="2d"]`)).toBeVisible({ timeout: 8000 });
  await expect(page.locator(`${graph} g.trace-visited`).first()).toBeVisible({ timeout: 8000 });

  await aiToggle.click();
  await expect(aiToggle).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('.ai-shell')).toHaveAttribute('aria-hidden', 'true');

  // Trace state and all graph highlights are cleared when the AI sidebar closes.
  await expect(page.locator('[data-trace-announcement]')).toHaveText('');
  await expect(page.locator(`${graph} [data-trace-layer]`)).toHaveCount(0);
  await expect(page.locator(`${graph} g.trace-visited`)).toHaveCount(0);
  await expect(page.locator(`${graph} g.trace-dim`)).toHaveCount(0);
  await expect(page.locator(`${graph} .trace-flow`)).toHaveCount(0);
  const traceId = await page.evaluate(async () => {
    const { traceRuntime } = await import('/src/services/traceRuntime.ts');
    return traceRuntime.getSnapshot().traceId;
  });
  expect(traceId).toBeNull();
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 5. Split View: Topics with Notes/Graph + Close Pane context menus
// ---------------------------------------------------------------------------

const editorPane = '[data-workspace-pane="editor"]';
const graphPane = '[data-workspace-pane="graph"]';
const topicsPane = '[data-workspace-pane="topics"]';

const selectViewFromMenu = async (page: Page, label: 'Graph' | 'Topics' | 'Notebook') => {
  await page.getByRole('button', { name: /^More/ }).click();
  const menu = page.getByRole('menu', { name: 'More' });
  await expect(menu).toBeVisible();
  await menu.getByRole('menuitemradio', { name: label, exact: true }).click();
  await expect(menu).toHaveCount(0);
};

test('Split View supports Notes + Topics and Graph + Topics via top navigation, with no split buttons in Topics', async ({ page }) => {
  test.setTimeout(150000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=topics&theme=industrial&mode=dark`);
  await waitSettled(page);
  const topics = page.locator('[data-region="topics"]');
  await expect(topics).toBeVisible({ timeout: 45000 });
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toHaveCount(0);

  // Topics never exposes Split with Notes / Split with Graph — not in the
  // header and not in the right-click context menu.
  await expect(topics.getByRole('button', { name: 'Split with Notes', exact: true })).toHaveCount(0);
  await expect(topics.getByRole('button', { name: 'Split with Graph', exact: true })).toHaveCount(0);
  await expect(topics.locator('.topics-header').getByText(/Split with (Notes|Graph)/)).toHaveCount(0);
  await topics.locator('.topics-header').click({ button: 'right' });
  await expect(page.getByRole('menu', { name: 'Topics actions' })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Split with Notes', exact: true })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Split with Graph', exact: true })).toHaveCount(0);

  // Symmetric splitting via the top navigation bar: Topics -> Notes creates
  // the Notes + Topics split.
  await page.getByRole('button', { name: 'Notes', exact: true }).click();
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
  await expect(page.locator(editorPane)).toBeVisible();
  await expect(page.locator(topicsPane)).toBeVisible();
  await expect(page.locator(graphPane)).toBeHidden();
  await expect(page.getByRole('separator', { name: 'Resize note and topics' })).toBeVisible();
  // A split Topics header keeps its arrangement toggle and close button.
  await expect(topics.getByRole('button', { name: 'Close topics pane', exact: true })).toBeVisible();
  await expect(
    topics.getByRole('button', { name: /Arrange Topics side by side|Stack Topics vertically/ }),
  ).toBeVisible();
  await expect(topics.getByRole('button', { name: 'Split with Notes', exact: true })).toHaveCount(0);

  // Clicking a note inside Topics opens it in the adjacent Note pane without
  // leaving the split.
  await topics.locator('.topics-group-toggle').filter({ hasText: '@research' }).click();
  await topics.locator('.topics-note-row[data-note-title="Loose"]').click();
  await expect(page.locator(`${editorPane} [data-region="editor"] .cm-content`)).toContainText('Loose', { timeout: 15000 });
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
  await expect(page.locator(editorPane)).toBeVisible();
  await expect(page.locator(topicsPane)).toBeVisible();

  // Right-click Note pane -> Close Note Pane.
  await page.locator(`${editorPane} .cm-content`).click({ button: 'right', position: { x: 60, y: 30 } });
  const editorMenu = page.getByRole('menu', { name: 'Editor actions' });
  await expect(editorMenu).toBeVisible();
  await expect(editorMenu.getByRole('menuitem', { name: 'Close Note Pane', exact: true })).toBeVisible();
  await editorMenu.getByRole('menuitem', { name: 'Close Note Pane', exact: true }).click();
  await expect(page.locator(editorPane)).toBeHidden();
  await expect(page.locator(topicsPane)).toBeVisible();
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toHaveCount(0);

  // Symmetric Graph + Topics split via top navigation (Topics -> Graph).
  await selectViewFromMenu(page, 'Graph');
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
  await expect(page.locator(graphPane)).toBeVisible();
  await expect(page.locator(topicsPane)).toBeVisible();
  await expect(page.locator(editorPane)).toBeHidden();
  await expect(page.getByRole('separator', { name: 'Resize graph and topics' })).toBeVisible();
  await expect(page.locator(`${graphPane} [data-region="graph"]`)).toBeVisible({ timeout: 20000 });

  // Right-click Graph pane -> Close Graph Pane.
  await page.locator(`${graphPane} .graph-canvas`).click({ button: 'right', position: { x: 8, y: 8 } });
  const graphMenu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(graphMenu).toBeVisible();
  await expect(graphMenu.getByRole('menuitem', { name: 'Close Graph Pane', exact: true })).toBeVisible();
  await graphMenu.getByRole('menuitem', { name: 'Close Graph Pane', exact: true }).click();
  await expect(page.locator(graphPane)).toBeHidden();
  await expect(page.locator(topicsPane)).toBeVisible();

  // Re-enter Graph + Topics via top navigation; right-click Topics pane:
  // only Close Topics Pane appears, never Split with Notes/Graph.
  await selectViewFromMenu(page, 'Graph');
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible();
  await topics.locator('.topics-header').click({ button: 'right' });
  const splitTopicsMenu = page.getByRole('menu', { name: 'Topics actions' });
  await expect(splitTopicsMenu).toBeVisible();
  await expect(splitTopicsMenu.getByRole('menuitem', { name: 'Close Topics Pane', exact: true })).toBeVisible();
  await expect(splitTopicsMenu.getByRole('menuitem', { name: 'Split with Notes', exact: true })).toHaveCount(0);
  await expect(splitTopicsMenu.getByRole('menuitem', { name: 'Split with Graph', exact: true })).toHaveCount(0);
  await splitTopicsMenu.getByRole('menuitem', { name: 'Close Topics Pane', exact: true }).click();
  await expect(page.locator(topicsPane)).toBeHidden();
  await expect(page.locator(graphPane)).toBeVisible();
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('Notes + Graph split exposes Close Note Pane and Close Graph Pane in right-click menus', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark`);
  await waitSettled(page);
  await expect(page.locator(`${graph} .nodes > g[data-node-id="Loose.md"]`)).toBeVisible({ timeout: 30000 });
  await page.locator(`${graph} .nodes > g[data-node-id="Loose.md"] circle.node-circle`).click();
  await expect(page.locator('.note-graph-workspace[data-split="true"]')).toBeVisible({ timeout: 15000 });
  await expect(page.locator(editorPane)).toBeVisible();
  await expect(page.locator(graphPane)).toBeVisible();
  await expect(page.locator(editorPane).locator('.cm-content')).toContainText('Loose', { timeout: 15000 });

  // Node context menu in split view includes Close Graph Pane.
  await page.locator(`${graph} .nodes > g[data-node-id="Loose.md"] circle.node-circle`).click({ button: 'right', force: true });
  const nodeMenu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(nodeMenu).toBeVisible();
  await expect(nodeMenu.getByRole('menuitem', { name: 'Close Graph Pane', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menu')).toHaveCount(0);

  // Editor context menu in split view includes Close Note Pane.
  await page.locator(`${editorPane} .cm-content`).click({ button: 'right', position: { x: 60, y: 30 } });
  const editorMenu = page.getByRole('menu', { name: 'Editor actions' });
  await expect(editorMenu).toBeVisible();
  await expect(editorMenu.getByRole('menuitem', { name: 'Close Note Pane', exact: true })).toBeVisible();
  await editorMenu.getByRole('menuitem', { name: 'Close Note Pane', exact: true }).click();
  await expect(page.locator(editorPane)).toBeHidden();
  await expect(page.locator(graphPane)).toBeVisible();
  expect(errors).toEqual([]);
});
