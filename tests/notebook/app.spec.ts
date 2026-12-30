import { test, expect, type Locator, type Page } from '@playwright/test';
import { openConversationMenu } from './assistant-menu';

const url = '/tests/notebook/app-harness.html';

test('splash shows the app version', async ({ page }) => {
  await page.goto(url);
  await expect(page.locator('.splash-version')).toHaveText(/^v\d+\.\d+\.\d+$/);
});

// ---- Startup splash glass --------------------------------------------------

async function installSplashProbe(page: Page) {
  await page.addInitScript(() => {
    const state: any = {
      firstFrame: null,
      presentationHistory: [],
      bootFinishedAt: null,
      crossfadeAt: null,
      cssMorphAt: null,
    };
    (window as any).__splashProbe = state;
    let lastPresentation: string | null = null;
    const scan = () => {
      const container = document.querySelector('.splash-screen-container');
      if (container) {
        if (!state.firstFrame) {
          const glass = container.querySelector('.splash-glass') as HTMLElement | null;
          const lens = container.querySelector('.splash-glass-lens') as HTMLElement | null;
          if (glass) {
            const lensStyle = lens ? getComputedStyle(lens) : null;
            state.firstFrame = {
              t: performance.now(),
              presentation: container.getAttribute('data-splash-presentation'),
              htmlClass: document.documentElement.className,
              lensClipPath: lensStyle?.clipPath ?? null,
              lensBorderRadius: lensStyle?.borderRadius ?? null,
            };
          }
        }
        const value = container.getAttribute('data-splash-presentation');
        if (value !== lastPresentation) {
          lastPresentation = value;
          state.presentationHistory.push({ value, t: performance.now() });
          if (value === 'crossfade' && state.crossfadeAt == null) {
            state.crossfadeAt = performance.now();
          }
          if (value === 'css-morph' && state.cssMorphAt == null) {
            state.cssMorphAt = performance.now();
          }
        }
      }
      if (state.bootFinishedAt == null && document.querySelector('.app-shell-reveal')) {
        state.bootFinishedAt = performance.now();
      }
    };
    const observe = () => {
      new MutationObserver(scan).observe(document.documentElement || document, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ['data-splash-presentation', 'class'],
      });
      scan();
    };
    if (document.documentElement) observe();
    else document.addEventListener('DOMContentLoaded', observe, { once: true });
  });
}

/** Hold KHR_parallel_shader_compile completion false until the test releases it. */
async function installSlowSplashShader(page: Page) {
  await page.addInitScript(() => {
    const state = { polls: 0, earlyStatusReads: 0, release: false };
    (window as any).__splashShader = state;
    const proto = WebGL2RenderingContext.prototype as any;
    const originalGetExtension = proto.getExtension;
    proto.getExtension = function (name: string) {
      if (name === 'KHR_parallel_shader_compile') {
        return { COMPLETION_STATUS_KHR: 0x91b1 };
      }
      return originalGetExtension.call(this, name);
    };
    const originalShaderParameter = proto.getShaderParameter;
    proto.getShaderParameter = function (shader: WebGLShader, pname: number) {
      if (pname === 0x91b1) {
        state.polls++;
        return state.release;
      }
      if (pname === 0x8b81 && !state.release) state.earlyStatusReads++;
      return originalShaderParameter.call(this, shader, pname);
    };
    const originalProgramParameter = proto.getProgramParameter;
    proto.getProgramParameter = function (program: WebGLProgram, pname: number) {
      if (pname === 0x91b1) {
        state.polls++;
        return state.release;
      }
      if (pname === 0x8b82 && !state.release) state.earlyStatusReads++;
      return originalProgramParameter.call(this, program, pname);
    };
  });
}

/**
 * Wrap every WebGL2 context method. Shader completion waits for `release`;
 * every call is timestamped so the test can verify nothing except completion
 * queries touches the context while an abandoned compile is still pending.
 */
