export interface UrlClassification {
  raw: string;
  /** Valid, deduplicated http(s) URLs in input order. */
  urls: string[];
  youtubeUrls: string[];
  webpageUrls: string[];
  /** Deduplicated invalid entries (not http(s) URLs). */
  invalid: string[];
  counts: { youtube: number; web: number; invalid: number };
}

const YOUTUBE_PATH = /^\/(?:watch|shorts|live)(?:\/|$)/i;

/** Classifies a single URL as a YouTube video link or general webpage. */
export function isYouTubeUrl(value: string): boolean {
  try {
    const url = new URL(value.trim());
    if (url.protocol !== 'http:' && url.protocol !== 'https:') return false;
    const host = url.hostname.toLowerCase().replace(/^www\./, '');
    if (host === 'youtu.be') return url.pathname.length > 1;
    if (host === 'youtube.com' || host === 'm.youtube.com' || host === 'music.youtube.com') {
      return YOUTUBE_PATH.test(url.pathname) || (url.pathname === '/watch' && url.searchParams.has('v'));
    }
    return false;
  } catch {
    return false;
  }
}

export function isValidHttpUrl(value: string): boolean {
  try {
    const url = new URL(value.trim());
    return (url.protocol === 'http:' || url.protocol === 'https:') && !!url.hostname;
  } catch {
    return false;
  }
}

/**
 * Parses a single URL or a comma/newline-separated list into deduplicated
 * YouTube and webpage buckets, flagging invalid entries instead of throwing.
 */
export function parseUrlInput(input: string, options: { split?: boolean } = {}): UrlClassification {
  const raw = String(input ?? '');
  const split = options.split !== false;
  const tokens = split
    ? raw.split(/[\n,]+/).map((token) => token.trim()).filter(Boolean)
    : [raw.trim()].filter(Boolean);
  const seen = new Set<string>();
  const urls: string[] = [];
  const youtubeUrls: string[] = [];
  const webpageUrls: string[] = [];
  const invalid: string[] = [];

  for (const token of tokens) {
    if (seen.has(token)) continue;
    seen.add(token);
    if (!isValidHttpUrl(token)) {
      invalid.push(token);
      continue;
    }
    urls.push(token);
    if (isYouTubeUrl(token)) youtubeUrls.push(token);
    else webpageUrls.push(token);
  }

  return {
    raw,
    urls,
    youtubeUrls,
    webpageUrls,
    invalid,
    counts: { youtube: youtubeUrls.length, web: webpageUrls.length, invalid: invalid.length },
  };
}

/** Quiet detection summary, e.g. `2 YouTube · 3 Web`. */
export function formatUrlSummary(classification: UrlClassification): string {
  const parts: string[] = [];
  if (classification.youtubeUrls.length) parts.push(`${classification.youtubeUrls.length} YouTube`);
  if (classification.webpageUrls.length) parts.push(`${classification.webpageUrls.length} Web`);
  return parts.join(' · ');
}

const DOCUMENT_OR_IMAGE_EXTENSIONS = new Set([
  'pdf', 'doc', 'docx', 'ppt', 'pptx', 'xls', 'xlsx', 'csv', 'txt', 'md',
  'markdown', 'html', 'htm', 'rtf', 'epub', 'odt', 'ods', 'odp',
  'png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp', 'tif', 'tiff', 'svg', 'heic', 'avif',
]);

const VIDEO_EXTENSIONS = new Set([
  'mp4', 'm4v', 'mov', 'mkv', 'webm', 'avi', 'wmv', 'flv', 'mpg', 'mpeg',
  'ts', '3gp', '3g2', 'ogv', 'mts', 'm2ts',
]);

function extensionOf(path: string): string {
  const base = String(path ?? '').split(/[\\/]/).pop() ?? '';
  const dot = base.lastIndexOf('.');
  if (dot <= 0 || dot === base.length - 1) return '';
  return base.slice(dot + 1).toLowerCase();
}

export function hasDocumentOrImage(paths: string[]): boolean {
  return paths.some((path) => DOCUMENT_OR_IMAGE_EXTENSIONS.has(extensionOf(path)));
}

export function hasVideo(paths: string[]): boolean {
  return paths.some((path) => VIDEO_EXTENSIONS.has(extensionOf(path)));
}
