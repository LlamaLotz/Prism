import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type RefObject,
} from 'react';
import { LiquidGlassLogo } from './liquid-glass-logo';
import {
  liquidGlassLogoDefaults,
  logoFinishTime,
  type LiquidGlassUnavailableReason,
} from './liquid-glass-logo-renderer';
import { getSplashLogo } from '../services/appIcon';
import { usePrefersReducedMotion } from '../utils/usePrefersReducedMotion';
import { APP_VERSION } from '../version';
import './SplashScreen.css';

interface SplashScreenProps {
  /** True while the app + vault are still booting; flips false when ready. */
  isLoading: boolean;
  /** Called when the splash begins fading out so the app shell can crossfade in. */
  onFadeStart?: () => void;
  /** Called after the fade-out completes so the parent can unmount this. */
  onFinish: () => void;
  /** Custom app icon id from the rainbow logo registry (falls back to /logo.png). */
  logo?: string;
}

const {
  logoSize: LOGO_SIZE,
  logoScale: LOGO_SCALE,
  finalLogoScale: FINAL_LOGO_SCALE,
} = liquidGlassLogoDefaults;

/** CSS glass cross-fade to WebGL; matches the 300ms opacity transition. */
const CROSSFADE_MS = 300;
/** How long boot waits for an in-flight shader before choosing the CSS glass. */
const SHADER_GRACE_MS = 700;
/** Length of the CSS glass fallback morph, matching the WebGL logo finish. */
const CSS_MORPH_MS = logoFinishTime * 1000;

type SplashPresentation = 'waiting' | 'crossfade' | 'webgl' | 'css-morph' | 'css-rest';

type GlassVars = CSSProperties & {
  '--splash-unit': string;
  '--splash-glass-delay': string;
  '--splash-morph-duration': string;
};

function clearTimerRef(ref: { current: number | null }) {
  if (ref.current !== null) {
    window.clearTimeout(ref.current);
    ref.current = null;
  }
}

interface SplashLogoShineProps {
  frameRef: RefObject<HTMLDivElement | null>;
  logoSrc: string;
  active: boolean;
}

/**
 * A specular sweep over the resting logo. The artwork doubles as a CSS mask,
 * so the highlight is clipped to its own alpha and stays aligned with the
 * canvas at any window size.
 */
function SplashLogoShine({ frameRef, logoSrc, active }: SplashLogoShineProps) {
  const [size, setSize] = useState(0);

  useLayoutEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    const measure = () => {
      const rect = frame.getBoundingClientRect();
      // Mirrors fit() in liquid-glass-logo-renderer: the logo always occupies
      // one plate edge, scaled down only when the frame is too small.
      const fit = Math.min(
        1,
        rect.width / (LOGO_SIZE * 1.9),
        rect.height / (LOGO_SIZE * 1.5),
      );
      setSize(LOGO_SIZE * fit * LOGO_SCALE * FINAL_LOGO_SCALE);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    return () => observer.disconnect();
  }, [frameRef]);

  if (size <= 0) return null;
  const mask = `url(${JSON.stringify(logoSrc)})`;
  return (
    <div
      className="splash-logo-shine"
      data-active={active ? 'true' : 'false'}
      aria-hidden="true"
      style={{
        width: size,
        height: size,
        maskImage: mask,
        WebkitMaskImage: mask,
      }}
    />
  );
}

interface SplashGlassProps {
  logoSrc: string;
  unit: number;
  presentation: SplashPresentation;
  delayMs: number;
  accessible: boolean;
}

/**
 * CSS glass stand-in for the WebGL liquid-glass logo. It paints on the very
 * first frame while the shaders compile, cross-fades to WebGL once ready, and
 * becomes the full entrance + resting logo whenever WebGL is unavailable or
 * boot finishes before the shader is ready.
 */
