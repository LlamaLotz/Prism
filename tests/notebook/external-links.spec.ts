import { test, expect } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

// The desktop webview drops new-window requests, so links have to reach Rust.
test('web links open through the app for click, middle click and Enter, and a failure offers the address', async ({ page }) => {
  test.setTimeout(90000);
  await page.goto('/tests/notebook/app-harness.html?view=editor&research');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.evaluate(() => {
    const box = document.createElement('div');
    box.style.cssText = 'position:fixed;left:40%;top:40%;z-index:99999;background:#000;padding:8px';
    box.innerHTML = '<a id="web" href="https://example.com/page" target="_blank">web</a> <a id="local" href="Other.md">local</a>';
    // Panels that keep clicks to themselves must not swallow links.
    box.addEventListener('click', (event) => event.stopPropagation());
    document.body.appendChild(box);
  });
  const opened = () => page.evaluate(() => (window as any).fixtureCalls
    .filter((call: any) => call.command === 'open_external_url').map((call: any) => call.args.url));

  await page.locator('#web').click();
  await expect.poll(opened).toEqual(['https://example.com/page']);
  await page.locator('#web').click({ button: 'middle' });
  await expect.poll(async () => (await opened()).length).toBe(2);
  await page.locator('#web').press('Enter');
  await expect.poll(async () => (await opened()).length).toBe(3);
  await page.locator('#web').click({ button: 'right' });
  expect((await opened()).length).toBe(3);
  expect(page.context().pages()).toHaveLength(1);

  const before = page.url();
  await page.locator('#local').click();
  await page.waitForTimeout(300);
  expect(page.url()).toBe(before);

  await page.evaluate(() => {
    const bridge = (window as any).__TAURI_INTERNALS__;
    const invoke = bridge.invoke;
    bridge.invoke = (command: string, args: unknown) => command === 'open_external_url'
      ? Promise.reject('Could not open the system browser: test')
      : invoke(command, args);
  });
  await page.locator('#web').click();
  await expect(page.getByText('Could not open the link')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Copy link' })).toBeVisible();
});
