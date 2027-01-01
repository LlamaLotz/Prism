import { test, expect, type Page } from '@playwright/test';

// Every test in this file boots its own fresh page and only mutates its own
// localStorage/query params, so the shuffled theme shards can run concurrently
// across workers instead of serializing on one.
test.describe.configure({ mode: 'parallel' });

/**
 * Round 7 full visual / interaction sweep.
 *
 * Matrix: 6 theme modes (Industrial + Liquid Gloss × light / dark / pure-black)
 * across 4 viewports (420×850, 900×700, 1440×960, 2560×1440).
 *
 * Every surface is checked for:
 *  1. document horizontal overflow
 *  2. unintended text clipping (non-scrollable, non-ellipsis)
 *  3. visible interactive targets >= 24×24 px (compact citation chips opt out)
 *  4. unnamed interactive controls
 *  5. open menus / popovers staying inside the viewport
 *  6. WCAG AA text contrast, >= 3:1 icon + control boundary contrast
 *  7. visible :focus-visible indicator on keyboard Tab
 *
 * The audit reads computed styles and composited backgrounds, never tokens.
 * Each harness page is loaded once and resized across the four viewports to
 * keep the whole sweep fast under Playwright workers.
 */

const APP = '/tests/notebook/app-harness.html';
const STUDY = '/tests/notebook/study-harness.html';
const SETTINGS = '/tests/settings/harness.html';

type ThemeCfg = {
  theme: 'industrial' | 'gloss';
  mode: 'light' | 'dark';
  variant: 'default' | 'pure-black';
  id: string;
};

const THEME_CFGS: ThemeCfg[] = [];
for (const theme of ['industrial', 'gloss'] as const) {
  THEME_CFGS.push({ theme, mode: 'light', variant: 'default', id: 'light' });
  THEME_CFGS.push({ theme, mode: 'dark', variant: 'default', id: 'dark' });
  THEME_CFGS.push({ theme, mode: 'dark', variant: 'pure-black', id: 'pure-black' });
}

const VIEWPORTS = [
  { width: 1440, height: 960 },
  { width: 900, height: 700 },
  { width: 420, height: 850 },
  { width: 2560, height: 1440 },
];

const themeParams = (cfg: ThemeCfg) =>
  `theme=${cfg.theme}&mode=${cfg.mode}${cfg.variant === 'pure-black' ? '&darkVariant=pure-black' : ''}`;

interface AuditOptions {
  /** Optional root selector: only descendants of this element are audited. */
  scope?: string;
  /** Optional selectors whose elements are allowed below the 24px target size. */
  allowCompact?: string[];
  /** Run the keyboard-Tab :focus-visible check after the DOM audit. */
  checkFocus?: boolean;
}

