// The recorded startup animation, one file per logo (scripts/record-splash.mjs),
// and which of them the next start should play.
import blueAcVideo from '../assets/splash/blue-ac.webm';
import blueAcStill from '../assets/splash/blue-ac.webp';
import greyAcVideo from '../assets/splash/grey-ac.webm';
import greyAcStill from '../assets/splash/grey-ac.webp';
import whiteAcVideo from '../assets/splash/white-ac.webm';
import whiteAcStill from '../assets/splash/white-ac.webp';
import blueVideo from '../assets/splash/blue.webm';
import blueStill from '../assets/splash/blue.webp';
import greyVideo from '../assets/splash/grey.webm';
import greyStill from '../assets/splash/grey.webp';
import whiteVideo from '../assets/splash/white.webm';
import whiteStill from '../assets/splash/white.webp';
import bwAcVideo from '../assets/splash/bw-ac.webm';
import bwAcStill from '../assets/splash/bw-ac.webp';

export interface SplashRecording {
  video: string;
  /** The recording's last frame, framed exactly like it. */
  still: string;
}

export const SPLASH_RECORDINGS: Record<string, SplashRecording> = {
  'blue-ac': { video: blueAcVideo, still: blueAcStill },
  'grey-ac': { video: greyAcVideo, still: greyAcStill },
  'white-ac': { video: whiteAcVideo, still: whiteAcStill },
  blue: { video: blueVideo, still: blueStill },
  grey: { video: greyVideo, still: greyStill },
  white: { video: whiteVideo, still: whiteStill },
  'bw-ac': { video: bwAcVideo, still: bwAcStill },
};

const DEFAULT_ID = 'blue-ac';
const STORAGE_KEY = 'prism_splash_logo';
/** A legacy uploaded logo: no recording exists and the upload is too big to keep twice. */
const UPLOAD = 'upload';

/** Maps a stored app-icon setting to a recording id, or null for an uploaded image. */
export function splashRecordingId(logo: string): string | null {
  if (logo.startsWith('data:') || logo === UPLOAD) return null;
  return Object.hasOwn(SPLASH_RECORDINGS, logo) ? logo : DEFAULT_ID;
}

/**
 * Settings load after the first frame, so the chosen icon is kept where the
 * splash can read it synchronously at the next start.
 */
export function rememberSplashLogo(logo: string) {
  try {
    localStorage.setItem(STORAGE_KEY, logo.startsWith('data:') ? UPLOAD : logo);
  } catch {
    // Without storage the next start plays the default logo.
  }
}

export function rememberedSplashLogo(): string {
  try {
    return localStorage.getItem(STORAGE_KEY) ?? '';
  } catch {
    return '';
  }
}

const videos = new Map<string, Promise<string>>();

/**
 * The recording as a blob URL: fetched once, and playable on web views that
 * cannot stream media from the app's own protocol.
 */
export function loadSplashVideo(url: string): Promise<string> {
  let loading = videos.get(url);
  if (!loading) {
    loading = fetch(url).then(async (response) => {
      if (!response.ok) throw new Error(`Splash recording: ${response.status}`);
      return URL.createObjectURL(await response.blob());
    });
    // The splash handles the failure; the early preload must not leave it unhandled.
    loading.catch(() => {});
    videos.set(url, loading);
  }
  return loading;
}

export function releaseSplashVideos() {
  for (const loading of videos.values()) loading.then(URL.revokeObjectURL, () => {});
  videos.clear();
}

// Start reading the chosen logo's recording before React renders anything.
if (typeof window !== 'undefined' && !window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) {
  const id = splashRecordingId(rememberedSplashLogo());
  if (id) void loadSplashVideo(SPLASH_RECORDINGS[id].video);
}
