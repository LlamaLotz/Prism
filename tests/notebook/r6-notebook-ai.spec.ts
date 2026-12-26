import { test, expect, type Page } from '@playwright/test';

const STUDY = '/tests/notebook/study-harness.html';
const APP = '/tests/notebook/app-harness.html';

const openNotebook = async (page: Page, suffix = '') => {
  await page.goto(`${STUDY}${suffix}`);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
};

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
};

test.describe('Round 6 notebook, AI agent & research UI', () => {
  test('material generation renders shimmer rows inside Saved materials and swaps cleanly to one saved row', async ({ page }) => {
    test.setTimeout(90000);
    await page.setViewportSize({ width: 1440, height: 960 });
    await openNotebook(page, '?slowTools');

    // The standalone Background tasks card above the Tools pane is gone.
    await expect(page.locator('.study-task-status')).toHaveCount(0);
    await expect(page.getByText('Background tasks', { exact: true })).toHaveCount(0);

    const heading = page.locator('.study-list-heading');
    const list = page.locator('.study-material-list');
    const savedRows = list.locator('.study-material-row:not(.study-task-item)');
    await expect(heading).toContainText('Saved materials');
    await expect(savedRows).toHaveCount(6);

    await page.getByRole('button', { name: 'Flashcards', exact: true }).click();
    await page.getByRole('button', { name: 'Generate', exact: true }).click();

    const taskRows = list.locator('.study-task-item');
    await expect(taskRows).toHaveCount(1);
    await expect(taskRows.first()).toHaveAttribute('data-shimmer', 'true');
    await expect(taskRows.first()).toContainText('Generating Flashcards…');
    await expect(taskRows.first().locator('.study-task-state')).toContainText('Generating · Quick');
    await expect(taskRows.first().getByRole('button', { name: 'Cancel', exact: true })).toBeVisible();
    const workers = heading.locator('.study-task-workers');
    await expect(workers).toBeVisible();
    await expect(workers).toHaveAttribute('data-max-workers', '4');
    await expect(workers).toContainText('/ 4 workers');

    // Background runs stay visible next to the Tools back button while a
    // material viewer is open.
    await savedRows.filter({ hasText: 'Learning comparison' }).click();
    const runningPill = page.locator('.study-viewer-back .study-viewer-running');
    await expect(runningPill).toBeVisible();
    await expect(runningPill).toHaveText('1 generating');
    await expect(runningPill).toHaveAttribute('data-shimmer', 'true');
    await page.locator('.study-viewer-back').getByRole('button', { name: 'Tools', exact: true }).click();

    // Completion replaces the shimmer row with the saved artifact — never both.
    await expect(list.locator('.study-task-item')).toHaveCount(0, { timeout: 10000 });
    await expect(list.locator('.study-task-item[data-status="done"]')).toHaveCount(0);
    await expect(list.locator('.study-material-row:not(.study-task-item)')).toHaveCount(7);
    await expect(list.locator('.study-material-row[data-just-created="true"]')).toHaveCount(1);
    await expect(list.locator('.study-material-row:not(.study-task-item)').filter({ hasText: 'New learning material' })).toHaveCount(1);
  });

  test('mind map renders curved connectors, wraps long labels without overlap, collapses and cites discretely', async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width: 1440, height: 960 });
    await openNotebook(page);
    await page.getByRole('button', { name: 'Connected ideas', exact: false }).click();

    const canvas = page.locator('.study-artifact .mindmap-canvas');
    await expect(canvas).toBeVisible();
    await expect(page.locator('.study-artifact svg.mindmap-connectors')).toBeVisible();
    const connector = canvas.locator('path.mindmap-connector');
    await expect(connector).toHaveCount(1);
    const pathData = await connector.first().getAttribute('d');
    expect(pathData).toMatch(/^M\s+[-\d.]+\s+[-\d.]+\s+C\s+/);

    const root = canvas.locator('.mindmap-node[data-node-id="n1"]');
    const child = canvas.locator('.mindmap-node[data-node-id="n2"]');
    await expect(root).toHaveAttribute('data-root', 'true');
    await expect(root.getByText('Learning', { exact: true })).toBeVisible();
    await expect(child.getByText('Testing', { exact: true })).toBeVisible();

    // Discrete numbered citation pills, no raw internal ids/UUIDs.
    await expect(root.locator('.study-citation-chip')).toHaveText(['1']);
    await expect(child.locator('.study-citation-chip')).toHaveText(['2']);
    await expect(root.locator('.study-citation-chip')).toHaveAttribute('aria-label', /^Source 1: /);
    const visibleText = await canvas.innerText();
    expect(visibleText).not.toMatch(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i);
    expect(visibleText).not.toMatch(/\b[0-9a-f]{24,}\b/i);

    // Collapse/expand hides the subtree and its connector, then restores both.
    const toggle = root.locator('.mindmap-node__toggle');
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
    await expect(toggle).toHaveText('−');
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-expanded', 'false');
    await expect(toggle).toHaveText('+1');
    await expect(child).toHaveCount(0);
    await expect(connector).toHaveCount(0);
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
    await expect(child).toBeVisible();
    await expect(connector).toHaveCount(1);

    // Zoom controls, pointer-drag panning, ctrl+wheel zoom and reset.
    const initialZoom = Number(await canvas.getAttribute('data-zoom'));
    expect(initialZoom).toBe(1);
    await page.getByRole('button', { name: 'Zoom in' }).click();
    await expect.poll(async () => Number(await canvas.getAttribute('data-zoom'))).toBeGreaterThan(initialZoom);
    await page.getByRole('button', { name: 'Zoom out' }).click();
    await expect.poll(async () => Number(await canvas.getAttribute('data-zoom'))).toBe(initialZoom);
    for (let index = 0; index < 5; index += 1) await page.getByRole('button', { name: 'Zoom in' }).click();
    await expect.poll(async () => Number(await canvas.getAttribute('data-zoom'))).toBeGreaterThanOrEqual(1.5);

    const box = await canvas.boundingBox();
    expect(box).not.toBeNull();
    await page.mouse.move(box!.x + box!.width - 20, box!.y + box!.height - 20);
    await page.mouse.down();
    await page.mouse.move(box!.x + box!.width - 140, box!.y + box!.height - 20, { steps: 5 });
    await page.mouse.up();
    await expect.poll(() => canvas.evaluate((element) => element.scrollLeft)).toBeGreaterThan(0);

    const zoomBeforeWheel = Number(await canvas.getAttribute('data-zoom'));
    await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
    await page.keyboard.down('Control');
    await page.mouse.wheel(0, -120);
    await page.keyboard.up('Control');
    await expect.poll(async () => Number(await canvas.getAttribute('data-zoom'))).toBeGreaterThan(zoomBeforeWheel);

    // Reset restores zoom, pan and expands collapsed branches.
    await toggle.click();
    await expect(child).toHaveCount(0);
    await page.getByRole('button', { name: 'Reset map' }).click();
    await expect(canvas).toHaveAttribute('data-zoom', '1');
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
    await expect(child).toBeVisible();
    expect(await canvas.evaluate((element) => element.scrollLeft)).toBe(0);

    // Edit both labels to long 18+ word titles; measured cards must wrap cleanly
    // and never overlap their sibling branch.
    const longRoot =
      'Learning across disciplines requires consistent practice, careful reflection, varied sources, spaced review and patient curiosity every single week';
    const longChild =
      'Testing fundamentals verify behavior through focused experiments, reliable observations, clear comparisons, honest measurements and thoughtful interpretation of results every time';
    await page.getByLabel('Material actions').filter({ visible: true }).click();
    await page.getByRole('button', { name: 'Edit', exact: true }).click();
    await page.getByLabel('Node n1', { exact: true }).fill(longRoot);
    await page.getByLabel('Node n2', { exact: true }).fill(longChild);
    await page.getByRole('button', { name: 'Save changes' }).click();
    await expect(page.locator('.mindmap-node__label').filter({ hasText: longRoot })).toBeVisible();

    const geometry = await page.evaluate(() => {
      return Array.from(document.querySelectorAll<HTMLElement>('.mindmap-node')).map((node) => {
        const rect = node.getBoundingClientRect();
        const card = node.querySelector<HTMLElement>('.mindmap-node__card')!;
        return {
          id: node.dataset.nodeId ?? '',
          left: rect.left,
          right: rect.right,
          top: rect.top,
          bottom: rect.bottom,
          height: rect.height,
          scrollWidth: card.scrollWidth,
          clientWidth: card.clientWidth,
        };
      });
    });
    expect(geometry).toHaveLength(2);
    const a = geometry.find((entry) => entry.id === 'n1')!;
    const b = geometry.find((entry) => entry.id === 'n2')!;
    expect(a.height).toBeGreaterThan(70);
    expect(b.height).toBeGreaterThan(70);
    expect(a.scrollWidth).toBeLessThanOrEqual(a.clientWidth + 1);
    expect(b.scrollWidth).toBeLessThanOrEqual(b.clientWidth + 1);
    const overlaps = !(a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top);
    expect(overlaps).toBe(false);
  });

  test('ArtifactView Material actions menu portals to document.body and stays inside a narrow viewport', async ({ page }) => {
    test.setTimeout(90000);
    await page.setViewportSize({ width: 360, height: 720 });
    await openNotebook(page);
    await page.getByRole('button', { name: 'Tools', exact: true }).click();
    await page.getByRole('button', { name: 'Connected ideas', exact: false }).click();

    await page.getByLabel('Material actions').filter({ visible: true }).click();
    const menu = page.getByRole('menu', { name: 'Material actions' });
    await expect(menu).toBeVisible();
    await expect(menu.getByRole('button', { name: 'Edit', exact: true })).toBeVisible();
    await expect(menu.getByRole('button', { name: 'Regenerate as new version', exact: true })).toBeVisible();

    const placement = await menu.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return {
        parentIsBody: element.parentElement === document.body,
        left: rect.left,
        right: rect.right,
        top: rect.top,
        bottom: rect.bottom,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      };
    });
    expect(placement.parentIsBody).toBe(true);
    expect(placement.left).toBeGreaterThanOrEqual(0);
    expect(placement.right).toBeLessThanOrEqual(placement.viewportWidth);
    expect(placement.top).toBeGreaterThanOrEqual(0);
    expect(placement.bottom).toBeLessThanOrEqual(placement.viewportHeight);
  });

  for (const theme of ['industrial', 'gloss']) {
    test(`ResearchPanel keeps Close unclipped and switch spacing >= 8px in a 320px AI sidebar (${theme})`, async ({ page }) => {
      test.setTimeout(90000);
      await page.setViewportSize({ width: 320, height: 720 });
      await page.goto(`${STUDY}?theme=${theme}&mode=dark`);
      await page.getByRole('button', { name: 'Switch to assistant view' }).click();
      const assistant = page.locator('.study-assistant');
      await expect(assistant).toBeVisible();

      await assistant.getByRole('button', { name: 'Search options' }).click();
      await assistant
        .getByRole('menu', { name: 'Search options' })
        .getByRole('menuitemcheckbox', { name: 'Discover sources' })
        .click();
      await assistant.getByLabel('Message', { exact: true }).fill('Research learning');
      await assistant.getByRole('button', { name: 'Send', exact: true }).click();

      const panel = assistant.locator('.research-panel');
      await expect(panel).toBeVisible();

      const close = panel.getByRole('button', { name: 'Close research' });
      await expect(close).toBeVisible();
      await expect(close).toHaveText('Close');
      const closeMetrics = await close.evaluate((element) => {
        const rect = element.getBoundingClientRect();
        const panelRect = element.closest('.research-panel')!.getBoundingClientRect();
        const style = getComputedStyle(element);
        return {
          scrollWidth: element.scrollWidth,
          clientWidth: element.clientWidth,
          left: rect.left,
          right: rect.right,
          panelLeft: panelRect.left,
          panelRight: panelRect.right,
          whiteSpace: style.whiteSpace,
        };
      });
      expect(closeMetrics.scrollWidth).toBeLessThanOrEqual(closeMetrics.clientWidth + 1);
      expect(closeMetrics.left).toBeGreaterThanOrEqual(closeMetrics.panelLeft - 1);
      expect(closeMetrics.right).toBeLessThanOrEqual(closeMetrics.panelRight + 1);
      expect(closeMetrics.whiteSpace).toBe('nowrap');

      const gaps = await panel.evaluate((element) => {
        return Array.from(element.querySelectorAll<HTMLElement>('.research-panel__options label')).map((label) => {
          const control = label.querySelector<HTMLElement>('.prism-switch, .lg-switch')!;
          const textNode = Array.from(label.childNodes).find(
            (node): node is Text => node.nodeType === Node.TEXT_NODE && !!node.textContent?.trim(),
          )!;
          const text = textNode.textContent ?? '';
          const start = text.search(/\S/);
          const range = document.createRange();
          range.setStart(textNode, start);
          range.setEnd(textNode, text.length);
          const textRect = range.getBoundingClientRect();
          const controlRect = control.getBoundingClientRect();
          return {
            label: text.trim(),
            gap: textRect.left - controlRect.right,
            controlRight: controlRect.right,
            controlWidth: controlRect.width,
            textWidth: textRect.width,
          };
        });
      });
      expect(gaps.map((entry) => entry.label)).toEqual(['Include web', 'Use my sources']);
      for (const entry of gaps) {
        expect(entry.controlWidth, JSON.stringify(entry)).toBeGreaterThan(20);
        expect(entry.textWidth, JSON.stringify(entry)).toBeGreaterThan(20);
        expect(entry.gap, JSON.stringify(entry)).toBeGreaterThanOrEqual(8);
      }
    });
  }

  test('AssistantWorkspace shows Not configured and existing conversations avoid a clipped docked onboarding box', async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width: 390, height: 720 });
    await page.goto(`${APP}?view=editor&unconfigured&chats`);
    await waitSettled(page);
    const assistant = page.locator('.study-assistant');
    await expect(assistant).toBeVisible();

    const subtitle = assistant.locator('.study-assistant__subtitle');
    await expect(subtitle).toContainText('Not configured');
    await expect(subtitle).not.toContainText('Connected');
    const dot = assistant.locator('.study-assistant__status-dot');
    await expect(dot).toHaveAttribute('data-status', 'unconfigured');

    await assistant.getByRole('combobox', { name: 'Conversation' }).selectOption('chat-fixture');
    await expect(assistant.locator('[data-chat-message-id="msg-user"]')).toBeVisible();
    await expect(assistant.locator('[data-chat-message-id="msg-assistant"]')).toBeVisible();
    await expect(assistant.locator('.study-chat__onboarding--docked')).toHaveCount(0);
    await expect(assistant.locator('.study-chat__onboarding')).toHaveCount(0);

    const callout = assistant.locator('.study-chat__config-callout');
    await expect(callout).toBeVisible();
    await expect(callout).toContainText('No AI model is configured yet.');
    await expect(callout.getByRole('button', { name: 'AI settings', exact: true })).toBeVisible();
    const bounds = await callout.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      const chat = element.closest('.study-chat')!.getBoundingClientRect();
      return {
        top: rect.top,
        bottom: rect.bottom,
        left: rect.left,
        right: rect.right,
        height: rect.height,
        scrollWidth: element.scrollWidth,
        clientWidth: element.clientWidth,
        chatTop: chat.top,
        chatBottom: chat.bottom,
        chatLeft: chat.left,
        chatRight: chat.right,
      };
    });
    expect(bounds.height).toBeLessThan(110);
    expect(bounds.scrollWidth).toBeLessThanOrEqual(bounds.clientWidth + 1);
    expect(bounds.top).toBeGreaterThanOrEqual(bounds.chatTop - 1);
    expect(bounds.bottom).toBeLessThanOrEqual(bounds.chatBottom + 1);
    expect(bounds.left).toBeGreaterThanOrEqual(bounds.chatLeft - 1);
    expect(bounds.right).toBeLessThanOrEqual(bounds.chatRight + 1);

    const scrollerHeight = await assistant.locator('.message-scroller__viewport').evaluate((element) => element.getBoundingClientRect().height);
    expect(scrollerHeight).toBeGreaterThan(120);
  });

  test('returning configured OAuth users start on the clean chat instead of onboarding', async ({ page }) => {
    test.setTimeout(120000);
    await page.goto(`${APP}?view=editor&credential`);
    await waitSettled(page);
    const assistant = page.locator('.study-assistant');
    await expect(assistant).toBeVisible();
    await expect(assistant.locator('.study-chat__onboarding')).toHaveCount(0);
    await expect(assistant.getByRole('region', { name: 'AI provider setup' })).toHaveCount(0);
    await expect(assistant.getByLabel('Message', { exact: true })).toBeVisible();
  });

  test('first-run onboarding stays latched after OAuth sign-in and dismisses with Start chatting', async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(`${APP}?view=editor&unconfigured`);
    await waitSettled(page);
    const assistant = page.locator('.study-assistant');
    await expect(assistant).toBeVisible();
    const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
    await expect(onboarding).toBeVisible();
    await onboarding.getByRole('button', { name: 'Sign in with OpenRouter' }).click();
    await expect(onboarding.getByText(/Connected as/)).toBeVisible({ timeout: 15000 });
    await expect(onboarding.getByRole('group', { name: 'OpenRouter free models' })).toBeVisible();

    const startChatting = assistant.getByRole('button', { name: 'Start chatting', exact: true });
    await expect(startChatting).toBeVisible();
    await startChatting.click();
    await expect(assistant.locator('.study-chat__onboarding')).toHaveCount(0);
    await expect(assistant.getByLabel('Message', { exact: true })).toBeVisible();
  });
});
