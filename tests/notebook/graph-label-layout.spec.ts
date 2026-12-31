import { test, expect } from '@playwright/test';

// Reading a label's size after the DOM changed makes the browser lay the whole
// graph out again. Sizes must all be read before anything is written.
test('label sizes are read in one pass, not between writes', async ({ page }) => {
  await page.addInitScript(() => {
    const layout = { dirty: true, forced: 0, reads: 0 };
    (window as any).fixtureLayout = layout;
    const after = (proto: any, method: string, run: () => void) => {
      const original = proto[method];
      proto[method] = function (...args: unknown[]) {
        run();
        return original.apply(this, args);
      };
    };
    for (const method of ['setAttribute', 'setAttributeNS']) after(Element.prototype, method, () => { layout.dirty = true; });
    for (const method of ['appendChild', 'insertBefore']) after(Node.prototype, method, () => { layout.dirty = true; });
    after(SVGTextContentElement.prototype, 'getComputedTextLength', () => {
      layout.reads += 1;
      if (layout.dirty) layout.forced += 1;
      layout.dirty = false;
    });
  });
  await page.goto('/tests/notebook/graph-harness.html?nodes=200');
  await expect(page.locator('.node-label-bg')).toHaveCount(200);
  const { reads, forced } = await page.evaluate(() => (window as any).fixtureLayout);
  expect(reads).toBeGreaterThanOrEqual(200);
  // One per drawing of the graph, however many labels it has.
  expect(forced).toBeLessThanOrEqual(reads / 200);
});
