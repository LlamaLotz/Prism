'use client';

import {
  forwardRef,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
} from 'react';
import {
  createLiquidGlassLogoRenderer,
  liquidGlassLogoDefaults,
  liquidGlassLogoThemes,
  normalizeLiquidGlassLogo,
  type LiquidGlassLogoTuning,
  type LiquidGlassUnavailableReason,
} from './liquid-glass-logo-renderer';
import './liquid-glass-logo.css';

export type LiquidGlassLogoHandle = {
  replay: () => void;
  seek: (seconds: number) => void;
  pause: () => void;
  play: () => void;
};
export type LiquidGlassLogoProps = Partial<LiquidGlassLogoTuning> & {
  height?: number | string;
  /** Image URL drawn behind the animation, covering the container. The plate turns see-through. */
  backgroundImage?: string;
  /** Horizontal and vertical offsets as percentages of the frame; 0 centers the image. */
  backgroundX?: number;
  backgroundY?: number;
  /** Scale of the cover image, from 1 to 3. */
  backgroundScale?: number;
  /** Color and opacity (0–1) of the overlay between the image and the logo. */
  backgroundTint?: string;
  backgroundTintOpacity?: number;
  className?: string;
  style?: CSSProperties;
  /** Accessible name; defaults to "Logo" or the visible wordmark text. */
  'aria-label'?: string;
  /** Render the built-in image fallback when WebGL is unavailable. Defaults to true. */
  renderFallback?: boolean;
  /** Fired once the WebGL scene has compiled and drawn its first frame. */
  onReady?: () => void;
  /** Fired when the one-shot sequence reaches its resting frame. */
  onComplete?: () => void;
  /** Fired when WebGL2 is unavailable, shader setup fails, or the context is lost. */
  onUnavailable?: (reason: LiquidGlassUnavailableReason) => void;
};

