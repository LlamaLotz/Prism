import { useCallback, useEffect, useRef, useState } from 'react';
import { getAppIcon } from '../services/appIcon';
import { usePrefersReducedMotion } from '../utils/usePrefersReducedMotion';
import { APP_VERSION } from '../version';
import {
  SPLASH_RECORDINGS,
  loadSplashVideo,
  rememberedSplashLogo,
  releaseSplashVideos,
  splashRecordingId,
} from './splashMedia';
import './SplashScreen.css';

interface SplashScreenProps {
  /** True while the app + vault are still booting; flips false when ready. */
  isLoading: boolean;
  /** Called when the splash begins fading out so the app shell can crossfade in. */
  onFadeStart?: () => void;
  /** Called after the fade-out completes so the parent can unmount this. */
  onFinish: () => void;
  /** Custom app icon id from the rainbow logo registry; empty until settings load. */
  logo?: string;
  /** Called once the first picture is on screen: a video frame, or the still logo. */
  onFirstFrame?: () => void;
}

/** No frame this long after the first paint: show the still logo instead. */
const FIRST_FRAME_MS = 600;
/** Longest a started recording may take to end: its 1.77 s plus a margin. */
const PLAYBACK_LIMIT_MS = 2400;

/** Why the still logo is shown instead of the recording. */
type Fallback = 'reduced-motion' | 'unsupported' | 'error' | 'autoplay' | 'timeout' | 'hidden' | 'upload';
type Presentation = 'loading' | 'playing' | 'rest';

function initialFallback(reducedMotion: boolean, id: string | null): Fallback | null {
  if (reducedMotion) return 'reduced-motion';
  if (id === null) return 'upload';
  if (document.visibilityState === 'hidden') return 'hidden';
  if (!document.createElement('video').canPlayType('video/webm; codecs="vp9"')) return 'unsupported';
  return null;
}

/**
 * Startup splash overlay. Plays the recorded ReactDrops Liquid Glass Logo
 * entrance once, then rests on the logo until boot is done. Nothing is rendered
 * with WebGL at startup. Whenever the recording cannot play, the still logo
 * fades in and the splash behaves as if the entrance had finished.
 */
