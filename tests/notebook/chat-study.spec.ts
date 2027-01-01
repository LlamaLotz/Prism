import { test, expect, type Locator, type Page } from '@playwright/test';

const HARNESS = '/tests/notebook/study-harness.html';

async function openNotebook(page: Page, query = '') {
  await page.goto(`${HARNESS}?${query}`);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
}
async function openChat(page: Page, query: string, title: string, id: string) {
  await openNotebook(page, query);
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: title })).toHaveCount(1);
  await conversation.selectOption(id);
}
const richChat = (page: Page) => openChat(page, 'richchat', 'Rich conversation', 'chat-rich');
const openMaterial = (page: Page, name: string) => page.getByRole('button', { name, exact: false }).first().click();
const editMaterial = async (page: Page) => {
  await page.locator('.study-artifact:visible summary[aria-label="Material actions"]').click();
  await page.getByRole('button', { name: 'Edit', exact: true }).click();
};
const artifact = (page: Page) => page.locator('.study-artifact:visible');
const savedBody = (page: Page) => page.evaluate(() => (window as any).fixtureCalls.filter((c: any) => c.args?.action === 'saveArtifact').at(-1)?.args.payload.body);

test('a chat loads no remote picture by itself and opens only web and mail links', async ({ page }) => {
  const remote: string[] = [];
  await page.route('https://tracker.example/**', (route) => { remote.push(route.request().url()); return route.fulfill({ body: '' }); });
  await richChat(page);
  const reply = page.locator('[data-message-id="rich-reply"]');
  await expect(reply.getByRole('button', { name: 'Load remote media: a reef (tracker.example)' })).toBeVisible();
  await expect(page.locator('[data-message-id="rich-user"]').getByRole('button', { name: 'Load remote media: mine (tracker.example)' })).toBeVisible();
  await expect(page.locator('.study-chat img')).toHaveCount(0);
  expect(remote).toEqual([]);
  const links = await reply.locator('a').evaluateAll((all) => all.map((a) => a.getAttribute('href')));
  expect(links).toEqual(['https://example.com/badge', 'https://example.com/w', 'mailto:a@example.com']);
  await reply.getByRole('button', { name: 'Load remote media: a reef (tracker.example)' }).click();
  await expect.poll(() => remote).toEqual(['https://tracker.example/p.png?d=secret']);
});

test('tables, strikethrough and task lists are drawn', async ({ page }) => {
  await richChat(page);
  const reply = page.locator('[data-message-id="rich-reply"]');
  await expect(reply.locator('table td').first()).toHaveText('North');
  await expect(reply.locator('del')).toHaveText('old');
  await expect(reply.locator('input[type="checkbox"]')).toHaveCount(2);
  await expect(reply).toContainText('~5 to ~10 degrees');
});

test('answers have visible actions and code can be copied', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  await richChat(page);
  const reply = page.locator('[data-message-id="rich-reply"]');
  const row = reply.getByRole('group', { name: 'Message actions' });
  await expect(row).toHaveCSS('opacity', '1');
  await expect(row.getByRole('button')).toHaveCount(3);
  for (const name of ['Copy message', 'Save as note', 'Retry response']) await expect(row.getByRole('button', { name })).toHaveAttribute('title', name);
  const own = page.locator('[data-message-id="rich-user"]');
  const ownRow = own.getByRole('group', { name: 'Message actions' });
  await expect(ownRow).toHaveCSS('opacity', '0');
  const before = await reply.boundingBox();
  await own.hover();
  await expect(ownRow).toHaveCSS('opacity', '1');
  expect(await reply.boundingBox()).toEqual(before);
  await ownRow.getByRole('button', { name: 'Copy message' }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain('![mine]');
  await reply.getByRole('button', { name: 'Copy code' }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('const reef = 1;');
});

test('saving an answer takes the next free name and offers to open it', async ({ page }) => {
  await richChat(page);
  await page.evaluate(() => {
    (window as any).existingNotes = ['reefs need care.md', 'reefs need care 2.md'];
    (window as any).opened = [];
    window.addEventListener('prism-open-citation', (e) => (window as any).opened.push((e as CustomEvent).detail.path));
  });
  await page.locator('[data-message-id="rich-reply"]').getByRole('button', { name: 'Save as note' }).click();
  await expect(page.getByText('Saved “Reefs need care 3” to the vault.')).toBeVisible();
  await page.getByRole('button', { name: 'Open', exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).opened)).toEqual(['/vault/Reefs need care 3.md']);
});

