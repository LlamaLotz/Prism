import { test, expect, type Page } from '@playwright/test';

const openSettingsAI = async (page: Page) => {
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible();
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'AI assistant', exact: true }).click();
  return overlay;
};

test('First-run onboarding signs in with OpenRouter OAuth, shows account label and disconnects', async ({ page }) => {
  test.setTimeout(90000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&unconfigured');
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
  await expect(onboarding).toBeVisible();
  await onboarding.getByRole('tab', { name: 'Sign in with Account' }).click();
  await onboarding.getByRole('button', { name: 'Sign in with OpenRouter' }).click();
  await expect(onboarding.getByText(/Connected as/)).toBeVisible();
  await expect(onboarding.getByText('openrouter-user')).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.find((call: any) => call.command === 'auth_start_oauth')?.args).toEqual({ request: { provider: 'openrouter' } });
  expect(calls.some((call: any) => call.command === 'save_runtime_config' && call.args.config?.omniRoute?.credentialRef === 'oauth:openrouter:fixture')).toBe(true);
  await onboarding.getByRole('button', { name: 'Disconnect' }).click();
  await expect(onboarding.getByRole('button', { name: 'Sign in with OpenRouter' })).toBeVisible();
  const after = await page.evaluate(() => (window as any).fixtureCalls);
  expect(after.find((call: any) => call.command === 'auth_disconnect')?.args).toEqual({ request: { provider: 'openrouter', credentialRef: 'oauth:openrouter:fixture' } });
  expect(errors).toEqual([]);
});

test('Settings AI: API key path (test, refresh models, detect local), credential note, provider switch and Web Search MCP', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&credential');
  const overlay = await openSettingsAI(page);

  // Keychain credential note is shown for a saved OAuth credential.
  await expect(overlay.getByText('Saved securely in system keychain — enter to replace')).toBeVisible();
  // Switching provider clears the saved credential and API key.
  await overlay.getByLabel('Provider', { exact: true }).selectOption('openai');
  await expect(overlay.getByText('Saved securely in system keychain — enter to replace')).toHaveCount(0);
  await expect(overlay.getByLabel('OpenAI API key', { exact: true })).toHaveValue('');
  // Selecting None clears base URL and model too.
  await overlay.getByLabel('Provider', { exact: true }).selectOption('');
  await expect(overlay.locator('input[aria-label="Model"]')).toHaveValue('');
  await expect(overlay.locator('input[aria-label="API base URL"]')).toHaveValue('');
  await overlay.getByLabel('Provider', { exact: true }).selectOption('google');
  await expect(overlay.locator('div.font-mono').filter({ hasText: 'https://generativelanguage.googleapis.com/v1beta/openai/' })).toBeVisible();

  // Onboarding settings path: API key / local server tab.
  const onboarding = overlay.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('tab', { name: 'API Key / Local Server' }).click();
  await onboarding.getByLabel('Connect provider').selectOption('openrouter');
  await onboarding.getByLabel('Connect API key').fill('sk-or-test-key');
  await expect(onboarding.getByRole('link', { name: 'Get API Key' })).toHaveAttribute('href', 'https://openrouter.ai/keys');
  await onboarding.getByRole('button', { name: 'Test Connection' }).click();
  await expect(onboarding.getByText(/Connection OK · 42 ms/)).toBeVisible();
  await onboarding.getByRole('button', { name: 'Refresh Models' }).click();
  await expect(onboarding.getByLabel('Available models')).toBeVisible();
  await onboarding.getByRole('button', { name: 'Detect Local Ollama / LM Studio' }).click();
  await expect(onboarding.getByRole('list', { name: 'Detected local providers' })).toContainText('Ollama');
  await onboarding.getByRole('button', { name: 'Save & Use' }).click();
  // Detecting a local server selects the available Ollama endpoint.
  await expect(overlay.getByLabel('Provider', { exact: true })).toHaveValue('ollama');
  await expect(overlay.locator('input[aria-label="Model"]')).toHaveValue('qwen3.5:4b');

  // Web Search Engine MCP section.
  const mcp = overlay.getByRole('region', { name: 'Web Search Engine' });
  await expect(mcp).toContainText('mrkrsl/web-search-mcp');
  await expect(mcp).toContainText('Not installed');
  await mcp.getByRole('button', { name: 'Install', exact: true }).click();
  await expect(mcp.getByRole('status')).toContainText('Installed mrkrsl/web-search-mcp.');
  await expect(mcp.getByLabel('Enable web search engine')).toBeEnabled();
  await mcp.getByLabel('Enable web search engine').check();
  await expect(mcp.getByRole('status')).toContainText('enabled and running');
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.find((call: any) => call.command === 'web_search_mcp_install')).toBeTruthy();
  expect(calls.find((call: any) => call.command === 'web_search_mcp_set_enabled')?.args).toEqual({ request: { enabled: true } });
  expect(errors).toEqual([]);
});

test('Qwen 3.5 4B optional setup downloads with vision option and enables the local model', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&unconfigured');
  const overlay = await openSettingsAI(page);
  const onboarding = overlay.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('tab', { name: 'Qwen 3.5 4B (Optional)' }).click();
  await expect(onboarding.getByText('Optional', { exact: true })).toBeVisible();
  await expect(onboarding).toContainText('~2.5 GB');
  await onboarding.getByLabel('Also download vision projector (mmproj)').check();
  await onboarding.getByRole('button', { name: 'Download & Enable' }).click();
  await expect(onboarding.getByRole('progressbar', { name: 'Qwen download progress' })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.find((call: any) => call.command === 'local_llm_download')?.args).toEqual({ request: { includeVision: true } });
  await expect.poll(async () => page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'local_llm_start')), { timeout: 5000 }).toBe(true);
  await expect(onboarding.getByText(/Running at http:\/\/127\.0\.0\.1:11434\/v1/)).toBeVisible();
  expect(errors).toEqual([]);
});

test('AIRoutingSettings edits mark Settings dirty and are never silently dropped', async ({ page }) => {
  await page.goto('/tests/settings/harness.html');
  const overlay = page.locator('.settings-page-overlay');
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'AI assistant', exact: true }).click();
  await overlay.locator('summary').filter({ hasText: 'Advanced AI settings' }).click();
  await overlay.getByLabel('External content processing').selectOption('strict_local');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('heading', { name: 'Unsaved changes', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Keep editing', exact: true }).click();
  await overlay.getByLabel('Custom timeout', { exact: true }).check();
  const seconds = overlay.getByLabel('Custom timeout in seconds');
  await seconds.fill('45');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('heading', { name: 'Unsaved changes', exact: true })).toBeVisible();
});
