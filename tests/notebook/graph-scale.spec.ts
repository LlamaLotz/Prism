import { test, expect, type Page } from '@playwright/test';

// Vaults above 10,000 notes: bounded neighbourhood in 2D, binary graph in the
// Brain, stale node lookups and worker failure.
const url = '/tests/notebook/graph-scale-harness.html';

const commands = (page: Page, name: string) =>
  page.evaluate((command) => (window as any).fixtureCalls.filter((call: any) => call.command === command), name);

const canvasCenter = async (page: Page) => {
  const box = await page.locator('[data-brain-graph] canvas').boundingBox();
  if (!box) throw new Error('brain canvas is not rendered');
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
};

test('2D draws the neighbourhood and says how much is not shown', async ({ page }) => {
  await page.goto(url);
  const banner = page.locator('[data-graph-high-scale-banner]');
  await expect(banner).toContainText('19,997 notes not shown');
  await expect(banner).toContainText('14 topics not shown');
  expect(await commands(page, 'get_graph')).toHaveLength(0);
  expect(await commands(page, 'get_graph_binary')).toHaveLength(0);
  expect((await commands(page, 'get_graph_neighborhood'))[0].args).toMatchObject({ maxNodes: 2500 });
});

test('the Brain draws the binary graph and resolves a clicked node by index', async ({ page }) => {
  test.setTimeout(90000);
  await page.goto(`${url}?view=brain`);
  const brain = page.locator('[data-brain-graph]');
  await expect(brain).toHaveAttribute('data-brain-source', 'binary');
  await expect(brain).toHaveAttribute('data-brain-node-count', '20000', { timeout: 30000 });
  expect(await commands(page, 'get_graph_nodes')).toHaveLength(0);
  const center = await canvasCenter(page);
  await page.mouse.click(center.x, center.y);
  await expect.poll(() => page.evaluate(() => (window as any).fixtureSelected.length), { timeout: 30000 }).toBe(1);
  const lookup = (await commands(page, 'get_graph_nodes'))[0].args;
  expect(lookup).toMatchObject({ graphVersion: 5, includeFolders: true, includeTopics: false });
  const chosen = await page.evaluate(() => (window as any).fixtureSelected[0]);
  expect(chosen).toBe(`Note ${lookup.indices[0]}.md`);
});

test('a stale lookup reloads once and opens nothing', async ({ page }) => {
  test.setTimeout(90000);
  await page.goto(`${url}?view=brain&stale`);
  const brain = page.locator('[data-brain-graph]');
  await expect(brain).toHaveAttribute('data-brain-node-count', '20000', { timeout: 30000 });
  const center = await canvasCenter(page);
  await page.mouse.click(center.x, center.y);
  await expect.poll(async () => (await commands(page, 'get_graph_binary')).length, { timeout: 30000 }).toBe(2);
  await page.waitForTimeout(1000);
  expect((await commands(page, 'get_graph_binary')).length).toBe(2);
  expect(await page.evaluate(() => (window as any).fixtureSelected)).toEqual([]);
});

test('a failed layout shows an error and Retry rebuilds the Brain', async ({ page }) => {
  test.setTimeout(90000);
  await page.goto(`${url}?view=brain&bad-binary`);
  const error = page.locator('[data-brain-error]');
  await expect(error).toContainText('bad magic', { timeout: 30000 });
  await error.getByRole('button', { name: 'Retry' }).click();
  await expect(page.locator('[data-brain-graph]')).toHaveAttribute('data-brain-node-count', '20000', { timeout: 30000 });
  await expect(error).toHaveCount(0);
});

const bumpRepeatedly = async (page: Page, times: number) => {
  for (let i = 0; i < times; i += 1) {
    await page.evaluate(() => (window as any).fixtureBumpVersion());
    await page.waitForTimeout(150);
  }
};

test('a changing graph version does not reload the neighbourhood back to back', async ({ page }) => {
  await page.goto(url);
  await expect(page.locator('[data-graph-high-scale-banner]')).toBeVisible();
  const loads = async () => (await commands(page, 'get_graph_neighborhood')).length;
  const before = await loads();
  await bumpRepeatedly(page, 12);
  // About two seconds of changes with a one second minimum gap.
  expect((await loads()) - before).toBeLessThanOrEqual(3);
  // The newest version is still loaded in the end.
  const total = await loads();
  await expect.poll(loads, { timeout: 5000 }).toBeGreaterThanOrEqual(total);
  await page.waitForTimeout(2000);
  const last = await loads();
  await page.waitForTimeout(1500);
  expect(await loads()).toBe(last);
  expect(last).toBeGreaterThan(before);
});

