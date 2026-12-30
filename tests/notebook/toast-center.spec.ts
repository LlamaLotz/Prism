import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

test.setTimeout(120000);

const boot = async (page: Page) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=dark');
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible({ timeout: 45000 });
  return errors;
};

const showToast = async (page: Page, code: string) => {
  await page.evaluate(async (body) => {
    const { toast } = await import('/src/services/toast.ts');
    // eslint-disable-next-line no-new-func
    new Function('toast', body)(toast);
  }, code);
};

test('toasts stack bottom-right without pushing layout, dedupe, actions and overflow work', async ({ page }) => {
  const errors = await boot(page);
  const editor = page.locator('[data-region="editor"]');
  const sidebar = page.locator('.sidebar');
  const editorBefore = await editor.boundingBox();
  const sidebarBefore = await sidebar.boundingBox();

  await showToast(
    page,
    `
      toast.dismissAll();
      toast.success('Imported 2 notes.', {
        key: 'import',
        action: {
          label: 'Undo',
          onClick: () => { window.__undoCalls = (window.__undoCalls || 0) + 1; },
        },
      });
      toast.error('Disk unavailable', { key: 'disk' });
      toast.error('Disk full', { key: 'disk' });
    `,
  );

  // Repeated keyed errors update in place instead of stacking.
  await expect(page.locator('.toast')).toHaveCount(2);
  await expect(page.locator('.toast--error')).toContainText('Disk full');
  await expect(page.locator('.toast--error')).toHaveAttribute('role', 'alert');
  await expect(page.getByRole('button', { name: 'Undo', exact: true })).toBeVisible();

  // Fixed overlay never reflows or replaces the workspace layout.
  for (const [before, after, label] of [
    [editorBefore, await editor.boundingBox(), 'editor'],
    [sidebarBefore, await sidebar.boundingBox(), 'sidebar'],
  ] as const) {
    expect(before && after, label).toBeTruthy();
    for (const key of ['x', 'y', 'width', 'height'] as const) {
      expect(Math.abs(after![key] - before![key]), `${label}.${key}`).toBeLessThanOrEqual(2);
    }
  }

  const metrics = await page.evaluate(() => {
    const center = document.querySelector('.toast-center') as HTMLElement;
    const toast = document.querySelector('.toast') as HTMLElement;
    const rect = center.getBoundingClientRect();
    return {
      position: getComputedStyle(center).position,
      zIndex: Number(getComputedStyle(center).zIndex),
      centerPointer: getComputedStyle(center).pointerEvents,
      toastPointer: getComputedStyle(toast).pointerEvents,
      right: innerWidth - rect.right,
      bottom: innerHeight - rect.bottom,
      width: rect.width,
      viewportWidth: innerWidth,
      height: rect.height,
    };
  });
  expect(metrics.position).toBe('fixed');
  expect(metrics.zIndex).toBeGreaterThanOrEqual(900);
  expect(metrics.centerPointer).toBe('none');
  expect(metrics.toastPointer).toBe('auto');
  expect(metrics.right).toBeGreaterThanOrEqual(14);
  expect(metrics.right).toBeLessThanOrEqual(18);
  expect(metrics.width).toBeLessThanOrEqual(380);
  // The base anchor is bottom-right 16px; when the ingestion log badge/window
  // is visible the stack lifts/shifts so the two never overlap.
  const ingestion = await page.evaluate(() => {
    const node =
      document.querySelector<HTMLElement>('.ingestion-log-panel') ??
      document.querySelector<HTMLElement>('button[title="Open ingestion log (drag to move)"]');
    const rect = node?.getBoundingClientRect();
    return {
      state: document.documentElement.dataset.ingestionLog ?? null,
      rect: rect
        ? { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom }
        : null,
    };
  });
  if (ingestion.rect) {
    const centerBox = await page.locator('.toast-center').boundingBox();
    const overlaps = !(
      centerBox!.x + centerBox!.width <= ingestion.rect.left ||
      ingestion.rect.right <= centerBox!.x ||
      centerBox!.y + centerBox!.height <= ingestion.rect.top ||
      ingestion.rect.bottom <= centerBox!.y
    );
    expect(overlaps, `toast center overlaps ${ingestion.state}`).toBe(false);
  } else {
    expect(metrics.bottom).toBeGreaterThanOrEqual(14);
    expect(metrics.bottom).toBeLessThanOrEqual(18);
  }

  // Underlying sidebar/editor remain clickable while a toast is visible.
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(editor.locator('.cm-content')).toBeVisible();

  // Action feedback runs the callback and dismisses the toast.
  await page.locator('.toast').filter({ hasText: 'Imported 2 notes.' }).getByRole('button', { name: 'Undo', exact: true }).click();
  await expect(page.locator('.toast').filter({ hasText: 'Imported 2 notes.' })).toHaveCount(0);
  expect(await page.evaluate(() => (window as any).__undoCalls)).toBe(1);

  // Overflow collapses to 4 visible toasts + "+N more / Clear all".
  await showToast(
    page,
    `
      toast.dismissAll();
      for (let i = 1; i <= 6; i += 1) toast.info('Notice ' + i, { key: 'n' + i, durationMs: 0 });
    `,
  );
  await expect(page.locator('.toast')).toHaveCount(4);
  await expect(page.locator('[data-toast-overflow]')).toContainText('+2 more');
  await expect(page.locator('[data-toast-overflow]').getByRole('button', { name: 'Clear all' })).toBeVisible();
  await page.locator('[data-toast-overflow]').getByRole('button', { name: 'Clear all' }).click();
  await expect(page.locator('.toast')).toHaveCount(0);

  // Error toasts stay until dismissed via the close control.
  await showToast(page, `toast.error('Persistent failure', { key: 'persistent' });`);
  await page.waitForTimeout(600);
  await expect(page.locator('.toast--error')).toBeVisible();
  await page.getByRole('button', { name: 'Dismiss notification' }).click();
  await expect(page.locator('.toast')).toHaveCount(0);

  // Desktop settings footer stays clear of the stack.
  // The app-harness startup logs an extractor error which shows the
  // ingredient log badge over the Settings footer; close it to inspect the
  // toast/settings interaction cleanly.
  const closeLog = page.locator('button[title="Open ingestion log (drag to move)"] [title="Close (hide window)"]');
  if (await closeLog.count()) {
    await closeLog.click();
    await expect(page.locator('html')).not.toHaveAttribute('data-ingestion-log', /.+/);
  }
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible();
  await showToast(page, `toast.error('Settings context error', { key: 'settings-ctx' });`);
  const toastBox = await page.locator('.toast').boundingBox();
  const saveBar = await overlay.locator('.settings-savebar').boundingBox();
  expect(toastBox && saveBar).toBeTruthy();
  expect(toastBox!.y + toastBox!.height).toBeLessThanOrEqual(saveBar!.y + 1);
  await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
  await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible();
  expect(errors).toEqual([]);
});

