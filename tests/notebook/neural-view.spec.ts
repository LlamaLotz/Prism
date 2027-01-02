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
});
