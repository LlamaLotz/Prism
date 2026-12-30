import { test, expect, type Page } from '@playwright/test';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';

/**
 * Splash cold-start / fallback audit.
 *
 * Covers the first painted frame (CSS glass, never black), the async
 * WebGL shader path and its CSS->WebGL cross-fade, WebGL disabled, a slow
 * shader (stubbed KHR_parallel_shader_compile), lost context, reduced motion,
 * long boot and GL resource cleanup. Screenshots are evidence in
 * test-results/audit, not committed goldens.
 */

const OUT = resolve(fileURLToPath(new URL('../..', import.meta.url)), 'test-results', 'audit');
const HARNESS = '/tests/splash/harness.html';

type SplashEvent = { type: string; t: number; value?: boolean };
type PresentationMark = { value: string | null; t: number };

async function installProbe(page: Page) {
  await page.addInitScript(() => {
    const state: {
      containerAt: number | null;
      glassAt: number | null;
      glass: Record<string, unknown> | null;
      presentationHistory: PresentationMark[];
    } = {
      containerAt: null,
      glassAt: null,
      glass: null,
      presentationHistory: [],
    };
    (window as any).__firstFrame = state;
    let lastPresentation: string | null = null;
    const scan = () => {
      const container = document.querySelector('.splash-screen-container');
      if (!container) return;
      if (state.containerAt === null) {
        state.containerAt = performance.now();
        const glass = container.querySelector('.splash-glass') as HTMLElement | null;
        if (glass) {
          state.glassAt = performance.now();
          const rect = glass.getBoundingClientRect();
          const style = getComputedStyle(glass);
          const lens = glass.querySelector('.splash-glass-lens') as HTMLElement | null;
          const img = glass.querySelector('img') as HTMLImageElement | null;
          const lensRect = lens?.getBoundingClientRect();
          state.glass = {
            width: rect.width,
            height: rect.height,
            opacity: style.opacity,
            display: style.display,
            visibility: style.visibility,
            phase: glass.getAttribute('data-phase'),
            imgSrc: img?.getAttribute('src') ?? null,
            lens: lensRect
              ? {
                  x: lensRect.x,
                  y: lensRect.y,
                  width: lensRect.width,
                  height: lensRect.height,
                  centerX: lensRect.x + lensRect.width / 2,
                  centerY: lensRect.y + lensRect.height / 2,
                }
              : null,
          };
        }
      }
      const value = container.getAttribute('data-splash-presentation');
      if (value !== lastPresentation) {
        lastPresentation = value;
        state.presentationHistory.push({ value, t: performance.now() });
      }
    };
    const observe = () => {
      new MutationObserver(scan).observe(document.documentElement || document, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ['data-splash-presentation'],
      });
      scan();
    };
    if (document.documentElement) observe();
    else document.addEventListener('DOMContentLoaded', observe, { once: true });
  });
}

async function splashEvents(page: Page): Promise<SplashEvent[]> {
  return page.evaluate(() => (window as any).splashHarness.events);
}

async function setLoading(page: Page, value: boolean) {
  await page.evaluate((next) => (window as any).splashHarness.setLoading(next), value);
}

async function waitFinished(page: Page, timeout = 20000) {
  await page.waitForFunction(
    () => (window as any).splashHarness.visible === false,
    null,
    { timeout },
  );
}

/** Decode a screenshot in the page and measure maximum/mean luminance in a clip. */
async function luminance(
  page: Page,
  png: Buffer,
  clip: { x: number; y: number; width: number; height: number },
) {
  const b64 = png.toString('base64');
  return page.evaluate(
    async ({ data, region }) => {
      const img = new Image();
      img.src = `data:image/png;base64,${data}`;
      await img.decode();
      const canvas = document.createElement('canvas');
      canvas.width = img.width;
      canvas.height = img.height;
      const ctx = canvas.getContext('2d')!;
      ctx.drawImage(img, 0, 0);
      const pixels = ctx.getImageData(region.x, region.y, region.width, region.height).data;
      let sum = 0;
      let max = 0;
      let count = 0;
      for (let i = 0; i < pixels.length; i += 4 * 8) {
        const lum = 0.2126 * pixels[i] + 0.7152 * pixels[i + 1] + 0.0722 * pixels[i + 2];
        sum += lum;
        if (lum > max) max = lum;
        count++;
      }
      return { avg: sum / count, max };
    },
    { data: b64, region: clip },
  );
}