test('a changing graph version does not rebuild the Brain back to back', async ({ page }) => {
  test.setTimeout(90000);
  await page.goto(`${url}?view=brain`);
  const brain = page.locator('[data-brain-graph]');
  await expect(brain).toHaveAttribute('data-brain-node-count', '20000', { timeout: 30000 });
  await bumpRepeatedly(page, 10);
  expect((await commands(page, 'get_graph_binary')).length).toBe(1);
  // The picture stays while the next load waits its turn.
  await expect(brain).toHaveAttribute('data-brain-node-count', '20000');
  await expect.poll(async () => (await commands(page, 'get_graph_binary')).length, { timeout: 60000 }).toBe(2);
  await page.waitForTimeout(1000);
  expect((await commands(page, 'get_graph_binary')).length).toBe(2);
});

const openBrain = async (page: Page, search = '') => {
  await page.goto(`${url}?view=brain${search}`);
  await expect(page.locator('[data-brain-graph]')).toHaveAttribute('data-brain-node-count', /^\d{5}$/, { timeout: 30000 });
  return canvasCenter(page);
};

test('hovering a node in the binary Brain shows its title', async ({ page }) => {
  test.setTimeout(90000);
  const center = await openBrain(page);
  await page.mouse.move(center.x, center.y);
  await expect(page.locator('[data-brain-graph]').getByText(/^Note \d+$/)).toBeVisible({ timeout: 30000 });
  await expect(page.locator('[data-brain-graph]').getByText('2 connections')).toBeVisible();
});

test('right-clicking a node that is not looked up yet opens its menu once it arrives', async ({ page }) => {
  test.setTimeout(90000);
  const center = await openBrain(page, '&slow-nodes');
  await page.mouse.click(center.x, center.y, { button: 'right' });
  const menu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(menu).toBeVisible({ timeout: 30000 });
  const lookup = (await commands(page, 'get_graph_nodes'))[0].args;
  await menu.getByRole('menuitem', { name: 'Open Note' }).click();
  expect(await page.evaluate(() => (window as any).fixtureSelected)).toEqual([`Note ${lookup.indices[0]}.md`]);
});

test('no menu appears when the pointer left the node before it arrived', async ({ page }) => {
  test.setTimeout(90000);
  const center = await openBrain(page, '&slow-nodes');
  await page.mouse.click(center.x, center.y, { button: 'right' });
  await page.mouse.move(center.x + 60, center.y + 40);
  await page.waitForTimeout(2000);
  await expect(page.getByRole('menu', { name: 'Graph actions' })).toHaveCount(0);
});

test('a hub in the binary Brain can be previewed and pinned as focus', async ({ page }) => {
  test.setTimeout(90000);
  const center = await openBrain(page, '&hubs&nodes=10500');
  await page.mouse.move(center.x, center.y);
  const chip = page.locator('[data-graph-focus-chip]');
  await expect(chip).toContainText(/Preview: Area \d+/, { timeout: 30000 });
  await page.mouse.click(center.x, center.y);
  await expect(chip).toHaveAttribute('data-graph-focus-pinned', 'true');
  await expect.poll(async () => (await commands(page, 'find_graph_nodes')).length).toBeGreaterThan(0);
  await chip.getByRole('button', { name: 'Clear graph focus' }).press('Enter');
  await expect(chip).toHaveCount(0);
});

const drawnNodes = (page: Page) =>
  page.locator('[data-region="graph"] g[data-node-id]').evaluateAll(
    (groups) => groups.map((group) => group.getAttribute('data-node-id')),
  );

test('a complete neighbourhood gets the folders of its notes, not every folder in the vault', async ({ page }) => {
  await page.goto(`${url}?whole&folders=10000`);
  await expect(page.locator('g[data-node-id="Projects/Alpha.md"]')).toBeAttached({ timeout: 20000 });
  expect(await drawnNodes(page)).toEqual(['Projects/Alpha.md', 'Projects/Bravo.md', 'folder:Projects']);
});

test('a small vault with thousands of folders draws the folders of its notes only', async ({ page }) => {
  await page.goto(`${url}?nodes=100&folders=5000`);
  await expect(page.locator('g[data-node-id="Projects/Alpha.md"]')).toBeAttached({ timeout: 20000 });
  expect((await drawnNodes(page)).sort()).toEqual([
    'Archive/Charlie.md', 'Projects/Alpha.md', 'Projects/Bravo.md', 'folder:Archive', 'folder:Projects',
  ]);
  await expect(page.locator('[data-graph-high-scale-banner]')).toHaveCount(0);
});

test('a small vault with a few folders still draws the empty ones', async ({ page }) => {
  await page.goto(`${url}?nodes=100&folders=3`);
  await expect(page.locator('g[data-node-id="folder:Folder 00002"]')).toBeAttached({ timeout: 20000 });
});