async function installGlCallProbe(page: Page) {
  await page.addInitScript(() => {
    const state: any = {
      calls: [],
      release: false,
      firstCompletionTrueAt: null,
      compileSubmittedAt: null,
    };
    (window as any).__glCallProbe = state;
    const originalGetContext = HTMLCanvasElement.prototype.getContext;
    const proxies = new WeakMap<HTMLCanvasElement, WebGL2RenderingContext>();
    HTMLCanvasElement.prototype.getContext = function (
      this: HTMLCanvasElement,
      type: string,
      ...args: unknown[]
    ) {
      const context = (originalGetContext as any).call(this, type, ...args);
      if (String(type).toLowerCase() !== 'webgl2' || !context) return context;
      const cached = proxies.get(this);
      if (cached) return cached;
      const target = context as WebGL2RenderingContext;
      const proxy = new Proxy(target, {
        get(t, prop) {
          const value = Reflect.get(t, prop, t);
          if (typeof value !== 'function') return value;
          return (...callArgs: any[]) => {
            const now = performance.now();
            if (prop === 'compileShader') state.compileSubmittedAt = now;
            state.calls.push({ method: String(prop), pname: callArgs[1], t: now });
            if (prop === 'getExtension' && callArgs[0] === 'KHR_parallel_shader_compile') {
              return { COMPLETION_STATUS_KHR: 0x91b1 };
            }
            if (
              (prop === 'getShaderParameter' || prop === 'getProgramParameter') &&
              callArgs[1] === 0x91b1
            ) {
              if (state.release) {
                if (state.firstCompletionTrueAt === null) {
                  state.firstCompletionTrueAt = now;
                }
                return true;
              }
              return false;
            }
            return (value as (...rest: unknown[]) => unknown).apply(t, callArgs);
          };
        },
      });
      proxies.set(this, proxy as unknown as WebGL2RenderingContext);
      return proxy;
    } as typeof HTMLCanvasElement.prototype.getContext;
  });
}

