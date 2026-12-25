import { test, expect } from '@playwright/test';
import { openConversationMenu } from './assistant-menu';

test('SharedChat keeps agent mode in sync when reopening an existing conversation', async ({ page }) => {
  test.setTimeout(90000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/study-harness.html?reopen');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: 'Reopened chat' })).toHaveCount(1);
  await conversation.selectOption('chat-open');
  await expect(conversation).toHaveValue('chat-open');
  // Agent mode defaults on for reopened chats: both the composer approval
  // controls and AgentReview render (previously desynced to OFF).
  await expect(page.getByRole('button', { name: 'Approve for me OFF', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: /Agent history/ })).toBeVisible();
  await openConversationMenu(page);
  await expect(page.getByRole('button', { name: 'Agent ON', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  expect(errors).toEqual([]);
});
