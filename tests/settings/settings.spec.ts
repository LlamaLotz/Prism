import { expect, test } from '@playwright/test';

test('settings shows the app version', async ({ page }) => {
  await page.goto('/tests/settings/harness.html');
  await expect(page.getByText(/^Prism v\d+\.\d+\.\d+$/)).toBeVisible();
});

test('gloss settings use Glisse adapters without scrolling pill groups', async ({ page }) => {
  await page.goto('/tests/settings/harness.html?theme=gloss&mode=dark');
  const overlay = page.locator('.settings-page-overlay');
  await overlay.getByRole('button', { name: 'AI assistant', exact: true }).click();
  await expect(overlay.locator('[data-glisse-adapter="switch"] .lg-switch').first()).toBeVisible();
  await expect(overlay.locator('[data-glisse-adapter="slider"] .lg-slider').first()).toBeVisible();
  await overlay.getByRole('button', { name: 'Appearance', exact: true }).click();
  await expect(overlay.locator('[data-glisse-adapter="segmented"] .lg-segmented').first()).toBeVisible();
  const scrolling = await overlay.locator('.settings-segmented').evaluateAll((groups) =>
    groups.filter((group) => ['auto', 'scroll'].includes(getComputedStyle(group).overflowX)).length,
  );
  expect(scrolling).toBe(0);
});