function SplashGlass({ logoSrc, unit, presentation, delayMs, accessible }: SplashGlassProps) {
  const style: GlassVars = {
    '--splash-unit': `${unit}px`,
    '--splash-glass-delay': `${delayMs}ms`,
    '--splash-morph-duration': `${CSS_MORPH_MS}ms`,
  };
  return (
    <div
      className="splash-glass"
      data-splash-glass="true"
      data-phase={presentation}
      style={style}
      role={accessible ? 'img' : undefined}
      aria-label={accessible ? 'Prism' : undefined}
      aria-hidden={accessible ? undefined : true}
    >
      <div className="splash-glass-echo" aria-hidden="true" />
      <div className="splash-glass-lens" aria-hidden="true">
        <div className="splash-glass-tile" />
        <div className="splash-glass-depth" />
        <div className="splash-glass-refraction">
          <img
            src={logoSrc}
            alt=""
            draggable={false}
            decoding="sync"
            fetchPriority="high"
          />
        </div>
        <img
          className="splash-glass-logo"
          src={logoSrc}
          alt=""
          draggable={false}
          decoding="sync"
          fetchPriority="high"
        />
        <div className="splash-glass-glare" />
        <div className="splash-glass-rim" />
      </div>
      <svg className="splash-glass-defs" width="0" height="0" aria-hidden="true" focusable="false">
        <defs>
          <filter
            id="splash-glass-refract"
            x="-20%"
            y="-20%"
            width="140%"
            height="140%"
            colorInterpolationFilters="sRGB"
          >
            <feTurbulence
              type="fractalNoise"
              baseFrequency="0.012 0.018"
              numOctaves="2"
              seed="7"
              result="noise"
            />
            <feDisplacementMap
              in="SourceGraphic"
              in2="noise"
              scale="14"
              xChannelSelector="R"
              yChannelSelector="G"
            />
          </filter>
        </defs>
      </svg>
    </div>
  );
}

/**
 * Startup splash overlay. A CSS glass sphere paints on the first frame while
 * the WebGL liquid-glass shaders compile in parallel; once ready the two
 * cross-fade and the WebGL sphere-to-tile entrance plays. If boot finishes
 * before the shader is ready, or WebGL2 fails or is lost, the CSS glass plays
 * the same entrance itself so the splash never shows black or waits on a
 * shader. Reduced-motion users get the resting logo immediately.
 */
