import { test, expect, type Locator, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

/**
 * Regression gates for the QA visual/contrast bug-bash findings:
 *  - CodeMirror must follow the active dark/light mode (no charcoal canvas in
 *    light mode, live theme switch without rebuilding the view).
 *  - Multi-line textareas in Liquid Gloss stay rounded rectangles, never pills.
 *  - TopicsView actions/controls keep >= 4.5:1 contrast in every theme combo.
 *  - Settings Save Changes / Apply & Close are never covered by the floating
 *    Ingestion Log pill, and startup probe errors never auto-pop that pill.
 *  - Sidebar search focus ring matches the rounded shell (no square inner ring).
 *  - Unconfigured assistant onboarding has no duplicate hero and never clips.
 *  - Settings Auto-rotate speed readout has padding inside its pill.
 *  - Notebook book metadata uses singular/plural nouns.
 */

type Theme = { theme: 'industrial' | 'gloss'; mode: 'light' | 'dark' };

const ALL_THEMES: Theme[] = [
  { theme: 'industrial', mode: 'light' },
  { theme: 'gloss', mode: 'light' },
  { theme: 'industrial', mode: 'dark' },
  { theme: 'gloss', mode: 'dark' },
];

const label = (t: Theme) => `${t.theme}/${t.mode}`;

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 45000 });
};

const openEditor = async (page: Page, t: Theme) => {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`/tests/notebook/app-harness.html?view=editor&theme=${t.theme}&mode=${t.mode}`);
  await waitSettled(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible({ timeout: 45000 });
};

/** Reads the rendered .cm-editor surface colour + relative luminance. */
const editorSurface = async (page: Page) =>
  page.locator('[data-region="editor"] .cm-editor').evaluate((element) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d')!;
    const parse = (value: string) => {
      if (!value || value === 'transparent' || value === 'none') return null;
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = '#010203';
      ctx.fillStyle = value;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
      return { r, g, b, a: a / 255 };
    };
    const lum = ({ r, g, b }: { r: number; g: number; b: number }) => {
      const channel = (v: number) => {
        const c = v / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      };
      return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
    };
    const style = getComputedStyle(element);
    const own = parse(style.backgroundColor);
    return {
      backgroundColor: style.backgroundColor,
      alpha: own?.a ?? 0,
      luminance: own ? lum(own) : 0,
    };
  });

/** WCAG contrast of an element's text against its composited ancestor stack. */
const contrastOf = async (target: Locator) =>
  target.evaluate((element) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d')!;
    const parse = (value: string) => {
      if (!value || value === 'none' || value === 'transparent') return null;
      if (!CSS.supports('color', value)) return null;
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = '#010203';
      ctx.fillStyle = value;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
      return { r, g, b, a: a / 255 };
    };
    type RGBA = { r: number; g: number; b: number; a: number };
    const over = (top: RGBA, bottom: RGBA): RGBA => ({
      r: top.r * top.a + bottom.r * (1 - top.a),
      g: top.g * top.a + bottom.g * (1 - top.a),
      b: top.b * top.a + bottom.b * (1 - top.a),
      a: 1,
    });
    const lum = ({ r, g, b }: RGBA) => {
      const channel = (v: number) => {
        const c = v / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      };
      return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
    };
    const ratio = (a: RGBA, b: RGBA) => {
      const la = lum(a);
      const lb = lum(b);
      return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
    };
    const ancestors: Element[] = [];
    for (let node: Element | null = element; node; node = node.parentElement) {
      ancestors.unshift(node);
    }
    let backgrounds: RGBA[] = [{ r: 255, g: 255, b: 255, a: 1 }];
    for (const node of ancestors) {
      const style = getComputedStyle(node);
      const bg = parse(style.backgroundColor);
      if (bg && bg.a > 0) backgrounds = backgrounds.map((base) => over(bg, base));
      const stops = (style.backgroundImage.match(/(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\([^)]*\)/g) || [])
        .map(parse)
        .filter((entry): entry is RGBA => !!entry);
      if (stops.length) {
        backgrounds = backgrounds.flatMap((base) => stops.map((stop) => over(stop, base)));
      }
      backgrounds.sort((a, b) => lum(a) - lum(b));
      backgrounds = [backgrounds[0], backgrounds[backgrounds.length - 1]];
    }
    const style = getComputedStyle(element);
    const fg = parse(style.color) ?? { r: 0, g: 0, b: 0, a: 1 };
    return {
      color: style.color,
      background: style.backgroundColor,
      ratio: Math.min(...backgrounds.map((bg) => ratio(fg.a < 1 ? over(fg, bg) : fg, bg))),
    };
  });

