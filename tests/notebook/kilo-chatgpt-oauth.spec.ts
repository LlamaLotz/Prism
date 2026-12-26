import { test, expect, type Locator, type Page } from '@playwright/test';

/**
 * Round 5 Wave 1B gates:
 *  - Locked sign-in buttons: OpenRouter -> Kilo AI Gateway -> ChatGPT, with
 *    subtitles and zero clipping in narrow AI sidebar and Settings across
 *    Industrial/Gloss and Dark/Light.
 *  - Kilo inline device-code box + Copy feedback, auto-saved defaults and
 *    live `:free` model loading.
 *  - ChatGPT sign-in auto-saved defaults and model suggestion chips.
 *  - Disconnect clears OAuth session/credentials for both providers.
 *  - Settings → AI assistant renders OAuth status pills, chips and the quiet
 *    "Use API key instead" switch.
 */

const appUrl = '/tests/notebook/app-harness.html';

const collectErrors = (page: Page): string[] => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  return errors;
};

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
};

const openSettingsAI = async (page: Page) => {
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 15000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'AI assistant', exact: true }).click();
  return overlay;
};

const latestSavedRoute = (page: Page) =>
  page.evaluate(() => {
    const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'save_runtime_config');
    return calls.at(-1)?.args?.config?.omniRoute ?? null;
  });

const SIGN_IN_TITLES = [
  'Sign in with OpenRouter',
  'Sign in with Kilo AI Gateway',
  'Sign in with ChatGPT',
] as const;
const SIGN_IN_SUBTITLES = [
  'Free & multi-model router',
  'Free auto-routed models',
  'Plus, Pro, Go & Business',
] as const;

const assertLockedSignInButtons = async (onboarding: Locator, label: string) => {
  const group = onboarding.locator('.provider-onboarding__oauth-buttons');
  await expect(group).toBeVisible({ timeout: 15000 });
  const buttons = group.locator('.provider-onboarding__oauth-button');
  await expect(buttons).toHaveCount(3);
  for (let index = 0; index < SIGN_IN_TITLES.length; index += 1) {
    await expect(buttons.nth(index), `${label} button ${index}`).toHaveAttribute(
      'aria-label',
      SIGN_IN_TITLES[index],
    );
    await expect(buttons.nth(index).locator('.provider-onboarding__oauth-label')).toHaveText(
      SIGN_IN_TITLES[index],
    );
    const describedBy = await buttons.nth(index).getAttribute('aria-describedby');
    expect(describedBy, `${label} button ${index} description`).toBeTruthy();
    await expect(onboarding.locator(`#${describedBy}`)).toHaveText(SIGN_IN_SUBTITLES[index]);
  }
  const geometry = await group.evaluate((element) => {
    const groupRect = element.getBoundingClientRect();
    const container = element.closest<HTMLElement>('.provider-onboarding')!;
    const pane = container.closest<HTMLElement>('.study-assistant, .settings-page-overlay')!;
    const paneRect = pane.getBoundingClientRect();
    const items = Array.from(
      element.querySelectorAll<HTMLElement>('.provider-onboarding__oauth-button'),
    );
    return {
      groupOverflow: element.scrollWidth - element.clientWidth,
      onboardingOverflow: container.scrollWidth - container.clientWidth,
      groupWidth: groupRect.width,
      tops: items.map((item) => item.getBoundingClientRect().top),
      items: items.map((item) => {
        const rect = item.getBoundingClientRect();
        return {
          label: item.getAttribute('aria-label') ?? '',
          width: rect.width,
          height: rect.height,
          overflow: item.scrollWidth - item.clientWidth,
          insideX: rect.left >= paneRect.left - 1 && rect.right <= paneRect.right + 1,
        };
      }),
    };
  });
  expect(geometry.groupWidth, `${label} group width`).toBeGreaterThan(100);
  expect(geometry.groupOverflow, `${label} group horizontal overflow`).toBeLessThanOrEqual(1);
  expect(geometry.onboardingOverflow, `${label} onboarding horizontal overflow`).toBeLessThanOrEqual(1);
  for (const item of geometry.items) {
    expect(item.width, `${label} ${item.label} width`).toBeGreaterThan(80);
    expect(item.height, `${label} ${item.label} height`).toBeGreaterThan(24);
    expect(item.overflow, `${label} ${item.label} clipped`).toBeLessThanOrEqual(1);
    expect(item.insideX, `${label} ${item.label} inside pane`).toBe(true);
  }
  expect(geometry.tops[0], `${label} OpenRouter first`).toBeLessThan(geometry.tops[1]);
  expect(geometry.tops[1], `${label} Kilo second`).toBeLessThan(geometry.tops[2]);
};

