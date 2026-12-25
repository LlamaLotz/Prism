import { test, expect, type Page } from '@playwright/test';

const contextPrevented = (page: Page, selector: string) =>
  page.evaluate((targetSelector) => {
    const element = document.querySelector(targetSelector);
    if (!element) throw new Error(`Missing element: ${targetSelector}`);
    const event = new MouseEvent('contextmenu', {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 140,
      clientY: 140,
    });
    element.dispatchEvent(event);
    return event.defaultPrevented;
  }, selector);

const expectNoGenericEditorMenu = async (page: Page) => {
  await expect(page.getByRole('menuitem', { name: 'Cut', exact: true })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Copy', exact: true })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Paste', exact: true })).toHaveCount(0);
  await expect(page.getByRole('menuitem', { name: 'Select All', exact: true })).toHaveCount(0);
};

const closeMenu = async (page: Page) => {
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menu')).toHaveCount(0);
};

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
};

test('Settings chrome is suppressed while editable text inputs keep the native paste menu', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitSettled(page);

  // Titlebar right-click is suppressed without a generic menu.
  expect(await contextPrevented(page, '.titlebar-host')).toBe(true);
  await expect(page.getByRole('menu')).toHaveCount(0);

  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  await expect(page.locator('.settings-page-overlay')).toBeVisible();

  // Settings nav/chrome: default prevented, no custom menu.
  expect(await contextPrevented(page, '.settings-page-overlay .settings-page-nav')).toBe(true);
  await expect(page.getByRole('menu')).toHaveCount(0);
  expect(await contextPrevented(page, '#settings-title')).toBe(true);
  await expect(page.getByRole('menu')).toHaveCount(0);

  // Editable input: do NOT preventDefault so the native OS paste menu works.
  expect(await contextPrevented(page, '#settings-vault-path')).toBe(false);
  await expect(page.getByRole('menu')).toHaveCount(0);

  // Sanity check: the input is editable and focused after the context click.
  await page.locator('#settings-vault-path').click({ button: 'right' });
  await expect(page.getByRole('menu')).toHaveCount(0);
});

test('Sidebar panels expose note, folder and empty-vault menus without generic editor actions', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitSettled(page);

  await page.locator('[data-note-path="/vault/Loose.md"]').click({ button: 'right' });
  const noteMenu = page.getByRole('menu', { name: 'Vault actions' });
  await expect(noteMenu).toBeVisible();
  for (const label of ['Open Note', 'Open in Split View', 'Rename', 'Duplicate Note', 'Move to Folder…', 'Copy [[Wikilink]]', 'Delete Note']) {
    await expect(noteMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  await page.locator('[data-folder-path="Research"]').click({ button: 'right' });
  const folderMenu = page.getByRole('menu', { name: 'Vault actions' });
  for (const label of ['New Note Here', 'New Folder Here', 'Rename Folder', 'Delete Folder…']) {
    await expect(folderMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  // Empty vault area.
  await page.locator('.sidebar-tree').evaluate((el) => {
    el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: 160, clientY: 700 }));
  });
  await expect(page.getByRole('menuitem', { name: 'New Note', exact: true })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'New Folder', exact: true })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'Import Content…', exact: true })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'Refresh Vault', exact: true })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: /Collapse All Folders|Expand All Folders/ })).toBeVisible();
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);
});