// ---------------------------------------------------------------------------
// Bug 1: CodeMirror theme follows light/dark mode
// ---------------------------------------------------------------------------

for (const t of ALL_THEMES) {
  test(`CodeMirror editor surface matches ${label(t)}`, async ({ page }) => {
    test.setTimeout(120000);
    await openEditor(page, t);
    const surface = await editorSurface(page);
    expect(surface.alpha, `editor background must be opaque: ${JSON.stringify(surface)}`).toBeGreaterThanOrEqual(0.99);
    if (t.mode === 'light') {
      expect(surface.luminance, `${label(t)} editor should be light: ${JSON.stringify(surface)}`).toBeGreaterThan(0.7);
      expect(surface.backgroundColor).not.toMatch(/40,\s*44,\s*52/); // oneDark #282c34
    } else {
      expect(surface.luminance, `${label(t)} editor should be dark: ${JSON.stringify(surface)}`).toBeLessThan(0.2);
    }
  });
}

test('CodeMirror reconfigures live on a mode switch without losing focus, scroll or content', async ({ page }) => {
  test.setTimeout(120000);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=industrial&mode=light');
  await waitSettled(page);
  await page.evaluate(() => {
    (window as any).fixtureNoteContents['/vault/Loose.md'] =
      '# Long note\n\n' + Array.from({ length: 180 }, (_, i) => `Line ${i + 1} with enough content to scroll the editor pane.`).join('\n');
  });
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  const editor = page.locator('[data-region="editor"] .cm-editor');
  await expect(page.locator('[data-region="editor"] .cm-content')).toContainText('Long note', { timeout: 45000 });

  expect((await editorSurface(page)).luminance).toBeGreaterThan(0.7);

  await page.locator('[data-region="editor"] .cm-content').click({ position: { x: 120, y: 80 } });
  await page.keyboard.press('End');
  // Mark the editor instance, place the cursor, and scroll away from the top
  // before switching modes. `End` schedules CodeMirror's own deferred
  // requestMeasure / caret scroll on the next animation frame; let two frames
  // elapse first so its trailing scroll cannot snap scrollTop back to the
  // caret after we pin it below.
  const before = await page.evaluate(async () => {
    await new Promise<void>((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
    );
    const node = document.querySelector<HTMLElement>('[data-region="editor"] .cm-editor')!;
    node.dataset.qaEditorInstance = 'original';
    const scroller = node.querySelector<HTMLElement>('.cm-scroller')!;
    scroller.scrollTop = 240;
    return { scrollTop: scroller.scrollTop };
  });
  expect(before.scrollTop).toBeGreaterThan(100);
  // Confirm the pinned scroll survives one more frame before toggling the
  // theme, so this test measures scroll preservation rather than a caret snap.
  const pinnedScrollTop = await page.evaluate(async () => {
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    return document.querySelector<HTMLElement>('[data-region="editor"] .cm-editor .cm-scroller')!.scrollTop;
  });
  expect(pinnedScrollTop).toBeGreaterThan(100);

  await page.evaluate(() => {
    document.documentElement.classList.remove('mode-light');
    document.documentElement.classList.add('mode-dark');
  });
  await expect.poll(async () => (await editorSurface(page)).luminance).toBeLessThan(0.2);

  const after = await page.evaluate(() => {
    const node = document.querySelector<HTMLElement>('[data-region="editor"] .cm-editor')!;
    const scroller = node.querySelector<HTMLElement>('.cm-scroller')!;
    return {
      sameInstance: node.dataset.qaEditorInstance === 'original',
      scrollTop: scroller.scrollTop,
      focused: !!document.activeElement?.closest?.('.cm-editor'),
      text: node.textContent ?? '',
    };
  });
  expect(after.sameInstance, 'theme switch must reconfigure, not recreate, the editor view').toBe(true);
  expect(after.scrollTop).toBeGreaterThan(100);
  expect(after.focused, 'editor keeps keyboard focus across the theme switch').toBe(true);
  expect(after.text).toContain('Long note');

  // Toggle back to light live as well.
  await page.evaluate(() => {
    document.documentElement.classList.remove('mode-dark');
    document.documentElement.classList.add('mode-light');
  });
  await expect.poll(async () => (await editorSurface(page)).luminance).toBeGreaterThan(0.7);
});

// ---------------------------------------------------------------------------
// Bug 3: Liquid Gloss multi-line textareas are rounded rectangles, not pills
// ---------------------------------------------------------------------------

test('Liquid Gloss multi-line textareas stay rounded rectangles (IngestModal + Settings profile)', async ({ page }) => {
  test.setTimeout(120000);
  await page.setViewportSize({ width: 1440, height: 900 });

  // Ingest modal -> Multiple URLs textarea.
  await page.goto('/tests/ingest/harness.html');
  await page.evaluate(() => {
    document.documentElement.className = 'theme-gloss mode-light';
  });
  await page.getByRole('group', { name: 'Web input mode' }).getByRole('button', { name: 'Multiple', exact: true }).click();
  const urls = page.getByLabel('URLs', { exact: true });
  await expect(urls).toBeVisible();
  const urlsMetrics = await urls.evaluate((element) => {
    const style = getComputedStyle(element);
    return {
      radius: parseFloat(style.borderTopLeftRadius),
      paddingTop: parseFloat(style.paddingTop),
      paddingLeft: parseFloat(style.paddingLeft),
    };
  });
  expect(urlsMetrics.radius, 'IngestModal URLs textarea must not be a 9999px pill').toBeLessThanOrEqual(16);
  expect(urlsMetrics.paddingLeft).toBeGreaterThanOrEqual(10);

  // Settings -> AI assistant -> User profile textarea.
  await page.goto('/tests/settings/harness.html?theme=gloss&mode=light');
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 30000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'AI assistant', exact: true }).click();
  const profile = overlay.getByLabel('User profile', { exact: true });
  await expect(profile).toBeVisible();
  const profileRadius = await profile.evaluate((element) => parseFloat(getComputedStyle(element).borderTopLeftRadius));
  expect(profileRadius, 'Settings User profile textarea must not be a 9999px pill').toBeLessThanOrEqual(16);

  // Industrial keeps razor-sharp corners.
  await page.goto('/tests/settings/harness.html?theme=industrial&mode=light');
  await expect(overlay).toBeVisible({ timeout: 30000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'AI assistant', exact: true }).click();
  const industrialProfile = overlay.getByLabel('User profile', { exact: true });
  await expect(industrialProfile).toBeVisible();
  expect(await industrialProfile.evaluate((element) => parseFloat(getComputedStyle(element).borderTopLeftRadius))).toBe(0);
});