export const AUDIT_SCRIPT = ({
  scopeSelector,
  allowCompact,
}: {
  scopeSelector: string | null;
  allowCompact: string[];
}): string[] => {
  const failures: string[] = [];
  const seen = new Set<string>();
  const push = (check: string, detail: string) => {
    const key = `${check}|${detail}`;
    if (seen.has(key)) return;
    seen.add(key);
    if (failures.length < 120) failures.push(`[${check}] ${detail}`);
  };

  const scopeRoot = scopeSelector ? document.querySelector(scopeSelector) : null;
  if (scopeSelector && !scopeRoot) {
    return [`[scope] missing audit root ${scopeSelector}`];
  }
  const root: Element = scopeRoot ?? document.body;

  const winW = window.innerWidth;
  const winH = window.innerHeight;
  const doc = document.documentElement;
  if (doc.scrollWidth > winW + 1) {
    push('overflow', `document scrollWidth ${doc.scrollWidth} > innerWidth ${winW}`);
  }

  // ---- Colour / contrast engine (composited ancestor backgrounds) ---------
  const colorCanvas = document.createElement('canvas');
  colorCanvas.width = colorCanvas.height = 1;
  const colorContext = colorCanvas.getContext('2d')!;
  interface RGBA {
    r: number;
    g: number;
    b: number;
    a: number;
  }
  const colorCache = new Map<string, RGBA | null>();
  const parseColor = (value: string | null | undefined): RGBA | null => {
    if (!value || value === 'none') return null;
    if (colorCache.has(value)) return colorCache.get(value) ?? null;
    let result: RGBA | null = null;
    const match = value.match(/rgba?\(([^)]+)\)/);
    if (match) {
      const parts = match[1].split(/[ ,/]+/).filter(Boolean).map(Number);
      if (parts.length >= 3 && parts.slice(0, 3).every(Number.isFinite)) {
        result = {
          r: parts[0],
          g: parts[1],
          b: parts[2],
          a: parts[3] === undefined ? 1 : parts[3],
        };
      }
    } else if (CSS.supports('color', value)) {
      colorContext.clearRect(0, 0, 1, 1);
      colorContext.fillStyle = '#010203';
      colorContext.fillStyle = value;
      colorContext.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = colorContext.getImageData(0, 0, 1, 1).data;
      result = { r, g, b, a: a / 255 };
    }
    colorCache.set(value, result);
    return result;
  };
  const over = (top: RGBA, bottom: RGBA): RGBA => ({
    r: top.r * top.a + bottom.r * (1 - top.a),
    g: top.g * top.a + bottom.g * (1 - top.a),
    b: top.b * top.a + bottom.b * (1 - top.a),
    a: 1,
  });
  const luminance = ({ r, g, b }: RGBA): number => {
    const channel = (c: number) => {
      const v = c / 255;
      return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    };
    return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
  };
  const contrastRatio = (a: RGBA, b: RGBA): number => {
    const la = luminance(a);
    const lb = luminance(b);
    return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
  };

  // Cache each element's own background layers once; text descendants share
  // ancestors heavily, so this removes most repeated computed-style calls.
  const layerCache = new WeakMap<Element, { bg: RGBA | null; stops: RGBA[] }>();
  const layersOf = (element: Element) => {
    const cached = layerCache.get(element);
    if (cached) return cached;
    const style = getComputedStyle(element);
    const bg = parseColor(style.backgroundColor);
    const stopMatches =
      style.backgroundImage.match(
        /(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\([^)]*\)/g,
      ) ?? [];
    const stops = stopMatches
      .map((stop) => parseColor(stop))
      .filter((entry): entry is RGBA => !!entry);
    const value = { bg, stops };
    layerCache.set(element, value);
    return value;
  };
  const effectiveBackgrounds = (element: Element): RGBA[] => {
    const chain: Element[] = [];
    for (let node: Element | null = element; node; node = node.parentElement) chain.push(node);
    let backgrounds: RGBA[] = [{ r: 255, g: 255, b: 255, a: 1 }];
    for (let index = chain.length - 1; index >= 0; index -= 1) {
      const { bg, stops } = layersOf(chain[index]);
      if (bg && bg.a > 0) backgrounds = backgrounds.map((base) => over(bg, base));
      if (stops.length) {
        backgrounds = backgrounds.flatMap((base) => stops.map((stop) => over(stop, base)));
      }
      backgrounds.sort((a, b) => luminance(a) - luminance(b));
      if (backgrounds.length > 2) {
        backgrounds = [backgrounds[0], backgrounds[backgrounds.length - 1]];
      }
    }
    return backgrounds;
  };
  const fgContrast = (fg: RGBA, backgrounds: RGBA[]): number =>
    Math.min(
      ...backgrounds.map((background) =>
        contrastRatio(fg.a < 1 ? over(fg, background) : fg, background),
      ),
    );

  // ---- Visibility helpers --------------------------------------------------
  const classSig = (element: Element): string => {
    const tag = element.tagName.toLowerCase();
    const raw =
      typeof element.className === 'string'
        ? element.className
        : element.getAttribute('class') ?? '';
    const classes = raw.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.');
    return `${tag}${classes ? `.${classes}` : ''}`;
  };
  const signature = (element: Element): string => {
    const parent = element.parentElement;
    return `${parent ? classSig(parent) : ''} > ${classSig(element)}`;
  };
  const isRendered = (element: Element): boolean => {
    if (element.closest('[hidden], [inert]')) return false;
    const style = getComputedStyle(element);
    if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') {
      return false;
    }
    if (parseFloat(style.opacity || '1') < 0.05) return false;
    const rect = element.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  };
  const isAudited = (element: Element): boolean => {
    if (element.closest('[aria-hidden="true"], .sr-only, .visually-hidden')) return false;
    return isRendered(element);
  };
  const isInsideHorizontalScroller = (element: Element): boolean => {
    for (let parent = element.parentElement; parent; parent = parent.parentElement) {
      const style = getComputedStyle(parent);
      if (style.overflowX === 'auto' || style.overflowX === 'scroll') return true;
    }
    return false;
  };

  // ---- Controls: unnamed + target size ------------------------------------
  const controlSelector = [
    'button',
    'a[href]',
    'input:not([type="hidden"])',
    'select',
    'textarea',
    'summary',
    '[role="button"]',
    '[role="menuitem"]',
    '[role="menuitemcheckbox"]',
    '[role="menuitemradio"]',
    '[role="tab"]',
    '[role="option"]',
    '[role="checkbox"]',
    '[role="switch"]',
    '[role="radio"]',
  ].join(', ');
  const controls = Array.from(root.querySelectorAll<HTMLElement>(controlSelector));
  if (root instanceof HTMLElement && root.matches(controlSelector)) controls.unshift(root);
  for (const control of controls) {
    if (control.matches('option')) continue;
    if (!isAudited(control)) continue;
    const text = (control.textContent ?? '').trim();
    const aria = control.getAttribute('aria-label')?.trim();
    const labelledBy = control.getAttribute('aria-labelledby')?.trim();
    const title = control.getAttribute('title')?.trim();
    const labels =
      control instanceof HTMLInputElement ||
      control instanceof HTMLSelectElement ||
      control instanceof HTMLTextAreaElement
        ? control.labels?.length ?? 0
        : 0;
    if (!aria && !labelledBy && !title && !text && !labels) {
      push('unnamed', signature(control));
    }

    const compact = allowCompact.some(
      (selector) => control.matches(selector) || !!control.closest(selector),
    );
    if (compact) continue;
    const measuring =
      control.matches('input[type="checkbox"], input[type="radio"]') && control.closest('label')
        ? control.closest('label')!
        : control;
    const rect = measuring.getBoundingClientRect();
    if (rect.width < 23.5 || rect.height < 23.5) {
      push(
        'target-size',
        `${signature(control)} ${rect.width.toFixed(1)}×${rect.height.toFixed(1)} "${(text || aria || title || '').slice(0, 40)}"`,
      );
    }
  }

  // ---- Text clipping + blowout + contrast ----------------------------------
  for (const element of Array.from(root.querySelectorAll('*'))) {
    if (!(element instanceof HTMLElement || element instanceof SVGElement)) continue;
    if (
      element.matches('script, style, noscript, option, title, desc, svg') ||
      element.closest('svg')
    ) {
      continue;
    }
    const isControl = element.matches(controlSelector);
    let directText = '';
    for (const node of Array.from(element.childNodes)) {
      if (node.nodeType === Node.TEXT_NODE) directText += node.textContent ?? '';
    }
    directText = directText.trim();
    if (!directText && !isControl) continue;
    if (!isRendered(element)) continue;
    const ariaHidden = !!element.closest('[aria-hidden="true"]');
    const srOnly = !!element.closest('.sr-only, .visually-hidden');
    const visible = !ariaHidden && !srOnly;

    if (visible && directText) {
      const style = getComputedStyle(element);
      const fg = parseColor(style.color);
      if (fg && fg.a > 0) {
        const backgrounds = effectiveBackgrounds(element);
        const size = parseFloat(style.fontSize) || 14;
        const weight = Number(style.fontWeight) || 400;
        const large = size >= 24 || (size >= 18.66 && weight >= 700);
        const required = large ? 3 : 4.5;
        const value = fgContrast(fg, backgrounds);
        if (value + 0.005 < required) {
          push(
            'contrast',
            `${value.toFixed(2)}<${required} "${directText.slice(0, 44)}" ${signature(element)} color=${style.color}`,
          );
        }
      }
    }

    if (ariaHidden || srOnly) continue;
    const contentText = (element.textContent ?? '').trim();
    const controlsWithText = isControl && !!contentText;
    if (!directText && !controlsWithText) continue;
    const style = getComputedStyle(element);
    const textOverflow = style.textOverflow;
    const lineClamp =
      (style as CSSStyleDeclaration & { webkitLineClamp?: string }).webkitLineClamp ?? 'none';
    const ellipsis = textOverflow === 'ellipsis' || (lineClamp && lineClamp !== 'none');
    const display = style.display;
    // Glisse's idle rehearsal appends an inert, scaled understudy copy inside
    // the control it pre-flights. That copy is invisible and out of reach
    // (skipped above by isRendered), but its transient scale can inflate the
    // real control's scroll size for a few frames; measure the element with
    // those copies collapsed so only real content counts.
    const understudies = Array.from(element.children).filter(
      (child): child is HTMLElement =>
        child instanceof HTMLElement &&
        child.hasAttribute('inert') &&
        child.getAttribute('aria-hidden') === 'true' &&
        child.style.pointerEvents === 'none',
    );
    const understudyDisplay = understudies.map((copy) => copy.style.display);
    for (const copy of understudies) copy.style.display = 'none';
    const clientWidth = element.clientWidth;
    const clientHeight = element.clientHeight;
    const scrollWidth = element.scrollWidth;
    const scrollHeight = element.scrollHeight;
    understudies.forEach((copy, index) => {
      copy.style.display = understudyDisplay[index];
    });
    if (!ellipsis && display !== 'inline' && clientWidth > 0) {
      const overflowX = style.overflowX;
      const overflowY = style.overflowY;
      const scrollableX = overflowX === 'auto' || overflowX === 'scroll';
      const scrollableY = overflowY === 'auto' || overflowY === 'scroll';
      if (!scrollableX && scrollWidth > clientWidth + 1) {
        if (overflowX === 'hidden' || overflowX === 'clip') {
          push(
            'text-clipped',
            `${signature(element)} scrollWidth ${scrollWidth} > clientWidth ${clientWidth} "${(directText || contentText).slice(0, 40)}"`,
          );
        } else if (overflowX === 'visible' && directText) {
          push(
            'text-overflow',
            `${signature(element)} scrollWidth ${scrollWidth} > clientWidth ${clientWidth} "${directText.slice(0, 40)}"`,
          );
        }
      }
      if (!scrollableY && overflowY !== 'visible' && scrollHeight > clientHeight + 2) {
        if (overflowY === 'hidden' || overflowY === 'clip') {
          push(
            'text-clipped-y',
            `${signature(element)} scrollHeight ${scrollHeight} > clientHeight ${clientHeight} "${(directText || contentText).slice(0, 40)}"`,
          );
        }
      }
    }
    if (directText && !isInsideHorizontalScroller(element)) {
      const rect = element.getBoundingClientRect();
      if (rect.width > 0 && (rect.right > winW + 2 || rect.left < -2)) {
        push(
          'text-offscreen',
          `${signature(element)} rect ${rect.left.toFixed(0)}..${rect.right.toFixed(0)} viewport ${winW} "${directText.slice(0, 40)}"`,
        );
      }
    }
  }

  // Placeholder contrast.
  for (const field of Array.from(
    root.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>('input[placeholder], textarea[placeholder]'),
  )) {
    if (!isAudited(field) || field.value) continue;
    if (
      field instanceof HTMLInputElement &&
      ['checkbox', 'radio', 'range', 'file', 'hidden'].includes(field.type)
    ) {
      continue;
    }
    const placeholderStyle = getComputedStyle(field, '::placeholder');
    const fg = parseColor(placeholderStyle.color);
    if (!fg || fg.a === 0) continue;
    const style = getComputedStyle(field);
    const backgrounds = effectiveBackgrounds(field);
    const size = parseFloat(placeholderStyle.fontSize || style.fontSize) || 14;
    const weight = Number(placeholderStyle.fontWeight || style.fontWeight) || 400;
    const large = size >= 24 || (size >= 18.66 && weight >= 700);
    const required = large ? 3 : 4.5;
    const value = fgContrast(fg, backgrounds);
    if (value + 0.005 < required) {
      push(
        'placeholder-contrast',
        `${value.toFixed(2)}<${required} "${field.placeholder.slice(0, 40)}" ${signature(field)} color=${placeholderStyle.color}`,
      );
    }
  }

  // ---- Icon contrast >= 3:1 -------------------------------------------------
  for (const svg of Array.from(root.querySelectorAll('svg'))) {
    if (!isRendered(svg)) continue;
    const ariaHiddenAncestor = svg.closest('[aria-hidden="true"]');
    if (ariaHiddenAncestor && ariaHiddenAncestor !== svg) continue;
    const control = svg.closest(controlSelector);
    if (!control) continue;
    const rect = svg.getBoundingClientRect();
    if (rect.width < 5 || rect.height < 5) continue;
    const style = getComputedStyle(svg);
    const fg = parseColor(style.color) ?? parseColor(style.fill) ?? parseColor(style.stroke);
    if (!fg || fg.a === 0) continue;
    const parent = svg.parentElement ?? svg;
    const backgrounds = effectiveBackgrounds(parent);
    const value = fgContrast(fg, backgrounds);
    if (value + 0.005 < 3) {
      push(
        'icon-contrast',
        `${value.toFixed(2)}<3 ${signature(svg)} in ${signature(control)} color=${style.color}`,
      );
    }
  }

  // ---- Control boundary contrast >= 3:1 ------------------------------------
  const boundarySelector = [
    '.study-panel',
    '.study-menu-body',
    '.model-picker__menu',
    '.notebook-cover',
    '.prompt-bar',
    '.study-choice',
    '.study-tools button',
    '.study-chat-header select',
    '.agent-history',
    '.study-source-picker input',
    '.study-table td',
    '.prism-navigation-menu',
    '.prism-navigation-item',
    '.sidebar-context-menu',
    '.study-research-menu-body',
    '.graph-show-menu-popup',
    '.ai-search-menu',
    '.titlebar-menu-dropdown',
    '.toast',
    '.research-panel',
    '.ingest-modal',
    '.settings-palette-popover',
    '.folder-picker-popover',
    '.study-slide',
    '.study-slide-thumb',
    '.study-speaker-notes',
    '.study-citation-chip',
    'input:not([type="hidden"]):not([type="checkbox"]):not([type="radio"]):not([type="range"]):not([type="file"])',
    'select',
    'textarea',
  ].join(', ');
  for (const element of Array.from(root.querySelectorAll(boundarySelector))) {
    if (!isAudited(element)) continue;
    const rect = element.getBoundingClientRect();
    if (rect.width < 4 || rect.height < 4) continue;
    const style = getComputedStyle(element);
    const widthTop = parseFloat(style.borderTopWidth || '0');
    const widthLeft = parseFloat(style.borderLeftWidth || '0');
    const width = widthTop > 0 && style.borderTopStyle !== 'none' ? widthTop : widthLeft;
    const colorValue =
      widthTop > 0 && style.borderTopStyle !== 'none'
        ? style.borderTopColor
        : widthLeft > 0 && style.borderLeftStyle !== 'none'
          ? style.borderLeftColor
          : null;
    if (!colorValue || !(width > 0)) continue;
    const border = parseColor(colorValue);
    if (!border || border.a === 0) continue;
    const behind = effectiveBackgrounds(element.parentElement ?? element);
    const value = Math.min(
      ...behind.map((base) => contrastRatio(border.a < 1 ? over(border, base) : border, base)),
    );
    if (value + 0.005 < 3) {
      push(
        'boundary-contrast',
        `${value.toFixed(2)}<3 ${signature(element)} border=${colorValue}`,
      );
    }
  }

  // ---- Open menus / popovers stay inside the viewport ----------------------
  const popoverSelector = [
    '.sidebar-context-menu',
    '[role="menu"]',
    '[role="listbox"]',
    '.prism-navigation-menu',
    '.study-menu-body',
    '.study-research-menu-body',
    '.graph-show-menu-popup',
    '.ai-search-menu',
    '.model-picker__menu',
    '.settings-palette-popover',
    '.titlebar-menu-dropdown',
    'dialog[open]',
    '[data-toast-center]',
    '.ingestion-log-panel',
    '.prompt-bar__notice',
    '.folder-picker-popover',
  ].join(', ');
  for (const popover of Array.from(document.querySelectorAll<HTMLElement>(popoverSelector))) {
    if (!isRendered(popover)) continue;
    const rect = popover.getBoundingClientRect();
    if (rect.left < -1 || rect.right > winW + 1 || rect.top < -1 || rect.bottom > winH + 1) {
      push(
        'popover-fit',
        `${signature(popover)} ${rect.left.toFixed(0)},${rect.top.toFixed(0)}..${rect.right.toFixed(0)},${rect.bottom.toFixed(0)} viewport ${winW}×${winH}`,
      );
    }
  }

  return failures;
};

