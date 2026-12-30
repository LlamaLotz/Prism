import { expect, type Page } from '@playwright/test';

/**
 * Wait until a booted app-harness page is usable by a user.
 *
 * The shell mounts hidden and inert behind the splash as soon as boot is
 * ready, so `.sidebar` can be visible while nothing can be clicked or typed
 * yet. A user can act only after the splash is gone and the reveal has settled.
 */
export async function waitForAppRevealed(page: Page): Promise<void> {
  await expect(page.locator('.splash-screen-container')).toHaveCount(0, { timeout: 45000 });
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toHaveCount(1, { timeout: 45000 });
}
