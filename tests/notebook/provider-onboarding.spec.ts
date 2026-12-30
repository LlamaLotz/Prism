import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

const openSettingsAI = async (page: Page) => {
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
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
  await onboarding.getByRole('tab', { name: 'Sign in', exact: true }).click();
  await onboarding.getByRole('button', { name: 'Sign in with OpenRouter' }).click();
  await expect(onboarding.getByText(/Connected as/)).toBeVisible();
  await expect(onboarding.getByText('openrouter-user')).toBeVisible();
  // Free-model suggestion chips appear as soon as OpenRouter is connected.
  const chips = onboarding.getByRole('group', { name: 'OpenRouter free models' });
  await expect(chips).toBeVisible();
  await expect(chips.getByRole('button', { name: 'Auto Free', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(chips.getByRole('button', { name: 'Nemotron 3.5 Super VL', exact: true })).toBeVisible();
  await expect(chips.getByRole('button', { name: 'Gemma 4 31B', exact: true })).toBeVisible();
  await expect(chips.getByRole('button', { name: 'GLM 5.3', exact: true })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.find((call: any) => call.command === 'auth_start_oauth')?.args).toEqual({ request: { provider: 'openrouter' } });
  const saved = calls.filter((call: any) => call.command === 'save_runtime_config').at(-1)?.args?.config?.omniRoute;
  expect(saved?.credentialRef).toBe('oauth:openrouter:fixture');
  expect(saved?.authMode).toBe('oauth');
  expect(saved?.accountLabel).toBe('openrouter-user');
  expect(saved?.oauthProvider).toBe('openrouter');
  expect(saved?.tokenExpiresAt).toBeNull();
  expect(saved?.model).toBe('openrouter/free');
  await expect(onboarding.getByRole('button', { name: 'Sign in with Google' })).toHaveCount(0);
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
  await expect(page.getByText('Installed mrkrsl/web-search-mcp.', { exact: true })).toBeVisible();
  await expect(mcp.getByLabel('Enable web search engine')).toBeEnabled();
  await mcp.getByLabel('Enable web search engine').check();
  await expect(page.getByText('Web search engine enabled and running.', { exact: true })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.find((call: any) => call.command === 'web_search_mcp_install')).toBeTruthy();
  expect(calls.find((call: any) => call.command === 'web_search_mcp_set_enabled')?.args).toEqual({ request: { enabled: true } });
  expect(errors).toEqual([]);
});

test('Qwen 3.5 optional setup shows RAM tiers and downloads the selected tier with vision', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&unconfigured');
  const overlay = await openSettingsAI(page);
  const onboarding = overlay.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('tab', { name: 'Qwen 3.5 (Optional)' }).click();
  await expect(onboarding.getByText('Optional', { exact: true })).toBeVisible();
  await expect(onboarding.getByText('16 GB RAM detected · Recommended: Qwen 3.5 9B')).toBeVisible();
  await expect(onboarding.getByRole('radio', { name: 'Qwen 3.5 4B · 8 GB+' })).toBeVisible();
  await expect(onboarding.getByRole('radio', { name: 'Qwen 3.5 9B · 16 GB+' })).toBeChecked();
  await expect(onboarding.getByRole('radio', { name: 'Qwen 3.5 35B-A3B · 24 GB+' })).toBeVisible();
  await expect(onboarding.getByText('Recommended', { exact: true })).toBeVisible();
  await onboarding.getByLabel('Also download vision projector (mmproj)').check();
  await onboarding.getByRole('button', { name: 'Download & Enable' }).click();
  await expect(onboarding.getByRole('progressbar', { name: 'Qwen download progress' })).toBeVisible();
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.find((call: any) => call.command === 'local_llm_download')?.args).toEqual({
    request: { tierId: 'qwen3.5-9b', includeVision: true },
  });
  await expect.poll(async () => page.evaluate(() => (window as any).fixtureCalls.some((call: any) => call.command === 'local_llm_start')), { timeout: 5000 }).toBe(true);
  const callsAfterStart = await page.evaluate(() => (window as any).fixtureCalls);
  expect(callsAfterStart.find((call: any) => call.command === 'local_llm_start')?.args).toEqual({
    request: { tierId: 'qwen3.5-9b' },
  });
  await expect(onboarding.getByText(/Running at http:\/\/127\.0\.0\.1:11434\/v1/)).toBeVisible();
  await expect(onboarding.getByRole('button', { name: 'Delete', exact: true })).toBeVisible();
  await onboarding.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect.poll(async () => page.evaluate(() => (window as any).fixtureCalls.find((call: any) => call.command === 'local_llm_delete')?.args)).toEqual({
    request: { tierId: 'qwen3.5-9b' },
  });
  expect(errors).toEqual([]);
});