export function SplashScreen({ isLoading, onFadeStart, onFinish, logo }: SplashScreenProps) {
  const [fade, setFade] = useState(false);
  const frameRef = useRef<HTMLDivElement | null>(null);
  const logoHostRef = useRef<HTMLDivElement | null>(null);
  const prefersReducedMotion = usePrefersReducedMotion();
  const logoSrc = getSplashLogo(logo);
  const onFinishRef = useRef(onFinish);
  useEffect(() => { onFinishRef.current = onFinish; }, [onFinish]);
  const onFadeStartRef = useRef(onFadeStart);
  useEffect(() => { onFadeStartRef.current = onFadeStart; }, [onFadeStart]);

  const reducedRef = useRef(prefersReducedMotion);
  reducedRef.current = prefersReducedMotion;

  const [presentation, setPresentationState] = useState<SplashPresentation>(
    prefersReducedMotion ? 'css-rest' : 'waiting',
  );
  const presentationRef = useRef<SplashPresentation>(presentation);
  const setPresentation = useCallback((next: SplashPresentation) => {
    if (presentationRef.current === next) return;
    presentationRef.current = next;
    setPresentationState(next);
  }, []);
  const [introDone, setIntroDone] = useState(prefersReducedMotion);
  const [fallback, setFallback] = useState(false);
  const [webglAbandoned, setWebglAbandoned] = useState(prefersReducedMotion);
  const [introStarted, setIntroStarted] = useState(false);
  const [cssDelayMs, setCssDelayMs] = useState(0);
  const [unit, setUnit] = useState(LOGO_SIZE);
  const introSourceRef = useRef<'webgl' | 'css' | null>(prefersReducedMotion ? 'css' : null);
  const introStartRef = useRef(0);
  const crossfadeTimerRef = useRef<number | null>(null);
  const cssTimerRef = useRef<number | null>(null);
  const graceTimerRef = useRef<number | null>(null);

  useEffect(() => {
    document.documentElement.classList.add('splash-mode');
    document.body.classList.add('splash-mode');

    return () => {
      document.documentElement.classList.remove('splash-mode');
      document.body.classList.remove('splash-mode');
    };
  }, []);

  // Keep the CSS glass geometry identical to fit() in the renderer.
  useLayoutEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    const measure = () => {
      const rect = frame.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      const fit = Math.min(
        1,
        rect.width / (LOGO_SIZE * 1.9),
        rect.height / (LOGO_SIZE * 1.5),
      );
      setUnit(LOGO_SIZE * fit);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    return () => observer.disconnect();
  }, []);

  useEffect(
    () => () => {
      clearTimerRef(crossfadeTimerRef);
      clearTimerRef(cssTimerRef);
      clearTimerRef(graceTimerRef);
    },
    [],
  );

  const finishCssMorph = useCallback(() => {
    cssTimerRef.current = null;
    if (introSourceRef.current !== 'css') return;
    if (presentationRef.current !== 'css-morph') return;
    setPresentation('css-rest');
    setIntroDone(true);
  }, [setPresentation]);

  const startCssMorph = useCallback(
    (elapsedSeconds = 0) => {
      const elapsed = Math.max(0, Math.min(logoFinishTime, elapsedSeconds));
      clearTimerRef(crossfadeTimerRef);
      clearTimerRef(cssTimerRef);
      clearTimerRef(graceTimerRef);
      introSourceRef.current = 'css';
      introStartRef.current = performance.now() - elapsed * 1000;
      setCssDelayMs(-elapsed * 1000);
      setPresentation('css-morph');
      setWebglAbandoned(true);
      const remaining = Math.max(0, (logoFinishTime - elapsed) * 1000);
      if (remaining < 16) {
        setPresentation('css-rest');
        setIntroDone(true);
        return;
      }
      cssTimerRef.current = window.setTimeout(finishCssMorph, remaining);
    },
    [finishCssMorph, setPresentation],
  );

  const handleRendererReady = useCallback(() => {
    if (reducedRef.current) return;
    if (presentationRef.current !== 'waiting') return;
    clearTimerRef(graceTimerRef);
    introSourceRef.current = 'webgl';
    introStartRef.current = performance.now();
    setPresentation('crossfade');
    // The renderer was created paused so its first frame starts exactly here.
    setIntroStarted(true);
    clearTimerRef(crossfadeTimerRef);
    crossfadeTimerRef.current = window.setTimeout(() => {
      crossfadeTimerRef.current = null;
      if (presentationRef.current === 'crossfade') setPresentation('webgl');
    }, CROSSFADE_MS);
  }, [setPresentation]);

  const handleRendererComplete = useCallback(() => {
    if (introSourceRef.current === 'webgl') setIntroDone(true);
  }, []);

  const handleRendererUnavailable = useCallback(
    (_reason: LiquidGlassUnavailableReason) => {
      if (reducedRef.current) return;
      const current = presentationRef.current;
      if (current === 'waiting') {
        setFallback(true);
        startCssMorph(0);
        return;
      }
      if (current === 'crossfade' || current === 'webgl') {
        // Lost the context while WebGL was on screen. Resume the CSS glass at
        // the same point in the entrance so there is no second morph or jump.
        setFallback(true);
        const elapsed = Math.max(
          0,
          (performance.now() - introStartRef.current) / 1000,
        );
        if (elapsed >= logoFinishTime) {
          clearTimerRef(crossfadeTimerRef);
          clearTimerRef(cssTimerRef);
          introSourceRef.current = 'css';
          setCssDelayMs(0);
          setPresentation('css-rest');
          setWebglAbandoned(true);
          setIntroDone(true);
        } else {
          startCssMorph(elapsed);
        }
      }
    },
    [setPresentation, startCssMorph],
  );

  // Reduced motion keeps the still logo, including if the preference flips
  // while the splash is visible.
  useEffect(() => {
    if (!prefersReducedMotion) return;
    if (introSourceRef.current === 'css' && presentationRef.current === 'css-rest') return;
    clearTimerRef(crossfadeTimerRef);
    clearTimerRef(cssTimerRef);
    clearTimerRef(graceTimerRef);
    introSourceRef.current = 'css';
    setCssDelayMs(0);
    setPresentation('css-rest');
    setWebglAbandoned(true);
    setIntroDone(true);
  }, [prefersReducedMotion, setPresentation]);

  // Boot finishing before the shader gives the real glass a short grace
  // window (never longer than SHADER_GRACE_MS). If it still is not ready, play
  // the CSS glass entrance from the start and let its timer finish it.
  useLayoutEffect(() => {
    if (prefersReducedMotion) return;
    if (isLoading) {
      clearTimerRef(graceTimerRef);
      return;
    }
    if (presentationRef.current !== 'waiting') return;
    if (graceTimerRef.current !== null) return;
    graceTimerRef.current = window.setTimeout(() => {
      graceTimerRef.current = null;
      if (presentationRef.current === 'waiting') startCssMorph(0);
    }, SHADER_GRACE_MS);
  }, [isLoading, prefersReducedMotion, startCssMorph]);

  // Dismiss only after the entrance is complete. If boot finished earlier the
  // intro still plays out; if it takes longer, the shine bridges the wait.
  // The fade itself runs ~420ms; the app shell beneath crossfades in as the
  // splash starts leaving (onFadeStart) so there is never an empty cut.
  useEffect(() => {
    if (!introDone || isLoading) return;
    const hold = prefersReducedMotion ? 80 : 250;
    const fadeMs = prefersReducedMotion ? 150 : 420;
    const fadeTimer = setTimeout(() => {
      setFade(true);
      onFadeStartRef.current?.();
    }, hold);
    const finishTimer = setTimeout(() => {
      onFinishRef.current();
      // Release the GL context even if the parent leaves the faded splash
      // mounted; an unmounting parent already disposes it.
      setWebglAbandoned(true);
    }, hold + fadeMs + 20);
    return () => {
      clearTimeout(fadeTimer);
      clearTimeout(finishTimer);
    };
  }, [introDone, isLoading, prefersReducedMotion]);

  // Arm the shine only if boot is still running once the entrance finishes.
  // If boot won the race, the splash dismisses without ever mounting it; once
  // armed it stays mounted so the highlight can fade out as the splash leaves.
  const [shineArmed, setShineArmed] = useState(false);
  useEffect(() => {
    if (introDone && isLoading) setShineArmed(true);
  }, [introDone, isLoading]);
  const showShine = shineArmed && !prefersReducedMotion;

  const webglMounted = !prefersReducedMotion && !webglAbandoned;

  return (
    <div
      className={`splash-screen-container fixed inset-0 z-[1000] flex items-center justify-center bg-black ${
        fade ? 'opacity-0 pointer-events-none' : 'opacity-100'
      }`}
      data-fading={fade ? 'true' : 'false'}
      data-splash-presentation={presentation}
      data-splash-fallback={fallback ? 'true' : 'false'}
      data-splash-intro-done={introDone ? 'true' : 'false'}
    >
      <div ref={frameRef} className="relative w-[min(90vw,48rem)]">
        <div ref={logoHostRef} className="splash-logo-host">
          {webglMounted && (
            /* The 32-band spectral shader is fill-rate bound. 1.5x still gives
               the splash more pixels than the logo texture holds, while keeping
               the entrance smooth on software-rendered or low-end Windows GPUs. */
            <LiquidGlassLogo
              logo={logoSrc}
              ending="logo"
              theme="dark"
              background="#000000"
              logoColor="original"
              depth={2.9}
              height={480}
              maxDpr={1.5}
              paused={!introStarted}
              renderFallback={false}
              style={{ maxHeight: 'calc(100vh - 6rem)' }}
              aria-label="Prism"
              onReady={handleRendererReady}
              onComplete={handleRendererComplete}
              onUnavailable={handleRendererUnavailable}
            />
          )}
          <SplashGlass
            logoSrc={logoSrc}
            unit={unit}
            presentation={presentation}
            delayMs={cssDelayMs}
            accessible={!webglMounted}
          />
        </div>
        {showShine && (
          <SplashLogoShine
            frameRef={frameRef}
            logoSrc={logoSrc}
            active={isLoading}
          />
        )}
      </div>
      <div className="splash-version" aria-label={`Prism version ${APP_VERSION}`}>
        v{APP_VERSION}
      </div>
    </div>
  );
}