// ---------------------------------------------------------------------------
// Bug 4: TopicsView contrast across every theme x mode
// ---------------------------------------------------------------------------

for (const t of ALL_THEMES) {
  test(`TopicsView buttons and inputs meet >= 4.5:1 contrast in ${label(t)}`, async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(`/tests/notebook/app-harness.html?view=topics&theme=${t.theme}&mode=${t.mode}`);
    await waitSettled(page);
    const region = page.locator('[data-region="topics"]');
    await expect(region).toBeVisible({ timeout: 45000 });
    await expect(region.getByText(/topics · /)).toBeVisible({ timeout: 15000 });

    const refresh = region.getByRole('button', { name: /Refresh/ });
    const expand = region.getByRole('button', { name: /Expand all|Collapse all/ });
    await expect(refresh).toBeEnabled();
    await expect(expand).toBeVisible();
    for (const [name, target] of [
      ['Refresh', refresh],
      ['Expand all', expand],
    ] as const) {
      const sample = await contrastOf(target);
      expect(
        sample.ratio,
        `${label(t)} ${name} contrast ${sample.ratio.toFixed(2)} (< 4.5): ${JSON.stringify(sample)}`,
      ).toBeGreaterThanOrEqual(4.5);
    }

    // Broad sweep: every visible, enabled button and text input in TopicsView.
    const controls = region.locator('button, input');
    const count = await controls.count();
    for (let i = 0; i < count; i++) {
      const control = controls.nth(i);
      if (!(await control.isVisible())) continue;
      if (await control.isDisabled()) continue;
      const text = ((await control.textContent()) ?? '').trim();
      const aria = await control.getAttribute('aria-label');
      const tag = await control.evaluate((el) => el.tagName.toLowerCase());
      if (tag === 'button' && !text && !aria) continue;
      const sample = await contrastOf(control);
      expect(
        sample.ratio,
        `${label(t)} ${tag} "${text || aria || ''}" contrast ${sample.ratio.toFixed(2)} (< 4.5): ${JSON.stringify(sample)}`,
      ).toBeGreaterThanOrEqual(4.5);
      if (tag === 'input') {
        const placeholder = await control.evaluate((el) => {
          const style = getComputedStyle(el, '::placeholder');
          return style.color;
        });
        if (placeholder && placeholder !== 'rgba(0, 0, 0, 0)') {
          const placeholderSample = await control.evaluate((el) => {
            const canvas = document.createElement('canvas');
            canvas.width = canvas.height = 1;
            const ctx = canvas.getContext('2d')!;
            const parse = (value: string) => {
              if (!value || value === 'none' || value === 'transparent') return null;
              if (!CSS.supports('color', value)) return null;
              ctx.clearRect(0, 0, 1, 1);
              ctx.fillStyle = '#010203';
              ctx.fillStyle = value;
              ctx.fillRect(0, 0, 1, 1);
              const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
              return { r, g, b, a: a / 255 };
            };
            type RGBA = { r: number; g: number; b: number; a: number };
            const over = (top: RGBA, bottom: RGBA): RGBA => ({
              r: top.r * top.a + bottom.r * (1 - top.a),
              g: top.g * top.a + bottom.g * (1 - top.a),
              b: top.b * top.a + bottom.b * (1 - top.a),
              a: 1,
            });
            const lum = (c: RGBA) => {
              const channel = (v: number) => {
                const n = v / 255;
                return n <= 0.04045 ? n / 12.92 : ((n + 0.055) / 1.055) ** 2.4;
              };
              return channel(c.r) * 0.2126 + channel(c.g) * 0.7152 + channel(c.b) * 0.0722;
            };
            const ratio = (a: RGBA, b: RGBA) => {
              const la = lum(a);
              const lb = lum(b);
              return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
            };
            const ancestors: Element[] = [];
            for (let node: Element | null = el; node; node = node.parentElement) ancestors.unshift(node);
            let backgrounds: RGBA[] = [{ r: 255, g: 255, b: 255, a: 1 }];
            for (const node of ancestors) {
              const style = getComputedStyle(node);
              const bg = parse(style.backgroundColor);
              if (bg && bg.a > 0) backgrounds = backgrounds.map((base) => over(bg, base));
              const stops = (style.backgroundImage.match(/(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\([^)]*\)/g) || [])
                .map(parse)
                .filter((entry): entry is RGBA => !!entry);
              if (stops.length) backgrounds = backgrounds.flatMap((base) => stops.map((stop) => over(stop, base)));
              backgrounds.sort((a, b) => lum(a) - lum(b));
              backgrounds = [backgrounds[0], backgrounds[backgrounds.length - 1]];
            }
            const fg = parse(getComputedStyle(el, '::placeholder').color);
            if (!fg) return 0;
            return Math.min(...backgrounds.map((bg) => ratio(fg.a < 1 ? over(fg, bg) : fg, bg)));
          });
          expect(placeholderSample, `${label(t)} Topics filter placeholder contrast`).toBeGreaterThanOrEqual(4.5);
        }
      }
    }

    // Inline rename controls stay legible too.
    await region.getByRole('button', { name: 'Rename or merge @research' }).click();
    const renameInput = region.getByLabel('New tag for @research');
    await expect(renameInput).toBeVisible();
    for (const control of [renameInput, region.getByRole('button', { name: 'Save tag' }), region.getByRole('button', { name: 'Cancel' })]) {
      const sample = await contrastOf(control);
      expect(sample.ratio, `${label(t)} rename control contrast ${JSON.stringify(sample)}`).toBeGreaterThanOrEqual(4.5);
    }
    await region.getByRole('button', { name: 'Cancel' }).click();
  });
}