test('Qwen 3.5 tier recommendation follows detected RAM', async ({ page }) => {
  test.setTimeout(120000);
  await page.goto('/tests/notebook/app-harness.html?view=editor&unconfigured&ram=8');
  const overlay = await openSettingsAI(page);
  const onboarding = overlay.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('tab', { name: 'Qwen 3.5 (Optional)' }).click();
  await expect(onboarding.getByText('8 GB RAM detected · Recommended: Qwen 3.5 4B')).toBeVisible();
  await onboarding.getByRole('radio', { name: 'Qwen 3.5 4B · 8 GB+' }).check();
  await onboarding.getByRole('button', { name: 'Download & Enable' }).click();
  await expect.poll(async () => page.evaluate(() => (window as any).fixtureCalls.find((call: any) => call.command === 'local_llm_download')?.args)).toEqual({
    request: { tierId: 'qwen3.5-4b', includeVision: false },
  });
});

test('Settings AI: OpenRouter free-model chips apply a pick and load live :free models', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&unconfigured');
  const overlay = await openSettingsAI(page);
  const onboarding = overlay.getByRole('region', { name: 'AI provider setup' });
  // Google OAuth is retired: the sign-in tab only offers OpenRouter.
  await expect(onboarding.getByRole('button', { name: 'Sign in with Google' })).toHaveCount(0);
  await expect(onboarding.getByRole('tab', { name: 'Sign in with Account' })).toBeVisible();

  // Google Gemini stays available through an API key.
  await overlay.getByLabel('Provider', { exact: true }).selectOption('google');
  await expect(overlay.getByLabel('Google Gemini API key', { exact: true })).toBeVisible();
  await expect(overlay.getByText('Google Gemini API. Create a key at aistudio.google.com.')).toBeVisible();

  // OpenRouter shows the 1-click free-model chips and a live :free loader.
  await overlay.getByLabel('Provider', { exact: true }).selectOption('openrouter');
  await expect(overlay.locator('input[aria-label="Model"]')).toHaveValue('openrouter/free');
  const chips = overlay.getByRole('group', { name: 'OpenRouter free models' });
  await expect(chips).toBeVisible();
  for (const label of ['Auto Free', 'Nemotron 3.5 Super VL', 'Nemotron 3.5 Lightning', 'Gemma 4 31B', 'GLM 5.3']) {
    await expect(chips.getByRole('button', { name: label, exact: true })).toBeVisible();
  }
  await expect(chips.getByRole('button', { name: 'Auto Free', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await chips.getByRole('button', { name: 'Gemma 4 31B', exact: true }).click();
  await expect(overlay.locator('input[aria-label="Model"]')).toHaveValue('google/gemma-4-31b-it:free');
  await expect(chips.getByRole('button', { name: 'Gemma 4 31B', exact: true })).toHaveAttribute('aria-pressed', 'true');

  await chips.getByRole('button', { name: 'Load live :free models' }).click();
  await expect(chips.getByRole('button', { name: 'DeepSeek R1 (Free)', exact: true })).toBeVisible();
  await expect(chips.getByRole('button', { name: 'DeepSeek R1 (Free)', exact: true })).toHaveAttribute('aria-pressed', 'false');
  await chips.getByRole('button', { name: 'DeepSeek R1 (Free)', exact: true }).click();
  await expect(overlay.locator('input[aria-label="Model"]')).toHaveValue('deepseek/deepseek-r1:free');
  const calls = await page.evaluate(() => (window as any).fixtureCalls);
  expect(calls.some((call: any) => call.command === 'provider_list_models' && call.args?.request?.provider === 'openrouter')).toBe(true);
  expect(errors).toEqual([]);
});

test('OpenRouter onboarding chips persist the chosen free model immediately', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&unconfigured');
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('button', { name: 'Sign in with OpenRouter' }).click();
  const chips = onboarding.getByRole('group', { name: 'OpenRouter free models' });
  await expect(chips).toBeVisible();
  await chips.getByRole('button', { name: 'GLM 5.3', exact: true }).click();
  await expect.poll(async () => page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'save_runtime_config');
    return calls.at(-1)?.args?.config?.omniRoute?.model;
  })).toBe('z-ai/glm-5.3:free');
  await chips.getByRole('button', { name: 'Load live :free models' }).click();
  const live = chips.getByRole('button', { name: 'DeepSeek R1 (Free)', exact: true });
  await expect(live).toBeVisible();
  await live.click();
  await expect.poll(async () => page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'save_runtime_config');
    return calls.at(-1)?.args?.config?.omniRoute?.model;
  })).toBe('deepseek/deepseek-r1:free');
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
