import type { PodcastVoiceProfile } from '../types';

export interface PodcastSegment {
  speakerId: string;
  text: string;
}

export interface ParsedPodcastTranscript {
  speakers: string[];
  segments: PodcastSegment[];
  raw: string;
}

/**
 * Speaker headers such as `Host: Welcome`, `**Guest:** Thanks` or
 * `Speaker 1: ...`. The name must read like a label (no URLs or digit-only
 * tokens) so ordinary prose containing a colon is not split into a speaker.
 */
const SPEAKER_LINE = /^\s*(?:\*\*|__)?([^:\n*_]{1,40}?)(?:\*\*|__)?\s*:\s*(?:\*\*|__)?\s*(.*)$/;
const SPEAKER_NAME = /^[A-Za-z][A-Za-z0-9 .'’()-]{0,39}$/;

function cleanSpeaker(value: unknown): string {
  return String(value ?? '')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^[*_]+|[*_]+$/g, '')
    .replace(/[:*_]+$/g, '')
    .trim();
}

/**
 * Extracts ordered speakers and segments from a podcast artifact body.
 * Accepts structured `speakers` / `segments` arrays and transcripts with
 * `Speaker:` headers; transcripts without headers become a single `Host` turn.
 */
export function buildPodcastTranscript(body: Record<string, any> | null | undefined): ParsedPodcastTranscript {
  const source = body && typeof body === 'object' ? body : {};
  const declared: string[] = [];
  const addSpeaker = (value: unknown) => {
    const name = cleanSpeaker(value);
    if (name && name.length <= 60 && !declared.includes(name)) declared.push(name);
  };

  if (Array.isArray(source.speakers)) {
    for (const item of source.speakers) {
      if (typeof item === 'string') addSpeaker(item);
      else if (item && typeof item === 'object') addSpeaker(item.speakerId ?? item.id ?? item.name ?? item.label);
    }
  }

  const segments: PodcastSegment[] = [];
  if (Array.isArray(source.segments)) {
    for (const item of source.segments) {
      if (!item || typeof item !== 'object') continue;
      const speakerId = cleanSpeaker(item.speakerId ?? item.speaker ?? item.name ?? item.role) || declared[0] || 'Host';
      const text = String(item.text ?? item.content ?? item.line ?? '').trim();
      addSpeaker(speakerId);
      if (text) segments.push({ speakerId, text });
    }
  }

  const raw = typeof source.transcript === 'string' ? source.transcript : '';
  if (!segments.length && raw.trim()) {
    const lines = raw.replace(/\r\n/g, '\n').split('\n');
    const parsed: PodcastSegment[] = [];
    let currentSpeaker = '';
    let buffer: string[] = [];
    const flush = () => {
      const text = buffer.join('\n').trim();
      if (text && currentSpeaker) parsed.push({ speakerId: currentSpeaker, text });
      buffer = [];
    };
    let headerFound = false;
    for (const line of lines) {
      const match = line.match(SPEAKER_LINE);
      const candidate = match?.[1]?.trim() ?? '';
      if (match && candidate && SPEAKER_NAME.test(candidate)) {
        headerFound = true;
        flush();
        currentSpeaker = cleanSpeaker(candidate);
        addSpeaker(currentSpeaker);
        const bodyText = match[2]?.trim() ?? '';
        if (bodyText) buffer.push(bodyText);
      } else if (headerFound) {
        buffer.push(line);
      }
    }
    if (headerFound) {
      flush();
      segments.push(...parsed);
    } else {
      const fallback = declared[0] ?? 'Host';
      addSpeaker(fallback);
      segments.push({ speakerId: fallback, text: raw.trim() });
    }
  }

  if (!declared.length) addSpeaker('Host');
  const speakers = Array.from(new Set([...declared, ...segments.map(segment => segment.speakerId)]));
  return { speakers, segments, raw };
}

/**
 * Picks a sensible voice per speaker so a two-speaker Host/Guest script
 * starts as Alex (host) + Maya (guest) when those roles are available, while
 * never reusing the same voice unless no unused profile exists.
 */
export function defaultVoiceAssignments(speakers: string[], voices: PodcastVoiceProfile[]): Record<string, string> {
  const result: Record<string, string> = {};
  if (!speakers.length || !voices.length) return result;
  const used = new Set<string>();
  const roleOf = (voice: PodcastVoiceProfile) => (voice.role || '').toLowerCase();
  const roleMatches = (speaker: string, voice: PodcastVoiceProfile) => {
    const hint = speaker.toLowerCase();
    const role = roleOf(voice);
    if (!role) return false;
    return hint.includes(role) || (role === 'host' && /(host|narrator|anchor|presenter)/.test(hint));
  };
  speakers.forEach((speaker, index) => {
    const preferred =
      voices.find(voice => !used.has(voice.id) && roleMatches(speaker, voice)) ??
      (index === 0
        ? voices.find(voice => !used.has(voice.id) && ['host', 'narrator'].includes(roleOf(voice)))
        : undefined) ??
      voices.find(voice => !used.has(voice.id) && roleOf(voice) === 'guest') ??
      voices.find(voice => !used.has(voice.id)) ??
      voices[index % voices.length];
    if (preferred) {
      result[speaker] = preferred.id;
      used.add(preferred.id);
    }
  });
  return result;
}

/** Keeps valid user choices and fills new speakers with deterministic defaults. */
export function reconcileVoiceAssignments(
  speakers: string[],
  voices: PodcastVoiceProfile[],
  current: Record<string, string>,
): Record<string, string> {
  if (!speakers.length) return {};
  const defaults = defaultVoiceAssignments(speakers, voices);
  const valid = new Set(voices.map(voice => voice.id));
  const next: Record<string, string> = {};
  for (const speaker of speakers) {
    const existing = current[speaker];
    const keep = typeof existing === 'string' && existing.length > 0 && (valid.size === 0 || valid.has(existing));
    next[speaker] = keep ? existing : (defaults[speaker] ?? '');
  }
  return next;
}

export function formatPodcastDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return '0:00';
  const total = Math.round(seconds);
  const minutes = Math.floor(total / 60);
  const remainder = total % 60;
  return `${minutes}:${String(remainder).padStart(2, '0')}`;
}

export function formatPodcastSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
