import { test, expect, type Page } from '@playwright/test';
import { openConversationMenu } from './assistant-menu';

const STUDY = '/tests/notebook/study-harness.html';
const APP = '/tests/notebook/app-harness.html';

const openNotebook = async (page: Page, suffix = '') => {
  await page.goto(`${STUDY}${suffix}`);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
};

const bootApp = async (page: Page, suffix = '') => {
  await page.goto(`${APP}${suffix}`);
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
};

const savedSourceIds = (page: Page) =>
  page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter(
      (call: any) => call.command === 'study_request' && call.args.action === 'saveCollection',
    );
    return calls.at(-1)?.args.payload.sourceIds ?? null;
  });

test.describe('Wave 2 notebook UX', () => {
  test('Books selection has zero outline or border box and is carried by the book pose', async ({ page }) => {
    await page.goto(`${STUDY}?library`);
    await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
    const heading = page.getByRole('heading', { name: 'Notebooks', exact: true });
    await expect(heading.locator('svg[data-icon-name="BookOpen"]')).toBeVisible();

    const track = page.locator('.notebook-covers--books');
    const selected = page.locator('.notebook-cover--book[data-selected="true"]').first();
    await expect(selected).toBeVisible();

    const firstBook = await selected.evaluate((cover) => {
      const coverStyle = getComputedStyle(cover);
      const perspective = cover.querySelector<HTMLElement>('.perspective-book')!;
      const body = cover.querySelector<HTMLElement>('.perspective-book__body')!;
      const sheen = cover.querySelector<HTMLElement>('.perspective-book__sheen')!;
      return {
        outlineStyle: coverStyle.outlineStyle,
        outlineWidth: parseFloat(coverStyle.outlineWidth || '0'),
        borderWidth: parseFloat(coverStyle.borderTopWidth || '0'),
        borderColor: coverStyle.borderTopColor,
        perspectiveOutline: getComputedStyle(perspective).outlineStyle,
        perspectiveOutlineWidth: parseFloat(getComputedStyle(perspective).outlineWidth || '0'),
        transform: getComputedStyle(body).transform,
        sheenOpacity: getComputedStyle(sheen).opacity,
      };
    });
    expect(firstBook.outlineStyle).toBe('none');
    expect(firstBook.outlineWidth).toBe(0);
    expect(firstBook.borderWidth === 0 || firstBook.borderColor === 'rgba(0, 0, 0, 0)').toBe(true);
    expect(firstBook.perspectiveOutline).toBe('none');
    expect(firstBook.perspectiveOutlineWidth).toBe(0);
    // Selection is visibly conveyed by the 3D pose + sheen animation.
    expect(firstBook.transform).not.toBe('none');
    expect(firstBook.sheenOpacity).toBe('1');

    // Move selection onto the dashed Add notebook card: still no accent box.
    const rows = await page.locator('.notebook-cover--book').count();
    await track.focus();
    for (let index = 0; index < rows; index += 1) await page.keyboard.press('ArrowRight');
    const addCard = page.locator('.notebook-add-card[data-selected="true"]');
    await expect(addCard).toBeVisible();
    const addStyle = await addCard.evaluate((el) => {
      const style = getComputedStyle(el);
      return { outlineStyle: style.outlineStyle, outlineWidth: parseFloat(style.outlineWidth || '0'), borderColor: style.borderTopColor };
    });
    expect(addStyle.outlineStyle).toBe('none');
    expect(addStyle.outlineWidth).toBe(0);
    expect(addStyle.borderColor).toBe('rgba(0, 0, 0, 0)');
  });

  test('compact notebook chat gives messages >=72% height and moves approval copy to the shield', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(`${STUDY}?longchat`);
    await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
    await page.getByRole('combobox', { name: 'Conversation' }).selectOption('chat-long');
    await expect(page.locator('.message-scroller__item').first()).toBeVisible();

    // Removed redundant copies.
    await expect(page.getByText('This chat keeps its own sources.')).toHaveCount(0);
    await expect(page.getByText('Vault changes wait for your approval.', { exact: true })).toHaveCount(0);
    const shield = page.getByRole('button', { name: 'Approve for me OFF', exact: true });
    await expect(shield).toHaveAttribute('aria-description', 'Vault changes wait for your approval.');
    await expect(shield).toHaveAttribute('title', 'Approve for me OFF');

    // "Use this collection for future messages" is a compact inline chip.
    const chip = page.locator('.study-collection-chip');
    await expect(chip).toBeVisible();
    await expect(chip).toHaveText('Use this collection for future messages');
    const chipBox = await chip.evaluate((el) => {
      const rect = el.getBoundingClientRect();
      const style = getComputedStyle(el);
      const chat = el.closest('.study-chat')!.getBoundingClientRect();
      return { height: rect.height, width: rect.width, chatWidth: chat.width, fontSize: style.fontSize };
    });
    expect(chipBox.height).toBeCloseTo(26, 0);
    expect(chipBox.width).toBeLessThan(chipBox.chatWidth * 0.85);

    // Messages dominate the vertical space; the composer stays compact.
    const layout = await page.evaluate(() => {
      const chat = document.querySelector<HTMLElement>('.study-chat')!;
      const scroller = chat.querySelector<HTMLElement>('.message-scroller')!;
      const prompt = chat.querySelector<HTMLElement>('.prompt-bar')!;
      const textarea = prompt.querySelector<HTMLTextAreaElement>('textarea')!;
      const send = prompt.querySelector<HTMLElement>('.prompt-bar__send')!;
      const scrollerStyle = getComputedStyle(scroller);
      const promptStyle = getComputedStyle(prompt);
      const textareaStyle = getComputedStyle(textarea);
      const chatRect = chat.getBoundingClientRect();
      const scrollerRect = scroller.getBoundingClientRect();
      return {
        chatHeight: chatRect.height,
        scrollerHeight: scrollerRect.height,
        ratio: scrollerRect.height / chatRect.height,
        scrollerFlexGrow: scrollerStyle.flexGrow,
        scrollerFlexBasis: scrollerStyle.flexBasis,
        scrollerMinHeight: scrollerStyle.minHeight,
        promptHeight: prompt.getBoundingClientRect().height,
        promptPaddingTop: promptStyle.paddingTop,
        promptPaddingLeft: promptStyle.paddingLeft,
        promptGap: promptStyle.rowGap,
        textareaMinHeight: textareaStyle.minHeight,
        textareaMaxHeight: textareaStyle.maxHeight,
        textareaLineHeight: textareaStyle.lineHeight,
        sendHeight: send.getBoundingClientRect().height,
      };
    });
    expect(layout.ratio).toBeGreaterThanOrEqual(0.72);
    expect(layout.scrollerFlexGrow).toBe('1');
    expect(['0px', '0%']).toContain(layout.scrollerFlexBasis);
    expect(layout.scrollerMinHeight).toBe('180px');
    expect(layout.promptHeight).toBeLessThan(110);
    expect(layout.promptPaddingTop).toBe('6px');
    expect(layout.promptPaddingLeft).toBe('8px');
    expect(layout.promptGap).toBe('4px');
    expect(layout.textareaMinHeight).toBe('32px');
    expect(layout.textareaMaxHeight).toBe('84px');
    expect(layout.textareaLineHeight).toBe('20px');
    expect(layout.sendHeight).toBeCloseTo(26, 0);

    // The AiStatusLine shares one compact 28px row with the trace action.
    await openConversationMenu(page);
    await page.getByRole('button', { name: 'Agent ON', exact: true }).click();
    await page.keyboard.press('Escape');
    await page.getByLabel('Message', { exact: true }).fill('Compact status check');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    const statusRow = page.locator('.study-chat__status-row');
    await expect(statusRow).toBeVisible();
    await expect(statusRow.locator('.ai-status-line')).toBeVisible();
    const rowStyle = await statusRow.evaluate((el) => {
      const style = getComputedStyle(el);
      return { display: style.display, minHeight: style.minHeight, justify: style.justifyContent };
    });
    expect(rowStyle.display).toBe('flex');
    expect(rowStyle.minHeight).toBe('28px');
    expect(rowStyle.justify).toBe('space-between');
  });

  test('workspace is 2-pane Chat|Tools, sources live in Vault Sidebar, Research opens from the toolbar', async ({ page }) => {
    test.setTimeout(120000);
    await page.addInitScript(() => {
      // Legacy 3-pane layout migrates safely to [52, 48].
      localStorage.setItem('prism_study_layout:/vault', JSON.stringify({ widths: [24, 40, 36], collapsed: ['sources'] }));
    });
    await bootApp(page, '?view=notebook&source-chooser&websource&theme=industrial&mode=dark');
    await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
    await expect(page.locator('.study-panel')).toHaveCount(2);
    await expect(page.locator('[data-panel="sources"]')).toHaveCount(0);
    await expect(page.locator('[data-panel="chat"]')).toBeVisible();
    await expect(page.locator('[data-panel="tools"]')).toBeVisible();
    const migrated = await page.evaluate(() => JSON.parse(localStorage.getItem('prism_study_layout:/vault') || 'null'));
    expect(migrated?.widths).toEqual([52, 48]);
    expect(migrated?.collapsed).toEqual([]);

    // Sidebar notebook sources header + compact drop zone.
    const notebookSources = page.locator('[data-notebook-sources]');
    await expect(notebookSources).toBeVisible();
    await expect(notebookSources).toContainText('Learning across disciplines · 2 sources');
    const zone = notebookSources.locator('[data-source-drop-zone]');
    await expect(zone).toBeVisible();
    await expect(zone).toHaveAttribute('data-compact', 'true');
    await expect(zone).toContainText('Drop notes here to add as sources');
    await expect(page.getByRole('checkbox', { name: 'Include Thiruvalluvar as notebook source' })).toBeVisible();
    await expect(page.getByRole('checkbox', { name: 'Include all notes in Literature as notebook sources' })).toBeVisible();

    // Web Sources section: collapsible, click-to-preview modal, remove action.
    const webToggle = page.getByRole('button', { name: 'Web Sources (1)', exact: true });
    await expect(webToggle).toBeVisible();
    await expect(webToggle).toHaveAttribute('aria-expanded', 'false');
    await webToggle.click();
    await expect(webToggle).toHaveAttribute('aria-expanded', 'true');
    const webRow = page.locator('.sidebar-web-source');
    await expect(webRow).toBeVisible();
    await expect(webRow).toContainText('Saved web page');
    await webRow.locator('.sidebar-web-source__open').click();
    const preview = page.getByRole('dialog', { name: 'Saved web page' });
    await expect(preview).toBeVisible();
    await expect(preview).toContainText('Captured web page text.');
    await preview.getByRole('button', { name: 'Close web source preview' }).click();
    await expect(preview).toHaveCount(0);
    await webRow.getByRole('button', { name: 'Remove Saved web page from notebook' }).click();
    await expect(page.locator('.sidebar-web-sources')).toHaveCount(0);
    await expect(notebookSources).toContainText('Learning across disciplines · 1 source');

    // Research button lives in the top Sidebar toolbar with both modes.
    const researchButton = page.locator('.sidebar').getByRole('button', { name: 'Research', exact: true });
    await expect(researchButton).toBeVisible();
    await expect(researchButton).toHaveAttribute('title', 'Research (Discover & Deep Research)');
    await researchButton.click();
    const menu = page.getByRole('menu', { name: 'Research options' });
    await expect(menu).toBeVisible();
    await expect(menu.getByRole('menuitem', { name: 'Discover Sources', exact: true })).toBeVisible();
    await expect(menu.getByRole('menuitem', { name: 'Deep Research', exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(menu).toHaveCount(0);
  });

  test('Sidebar Research from another view opens the Research panel targeting the notebook', async ({ page }) => {
    test.setTimeout(120000);
    await bootApp(page, '?view=editor&source-chooser&theme=industrial&mode=dark');
    await expect(page.locator('.sidebar')).toBeVisible();
    await page.locator('.sidebar').getByRole('button', { name: 'Research', exact: true }).click();
    await page.getByRole('menu', { name: 'Research options' }).getByRole('menuitem', { name: 'Deep Research', exact: true }).click();
    await expect(page.locator('.study-workspace')).toBeVisible({ timeout: 15000 });
    const panel = page.getByRole('region', { name: 'Research' });
    await expect(panel).toBeVisible();
    await expect(panel.getByRole('heading', { name: /Research · Deep/ })).toBeVisible();
    await expect(page.locator('[data-notebook-sources]')).toContainText('Learning across disciplines');
    await expect(page.locator('[data-panel="chat"]')).toBeVisible();
    await expect(page.locator('[data-panel="tools"]')).toBeVisible();
  });

  test('right-click Add to Notebook submenu lists all notebooks, scrolls inside the viewport and toggles membership', async ({ page }) => {
    test.setTimeout(140000);
    await bootApp(page, '?view=editor&source-chooser&manynotebooks&theme=industrial&mode=dark');
    const noteRow = page.locator('[data-note-path="/vault/Loose.md"]');
    await expect(noteRow).toBeVisible({ timeout: 15000 });
    await noteRow.click({ button: 'right' });
    const menu = page.getByRole('menu', { name: 'Vault actions' });
    await expect(menu).toBeVisible();
    const addItem = menu.getByRole('menuitem', { name: 'Add to Notebook', exact: true });
    await expect(addItem).toBeVisible();
    await expect(addItem).toHaveAttribute('aria-haspopup', 'menu');
    await expect(addItem.locator('.context-menu-chevron')).toBeVisible();
    await addItem.hover();
    const submenu = page.getByRole('menu', { name: 'Vault actions submenu' });
    await expect(submenu).toBeVisible();

    const notebookItems = submenu.locator('button.context-menu-item[role="menuitemcheckbox"]');
    await expect(notebookItems).toHaveCount(13);
    await expect(submenu.getByRole('menuitemcheckbox', { name: 'Learning across disciplines', exact: true })).toHaveAttribute('aria-checked', 'false');
    await expect(submenu.getByRole('menuitemcheckbox', { name: 'Study notebook 14', exact: true })).toBeAttached();
    const newNotebookItem = submenu.getByRole('menuitem', { name: 'New notebook…', exact: true });
    await expect(newNotebookItem).toBeVisible();
    await expect(newNotebookItem.locator('svg[data-icon-name="Plus"]')).toBeVisible();

    const metrics = await submenu.evaluate((el) => {
      const style = getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      return {
        overflowY: style.overflowY,
        overscrollBehavior: style.overscrollBehavior,
        maxHeight: style.maxHeight,
        top: rect.top,
        bottom: rect.bottom,
        left: rect.left,
        right: rect.right,
        viewportHeight: window.innerHeight,
        viewportWidth: window.innerWidth,
        clientHeight: el.clientHeight,
        scrollHeight: el.scrollHeight,
      };
    });
    expect(metrics.overflowY).toBe('auto');
    expect(metrics.overscrollBehavior).toBe('contain');
    expect(metrics.maxHeight).toBe('280px');
    expect(metrics.top).toBeGreaterThanOrEqual(0);
    expect(metrics.bottom).toBeLessThanOrEqual(metrics.viewportHeight + 1);
    expect(metrics.left).toBeGreaterThanOrEqual(0);
    expect(metrics.right).toBeLessThanOrEqual(metrics.viewportWidth + 1);
    expect(metrics.scrollHeight).toBeGreaterThan(metrics.clientHeight);

    // Scroll to the bottom and click the checked-state toggle for Loose -> c1.
    await submenu.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await submenu.getByRole('menuitemcheckbox', { name: 'Learning across disciplines', exact: true }).click();
    await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's4']);
    await expect(page.locator('.toast').filter({ hasText: 'Added to “Learning across disciplines”.' })).toBeVisible();

    // Reopen: the membership checkmark is now set.
    await noteRow.click({ button: 'right' });
    await page.getByRole('menu', { name: 'Vault actions' }).getByRole('menuitem', { name: 'Add to Notebook', exact: true }).hover();
    await expect(page.getByRole('menu', { name: 'Vault actions submenu' }).getByRole('menuitemcheckbox', { name: 'Learning across disciplines', exact: true })).toHaveAttribute('aria-checked', 'true');

    // Keyboard: ArrowLeft closes the submenu and returns focus to its parent.
    await page.keyboard.press('ArrowLeft');
    await expect(page.getByRole('menu', { name: 'Vault actions submenu' })).toHaveCount(0);
    await expect(page.getByRole('menuitem', { name: 'Add to Notebook', exact: true })).toBeFocused();
    await page.keyboard.press('ArrowRight');
    await expect(page.getByRole('menu', { name: 'Vault actions submenu' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('menu', { name: 'Vault actions submenu' })).toHaveCount(0);
    await expect(page.getByRole('menuitem', { name: 'Add to Notebook', exact: true })).toBeFocused();

    // New notebook… creates a notebook seeded with the note.
    await page.keyboard.press('ArrowRight');
    const submenuAgain = page.getByRole('menu', { name: 'Vault actions submenu' });
    await submenuAgain.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await submenuAgain.getByRole('menuitem', { name: 'New notebook…', exact: true }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog).toBeVisible();
    await dialog.getByRole('textbox').fill('Fresh notebook');
    await dialog.getByRole('button', { name: 'Create', exact: true }).click();
    await expect.poll(() => page.evaluate(() => {
      const call = (window as any).fixtureCalls.filter((entry: any) => entry.command === 'study_request' && entry.args.action === 'saveCollection').at(-1);
      return call?.args?.payload ? { title: call.args.payload.title, sourceIds: call.args.payload.sourceIds } : null;
    })).toEqual({ title: 'Fresh notebook', sourceIds: ['s4'] });
    await expect(page.locator('.toast').filter({ hasText: 'Created “Fresh notebook”.' })).toBeVisible();
  });

  test('graph note context menu offers the same scrollable Add to Notebook submenu', async ({ page }) => {
    test.setTimeout(160000);
    await bootApp(page, '?view=graph&source-chooser&theme=industrial&mode=dark');
    const graph = page.locator('[data-region="graph"]');
    await expect(graph).toBeVisible({ timeout: 45000 });
    const node = graph.locator('g[data-node-id="Loose.md"]');
    await expect(node).toBeVisible({ timeout: 20000 });
    await node.locator('circle.node-circle').click({ button: 'right', force: true });
    const menu = page.getByRole('menu', { name: 'Graph actions' });
    await expect(menu).toBeVisible();
    const addItem = menu.getByRole('menuitem', { name: 'Add to Notebook', exact: true });
    await expect(addItem).toBeVisible();
    await addItem.click();
    const submenu = page.getByRole('menu', { name: 'Graph actions submenu' });
    await expect(submenu).toBeVisible();
    await expect(submenu.getByRole('menuitemcheckbox', { name: 'Learning across disciplines', exact: true })).toHaveAttribute('aria-checked', 'false');
    await expect(submenu.getByRole('menuitem', { name: 'New notebook…', exact: true })).toBeVisible();
    const box = await submenu.evaluate((el) => {
      const style = getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      return { overflowY: style.overflowY, bottom: rect.bottom, viewportHeight: window.innerHeight, right: rect.right, viewportWidth: window.innerWidth };
    });
    expect(box.overflowY).toBe('auto');
    expect(box.bottom).toBeLessThanOrEqual(box.viewportHeight + 1);
    expect(box.right).toBeLessThanOrEqual(box.viewportWidth + 1);
    await submenu.getByRole('menuitemcheckbox', { name: 'Learning across disciplines', exact: true }).click();
    await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's4']);
  });

  test('multiple study tools generate concurrently inside Saved materials with shimmer rows, tier/worker badges and generous error spacing', async ({ page }) => {
    test.setTimeout(120000);
    await openNotebook(page, '?slowTools');
    // No standalone Background tasks card above the Tools pane.
    await expect(page.locator('.study-task-status')).toHaveCount(0);
    await expect(page.getByText('Background tasks', { exact: true })).toHaveCount(0);
    const materialList = page.locator('.study-material-list');
    const taskRows = materialList.locator('.study-task-item');

    await page.getByRole('button', { name: 'Flashcards', exact: true }).click();
    await page.getByRole('button', { name: 'Generate', exact: true }).click();
    await expect(taskRows).toHaveCount(1);
    await expect(taskRows.first()).toHaveAttribute('data-shimmer', 'true');
    await expect(taskRows.first()).toContainText('Generating Flashcards');
    // Generation lock removed: another tool stays clickable while one runs.
    const quizTool = page.getByRole('button', { name: 'Quiz', exact: true });
    await expect(quizTool).toBeEnabled();
    await quizTool.click();
    await page.getByRole('button', { name: 'Generate', exact: true }).click();
    await expect(taskRows).toHaveCount(2);
    expect(await page.evaluate(() => (window as any).fixtureCalls.filter((call: any) => call.command === 'study_generate').length)).toBe(2);

    const heading = page.locator('.study-list-heading');
    await expect(heading).toContainText('Saved materials');
    await expect(heading.locator('.study-task-workers')).toHaveCount(1);

    const ids = await page.evaluate(() =>
      (window as any).fixtureCalls
        .filter((call: any) => call.command === 'study_generate')
        .map((call: any) => call.args.requestId as string),
    );
    await page.evaluate(([first, second]) => {
      const emit = (window as any).fixtureEmit;
      emit('study-task-progress', {
        vaultPath: '/vault', requestId: first, collectionId: 'c1', jobId: 'job-a', progress: 0.35,
        stage: 'Preparing flashcards', state: 'running', tier: 'quick', activeWorkers: 2, maxWorkers: 4,
      });
      emit('study-task-progress', {
        vaultPath: '/vault', requestId: second, collectionId: 'c1', jobId: 'job-b', progress: 0.1,
        state: 'queued', tier: 'heavy', activeWorkers: 2, maxWorkers: 4,
      });
    }, ids);
    await expect(heading.locator('.study-task-workers')).toHaveText('2 / 4 workers');
    await expect(taskRows.first()).toContainText('Generating · Quick');
    await expect(taskRows.nth(1)).toContainText('Queued · Heavy');
    await expect(taskRows.first()).toHaveAttribute('data-shimmer', 'true');
    await page.evaluate((second) => {
      (window as any).fixtureEmit('study-task-progress', {
        vaultPath: '/vault', requestId: second, collectionId: 'c1', jobId: 'job-b', progress: 0.4,
        state: 'running', tier: 'heavy', activeWorkers: 2, maxWorkers: 4,
      });
    }, ids[1]);
    await expect(taskRows.nth(1)).toContainText('Generating · Heavy');

    // Completion swaps the shimmer rows for real saved materials with zero
    // duplicate rows (no lingering done task row beside the saved artifact).
    await expect(taskRows).toHaveCount(0, { timeout: 10000 });
    await expect(page.locator('.study-task-item[data-status="done"]')).toHaveCount(0);
    const savedRows = materialList.locator('.study-material-row:not(.study-task-item)');
    await expect(savedRows).toHaveCount(8);
    await expect(page.locator('.study-material-row[data-just-created="true"]')).toHaveCount(2);

    // Failed task inline error and ToastCenter error notice spacing.
    await page.goto(`${STUDY}?failure`);
    await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
    await page.getByRole('button', { name: 'Quiz', exact: true }).click();
    await page.getByRole('button', { name: 'Generate', exact: true }).click();
    const failedRow = page.locator('.study-material-list .study-task-item[data-status="failed"]');
    await expect(failedRow).toBeVisible({ timeout: 5000 });
    await expect(failedRow.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    await expect(failedRow.getByRole('button', { name: 'Dismiss Quiz status', exact: true })).toBeVisible();
    const taskError = failedRow.locator('.study-task-error');
    await expect(taskError).toBeVisible({ timeout: 5000 });
    await expect(taskError).toHaveAttribute('role', 'alert');
    await expect(taskError).toContainText('Generation failed');
    const errorSpacing = await taskError.evaluate((el) => {
      const style = getComputedStyle(el);
      const parent = getComputedStyle(el.parentElement!);
      return { paddingTop: style.paddingTop, paddingBottom: style.paddingBottom, paddingLeft: style.paddingLeft, paddingRight: style.paddingRight, rowGap: parent.rowGap };
    });
    expect(errorSpacing).toEqual({ paddingTop: '12px', paddingBottom: '12px', paddingLeft: '14px', paddingRight: '14px', rowGap: '6px' });

    const toast = page.locator('.toast').filter({ hasText: 'Notebook error' });
    await expect(toast).toBeVisible({ timeout: 5000 });
    const toastSpacing = await toast.evaluate((el) => {
      const style = getComputedStyle(el);
      const title = el.querySelector<HTMLElement>('.toast__title')!;
      const message = el.querySelector<HTMLElement>('.toast__message')!;
      const center = document.querySelector<HTMLElement>('.toast-center')!;
      return {
        padding: style.padding,
        gap: style.columnGap,
        titleMarginBottom: getComputedStyle(title).marginBottom,
        titleLineHeight: getComputedStyle(title).lineHeight,
        messageLineHeight: getComputedStyle(message).lineHeight,
        messageColor: getComputedStyle(message).color,
        centerGap: getComputedStyle(center).rowGap,
      };
    });
    expect(toastSpacing.padding).toBe('14px 14px 14px 18px');
    expect(toastSpacing.gap).toBe('12px');
    expect(toastSpacing.titleMarginBottom).toBe('5px');
    expect(toastSpacing.titleLineHeight).toBe('15.6px');
    expect(toastSpacing.messageLineHeight).toBe('18px');
    expect(toastSpacing.centerGap).toBe('10px');
  });

  test('Settings -> System exposes Min/Max workers 1 and 4, keeps min<=max and persists through Save', async ({ page }) => {
    test.setTimeout(120000);
    await bootApp(page, '?view=editor&theme=industrial&mode=dark');
    await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
    const overlay = page.locator('.settings-page-overlay');
    await expect(overlay).toBeVisible();
    await overlay.locator('.settings-page-nav').getByRole('button', { name: 'System', exact: true }).click();
    const minInput = overlay.getByLabel('Min workers', { exact: true });
    const maxInput = overlay.getByLabel('Max workers', { exact: true });
    await expect(minInput).toHaveValue('1');
    await expect(maxInput).toHaveValue('4');
    await expect(minInput).toHaveAttribute('min', '1');
    await expect(minInput).toHaveAttribute('max', '8');
    await expect(maxInput).toHaveAttribute('min', '1');
    await expect(maxInput).toHaveAttribute('max', '8');
    await expect(overlay.getByText('Background Task Workers', { exact: true })).toBeVisible();
    await expect(overlay.getByText('Quick materials run alongside slow tasks like Podcasts.', { exact: true })).toBeVisible();

    // Raising min above max lifts max; lowering max below min clamps to min.
    await minInput.fill('5');
    await expect(maxInput).toHaveValue('5');
    await maxInput.fill('3');
    await expect(maxInput).toHaveValue('5');
    await maxInput.fill('6');
    await minInput.fill('2');
    await expect(maxInput).toHaveValue('6');

    await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
    await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible({ timeout: 10000 });
    const saved = await page.evaluate(() => {
      const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'save_runtime_config');
      return calls.at(-1)?.args?.config?.study ?? null;
    });
    expect(saved).toEqual({ minWorkers: 2, maxWorkers: 6 });

    await page.keyboard.press('Escape');
    await expect(overlay).toHaveCount(0);
    await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
    const reopened = page.locator('.settings-page-overlay');
    await expect(reopened).toBeVisible();
    await reopened.locator('.settings-page-nav').getByRole('button', { name: 'System', exact: true }).click();
    await expect(reopened.getByLabel('Min workers', { exact: true })).toHaveValue('2');
    await expect(reopened.getByLabel('Max workers', { exact: true })).toHaveValue('6');
  });

  test('study-missing-sources highlights the cited outside note, auto-expands and clears when checked or switched', async ({ page }) => {
    test.setTimeout(120000);
    await bootApp(page, '?view=notebook&source-chooser&manynotebooks&theme=industrial&mode=dark');
    await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
    const targetRow = page.locator('[data-note-path="/vault/Literature/Thiruvalluvar.md"]');
    await expect(targetRow).toBeVisible({ timeout: 15000 });
    const folderRow = page.locator('[data-folder-path="Literature"]');
    await folderRow.getByText('Literature', { exact: true }).click();
    await expect(folderRow).toHaveAttribute('aria-expanded', 'false');
    await expect(targetRow).toHaveCount(0);

    await page.evaluate(() => {
      window.dispatchEvent(new CustomEvent('study-missing-sources', {
        detail: {
          vaultPath: '/vault',
          collectionId: 'c1',
          requestId: null,
          kind: 'quiz',
          notes: [{ id: 's3', title: 'Thiruvalluvar', path: 'Literature/Thiruvalluvar.md' }],
        },
      }));
    });
    await expect(folderRow).toHaveAttribute('aria-expanded', 'true');
    await expect(targetRow).toBeVisible();
    await expect(targetRow).toHaveAttribute('data-source-needed', 'true');
    await expect(targetRow.locator('.sidebar-needed-pill')).toHaveText('Needed');
    const neededStyle = await targetRow.evaluate((el) => {
      const style = getComputedStyle(el);
      return { boxShadow: style.boxShadow, animationName: style.animationName, background: style.backgroundColor };
    });
    expect(neededStyle.boxShadow).not.toBe('none');
    expect(neededStyle.animationName).toContain('sidebar-source-needed');
    expect(neededStyle.background).not.toBe('rgba(0, 0, 0, 0)');

    // Checking the highlighted note adds it and clears the highlight immediately.
    await page.getByRole('checkbox', { name: 'Include Thiruvalluvar as notebook source' }).check();
    await expect.poll(() => savedSourceIds(page)).toEqual(['s1', 's3']);
    await expect(targetRow).not.toHaveAttribute('data-source-needed', 'true');
    await expect(targetRow.locator('.sidebar-needed-pill')).toHaveCount(0);
    await expect(page.locator('[data-notebook-sources]')).toContainText('Learning across disciplines · 2 sources');

    // A fresh event highlights again; switching notebooks clears it.
    await page.evaluate(() => {
      window.dispatchEvent(new CustomEvent('study-missing-sources', {
        detail: {
          vaultPath: '/vault', collectionId: 'c1', requestId: null, kind: 'quiz',
          notes: [{ id: 's4', title: 'Loose', path: 'Loose.md' }],
        },
      }));
    });
    const looseRow = page.locator('[data-note-path="/vault/Loose.md"]');
    await expect(looseRow).toHaveAttribute('data-source-needed', 'true');
    await page.getByLabel('Collection', { exact: true }).selectOption('nb3');
    await expect(page.locator('[data-notebook-sources]')).toContainText('Study notebook 03 · 0 sources');
    await expect(page.locator('[data-source-needed]')).toHaveCount(0);
  });

  test('icons accompany Notebook & Ingestion titles and YouTube video analysis is explicit', async ({ page }) => {
    test.setTimeout(120000);
    // Notebook library heading + panel/tab titles.
    await page.setViewportSize({ width: 700, height: 850 });
    await page.goto(`${STUDY}?theme=industrial&mode=dark&library`);
    await expect(page.getByRole('heading', { name: 'Notebooks', exact: true }).locator('svg[data-icon-name="BookOpen"]')).toBeVisible();
    await page.getByRole('button', { name: 'Open notebook', exact: true }).first().click();
    await expect(page.locator('[data-panel="chat"] .study-panel-header h2 svg[data-icon-name="MessageSquare"]')).toBeAttached();
    await expect(page.locator('[data-panel="tools"] .study-panel-header h2 svg[data-icon-name="Layers"]')).toBeAttached();
    const areas = page.getByRole('navigation', { name: 'Notebook areas' });
    await expect(areas).toBeVisible();
    await expect(areas.getByRole('button', { name: 'Chat', exact: true }).locator('svg[data-icon-name="MessageSquare"]')).toBeVisible();
    await expect(areas.getByRole('button', { name: 'Tools', exact: true }).locator('svg[data-icon-name="Layers"]')).toBeVisible();

    // Ingestion modal title and tabs carry icons; YouTube video & audio controls are clear.
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto('/tests/ingest/harness.html');
    const dialog = page.getByRole('dialog', { name: 'Import content' });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole('heading', { name: 'Import content' }).locator('svg[data-icon-name="Upload"]')).toBeVisible();
    await expect(dialog.getByRole('tab', { name: 'Web', exact: true }).locator('svg[data-icon-name="Globe"]')).toBeVisible();
    await expect(dialog.getByRole('tab', { name: 'Files', exact: true }).locator('svg[data-icon-name="FolderOpen"]')).toBeVisible();
    const urlInput = dialog.getByPlaceholder('https://www.youtube.com/watch?v=...');
    await urlInput.fill('https://www.youtube.com/watch?v=abc123');
    const video = dialog.getByRole('group', { name: 'Video analysis' });
    await expect(video).toBeVisible();
    await expect(video.getByRole('button')).toHaveText(['Video & audio', 'Audio only']);
    await expect(dialog.getByText(/YouTube videos extract captions, audio and on-screen visuals\./)).toBeVisible();
    await expect(dialog.getByText(/YouTube videos are analysed visually: Video & audio extracts frames plus audio, Audio only keeps speech\/transcript\./)).toBeVisible();
    // Multiple URL mode keeps the same YouTube video/audio controls.
    await dialog.getByRole('group', { name: 'Web input mode' }).getByRole('button', { name: 'Multiple', exact: true }).click();
    await dialog.getByLabel('URLs', { exact: true }).fill('https://www.youtube.com/watch?v=abc123\nhttps://www.youtube.com/watch?v=def456');
    await expect(dialog.getByRole('group', { name: 'Video analysis' })).toBeVisible();
    await expect(dialog.getByRole('group', { name: 'Video analysis' }).getByRole('button')).toHaveText(['Video & audio', 'Audio only']);

    // Document + batch import review titles carry icons.
    await page.goto('/tests/notebook/runtime-harness.html?noapproval&documents&theme=industrial&mode=dark');
    await page.getByRole('button', { name: 'Jobs (1)', exact: true }).click();
    await page.getByRole('button', { name: 'Review import', exact: true }).click();
    const review = page.getByRole('dialog', { name: 'Review document import' });
    await expect(review).toBeVisible({ timeout: 15000 });
    await expect(review.locator('h2 svg[data-icon-name="FileText"]')).toBeVisible();
    await page.goto('/tests/notebook/runtime-harness.html?batch&noapproval&theme=industrial&mode=dark');
    const batch = page.getByRole('dialog', { name: 'Review batch import' });
    await expect(batch).toBeVisible({ timeout: 15000 });
    await expect(batch.locator('h2 svg[data-icon-name="Layers"]')).toBeVisible();
  });

  test('detached ?window=ingestion-log route renders live logs and the native sidebar button opens the OS window', async ({ page, context }) => {
    test.setTimeout(120000);
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    const seeded = {
      logs: [
        { id: 'seed-1', timestamp: '10:00:00.000', level: 'success', message: 'Seeded ingestion line' },
        { id: 'seed-2', timestamp: '10:00:01.000', level: 'warn', message: 'Seeded warning line' },
      ],
      progress: { current: 1, total: 2, currentFileName: 'seeded.pdf', status: 'ingesting' },
      updatedAt: Date.now(),
    };
    await page.addInitScript((snapshot) => {
      localStorage.setItem('prism_ingestion_log_snapshot_v1', JSON.stringify(snapshot));
      localStorage.setItem('prism_appearance_cache', JSON.stringify({
        themeStyle: 'gloss', themeMode: 'light', darkVariant: 'default', accentColor: '#1D4ED8', hoverGlowColor: '#1D4ED8',
      }));
    }, seeded);
    await page.goto('/?window=ingestion-log');
    const heading = page.getByRole('heading', { name: 'Ingestion log', exact: true });
    await expect(heading).toBeVisible();
    await expect(heading.locator('svg[data-icon-name="TerminalSquare"]')).toBeVisible();
    await expect(page.locator('.sidebar')).toHaveCount(0);
    await expect(page.locator('html')).toHaveClass(/theme-gloss/);
    await expect(page.locator('html')).toHaveClass(/mode-light/);
    await expect(page.getByText('Seeded ingestion line')).toBeVisible();
    await expect(page.getByRole('progressbar', { name: 'Ingestion progress' })).toHaveAttribute('aria-valuenow', '50');

    // Live BroadcastChannel mirroring from the main window into this OS window.
    await page.evaluate(() => {
      const channel = new BroadcastChannel('prism-ingestion-logs');
      channel.postMessage({
        type: 'log', source: 'main-window-test',
        entry: { id: 'live-1', timestamp: '10:00:02.000', level: 'error', message: 'Live mirrored line' },
      });
      channel.postMessage({
        type: 'progress', source: 'main-window-test',
        progress: { current: 3, total: 4, currentFileName: 'live.pdf', status: 'ingesting' },
      });
      window.setTimeout(() => channel.close(), 80);
    });
    await expect(page.getByText('Live mirrored line')).toBeVisible();
    await expect(page.getByRole('progressbar', { name: 'Ingestion progress' })).toHaveAttribute('aria-valuenow', '75');

    // Level filter + copy/clear controls.
    await page.getByRole('button', { name: 'Warn', exact: true }).click();
    await expect(page.getByText('Seeded warning line')).toBeVisible();
    await expect(page.getByText('Seeded ingestion line')).toHaveCount(0);
    await page.getByRole('button', { name: 'All', exact: true }).click();
    await expect(page.getByText('Seeded ingestion line')).toBeVisible();
    await expect(page.getByRole('button', { name: /Copy/ })).toBeVisible();
    await page.getByRole('button', { name: /Clear/ }).click();
    await expect(page.getByText('Live mirrored line')).toHaveCount(0);
    await expect(page.getByText('No matching log entries.')).toBeVisible();
    expect(errors).toEqual([]);

    // Real Tauri runtime: the Sidebar Ingestion Logs button opens the native OS window.
    const nativePage = await context.newPage();
    await nativePage.goto(`${APP}?view=editor&native&theme=industrial&mode=dark`);
    await expect(nativePage.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
    await nativePage.locator('.sidebar').getByRole('button', { name: /Open \/ close ingestion logs/ }).click();
    await expect.poll(() => nativePage.evaluate(() =>
      (window as any).fixtureCalls.filter((call: any) => call.command === 'open_ingestion_log_window').length,
    )).toBe(1);
    await expect(nativePage.locator('.ingestion-log-panel')).toHaveCount(0);
    await expect(nativePage.locator('button[title="Open ingestion log (drag to move)"]')).toHaveCount(0);
    await nativePage.close();

    // Browser/Playwright harness: the in-app log drawer fallback still opens.
    const webPage = await context.newPage();
    await webPage.goto(`${APP}?view=editor&theme=industrial&mode=dark`);
    await expect(webPage.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
    await webPage.locator('.sidebar').getByRole('button', { name: /Open \/ close ingestion logs/ }).click();
    await expect(webPage.locator('.ingestion-log-panel')).toBeVisible();
    expect(await webPage.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'open_ingestion_log_window'))).toBe(false);
    await webPage.close();
  });
});
