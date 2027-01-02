import { test, expect, type Page } from '@playwright/test';
import { openConversationMenu } from './assistant-menu';

const HARNESS = '/tests/notebook/study-harness.html';

async function openLongChat(page: Page, theme: 'industrial' | 'gloss', mode: 'light' | 'dark') {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${HARNESS}?theme=${theme}&mode=${mode}&longchat&holdChat`);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: 'Long study conversation' })).toHaveCount(1);
  await conversation.selectOption('chat-long');
  await expect(conversation).toHaveValue('chat-long');
  const viewport = page.locator('.message-scroller__viewport');
  await expect(viewport).toBeVisible();
  const log = page.locator('.message-scroller__content[role="log"]');
  await expect(log).toBeVisible();
  await expect(log).toHaveAttribute('aria-busy', 'false');
  // The transcript seeds at the live edge (defaultScrollPosition="last-anchor").
  await expect.poll(() => viewport.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(12);
  await expect(page.locator('.message-scroller__button')).toHaveAttribute('data-active', 'false');
  return { viewport, log };
}

async function disableAgent(page: Page) {
  await openConversationMenu(page);
  const on = page.getByRole('button', { name: 'Agent ON', exact: true });
  await expect(on).toBeVisible();
  await on.click();
  await expect(page.getByRole('button', { name: 'Agent ON', exact: true })).toHaveCount(0);
}

async function emitDelta(page: Page, delta: string) {
  await page.evaluate((text) => {
    (window as any).fixtureEmit('study-chat-delta', {
      vaultPath: '/vault',
      conversationId: 'chat-long',
      delta: text,
    });
  }, delta);
}

async function sendPrompt(page: Page, text: string) {
  await page.getByLabel('Message', { exact: true }).fill(text);
  await page.getByRole('button', { name: 'Send', exact: true }).click();
}

for (const theme of ['industrial', 'gloss'] as const)
  for (const mode of ['light', 'dark'] as const) {
    test(`message scroller streams, pins to the live edge and reports aria-busy ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(60000);
      const { viewport, log } = await openLongChat(page, theme, mode);
      await disableAgent(page);

      await sendPrompt(page, 'Stream a fresh answer');
      await expect(log).toHaveAttribute('aria-busy', 'true');
      const streamItem = page.locator('.message-scroller__item[data-message-id="stream-chat-long"]');
      await expect(streamItem).toContainText('Thinking…');
      expect(await streamItem.getAttribute('data-role')).toBe('assistant');

      await emitDelta(page, 'Streaming paragraph that grows the response. '.repeat(18));
      await expect(streamItem).toContainText('Streaming paragraph that grows the response.');
      await expect.poll(() => viewport.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(12);
      expect(await viewport.evaluate((el) => el.scrollHeight > el.clientHeight + 200)).toBe(true);

      // Further streaming growth keeps the viewport pinned to the live edge.
      await emitDelta(page, '\n\nSecond streamed paragraph adding more height. '.repeat(14));
      await expect(streamItem).toContainText('Second streamed paragraph adding more height.');
      await expect.poll(() => viewport.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(12);

      await page.evaluate(() => (window as any).fixtureFinishChat());
      const reply = page.locator('.message-scroller__item[data-message-id="reply-hold"]');
      await expect(reply).toContainText('Streamed grounded answer.');
      await expect(reply).toHaveAttribute('data-role', 'assistant');
      await expect(reply).toHaveAttribute('data-scroll-anchor', 'false');
      await expect(log).toHaveAttribute('aria-busy', 'false');
      await expect(streamItem).toHaveCount(0);
      await expect(page.locator('.message-scroller__item[data-message-id="user-hold"]')).toHaveAttribute('data-scroll-anchor', 'true');
    });

    test(`message scroller unseen count, anchoring and jump button ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(60000);
      const { viewport, log } = await openLongChat(page, theme, mode);
      const jump = page.locator('.message-scroller__button');
      const industrial = theme === 'industrial';

      // Theme-specific geometry: Industrial is a square hairline badge, Gloss a
      // frosted pill; avatars are framed vs circular; bubbles sharp vs rounded.
      const geometry = await page.evaluate(() => {
        const button = document.querySelector<HTMLElement>('.message-scroller__button')!;
        const avatar = document.querySelector<HTMLElement>('.message__avatar')!;
        const bubble = document.querySelector<HTMLElement>('.message--end .bubble')!;
        const buttonStyle = getComputedStyle(button);
        const avatarStyle = getComputedStyle(avatar);
        const bubbleStyle = getComputedStyle(bubble);
        return {
          buttonRadius: buttonStyle.borderTopLeftRadius,
          backdrop: buttonStyle.backdropFilter || buttonStyle.webkitBackdropFilter || 'none',
          avatarRadius: avatarStyle.borderTopLeftRadius,
          bubbleRadius: bubbleStyle.borderTopLeftRadius,
          bubbleTail: bubbleStyle.borderBottomRightRadius,
        };
      });
      if (industrial) {
        expect(geometry.buttonRadius).toBe('0px');
        expect(geometry.backdrop).toBe('none');
        expect(geometry.avatarRadius).toBe('0px');
        expect(geometry.bubbleRadius).toBe('0px');
        expect(geometry.bubbleTail).toBe('0px');
      } else {
        expect(geometry.buttonRadius).toBe('9999px');
        expect(geometry.backdrop).toContain('blur(14px)');
        expect(geometry.avatarRadius).toBe('9999px');
        expect(geometry.bubbleRadius).toBe('18px');
        expect(geometry.bubbleTail).toBe('6px');
      }

      // Turn anchoring: every user prompt is a scroll anchor; assistants are not.
      const anchors = await page.locator('.message-scroller__item[data-message-id]').evaluateAll((items) =>
        items.map((item) => ({
          role: item.getAttribute('data-role'),
          anchor: item.getAttribute('data-scroll-anchor'),
        })),
      );
      expect(anchors.length).toBe(26);
      expect(anchors.filter((item) => item.role === 'user').every((item) => item.anchor === 'true')).toBe(true);
      expect(anchors.filter((item) => item.role === 'assistant').every((item) => item.anchor === 'false')).toBe(true);

      await disableAgent(page);
      // Let the composer ResizeObserver pass settle before scrolling.
      await viewport.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));

      // Scroll up away from the live edge.
      await viewport.evaluate((el) => {
        el.dispatchEvent(new WheelEvent('wheel', { deltaY: -620, bubbles: true }));
        el.scrollTop = Math.max(0, el.scrollHeight - el.clientHeight - 620);
      });
      await expect(jump).toHaveAttribute('data-active', 'true');
      await expect(jump).toHaveAttribute('aria-label', 'Jump to latest messages');
      const before = await viewport.evaluate((el) => el.scrollTop);
      expect(before).toBeGreaterThan(0);

      // A new streaming turn arrives while the reader is scrolled up: the
      // position is preserved and the compact button morphs to "1 new message".
      await sendPrompt(page, 'A new question while reading');
      await expect(log).toHaveAttribute('aria-busy', 'true');
      const streamItem = page.locator('.message-scroller__item[data-message-id="stream-chat-long"]');
      await expect(streamItem).toContainText('Thinking…');
      await expect(jump).toHaveAttribute('data-unseen', '1');
      await expect(jump).toHaveAccessibleName('1 new message');
      await expect(jump.locator('.message-scroller__button-label')).toHaveText('1 new message');
      await page.waitForTimeout(120);
      const afterStream = await viewport.evaluate((el) => el.scrollTop);
      expect(Math.abs(afterStream - before)).toBeLessThanOrEqual(3);

      // Growing the already-seen streaming turn does not recount or scroll.
      await emitDelta(page, 'Another streamed paragraph while reading above. '.repeat(14));
      await expect(streamItem).toContainText('Another streamed paragraph while reading above.');
      await page.waitForTimeout(120);
      const afterGrowth = await viewport.evaluate((el) => el.scrollTop);
      expect(Math.abs(afterGrowth - before)).toBeLessThanOrEqual(3);
      await expect(jump).toHaveAttribute('data-unseen', '1');

      // A second message arrives from the fixture poll: "2 new messages" while
      // the reader still stays put.
      await page.evaluate(() => {
        (window as any).fixtureMessages['chat-long'].push({
          id: 'late-assistant',
          role: 'assistant',
          content: 'A late assistant note.',
        });
      });
      const late = page.locator('.message-scroller__item[data-message-id="late-assistant"]');
      await expect(late).toContainText('A late assistant note.', { timeout: 8000 });
      await expect(late).toHaveAttribute('data-role', 'assistant');
      await expect(late).toHaveAttribute('data-scroll-anchor', 'false');
      await expect(jump).toHaveAttribute('data-unseen', '2');
      await expect(jump).toHaveAccessibleName('2 new messages');
      await expect(jump.locator('.message-scroller__button-label')).toHaveText('2 new messages');
      const afterLate = await viewport.evaluate((el) => el.scrollTop);
      expect(Math.abs(afterLate - before)).toBeLessThanOrEqual(3);

      // Clicking the pill returns to the live edge, clears the count and leaves
      // the tab order / accessibility tree while inactive.
      await jump.click();
      await expect.poll(() => viewport.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(12);
      await expect(jump).toHaveAttribute('data-active', 'false');
      await expect(jump).not.toHaveAttribute('data-unseen', /.+/);
      await expect(jump).toHaveAttribute('tabindex', '-1');
      expect(await jump.evaluate((el) => getComputedStyle(el).visibility)).toBe('hidden');
      expect(await jump.evaluate((el) => (el as HTMLElement).inert)).toBe(true);

      // Finishing the held request clears aria-busy and surfaces the reply.
      await page.evaluate(() => (window as any).fixtureFinishChat());
      await expect(page.locator('.message-scroller__item[data-message-id="reply-hold"]')).toContainText('Streamed grounded answer.');
      await expect(log).toHaveAttribute('aria-busy', 'false');
      await expect(streamItem).toHaveCount(0);
    });
  }
