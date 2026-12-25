import { test, expect } from '@playwright/test';
import { needsAgent } from '../../src/utils/agentIntent';
import { openConversationMenu } from './assistant-menu';

test('agent hints distinguish action requests from explanations', () => {
  for (const prompt of ['Please rename this note to Ideas', 'Can you delete the folder Archive?', '{"tool":"read_note","input":{"noteId":"a"}}']) expect(needsAgent(prompt)).toBe(true);
  for (const prompt of ['How do I delete a note?', 'Explain how to rename folders', '"Delete this note" is an example', 'Tell me about gardening']) expect(needsAgent(prompt)).toBe(false);
});

test('conversation menu Agent toggle keeps plain chat without tool calls', async ({ page }) => {
  await page.goto('/tests/notebook/study-harness.html');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await openConversationMenu(page);
  await expect(page.getByRole('button', { name: 'Agent ON', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Agent ON', exact: true }).click();
  const input = page.getByLabel('Message', { exact: true });
  await input.fill('A normal question');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByText('A grounded answer from your selected sources.')).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.filter((c: any) => c.command === 'agent_call_tool')).toHaveLength(0);
  expect(calls.filter((c: any) => c.command === 'study_chat')).toHaveLength(1);
  await openConversationMenu(page);
  await expect(page.getByRole('button', { name: 'Agent OFF', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
});

test('Web search toggle grants the web_search tool to the Agent', async ({ page }) => {
  await page.goto('/tests/notebook/study-harness.html?webTool');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  await page.getByRole('button', { name: 'Web search', exact: true }).click();
  const input = page.getByLabel('Message', { exact: true });
  await input.fill('rust async runtime');
  await input.press('Enter');
  await expect(page.getByRole('link', { name: 'Example result' })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  const webCall = calls.find((c: any) => c.command === 'agent_call_tool' && c.args.request.tool === 'web_search');
  expect(webCall.args.request.webEnabled).toBe(true);
  expect(webCall.args.request.readOnly).toBe(false);
  expect(calls.some((c: any) => c.command === 'web_search')).toBe(false);
});

test('Web off in Agent mode excludes web_search from the prompt and tool calls', async ({ page }) => {
  await page.goto('/tests/notebook/study-harness.html?webTool');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const input = page.getByLabel('Message', { exact: true });
  await input.fill('rust async runtime');
  await input.press('Enter');
  await expect(page.getByRole('link', { name: 'Example result' })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  const firstModel = calls.find((c: any) => c.command === 'execute_model');
  const system = firstModel.args.request.messages.find((m: any) => m.role === 'system').content;
  expect(system).not.toContain('web_search');
  expect(calls.filter((c: any) => c.command === 'agent_call_tool' && c.args.request.tool === 'web_search')).toHaveLength(0);
});

test('service recovery waits for explicit retry and never launches a process', async ({ page }) => {
  await page.goto('/tests/notebook/study-harness.html?service');
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const input = page.getByLabel('Message', { exact: true });
  await input.fill('Hello');
  await input.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'AI service unavailable' });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('ollama serve');
  await dialog.getByRole('button', { name: 'Check again' }).click();
  await expect(dialog.getByRole('button', { name: 'Retry request' })).toBeVisible();
  expect(await page.evaluate(() => (window as any).fixtureCalls.filter((c: any) => c.command === 'execute_model').length)).toBe(1);
  await dialog.getByRole('button', { name: 'Retry request' }).click();
  await expect(dialog).not.toBeVisible();
  await expect(page.getByText('Agent answer using selected sources.', { exact: true })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.filter((c: any) => c.command === 'execute_model').length).toBeGreaterThanOrEqual(2);
  expect(calls.some((c: any) => /setup_omniroute|spawn|install/.test(c.command))).toBe(false);
});

test('AI enhancements require review and have undo',async({page})=>{
  await page.goto('/tests/notebook/runtime-harness.html?noapproval&enhancements');
  await page.getByRole('button',{name:'AI tools',exact:true}).click();
  await page.getByRole('button',{name:'AI formatting',exact:true}).click();
  await expect(page.getByText('+ Formatted',{exact:false})).toBeVisible();
  expect(await page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==='agent_resolve_pending'&&c.args?.approved).length)).toBe(0);
  await page.getByRole('button',{name:'Approve changes'}).click();
  await expect(page.getByRole('button',{name:'Undo AI changes'})).toBeVisible();
  await page.getByRole('button',{name:'Undo AI changes'}).click();
  await expect(page.getByRole('button',{name:'Undo AI changes'})).not.toBeVisible();
});
for(const theme of ['industrial','gloss']) for(const mode of ['light','dark']) test(`enhancement geometry ${theme} ${mode}`,async({page})=>{
  await page.setViewportSize({width:420,height:800});
  await page.goto(`/tests/notebook/runtime-harness.html?noapproval&enhancements&collapsed&theme=${theme}&mode=${mode}`);
  await page.getByRole('button',{name:'AI tools',exact:true}).click();
  const button=page.getByRole('button',{name:'AI formatting',exact:true});
  if(theme==='industrial') expect(await button.evaluate(el=>getComputedStyle(el).borderRadius)).toBe('0px');
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  await page.screenshot({path:`test-results/enhancements-${theme}-${mode}.png`});
});