// ---------------------------------------------------------------------------
// 1. Locked sign-in order + zero clipping across themes / viewports
// ---------------------------------------------------------------------------

for (const theme of ['industrial', 'gloss'] as const) {
  for (const mode of ['dark', 'light'] as const) {
    test(`Sign-in buttons keep locked order and never clip (${theme}, ${mode})`, async ({ page }) => {
      test.setTimeout(150000);
      const errors = collectErrors(page);

      await page.setViewportSize({ width: 390, height: 720 });
      await page.goto(`${appUrl}?view=editor&unconfigured&theme=${theme}&mode=${mode}`);
      await waitSettled(page);
      const assistant = page.locator('.study-assistant');
      await expect(assistant).toBeVisible({ timeout: 45000 });
      const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
      await expect(onboarding).toBeVisible();
      await expect(onboarding.getByRole('tab', { name: 'Sign in', exact: true })).toHaveAttribute(
        'aria-selected',
        'true',
      );
      await expect(onboarding.getByRole('button', { name: 'Sign in with Google' })).toHaveCount(0);
      await assertLockedSignInButtons(onboarding, `${theme}/${mode} sidebar 390`);

      await page.setViewportSize({ width: 320, height: 720 });
      await expect(onboarding).toBeVisible();
      await assertLockedSignInButtons(onboarding, `${theme}/${mode} sidebar 320`);

      await page.setViewportSize({ width: 1440, height: 960 });
      const overlay = await openSettingsAI(page);
      await expect(
        overlay.getByRole('tab', { name: 'Sign in with Account', exact: true }),
      ).toHaveAttribute('aria-selected', 'true');
      const settingsOnboarding = overlay.getByRole('region', { name: 'AI provider setup' });
      await expect(settingsOnboarding).toBeVisible();
      await assertLockedSignInButtons(settingsOnboarding, `${theme}/${mode} settings`);
      expect(errors).toEqual([]);
    });
  }
}

// ---------------------------------------------------------------------------
// 2. Kilo AI Gateway device-code sign-in + chips + disconnect
// ---------------------------------------------------------------------------

