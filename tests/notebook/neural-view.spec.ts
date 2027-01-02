import { test, expect, type Page } from '@playwright/test';

const url = '/tests/notebook/graph-scale-harness.html';
const graph = '[data-region="graph"]';
const neural = '[data-neural-graph]';

// Matches GraphNeural3D camera constants so tests hover/click real projected points.
const HOME_POSITION: [number, number, number] = [4.35, 2.0, 4.1];
const HOME_TARGET: [number, number, number] = [0, 0, 0];
const CAMERA_FOV_DEG = 42;

function collectErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  return errors;
}

async function projectWorldPoint(
  page: Page,
  world: [number, number, number],
): Promise<{ x: number; y: number }> {
  const box = (await page.locator(`${neural} canvas`).boundingBox())!;
  const sub = (a: [number, number, number], b: [number, number, number]): [number, number, number] => [
    a[0] - b[0],
    a[1] - b[1],
    a[2] - b[2],
  ];
  const dot = (a: [number, number, number], b: [number, number, number]) =>
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const cross = (a: [number, number, number], b: [number, number, number]): [number, number, number] => [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
  const norm = (v: [number, number, number]): [number, number, number] => {
    const len = Math.hypot(v[0], v[1], v[2]) || 1;
    return [v[0] / len, v[1] / len, v[2] / len];
  };

  const forward = norm(sub(HOME_TARGET, HOME_POSITION));
  const right = norm(cross(forward, [0, 1, 0]));
  const up = norm(cross(right, forward));
  const rel = sub(world, HOME_POSITION);
  const cx = dot(rel, right);
  const cy = dot(rel, up);
  const cz = dot(rel, forward);

  const halfHeight = Math.tan(((CAMERA_FOV_DEG * Math.PI) / 180) / 2);
  const aspect = box.width / box.height;
  const ndcX = cx / (cz * halfHeight * aspect);
  const ndcY = cy / (cz * halfHeight);

  return {
    x: box.x + ((ndcX + 1) / 2) * box.width,
    y: box.y + ((1 - ndcY) / 2) * box.height,
  };
}

async function openNeural(page: Page, extra = '') {
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${url}?view=neural${extra}`);
  await expect(page.locator(neural)).toBeVisible({ timeout: 45000 });
  await expect(page.locator(`${neural} canvas`)).toBeVisible({ timeout: 15000 });
  await expect.poll(async () =>
    page.evaluate(() =>
      ((window as any).fixtureCalls as Array<{ command: string }>).some(
        (call) => call.command === 'get_neural_folders',
      ),
    ),
  ).toBe(true);
  return errors;
}

test.describe('Neural View (Galaxy GPU point cloud)', () => {
  test('default 3d view remains regular GraphView3D and header keeps invariants', async ({ page }) => {
    const errors = collectErrors(page);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`${url}?view=3d`);
    await expect(page.locator(`${graph} canvas`).first()).toBeVisible({ timeout: 45000 });
    await expect(page.locator(neural)).toHaveCount(0);
    await expect(page.locator(`${graph} [data-brain-graph]`)).toHaveCount(0);

    await expect(page.locator(`${graph} .graph-mode-group button`)).toHaveCount(2);
    await expect(page.locator(`${graph} .graph-header button`).filter({ hasText: /brain/i })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('renders galaxy canvas, enforces header invariants, and shows geometric fallback pill', async ({ page }) => {
    const errors = await openNeural(page, '&fallback');
    const root = page.locator(neural);
    await expect(root).toHaveAttribute('data-neural-layout', 'galaxy');
    await expect(root).toHaveAttribute('data-neural-blocks', 'false');
    await expect(root.locator('[data-neural-dock-active="galaxy"]')).toHaveText('Galaxy');
    await expect(root.locator('[data-neural-status="geometric"]')).toContainText(/Geometric layout/i);

    await expect(page.locator(`${graph} .graph-mode-group button`)).toHaveCount(2);
    await expect(page.locator(`${graph} .graph-header button`).filter({ hasText: /brain/i })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('toggling Blocks switches data-neural-blocks and refetches with includeBlocks: true', async ({ page }) => {
    const errors = await openNeural(page);
    const root = page.locator(neural);
    const blocksBtn = root.locator('[data-neural-blocks-toggle]');

    await expect(root).toHaveAttribute('data-neural-blocks', 'false');
    await expect(blocksBtn).toHaveAttribute('aria-pressed', 'false');

    await blocksBtn.click();

    await expect(root).toHaveAttribute('data-neural-blocks', 'true');
    await expect(blocksBtn).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(async () =>
      page.evaluate(() =>
        ((window as any).fixtureCalls as Array<{ command: string; args: any }>).some(
          (call) =>
            call.command === 'get_neural_projection_binary' &&
            call.args?.includeBlocks === true,
        ),
      ),
    ).toBe(true);
    expect(errors).toEqual([]);
  });

  test('hover shows safe metadata only and clicking note or block forwards target args', async ({ page }) => {
    const errors = await openNeural(page);
    const notePt = await projectWorldPoint(page, [0, 0, 0]);

    // Hover note 0 (centered at origin).
    await page.mouse.move(notePt.x, notePt.y);
    const tooltip = page.locator('[data-neural-tooltip]');
    await expect(tooltip).toBeVisible({ timeout: 10000 });
    await expect(tooltip.locator('[data-neural-tooltip-title]')).toHaveText('Note 0');
    await expect(tooltip.locator('[data-neural-tooltip-folder]')).toHaveText('Projects');
    await expect(tooltip.locator('[data-neural-tooltip-date]')).not.toBeEmpty();
    await expect(tooltip.locator('[data-neural-tooltip-block]')).toHaveCount(0);

    // Privacy invariant: only title, folder, and date appear — no body text.
    const noteTitle = (await tooltip.locator('[data-neural-tooltip-title]').textContent())!.trim();
    const noteMeta = (await tooltip.locator('[data-neural-tooltip-meta]').textContent())!.trim();
    expect((await tooltip.textContent())!.trim()).toBe(`${noteTitle}${noteMeta}`);

    // Click note 0 -> onSelectNoteByTitle('Note 0.md')
    await page.mouse.click(notePt.x, notePt.y);
    await expect.poll(async () =>
      page.evaluate(() => (window as any).fixtureSelectedDetail),
    ).toEqual([{ title: 'Note 0.md' }]);

    // Toggle Blocks on and hover block 0 at world (0, 0.8, 0).
    await page.locator('[data-neural-blocks-toggle]').click();
    await expect(page.locator(neural)).toHaveAttribute('data-neural-blocks', 'true');
    await expect.poll(async () =>
      page.evaluate(() =>
        ((window as any).fixtureCalls as Array<{ command: string; args: any }>).some(
          (call) =>
            call.command === 'get_neural_projection_binary' &&
            call.args?.includeBlocks === true,
        ),
      ),
    ).toBe(true);
    // Wait for folders request after the blocks binary reload so geometry is committed.
    await expect.poll(async () =>
      page.evaluate(() =>
        ((window as any).fixtureCalls as Array<{ command: string }>).filter(
          (call) => call.command === 'get_neural_folders',
        ).length,
      ),
    ).toBeGreaterThanOrEqual(2);

    const blockPt = await projectWorldPoint(page, [0, 0.8, 0]);
    await page.mouse.move(blockPt.x, blockPt.y);
    await expect(tooltip).toBeVisible({ timeout: 10000 });
    await expect(tooltip.locator('[data-neural-tooltip-title]')).toHaveText('Note 0');
    await expect(tooltip.locator('[data-neural-tooltip-block]')).toContainText('Block heading 0');
    await expect(tooltip.locator('[data-neural-tooltip-block]')).toContainText('#^block-0');
    await expect(tooltip.locator('[data-neural-tooltip-folder]')).toHaveText('Projects');
    await expect(tooltip.locator('[data-neural-tooltip-date]')).not.toBeEmpty();

    const blockTitle = (await tooltip.locator('[data-neural-tooltip-title]').textContent())!.trim();
    const blockLine = (await tooltip.locator('[data-neural-tooltip-block]').textContent())!.trim();
    const blockMeta = (await tooltip.locator('[data-neural-tooltip-meta]').textContent())!.trim();
    expect((await tooltip.textContent())!.trim()).toBe(`${blockTitle}${blockLine}${blockMeta}`);

    // Click block 0 -> onSelectNoteByTitle('Note 0.md', '^block-0', 10)
    await page.mouse.click(blockPt.x, blockPt.y);
    await expect.poll(async () =>
      page.evaluate(() => (window as any).fixtureSelectedDetail),
    ).toEqual([
      { title: 'Note 0.md' },
      { title: 'Note 0.md', blockId: '^block-0', line: 10 },
    ]);

    expect(errors).toEqual([]);
  });

  test('Recompute invokes recompute_neural_projection and Links returns to regular 3D view', async ({ page }) => {
    const errors = await openNeural(page);
    const root = page.locator(neural);

    await root.locator('[data-neural-recompute]').click();
    await expect.poll(async () =>
      page.evaluate(() =>
        ((window as any).fixtureCalls as Array<{ command: string }>).some(
          (call) => call.command === 'recompute_neural_projection',
        ),
      ),
    ).toBe(true);

    await root.locator('[data-neural-dock]').getByRole('button', { name: 'Links', exact: true }).click();
    await expect(page.locator(neural)).toHaveCount(0);
    await expect(page.locator(`${graph} canvas`).first()).toBeVisible({ timeout: 15000 });
    await expect(page.locator(`${graph} .graph-mode-group button`)).toHaveCount(2);
    await expect(page.locator(`${graph} .graph-header button`).filter({ hasText: /brain/i })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('morphs cleanly across galaxy, brain, clusters, and lifelines layouts', async ({ page }) => {
    const errors = await openNeural(page);
    const root = page.locator(neural);

    for (const [mode, label] of [
      ['brain', 'Brain'],
      ['clusters', 'Clusters'],
      ['lifelines', 'Lifelines'],
      ['galaxy', 'Galaxy'],
    ] as const) {
      await root.locator(`[data-neural-layout-btn="${mode}"]`).click();
      await expect(root).toHaveAttribute('data-neural-layout', mode);
      await expect(root.locator(`[data-neural-dock-active="${mode}"]`)).toHaveText(label);
      // Wait for the 650ms GPU morph to commit and settle.
      await expect(root).toHaveAttribute('data-neural-morphing', 'false', { timeout: 10000 });
    }
    expect(errors).toEqual([]);
  });

  test('toggles Neural Glow and switches all color palettes', async ({ page }) => {
    const errors = await openNeural(page);
    const root = page.locator(neural);
    const glowBtn = root.locator('[data-neural-glow-toggle]');
    const paletteSelect = root.locator('[data-neural-palette-select]');

    await expect(root).toHaveAttribute('data-neural-glow', 'false');
    await glowBtn.click();
    await expect(root).toHaveAttribute('data-neural-glow', 'true');
    await expect(glowBtn).toHaveAttribute('aria-pressed', 'true');

    for (const palette of ['synapse-violet', 'emerald', 'solar-amber', 'monochrome', 'prism-cyan'] as const) {
      await paletteSelect.selectOption(palette);
      await expect(root).toHaveAttribute('data-neural-palette', palette);
    }

    await glowBtn.click();
    await expect(root).toHaveAttribute('data-neural-glow', 'false');
    expect(errors).toEqual([]);
  });

  test('timeline replay play/pause/scrub, monthly filter toggle, and folder trail toggle & clear', async ({ page }) => {
    const errors = await openNeural(page);
    const root = page.locator(neural);

    // Timeline speed & play/pause/scrub.
    const speedBtn = root.locator('[data-neural-timeline-speed]');
    await expect(speedBtn).toHaveText('1x');
    await speedBtn.click();
    await expect(speedBtn).toHaveText('2x');
    await speedBtn.click();
    await expect(speedBtn).toHaveText('4x');

    const playBtn = root.locator('[data-neural-timeline-play]');
    await playBtn.click();
    await expect(playBtn).toHaveAttribute('aria-pressed', 'true');
    await playBtn.click();
    await expect(playBtn).toHaveAttribute('aria-pressed', 'false');

    const scrubber = root.locator('[data-neural-timeline-scrubber]');
    await scrubber.fill('400');
    await scrubber.dispatchEvent('input');
    await expect(root.locator('[data-neural-timeline-date]')).not.toBeEmpty();

    // Monthly activity bar chart toggle filter on/off.
    const firstMonthBar = root.locator('[data-neural-month-bar]').first();
    const monthKey = await firstMonthBar.getAttribute('data-neural-month-bar');
    expect(monthKey).toBeTruthy();
    await firstMonthBar.click();
    await expect(root).toHaveAttribute('data-neural-month', monthKey!);
    await expect(firstMonthBar).toHaveAttribute('aria-pressed', 'true');
    await firstMonthBar.click();
    await expect(root).toHaveAttribute('data-neural-month', '');

    // Folder trail chip toggle & clear.
    const folderChip = root.locator('[data-neural-folder-chip="0"]');
    await expect(folderChip).toBeVisible();
    await folderChip.click();
    await expect(root).toHaveAttribute('data-neural-trail', '0');
    await expect(folderChip).toHaveAttribute('aria-pressed', 'true');

    // Trail remains active when morphing to Brain & Lifelines.
    await root.locator('[data-neural-layout-btn="brain"]').click();
    await expect(root).toHaveAttribute('data-neural-layout', 'brain');
    await expect(root).toHaveAttribute('data-neural-trail', '0');

    await root.locator('[data-neural-trail-clear]').click();
    await expect(root).toHaveAttribute('data-neural-trail', '');
    expect(errors).toEqual([]);
  });

  test('dock fits cleanly down to 240px pane width without header violations', async ({ page }) => {
    const errors = await openNeural(page);
    const root = page.locator(neural);
    await page.setViewportSize({ width: 240, height: 700 });
    await page.waitForTimeout(150);

    const metrics = await root.evaluate((el) => {
      const bounds = el.getBoundingClientRect();
      const dock = el.querySelector('[data-neural-dock-shell]')?.getBoundingClientRect();
      return {
        canvasWidth: bounds.width,
        dockLeft: dock?.left ?? 0,
        dockRight: dock?.right ?? 0,
        canvasLeft: bounds.left,
        canvasRight: bounds.right,
      };
    });
    expect(metrics.dockLeft).toBeGreaterThanOrEqual(metrics.canvasLeft - 1);
    expect(metrics.dockRight).toBeLessThanOrEqual(metrics.canvasRight + 1);
    await expect(page.locator(`${graph} .graph-mode-group button`)).toHaveCount(2);
    await expect(page.locator(`${graph} .graph-header button`).filter({ hasText: /brain/i })).toHaveCount(0);
    expect(errors).toEqual([]);
  });
});