test('a long conversation shows its newest messages first', async ({ page }) => {
  await openChat(page, 'bigchat=1000', 'Big conversation', 'chat-big');
  await expect(page.locator('[data-message-id="big-999"]')).toBeVisible();
  await expect(page.locator('[data-chat-message-id]')).toHaveCount(100);
  await page.locator('[data-message-id="big-900"]').scrollIntoViewIfNeeded();
  await page.getByRole('button', { name: 'Show earlier messages' }).click();
  await expect(page.locator('[data-chat-message-id]')).toHaveCount(200);
  await expect(page.locator('[data-message-id="big-800"]')).toHaveCount(1);
  await expect(page.getByRole('button', { name: /new messages?$/ })).toHaveCount(0);
});

test('unsaved material edits come back after the view was closed', async ({ page }) => {
  await openNotebook(page);
  await openMaterial(page, 'Learning comparison');
  await editMaterial(page);
  await page.getByLabel('Row 1 column 1').fill('Draft text');
  await page.getByRole('button', { name: 'Switch to assistant view' }).click();
  await page.getByRole('button', { name: 'Switch to notebook view' }).click();
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await openMaterial(page, 'Learning comparison');
  await expect(page.getByLabel('Row 1 column 1')).toHaveValue('Draft text');
});

test('quiz questions and options can be added, deleted and moved', async ({ page }) => {
  await openNotebook(page);
  await openMaterial(page, 'Learning check');
  await editMaterial(page);
  const first = artifact(page).locator('fieldset').first();
  // The correct option (A) moves down and stays the correct one.
  await first.getByRole('button', { name: 'Move option 1 down' }).click();
  await expect(first.getByRole('radio').nth(1)).toBeChecked();
  await first.getByRole('button', { name: 'Delete option 2' }).click();
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(first.getByRole('alert')).toHaveText('Choose the correct answer');
  await page.getByRole('button', { name: 'Undo delete' }).click();
  await expect(first.getByRole('radio').nth(1)).toBeChecked();
  await first.getByRole('button', { name: 'Add option' }).click();
  await page.getByLabel('Question 1 option 4').fill('Fourth');
  await page.getByRole('button', { name: 'Add question' }).click();
  await page.getByLabel('Question 3', { exact: true }).fill('New one');
  await artifact(page).locator('fieldset').nth(2).getByRole('button', { name: 'Move question up' }).click();
  await artifact(page).locator('fieldset').nth(0).getByRole('button', { name: 'Delete question' }).click();
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(async () => (await savedBody(page))?.questions.map((q: any) => q.question)).toEqual(['New one', 'Which section concerns virtue?']);
});

test('cards and table rows and columns can be added, deleted and moved', async ({ page }) => {
  await openNotebook(page);
  await openMaterial(page, 'Thirukkural Structure');
  await editMaterial(page);
  await artifact(page).getByRole('button', { name: 'Delete card' }).first().click();
  await artifact(page).getByRole('button', { name: 'Add card' }).click();
  await artifact(page).getByLabel('Front').last().fill('New front');
  await artifact(page).getByRole('button', { name: 'Move card up' }).last().click();
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(async () => (await savedBody(page))?.cards.map((c: any) => c.front.slice(0, 9))).toEqual(['New front', 'அறத்துப்ப']);
  await page.getByRole('button', { name: 'Tools', exact: true }).click();
  await openMaterial(page, 'Learning comparison');
  await editMaterial(page);
  await page.getByRole('button', { name: 'Add column' }).click();
  await page.getByLabel('Column 3', { exact: true }).fill('Extra');
  await page.getByRole('button', { name: 'Move column 3 left' }).click();
  await page.getByRole('button', { name: 'Delete column 1' }).click();
  await page.getByRole('button', { name: 'Undo delete' }).click();
  await page.getByRole('button', { name: 'Add row' }).click();
  await page.getByRole('button', { name: 'Move row 3 up' }).click();
  await page.getByRole('button', { name: 'Delete row 1' }).click();
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(async () => { const b = await savedBody(page); return b?.columns && [b.columns, b.rows.map((r: any) => r.cells)]; })
    .toEqual([['Topic', 'Extra', 'Description'], [[null, null, null], ['Testing', null, 'Behavior']]]);
});