async function focusVisibleFailure(page: Page, label: string): Promise<string | null> {
  await page.evaluate(() => {
    const active = document.activeElement as HTMLElement | null;
    active?.blur?.();
  });
  await page.keyboard.press('Tab');
  const result = await page.evaluate(() => {
    const parse = (value: string | null | undefined) => {
      const match = String(value ?? '').match(/rgba?\(([^)]+)\)/);
      if (!match) return null;
      const parts = match[1].split(/[ ,/]+/).filter(Boolean).map(Number);
      if (parts.length < 3) return null;
      return { a: parts[3] === undefined ? 1 : parts[3] };
    };
    const active = document.activeElement as HTMLElement | null;
    if (!active || active === document.body || active === document.documentElement) {
      return { ok: true, detail: 'no focusable element' };
    }
    const candidates: Element[] = [];
    let node: Element | null = active;
    for (let depth = 0; depth < 3; depth += 1) {
      if (!node) break;
      candidates.push(node);
      node = node.parentElement;
    }
    const wrapper = active.closest('[data-glisse-control]');
    if (wrapper) candidates.push(wrapper);
    const describe = `${active.tagName.toLowerCase()}.${String(active.className).trim().split(/\s+/).slice(0, 2).join('.')}`;
    for (const candidate of candidates) {
      const style = getComputedStyle(candidate);
      const outlineWidth = parseFloat(style.outlineWidth || '0');
      const outlineColor = parse(style.outlineColor);
      const outlineOk =
        style.outlineStyle !== 'none' &&
        outlineWidth >= 1 &&
        (!outlineColor || outlineColor.a > 0.1);
      const shadow = style.boxShadow;
      const shadowOk =
        !!shadow &&
        shadow !== 'none' &&
        !/^rgba\(0, 0, 0, 0\)\s+0px\s+0px\s+0px\s+0px$/.test(shadow.trim());
      if (outlineOk || shadowOk) return { ok: true, detail: describe };
    }
    const style = getComputedStyle(active);
    return {
      ok: false,
      detail: `active=${describe} focusVisible=${active.matches(':focus-visible')} outline=${style.outlineStyle} ${style.outlineWidth} ${style.outlineColor} shadow=${style.boxShadow}`,
    };
  });
  if (result.ok) return null;
  return `[focus-visible] ${label}: ${result.detail}`;
}

