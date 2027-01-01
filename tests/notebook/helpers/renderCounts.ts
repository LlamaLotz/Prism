import type { Page } from '@playwright/test';

/** Counts component renders by name through the hook React offers its dev tools. */
export async function countRenders(page: Page) {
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

export const resetRenders = (page: Page) => page.evaluate(() => { for (const key in (window as any).__renders) delete (window as any).__renders[key]; });
export const renders = (page: Page, name: string) => page.evaluate((key) => (window as any).__renders[key] ?? 0, name);