for (const [theme, mode] of [['gloss', 'light'], ['industrial', 'dark']]) {
  test(`editing a quiz and a table spaces and aligns its controls, ${theme} ${mode}`, async ({ page }) => {
    const box = async (locator: Locator) => (await locator.boundingBox())!;
    const center = (rect: { y: number; height: number }) => rect.y + rect.height / 2;
    await openNotebook(page, `theme=${theme}&mode=${mode}`);

    await openMaterial(page, 'Learning check');
    await editMaterial(page);
    const quiz = artifact(page);
    const first = quiz.locator('fieldset').first();
    const fieldset = await box(first);
    const explain = await box(first.getByLabel('Explanation 1', { exact: true }));
    const addOption = await box(first.getByRole('button', { name: 'Add option' }));
    expect(explain.y - (addOption.y + addOption.height)).toBeGreaterThanOrEqual(8);
    expect(explain.width).toBeGreaterThanOrEqual(fieldset.width - 32);
    const optionField = await box(first.getByLabel('Question 1 option 1', { exact: true }));
    for (const name of ['Move option 1 down', 'Delete option 1']) {
      expect(Math.abs(center(await box(first.getByRole('button', { name }))) - center(optionField))).toBeLessThanOrEqual(1.5);
    }
    const chip2 = first.locator('.study-citation-chip[data-citation-number="2"]');
    await expect(chip2).toHaveAttribute('title', 'Testing fundamentals and a deliberately long source title');
    await expect(chip2).toHaveAttribute('aria-label', 'Source 2: Testing fundamentals and a deliberately long source title');

    await page.getByRole('button', { name: 'Tools', exact: true }).click();
    await openMaterial(page, 'Learning comparison');
    await editMaterial(page);
    const table = artifact(page);
    const save = await box(table.getByRole('button', { name: 'Save changes' }));
    const grid = await box(table.locator('.study-table'));
    expect(grid.y - (save.y + save.height)).toBeGreaterThanOrEqual(8);
    const headField = await box(table.getByLabel('Column 1', { exact: true }));
    const rowField = await box(table.getByLabel('Row 1 column 1', { exact: true }));
    expect(headField.x).toBeCloseTo(rowField.x, 1);
    const firstColumnButton = await box(table.locator('.study-column-actions button').first());
    expect(firstColumnButton.x).toBeCloseTo(headField.x, 1);
    expect(Math.abs(center(await box(table.getByRole('button', { name: 'Move row 1 down' }))) - center(rowField))).toBeLessThanOrEqual(1.5);
    await expect(table.locator('.study-citation-chip[data-citation-number="2"]')).toHaveAttribute('title', 'Testing fundamentals and a deliberately long source title');
  });
}

test('ratings show their next time, take keys 1 to 4, and an again card returns', async ({ page }) => {
  await page.clock.install();
  await openNotebook(page);
  await openMaterial(page, 'Thirukkural Structure');
  const view = artifact(page);
  await view.focus();
  await page.keyboard.press('Space');
  await expect(view.getByRole('button', { name: /^Again/ })).toContainText('10 min');
  await expect(view.getByRole('button', { name: /^Hard/ })).toContainText('1 d');
  await expect(view.getByRole('button', { name: /^Easy/ })).toContainText('4 d');
  await page.keyboard.press('1');
  await expect(view).toContainText('1 due · 2 cards');
  await page.keyboard.press('Space');
  await page.keyboard.press('3');
  await expect(view).toContainText('No cards due');
  await page.clock.fastForward('10:01');
  await expect(view).toContainText('1 due · 2 cards');
});