async function checkSurface(
  page: Page,
  label: string,
  options: AuditOptions = {},
): Promise<void> {
  await page.waitForTimeout(35);
  const failures = await page.evaluate(AUDIT_SCRIPT, {
    scopeSelector: options.scope ?? null,
    allowCompact: options.allowCompact ?? ['.study-citation-chip', '[data-compact-target]'],
  });
  if (options.checkFocus !== false) {
    const focusFailure = await focusVisibleFailure(page, label);
    if (focusFailure) failures.push(focusFailure);
  }
  expect.soft(failures, `${label} audit failures:\n${failures.join('\n')}`).toEqual([]);
}

async function setAiVisible(page: Page, visible: boolean): Promise<void> {
  const hidden = await page
    .locator('.ai-shell')
    .evaluate((element) => element.hasAttribute('inert'))
    .catch(() => !visible);
  if (hidden === visible) {
    await page.keyboard.press('Control+Shift+A');
    await expect
      .poll(() => page.locator('.ai-shell').evaluate((element) => element.hasAttribute('inert')), {
        timeout: 30000,
      })
      .toBe(!visible);
    await page.waitForTimeout(220);
  }
}

async function waitSettled(page: Page): Promise<void> {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
}

/* ------------------------------------------------------------------------- */
/* Main app surfaces around one app instance                                 */
/* ------------------------------------------------------------------------- */