// ---------------------------------------------------------------------------
// Bug 2: Ingestion pill never auto-pops on startup errors or covers Settings
// ---------------------------------------------------------------------------

for (const t of ALL_THEMES) {
  test(`settings save bar is unobstructed and startup probe errors do not float the log pill (${label(t)})`, async ({ page }) => {
    test.setTimeout(120000);
    await page.goto(`/tests/notebook/app-harness.html?view=editor&theme=${t.theme}&mode=${t.mode}`);
    await waitSettled(page);
    // app-harness's extractor_env_status fixture returns null, which makes the
    // startup probe log an error. That background error must NOT reveal the
    // floating ingestion pill (or push the toast center up).
    await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
    await waitForAppRevealed(page);
    await expect(page.locator('button[title="Open ingestion log (drag to move)"]')).toHaveCount(0);
    expect(await page.evaluate(() => document.documentElement.dataset.ingestionLog ?? null)).toBeNull();

    // The AI assistant footer copy remains untouched (no pill parked on it);
    // the approval explanation lives on the shield tooltip/aria-description
    // instead of stealing a permanent footer row from the conversation.
    await expect(page.getByRole('button', { name: 'Approve for me OFF', exact: true }).first()).toHaveAttribute('aria-description', 'Vault changes wait for your approval.');

    // Explicit reveal via View -> Ingestion Logs still works and shows the badge.
    await page.locator('.titlebar-menu').filter({ hasText: 'View' }).click();
    await page.getByRole('menuitem', { name: 'Ingestion Logs', exact: true }).press('Enter');
    const badge = page.locator('button[title="Open ingestion log (drag to move)"]');
    await expect(badge).toBeVisible({ timeout: 10000 });

    // Open Settings: the floating pill must disappear/stay behind the overlay
    // so Save Changes and Apply & Close are fully clickable.
    await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
    const overlay = page.locator('.settings-page-overlay');
    await expect(overlay).toBeVisible({ timeout: 15000 });
    await expect(badge).toHaveCount(0);

    const overlayZ = await overlay.evaluate((el) => Number(getComputedStyle(el).zIndex));
    expect(overlayZ).toBeGreaterThanOrEqual(50);

    for (const name of ['Save Changes', 'Apply & Close']) {
      const button = overlay.getByRole('button', { name, exact: true });
      await expect(button).toBeVisible();
      const hit = await button.evaluate((el) => {
        const rect = el.getBoundingClientRect();
        const target = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
        return {
          contained: !!target && (target === el || el.contains(target)),
          target: target ? `${target.tagName.toLowerCase()}.${String(target.className).split(' ')[0]}` : 'none',
          rect: { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom },
        };
      });
      expect(hit.contained, `${label(t)} ${name} is covered by ${hit.target}`).toBe(true);
    }

    await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
    await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible({ timeout: 10000 });

    // Closing settings cleans up the overlay; the explicit log badge can return.
    await page.keyboard.press('Escape');
    await expect(overlay).toHaveCount(0);
    await expect(badge).toBeVisible({ timeout: 10000 });
  });
}