export const LiquidGlassLogo = forwardRef<LiquidGlassLogoHandle, LiquidGlassLogoProps>(
  function LiquidGlassLogo(
    {
      height,
      backgroundImage,
      backgroundX = 0,
      backgroundY = 0,
      backgroundScale = 1,
      backgroundTint = '#000000',
      backgroundTintOpacity = 0,
      className = '',
      style,
      'aria-label': label,
      renderFallback = true,
      onReady,
      onComplete,
      onUnavailable,
      ...overrides
    },
    ref,
  ) {
    const canvas = useRef<HTMLCanvasElement>(null);
    const engine = useRef<ReturnType<typeof createLiquidGlassLogoRenderer>>(null);
    const engineVariant = useRef<'logo' | 'wordmark' | null>(null);
    const disposeTimer = useRef<number | null>(null);
    const [ready, setReady] = useState(false);
    const [introComplete, setIntroComplete] = useState(false);
    const [unavailable, setUnavailable] = useState(false);
    const onReadyRef = useRef(onReady);
    onReadyRef.current = onReady;
    const onCompleteRef = useRef(onComplete);
    onCompleteRef.current = onComplete;
    const onUnavailableRef = useRef(onUnavailable);
    onUnavailableRef.current = onUnavailable;
    // A theme supplies the colors; any color passed explicitly still wins.
    const theme = liquidGlassLogoThemes[overrides.theme === 'light' ? 'light' : 'dark'];
    // Over a background image the plate is see-through: the glass keeps its
    // optics, but its own color would hide the picture behind it.
    const tuning = normalizeLiquidGlassLogo({
      ...liquidGlassLogoDefaults,
      ...theme,
      ...overrides,
      ...(backgroundImage ? { tile: false } : {}),
    });
    const key = JSON.stringify(tuning);
    const latest = useRef(tuning);
    latest.current = tuning;
    useImperativeHandle(
      ref,
      () => ({
        replay: () => {
          setIntroComplete(false);
          engine.current?.replay();
        },
        seek: (seconds) => engine.current?.seek(seconds),
        pause: () => engine.current?.pause(),
        play: () => engine.current?.play(),
      }),
      [],
    );
    // Start compiling before the first paint. Compilation itself is async and
    // never blocks the browser frame; the canvas becomes visible on ready.
    // React StrictMode tears down and immediately re-runs layout effects on the
    // same canvas; deferring the real disposal lets the second setup keep the
    // same renderer instead of compiling twice on one context.
    const shaderVariant = tuning.ending === 'wordmark' ? 'wordmark' : 'logo';
    useLayoutEffect(() => {
      const node = canvas.current;
      if (!node) return;
      if (disposeTimer.current !== null) {
        window.clearTimeout(disposeTimer.current);
        disposeTimer.current = null;
      }
      const activeVariant = latest.current.ending === 'wordmark' ? 'wordmark' : 'logo';
      if (engine.current && engineVariant.current !== activeVariant) {
        engine.current.dispose();
        engine.current = null;
        engineVariant.current = null;
        setReady(false);
        setIntroComplete(false);
        setUnavailable(false);
      }
      if (!engine.current) {
        let renderer: ReturnType<typeof createLiquidGlassLogoRenderer> = null;
        try {
          renderer = createLiquidGlassLogoRenderer(
            node,
            latest.current,
            () => {
              setReady(true);
              onReadyRef.current?.();
            },
            () => {
              setIntroComplete(true);
              onCompleteRef.current?.();
            },
            (reason) => {
              setUnavailable(true);
              onUnavailableRef.current?.(reason);
            },
          );
        } catch {
          renderer = null;
        }
        if (!renderer) {
          setUnavailable(true);
          onUnavailableRef.current?.('no-webgl2');
        }
        engine.current = renderer;
        engineVariant.current = activeVariant;
      }
      const renderer = engine.current;
      return () => {
        if (!renderer) return;
        disposeTimer.current = window.setTimeout(() => {
          disposeTimer.current = null;
          if (engine.current === renderer) {
            renderer.dispose();
            engine.current = null;
            engineVariant.current = null;
          }
        }, 0);
      };
    }, [shaderVariant]);
    // Apply size and DPR changes before the resized canvas can be painted.
    useLayoutEffect(() => engine.current?.update(latest.current), [key]);
    const markSource = tuning.mark === 'logo' ? tuning.logo : tuning.mark;
    return (
      <div
        className={`liquid-glass-logo ${className}`.trim()}
        style={{
          height,
          background: tuning.background,
          ...style,
        }}
        role="img"
        aria-label={label ?? (tuning.ending === 'logo' ? 'Logo' : tuning.text)}
        data-liquid-glass-ready={ready || undefined}
        data-liquid-glass-intro-complete={introComplete || undefined}
        data-liquid-glass-unavailable={unavailable || undefined}
      >
        {backgroundImage && (
          <>
            <div
              className="liquid-glass-logo-background"
              aria-hidden="true"
              style={{
                background: `url(${JSON.stringify(backgroundImage)}) center / cover no-repeat`,
                transform: `translate(${Math.max(-100, Math.min(100, backgroundX))}%, ${Math.max(-100, Math.min(100, backgroundY))}%) scale(${Math.max(1, Math.min(3, backgroundScale))})`,
              }}
            />
            <div
              className="liquid-glass-logo-background"
              aria-hidden="true"
              style={{
                backgroundColor: backgroundTint,
                opacity: Math.max(0, Math.min(1, backgroundTintOpacity)),
              }}
            />
          </>
        )}
        <canvas ref={canvas} aria-hidden="true" />
        {renderFallback && unavailable && (
          <span
            className="liquid-glass-logo-fallback"
            aria-hidden="true"
            style={{
              color: tuning.textColor,
              fontFamily: tuning.fontFamily,
              fontWeight: tuning.fontWeight,
              fontSize: tuning.fontSize,
              letterSpacing: `${tuning.letterSpacing}em`,
              gap: `${tuning.markGap}em`,
            }}
          >
            {tuning.ending === 'logo' ? (
              <img
                src={tuning.logo}
                alt=""
                style={{
                  width: tuning.logoSize * tuning.logoScale * tuning.finalLogoScale,
                  height: tuning.logoSize * tuning.logoScale * tuning.finalLogoScale,
                  maxWidth: '80%',
                  maxHeight: '80%',
                  objectFit: 'contain',
                }}
              />
            ) : (
              <>
                {markSource && <img src={markSource} alt="" />}
                {tuning.text}
              </>
            )}
          </span>
        )}
      </div>
    );
  },
);