test('info/success auto-dismiss after 5s while hover/focus pauses the timer', async ({ page }) => {
  const errors = await boot(page);

  // Explicit short duration for a deterministic pause/resume check.
  await showToast(page, `toast.info('Paused notice', { key: 'paused', durationMs: 1500 });`);
  const toast = page.locator('.toast').filter({ hasText: 'Paused notice' });
  await toast.hover();
  await page.waitForTimeout(900);
  await expect(toast).toBeVisible();
  await page.mouse.move(8, 8);
  await expect(toast).toHaveCount(0, { timeout: 4000 });

  // Keyboard focus also holds an auto-dismiss toast open.
  await showToast(
    page,
    `toast.info('Focus notice', { key: 'focused', durationMs: 1500, action: { label: 'Open', onClick: () => {} } });`,
  );
  const focusToast = page.locator('.toast').filter({ hasText: 'Focus notice' });
  await focusToast.getByRole('button', { name: 'Open', exact: true }).focus();
  await page.waitForTimeout(800);
  await expect(focusToast).toBeVisible();
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await expect(focusToast).toHaveCount(0, { timeout: 4000 });

  // Default info toast is still visible at 3s and auto-dismisses before ~6s.
  await showToast(page, `toast.info('Default duration', { key: 'default-duration' });`);
  await expect(page.locator('.toast').filter({ hasText: 'Default duration' })).toBeVisible();
  await page.waitForTimeout(3000);
  await expect(page.locator('.toast').filter({ hasText: 'Default duration' })).toBeVisible();
  await expect(page.locator('.toast').filter({ hasText: 'Default duration' })).toHaveCount(0, { timeout: 3500 });

  expect(errors).toEqual([]);
});