test('splash glass starts as a sphere under the default theme', async ({ page }) => {
  test.setTimeout(45000);
  await installSplashProbe(page);
  await installSlowSplashShader(page);
  await page.goto(url);
  await page.waitForFunction(
    () => {
      const probe = (window as any).__splashProbe;
      return (
        probe?.firstFrame &&
        document.documentElement.classList.contains('theme-industrial') &&
        document
          .querySelector('.splash-screen-container')
          ?.getAttribute('data-splash-presentation') === 'waiting'
      );
    },
    null,
    { timeout: 15000 },
  );
  const info = await page.evaluate(() => {
    const probe = (window as any).__splashProbe;
    const lens = document.querySelector('.splash-glass-lens') as HTMLElement;
    const style = getComputedStyle(lens);
    const rect = lens.getBoundingClientRect();
    return {
      firstFrame: probe.firstFrame,
      lensClipPath: style.clipPath,
      lensBorderRadius: style.borderRadius,
      htmlClass: document.documentElement.className,
      rect: { width: rect.width, height: rect.height },
    };
  });
  expect(info.htmlClass).toContain('theme-industrial');
  // The theme forces border-radius to 0px; the sphere comes from clip-path.
  expect(info.firstFrame.lensClipPath).toMatch(/^circle\(/);
  expect(info.lensClipPath).toMatch(/^circle\(/);
  expect(info.lensBorderRadius).toBe('0px');
  expect(info.rect.width).toBeGreaterThan(0);
  expect(info.rect.height).toBeGreaterThan(0);
  await page.screenshot({ path: 'test-results/audit/splash-app-default-sphere.png' });
});

test('splash waits at most 700 ms for a slow shader before choosing CSS glass', async ({ page }) => {
  test.setTimeout(45000);
  await installSplashProbe(page);
  await installSlowSplashShader(page);
  await page.goto(url);
  await page.waitForFunction(() => (window as any).__splashProbe?.bootFinishedAt != null, null, {
    timeout: 15000,
  });
  await page.waitForFunction(() => (window as any).__splashProbe?.cssMorphAt != null, null, {
    timeout: 5000,
  });
  const timing = await page.evaluate(() => {
    const probe = (window as any).__splashProbe;
    return {
      boot: probe.bootFinishedAt,
      morph: probe.cssMorphAt,
      history: probe.presentationHistory.map((mark: any) => mark.value),
    };
  });
  const waited = timing.morph - timing.boot;
  console.log('SPLASH app grace wait ms', waited);
  expect(waited).toBeGreaterThanOrEqual(500);
  expect(waited).toBeLessThanOrEqual(1000);
  expect(timing.history).toContain('waiting');
  expect(timing.history).toContain('css-morph');
  expect(timing.history).not.toContain('crossfade');
  await page.waitForFunction(
    () =>
      document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
      'css-rest',
    null,
    { timeout: 6000 },
  );
});

test('splash cross-fades to WebGL when the shader finishes inside the 700 ms grace', async ({
  page,
}) => {
  test.setTimeout(45000);
  await installSplashProbe(page);
  await installSlowSplashShader(page);
  await page.goto(url);
  await page.waitForFunction(() => (window as any).__splashProbe?.bootFinishedAt != null, null, {
    timeout: 15000,
  });
  await page.waitForTimeout(100);
  const beforeRelease = await page.evaluate(() => ({
    presentation: document
      .querySelector('.splash-screen-container')
      ?.getAttribute('data-splash-presentation'),
  }));
  expect(beforeRelease.presentation).toBe('waiting');
  await page.evaluate(() => {
    (window as any).__splashShader.release = true;
  });
  await page.waitForFunction(() => (window as any).__splashProbe?.crossfadeAt != null, null, {
    timeout: 3000,
  });
  const timing = await page.evaluate(() => {
    const probe = (window as any).__splashProbe;
    const shader = (window as any).__splashShader;
    return {
      boot: probe.bootFinishedAt,
      crossfade: probe.crossfadeAt,
      history: probe.presentationHistory.map((mark: any) => mark.value),
      earlyStatusReads: shader.earlyStatusReads,
      polls: shader.polls,
    };
  });
  const elapsed = timing.crossfade - timing.boot;
  console.log('SPLASH app shader-ready crossfade ms', elapsed);
  expect(elapsed).toBeLessThanOrEqual(700);
  expect(timing.history).toContain('crossfade');
  expect(timing.history).not.toContain('css-morph');
  expect(timing.earlyStatusReads).toBe(0);
  expect(timing.polls).toBeGreaterThan(0);
});

test('shell mounts behind the splash without graph, topic, backfill or H1 sync calls before the splash is removed', async ({
  page,
}) => {
  test.setTimeout(45000);
  await page.addInitScript(() => {
    // Topics on, so the graph view would load topic groups if it mounted early.
    localStorage.setItem('prism_graph_topics', 'true');
    const probe: any = { sawSplash: false, shellAtRemoval: null, atRemoval: null };
    (window as any).__gateProbe = probe;
    const gated = (call: any) =>
      call.command === 'get_graph' ||
      call.command === 'get_graph_version' ||
      call.command === 'get_topic_groups' ||
      call.command === 'backfill_embeddings' ||
      ((call.command === 'read_file' || call.command === 'write_file') &&
        call.args?.filePath === '/vault/Research/Field notes.md');
    const scan = () => {
      const shell = document.querySelector('.app-shell-reveal');
      if (shell && probe.inertWhileHidden == null && shell.getAttribute('data-revealed') === 'false') {
        probe.inertWhileHidden = shell.hasAttribute('inert');
      }
      if (document.querySelector('.splash-screen-container')) {
        probe.sawSplash = true;
        return;
      }
      if (!probe.sawSplash || probe.atRemoval != null) return;
      const calls: any[] = (window as any).fixtureCalls ?? [];
      probe.shellAtRemoval = document.querySelector('.app-shell-reveal') != null;
      probe.atRemoval = { total: calls.length, gated: calls.filter(gated).map((c) => c.command) };
    };
    new MutationObserver(scan).observe(document, { childList: true, subtree: true });
  });
  await page.goto(`${url}?view=graph&h1-sync&slow-backfill`);
  await page.waitForFunction(() => (window as any).__gateProbe?.atRemoval != null, null, {
    timeout: 30000,
  });
  const probe = await page.evaluate(() => (window as any).__gateProbe);
  expect(probe.shellAtRemoval).toBe(true);
  // While the splash covers the shell it is inert: no focus, no screen-reader access.
  expect(probe.inertWhileHidden).toBe(true);
  expect(probe.atRemoval.gated).toEqual([]);
  // The gated work still runs once the splash is gone.
  await expect
    .poll(() =>
      page.evaluate(() =>
        ((window as any).fixtureCalls ?? []).some(
          (call: any) => call.command === 'get_graph' || call.command === 'get_graph_version',
        ),
      ),
    )
    .toBe(true);
  await expect
    .poll(() =>
      page.evaluate(() =>
        ((window as any).fixtureCalls ?? []).some((call: any) => call.command === 'backfill_embeddings'),
      ),
    )
    .toBe(true);
});

test('splash makes no other GL calls while abandoning a pending shader compile', async ({
  page,
}) => {
  test.setTimeout(45000);
  await installSplashProbe(page);
  await installGlCallProbe(page);
  await page.goto(url);
  // Boot finishes, the 700 ms grace expires, and the slow shader is abandoned.
  await page.waitForFunction(() => (window as any).__splashProbe?.cssMorphAt != null, null, {
    timeout: 15000,
  });
  // Let React unmount the WebGL component and its deferred dispose run.
  await page.waitForTimeout(500);
  const pending = await page.evaluate(() => {
    const probe = (window as any).__splashProbe;
    const gl = (window as any).__glCallProbe;
    const calls = gl.calls.filter(
      (call: any) => call.t > gl.compileSubmittedAt && gl.firstCompletionTrueAt == null,
    );
    const forbidden = calls.filter(
      (call: any) =>
        !(
          (call.method === 'getShaderParameter' || call.method === 'getProgramParameter') &&
          call.pname === 0x91b1
        ),
    );
    return {
      boot: probe.bootFinishedAt,
      cssMorphAt: probe.cssMorphAt,
      compileSubmittedAt: gl.compileSubmittedAt,
      release: gl.release,
      completionPolls: calls.length,
      forbidden,
    };
  });
  expect(pending.compileSubmittedAt).not.toBeNull();
  expect(pending.cssMorphAt).toBeGreaterThan(pending.compileSubmittedAt);
  expect(pending.release).toBe(false);
  expect(pending.completionPolls).toBeGreaterThan(0);
  expect(pending.forbidden, 'GL calls while an abandoned compile is pending').toEqual([]);

  // Release completion and verify cleanup only starts after completion reports done.
  await page.evaluate(() => {
    (window as any).__glCallProbe.release = true;
  });
  await page.waitForFunction(
    () =>
      (window as any).__glCallProbe.firstCompletionTrueAt != null &&
      (window as any).__glCallProbe.calls.some(
        (call: any) =>
          call.method === 'deleteShader' || call.method === 'deleteTexture',
      ),
    null,
    { timeout: 4000 },
  );
  const after = await page.evaluate(() => {
    const gl = (window as any).__glCallProbe;
    const cleanup = gl.calls.find(
      (call: any) =>
        call.t > gl.compileSubmittedAt && call.method === 'deleteShader',
    );
    const cleanupAt = cleanup?.t ?? null;
    const calls = gl.calls.filter(
      (call: any) =>
        call.t > gl.compileSubmittedAt && cleanupAt != null && call.t < cleanupAt,
    );
    const forbidden = calls.filter(
      (call: any) =>
        !(
          (call.method === 'getShaderParameter' || call.method === 'getProgramParameter') &&
          call.pname === 0x91b1
        ),
    );
    return {
      firstCompletionTrueAt: gl.firstCompletionTrueAt,
      cleanupAt,
      forbidden,
    };
  });
  expect(after.firstCompletionTrueAt).not.toBeNull();
  expect(after.cleanupAt).not.toBeNull();
  expect(after.cleanupAt).toBeGreaterThan(after.firstCompletionTrueAt);
  expect(after.forbidden, 'GL calls between compile start and completion').toEqual([]);
});

test('splash rests on the plain logo with no tile or box under the default theme', async ({
  page,
}) => {
  test.setTimeout(45000);
  await installSplashProbe(page);
  await installSlowSplashShader(page);
  await page.goto(url);
  await page.waitForFunction(
    () =>
      document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
      'css-rest',
    null,
    { timeout: 12000 },
  );
  const rest = await page.evaluate(() => {
    const pick = (selector: string) => {
      const el = document.querySelector(selector) as HTMLElement | null;
      if (!el) return null;
      const style = getComputedStyle(el);
      return {
        opacity: Number(style.opacity),
        clipPath: style.clipPath,
        backgroundColor: style.backgroundColor,
        boxShadow: style.boxShadow,
        borderWidth: style.borderWidth,
      };
    };
    const lens = document.querySelector('.splash-glass-lens') as HTMLElement | null;
    const logo = document.querySelector('.splash-glass-logo') as HTMLElement | null;
    return {
      htmlClass: document.documentElement.className,
      lens: pick('.splash-glass-lens'),
      logo: pick('.splash-glass-logo'),
      tile: pick('.splash-glass-tile'),
      depth: pick('.splash-glass-depth'),
      glare: pick('.splash-glass-glare'),
      rim: pick('.splash-glass-rim'),
      echo: pick('.splash-glass-echo'),
      refraction: pick('.splash-glass-refraction'),
      lensRect: lens
        ? { width: lens.getBoundingClientRect().width, height: lens.getBoundingClientRect().height }
        : null,
      logoRect: logo
        ? { width: logo.getBoundingClientRect().width, height: logo.getBoundingClientRect().height }
        : null,
    };
  });
  expect(rest.htmlClass).toContain('theme-industrial');
  expect(rest.lens?.clipPath).toBe('none');
  expect(rest.lens?.backgroundColor).toBe('rgba(0, 0, 0, 0)');
  expect(rest.lens?.boxShadow).toBe('none');
  expect(rest.lens?.borderWidth).toBe('0px');
  for (const part of [rest.tile, rest.depth, rest.glare, rest.rim, rest.echo, rest.refraction]) {
    expect(part, 'glass layer exists').not.toBeNull();
    expect(part!.opacity, 'glass layer hidden at rest').toBe(0);
  }
  expect(rest.logo?.opacity).toBe(1);
  expect(rest.lensRect?.width).toBeGreaterThan(0);
  expect(rest.logoRect?.width).toBeGreaterThan(0);
  await page.screenshot({ path: 'test-results/audit/splash-app-rest.png' });
});

// The real app boots behind the startup splash; the heavy UI mounts once boot
// finishes. Waiting for the composition's landing element is the readiness
// signal, and every test asserts the app never hit its error boundary.
const boot = async (page: Page, search: string, ready: Locator) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(`${url}${search}`);
  await expect(ready).toBeVisible({ timeout: 45000 });
  // Wait for the startup splash reveal to settle so pointer events reach the
  // live shell instead of the fading splash overlay.
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({ timeout: 20000 });
  return errors;
};

/** Rendered contrast of the shared notebook text tokens against the panel plane. */
const contrast = (page: Page, selector: string) => page.locator(selector).evaluate(el => {
  const luminance = (value: string) => {
    const [r, g, b] = value.match(/[\d.]+/g)!.slice(0, 3).map(Number).map(c => {
      const v = c / 255;
      return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return r * 0.2126 + g * 0.7152 + b * 0.0722;
  };
  const probe = document.createElement('span');
  el.append(probe);
  const read = (name: string) => { probe.style.color = `var(${name})`; return luminance(getComputedStyle(probe).color); };
  const background = read('--nb-panel');
  const text = read('--nb-text');
  const secondary = read('--nb-secondary');
  probe.remove();
  const ratio = (a: number, b: number) => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  return { text: ratio(text, background), secondary: ratio(secondary, background) };
});

test.describe('full application composition', () => {
  for (const theme of ['industrial', 'gloss']) for (const mode of ['light', 'dark']) {
    test(`notebook library in the app shell ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(90000);
      const errors = await boot(page, `?theme=${theme}&mode=${mode}`, page.getByRole('heading', { name: 'Notebooks', exact: true }));

      // App owns the theme classes; the fixture only supplies settings.
      const rootClass = await page.evaluate(() => document.documentElement.className);
      expect(rootClass).toContain(`theme-${theme}`);
      expect(rootClass).toContain(`mode-${mode}`);

      await expect(page.getByRole('group', { name: 'Notebook covers' })).toBeVisible();
      await expect(page.getByRole('button', { name: /Open notebook/ }).first()).toBeVisible();
      await expect(page.getByRole('button', { name: /^Add notebook/ })).toBeVisible();
      // The retired Advanced Notebook entry point must not come back.
      await expect(page.getByRole('button', { name: 'Advanced Notebook', exact: true })).toHaveCount(0);

      const ratios = await contrast(page, '.notebook-library');
      expect(ratios.text).toBeGreaterThanOrEqual(4.5);
      expect(ratios.secondary).toBeGreaterThanOrEqual(4.5);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);

      await page.screenshot({ path: `output/playwright/app-library-${theme}-${mode}.png` });
      expect(errors).toEqual([]);
    });

    test(`AI sidebar in the app shell ${theme} ${mode}`, async ({ page }) => {
      test.setTimeout(90000);
      const errors = await boot(page, `?theme=${theme}&mode=${mode}&view=editor`, page.locator('.study-assistant'));

      // The sidebar opens on the shared conversation, which owns the composer.
      const shared = page.locator('.study-assistant');
      await expect(shared.getByRole('combobox', { name: 'Chat model' })).toBeVisible();
      // The Agent toggle now lives in the conversation ⋮ menu, and the panel no
      // longer shows a vault-context label or a jump to the other chat view.
      await openConversationMenu(page);
      await expect(page.getByRole('button', { name: /Agent (ON|OFF)/ })).toBeVisible();
      await expect(shared.getByRole('button', { name: 'Open in other view' })).toHaveCount(0);
      await openConversationMenu(page);
      await expect(shared.getByText('Vault context')).toHaveCount(0);
      await expect(shared.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible();
      let ratios = await contrast(page, '.study-assistant');
      expect(ratios.text).toBeGreaterThanOrEqual(4.5);
      expect(ratios.secondary).toBeGreaterThanOrEqual(4.5);

      // All conversations use the same chat, with a direct settings control.
      await expect(shared.getByRole('button', { name: 'AI settings', exact: true })).toBeVisible();
      await expect(shared.getByRole('button', { name: 'Web and advanced tools' })).toHaveCount(0);
      await expect(page.locator('.ai-sidebar')).toHaveCount(0);
      await expect(shared.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible();

      await page.screenshot({ path: `output/playwright/app-sidebar-${theme}-${mode}.png` });
      expect(errors).toEqual([]);
    });
  }

  test('the AI assistant keeps the approval disclaimer in a popup', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?view=editor', page.locator('.study-assistant'));
    const shared = page.locator('.study-assistant');

    // New assistant chats start with Agent on; approval is an icon-only control.
    await openConversationMenu(page);
    await expect(page.getByRole('button', { name: 'Agent ON', exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    const approve = shared.getByRole('button', { name: 'Approve for me OFF' });
    await expect(approve).toBeVisible();
    await expect(approve).toHaveText('');
    await expect(approve).toHaveAttribute('title', 'Approve for me OFF');
    await approve.hover();

    await approve.click();
    const notice = shared.getByRole('dialog', { name: 'Approval details' });
    await expect(notice).toBeVisible();
    await expect(notice).toContainText('Vault changes auto-approve here; external requests still ask.');
    // The disclaimer is only in the popup, never parked under the composer.
    await expect(shared.getByText(/Vault changes auto-approve here/)).toHaveCount(1);

    // Escape dismisses it and leaves no inline copy behind.
    await page.keyboard.press('Escape');
    await expect(notice).toHaveCount(0);
    await expect(shared.getByText(/Vault changes auto-approve here/)).toHaveCount(0);

    // The info affordance beside the control reopens it.
    await shared.getByRole('button', { name: 'Approval details' }).click();
    await expect(notice).toBeVisible();

    // Turning Approve for me off closes the popup and drops the affordance.
    await shared.getByRole('button', { name: 'Approve for me ON' }).click();
    await expect(notice).toHaveCount(0);
    await expect(shared.getByRole('button', { name: 'Approval details' })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('AI assistant title aligns with the conversation selector', async ({ page }) => {
    test.setTimeout(90000);
    await boot(page, '?view=editor', page.locator('.study-assistant'));
    const shared = page.locator('.study-assistant');
    const conversations = shared.getByRole('combobox', { name: 'Conversation' });
    const verifyAlignment = async () => {
      // The assistant sidebar animates width for 180ms. Measure only once the
      // heading and conversation selector have reached their resting positions.
      await expect.poll(async () => {
        const [heading, selector] = await Promise.all([
          shared.locator('.study-toolbar h2').boundingBox(),
          conversations.boundingBox(),
        ]);
        if (!heading || !selector) return Number.POSITIVE_INFINITY;
        return Math.abs(heading.x - selector.x);
      }, { timeout: 5000 }).toBeLessThanOrEqual(1);
    };

    await verifyAlignment();
    await shared.getByRole('button', { name: 'Expand chat' }).click();
    await verifyAlignment();
    await page.setViewportSize({ width: 420, height: 850 });
    await verifyAlignment();

  });

  test('AI assistant Default model sends without requiring a saved profile ID', async ({ page }) => {
    test.setTimeout(90000);
    await boot(page, '?view=editor&gemini', page.locator('.study-assistant'));
    const shared = page.locator('.study-assistant');
    await expect(shared.getByRole('combobox', { name: 'Chat model' })).toContainText('Default model');
    await openConversationMenu(page);
    await page.getByRole('button', { name: 'Agent ON', exact: true }).click();
    await shared.getByRole('textbox', { name: 'Message', exact: true }).fill('Hello Gemini');
    await shared.getByRole('button', { name: 'Send', exact: true }).click();

    const calls = () => page.evaluate(() => (window as any).fixtureCalls as Array<{ command: string; args: any }>);
    await expect.poll(async () => (await calls()).some(call => call.command === 'study_chat')).toBe(true);
    const sent = (await calls()).find(call => call.command === 'study_chat')!;
    const saved = (await calls()).find(call => call.command === 'study_request' && call.args.action === 'setChatProvider')!;
    expect(saved.args.payload.providerId).toBe('');
    expect(sent.args.providerId).toBe('');
    expect(JSON.stringify([saved, sent])).not.toContain('fixture-only-key');
    await expect(shared.getByRole('alert')).toHaveCount(0);
  });

  test('an unconfigured AI assistant shows full onboarding instead of a disabled composer or duplicate alert', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?view=editor&unconfigured', page.locator('.study-assistant'));
    const shared = page.locator('.study-assistant');

    // Unconfigured: the full onboarding card replaces the cluttered disabled
    // composer, model chip, duplicate "No AI model" alert and approval note.
    await expect(shared.getByRole('region', { name: 'AI provider setup' })).toBeVisible();
    await expect(shared.getByRole('combobox', { name: 'Chat model' })).toHaveCount(0);
    await expect(shared.getByRole('textbox', { name: 'Message', exact: true })).toHaveCount(0);
    await expect(shared.getByText('No AI model is configured yet')).toHaveCount(0);
    await expect(shared.getByText('Vault changes wait for your approval.')).toHaveCount(0);
    await expect(shared.getByRole('alert')).toHaveCount(0);
    await expect(shared.getByRole('button', { name: 'Sign in with OpenRouter' })).toBeVisible();
    await expect(shared.getByRole('button', { name: 'Sign in with Google' })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('opening a notebook from the library loads the workspace panels', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '', page.getByRole('heading', { name: 'Notebooks', exact: true }));
    await page.getByRole('button', { name: /Learning across disciplines/ }).first().click();
    await expect(page.locator('.study-panel')).toHaveCount(2);
    await expect(page.getByRole('button', { name: 'Back to notebooks' })).toBeVisible();
    await expect(page.locator('[data-panel="chat"]').getByRole('combobox', { name: 'Chat model' })).toBeVisible();
    await page.getByRole('button', { name: 'Back to notebooks' }).click();
    await expect(page.getByRole('heading', { name: 'Notebooks', exact: true })).toBeVisible();
    await page.screenshot({ path: 'output/playwright/app-workspace.png' });
    expect(errors).toEqual([]);
  });

  test('the sidebar model picker keeps its choice out of the shared chat route', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?view=editor', page.locator('.study-assistant'));
    await page.getByRole('combobox', { name: 'Chat model' }).click();
    await page.getByRole('option', { name: /Other model/ }).click();
    // The selection applies to this conversation's next request…
    await expect(page.getByRole('combobox', { name: 'Chat model' })).toContainText('Other model');
    // …while the feature-specific route shared by other conversations stays untouched.
    expect(await page.evaluate(() => (window as any).fixtureCalls.some((c: any) =>
      c.command === 'save_runtime_config' && c.args?.config?.models?.routes?.CHAT === 'm2'))).toBe(false);
    expect(errors).toEqual([]);
  });

  test('folder and note context menus create notes in place and move them between folders', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?view=editor', page.locator('[data-folder-path="Research"]'));

    // "New Note Here" writes the note inside the clicked folder.
    await page.locator('[data-folder-path="Research"]').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'New Note Here', exact: true }).click();
    await page.getByRole('dialog').getByRole('textbox').fill('Field notes 2');
    await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click();
    await expect.poll(() => page.evaluate(() =>
      (window as any).fixtureCalls.find((c: any) => c.command === 'create_file')?.args.relativePath)).toBe('Research/Field notes 2.md');

    // Moving into a folder that already holds that note is rejected and the dialog stays open.
    await page.locator('[data-note-path$="Drafts/Field notes.md"]').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Move to Folder…', exact: true }).click();
    const move = page.getByRole('dialog', { name: 'Move note to folder' });
    const folderCombo = move.getByRole('combobox', { name: 'Vault folder', exact: true });
    await folderCombo.click();
    const folderSearch = page.getByLabel('Search vault folder', { exact: true });
    await expect(folderSearch).toBeFocused();
    await page.getByRole('option', { name: 'Research', exact: true }).click();
    await expect(folderCombo).toContainText('Research');
    await move.getByRole('button', { name: 'Move note', exact: true }).click();
    await expect(move.getByRole('alert')).toContainText('already exists in that folder');
    await expect(move).toBeVisible();

    // Keyboard navigation starts from the current selection and wraps to the root.
    await folderCombo.click();
    await expect(folderSearch).toBeFocused();
    await folderSearch.press('ArrowDown');
    await folderSearch.press('Enter');
    await expect(folderCombo).toContainText('Vault root');

    // Moving to the vault root succeeds.
    await move.getByRole('button', { name: 'Move note', exact: true }).click();
    await expect.poll(() => page.evaluate(() =>
      (window as any).fixtureCalls.find((c: any) => c.command === 'rename_file')?.args.newPath)).toBe('/vault/Field notes.md');
    expect(errors).toEqual([]);
  });

  test('renaming a note preserves body text that looks like a heading', async ({ page }) => {
    test.setTimeout(90000);
    const row = page.locator('[data-note-path="/vault/Loose.md"]');
    const errors = await boot(page, '?view=editor&research', row);
    const body =
      '# Loose\n\nIntro text.\n\nChapter 1 Overview\n\nBody paragraph that must stay put.\n';
    await page.evaluate((text) => {
      (window as any).fixtureNoteContents['/vault/Loose.md'] = text;
      (window as any).fixtureNoteContents['/vault/Loose renamed.md'] = text;
    }, body);

    await row.hover();
    await row.getByRole('button', { name: 'Rename Note', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Rename note' });
    await expect(dialog).toBeVisible();
    await dialog.getByRole('textbox').fill('Loose renamed');
    await dialog.getByRole('button', { name: 'OK', exact: true }).click();
    await expect(dialog).toHaveCount(0);

    // The title-only sync rewrites the H1 and leaves the body untouched: the
    // isolated `Chapter 1 Overview` line must never become an H2.
    await expect
      .poll(() =>
        page.evaluate(() =>
          (window as any).fixtureCalls
            .filter(
              (c: any) => c.command === 'write_file' && c.args.filePath === '/vault/Loose renamed.md'
            )
            .at(-1)?.args.content
        )
      )
      .toBe(
        '# Loose renamed\n\nIntro text.\n\nChapter 1 Overview\n\nBody paragraph that must stay put.\n'
      );
    expect(await page.evaluate(() => (window as any).fixtureNoteContents['/vault/Loose renamed.md'])).not.toContain(
      '## Chapter 1 Overview'
    );
    expect(errors).toEqual([]);
  });

  test('graph folder nodes exclude the vault root', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await boot(page, '?view=editor', page.locator('[data-folder-path="Research"]'));
    await page.getByRole('button', { name: /^More/ }).click();
    await page.getByRole('menuitemradio', { name: 'Graph', exact: true }).click();
    await expect(page.getByText('📁 Research', { exact: true })).toBeVisible();
    await expect(page.getByText('📁 A', { exact: true })).toBeVisible();
    // The vault root is the canvas, not a folder node.
    await expect(page.getByText('📁 Vault', { exact: true })).toHaveCount(0);
    expect(errors).toEqual([]);
  });
});
