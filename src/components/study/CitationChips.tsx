import type { StudySource } from '../../services/study';

export interface CitationChipsProps {
  sourceIds?: string[] | null;
  sources: StudySource[];
  onSource: (id: string) => void;
}

const stripPrefix = (value: string) => String(value ?? '').trim().replace(/^(?:note|web|doc):/i, '').toLowerCase();

const normalizePath = (value: string) =>
  String(value ?? '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\/+/, '')
    .replace(/\.md$/i, '')
    .toLowerCase();

const basename = (value: string) => {
  const normalized = normalizePath(value);
  const index = normalized.lastIndexOf('/');
  return index >= 0 ? normalized.slice(index + 1) : normalized;
};

interface ResolvedCitation {
  source: StudySource;
  number: number;
}

function resolveCitation(rawId: string, sources: StudySource[]): ResolvedCitation | null {
  const clean = String(rawId ?? '').trim();
  if (!clean) return null;
  let index = sources.findIndex((source) => source.id === clean);
  if (index < 0) {
    const canonical = stripPrefix(clean);
    index = sources.findIndex((source) => stripPrefix(source.id) === canonical);
  }
  if (index < 0) {
    const unPrefixed = clean.replace(/^(?:note|web|doc):/i, '').trim();
    const canonical = stripPrefix(clean);
    const normalized = normalizePath(unPrefixed);
    const base = basename(unPrefixed);
    const titleKey = clean.toLowerCase();
    const canonicalTitleKey = canonical.toLowerCase();
    index = sources.findIndex((source) => {
      const sourcePath = normalizePath(source.path ?? '');
      const sourceId = normalizePath(String(source.id ?? '').replace(/^(?:note|web|doc):/i, ''));
      const sourceBase = basename(source.path || String(source.id ?? '').replace(/^(?:note|web|doc):/i, ''));
      const title = String(source.title ?? '').trim().toLowerCase();
      const normalizedTitle = normalizePath(source.title ?? '');
      return (
        (normalized !== '' && (sourcePath === normalized || sourceId === normalized)) ||
        (base !== '' && sourceBase !== '' && sourceBase === base) ||
        (title !== '' && (title === titleKey || title === canonicalTitleKey || title === base || (normalized !== '' && normalizedTitle === normalized)))
      );
    });
  }
  if (index < 0) return null;
  return { source: sources[index], number: index + 1 };
}

/**
 * Compact numbered citation pills for a saved material.
 * - Numbers come from the deterministic 1-based order of the snapshot sources.
 * - Prefix-stripped ids, normalized paths, basenames and titles all resolve.
 * - Raw UUIDs / internal ids are never rendered as visible text; unresolved
 *   references collapse into a quiet `Ref` pill.
 */
export function CitationChips({ sourceIds, sources, onSource }: CitationChipsProps) {
  const rawIds = Array.isArray(sourceIds) ? sourceIds.filter((id) => typeof id === 'string' && id.trim()) : [];
  if (!rawIds.length) return null;
  const snapshot = Array.isArray(sources) ? sources : [];
  const resolved: ResolvedCitation[] = [];
  const unresolved: string[] = [];
  const seenSources = new Set<string>();
  const seenRaw = new Set<string>();
  for (const rawId of rawIds) {
    const clean = rawId.trim();
    const match = resolveCitation(clean, snapshot);
    if (match) {
      if (seenSources.has(match.source.id)) continue;
      seenSources.add(match.source.id);
      resolved.push(match);
    } else {
      const refKey = stripPrefix(clean);
      if (!seenRaw.has(refKey)) {
        seenRaw.add(refKey);
        unresolved.push(clean);
      }
    }
  }
  return (
    <div className="study-citations" data-citation-count={resolved.length}>
      {resolved.map(({ source, number }) => {
        const name = String(source.title ?? '').trim() || `Source ${number}`;
        return (
          <button
            key={source.id}
            type="button"
            className="study-citation-chip"
            data-citation-number={number}
            data-missing={source.missing ? 'true' : undefined}
            aria-label={name === `Source ${number}` ? name : `Source ${number}: ${name}`}
            title={source.missing ? `${name} (unavailable)` : name}
            onClick={(event) => {
              event.stopPropagation();
              onSource(source.id);
            }}
          >
            {number}
          </button>
        );
      })}
      {unresolved.map((rawId) => (
        <span
          key={`ref-${rawId}`}
          className="study-citation-chip study-citation-chip--ref"
          title="Referenced source"
          aria-label="Referenced source"
        >
          Ref
        </span>
      ))}
    </div>
  );
}
