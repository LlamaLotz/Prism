import { test, expect } from '@playwright/test';

const appUrl = (effects: string) =>
  `/tests/notebook/app-harness.html?theme=gloss&mode=dark&view=editor&effects=${effects}`;

const boot = async (page: import('@playwright/test').Page, effects: string) => {
  await page.goto(appUrl(effects));
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await page.waitForTimeout(1200);
};

const effectState = (page: import('@playwright/test').Page) =>
  page.evaluate(() => {
    const root = document.documentElement;
    const app = document.querySelector<HTMLElement>('.liquid-gloss-app');
    const provider = document.querySelector<HTMLElement>('.glisse-theme-root');
    const buttons = Array.from(document.querySelectorAll<HTMLElement>('.lg-button'));
    const lensed = buttons.filter((button) =>
      (button.getAttribute('style') ?? '').includes('--lg-filter'),
    );
    return {
      effects: root.dataset.glossEffects,
      rootRefraction: root.getAttribute('data-glisse-refraction'),
      providerRefraction: provider?.getAttribute('data-glisse-refraction') ?? null,
      appBackdrop: app?.hasAttribute('data-glisse-backdrop') ?? false,
      lensed: lensed.length,
      buttonBackdrop: buttons[0] ? getComputedStyle(buttons[0]).backdropFilter : 'none',
    };
  });

test('balanced is the default and removes per-control lenses', async ({ page }) => {
  await boot(page, 'balanced');
  const state = await effectState(page);
  expect(state.effects).toBe('balanced');
  expect(state.rootRefraction).toBe('off');
  expect(state.providerRefraction).toBe('off');
  expect(state.appBackdrop).toBe(false);
  expect(state.lensed).toBe(0);
  expect(state.buttonBackdrop).toBe('none');
});

test('full restores live refraction', async ({ page }) => {
  await boot(page, 'full');
  const state = await effectState(page);
  expect(state.effects).toBe('full');
  expect(state.rootRefraction).toBeNull();
  expect(state.providerRefraction).toBeNull();
  expect(state.appBackdrop).toBe(true);
  expect(state.lensed).toBeGreaterThan(0);
});

test('off removes decorative backdrop blur', async ({ page }) => {
  await boot(page, 'off');
  const state = await effectState(page);
  expect(state.effects).toBe('off');
  expect(state.rootRefraction).toBe('off');
  expect(state.lensed).toBe(0);
  expect(state.buttonBackdrop).toBe('none');
  const blurred = await page.evaluate(() =>
    Array.from(document.querySelectorAll<HTMLElement>('.lg-glass'))
      .map((element) => getComputedStyle(element).backdropFilter)
      .filter((value) => value !== 'none'),
  );
  expect(blurred).toEqual([]);
});

test('appearance exposes and saves the gloss effects mode', async ({ page }) => {
  await page.goto('/tests/settings/harness.html?theme=gloss&mode=dark');
  const overlay = page.locator('.settings-page-overlay');
  await overlay.getByRole('button', { name: 'Appearance', exact: true }).click();
  await overlay.getByRole('button', { name: /Liquid Gloss/ }).click();
  const group = overlay.locator('[aria-label="Gloss effects"]');
  await expect(group).toBeVisible();
  await expect(group.getByRole('radio', { name: 'Balanced' })).toBeChecked();
  await group.getByRole('radio', { name: 'Off' }).click();
  await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
  await page.evaluate(() => {
    const fixture = (window as any).settingsFixture;
    fixture.resolve(fixture.calls[0]);
  });
  const call = await page.evaluate(() => (window as any).settingsFixture.calls[0]);
  expect(call.appearance.glossEffects).toBe('off');
});

test('settings segmented track is flat and notebook search has one ring', async ({ page }) => {
  await page.goto('/tests/settings/harness.html?theme=gloss&mode=light');
  const overlay = page.locator('.settings-page-overlay');
  await overlay.getByRole('button', { name: 'Appearance', exact: true }).click();
  await overlay.getByRole('button', { name: /Liquid Gloss/ }).click();
  await page.waitForTimeout(400);
  const track = overlay.locator('[aria-label="Background environment"] .lg-tab-bar-glass');
  await expect(track).toBeVisible();
  expect(await track.evaluate((element) => getComputedStyle(element).backgroundImage)).toBe('none');

  await page.goto('/tests/notebook/study-harness.html?theme=gloss&mode=light&library');
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
  const inner = page.locator('.notebook-search .lg-input input');
  await expect(inner).toBeVisible();
  const style = await inner.evaluate((element) => {
    const computed = getComputedStyle(element);
    return { border: computed.borderTopWidth, background: computed.backgroundColor };
  });
  expect(style.border).toBe('0px');
  expect(style.background).toBe('rgba(0, 0, 0, 0)');
});

test('color picker uses gradient glass sliders', async ({ page }) => {
  await page.goto('/tests/settings/harness.html?theme=gloss&mode=light');
  const overlay = page.locator('.settings-page-overlay');
  await overlay.getByRole('button', { name: 'Appearance', exact: true }).click();
  await overlay.getByRole('button', { name: /Liquid Gloss/ }).click();
  await page.locator('[title="Custom color"]').first().click();
  const picker = page.locator('.settings-palette-popover');
  await expect(picker).toBeVisible();
  const hue = picker.locator('.lg-slider.color-gradient-slider');
  await expect(hue).toBeVisible();
  const hueTrack = hue.locator('.lg-slider-track').first();
  expect(await hueTrack.evaluate((element) => getComputedStyle(element).backgroundImage)).toContain('linear-gradient');
  expect(await hue.locator('.lg-slider-fill').first().evaluate((element) => getComputedStyle(element).backgroundColor)).toBe('rgba(0, 0, 0, 0)');

  await picker.getByRole('button', { name: 'hsl', exact: true }).click();
  const lightness = picker.locator('.lg-slider.color-gradient-slider');
  await expect(lightness).toBeVisible();
  expect(await lightness.locator('.lg-slider-track').first().evaluate((element) => getComputedStyle(element).backgroundImage)).toContain('linear-gradient');
});