test('a quiz says what is missing, keeps its answers, takes keys and retries the wrong ones', async ({ page }) => {
  await openNotebook(page);
  await openMaterial(page, 'Learning check');
  const view = artifact(page);
  await view.focus();
  await page.keyboard.press('Enter');
  await expect(view).toContainText('Question 2 of 2');
  await page.keyboard.press('a');
  await page.keyboard.press('Enter');
  await expect(view).toContainText('1 question is not answered yet');
  await expect(view).toContainText('Question 1 of 2');
  await page.keyboard.press('2');
  await page.getByRole('button', { name: 'Switch to assistant view' }).click();
  await page.getByRole('button', { name: 'Switch to notebook view' }).click();
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await openMaterial(page, 'Learning check');
  await expect(view).toContainText('2 answered');
  await expect(view.getByRole('radio', { name: 'B. Formatting alone' })).toBeChecked();
  await view.getByRole('button', { name: 'Next', exact: false }).click();
  await view.getByRole('button', { name: 'Score quiz' }).click();
  await expect(view).toContainText('1 / 2 correct');
  await view.getByRole('button', { name: 'Retry wrong ones' }).click();
  await expect(view).toContainText('Question 1 of 1');
  await view.getByRole('radio', { name: 'A. Behavior' }).check();
  await view.getByRole('button', { name: 'Score quiz' }).click();
  await expect(view).toContainText('1 / 1 correct');
  expect(await page.evaluate(() => (window as any).fixtureCalls.filter((c: any) => c.args?.action === 'quizAttempt').length)).toBe(1);
});

test('a quiz exports as CSV and Anki, and a table sorts both ways', async ({ page }) => {
  await openNotebook(page);
  await openMaterial(page, 'Learning check');
  await artifact(page).locator('summary[aria-label="Material actions"]').click();
  for (const name of ['Export CSV', 'Export Anki (.apkg)', 'Export MD']) await expect(page.getByRole('button', { name, exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Tools', exact: true }).click();
  await openMaterial(page, 'Learning comparison');
  const firstCells = () => artifact(page).locator('tbody tr td:first-child').allTextContents();
  const head = artifact(page).locator('th').first();
  await head.getByRole('button').click();
  expect(await firstCells()).toEqual(['Testing', 'Virtue']);
  await expect(head).toHaveAttribute('aria-sort', 'ascending');
  await head.getByRole('button').click();
  expect(await firstCells()).toEqual(['Virtue', 'Testing']);
  await expect(head).toHaveAttribute('aria-sort', 'descending');
  await head.getByRole('button').click();
  expect(await firstCells()).toEqual(['Virtue', 'Testing']);
});

test('large materials stay small on screen and answer quickly', async ({ page }) => {
  await openNotebook(page, 'bigmaterials');
  await openMaterial(page, 'Learning comparison');
  await expect(artifact(page).locator('tbody tr')).toHaveCount(200);
  await artifact(page).getByLabel('Filter rows').fill('Row 1999');
  await expect(artifact(page).locator('tbody tr')).toHaveCount(1);
  await artifact(page).getByLabel('Filter rows').fill('');
  await editMaterial(page);
  await expect(artifact(page).locator('tbody tr')).toHaveCount(200);
  await page.getByRole('button', { name: 'Add row' }).click();
  await expect(page.getByLabel('Row 2001 column 1')).toBeVisible();
  await page.getByRole('button', { name: 'Tools', exact: true }).click();
  await openMaterial(page, 'Thirukkural Structure');
  await editMaterial(page);
  await expect(artifact(page).locator('fieldset')).toHaveCount(100);
  await artifact(page).getByRole('button', { name: 'Next 100' }).click();
  await expect(artifact(page).getByRole('group', { name: 'Card 101' })).toBeVisible();
  await artifact(page).getByRole('button', { name: 'Add card' }).click();
  await expect(artifact(page).getByRole('group', { name: 'Card 501' })).toBeVisible();
  await page.getByRole('button', { name: 'Tools', exact: true }).click();
  await openMaterial(page, 'Connected ideas');
  await expect(artifact(page).locator('.mindmap-node')).toHaveCount(300);
  await editMaterial(page);
  await page.getByLabel('Node n299').fill('Renamed idea');
  await expect(page.getByLabel('Node n299')).toHaveValue('Renamed idea');
});