for (const viewport of [
  { width: 1440, height: 960 },
  { width: 900, height: 700 },
  { width: 390, height: 760 },
]) {
  test(`gloss segmented groups stay inside their tracks at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.goto('/tests/settings/harness.html?theme=gloss&mode=dark');
    const overlay = page.locator('.settings-page-overlay');
    await overlay.getByRole('button', { name: 'Appearance', exact: true }).click();
    await overlay.getByRole('button', { name: /Liquid Gloss/ }).click();
    // Wait for Glisse's selection spring to settle (a fixed timeout flakes
    // under parallel load) by polling until every thumb sits inside its
    // selected tab before measuring the geometry. Glisse's idle rehearsal
    // briefly nests an inert, scaled understudy copy of a control inside the
    // real one; only real controls carry layout geometry.
    await expect.poll(
      () =>
        overlay.locator('.settings-segmented:not([inert])').evaluateAll((nodes) =>
          nodes.every((group) => {
            const thumb = group.querySelector<HTMLElement>('.lg-segmented-thumb')?.getBoundingClientRect();
            const selected = group.querySelector<HTMLElement>('.lg-tab[data-selected]')?.getBoundingClientRect();
            if (!thumb || !selected) return true;
            return thumb.left >= selected.left && thumb.right <= selected.right;
          }),
        ),
      { timeout: 10000, intervals: [100, 150, 200, 300] },
    ).toBe(true);
    await page.waitForTimeout(120);

    await overlay.locator('.settings-field-row').filter({ hasText: 'Gloss effects' }).screenshot({
      path: `output/playwright/settings-gloss-effects-${viewport.width}.png`,
    });
    await overlay.locator('.settings-field-row').filter({ hasText: 'Startup view' }).screenshot({
      path: `output/playwright/settings-startup-view-${viewport.width}.png`,
    });

    const groups = overlay.locator('.settings-segmented:not([inert])');
    await expect(groups.first()).toBeVisible();
    const geometry = await groups.evaluateAll((nodes) =>
      nodes.map((group) => {
        const track = group.getBoundingClientRect();
        const thumb = group.querySelector<HTMLElement>('.lg-segmented-thumb')?.getBoundingClientRect() ?? null;
        const tabs = Array.from(group.querySelectorAll<HTMLElement>('.lg-tab')).map((tab) => {
          const rect = tab.getBoundingClientRect();
          const label = tab.querySelector<HTMLElement>('.lg-tab-text');
          return {
            left: rect.left,
            right: rect.right,
            top: rect.top,
            bottom: rect.bottom,
            selected: tab.hasAttribute('data-selected'),
            labelOverflow: label ? label.scrollWidth > label.clientWidth + 1 : false,
          };
        });
        return {
          overflowX: getComputedStyle(group).overflowX,
          scrollWidth: group.scrollWidth,
          clientWidth: group.clientWidth,
          trackLeft: track.left,
          trackRight: track.right,
          trackTop: track.top,
          trackBottom: track.bottom,
          thumb: thumb ? { left: thumb.left, right: thumb.right, top: thumb.top, bottom: thumb.bottom } : null,
          tabs,
        };
      }),
    );

    for (const group of geometry) {
      expect(['auto', 'scroll']).not.toContain(group.overflowX);
      if (group.thumb) {
        expect(group.thumb.left).toBeGreaterThanOrEqual(group.trackLeft - 1);
        expect(group.thumb.right).toBeLessThanOrEqual(group.trackRight + 1);
        expect(group.thumb.top).toBeGreaterThanOrEqual(group.trackTop - 1);
        expect(group.thumb.bottom).toBeLessThanOrEqual(group.trackBottom + 1);
        const selected = group.tabs.find((tab) => tab.selected);
        if (selected) {
          expect(group.thumb.left).toBeGreaterThanOrEqual(selected.left);
          expect(group.thumb.right).toBeLessThanOrEqual(selected.right);
        }
      }
      for (const tab of group.tabs) {
        expect(tab.left).toBeGreaterThanOrEqual(group.trackLeft - 1);
        expect(tab.right).toBeLessThanOrEqual(group.trackRight + 1);
        expect(tab.top).toBeGreaterThanOrEqual(group.trackTop - 1);
        expect(tab.bottom).toBeLessThanOrEqual(group.trackBottom + 1);
        expect(tab.labelOverflow).toBe(false);
      }
    }

    await overlay.screenshot({ path: `output/playwright/settings-segmented-${viewport.width}.png` });
  });
}

test('non-gloss settings keep the native Prism controls', async ({ page }) => {
  for (const theme of ['industrial', 'glass']) {
    await page.goto(`/tests/settings/harness.html?theme=${theme}&mode=dark`);
    const overlay = page.locator('.settings-page-overlay');
    await overlay.getByRole('button', { name: 'AI assistant', exact: true }).click();
    await expect(overlay.locator('[data-glisse-control]')).toHaveCount(0);
  }
});

for (const action of ['Save', 'Save and close']) {
  test(`${action} awaits completion and prevents duplicate saves and closing`, async ({ page }) => {
    await page.goto('/tests/settings/harness.html');
    const input = page.getByPlaceholder('/path/to/your/notes');
    await input.fill('/draft-vault');
    await page.getByRole('button', { name: action, exact: true }).click();
    await expect(input).toBeDisabled();
    await expect(page.getByRole('button', { name: 'Cancel', exact: true })).toBeDisabled();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Saving…', exact: true })).toBeDisabled();
    expect(await page.evaluate(() => (window as any).settingsFixture.calls.length)).toBe(1);
    await page.evaluate(() => {
      const f = (window as any).settingsFixture;
      f.resolve({ ...f.calls[0], vaultPath: '/canonical-vault' });
    });
    if (action === 'Save') {
      await expect(input).toHaveValue('/canonical-vault');
      await expect(page.getByRole('button', { name: 'Saved', exact: true })).toBeVisible();
      await page.keyboard.press('Escape');
    }
    await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toHaveCount(0);
  });

  test(`${action} retains edits on failure and allows retry`, async ({ page }) => {
    await page.goto('/tests/settings/harness.html');
    const input = page.getByPlaceholder('/path/to/your/notes');
    await input.fill('/unsaved-vault');
    await page.getByRole('button', { name: action, exact: true }).click();
    await page.evaluate(() => (window as any).settingsFixture.reject(new Error('Disk unavailable')));
    await expect(page.getByRole('alert')).toContainText('Settings were not saved');
    await expect(input).toHaveValue('/unsaved-vault');
    await page.keyboard.press('Escape');
    await expect(page.getByRole('heading', { name: 'Unsaved changes', exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Keep editing', exact: true }).click();
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    await page.getByRole('button', { name: action, exact: true }).click();
    await page.evaluate(() => { const f = (window as any).settingsFixture; f.resolve(f.calls[1]); });
    await expect(page.getByRole('alert')).toHaveCount(0);
  });
}

test('Apply from the unsaved guard waits; committed warnings keep settings open', async ({ page }) => {
  await page.goto('/tests/settings/harness.html');
  const input = page.getByPlaceholder('/path/to/your/notes');
  await input.fill('/saved-vault');
  await page.keyboard.press('Escape');
  await page.getByRole('alertdialog').getByRole('button', { name: 'Save and close', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible();
  await page.evaluate(() => {
    const f = (window as any).settingsFixture;
    f.reject(new (window as any).SettingsApplyError('Restart Prism to repair semantic search.', f.calls[0]));
  });
  await expect(page.getByRole('alert')).toContainText('Settings were saved, but could not be fully applied');
  await expect(input).toHaveValue('/saved-vault');
  await expect(page.getByRole('button', { name: 'Saved', exact: true })).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(page.getByRole('heading', { name: 'Unsaved changes', exact: true })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toHaveCount(0);
});

test('an import engine this build does not contain cannot be chosen', async ({ page }) => {
  await page.addInitScript(() => {
    (window as any).__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
      transformCallback: () => 1,
      invoke: async (command: string) => command === 'get_ingestion_engine_status'
        ? { engine: 'python', rustAvailable: false }
        : command.includes('list') ? [] : null,
    };
  });
  await page.goto('/tests/settings/harness.html');
  const rust = page.getByLabel('Ingestion engine').locator('option[value="rust"]');
  await expect(rust).toBeDisabled();
  await expect(rust).toHaveText('Rust (not included in this version)');
});
