import { test, expect } from '@playwright/test';

const url = '/tests/notebook/app-harness.html';

const controllerTool = async (page: any, tool: string, input: Record<string, unknown> = {}) =>
  page.evaluate(async ({ tool: name, input: payload }: { tool: string; input: Record<string, unknown> }) => {
    const { appController } = await import('/src/services/appController.ts');
    return appController.executeTool(name, payload);
  }, { tool, input });

test('appController drives navigation, inspect, click, type, toggle and HUD/Escape stop', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}?view=editor`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  // The shell mounts behind the splash; wait until the splash is gone and the
  // shell is revealed and settled, as a user would, before the agent acts.
  await expect(page.locator('.splash-screen-container')).toHaveCount(0, { timeout: 45000 });
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toHaveCount(1, { timeout: 45000 });

  const initial = await controllerTool(page, 'ui_inspect_screen');
  expect(initial.ok).toBe(true);
  expect(initial.layout).toBe('editor');
  expect(Array.isArray(initial.elements)).toBe(true);
  expect(initial.elements.length).toBeGreaterThan(4);
  const searchField = initial.elements.find((entry: any) => entry.label === 'Search notes');
  expect(searchField).toBeTruthy();
  expect(searchField.role).toBe('textbox');
  expect(searchField.agentId).toBeTruthy();
  // The HUD appears while the agent is controlling the app.
  await expect(page.locator('[data-agent-hud]')).toContainText('Agent controlling Prism · Press Esc to stop');
  // Escape aborts the controller immediately and hides the HUD.
  await page.keyboard.press('Escape');
  await expect(page.locator('[data-agent-hud]')).toHaveCount(0);
  const stopped = await controllerTool(page, 'ui_inspect_screen');
  expect(stopped.ok).toBe(false);
  expect(stopped.error).toContain('stopped');
  await page.evaluate(async () => {
    const { appController } = await import('/src/services/appController.ts');
    appController.startTurn();
  });

  // ui_navigate: graph, topics, settings (AI tab), notes.
  const graphResult = await controllerTool(page, 'ui_navigate', { page: 'graph' });
  expect(graphResult.ok).toBe(true);
  await expect(page.locator('[data-region="graph"]')).toBeVisible();
  let inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).layout).toBe('graph');

  await controllerTool(page, 'ui_navigate', { page: 'topics' });
  await expect(page.locator('[data-region="topics"]')).toBeVisible();
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).layout).toBe('topics');

  await controllerTool(page, 'ui_navigate', { page: 'settings', settingsTab: 'ai' });
  await expect(page.locator('.settings-page-overlay')).toBeVisible();
  await expect(page.locator('.settings-page-overlay').getByRole('heading', { name: 'AI assistant', exact: true })).toBeVisible();
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).activeSettingsTab).toBe('ai');
  expect((inspected as any).openModals).toContain('settings');

  await controllerTool(page, 'ui_close_modal', { modal: 'settings' });
  await expect(page.locator('.settings-page-overlay')).toHaveCount(0);
  await controllerTool(page, 'ui_navigate', { page: 'notes' });
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).layout).toBe('editor');
  await expect(page.locator('.sidebar')).toBeVisible();

  // ui_click: resolve by inspected agentId and open a note.
  inspected = await controllerTool(page, 'ui_inspect_screen');
  const looseRow = (inspected as any).elements.find((entry: any) => entry.label === 'Loose' && entry.agentId.startsWith('div-'));
  expect(looseRow).toBeTruthy();
  const clickResult = await controllerTool(page, 'ui_click', { target: looseRow.agentId });
  expect(clickResult.ok).toBe(true);
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('Loose');
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).activeNote?.title).toBe('Loose');

  // ui_type: CodeMirror 6 content plus a React controlled input.
  const editorType = await controllerTool(page, 'ui_type', {
    target: 'editor-source',
    text: '# Loose\n\nTyped by the UI controller.',
    clear: true,
  });
  expect(editorType.ok).toBe(true);
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('Typed by the UI controller.');
  const inputType = await controllerTool(page, 'ui_type', {
    target: 'Search notes',
    text: 'Loose',
    clear: true,
  });
  expect(inputType.ok).toBe(true);
  await expect(page.getByLabel('Search notes')).toHaveValue('Loose');

  // ui_toggle_panel: hide/show LinkHub.
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).panels.linkhub).toBe(true);
  await controllerTool(page, 'ui_toggle_panel', { panel: 'linkhub', open: false });
  await expect(page.locator('.linkhub-panel')).toHaveCount(0);
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).panels.linkhub).toBe(false);
  await controllerTool(page, 'ui_toggle_panel', { panel: 'linkhub', open: true });
  await expect(page.locator('.linkhub-panel')).toBeVisible();

  // ui_switch_editor_mode + ui_open_note + ui_close_note.
  const modeResult = await controllerTool(page, 'ui_switch_editor_mode', { mode: 'read' });
  expect(modeResult.ok).toBe(true);
  await expect(page.locator('[data-region="editor"]').getByRole('button', { name: 'Read', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await controllerTool(page, 'ui_switch_editor_mode', { mode: 'source' });
  await controllerTool(page, 'ui_close_note');
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).activeNote).toBeNull();
  const openResult = await controllerTool(page, 'ui_open_note', { title: 'Loose' });
  expect(openResult.ok).toBe(true);
  inspected = await controllerTool(page, 'ui_inspect_screen');
  expect((inspected as any).activeNote?.title).toBe('Loose');

  await page.evaluate(async () => {
    const { appController } = await import('/src/services/appController.ts');
    appController.endTurn();
  });
  expect(errors).toEqual([]);
});