// ---------------------------------------------------------------------------
// Bug 5: Liquid Gloss sidebar search focus ring follows the rounded shell
// ---------------------------------------------------------------------------

test('Gloss sidebar search focus ring matches the rounded shell (no rectangular inner outline)', async ({ page }) => {
  test.setTimeout(120000);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=editor&theme=gloss&mode=light');
  await waitSettled(page);
  const wrap = page.locator('.sidebar-note-search');
  await expect(wrap).toBeVisible({ timeout: 45000 });
  const inner = wrap.locator('.lg-input input');
  await expect(inner).toBeVisible();
  await inner.focus();

  const report = await wrap.evaluate((root) => {
    const shell = root.querySelector<HTMLElement>('.lg-input')!;
    const input = root.querySelector<HTMLElement>('.lg-input input')!;
    const shellStyle = getComputedStyle(shell);
    const inputStyle = getComputedStyle(input);
    return {
      shellOutlineStyle: shellStyle.outlineStyle,
      shellOutlineWidth: parseFloat(shellStyle.outlineWidth || '0'),
      shellRadius: parseFloat(shellStyle.borderTopLeftRadius),
      innerOutlineStyle: inputStyle.outlineStyle,
      innerOutlineWidth: parseFloat(inputStyle.outlineWidth || '0'),
      innerRadius: parseFloat(inputStyle.borderTopLeftRadius),
      focused: document.activeElement === input,
    };
  });
  expect(report.focused).toBe(true);
  expect(report.innerOutlineStyle === 'none' || report.innerOutlineWidth === 0, `inner input drew its own square outline: ${JSON.stringify(report)}`).toBe(true);
  expect(report.shellOutlineStyle).toBe('solid');
  expect(report.shellOutlineWidth).toBeGreaterThanOrEqual(2);
  expect(report.shellRadius).toBeGreaterThan(0);
  expect(report.innerRadius).toBe(report.shellRadius);
});