async function sweepMainAppAtViewport(
  page: Page,
  viewport: { width: number; height: number },
  tag: string,
) {
  await page.setViewportSize(viewport);
  await page.waitForTimeout(200);
  await setAiVisible(page, false);
  await page.keyboard.press('Control+1');
  const editorArea = page.locator('[data-region="editor"] .cm-content');
  if (!(await editorArea.isVisible().catch(() => false))) {
    await page.keyboard.press('Control+5');
    await expect(page.locator('[data-region="notebook"]')).toBeVisible({ timeout: 25000 });
    await page.keyboard.press('Control+1');
  }
  await expect(editorArea).toBeVisible({ timeout: 20000 });
  await checkSurface(page, `${tag} editor`);

  // Note Properties box.
  const properties = page.locator('.note-properties');
  const propsOpen = await properties.evaluate((el) => (el as HTMLDetailsElement).open);
  if (!propsOpen) await page.locator('.note-properties summary').click();
  await checkSurface(page, `${tag} note-properties`);
  await page.locator('.note-properties summary').click();

  // Sidebar note + folder context menus when the vault tree is expanded.
  if (await page.locator('[data-note-path="/vault/Loose.md"]').isVisible().catch(() => false)) {
    await page.locator('[data-note-path="/vault/Loose.md"]').click({ button: 'right' });
    await expect(page.getByRole('menu', { name: 'Vault actions' })).toBeVisible();
    await checkSurface(page, `${tag} context-sidebar-note`);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('menu', { name: 'Vault actions' })).toHaveCount(0);
    await page.locator('[data-folder-path="Research"]').click({ button: 'right' });
    await expect(page.getByRole('menu', { name: 'Vault actions' })).toBeVisible();
    await checkSurface(page, `${tag} context-sidebar-folder`);
    await page.keyboard.press('Escape');
  }

  // Editor context menu (source view).
  await page.locator('[data-region="editor"] .cm-content').click({
    button: 'right',
    position: { x: 48, y: 24 },
  });
  await expect(page.getByRole('menu', { name: 'Editor actions' })).toBeVisible();
  await checkSurface(page, `${tag} context-editor`);
  await page.keyboard.press('Escape');

  // Notes + Graph split.
  await page.keyboard.press('Control+2');
  await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+graph', {
    timeout: 20000,
  });
  await expect(page.locator('[data-region="graph"]')).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(220);
  await checkSurface(page, `${tag} split-editor-graph`);

  // Notebook roundtrip + material context menu, then single graph.
  await page.keyboard.press('Control+5');
  await expect(page.locator('[data-region="notebook"]')).toBeVisible({ timeout: 25000 });
  const openNotebook = page.getByRole('button', { name: /Open notebook/ }).first();
  if (await openNotebook.isVisible().catch(() => false)) await openNotebook.click();
  await expect(page.locator('.study-panel:visible').first()).toBeVisible({ timeout: 20000 });
  const notebookAreas = page.getByRole('navigation', { name: 'Notebook areas' });
  if (await notebookAreas.isVisible().catch(() => false)) {
    await notebookAreas.getByRole('button', { name: 'Tools', exact: true }).click();
  }
  const appMaterialRow = page.locator('.study-material-row[data-artifact-id="a1"]');
  if (await appMaterialRow.isVisible().catch(() => false)) {
    await appMaterialRow.click({ button: 'right' });
    await expect(page.getByRole('menu', { name: 'Material actions' })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: 'Save as note', exact: true })).toBeVisible();
    await checkSurface(page, `${tag} context-notebook-material`);
    await page.keyboard.press('Escape');
  }
  await page.keyboard.press('Control+2');
  await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'graph', {
    timeout: 20000,
  });

  const graph = page.locator('[data-region="graph"]');
  await expect(graph.locator('g[data-node-id="Loose.md"]')).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(180);
  await checkSurface(page, `${tag} graph-2d`);

  await graph.locator('g[data-node-id="Loose.md"] circle.node-circle').click({
    button: 'right',
    force: true,
  });
  await expect(page.getByRole('menu', { name: 'Graph actions' })).toBeVisible();
  await checkSurface(page, `${tag} context-graph-node`);
  await page.keyboard.press('Escape');

  await graph.locator('.graph-canvas').click({ button: 'right', position: { x: 8, y: 8 } });
  await expect(page.getByRole('menu', { name: 'Graph actions' })).toBeVisible();
  await checkSurface(page, `${tag} context-graph-canvas`);
  await page.keyboard.press('Escape');

  await graph.getByRole('button', { name: 'Show graph layers' }).click();
  await expect(page.getByRole('menu', { name: 'Show graph layers' })).toBeVisible();
  await checkSurface(page, `${tag} graph-layers`);
  await page.keyboard.press('Escape');

  // Regular 3D graph.
  await graph.getByRole('button', { name: '3D Graph' }).click();
  await expect(graph.locator('canvas')).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(600);
  await checkSurface(page, `${tag} graph-3d`);
  await graph.getByRole('button', { name: '2D Graph' }).click();
  await expect(graph.locator('.graph-canvas')).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(150);

  // Graph + Topics split -> single Topics -> Topics context menus.
  await page.keyboard.press('Control+3');
  await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'graph+topics', {
    timeout: 20000,
  });
  await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(220);
  await checkSurface(page, `${tag} split-graph-topics`);

  await page.keyboard.press('Control+5');
  await expect(page.locator('[data-region="notebook"]')).toBeVisible({ timeout: 25000 });
  await page.keyboard.press('Control+3');
  await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'topics', {
    timeout: 20000,
  });

  const topics = page.locator('[data-region="topics"]');
  await expect(topics.getByText(/topics · /)).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(160);
  await checkSurface(page, `${tag} topics`);

  await topics.locator('[data-topic-tag="research"] .topics-group-row').click({ button: 'right' });
  await expect(page.getByRole('menu', { name: 'Topic actions' })).toBeVisible();
  await checkSurface(page, `${tag} context-topic`);
  await page.keyboard.press('Escape');

  const topicNote = topics.locator('.topics-note-row[data-note-title="Note"]');
  if (!(await topicNote.isVisible().catch(() => false))) {
    await topics.locator('.topics-group-toggle').filter({ hasText: '@research' }).first().click();
  }
  if (await topicNote.isVisible().catch(() => false)) {
    await topicNote.click({ button: 'right' });
    await expect(page.getByRole('menu', { name: 'Topic note actions' })).toBeVisible();
    await checkSurface(page, `${tag} context-topic-note`);
    await page.keyboard.press('Escape');
  }

  // Notes + Topics split.
  await page.keyboard.press('Control+1');
  await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+topics', {
    timeout: 20000,
  });
  await expect(page.locator('[data-region="editor"]')).toBeVisible();
  await page.waitForTimeout(220);
  await checkSurface(page, `${tag} split-editor-topics`);
  await page.keyboard.press('Control+5');
  await expect(page.locator('[data-region="notebook"]')).toBeVisible({ timeout: 25000 });
  await page.keyboard.press('Control+1');
  await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor', {
    timeout: 20000,
  });

  // AI assistant (empty), chat context menu, Research panel.
  await setAiVisible(page, true);
  const assistant = page.locator('.study-assistant');
  await expect(assistant).toBeVisible({ timeout: 20000 });
  await expect(assistant.getByText('Ask your sources', { exact: true })).toBeVisible({ timeout: 20000 });
  await checkSurface(page, `${tag} assistant-empty`);

  const chatViewport = assistant.locator('.study-chat .message-scroller__viewport').first();
  if (await chatViewport.isVisible().catch(() => false)) {
    await chatViewport.click({ button: 'right', position: { x: 24, y: 24 } });
    const chatMenu = page.getByRole('menu', { name: 'Chat actions' });
    if (await chatMenu.isVisible().catch(() => false)) {
      await checkSurface(page, `${tag} context-assistant-chat`);
      await page.keyboard.press('Escape');
    }
  }

  await assistant.getByRole('button', { name: 'Search options' }).click();
  const searchMenu = page.getByRole('menu', { name: 'Search options' });
  await expect(searchMenu).toBeVisible();
  await checkSurface(page, `${tag} assistant-search-menu`);
  await searchMenu.getByRole('menuitemcheckbox', { name: 'Quick research' }).click();
  await assistant.getByLabel('Message', { exact: true }).fill('Research learning');
  await assistant.getByRole('button', { name: 'Send', exact: true }).click();
  const research = page.getByRole('region', { name: 'Research' });
  await expect(research).toBeVisible({ timeout: 20000 });
  await page.waitForTimeout(300);
  await checkSurface(page, `${tag} research-panel`);
  await research.getByRole('button', { name: 'Close research' }).click();
  await expect(research).toHaveCount(0);

  // Ingest modal: Web then Files tab.
  await page.keyboard.press('Control+Shift+I');
  const ingest = page.getByRole('dialog', { name: 'Import content' });
  await expect(ingest).toBeVisible({ timeout: 15000 });
  await checkSurface(page, `${tag} ingest-web`, { scope: 'dialog[open]' });
  const tabs = ingest.getByRole('tablist', { name: 'Import source' });
  await tabs.getByRole('tab', { name: /Files/ }).click();
  await checkSurface(page, `${tag} ingest-files`, { scope: 'dialog[open]' });
  await ingest.getByRole('button', { name: 'Close import dialog' }).click();
  await expect(ingest).toBeHidden();

  // Toast message center.
  await page.evaluate(async () => {
    const mod = await import(/* @vite-ignore */ '/src/services/toast.ts');
    mod.toast.show('Saved to vault.', { key: 'sweep-info', tone: 'info', title: 'Notebook update', dismissible: true, durationMs: 0 });
    mod.toast.show('Export saved.', {
      key: 'sweep-success',
      tone: 'success',
      action: { label: 'Open', onClick: () => undefined },
      dismissible: true,
      durationMs: 0,
    });
    mod.toast.show('Some sources are missing.', { key: 'sweep-warning', tone: 'warning', title: 'Coverage limited', dismissible: true, durationMs: 0 });
    mod.toast.show('Could not save the note.', { key: 'sweep-error', tone: 'error', title: 'Save failed', dismissible: true, durationMs: 0 });
  });
  await expect(page.locator('[data-toast-center] .toast')).toHaveCount(4);
  await checkSurface(page, `${tag} toast-center`, { scope: '[data-toast-center]' });
  await page.evaluate(async () => {
    const mod = await import(/* @vite-ignore */ '/src/services/toast.ts');
    mod.toast.dismissAll();
  });
  await expect(page.locator('[data-toast-center] .toast')).toHaveCount(0);
}