export function SplashScreen({ isLoading, onFadeStart, onFinish, logo, onFirstFrame }: SplashScreenProps) {
  const [fade, setFade] = useState(false);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const prefersReducedMotion = usePrefersReducedMotion();
  const onFinishRef = useRef(onFinish);
  useEffect(() => { onFinishRef.current = onFinish; }, [onFinish]);
  const onFadeStartRef = useRef(onFadeStart);
  useEffect(() => { onFadeStartRef.current = onFadeStart; }, [onFadeStart]);

  // The icon this start began with; `logo` takes over if settings disagree
  // before anything of the recording is on screen.
  const [chosen, setChosen] = useState(() => logo || rememberedSplashLogo());
  const id = splashRecordingId(chosen);
  const recording = id ? SPLASH_RECORDINGS[id] : null;
  const [playback, setPlayback] = useState<Presentation>('loading');
  const [fallback, setFallback] = useState<Fallback | null>(() =>
    initialFallback(prefersReducedMotion, id),
  );
  const presentation: Presentation = fallback ? 'rest' : playback;
  const introDone = presentation === 'rest';
  // Until a frame was presented the video box may be painted white, so it stays unseen.
  const [presented, setPresented] = useState(false);
  const onScreen = presented || fallback !== null;
  useEffect(() => {
    if (onScreen) onFirstFrame?.();
  }, [onScreen, onFirstFrame]);

  if (logo && logo !== chosen && (playback === 'loading' || fallback)) {
    setChosen(logo);
    if (splashRecordingId(logo) === null) setFallback((current) => current ?? 'upload');
  }

  const giveUp = useCallback((reason: Fallback) => {
    videoRef.current?.pause();
    setFallback((current) => current ?? reason);
  }, []);

  useEffect(() => {
    document.documentElement.classList.add('splash-mode');
    document.body.classList.add('splash-mode');

    return () => {
      document.documentElement.classList.remove('splash-mode');
      document.body.classList.remove('splash-mode');
    };
  }, []);

  useEffect(() => {
    if (prefersReducedMotion) giveUp('reduced-motion');
  }, [prefersReducedMotion, giveUp]);

  const videoUrl = fallback ? null : recording?.video ?? null;
  useEffect(() => {
    const video = videoRef.current;
    if (!video || !videoUrl) return;
    let cancelled = false;
    video.muted = true;
    video.requestVideoFrameCallback?.(() => {
      if (!cancelled) setPresented(true);
    });
    loadSplashVideo(videoUrl).then(
      (source) => {
        if (cancelled) return;
        video.src = source;
        video.play().catch((error: Error) => {
          // An aborted play is our own pause or a new source, not a refusal.
          if (!cancelled && error.name !== 'AbortError') {
            giveUp(error.name === 'NotAllowedError' ? 'autoplay' : 'error');
          }
        });
      },
      () => {
        if (!cancelled) giveUp('error');
      },
    );
    return () => {
      cancelled = true;
      video.pause();
      video.removeAttribute('src');
      video.load();
    };
  }, [videoUrl, giveUp]);

  // The first frame is due 600 ms after the first paint.
  useEffect(() => {
    if (fallback || playback !== 'loading') return;
    let timer = 0;
    const frame = requestAnimationFrame(() => {
      timer = window.setTimeout(() => {
        // A busy main thread can run this ahead of an already queued `playing`.
        if (!(videoRef.current && videoRef.current.currentTime > 0)) giveUp('timeout');
      }, FIRST_FRAME_MS);
    });
    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [fallback, playback, giveUp]);

  // A recording that stalls half way must not hold the splash.
  useEffect(() => {
    if (fallback || playback !== 'playing') return;
    const timer = window.setTimeout(() => giveUp('timeout'), PLAYBACK_LIMIT_MS);
    return () => window.clearTimeout(timer);
  }, [fallback, playback, giveUp]);

  useEffect(() => {
    if (introDone) return;
    const onVisibility = () => {
      if (document.visibilityState === 'hidden') giveUp('hidden');
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, [introDone, giveUp]);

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
      releaseSplashVideos();
      onFinishRef.current();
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

  // The artwork doubles as the shine's mask, clipping the highlight to its alpha.
  const artwork = id ? getAppIcon(id, 'dark') : chosen;
  const mask = `url(${JSON.stringify(artwork)})`;

  return (
    <div
      className={`splash-screen-container fixed inset-0 z-[1000] flex items-center justify-center bg-black ${
        fade ? 'opacity-0 pointer-events-none' : 'opacity-100'
      }`}
      data-fading={fade ? 'true' : 'false'}
      data-splash-presentation={presentation}
      data-splash-fallback={fallback ?? 'false'}
      data-splash-intro-done={introDone ? 'true' : 'false'}
    >
      <div className="splash-logo-host" role="img" aria-label="Prism">
        {!fallback && recording && (
          <video
            ref={videoRef}
            className="splash-video"
            data-splash-logo={id}
            aria-hidden="true"
            tabIndex={-1}
            muted
            playsInline
            preload="auto"
            disablePictureInPicture
            disableRemotePlayback
            data-presented={presented ? 'true' : 'false'}
            onPlaying={() => {
              setPlayback('playing');
              if (!videoRef.current?.requestVideoFrameCallback) setPresented(true);
            }}
            onEnded={() => {
              setPlayback('rest');
              setPresented(true);
            }}
            onError={() => giveUp('error')}
          />
        )}
        {recording ? (
          <img
            key={recording.still}
            className="splash-still"
            data-splash-logo={id}
            data-shown={introDone ? 'true' : 'false'}
            data-soft={fallback ? 'true' : 'false'}
            src={recording.still}
            alt=""
            draggable={false}
          />
        ) : (
          // An uploaded logo, or nothing until settings hand the upload over.
          chosen.startsWith('data:') && (
            <img className="splash-upload" src={chosen} alt="" draggable={false} />
          )
        )}
        {showShine && artwork.length > 0 && (
          <div
            className="splash-logo-shine"
            data-active={isLoading ? 'true' : 'false'}
            aria-hidden="true"
            style={{ maskImage: mask, WebkitMaskImage: mask }}
          />
        )}
      </div>
      <div className="splash-version" aria-label={`Prism version ${APP_VERSION}`}>
        v{APP_VERSION}
      </div>
    </div>
  );
}