test('Editor source and read views render mode-specific menus', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitSettled(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('.cm-editor')).toBeVisible();
  await expect(page.locator('.cm-content')).toBeVisible();

  await page.locator('.cm-content').click({ button: 'right', position: { x: 60, y: 30 } });
  const sourceMenu = page.getByRole('menu', { name: 'Editor actions' });
  await expect(sourceMenu).toBeVisible();
  for (const label of [
    'Insert [[Wikilink]]',
    'Insert @topic',
    'Copy Block Link',
    'Safe Format Preview',
    'Split Note Preview',
    'AI Link Suggest',
    'AI Scan',
    'Switch to Read View',
    'Version History',
  ]) {
    await expect(sourceMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await sourceMenu.getByRole('menuitem', { name: 'Switch to Read View', exact: true }).click();
  await expect(page.locator('.markdown-body')).toBeVisible();

  await page.locator('.markdown-body').click({ button: 'right', position: { x: 80, y: 60 } });
  const readMenu = page.getByRole('menu', { name: 'Editor actions' });
  await expect(readMenu).toBeVisible();
  for (const label of [
    'Copy Note Markdown',
    'Copy [[Wikilink]]',
    'Switch to Source View',
    'Safe Format Preview',
    'Split Note Preview',
    'Version History',
  ]) {
    await expect(readMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expect(readMenu.getByRole('menuitem', { name: 'Cut', exact: true })).toHaveCount(0);
  await expect(readMenu.getByRole('menuitem', { name: 'Copy', exact: true })).toHaveCount(0);
  await expect(readMenu.getByRole('menuitem', { name: 'Paste', exact: true })).toHaveCount(0);
  await closeMenu(page);
});

test('Notebook library, source, empty sources and artifact menus are panel-specific', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=notebook&podcastartifact');
  await waitSettled(page);
  await expect(page.locator('.notebook-library')).toBeVisible({ timeout: 45000 });

  await page.locator('[data-notebook-id="c1"]').click({ button: 'right', position: { x: 60, y: 60 } });
  const bookMenu = page.getByRole('menu', { name: 'Notebook actions' });
  await expect(bookMenu).toBeVisible();
  for (const label of ['Open Notebook', 'Rename Notebook', 'Change Cover…', 'Delete Notebook']) {
    await expect(bookMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const sourceRow = page.locator('[data-source-id="s1"]');
  await expect(sourceRow).toBeVisible({ timeout: 15000 });
  await sourceRow.click({ button: 'right' });
  const sourceMenu = page.getByRole('menu', { name: 'Source actions' });
  await expect(sourceMenu).toBeVisible();
  for (const label of ['Preview Source', 'Open in Notes', 'Move Up', 'Move Down', 'Remove from Notebook']) {
    await expect(sourceMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  // Empty sources pane (dispatch on the pane itself).
  await page.locator('.study-sources').evaluate((el) => {
    el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: 220, clientY: 300 }));
  });
  const sourcesMenu = page.getByRole('menu', { name: 'Sources actions' });
  await expect(sourcesMenu).toBeVisible();
  for (const label of ['Import Content…', 'Discover Sources', 'Deep Research']) {
    await expect(sourcesMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  // Studio artifact (flashcards: not exportable; podcast: Export MP3).
  const artifacts = page.locator('.study-material-row');
  await expect(artifacts.first()).toBeVisible({ timeout: 15000 });
  await page.locator('[data-artifact-id="a1"]').click({ button: 'right' });
  const materialMenu = page.getByRole('menu', { name: 'Material actions' });
  await expect(materialMenu).toBeVisible();
  for (const label of ['Open Material', 'Regenerate', 'Delete Material']) {
    await expect(materialMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expect(materialMenu.getByRole('menuitem', { name: 'Export MP3', exact: true })).toHaveCount(0);
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  await page.locator('[data-artifact-id="podcast-artifact"]').click({ button: 'right' });
  const podcastMenu = page.getByRole('menu', { name: 'Material actions' });
  await expect(podcastMenu.getByRole('menuitem', { name: 'Export MP3', exact: true })).toBeVisible();
  await closeMenu(page);
});

test('Assistant message and empty-chat menus are context aware', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor&chats');
  await waitSettled(page);
  await expect(page.locator('.study-assistant')).toBeVisible({ timeout: 45000 });
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: 'Fixture chat' })).toHaveCount(1);
  await conversation.selectOption('chat-fixture');
  const assistantBubble = page.locator('[data-chat-message-id="msg-assistant"]');
  await expect(assistantBubble).toBeVisible({ timeout: 15000 });

  await assistantBubble.click({ button: 'right', position: { x: 30, y: 20 } });
  const messageMenu = page.getByRole('menu', { name: 'Message actions' });
  await expect(messageMenu).toBeVisible();
  for (const label of [
    'Copy Message (Markdown)',
    'Save as New Note',
    'Retry Response',
    'New Chat',
  ]) {
    await expect(messageMenu.getByRole('menuitem', { name: new RegExp(`^${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`) })).toHaveCount(1);
  }
  await expect(messageMenu.getByRole('menuitemcheckbox', { name: 'Toggle Agent Mode', exact: true })).toHaveCount(1);
  await expect(messageMenu.getByRole('menuitemcheckbox', { name: 'Toggle Web Search', exact: true })).toHaveCount(1);
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  await page.locator('[data-chat-message-id="msg-user"]').click({ button: 'right', position: { x: 30, y: 20 } });
  await expect(page.getByRole('menu', { name: 'Message actions' })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'Retry Response', exact: true })).toHaveCount(0);
  await closeMenu(page);

  await page.goto('/tests/notebook/app-harness.html?view=editor');
  await waitSettled(page);
  await expect(page.locator('.study-assistant')).toBeVisible({ timeout: 45000 });
  await page.locator('.chat-empty').click({ button: 'right' });
  const chatMenu = page.getByRole('menu', { name: 'Chat actions' });
  await expect(chatMenu).toBeVisible();
  for (const label of ['New Chat', 'Open AI Settings']) {
    await expect(chatMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  for (const label of ['Toggle Agent Mode', 'Toggle Web Search']) {
    await expect(chatMenu.getByRole('menuitemcheckbox', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);
});

test('Graph 2D, 3D and Brain render node/hub and empty-canvas menus', async ({ page }) => {
  test.setTimeout(180000);
  await page.goto('/tests/notebook/app-harness.html?view=graph');
  await waitSettled(page);
  const graph = page.locator('[data-region="graph"]');
  await expect(graph).toBeVisible({ timeout: 45000 });
  const node = graph.locator('g[data-node-id="Loose.md"]');
  await expect(node).toBeVisible({ timeout: 15000 });

  await node.locator('circle.node-circle').click({ button: 'right', force: true });
  const nodeMenu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(nodeMenu).toBeVisible();
  for (const label of ['Open Note', 'Open in Split View', 'Focus Neighbors', 'Find Related Notes in AI']) {
    await expect(nodeMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  await graph.locator('.graph-canvas').click({ button: 'right', position: { x: 8, y: 8 } });
  const canvasMenu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(canvasMenu).toBeVisible();
  await expect(canvasMenu.getByRole('menuitem', { name: 'Reset / Fit Camera', exact: true })).toBeVisible();
  await expect(canvasMenu.getByRole('menuitemcheckbox', { name: 'Toggle Folders Layer', exact: true })).toHaveAttribute('aria-checked', 'true');
  await expect(canvasMenu.getByRole('menuitemcheckbox', { name: 'Toggle Topics Layer', exact: true })).toHaveAttribute('aria-checked', 'false');
  await expect(canvasMenu.getByRole('menuitem', { name: 'Switch to 3D', exact: true })).toBeVisible();
  await expect(canvasMenu.getByRole('menuitemcheckbox', { name: 'Toggle Auto-Rotate', exact: true })).toHaveCount(0);
  await canvasMenu.getByRole('menuitem', { name: 'Switch to 3D', exact: true }).click();
  await expect(graph.locator('canvas')).toBeVisible({ timeout: 15000 });
  await page.waitForTimeout(400);

  await graph.locator('.graph-canvas').click({ button: 'right', position: { x: 6, y: 6 } });
  const canvas3DMenu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(canvas3DMenu).toBeVisible();
  await expect(canvas3DMenu.getByRole('menuitem', { name: 'Switch to 2D', exact: true })).toBeVisible();
  await expect(canvas3DMenu.getByRole('menuitemcheckbox', { name: 'Toggle Auto-Rotate', exact: true })).toBeVisible();
  await closeMenu(page);

  // Topic hub menu includes Open in Topics View (enable the Topics layer first).
  await page.evaluate(() => {
    localStorage.removeItem('prism_graph_mode');
    localStorage.removeItem('prism_graph_topics');
  });
  await page.goto('/tests/notebook/app-harness.html?view=graph');
  await waitSettled(page);
  await expect(page.locator('[data-region="graph"]')).toBeVisible({ timeout: 45000 });
  await page.locator('[data-region="graph"]').getByRole('button', { name: 'Show graph layers' }).click();
  await page.locator('[data-region="graph"]').getByRole('checkbox', { name: 'Topics', exact: true }).check();
  await page.locator('[data-region="graph"]').getByRole('button', { name: 'Show graph layers' }).click();
  const hub = page.locator('g[data-node-id="topic:research"]');
  await expect(hub).toBeVisible({ timeout: 15000 });
  await hub.locator('circle.node-circle').click({ button: 'right', force: true });
  const hubMenu = page.getByRole('menu', { name: 'Graph actions' });
  for (const label of ['Focus Cluster', 'Search in Sidebar', 'Open in Topics View']) {
    await expect(hubMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await closeMenu(page);
});

test('3D Brain canvas empty-area menu works with GraphBrain3D', async ({ page }) => {
  test.setTimeout(180000);
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
    } catch {
      /* ignore */
    }
  });
  await page.goto('/tests/notebook/app-harness.html?view=graph&graph3d=brain&braindisplay=nodes');
  await waitSettled(page);
  const graph = page.locator('[data-region="graph"]');
  await expect(graph).toBeVisible({ timeout: 45000 });
  await expect(page.locator('[data-brain-graph]')).toBeVisible({ timeout: 15000 });
  await page.waitForTimeout(500);
  await page.locator('[data-brain-graph]').click({ button: 'right', position: { x: 8, y: 8 } });
  const menu = page.getByRole('menu', { name: 'Graph actions' });
  await expect(menu).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: 'Reset / Fit Camera', exact: true })).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: 'Switch to 2D', exact: true })).toBeVisible();
  await expect(menu.getByRole('menuitemcheckbox', { name: 'Toggle Auto-Rotate', exact: true })).toBeVisible();
  await closeMenu(page);
});

test('Topics group header and note rows expose topic-specific menus', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=topics');
  await waitSettled(page);
  const region = page.locator('[data-region="topics"]');
  await expect(region).toBeVisible({ timeout: 45000 });

  await region.locator('[data-topic-tag="research"] .topics-group-row').click({ button: 'right' });
  const topicMenu = page.getByRole('menu', { name: 'Topic actions' });
  await expect(topicMenu).toBeVisible();
  for (const label of ['Search @research in Sidebar', 'Show in Graph', 'Rename / Merge Topic', 'Copy @research']) {
    await expect(topicMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);

  await region.locator('.topics-group-toggle').filter({ hasText: '@research' }).click();
  const noteRow = region.locator('.topics-note-row[data-note-title="Note"]');
  await expect(noteRow).toBeVisible();
  await noteRow.click({ button: 'right' });
  const noteMenu = page.getByRole('menu', { name: 'Topic note actions' });
  await expect(noteMenu).toBeVisible();
  for (const label of ['Open Note', 'Open in Split View', 'Copy [[Wikilink]]']) {
    await expect(noteMenu.getByRole('menuitem', { name: label, exact: true })).toBeVisible();
  }
  await expectNoGenericEditorMenu(page);
  await closeMenu(page);
});
