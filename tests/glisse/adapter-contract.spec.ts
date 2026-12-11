import { expect, test } from '@playwright/test';

const adapters = [
  ['button', 'contract-button'],
  ['switch', 'contract-switch'],
  ['segmented', 'contract-segmented'],
  ['select', 'contract-select'],
  ['radio-group', 'contract-radio'],
  ['slider', 'contract-slider'],
  ['stepper', 'contract-stepper'],
  ['input', 'contract-input'],
  ['search-field', 'contract-search'],
  ['menu', 'contract-menu'],
  ['modal', 'contract-modal'],
  ['toolbar', 'contract-toolbar'],
  ['progress', 'contract-progress'],
  ['spinner', 'contract-spinner'],
  ['glass', 'contract-glass'],
] as const;

test('Prism classes land on the real Glisse control, not the adapter root', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/glisse/harness.html?theme=gloss&mode=dark&contract=1');
  await expect(page.locator('.harness-stage')).toBeVisible({ timeout: 30000 });
  await page.evaluate(() => document.fonts?.ready);

  for (const [adapter, contractClass] of adapters) {
    const result = await page.evaluate(({ adapter, contractClass }) => {
      const inner = document.querySelector<HTMLElement>(`.${contractClass}`);
      const root =
        inner?.closest<HTMLElement>(`[data-glisse-adapter="${adapter}"]`) ??
        document.querySelector<HTMLElement>(`[data-glisse-adapter="${adapter}"]`);
      if (!root) return { missing: true } as const;
      return {
        missing: false,
        rootHasClass: root.classList.contains(contractClass),
        rootDisplay: getComputedStyle(root).display,
        innerClass: inner?.className ?? null,
        innerHasLgClass: !!inner && /(^|\s)lg-/.test(inner.className),
        innerInRoot: !!inner && root.contains(inner),
      } as const;
    }, { adapter, contractClass });

    expect(result.missing, `${adapter} adapter root should exist`).toBe(false);
    if (result.missing) continue;
    expect(result.rootHasClass, `${adapter} must not keep the Prism class on the adapter root`).toBe(false);
    expect(result.rootDisplay, `${adapter} adapter root should stay layout-neutral`).toBe('contents');
    expect(result.innerClass, `${adapter} Prism class should land on a real Glisse control`).toContain(contractClass);
    expect(result.innerHasLgClass, `${adapter} target should be a .lg-* control`).toBe(true);
    if (adapter !== 'modal') {
      expect(result.innerInRoot, `${adapter} control should live inside its adapter root`).toBe(true);
    }
  }

  expect(errors).toEqual([]);
});
