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
