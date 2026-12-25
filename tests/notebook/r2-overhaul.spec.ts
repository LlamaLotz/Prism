import { test, expect, type Page } from '@playwright/test';

/**
 * Wave 1 frontend overhaul gates:
 *  - OpenRouter free-model chips + removal of Google sign-in.
 *  - Downloaded Qwen 3.5 as first-class Prism Local (picker + Settings).
 *  - Compact AI composer + unclipped full-height onboarding.
 *  - Bundled + custom typography picker.
 *  - Light, Dark & Pure Black palettes on both archetypes (no After Dark).
 *  - Bioluminescent cortical dust + HDR nodes + bloom 3D brain graph.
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

const openSettings = async (page: Page, section: string) => {
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 15000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: section, exact: true }).click();
  return overlay;
};

const saveSettings = async (overlay: ReturnType<Page['locator']>) => {
  await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
  await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible({ timeout: 10000 });
};

const latestSavedConfig = (page: Page, pick: string) =>
  page.evaluate((expression) => {
    const calls = (window as any).fixtureCalls.filter((call: any) => call.command === 'save_runtime_config');
    const config = calls.at(-1)?.args?.config;
    if (!config) return '';
    // Small expression evaluator for stable JSON snapshots in tests.
    const fn = new Function('config', `return ${expression};`);
    return JSON.stringify(fn(config));
  }, pick);

const rootFontToken = (page: Page, token: string) =>
  page.evaluate((name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim(), token);

// ---------------------------------------------------------------------------
// 1. OpenRouter free suggestions + no Google sign-in
// ---------------------------------------------------------------------------

test('OpenRouter onboarding removes Google sign-in and applies free-model chips', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&unconfigured&theme=industrial&mode=dark`);
  await waitSettled(page);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
  await expect(onboarding).toBeVisible();

  // Short first-run tabs, OpenRouter-only sign-in.
  await expect(onboarding.getByRole('tab', { name: 'OpenRouter', exact: true })).toHaveAttribute('aria-selected', 'true');
  await expect(onboarding.getByRole('tab', { name: 'API Key', exact: true })).toBeVisible();
  await expect(onboarding.getByRole('tab', { name: 'Local AI', exact: true })).toBeVisible();
  await expect(onboarding.getByRole('button', { name: 'Sign in with Google' })).toHaveCount(0);
  await expect(onboarding.getByRole('button', { name: 'Sign in with OpenRouter' })).toBeVisible();

  await onboarding.getByRole('button', { name: 'Sign in with OpenRouter' }).click();
  await expect(onboarding.getByText(/Connected as/)).toBeVisible();
  const chips = onboarding.getByRole('group', { name: 'OpenRouter free models' });
  await expect(chips).toBeVisible();
  for (const label of ['Auto Free', 'Nemotron 3.5 Super VL', 'Nemotron 3.5 Lightning', 'Gemma 4 31B', 'GLM 5.3']) {
    await expect(chips.getByRole('button', { name: label, exact: true })).toBeVisible();
  }
  await expect(chips.getByRole('button', { name: 'Auto Free', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => latestSavedConfig(page, 'config.omniRoute.model')).toBe(JSON.stringify('openrouter/free'));

  await chips.getByRole('button', { name: 'Gemma 4 31B', exact: true }).click();
  await expect.poll(() => latestSavedConfig(page, 'config.omniRoute.model')).toBe(JSON.stringify('google/gemma-4-31b-it:free'));
  await expect(chips.getByRole('button', { name: 'Gemma 4 31B', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(chips.getByRole('button', { name: 'Auto Free', exact: true })).toHaveAttribute('aria-pressed', 'false');

  await chips.getByRole('button', { name: 'Load live :free models' }).click();
  const liveModel = chips.getByRole('button', { name: 'DeepSeek R1 (Free)', exact: true });
  await expect(liveModel).toBeVisible();
  await liveModel.click();
  await expect.poll(() => latestSavedConfig(page, 'config.omniRoute.model')).toBe(JSON.stringify('deepseek/deepseek-r1:free'));
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 2. Downloaded Qwen 3.5 -> first-class Prism Local
// ---------------------------------------------------------------------------

test('Installed Qwen 3.5 is selectable as Prism Local in the model picker and Settings', async ({ page }) => {
  test.setTimeout(150000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&qwen-ready&theme=industrial&mode=dark`);
  await waitSettled(page);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });

  // AI Sidebar model picker lists the installed tier as Prism Local.
  const picker = assistant.getByRole('combobox', { name: 'Chat model' });
  await expect(picker).toBeVisible();
  await picker.click();
  const listbox = page.getByRole('listbox', { name: 'Chat model' });
  const localOption = listbox.getByRole('option').filter({ hasText: 'Qwen 3.5 9B (Local)' });
  await expect(localOption).toBeVisible();
  await expect(localOption).toContainText('Offline · Qwen 3.5');
  await expect(localOption).toContainText('Local');
  await localOption.click();
  await expect(picker).toContainText('Qwen 3.5 9B (Local)');

  const pickerSave = JSON.stringify({
    chat: 'prism-local:qwen3.5-9b',
    name: 'Qwen 3.5 9B (Local)',
    provider: 'prism-local',
    baseUrl: 'local://prism-qwen',
    model: 'qwen3.5-9b',
    authMode: 'local',
    capabilities: ['generation'],
  });
  await expect
    .poll(() =>
      latestSavedConfig(
        page,
        `(() => { const cfg = config; const entry = (cfg.models?.providers ?? []).find((p) => p.id === 'prism-local:qwen3.5-9b'); return { chat: cfg.models?.routes?.CHAT, name: entry?.name, provider: entry?.config?.provider, baseUrl: entry?.config?.baseUrl, model: entry?.config?.model, authMode: entry?.config?.authMode, capabilities: entry?.capabilities }; })()`,
      ),
    )
    .toBe(pickerSave);

  // Settings -> AI assistant: Prism Local provider shows a tier Model select
  // and hides API key / base URL fields.
  const overlay = await openSettings(page, 'AI assistant');
  await overlay.getByLabel('Provider', { exact: true }).selectOption({ label: 'Prism Local (Qwen 3.5)' });
  const modelSelect = overlay.locator('select[aria-label="Model"]');
  await expect(modelSelect).toBeVisible();
  await expect(modelSelect.locator('option', { hasText: 'Qwen 3.5 9B' })).toHaveCount(1);
  await expect(modelSelect).toHaveValue('qwen3.5-9b');
  await expect(overlay.locator('input[aria-label="API base URL"]')).toHaveCount(0);
  await expect(overlay.locator('input[aria-label="Prism Local (Qwen 3.5) API key"]')).toHaveCount(0);
  await expect(overlay.getByText('Runs offline through Prism Local (Qwen 3.5) — no API key or base URL needed.')).toBeVisible();

  await saveSettings(overlay);
  const settingsSave = JSON.stringify({
    provider: 'prism-local',
    baseUrl: 'local://prism-qwen',
    model: 'qwen3.5-9b',
    apiKey: '',
    authMode: 'local',
    name: 'Qwen 3.5 9B (Local)',
    capabilities: ['generation'],
  });
  await expect
    .poll(() =>
      latestSavedConfig(
        page,
        `(() => { const cfg = config; const entry = (cfg.models?.providers ?? []).find((p) => p.id === 'prism-local:qwen3.5-9b'); return { provider: cfg.omniRoute?.provider, baseUrl: cfg.omniRoute?.baseUrl, model: cfg.omniRoute?.model, apiKey: cfg.omniRoute?.apiKey, authMode: cfg.omniRoute?.authMode, name: entry?.name, capabilities: entry?.capabilities }; })()`,
      ),
    )
    .toBe(settingsSave);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 3. Compact composer + unclipped onboarding
// ---------------------------------------------------------------------------

test('AI composer stays compact and unconfigured onboarding never clips at 1100x640 or 390x720', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);

  // Compact composer in a configured chat.
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 45000 });
  const bar = assistant.locator('.prompt-bar');
  await expect(bar).toBeVisible();
  const composer = await bar.evaluate((el) => {
    const measure = (selector: string) => {
      const node = el.querySelector<HTMLElement>(selector);
      if (!node) return null;
      const rect = node.getBoundingClientRect();
      return { width: rect.width, height: rect.height };
    };
    return {
      height: el.getBoundingClientRect().height,
      send: measure('.prompt-bar__send'),
      trigger: measure('.model-picker__trigger'),
      textarea: measure('textarea'),
    };
  });
  expect(composer.height, 'empty composer height').toBeLessThanOrEqual(86);
  expect(composer.send?.width).toBeCloseTo(28, 0);
  expect(composer.send?.height).toBeCloseTo(28, 0);
  expect(composer.trigger?.height).toBeCloseTo(28, 0);
  expect(composer.textarea?.height ?? 0).toBeLessThanOrEqual(24);

  // Unconfigured onboarding must fit fully at desktop and phone widths.
  for (const viewport of [
    { width: 1100, height: 640 },
    { width: 390, height: 720 },
  ]) {
    await page.setViewportSize(viewport);
    await page.goto(`${appUrl}?view=editor&unconfigured&theme=gloss&mode=light`);
    await waitSettled(page);
    const assist = page.locator('.study-assistant');
    await expect(assist).toBeVisible({ timeout: 45000 });
    const onboarding = assist.getByRole('region', { name: 'AI provider setup' });
    await expect(onboarding).toBeVisible();
    const full = assist.locator('.study-chat__onboarding--full');
    await expect(full).toBeVisible();

    // Single scroll owner: the wrapper scrolls, the card itself does not.
    const scrollOwners = await full.evaluate((wrapper) => {
      const inner = wrapper.querySelector<HTMLElement>('.provider-onboarding')!;
      const wrapperStyle = getComputedStyle(wrapper);
      const innerStyle = getComputedStyle(inner);
      const panelStyle = getComputedStyle(inner.querySelector<HTMLElement>('.provider-onboarding__panel') ?? inner);
      const rect = wrapper.getBoundingClientRect();
      const pane = wrapper.closest<HTMLElement>('.study-assistant')!.getBoundingClientRect();
      return {
        wrapperOverflow: wrapperStyle.overflowY,
        panelOverflow: panelStyle.overflowY,
        innerOverflow: innerStyle.overflowY,
        wrapperScroll: wrapper.scrollWidth,
        wrapperClient: wrapper.clientWidth,
        innerScroll: inner.scrollWidth,
        innerClient: inner.clientWidth,
        fillsPane: rect.height >= pane.height - 140,
      };
    });
    expect(scrollOwners.wrapperOverflow).toBe('auto');
    expect(scrollOwners.innerOverflow).toBe('visible');
    expect(scrollOwners.panelOverflow).toBe('visible');
    expect(scrollOwners.wrapperScroll).toBeLessThanOrEqual(scrollOwners.wrapperClient + 1);
    expect(scrollOwners.innerScroll).toBeLessThanOrEqual(scrollOwners.innerClient + 1);
    expect(scrollOwners.fillsPane).toBe(true);

    await onboarding.getByRole('tab', { name: 'Local AI', exact: true }).click();
    const tabTops = await onboarding
      .locator('.provider-onboarding__tab')
      .evaluateAll((els) => els.map((el) => Math.round(el.getBoundingClientRect().top)));
    expect(new Set(tabTops).size, 'tabs stay on one row').toBe(1);

    await expect(onboarding.getByRole('radio', { name: /Qwen 3.5 4B/ })).toBeVisible();
    await expect(onboarding.getByRole('radio', { name: /Qwen 3.5 9B/ })).toBeVisible();
    await expect(onboarding.getByRole('radio', { name: /Qwen 3.5 35B-A3B/ })).toBeVisible();
    const download = onboarding.getByRole('button', { name: 'Download & Enable', exact: true });
    await expect(download).toBeEnabled();

    const targets = [
      onboarding.getByRole('radio', { name: /Qwen 3.5 4B/ }),
      onboarding.getByRole('radio', { name: /Qwen 3.5 9B/ }),
      onboarding.getByRole('radio', { name: /Qwen 3.5 35B-A3B/ }),
      onboarding.getByLabel('Also download vision projector (mmproj)'),
      download,
    ];
    for (const target of targets) {
      await target.scrollIntoViewIfNeeded();
      const report = await target.evaluate((el) => {
        const rect = el.getBoundingClientRect();
        const pane = el.closest('.study-assistant')!.getBoundingClientRect();
        return {
          width: rect.width,
          height: rect.height,
          inside:
            rect.left >= pane.left - 1 &&
            rect.right <= pane.right + 1 &&
            rect.top >= pane.top - 1 &&
            rect.bottom <= pane.bottom + 1,
          label: el.getAttribute('aria-label') || el.textContent?.trim() || '',
        };
      });
      expect(report.width, `${viewport.width}x${viewport.height} ${report.label} width`).toBeGreaterThan(1);
      expect(report.height, `${viewport.width}x${viewport.height} ${report.label} height`).toBeGreaterThan(1);
      expect(report.inside, `${viewport.width}x${viewport.height} ${report.label} clipped`).toBe(true);
    }
    const cardsFit = await onboarding
      .locator('.provider-onboarding__tier')
      .evaluateAll((els) => els.every((el) => el.scrollWidth <= el.clientWidth + 1));
    expect(cardsFit, 'tier cards fit their column').toBe(true);
  }
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 4. Typography: bundled fonts + custom font upload/delete
// ---------------------------------------------------------------------------

test('Settings -> Appearance switches fonts and manages a custom font face', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  const overlay = await openSettings(page, 'Appearance');
  await expect(overlay.locator('[data-settings-typography]')).toBeVisible();

  const uiSelect = overlay.getByLabel('App UI font', { exact: true });
  const editorSelect = overlay.getByLabel('Editor / Note font', { exact: true });
  const monoSelect = overlay.getByLabel('Code / Monospace font', { exact: true });
  await expect(uiSelect).toHaveValue('theme-default');
  await expect(editorSelect).toHaveValue('match-ui');
  await expect(monoSelect).toHaveValue('jetbrains-mono');

  await uiSelect.selectOption('faustina');
  await editorSelect.selectOption('fira-code');
  await monoSelect.selectOption('system-mono');
  const preview = overlay.getByRole('group', { name: 'Font preview' });
  await expect(preview.locator('strong')).toHaveCSS('font-family', /Faustina/);
  await expect(preview.locator('p')).toHaveCSS('font-family', /Fira Code/);

  await saveSettings(overlay);
  const savedFonts = JSON.stringify({ uiFont: 'faustina', editorFont: 'fira-code', monoFont: 'system-mono' });
  await expect
    .poll(() =>
      latestSavedConfig(
        page,
        `(() => { const a = config.appearance; return { uiFont: a?.uiFont, editorFont: a?.editorFont, monoFont: a?.monoFont }; })()`,
      ),
    )
    .toBe(savedFonts);
  await expect.poll(async () => (await rootFontToken(page, '--font-sans')).includes('Faustina')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-heading')).includes('Faustina')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-display')).includes('Faustina')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-editor')).includes('Fira Code')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-mono')).includes('ui-monospace')).toBe(true);

  // Returning UI font to Theme Default removes the inline overrides so the
  // Industrial archetype display/heading faces restore.
  await uiSelect.selectOption('theme-default');
  await saveSettings(overlay);
  await expect
    .poll(async () => {
      const sans = await rootFontToken(page, '--font-sans');
      return !sans.includes('Faustina') && sans.includes('Inter');
    })
    .toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-heading')).includes('Cal Sans')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-display')).includes('Michroma')).toBe(true);

  // Upload a mocked custom font and register it with the FontFace API.
  await overlay.getByRole('button', { name: 'Upload font (.ttf, .otf, .woff2)', exact: true }).click();
  const customList = overlay.getByRole('list', { name: 'Custom fonts' });
  await expect(customList).toBeVisible();
  await expect(customList).toContainText('Fixture Sans');
  await expect
    .poll(() =>
      page.evaluate(() => Array.from(document.fonts).some((face) => face.family.replace(/["']/g, '') === 'Fixture Sans')),
    )
    .toBe(true);

  await uiSelect.selectOption('custom:font_fixture1');
  await saveSettings(overlay);
  await expect.poll(async () => (await rootFontToken(page, '--font-sans')).includes('Fixture Sans')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-heading')).includes('Fixture Sans')).toBe(true);

  // Deleting resets the selector pointing at the removed font and unloads it.
  await overlay.getByRole('button', { name: 'Delete Fixture Sans', exact: true }).click();
  await expect(overlay.locator('.settings-custom-fonts')).toHaveCount(0);
  await expect(uiSelect).toHaveValue('theme-default');
  await saveSettings(overlay);
  await expect
    .poll(async () => {
      const sans = await rootFontToken(page, '--font-sans');
      return !sans.includes('Fixture Sans') && sans.includes('Inter');
    })
    .toBe(true);
  await expect
    .poll(() =>
      page.evaluate(() => Array.from(document.fonts).some((face) => face.family.replace(/["']/g, '') === 'Fixture Sans')),
    )
    .toBe(false);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 5. Light | Dark | Pure Black on both archetypes (After Dark removed)
// ---------------------------------------------------------------------------

const themeSnapshot = (page: Page) =>
  page.evaluate(() => {
    const rootStyle = getComputedStyle(document.documentElement);
    const read = (name: string) => rootStyle.getPropertyValue(name).trim();
    type RGBA = [number, number, number, number];
    const parse = (value: string): RGBA => {
      const hex = value.trim().match(/^#([0-9a-f]{6})$/i);
      if (hex) {
        const n = parseInt(hex[1], 16);
        return [(n >> 16) & 255, (n >> 8) & 255, n & 255, 1];
      }
      const rgb = value.match(/rgba?\(([^)]+)\)/i);
      if (rgb) {
        const parts = rgb[1].split(/[,\s/]+/).filter(Boolean).map(Number);
        return [parts[0], parts[1], parts[2], parts[3] ?? 1];
      }
      return [0, 0, 0, 1];
    };
    const lum = (color: RGBA) => {
      const channel = (v: number) => {
        const c = v / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      };
      return channel(color[0]) * 0.2126 + channel(color[1]) * 0.7152 + channel(color[2]) * 0.0722;
    };
    const ratio = (a: RGBA, b: RGBA) => {
      const la = lum(a);
      const lb = lum(b);
      return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
    };
    const app = document.querySelector<HTMLElement>('.liquid-gloss-app');
    const appBg = app ? getComputedStyle(app).backgroundColor : getComputedStyle(document.body).backgroundColor;
    const bodyStyle = getComputedStyle(document.body);
    const assistant = document.querySelector<HTMLElement>('.study-assistant');
    const assistantStyle = assistant ? getComputedStyle(assistant) : rootStyle;
    const title = document.querySelector<HTMLElement>('#settings-title');
    const titleColor = parse(title ? getComputedStyle(title).color : bodyStyle.color);
    const editor = document.querySelector<HTMLElement>('[data-region="editor"] .cm-editor');
    const base = parse(read('--color-base'));
    const panel = parse(read('--color-panel'));
    return {
      classes: Array.from(document.documentElement.classList),
      base: read('--color-base'),
      panel: read('--color-panel'),
      accentSecondary: read('--color-accent-secondary'),
      editorBg: editor ? getComputedStyle(editor).backgroundColor : '',
      slate950: read('--color-slate-950'),
      slate900: read('--color-slate-900'),
      slate800: read('--color-slate-800'),
      slate700: read('--color-slate-700'),
      slate400: read('--color-slate-400'),
      neutral800: read('--color-neutral-800'),
      neutral700: read('--color-neutral-700'),
      nbCanvas: assistantStyle.getPropertyValue('--nb-canvas').trim(),
      nbPanel: assistantStyle.getPropertyValue('--nb-panel').trim(),
      appBg,
      baseContrast: ratio(titleColor, base),
      panelContrast: ratio(titleColor, panel),
      bodyContrast: ratio(parse(bodyStyle.color), base),
    };
  });

const expectAchromatic = (value: string) => {
  const match = /^#([0-9a-f]{6})$/i.exec(value.trim());
  expect(match, `${value} should be an opaque hex`).not.toBeNull();
  const hex = match![1];
  expect(hex.slice(0, 2).toLowerCase()).toBe(hex.slice(2, 4).toLowerCase());
  expect(hex.slice(2, 4).toLowerCase()).toBe(hex.slice(4, 6).toLowerCase());
};

for (const theme of ['industrial', 'gloss'] as const) {
  test(`Light, Dark and Pure Black palettes render in ${theme} with >= 4.5:1 text contrast`, async ({ page }) => {
    test.setTimeout(150000);
    const errors = collectErrors(page);
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(`${appUrl}?view=editor&theme=${theme}&mode=dark`);
    await waitSettled(page);
    // Open a note so the CodeMirror surface follows the palette too.
    await page.locator('[data-note-path="/vault/Loose.md"]').click();
    await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible({ timeout: 45000 });
    const overlay = await openSettings(page, 'Appearance');
    const scheme = overlay.locator('.settings-segmented[aria-label="Color Scheme"]');
    const pickScheme = async (label: string) => {
      const option =
        theme === 'gloss'
          ? scheme.getByRole('radio', { name: label, exact: true })
          : scheme.getByRole('button', { name: label, exact: true });
      await option.click();
    };

    // Only Light | Dark | Pure Black — After Dark is retired.
    await expect(overlay.getByText('After Dark', { exact: false })).toHaveCount(0);
    if (theme === 'gloss') {
      await expect(scheme.getByRole('radio')).toHaveCount(3);
      await expect(scheme.getByRole('radio', { name: 'Light', exact: true })).toBeVisible();
      await expect(scheme.getByRole('radio', { name: 'Dark', exact: true })).toBeVisible();
      await expect(scheme.getByRole('radio', { name: 'Pure Black', exact: true })).toBeVisible();
    } else {
      await expect(scheme.getByRole('button')).toHaveCount(3);
      await expect(scheme.getByRole('button', { name: 'Light', exact: true })).toBeVisible();
      await expect(scheme.getByRole('button', { name: 'Dark', exact: true })).toBeVisible();
      await expect(scheme.getByRole('button', { name: 'Pure Black', exact: true })).toBeVisible();
    }
    await expect(overlay.getByText('Pure Black uses a true OLED #000 canvas.', { exact: true })).toBeVisible();

    // ---- Pure Black: true OLED #000000 canvas ----
    await pickScheme('Pure Black');
    await saveSettings(overlay);
    await expect
      .poll(() =>
        page.evaluate(() => {
          const list = document.documentElement.classList;
          return list.contains('dark-pure-black') && !list.contains('dark-after-dark');
        }),
      )
      .toBe(true);
    const pureBlack = await themeSnapshot(page);
    expect(pureBlack.classes).toContain('mode-dark');
    expect(pureBlack.classes).toContain('dark-pure-black');
    expect(pureBlack.classes).not.toContain('dark-after-dark');
    expect(pureBlack.base).toBe('#000000');
    expect(pureBlack.panel).toBe('#000000');
    expect(pureBlack.editorBg).toBe('rgb(0, 0, 0)');
    expect(pureBlack.slate950).toBe('#000000');
    expect(pureBlack.slate900).toBe('#050505');
    expect(pureBlack.slate800).toBe('#121212');
    expect(pureBlack.slate700).toBe('#262626');
    expect(pureBlack.neutral700).toBe('#262626');
    expect(pureBlack.nbCanvas).toBe('#000000');
    expect(pureBlack.appBg).toBe('rgb(0, 0, 0)');
    if (theme === 'gloss') {
      expect(/^rgba?\(0[ ,]+0[ ,]+0/.test(pureBlack.nbPanel), pureBlack.nbPanel).toBe(true);
    } else {
      expect(pureBlack.nbPanel).toBe('#000000');
    }
    expect(pureBlack.baseContrast).toBeGreaterThanOrEqual(4.5);
    expect(pureBlack.panelContrast).toBeGreaterThanOrEqual(4.5);
    expect(pureBlack.bodyContrast).toBeGreaterThanOrEqual(4.5);
    for (const token of [pureBlack.slate950, pureBlack.slate900, pureBlack.slate800, pureBlack.slate700, pureBlack.slate400, pureBlack.neutral700]) {
      expectAchromatic(token);
    }

    // ---- Dark: the archetype's own dark palette (no monochrome variant) ----
    await pickScheme('Dark');
    await saveSettings(overlay);
    await expect
      .poll(() =>
        page.evaluate(() => {
          const list = document.documentElement.classList;
          return list.contains('mode-dark') && !list.contains('dark-pure-black') && !list.contains('dark-after-dark');
        }),
      )
      .toBe(true);
    const dark = await themeSnapshot(page);
    expect(dark.base).toBe(theme === 'gloss' ? '#121212' : '#121214');
    expect(dark.classes).not.toContain('dark-after-dark');
    expect(dark.baseContrast).toBeGreaterThanOrEqual(4.5);
    expect(dark.panelContrast).toBeGreaterThanOrEqual(4.5);
    expect(dark.bodyContrast).toBeGreaterThanOrEqual(4.5);
    if (theme === 'industrial') {
      expect(dark.editorBg).toBe('rgb(18, 18, 20)');
      expect(dark.nbCanvas).toBe('#0f1216');
    }

    // ---- Light: light mode clears any dark variant ----
    await pickScheme('Light');
    await saveSettings(overlay);
    await expect
      .poll(() =>
        page.evaluate(() => {
          const list = document.documentElement.classList;
          return list.contains('mode-light') && !list.contains('mode-dark') && !list.contains('dark-pure-black');
        }),
      )
      .toBe(true);
    const light = await themeSnapshot(page);
    expect(light.base).toBe(theme === 'gloss' ? '#e7e8eb' : '#EAEBED');
    expect(light.baseContrast).toBeGreaterThanOrEqual(4.5);
    expect(light.bodyContrast).toBeGreaterThanOrEqual(4.5);
    expect(errors).toEqual([]);
  });
}

// ---------------------------------------------------------------------------
// 6. Bioluminescent cortical dust + HDR nodes + bloom 3D brain graph
// ---------------------------------------------------------------------------

test('brain geometry provides 16k faded cortical dust, web threads and HDR note/folder/topic hubs', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  const result = await page.evaluate(async () => {
    const mod = await import('/src/components/graph/brainGeometry.ts');
    const scaffold = mod.generateBrainScaffold();
    let finite = true;
    let minScale = Infinity;
    let maxScale = -Infinity;
    for (let i = 0; i < scaffold.count; i += 1) {
      const scale = scaffold.scales[i];
      const random = scaffold.randoms[i];
      if (!Number.isFinite(scale) || !Number.isFinite(random)) finite = false;
      minScale = Math.min(minScale, scale);
      maxScale = Math.max(maxScale, scale);
    }
    const threads = mod.buildCortexWebThreads(scaffold);
    let threadFinite = threads.length > 0 && threads.length % 6 === 0;
    for (let i = 0; i < threads.length; i += 1) {
      if (!Number.isFinite(threads[i])) threadFinite = false;
    }

    const nodes = [
      { id: 'Research/Alpha.md', title: 'Alpha', kind: 'note', exists: true, linksCount: 2 },
      { id: 'Research/Beta.md', title: 'Beta', kind: 'note', exists: true, linksCount: 1 },
      { id: 'Loose.md', title: 'Loose', kind: 'note', exists: true, linksCount: 1 },
      { id: 'folder:Research', title: '📁 Research', kind: 'folder', folderPath: 'Research', exists: true, linksCount: 2 },
      { id: 'topic:alpha', title: '@alpha', kind: 'topic', tag: 'alpha', exists: true, linksCount: 2 },
    ];
    const links = [
      { source: 'Research/Alpha.md', target: 'Research/Beta.md', kind: 'link' },
      { source: 'topic:alpha', target: 'Research/Alpha.md', kind: 'topic' },
      { source: 'topic:alpha', target: 'Loose.md', kind: 'topic' },
      { source: 'folder:Research', target: 'Research/Alpha.md', kind: 'contains' },
    ];
    const placement = mod.placeNotesInBrain(nodes, links, { nodeColor: '#38BDF8', scaffold });
    const byId = (id: string) => placement.indexById.get(id)!;
    const pos = (id: string) => {
      const i = byId(id);
      return [placement.positions[i * 3], placement.positions[i * 3 + 1], placement.positions[i * 3 + 2]];
    };
    const color = (id: string) => {
      const i = byId(id);
      return [placement.colors[i * 3], placement.colors[i * 3 + 1], placement.colors[i * 3 + 2]];
    };
    const dist = (a: number[], b: number[]) =>
      Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    const alpha = pos('Research/Alpha.md');
    const beta = pos('Research/Beta.md');
    const loose = pos('Loose.md');
    const folder = pos('folder:Research');
    const topic = pos('topic:alpha');
    const folderCentroid = [(alpha[0] + beta[0]) / 2, (alpha[1] + beta[1]) / 2, (alpha[2] + beta[2]) / 2];
    // The @topic hub anchors beside the notes it tags (its topic links).
    const topicCentroid = [(alpha[0] + loose[0]) / 2, (alpha[1] + loose[1]) / 2, (alpha[2] + loose[2]) / 2];
    return {
      count: scaffold.count,
      finite,
      minScale,
      maxScale,
      threadCount: threads.length / 6,
      threadFinite,
      hdr: {
        note: placement.hdr[byId('Research/Alpha.md')],
        folder: placement.hdr[byId('folder:Research')],
        topic: placement.hdr[byId('topic:alpha')],
      },
      folderColor: color('folder:Research'),
      topicColor: color('topic:alpha'),
      noteColor: color('Research/Alpha.md'),
      folderDistance: dist(folder, folderCentroid),
      topicDistance: dist(topic, topicCentroid),
    };
  });

  expect(result.count).toBe(16000 + 860 + 360 + 220);
  expect(result.finite).toBe(true);
  expect(result.minScale).toBeGreaterThanOrEqual(0.45);
  expect(result.maxScale).toBeLessThanOrEqual(1.05);
  expect(result.threadFinite).toBe(true);
  expect(result.threadCount).toBeGreaterThan(100);
  expect(result.hdr.note).toBeGreaterThan(1.25);
  expect(result.hdr.folder).toBeGreaterThan(result.hdr.note);
  expect(result.hdr.topic).toBeGreaterThan(result.hdr.note);
  // Folder hub = vivid violet/indigo; topic hub = vivid emerald/cyan.
  expect(result.folderColor[2]).toBeGreaterThan(0.9);
  expect(result.folderColor[0]).toBeGreaterThan(0.5);
  expect(result.topicColor[1]).toBeGreaterThan(0.75);
  expect(result.topicColor[2]).toBeGreaterThan(0.7);
  // Hubs are offset clearly off their cluster centroid / linked-note centroid
  // so every folder/topic star is distinct and its tract arcs stay legible.
  expect(result.folderDistance).toBeGreaterThanOrEqual(0.18);
  expect(result.topicDistance).toBeGreaterThanOrEqual(0.18);
  // Notes keep a vivid domain color distinct from the neutral dust.
  expect(Math.max(...result.noteColor) - Math.min(...result.noteColor)).toBeGreaterThan(0.3);
  expect(errors).toEqual([]);
});

const BRAIN_MODES: Array<{
  name: string;
  theme: 'industrial' | 'gloss';
  mode: 'dark' | 'light';
  variant: 'default' | 'pure-black';
  bg: string;
}> = [
  { name: 'Industrial Default Dark', theme: 'industrial', mode: 'dark', variant: 'default', bg: 'rgb(3, 4, 8)' },
  { name: 'Industrial Pure Black', theme: 'industrial', mode: 'dark', variant: 'pure-black', bg: 'rgb(0, 0, 0)' },
  { name: 'Gloss Default Dark', theme: 'gloss', mode: 'dark', variant: 'default', bg: 'rgb(3, 4, 8)' },
  { name: 'Gloss Pure Black', theme: 'gloss', mode: 'dark', variant: 'pure-black', bg: 'rgb(0, 0, 0)' },
  { name: 'Gloss Light', theme: 'gloss', mode: 'light', variant: 'default', bg: 'rgb(238, 240, 243)' },
];

for (const config of BRAIN_MODES) {
  test(`3D brain graph mounts with bloom pipeline and zero errors in ${config.name}`, async ({ page }) => {
    test.setTimeout(150000);
    const errors = collectErrors(page);
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.addInitScript(() => {
      try {
        localStorage.setItem('prism_graph_mode', '3d');
        localStorage.setItem('prism_graph_topics', 'true');
      } catch {
        /* ignore */
      }
    });
    await page.goto(
      `${appUrl}?view=graph&theme=${config.theme}&mode=${config.mode}&variant=${config.variant}&graph3d=brain&braindisplay=living`,
    );
    await waitSettled(page);
    const host = page.locator('[data-brain-graph]');
    await expect(host).toBeVisible({ timeout: 30000 });
    await expect(host).toHaveAttribute('data-brain-display', 'living');
    const canvas = host.locator('canvas');
    await expect(canvas).toBeVisible({ timeout: 15000 });
    await expect
      .poll(() => canvas.evaluate((el) => el.width > 10 && el.height > 10), { timeout: 20000 })
      .toBe(true);
    expect(await host.evaluate((el) => getComputedStyle(el).backgroundColor)).toBe(config.bg);
    // HUD-free canvas + 3D graph style selected in Settings -> Graph.
    await expect(host.locator('button, [data-brain-hud], [data-brain-stat]')).toHaveCount(0);
    // Let bloom/frames run for a few RAFs.
    await page.waitForTimeout(500);
    const framing = await page.evaluate(() => ({
      dark: document.documentElement.classList.contains('mode-dark'),
      afterDark: document.documentElement.classList.contains('dark-after-dark'),
      pureBlack: document.documentElement.classList.contains('dark-pure-black'),
    }));
    expect(framing.dark).toBe(config.mode === 'dark');
    expect(framing.afterDark).toBe(false);
    expect(framing.pureBlack).toBe(config.mode === 'dark' && config.variant === 'pure-black');
    expect(errors).toEqual([]);
  });
}