test('Kilo sign-in shows inline device code with Copy, auto-saves defaults, loads live free models and disconnects', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&unconfigured&theme=industrial&mode=dark`);
  await waitSettled(page);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('button', { name: 'Sign in with Kilo AI Gateway', exact: true }).click();

  // Inline device verification box while the browser approval is pending.
  const device = onboarding.getByRole('group', { name: 'Kilo device verification' });
  await expect(device).toBeVisible();
  await expect(device.getByText('Code: ABCD-1234', { exact: true })).toBeVisible();
  await expect(device.getByText('Waiting for browser approval…', { exact: true })).toBeVisible();
  await expect(
    device.getByRole('link', { name: /https:\/\/app\.kilo\.ai\/device\?code=ABCD-1234/ }),
  ).toHaveAttribute('href', 'https://app.kilo.ai/device?code=ABCD-1234');
  await device.getByRole('button', { name: 'Copy', exact: true }).click();
  const copyButton = device.locator('.provider-onboarding__device-copy');
  await expect(copyButton).toHaveAttribute('data-copied', 'true');
  await expect(device.getByRole('button', { name: 'Copied', exact: true })).toBeVisible();
  await expect(device.locator('[data-icon-name="Check"]')).toBeVisible();

  // Completion auto-saves the Kilo defaults.
  await expect(onboarding.getByText(/Connected as/)).toBeVisible({ timeout: 15000 });
  await expect(onboarding.getByText('kilo-user', { exact: true })).toBeVisible();
  await expect(onboarding.getByText('Kilo AI Gateway · system keychain', { exact: true })).toBeVisible();
  await expect
    .poll(async () => {
      const route = await latestSavedRoute(page);
      return (
        route && {
          provider: route.provider,
          baseUrl: route.baseUrl,
          model: route.model,
          authMode: route.authMode,
          oauthProvider: route.oauthProvider,
          credentialRef: route.credentialRef,
          apiKey: route.apiKey,
          accountLabel: route.accountLabel,
          tokenExpiresAt: route.tokenExpiresAt ?? null,
        }
      );
    })
    .toEqual({
      provider: 'kilo',
      baseUrl: 'https://ai-gateway.kilo.ai/api/v1',
      model: 'kilo-auto/free',
      authMode: 'oauth',
      oauthProvider: 'kilo',
      credentialRef: 'oauth:kilo:fixture',
      apiKey: '',
      accountLabel: 'kilo-user',
      tokenExpiresAt: null,
    });
  const firstCall = await page.evaluate(
    () => (window as any).fixtureCalls.find((call: any) => call.command === 'auth_start_oauth')?.args,
  );
  expect(firstCall).toEqual({ request: { provider: 'kilo' } });

  // Curated free-model chips + live :free catalog.
  const chips = onboarding.getByRole('group', { name: 'Kilo free models' });
  await expect(chips).toBeVisible();
  for (const label of [
    'Auto Free',
    'Nemotron 3.5 Super VL',
    'Nemotron 3.5 Lightning',
    'Gemma 4 31B',
    'GLM 5.3',
    'Solar Mini 4.5',
  ]) {
    await expect(chips.getByRole('button', { name: label, exact: true })).toBeVisible();
  }
  await expect(chips.getByRole('button', { name: 'Auto Free', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  await chips.getByRole('button', { name: 'Solar Mini 4.5', exact: true }).click();
  await expect.poll(async () => (await latestSavedRoute(page))?.model).toBe(
    'upstage/solar-mini-4-5-free',
  );
  await expect(chips.getByRole('button', { name: 'Solar Mini 4.5', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );

  await chips.getByRole('button', { name: 'Load live :free models', exact: true }).click();
  const live = chips.getByRole('button', { name: 'Kimi K2.5 (Free)', exact: true });
  await expect(live).toBeVisible();
  await expect(live).toHaveAttribute('aria-pressed', 'false');
  await expect(chips.getByRole('button', { name: 'Claude Sonnet 4.5' })).toHaveCount(0);
  await live.click();
  await expect.poll(async () => (await latestSavedRoute(page))?.model).toBe(
    'moonshot/kimi-k2.5:free',
  );
  const listCalls = await page.evaluate(
    () =>
      (window as any).fixtureCalls.filter(
        (call: any) => call.command === 'provider_list_models',
      ),
  );
  expect(
    listCalls.some(
      (call: any) =>
        call.args?.request?.provider === 'kilo' &&
        call.args?.request?.authMode === 'oauth' &&
        call.args?.request?.credentialRef === 'oauth:kilo:fixture',
    ),
  ).toBe(true);

  // Disconnect clears the session and credentials.
  await onboarding.getByRole('button', { name: 'Disconnect', exact: true }).click();
  await expect(
    onboarding.getByRole('button', { name: 'Sign in with Kilo AI Gateway', exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () => (window as any).fixtureCalls.find((call: any) => call.command === 'auth_disconnect')?.args,
    ),
  ).toEqual({ request: { provider: 'kilo', credentialRef: 'oauth:kilo:fixture' } });
  await expect
    .poll(async () => {
      const route = await latestSavedRoute(page);
      return (
        route && {
          provider: route.provider,
          baseUrl: route.baseUrl,
          model: route.model,
          apiKey: route.apiKey,
          authMode: route.authMode,
          credentialRef: route.credentialRef ?? null,
          oauthProvider: route.oauthProvider ?? null,
          accountLabel: route.accountLabel ?? null,
        }
      );
    })
    .toEqual({
      provider: '',
      baseUrl: '',
      model: '',
      apiKey: '',
      authMode: 'api_key',
      credentialRef: null,
      oauthProvider: null,
      accountLabel: null,
    });
  expect(errors).toEqual([]);
});

test('Kilo device code accepts the browser prism-oauth-device-code event fallback', async ({ page }) => {
  test.setTimeout(90000);
  const errors = collectErrors(page);
  await page.goto(`${appUrl}?view=editor&unconfigured&devicecustom&theme=industrial&mode=light`);
  await waitSettled(page);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('button', { name: 'Sign in with Kilo AI Gateway', exact: true }).click();
  await page.evaluate(() => {
    window.dispatchEvent(
      new CustomEvent('prism-oauth-device-code', {
        detail: {
          provider: 'kilo',
          code: 'WXYZ-9876',
          verificationUrl: 'https://app.kilo.ai/device?code=WXYZ-9876',
          expiresIn: 300,
        },
      }),
    );
  });
  const device = onboarding.getByRole('group', { name: 'Kilo device verification' });
  await expect(device).toBeVisible();
  await expect(device.getByText('Code: WXYZ-9876', { exact: true })).toBeVisible();
  await expect(device.getByText('Waiting for browser approval…', { exact: true })).toBeVisible();
  await expect(onboarding.getByText('kilo-user', { exact: true })).toBeVisible({ timeout: 15000 });
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 3. ChatGPT sign-in + chips + disconnect
// ---------------------------------------------------------------------------

test('ChatGPT sign-in auto-saves defaults, shows suggestion chips, switches model and disconnects', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&unconfigured&theme=gloss&mode=dark`);
  await waitSettled(page);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('button', { name: 'Sign in with ChatGPT', exact: true }).click();

  await expect(onboarding.getByText(/Connected as/)).toBeVisible({ timeout: 15000 });
  await expect(onboarding.getByText('chatgpt-user', { exact: true })).toBeVisible();
  await expect(onboarding.getByText('ChatGPT · system keychain', { exact: true })).toBeVisible();
  await expect
    .poll(async () => {
      const route = await latestSavedRoute(page);
      return (
        route && {
          provider: route.provider,
          baseUrl: route.baseUrl,
          model: route.model,
          authMode: route.authMode,
          oauthProvider: route.oauthProvider,
          credentialRef: route.credentialRef,
          apiKey: route.apiKey,
          accountLabel: route.accountLabel,
          tokenExpiresAt: route.tokenExpiresAt ?? null,
        }
      );
    })
    .toEqual({
      provider: 'openai',
      baseUrl: 'https://api.openai.com/v1',
      model: 'gpt-5.4-mini',
      authMode: 'oauth',
      oauthProvider: 'openai',
      credentialRef: 'oauth:openai:fixture',
      apiKey: '',
      accountLabel: 'chatgpt-user',
      tokenExpiresAt: null,
    });
  const startCall = await page.evaluate(
    () => (window as any).fixtureCalls.find((call: any) => call.command === 'auth_start_oauth')?.args,
  );
  expect(startCall).toEqual({ request: { provider: 'openai' } });

  const chips = onboarding.getByRole('group', { name: 'ChatGPT model suggestions' });
  await expect(chips).toBeVisible();
  for (const label of ['GPT-5.4 Mini', 'GPT-5.4', 'GPT-4.1', 'o4-mini']) {
    await expect(chips.getByRole('button', { name: label, exact: true })).toBeVisible();
  }
  await expect(chips.getByRole('button', { name: 'GPT-5.4 Mini', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  await expect(chips.getByRole('button', { name: 'Load live :free models' })).toHaveCount(0);
  await chips.getByRole('button', { name: 'GPT-5.4', exact: true }).click();
  await expect.poll(async () => (await latestSavedRoute(page))?.model).toBe('gpt-5.4');
  await expect(chips.getByRole('button', { name: 'GPT-5.4', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );

  await onboarding.getByRole('button', { name: 'Disconnect', exact: true }).click();
  await expect(
    onboarding.getByRole('button', { name: 'Sign in with ChatGPT', exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () => (window as any).fixtureCalls.find((call: any) => call.command === 'auth_disconnect')?.args,
    ),
  ).toEqual({ request: { provider: 'openai', credentialRef: 'oauth:openai:fixture' } });
  await expect
    .poll(async () => {
      const route = await latestSavedRoute(page);
      return (
        route && {
          provider: route.provider,
          baseUrl: route.baseUrl,
          model: route.model,
          apiKey: route.apiKey,
          authMode: route.authMode,
          credentialRef: route.credentialRef ?? null,
          oauthProvider: route.oauthProvider ?? null,
          accountLabel: route.accountLabel ?? null,
        }
      );
    })
    .toEqual({
      provider: '',
      baseUrl: '',
      model: '',
      apiKey: '',
      authMode: 'api_key',
      credentialRef: null,
      oauthProvider: null,
      accountLabel: null,
    });
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 4. Settings → AI assistant: provider, OAuth pill, chips, API-key switch
// ---------------------------------------------------------------------------

test('Settings AI renders OAuth status pills, provider chips and API-key switch for Kilo and ChatGPT', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });

  // ---- Kilo AI Gateway ----
  await page.goto(`${appUrl}?view=editor&unconfigured&theme=industrial&mode=dark`);
  await waitSettled(page);
  let onboarding = page.locator('.study-assistant').getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('button', { name: 'Sign in with Kilo AI Gateway', exact: true }).click();
  await expect(onboarding.getByText(/Connected as/)).toBeVisible({ timeout: 15000 });

  let overlay = await openSettingsAI(page);
  const providerCard = overlay.locator('[data-settings-provider-card]');
  const providerSelect = providerCard.getByLabel('Provider', { exact: true });
  await expect(providerSelect).toHaveValue('kilo');
  await expect(providerSelect.locator('option[value="kilo"]')).toHaveText('Kilo AI Gateway');
  await expect(
    providerCard.getByText('Unified AI gateway with free auto-routed models (kilo-auto/free). Sign in with Kilo or paste a Kilo API key.'),
  ).toBeVisible();
  const kiloPill = providerCard.locator('[data-oauth-pill="kilo"]');
  await expect(kiloPill).toBeVisible();
  await expect(kiloPill).toHaveText('Signed in with Kilo AI Gateway');
  await expect(providerCard.getByLabel('Kilo AI Gateway API key')).toHaveCount(0);
  await expect(providerCard.getByRole('button', { name: 'Use API key instead', exact: true })).toBeVisible();
  const kiloModel = providerCard.locator('input[aria-label="Model"]');
  await expect(kiloModel).toHaveValue('kilo-auto/free');
  await expect(providerCard.locator('input[aria-label="API base URL"]')).toHaveValue(
    'https://ai-gateway.kilo.ai/api/v1',
  );
  const kiloGroup = providerCard.getByRole('group', { name: 'Kilo free models' });
  await expect(kiloGroup).toBeVisible();
  for (const label of [
    'Auto Free',
    'Nemotron 3.5 Super VL',
    'Nemotron 3.5 Lightning',
    'Gemma 4 31B',
    'GLM 5.3',
    'Solar Mini 4.5',
  ]) {
    await expect(kiloGroup.getByRole('button', { name: label, exact: true })).toBeVisible();
  }
  await expect(kiloGroup.getByRole('button', { name: 'Auto Free', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  await kiloGroup.getByRole('button', { name: 'GLM 5.3', exact: true }).click();
  await expect(kiloModel).toHaveValue('z-ai/glm-5.3:free');
  await kiloGroup.getByRole('button', { name: 'Load live :free models', exact: true }).click();
  const kiloLive = kiloGroup.getByRole('button', { name: 'Kimi K2.5 (Free)', exact: true });
  await expect(kiloLive).toBeVisible();
  await kiloLive.click();
  await expect(kiloModel).toHaveValue('moonshot/kimi-k2.5:free');
  await providerCard.getByRole('button', { name: 'Use API key instead', exact: true }).click();
  await expect(providerCard.locator('[data-oauth-pill="kilo"]')).toHaveCount(0);
  await expect(providerCard.getByLabel('Kilo AI Gateway API key', { exact: true })).toBeVisible();

  // ---- ChatGPT (OpenAI) ----
  await page.goto(`${appUrl}?view=editor&unconfigured&theme=gloss&mode=light`);
  await waitSettled(page);
  onboarding = page.locator('.study-assistant').getByRole('region', { name: 'AI provider setup' });
  await onboarding.getByRole('button', { name: 'Sign in with ChatGPT', exact: true }).click();
  await expect(onboarding.getByText(/Connected as/)).toBeVisible({ timeout: 15000 });

  overlay = await openSettingsAI(page);
  const openaiCard = overlay.locator('[data-settings-provider-card]');
  await expect(openaiCard.getByLabel('Provider', { exact: true })).toHaveValue('openai');
  const openaiPill = openaiCard.locator('[data-oauth-pill="openai"]');
  await expect(openaiPill).toBeVisible();
  await expect(openaiPill).toHaveText('Signed in with ChatGPT');
  await expect(openaiCard.getByLabel('OpenAI API key')).toHaveCount(0);
  await expect(openaiCard.getByRole('button', { name: 'Use API key instead', exact: true })).toBeVisible();
  const openaiModel = openaiCard.locator('input[aria-label="Model"]');
  await expect(openaiModel).toHaveValue('gpt-5.4-mini');
  const openaiGroup = openaiCard.getByRole('group', { name: 'ChatGPT model suggestions' });
  await expect(openaiGroup).toBeVisible();
  for (const label of ['GPT-5.4 Mini', 'GPT-5.4', 'GPT-4.1', 'o4-mini']) {
    await expect(openaiGroup.getByRole('button', { name: label, exact: true })).toBeVisible();
  }
  await expect(openaiGroup.getByRole('button', { name: 'GPT-5.4 Mini', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  await openaiGroup.getByRole('button', { name: 'GPT-5.4', exact: true }).click();
  await expect(openaiModel).toHaveValue('gpt-5.4');
  await openaiCard.getByRole('button', { name: 'Use API key instead', exact: true }).click();
  await expect(openaiCard.locator('[data-oauth-pill="openai"]')).toHaveCount(0);
  await expect(openaiCard.getByLabel('OpenAI API key', { exact: true })).toBeVisible();
  expect(errors).toEqual([]);
});