const CENTER_REGION = { x: 560, y: 320, width: 320, height: 320 };

test.describe('startup splash', () => {
  test('first paint is CSS glass, not black', async ({ page }) => {
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1&logo=blue-ac`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const frame = await page.evaluate(() => (window as any).__firstFrame);
    const glass = frame.glass as any;
    expect(glass, 'first commit must contain the CSS glass layer').not.toBeNull();
    expect(Number(glass.opacity)).toBeGreaterThan(0);
    expect(glass.visibility).not.toBe('hidden');
    expect(glass.display).not.toBe('none');
    expect(glass.width).toBeGreaterThan(0);
    expect(glass.height).toBeGreaterThan(0);
    expect(glass.imgSrc).toContain('blue-ac');
    // Centered exactly where the WebGL canvas sits.
    expect(Math.abs(glass.lens.centerX - 720)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(glass.lens.centerY - 480)).toBeLessThanOrEqual(1.5);

    const png = await page.screenshot({ path: resolve(OUT, 'splash-first-paint.png') });
    const lum = await luminance(page, png, CENTER_REGION);
    console.log('SPLASH first paint', JSON.stringify({ glass, lum }));
    expect(lum.max, 'first frame must not be black').toBeGreaterThan(80);
  });

  test('WebGL entrance cross-fades from CSS glass, morphs and fades', async ({ page }) => {
    test.setTimeout(45000);
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const first = await page.evaluate(() => (window as any).__firstFrame);
    expect(first.glass, 'CSS glass visible before WebGL is ready').not.toBeNull();

    await page
      .locator('.liquid-glass-logo[data-liquid-glass-ready]')
      .waitFor({ timeout: 20000 });
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'webgl',
      null,
      { timeout: 5000 },
    );
    await page.waitForFunction(
      () => {
        const glass = document.querySelector('.splash-glass') as HTMLElement | null;
        return glass !== null && getComputedStyle(glass).opacity === '0';
      },
      null,
      { timeout: 2000 },
    );
    const container = page.locator('.splash-screen-container');
    const cssState = await page.evaluate(() => {
      const glass = document.querySelector('.splash-glass') as HTMLElement;
      const canvas = document.querySelector('.liquid-glass-logo > canvas') as HTMLCanvasElement;
      const lens = glass.querySelector('.splash-glass-lens') as HTMLElement;
      const lensRect = lens.getBoundingClientRect();
      const canvasRect = canvas.getBoundingClientRect();
      return {
        glassOpacity: Number(getComputedStyle(glass).opacity),
        canvasOpacity: Number(getComputedStyle(canvas).opacity),
        lensCenterX: lensRect.x + lensRect.width / 2,
        lensCenterY: lensRect.y + lensRect.height / 2,
        canvasCenterX: canvasRect.x + canvasRect.width / 2,
        canvasCenterY: canvasRect.y + canvasRect.height / 2,
        canvasWidth: canvasRect.width,
        canvasHeight: canvasRect.height,
      };
    });
    expect(cssState.glassOpacity).toBe(0);
    expect(cssState.canvasOpacity).toBe(1);
    expect(Math.abs(cssState.lensCenterX - cssState.canvasCenterX)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(cssState.lensCenterY - cssState.canvasCenterY)).toBeLessThanOrEqual(1.5);
    expect(cssState.canvasWidth).toBeGreaterThan(0);
    expect(cssState.canvasHeight).toBeGreaterThan(0);
    await page.screenshot({ path: resolve(OUT, 'splash-webgl-intro.png') });

    await setLoading(page, false);
    await waitFinished(page);
    const timeline = await splashEvents(page);
    const fadeStart = timeline.find((event) => event.type === 'fadeStart');
    const finish = timeline.find((event) => event.type === 'finish');
    expect(fadeStart, 'fade starts').toBeTruthy();
    expect(finish, 'splash finishes').toBeTruthy();
    expect(finish!.t).toBeGreaterThan(fadeStart!.t);
    expect(finish!.t - fadeStart!.t).toBeGreaterThanOrEqual(400);
    expect(finish!.t - fadeStart!.t).toBeLessThan(900);
    await expect(container).toHaveCount(0);

    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).toContain('waiting');
    expect(history).toContain('crossfade');
    expect(history).toContain('webgl');
    // One entrance only: WebGL won the race, so the CSS morph never played.
    expect(history).not.toContain('css-morph');
  });

  test('WebGL disabled plays the CSS glass entrance and never a plain logo', async ({ page }) => {
    test.setTimeout(45000);
    await page.addInitScript(() => {
      const original = HTMLCanvasElement.prototype.getContext;
      HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, type: string, ...args: unknown[]) {
        if (String(type).toLowerCase().includes('webgl')) return null;
        return (original as any).call(this, type, ...args);
      } as typeof HTMLCanvasElement.prototype.getContext;
    });
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1&logo=white-ac`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const first = await page.evaluate(() => (window as any).__firstFrame);
    const glass = first.glass as any;
    expect(glass).not.toBeNull();
    expect(glass.imgSrc).toContain('white-ac');
    await expect(page.locator('.liquid-glass-logo-fallback')).toHaveCount(0);

    await page.waitForFunction(() => {
      const value = document
        .querySelector('.splash-screen-container')
        ?.getAttribute('data-splash-presentation');
      return value === 'css-morph' || value === 'css-rest';
    });
    await page.waitForTimeout(650);
    await page.screenshot({ path: resolve(OUT, 'splash-css-fallback-morph.png') });
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'css-rest',
      null,
      { timeout: 8000 },
    );
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-intro-done') ===
        'true',
      null,
      { timeout: 3000 },
    );
    // Loading is still running: splash stays up and the shine is armed.
    await page.waitForTimeout(500);
    expect((await splashEvents(page)).some((event) => event.type === 'finish')).toBe(false);
    await expect(page.locator('.splash-logo-shine[data-active="true"]')).toBeVisible();
    await page.screenshot({ path: resolve(OUT, 'splash-css-fallback-shine.png') });

    await setLoading(page, false);
    await waitFinished(page, 8000);
    const timeline = await splashEvents(page);
    const fadeStart = timeline.find((event) => event.type === 'fadeStart');
    const finish = timeline.find((event) => event.type === 'finish');
    expect(fadeStart && finish).toBeTruthy();
    expect(finish!.t).toBeGreaterThan(fadeStart!.t);
    expect(finish!.t - fadeStart!.t).toBeGreaterThanOrEqual(400);

    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).not.toContain('webgl');
    expect(history).not.toContain('crossfade');
    expect(history.filter((value: string) => value === 'css-morph')).toHaveLength(1);
    expect(history).toContain('css-rest');
    await expect(page.locator('.splash-screen-container')).toHaveCount(0);
  });

  test('failed shader compile falls back to the CSS glass entrance', async ({ page }) => {
    test.setTimeout(45000);
    await page.addInitScript(() => {
      const COMPILE = 0x8b81;
      const COMPLETION = 0x91b1;
      const proto = WebGL2RenderingContext.prototype as any;
      const originalShaderParameter = proto.getShaderParameter;
      proto.getShaderParameter = function (shader: WebGLShader, pname: number) {
        if (pname === COMPLETION) return true;
        if (pname === COMPILE) return false;
        return originalShaderParameter.call(this, shader, pname);
      };
      const originalInfoLog = proto.getShaderInfoLog;
      proto.getShaderInfoLog = function (shader: WebGLShader) {
        return originalInfoLog.call(this, shader) || 'forced shader compile failure';
      };
    });
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1`);
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-fallback') ===
        'true',
      null,
      { timeout: 5000 },
    );
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'css-morph',
      null,
      { timeout: 3000 },
    );
    await expect(page.locator('.liquid-glass-logo-fallback')).toHaveCount(0);
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-intro-done') ===
        'true',
      null,
      { timeout: 8000 },
    );
    await setLoading(page, false);
    await waitFinished(page, 5000);
    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).toContain('css-morph');
    expect(history).toContain('css-rest');
    expect(history).not.toContain('webgl');
  });

  test('loading already finished plays the CSS glass morph and fades', async ({ page }) => {
    test.setTimeout(45000);
    await installSlowShader(page);
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=0&logo=blue-ac`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const first = await page.evaluate(() => (window as any).__firstFrame);
    expect(first.glass).not.toBeNull();
    await waitFinished(page, 10000);
    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).toContain('css-morph');
    expect(history).toContain('css-rest');
    expect(history).not.toContain('crossfade');
    expect(history).not.toContain('webgl');
    const timeline = await splashEvents(page);
    const fadeStart = timeline.find((event) => event.type === 'fadeStart');
    const finish = timeline.find((event) => event.type === 'finish');
    expect(fadeStart && finish).toBeTruthy();
    expect(finish!.t - fadeStart!.t).toBeGreaterThanOrEqual(400);
  });

  function installSlowShader(page: Page) {
    return page.addInitScript(() => {
      const state = { polls: 0, earlyStatusReads: 0, release: false };
      (window as any).__slowShader = state;
      const COMPLETION = 0x91b1;
      const COMPILE = 0x8b81;
      const LINK = 0x8b82;
      const proto = WebGL2RenderingContext.prototype as any;
      const originalGetExtension = proto.getExtension;
      proto.getExtension = function (name: string) {
        if (name === 'KHR_parallel_shader_compile') return { COMPLETION_STATUS_KHR: COMPLETION };
        return originalGetExtension.call(this, name);
      };
      const originalShaderParameter = proto.getShaderParameter;
      proto.getShaderParameter = function (shader: WebGLShader, pname: number) {
        if (pname === COMPLETION) {
          state.polls++;
          return state.release;
        }
        if (pname === COMPILE && !state.release) state.earlyStatusReads++;
        return originalShaderParameter.call(this, shader, pname);
      };
      const originalProgramParameter = proto.getProgramParameter;
      proto.getProgramParameter = function (program: WebGLProgram, pname: number) {
        if (pname === COMPLETION) {
          state.polls++;
          return state.release;
        }
        if (pname === LINK && !state.release) state.earlyStatusReads++;
        return originalProgramParameter.call(this, program, pname);
      };
    });
  }

  test('slow shader: boot finishing first plays CSS morph and never waits for the shader', async ({
    page,
  }) => {
    test.setTimeout(45000);
    await installSlowShader(page);
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1&logo=grey-ac`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const first = await page.evaluate(() => (window as any).__firstFrame);
    expect(first.glass).not.toBeNull();
    await page.waitForFunction(() => (window as any).__slowShader.polls > 0, null, {
      timeout: 3000,
    });

    await setLoading(page, false);
    const releasedAt = Date.now();
    await waitFinished(page, 8000);
    const waited = Date.now() - releasedAt;
    console.log('SPLASH slow shader CSS finish ms', waited);
    // The CSS entrance (~1.8s) + hold/fade (~0.7s) completes without the shader.
    expect(waited).toBeLessThan(5000);
    const shader = await page.evaluate(() => (window as any).__slowShader);
    expect(shader.polls).toBeGreaterThan(0);
    expect(shader.earlyStatusReads, 'COMPILE_STATUS/LINK_STATUS read before completion').toBe(0);

    const timeline = await splashEvents(page);
    const fadeStart = timeline.find((event) => event.type === 'fadeStart');
    const finish = timeline.find((event) => event.type === 'finish');
    expect(fadeStart && finish).toBeTruthy();
    expect(finish!.t - fadeStart!.t).toBeGreaterThanOrEqual(400);
    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).toContain('css-morph');
    expect(history).toContain('css-rest');
    expect(history).not.toContain('webgl');
    expect(history).not.toContain('crossfade');
  });

  test('slow shader: when it completes while still loading it cross-fades to WebGL', async ({
    page,
  }) => {
    test.setTimeout(45000);
    await installSlowShader(page);
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    await page.waitForFunction(() => (window as any).__slowShader.polls > 0, null, {
      timeout: 3000,
    });
    // Still waiting on the shader: CSS glass visible, no black, no dismiss.
    const waiting = await page.evaluate(() => {
      const glass = document.querySelector('.splash-glass') as HTMLElement;
      const container = document.querySelector('.splash-screen-container');
      return {
        opacity: Number(getComputedStyle(glass).opacity),
        presentation: container?.getAttribute('data-splash-presentation'),
      };
    });
    expect(waiting.opacity).toBeGreaterThan(0);
    expect(waiting.presentation).toBe('waiting');
    await page.screenshot({ path: resolve(OUT, 'splash-css-waiting.png') });

    await page.evaluate(() => {
      (window as any).__slowShader.release = true;
    });
    await page
      .locator('.liquid-glass-logo[data-liquid-glass-ready]')
      .waitFor({ timeout: 8000 });
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'webgl',
      null,
      { timeout: 5000 },
    );
    const shader = await page.evaluate(() => (window as any).__slowShader);
    expect(shader.polls).toBeGreaterThan(0);
    expect(shader.earlyStatusReads, 'COMPILE_STATUS/LINK_STATUS read before completion').toBe(0);
    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).toContain('waiting');
    expect(history).toContain('crossfade');
    expect(history).toContain('webgl');
    expect(history).not.toContain('css-morph');

    await setLoading(page, false);
    await waitFinished(page, 12000);
    await expect(page.locator('.splash-screen-container')).toHaveCount(0);
  });

  test('lost WebGL context falls back to CSS glass at the same phase', async ({ page }) => {
    test.setTimeout(45000);
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1`);
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'webgl',
      null,
      { timeout: 15000 },
    );
    const lost = await page.evaluate(() => {
      const canvas = document.querySelector('.liquid-glass-logo > canvas') as HTMLCanvasElement;
      const gl = canvas.getContext('webgl2');
      const extension = gl?.getExtension('WEBGL_lose_context');
      if (!extension) return false;
      extension.loseContext();
      return true;
    });
    expect(lost).toBe(true);
    await page.waitForFunction(() => {
      const container = document.querySelector('.splash-screen-container');
      const presentation = container?.getAttribute('data-splash-presentation');
      return (
        container?.getAttribute('data-splash-fallback') === 'true' &&
        (presentation === 'css-morph' || presentation === 'css-rest')
      );
    }, null, { timeout: 4000 });
    await page.waitForFunction(
      () => Number(getComputedStyle(document.querySelector('.splash-glass') as HTMLElement).opacity) > 0.5,
      null,
      { timeout: 3000 },
    );
    await expect(page.locator('.liquid-glass-logo-fallback')).toHaveCount(0);
    await page.screenshot({ path: resolve(OUT, 'splash-context-lost-css.png') });

    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-intro-done') ===
        'true',
      null,
      { timeout: 8000 },
    );
    await setLoading(page, false);
    await waitFinished(page, 8000);
    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    // Resumes in phase (or lands on rest if the slow software renderer was
    // already past the entrance); never replays a second morph.
    expect(history.filter((value: string) => value === 'css-morph').length).toBeLessThanOrEqual(1);
    expect(history).toContain('css-rest');
    await expect(page.locator('.splash-screen-container')).toHaveCount(0);
  });

  test('reduced motion keeps the still logo and fades quickly', async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await installProbe(page);
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`${HARNESS}?loading=1&logo=blue-ac`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const first = await page.evaluate(() => (window as any).__firstFrame);
    const glass = first.glass as any;
    expect(glass).not.toBeNull();
    expect(glass.phase).toBe('css-rest');
    const state = await page.evaluate(() => {
      const lens = document.querySelector('.splash-glass-lens') as HTMLElement;
      const tile = document.querySelector('.splash-glass-tile') as HTMLElement;
      const img = document.querySelector('.splash-glass-logo') as HTMLImageElement;
      return {
        lensAnimation: getComputedStyle(lens).animationName,
        tileOpacity: Number(getComputedStyle(tile).opacity),
        imgSrc: img.getAttribute('src'),
        role: document.querySelector('.splash-glass')?.getAttribute('role'),
        webglCount: document.querySelectorAll('.liquid-glass-logo').length,
      };
    });
    expect(state.lensAnimation).toBe('none');
    expect(state.tileOpacity).toBe(0);
    expect(state.imgSrc).toContain('blue-ac');
    expect(state.role).toBe('img');
    expect(state.webglCount).toBe(0);
    const png = await page.screenshot({ path: resolve(OUT, 'splash-reduced-motion.png') });
    const lum = await luminance(page, png, { x: 620, y: 380, width: 200, height: 200 });
    expect(lum.max).toBeGreaterThan(80);

    // Still loading: stays up, never morphs.
    await page.waitForTimeout(400);
    await expect(page.locator('.splash-screen-container')).toHaveAttribute(
      'data-splash-presentation',
      'css-rest',
    );
    expect((await splashEvents(page)).some((event) => event.type === 'finish')).toBe(false);

    await setLoading(page, false);
    await waitFinished(page, 4000);
    const timeline = await splashEvents(page);
    const fadeStart = timeline.find((event) => event.type === 'fadeStart');
    const finish = timeline.find((event) => event.type === 'finish');
    expect(fadeStart && finish).toBeTruthy();
    expect(finish!.t - fadeStart!.t).toBeGreaterThanOrEqual(120);
    expect(finish!.t - fadeStart!.t).toBeLessThan(400);
    expect(errors).toEqual([]);
  });

  test('long boot keeps the splash and shine until loading completes', async ({ page }) => {
    test.setTimeout(45000);
    await installProbe(page);
    await page.goto(`${HARNESS}?loading=1`);
    await page.waitForFunction(() => (window as any).__firstFrame?.containerAt != null);
    const first = await page.evaluate(() => (window as any).__firstFrame);
    expect(first.glass).not.toBeNull();
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-intro-done') ===
        'true',
      null,
      { timeout: 20000 },
    );
    await page.locator('.splash-logo-shine[data-active="true"]').waitFor({ timeout: 4000 });
    expect((await splashEvents(page)).some((event) => event.type === 'finish')).toBe(false);
    await page.waitForTimeout(1200);
    const stillUp = await splashEvents(page);
    expect(stillUp.some((event) => event.type === 'fadeStart')).toBe(false);
    expect(stillUp.some((event) => event.type === 'finish')).toBe(false);
    await page.screenshot({ path: resolve(OUT, 'splash-long-boot-shine.png') });

    const releasedAt = Date.now();
    await setLoading(page, false);
    await waitFinished(page, 5000);
    const waited = Date.now() - releasedAt;
    expect(waited).toBeLessThan(1500);
    const timeline = await splashEvents(page);
    const fadeStart = timeline.find((event) => event.type === 'fadeStart');
    const finish = timeline.find((event) => event.type === 'finish');
    expect(fadeStart && finish).toBeTruthy();
    expect(finish!.t).toBeGreaterThan(fadeStart!.t);
  });

  test('StrictMode double-mount keeps the WebGL path and finishes', async ({ page }) => {
    test.setTimeout(45000);
    await installProbe(page);
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`${HARNESS}?loading=1&strict=1`);
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'webgl',
      null,
      { timeout: 20000 },
    );
    await setLoading(page, false);
    await waitFinished(page, 15000);
    const history = await page.evaluate(() =>
      (window as any).__firstFrame.presentationHistory.map((mark: any) => mark.value),
    );
    expect(history).toContain('crossfade');
    expect(history).toContain('webgl');
    expect(history).not.toContain('css-morph');
    expect(errors).toEqual([]);
  });

  test('releases WebGL resources when the splash ends', async ({ page }) => {
    test.setTimeout(45000);
    await page.addInitScript(() => {
      const calls: Record<string, number> = {};
      (window as any).__glDeletes = calls;
      const proto = WebGL2RenderingContext.prototype as any;
      for (const name of [
        'deleteTexture',
        'deleteProgram',
        'deleteBuffer',
        'deleteFramebuffer',
        'deleteVertexArray',
        'deleteShader',
      ]) {
        const original = proto[name];
        proto[name] = function (...args: unknown[]) {
          calls[name] = (calls[name] ?? 0) + 1;
          return original.apply(this, args);
        };
      }
      const originalGetExtension = proto.getExtension;
      proto.getExtension = function (name: string) {
        const extension = originalGetExtension.call(this, name);
        if (name === 'WEBGL_lose_context' && extension) {
          return new Proxy(extension, {
            get(target, property) {
              if (property === 'loseContext') {
                return (...args: unknown[]) => {
                  calls.loseContext = (calls.loseContext ?? 0) + 1;
                  return (target as any).loseContext(...args);
                };
              }
              const value = (target as any)[property];
              return typeof value === 'function' ? value.bind(target) : value;
            },
          });
        }
        return extension;
      };
    });
    await page.goto(`${HARNESS}?loading=1`);
    await page.waitForFunction(
      () =>
        document.querySelector('.splash-screen-container')?.getAttribute('data-splash-presentation') ===
        'webgl',
      null,
      { timeout: 20000 },
    );
    await setLoading(page, false);
    await waitFinished(page, 15000);
    await page.waitForTimeout(100);
    const calls = await page.evaluate(() => (window as any).__glDeletes);
    console.log('SPLASH gl release', JSON.stringify(calls));
    expect(calls.deleteTexture ?? 0).toBeGreaterThanOrEqual(3);
    expect(calls.deleteProgram ?? 0).toBeGreaterThanOrEqual(2);
    expect(calls.deleteShader ?? 0).toBeGreaterThanOrEqual(4);
    expect(calls.deleteBuffer ?? 0).toBeGreaterThanOrEqual(1);
    expect(calls.deleteFramebuffer ?? 0).toBeGreaterThanOrEqual(1);
    expect(calls.deleteVertexArray ?? 0).toBeGreaterThanOrEqual(1);
    expect(calls.loseContext ?? 0).toBeGreaterThanOrEqual(1);
  });
});
