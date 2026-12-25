import { test, expect } from '@playwright/test';

const LONG_TAG = 'a-really-long-topic-tag-that-should-truncate-inside-its-pill-without-overflowing-into-count';

test('Topics @tag pills ellipsis long labels inside their border and keep compact icon-only actions', async ({ page }) => {
  test.setTimeout(120000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.goto('/tests/notebook/app-harness.html?view=topics&longtopics');
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
  const region = page.locator('[data-region="topics"]');
  await expect(region).toBeVisible({ timeout: 45000 });

  const longGroup = region.locator('.topics-group').filter({ hasText: LONG_TAG });
  const shortGroup = region.locator('.topics-group').filter({ hasText: '@research' });
  await expect(longGroup).toBeVisible();
  await expect(shortGroup).toBeVisible();

  const inspect = async (group: typeof longGroup) =>
    group.evaluate((groupEl) => {
      const row = groupEl.querySelector<HTMLElement>('.topics-group-row')!;
      const toggle = groupEl.querySelector<HTMLElement>('.topics-group-toggle')!;
      const tag = groupEl.querySelector<HTMLElement>('.topics-tag')!;
      const text = groupEl.querySelector<HTMLElement>('.topics-tag__text')!;
      const count = groupEl.querySelector<HTMLElement>('.topics-count')!;
      const actions = Array.from(groupEl.querySelectorAll<HTMLElement>('.topics-group-action'));
      const box = (el: Element) => {
        const r = el.getBoundingClientRect();
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height };
      };
      const style = getComputedStyle(text);
      return {
        title: tag.getAttribute('title'),
        tagText: text.textContent,
        row: box(row),
        toggle: box(toggle),
        tag: box(tag),
        text: box(text),
        count: box(count),
        textScrollWidth: text.scrollWidth,
        textClientWidth: text.clientWidth,
        overflow: style.overflow,
        textOverflow: style.textOverflow,
        whiteSpace: style.whiteSpace,
        actions: actions.map((el) => ({
          ariaLabel: el.getAttribute('aria-label'),
          text: (el.textContent ?? '').trim(),
          ...box(el),
        })),
        rowScrollWidth: row.scrollWidth,
        rowClientWidth: row.clientWidth,
      };
    });

  const long = await inspect(longGroup);
  expect(long.title).toBe(`@${LONG_TAG}`);
  expect(long.tagText).toBe(`@${LONG_TAG}`);
  expect(long.overflow).toBe('hidden');
  expect(long.textOverflow).toBe('ellipsis');
  expect(long.whiteSpace).toBe('nowrap');
  // The long label actually truncates and never bleeds outside its pill border.
  expect(long.textScrollWidth).toBeGreaterThan(long.textClientWidth);
  expect(long.text.left).toBeGreaterThanOrEqual(long.tag.left - 0.5);
  expect(long.text.right).toBeLessThanOrEqual(long.tag.right + 0.5);
  expect(long.tag.right).toBeLessThanOrEqual(long.count.left + 0.5);
  expect(long.count.left).toBeLessThanOrEqual(long.row.right + 0.5);
  expect(long.rowScrollWidth).toBeLessThanOrEqual(long.rowClientWidth + 1);
  // Pill border hugs the clipped label; the count never overlaps it.
  expect(long.tag.left).toBeGreaterThanOrEqual(long.toggle.left - 0.5);
  expect(long.tag.right - long.count.left).toBeLessThanOrEqual(1);

  const short = await inspect(shortGroup);
  // Short tags fit normally inside their pill without awkward clipping.
  expect(short.textScrollWidth).toBeLessThanOrEqual(short.textClientWidth + 1);
  expect(short.tag.right).toBeLessThanOrEqual(short.count.left + 0.5);
  expect(short.text.left).toBeGreaterThanOrEqual(short.tag.left - 0.5);
  expect(short.text.right).toBeLessThanOrEqual(short.tag.right + 0.5);

  // Every topic row exposes compact 28x28 icon-only Rename and Graph actions.
  for (const report of [long, short]) {
    expect(report.actions).toHaveLength(2);
    for (const action of report.actions) {
      expect(action.text).toBe('');
      expect(action.width).toBe(28);
      expect(action.height).toBe(28);
      expect(action.ariaLabel).toBeTruthy();
      expect(action.right).toBeLessThanOrEqual(report.row.right + 0.5);
    }
    expect(report.actions[0].ariaLabel).toMatch(/^Rename or merge @/);
    expect(report.actions[1].ariaLabel).toMatch(/^View @.+ in Graph$/);
  }
  expect(short.actions[0].ariaLabel).toBe('Rename or merge @research');
  expect(short.actions[1].ariaLabel).toBe('View @research in Graph');

  // The long row keeps the count right-aligned and the buttons inside the card.
  expect(long.count.right).toBeLessThanOrEqual(long.actions[0].left + 0.5);

  expect(errors).toEqual([]);
});
