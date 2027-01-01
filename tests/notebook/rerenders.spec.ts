import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

/** Counts component renders by name through the hook React offers its dev tools. */
async function countRenders(page: Page) {
  await page.addInitScript(() => {
    const counts: Record<string, number> = {};
    (window as any).__renders = counts;
    const visit = (fiber: any) => {
      const old = fiber.alternate;
      // Function, class, forwardRef and memo components that ran in this commit.
      if ([0, 1, 11, 15].includes(fiber.tag) && (!old || fiber.flags & 1)) {
        const name = fiber.type?.name || fiber.type?.render?.name;
        if (name) counts[name] = (counts[name] || 0) + 1;
      }
      if (old && fiber.child === old.child) return;
      for (let child = fiber.child; child; child = child.sibling) visit(child);
    };
    (window as any).__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
      supportsFiber: true, isDisabled: false, renderers: new Map(),
      inject() { return 1; }, checkDCE() {},
      onScheduleFiberRoot() {}, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {},
      onCommitFiberRoot(_: unknown, root: any) { visit(root.current); },
    };
  });
}

const reset = (page: Page) => page.evaluate(() => { for (const key in (window as any).__renders) delete (window as any).__renders[key]; });
const renders = (page: Page, name: string) => page.evaluate((key) => (window as any).__renders[key] ?? 0, name);

test('opening a folder and typing leave the rest of the app alone', async ({ page }) => {
  await countRenders(page);
  await page.goto('/tests/notebook/app-harness.html');
  await waitForAppRevealed(page);
  await page.waitForTimeout(2000);

  await reset(page);
  await page.locator('[data-folder-path="Research"]').first().click();
  await page.waitForTimeout(800);
  expect(await renders(page, 'Sidebar')).toBeGreaterThan(0);
  expect(await renders(page, 'TitleBar')).toBe(0);
  expect(await renders(page, 'StudyWorkspace')).toBe(0);

  await page.locator('[data-note-path="/vault/Loose.md"]').first().click();
  const editor = page.locator('.cm-content');
  await editor.click();
  await page.waitForTimeout(1500);
  await reset(page);
  await page.keyboard.type('the quick brown fox ', { delay: 100 });
  await page.waitForTimeout(800);
  expect(await renders(page, 'Editor')).toBeGreaterThan(0);
  // Once when the note first becomes unsaved, not once for every key.
  expect(await renders(page, 'App')).toBeLessThanOrEqual(4);
  expect(await renders(page, 'Sidebar')).toBeLessThanOrEqual(4);
  expect(await renders(page, 'Editor')).toBeLessThanOrEqual(28);
});