// ---------------------------------------------------------------------------
// Bug 6: Onboarding, speed badge, notebook metadata copy
// ---------------------------------------------------------------------------

for (const viewport of [
  { width: 1100, height: 620 },
  { width: 390, height: 760 },
]) {
  test(`unconfigured AI onboarding has no duplicate hero and never clips at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    test.setTimeout(120000);
    await page.setViewportSize(viewport);
    await page.goto('/tests/notebook/app-harness.html?view=editor&theme=gloss&mode=light&unconfigured');
    await waitSettled(page);
    const assistant = page.locator('.study-assistant');
    await expect(assistant).toBeVisible({ timeout: 45000 });
    const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
    await expect(onboarding).toBeVisible();

    // The duplicate "Ask your sources" hero must not render above onboarding.
    await expect(assistant.locator('.chat-empty')).toHaveCount(0);
    await expect(assistant.getByText('Ask your sources', { exact: true })).toHaveCount(0);

    // Empty-state container is scrollable so nothing clips.
    const scrollInfo = await assistant.evaluate((root) => {
      const candidates = [
        root.querySelector<HTMLElement>('.study-chat__onboarding'),
        root.querySelector<HTMLElement>('.message-scroller__viewport'),
        root.querySelector<HTMLElement>('.study-chat'),
      ].filter((node): node is HTMLElement => !!node);
      return candidates.map((node) => ({
        className: node.className,
        overflowY: getComputedStyle(node).overflowY,
      }));
    });
    expect(
      scrollInfo.some((entry) => entry.overflowY === 'auto' || entry.overflowY === 'scroll'),
      `no scrollable empty-state container: ${JSON.stringify(scrollInfo)}`,
    ).toBe(true);

    // Every visible onboarding button can be scrolled fully inside the pane.
    const buttons = onboarding.getByRole('button');
    const count = await buttons.count();
    let checked = 0;
    for (let i = 0; i < count; i++) {
      const button = buttons.nth(i);
      if (!(await button.isVisible())) continue;
      await button.scrollIntoViewIfNeeded();
      const inside = await button.evaluate((element) => {
        const rect = element.getBoundingClientRect();
        const pane = element.closest('.study-assistant')!.getBoundingClientRect();
        return (
          rect.width > 1 &&
          rect.height > 1 &&
          rect.left >= pane.left - 1 &&
          rect.right <= pane.right + 1 &&
          rect.top >= pane.top - 1 &&
          rect.bottom <= pane.bottom + 1
        );
      });
      expect(inside, `${viewport.width}x${viewport.height}: onboarding button "${(await button.textContent())?.trim()}" clipped`).toBe(true);
      checked += 1;
    }
    expect(checked).toBeGreaterThan(0);
  });
}

test('Settings Auto-rotate speed readout has padding inside its Gloss pill', async ({ page }) => {
  test.setTimeout(90000);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/settings/harness.html?theme=gloss&mode=light');
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 30000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'Graph', exact: true }).click();
  const row = overlay.locator('.settings-field-row').filter({ hasText: 'Auto-rotate speed' });
  const readout = row.locator('button[title="Click to type a value"]');
  await expect(readout).toBeVisible();
  await expect(readout).toHaveText('0.67×');

  const metrics = await readout.evaluate((element) => {
    const style = getComputedStyle(element);
    const rect = element.getBoundingClientRect();
    const range = document.createRange();
    range.selectNodeContents(element);
    const textRect = range.getBoundingClientRect();
    return {
      paddingLeft: parseFloat(style.paddingLeft),
      paddingRight: parseFloat(style.paddingRight),
      minWidth: parseFloat(style.minWidth),
      textAlign: style.textAlign,
      fontVariantNumeric: style.fontVariantNumeric || style.getPropertyValue('font-variant-numeric'),
      gapRight: rect.right - textRect.right,
      gapLeft: textRect.left - rect.left,
      clientWidth: element.clientWidth,
      scrollWidth: element.scrollWidth,
      width: rect.width,
    };
  });
  expect(metrics.paddingLeft).toBeGreaterThanOrEqual(8);
  expect(metrics.paddingRight).toBeGreaterThanOrEqual(8);
  expect(metrics.minWidth).toBeGreaterThanOrEqual(52);
  expect(metrics.textAlign).toBe('center');
  expect(metrics.gapRight).toBeGreaterThanOrEqual(6);
  expect(metrics.gapLeft).toBeGreaterThanOrEqual(6);
  expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.clientWidth + 1);
});

test('Notebook cover metadata uses singular/plural copy', async ({ page }) => {
  test.setTimeout(120000);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto('/tests/notebook/app-harness.html?view=notebook&theme=gloss&mode=light');
  await waitSettled(page);
  const books = page.locator('.notebook-cover--book');
  await expect(books.first()).toBeVisible({ timeout: 45000 });
  await expect(books).toHaveCount(2);

  // c1: 2 sources, 1 material.
  await expect(books.nth(0).locator('.notebook-book__caption small')).toHaveText('2 sources · 1 material');
  // c2: 1 source, 0 materials.
  await expect(books.nth(1).locator('.notebook-book__caption small')).toHaveText('1 source · 0 materials');
  // Accessible labels stay grammatical as well.
  await expect(books.nth(0).locator('.notebook-cover__open')).toHaveAttribute('aria-label', /2 sources, 1 material$/);
  await expect(books.nth(1).locator('.notebook-cover__open')).toHaveAttribute('aria-label', /1 source, 0 materials$/);
});