/* ------------------------------------------------------------------------- */
/* Notebook surfaces                                                         */
/* ------------------------------------------------------------------------- */

async function sweepNotebook(
  page: Page,
  cfg: ThemeCfg,
) {
  await page.setViewportSize(VIEWPORTS[0]);
  await page.goto(`${STUDY}?${themeParams(cfg)}&library`);
  await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible({
    timeout: 30000,
  });

  const materials: Array<{ name: RegExp; kind: string; wait?: () => Promise<void>; extra?: () => Promise<void> }> = [
    { name: /Thirukkural Structure/, kind: 'flashcards' },
    { name: /^Learning check/, kind: 'quiz' },
    { name: /Learning comparison/, kind: 'table' },
    { name: /Connected ideas/, kind: 'mindmap' },
    {
      name: /A conversation about learning/,
      kind: 'podcast',
      wait: async () => {
        await expect(page.locator('.study-tts-badge')).toContainText('Ready', { timeout: 15000 });
      },
    },
    {
      name: /Introduction to the Thirukkural/,
      kind: 'slides',
      wait: async () => {
        await expect(page.locator('.study-slide')).toBeVisible({ timeout: 15000 });
      },
      extra: async () => {
        const firstThumb = page.getByRole('button', { name: /^Slide 1:/ });
        if (await firstThumb.isVisible().catch(() => false)) await firstThumb.click();
        await page.getByRole('button', { name: 'Next slide' }).click();
        await expect(page.getByRole('heading', { name: 'Testing fundamentals', exact: true })).toBeVisible();
        const tag = `${cfg.theme}-${cfg.id}-${await page.evaluate(() => window.innerWidth)}`;
        await checkSurface(page, `${tag} material-slides-2`);
      },
    },
  ];

  for (const viewport of VIEWPORTS) {
    const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
    await page.setViewportSize(viewport);
    await page.waitForTimeout(160);

    const backToLibrary = page.getByRole('button', { name: 'Back to notebooks' });
    if (await backToLibrary.isVisible().catch(() => false)) {
      await backToLibrary.click();
    }
    await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible({
      timeout: 20000,
    });
    await checkSurface(page, `${tag} notebook-library`);

    await page.getByRole('button', { name: /Open notebook/ }).first().click();
    await expect(page.locator('.study-panel')).toHaveCount(2, { timeout: 20000 });
    await page.waitForTimeout(140);
    await checkSurface(page, `${tag} notebook-chat-tools`);

    const areas = page.getByRole('navigation', { name: 'Notebook areas' });
    const openTools = async () => {
      if (await areas.isVisible().catch(() => false)) {
        await areas.getByRole('button', { name: 'Tools', exact: true }).click();
        await page.waitForTimeout(80);
      }
    };
    await openTools();

    for (const material of materials) {
      await openTools();
      const row = page.getByRole('button', { name: material.name }).first();
      await expect(row).toBeVisible({ timeout: 20000 });
      await row.click();
      await expect(page.locator('.study-artifact:visible').first()).toBeVisible({ timeout: 20000 });
      if (material.wait) await material.wait();
      await checkSurface(page, `${tag} material-${material.kind}`);
      if (material.extra) await material.extra();
      const back = page.locator('.study-viewer-back button');
      if (await back.isVisible().catch(() => false)) {
        await back.click();
      } else {
        await openTools();
      }
      await expect(page.locator('.study-material-row').first()).toBeVisible({ timeout: 20000 });
    }
  }
}

