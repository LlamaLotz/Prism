import { test, expect, type Page } from '@playwright/test';
import { openConversationMenu } from './assistant-menu';

const HARNESS = '/tests/notebook/study-harness.html';
const A = '01a2cf1c-cbdf-7c33-9e3d-a16221933855';
const B = '01a2cf1c-cbdf-7c33-9e3d-a1f810a161ab';
const GONE = '01a2cf1c-cbdf-7c33-9e3d-000000000000';

async function openCitedChat(page: Page, look = '') {
  await page.goto(`${HARNESS}?citations&holdChat${look}`);
  await page.evaluate(() => {
    (window as any).openedCitations = [];
    window.addEventListener('prism-open-citation', (e) => (window as any).openedCitations.push((e as CustomEvent).detail));
  });
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: 'Cited conversation' })).toHaveCount(1);
  await conversation.selectOption('chat-cited');
  return page.locator('[data-message-id="cited-reply"]');
}

test('citations in an answer are links with note titles', async ({ page }) => {
  const reply = await openCitedChat(page);
  await expect(reply.getByRole('link', { name: 'Coral reefs', exact: true })).toHaveCount(2);
  await expect(reply.getByRole('link', { name: 'Ocean heat waves', exact: true })).toHaveCount(1);
  await expect(reply.getByRole('link', { name: 'Salt, fat, acid', exact: true })).toHaveCount(1);
  await expect(reply).toContainText('source unavailable');
  await expect(reply.locator('code')).toHaveText(`[[${A}]]`);
  expect((await reply.innerText()).replace(`[[${A}]]`, '')).not.toMatch(/01a2cf1c|\[\[/);
  await reply.getByRole('link', { name: 'Ocean heat waves', exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).openedCitations)).toEqual([{ path: 'Ocean heat waves.md' }]);
  // Resolved once per source, not once per render.
  const lookups = () => page.evaluate(() => (window as any).fixtureCalls.filter((c: any) => c.args?.action === 'previewSource').length);
  const before = await lookups();
  await page.getByLabel('Message', { exact: true }).fill('typing re-renders the chat');
  expect(await lookups()).toBe(before);
});

test('copying and saving an answer writes titles instead of ids', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const reply = await openCitedChat(page);
  await expect(reply.getByRole('link', { name: 'Ocean heat waves', exact: true })).toBeVisible();
  await reply.click({ button: 'right', position: { x: 4, y: 4 } });
  await page.getByRole('menuitem', { name: 'Copy Message (Markdown)' }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain('[[Coral reefs]], [[Ocean heat waves]]');
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied.replace(`\`[[${A}]]\``, '')).not.toContain('01a2cf1c');
  expect(copied).not.toContain(GONE);
  await reply.click({ button: 'right', position: { x: 4, y: 4 } });
  await page.getByRole('menuitem', { name: 'Save as New Note' }).click();
  const saved = () => page.evaluate(() => (window as any).fixtureCalls.find((c: any) => c.command === 'create_file')?.args.content);
  await expect.poll(saved).toBe(copied.replace(/\r\n/g, '\n'));
});

test('a half-written citation is hidden while streaming', async ({ page }) => {
  await openCitedChat(page);
  await openConversationMenu(page);
  await page.getByRole('button', { name: 'Agent ON', exact: true }).click();
  await page.keyboard.press('Escape');
  await page.getByLabel('Message', { exact: true }).fill('Stream');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const stream = page.locator('[data-message-id="stream-chat-cited"]');
  await expect(stream).toContainText('Thinking…');
  const delta = (text: string) => page.evaluate((d) => (window as any).fixtureEmit('study-chat-delta', { vaultPath: '/vault', conversationId: 'chat-cited', delta: d }), text);
  await delta(`Warm water [[${A}, ${B.slice(0, 13)}`);
  await expect(stream).toContainText('Warm water');
  await expect(stream).not.toContainText('[');
  await delta(`${B.slice(13)}]].`);
  await expect(stream.getByRole('link', { name: 'Coral reefs', exact: true })).toBeVisible();
});

for (const theme of ['industrial', 'gloss'])
  for (const mode of ['light', 'dark'])
    test(`a citation is plain inline text ${theme} ${mode}`, async ({ page }) => {
      const reply = await openCitedChat(page, `&theme=${theme}&mode=${mode}`);
      const link = reply.getByRole('link', { name: 'Ocean heat waves', exact: true });
      await expect(link).toBeVisible();
      const style = await link.evaluate((el) => {
        const own = getComputedStyle(el), text = getComputedStyle(el.closest('p')!);
        const paragraph = el.closest('p')!;
        // The same paragraph with the citations as bare text.
        const plain = paragraph.cloneNode(true) as HTMLElement;
        plain.querySelectorAll('a').forEach((a) => a.replaceWith(a.textContent!));
        plain.style.width = `${paragraph.getBoundingClientRect().width}px`;
        paragraph.after(plain);
        const heights = [paragraph.getBoundingClientRect().height, plain.getBoundingClientRect().height];
        plain.remove();
        return { display: own.display, border: own.borderTopWidth, padding: own.padding, background: own.backgroundColor, font: own.fontSize === text.fontSize, line: own.lineHeight === text.lineHeight, heights };
      });
      expect(style).toMatchObject({ display: 'inline', border: '0px', padding: '0px', background: 'rgba(0, 0, 0, 0)', font: true, line: true });
      expect(style.heights[0]).toBe(style.heights[1]);
      await link.focus();
      await page.keyboard.press('Shift+Tab');
      await page.keyboard.press('Tab');
      await expect(link).toHaveCSS('outline-style', 'solid');
    });

test('a citation clicked in the side-panel assistant opens the note', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor&chats&cited');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: 'Fixture chat' })).toHaveCount(1);
  await conversation.selectOption('chat-fixture');
  const opened = page.getByText('A fixture note for workspace layout and resizing.');
  await expect(opened).toHaveCount(0);
  await page.locator('[data-chat-message-id="msg-assistant"]').getByRole('link', { name: 'Loose', exact: true }).click();
  await expect(opened.first()).toBeVisible({ timeout: 15000 });
});