/* ------------------------------------------------------------------------- */
/* Settings, in-app ingestion log                                            */
/* ------------------------------------------------------------------------- */

const SETTINGS_SECTIONS = [
  'Vault & Ingestion',
  'AI assistant',
  'Appearance',
  'Graph',
  'Editor',
  'Linking & Search',
  'System',
];

async function sweepSettings(page: Page, cfg: ThemeCfg) {
  await page.setViewportSize(VIEWPORTS[0]);
  await page.goto(`${SETTINGS}?${themeParams(cfg)}`);
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 30000 });
  for (const viewport of VIEWPORTS) {
    const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
    await page.setViewportSize(viewport);
    await page.waitForTimeout(120);
    for (const section of SETTINGS_SECTIONS) {
      await overlay.locator('.settings-page-nav').getByRole('button', { name: section, exact: true }).click();
      await page.waitForTimeout(70);
      await checkSurface(page, `${tag} settings-${section}`, { scope: '.settings-page-overlay' });
    }
  }
}

async function sweepIngestionLog(page: Page, cfg: ThemeCfg) {
  await page.setViewportSize(VIEWPORTS[0]);
  await page.goto(`${APP}?${themeParams(cfg)}&view=editor`);
  await waitSettled(page);
  await expect
    .poll(() => page.evaluate(() => (window as any).fixtureEventCount?.('ingestion-progress') ?? 0), {
      timeout: 15000,
    })
    .toBeGreaterThan(0);
  await expect
    .poll(() => page.evaluate(() => (window as any).fixtureEventCount?.('ingestion-progress') ?? 0), {
      timeout: 10000,
    })
    .toBe(1);
  await expect
    .poll(() => page.evaluate(() => document.documentElement.className))
    .toContain(`theme-${cfg.theme}`);
  await expect
    .poll(() => page.evaluate(() => document.documentElement.className))
    .toContain(cfg.variant === 'pure-black' ? 'dark-pure-black' : `mode-${cfg.mode}`);
  await page.locator('.sidebar').getByRole('button', { name: /Open \/ close ingestion logs/ }).click();
  const panel = page.locator('.ingestion-log-panel');
  await expect(panel).toBeVisible({ timeout: 15000 });
  // Drop the boot-time extractor probe line so the sweep audits the seeded states.
  await panel.locator('button[title="Clear logs"]').click();
  await expect(panel.getByText('No matching log entries.')).toBeVisible();
  await page.evaluate(() => {
    const emit = (window as any).fixtureEmit;
    emit('ingestion-progress', '1/2 Imported Research/Field notes.md');
    emit('ingestion-progress', '2/2 done indexing 2 notes and 4 blocks');
    emit('ingestion-error', 'warn: Fixture extractor warning');
    emit('ingestion-error', 'Error: Could not extract remote.pdf');
  });
  await expect(panel.getByText('4 / 4 entries')).toBeVisible({ timeout: 10000 });
  for (const viewport of VIEWPORTS) {
    const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
    await page.setViewportSize(viewport);
    await page.waitForTimeout(120);
    await checkSurface(page, `${tag} ingestion-log-panel`, {
      scope: '.ingestion-log-panel',
    });
  }
}

/* ------------------------------------------------------------------------- */
/* Full sweep matrix: two parallelizable tests per theme, all 4 viewports    */
/* ------------------------------------------------------------------------- */

async function primeSweepPage(page: Page) {
  page.setDefaultTimeout(45000);
  await page.addInitScript(() => {
    try {
      const brain = location.search.includes('graph3d=brain');
      localStorage.setItem('prism_graph_mode', brain ? '3d' : '2d');
      if (brain) localStorage.removeItem('prism_graph_topics');
    } catch {
      /* ignore */
    }
  });
}

for (const cfg of THEME_CFGS) {
  test(`full sweep workspace ${cfg.theme} ${cfg.id}`, async ({ page }) => {
    test.setTimeout(540000);
    await primeSweepPage(page);

    // 1) Main app surfaces (one boot, resized through all viewports).
    await page.setViewportSize(VIEWPORTS[0]);
    await page.goto(`${APP}?${themeParams(cfg)}&view=editor`);
    await waitSettled(page);
    await setAiVisible(page, false);
    await page.locator('[data-note-path="/vault/Loose.md"]').click();
    await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible({ timeout: 20000 });
    for (const viewport of VIEWPORTS) {
      const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
      await sweepMainAppAtViewport(page, viewport, tag);
    }

    // 2) Active conversation (configured).
    await page.setViewportSize(VIEWPORTS[0]);
    await page.goto(`${APP}?${themeParams(cfg)}&view=editor&chats`);
    await waitSettled(page);
    const assistant = page.locator('.study-assistant');
    await expect(assistant).toBeVisible({ timeout: 20000 });
    const conversation = assistant.getByRole('combobox', { name: 'Conversation' });
    await expect(conversation).toBeVisible({ timeout: 20000 });
    await conversation.selectOption('chat-fixture');
    const assistantMessage = page.locator('[data-chat-message-id="msg-assistant"]');
    await expect(assistantMessage).toBeVisible({ timeout: 20000 });
    for (const viewport of VIEWPORTS) {
      const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
      await page.setViewportSize(viewport);
      await page.waitForTimeout(160);
      await checkSurface(page, `${tag} assistant-active`);
      if (await assistantMessage.isVisible().catch(() => false)) {
        await assistantMessage.click({ button: 'right', position: { x: 24, y: 14 }, force: true });
        const menu = page.getByRole('menu', { name: 'Message actions' });
        if (await menu.isVisible().catch(() => false)) {
          await checkSurface(page, `${tag} context-assistant-message`);
          await page.keyboard.press('Escape');
        }
      }
    }

    // 3) Unconfigured onboarding + existing conversation callout.
    await page.setViewportSize(VIEWPORTS[0]);
    await page.goto(`${APP}?${themeParams(cfg)}&view=editor&chats&unconfigured`);
    await waitSettled(page);
    await expect(assistant).toBeVisible({ timeout: 20000 });
    const onboarding = assistant.getByRole('region', { name: 'AI provider setup' });
    await expect(onboarding).toBeVisible({ timeout: 20000 });
    for (const viewport of VIEWPORTS) {
      const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
      await page.setViewportSize(viewport);
      await page.waitForTimeout(160);
      await checkSurface(page, `${tag} assistant-onboarding`);
    }
    await page.setViewportSize(VIEWPORTS[0]);
    await assistant.getByRole('combobox', { name: 'Conversation' }).selectOption('chat-fixture');
    await expect(assistantMessage).toBeVisible({ timeout: 20000 });
    await expect(assistant.locator('.study-chat__config-callout')).toBeVisible();
    for (const viewport of VIEWPORTS) {
      const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
      await page.setViewportSize(viewport);
      await page.waitForTimeout(160);
      await checkSurface(page, `${tag} assistant-unconfigured`);
    }

    // 4) Brain 3D (one boot, resized through all viewports).
    await page.setViewportSize(VIEWPORTS[0]);
    await page.evaluate(() => {
      try {
        localStorage.setItem('prism_graph_mode', '3d');
        localStorage.removeItem('prism_graph_topics');
      } catch {
        /* ignore */
      }
    });
    await page.goto(`${APP}?${themeParams(cfg)}&view=graph&graph3d=brain&braindisplay=living`);
    await waitSettled(page);
    await setAiVisible(page, false);
    await expect(page.locator('[data-region="graph"]')).toBeVisible({ timeout: 30000 });
    await expect(page.locator('[data-brain-graph]')).toBeVisible({ timeout: 30000 });
    for (const viewport of VIEWPORTS) {
      const tag = `${cfg.theme}-${cfg.id}-${viewport.width}`;
      await page.setViewportSize(viewport);
      await page.waitForTimeout(400);
      await checkSurface(page, `${tag} graph-brain-3d`);
      await page.locator('[data-brain-graph]').click({ button: 'right', position: { x: 10, y: 10 }, noWaitAfter: true });
      const brainMenu = page.getByRole('menu', { name: 'Graph actions' });
      if (await brainMenu.isVisible().catch(() => false)) {
        await checkSurface(page, `${tag} context-graph-brain`);
        await page.keyboard.press('Escape');
      }
    }
  });

  test(`full sweep notebook and settings ${cfg.theme} ${cfg.id}`, async ({ page }) => {
    test.setTimeout(360000);
    await primeSweepPage(page);

    // 5) Notebook library, Chat | Tools, all study materials.
    await sweepNotebook(page, cfg);
    // 6) All 7 Settings sections.
    await sweepSettings(page, cfg);
    // 7) In-app ingestion-log panel.
    await sweepIngestionLog(page, cfg);
  });
}

/* ------------------------------------------------------------------------- */
/* Stress edge cases                                                         */
/* ------------------------------------------------------------------------- */

const EXTREME_ACCENTS = ['#ffffff', '#ffff00', '#000000', '#ff2a6d'] as const;

for (const cfg of THEME_CFGS) {
  test(`stress accents and long titles ${cfg.theme} ${cfg.id}`, async ({ page }) => {
    test.setTimeout(180000);
    // Long 80-char continuous ASCII + Arabic RTL + CJK + Tamil titles, at desktop.
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(`${APP}?${themeParams(cfg)}&view=editor&stress-titles`);
    await waitSettled(page);
    const firstNote = page.locator('.sidebar [data-note-path]').first();
    await expect(firstNote).toBeVisible({ timeout: 20000 });
    await firstNote.click();
    await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible({ timeout: 20000 });
    await page.waitForTimeout(180);
    await checkSurface(page, 'stress-long-titles-1440');

    // Notes + Topics split with the long topic titles visible.
    await page.keyboard.press('Control+3');
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+topics', {
      timeout: 20000,
    });
    await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 20000 });
    await page.waitForTimeout(220);
    await checkSurface(page, 'stress-long-topic-titles-1440');

    // Extreme user accent colours must stay legible across the app chrome.
    for (const accent of EXTREME_ACCENTS) {
      await page.evaluate(async (color) => {
        const mod = await import(/* @vite-ignore */ '/src/utils/accentColor.ts');
        mod.applyAccentColor(color, { hoverGlow: color });
      }, accent);
      await page.waitForTimeout(650);
      await checkSurface(page, `stress-accent-${accent}-1440`);
    }

    // Narrow 420px: open the note while the sidebar is still expanded, then
    // shrink the window so the sidebar collapses to the rail (same responsive
    // state a narrow desktop window lands in).
    await page.setViewportSize({ width: 1440, height: 960 });
    await page.goto(`${APP}?${themeParams(cfg)}&view=editor&stress-titles`);
    await waitSettled(page);
    await page.locator('.sidebar [data-note-path]').first().click();
    await expect(page.locator('[data-region="editor"] .cm-content')).toBeVisible({ timeout: 20000 });
    await page.setViewportSize({ width: 420, height: 850 });
    await setAiVisible(page, false);
    await page.waitForTimeout(180);
    await checkSurface(page, 'stress-long-titles-420');
    await page.keyboard.press('Control+3');
    await expect(page.locator('.note-graph-workspace')).toHaveAttribute('data-panes', 'editor+topics', {
      timeout: 20000,
    });
    await expect(page.locator('[data-region="topics"]')).toBeVisible({ timeout: 20000 });
    await page.waitForTimeout(220);
    await checkSurface(page, 'stress-long-topic-titles-420');
  });
}
