// React hook that loads the Neural View binary projection + folder metadata,
// tracks background recompute progress, and resolves hover metadata with a
// small LRU cache. Never loads note body text; only the metadata returned by
// `get_neural_hover_meta` is displayed.
import { useCallback, useEffect, useRef, useState } from 'react';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import {
  getNeuralFolders,
  getNeuralHoverMeta,
  getNeuralProjectionBinary,
  getNeuralProjectionStatus,
  parseNeuralBinary,
  recomputeNeuralProjection,
  type NeuralFolderEntry,
  type NeuralFoldersPayload,
  type NeuralHoverMetaItem,
  type NeuralLayoutKind,
  type NeuralProjectionProgressEvent,
  type NeuralProjectionStatus,
  type ParsedNeuralBinary,
} from '../../services/neuralBinary';

const HOVER_CACHE_LIMIT = 256;
const HOVER_BATCH_LIMIT = 64;

export interface UseNeuralProjectionOptions {
  /** Active note path used to resolve `activeNoteIndex` for the highlight. */
  activeNotePath?: string | null;
  /** Active vault path, used to ignore progress events for another vault. */
  vaultPath?: string;
  enabled?: boolean;
  initialIncludeBlocks?: boolean;
}

export interface UseNeuralProjectionResult {
  binary: ParsedNeuralBinary | null;
  folders: NeuralFoldersPayload | null;
  folderEntries: NeuralFolderEntry[];
  activeNoteIndex: number | null;
  loading: boolean;
  computing: boolean;
  progress: number;
  error: string | null;
  message: string | null;
  layoutKind: NeuralLayoutKind;
  includeBlocks: boolean;
  setIncludeBlocks: (next: boolean | ((prev: boolean) => boolean)) => void;
  recompute: (matryoshkaDim?: 128 | 256) => Promise<NeuralProjectionStatus | null>;
  retry: () => void;
  getHoverMeta: (kind: 'note' | 'block', indices: number[]) => Promise<NeuralHoverMetaItem[]>;
}

const clamp01 = (value: number): number => {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(1, value));
};

const errorText = (error: unknown): string =>
  error instanceof Error ? error.message : typeof error === 'string' ? error : String(error);

const normalizePath = (path: string): string => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

export function useNeuralProjection(options: UseNeuralProjectionOptions = {}): UseNeuralProjectionResult {
  const { activeNotePath = null, vaultPath = '', enabled = true, initialIncludeBlocks = false } = options;

  const [includeBlocks, setIncludeBlocksState] = useState(initialIncludeBlocks);
  const [binary, setBinary] = useState<ParsedNeuralBinary | null>(null);
  const [folders, setFolders] = useState<NeuralFoldersPayload | null>(null);
  const [activeNoteIndex, setActiveNoteIndex] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const [computing, setComputing] = useState(false);
  const [progress, setProgress] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [layoutKind, setLayoutKind] = useState<NeuralLayoutKind>('none');
  const [reloadToken, setReloadToken] = useState(0);

  const binaryRef = useRef<ParsedNeuralBinary | null>(null);
  const versionRef = useRef<number | null>(null);
  const activeNotePathRef = useRef<string | null>(activeNotePath);
  activeNotePathRef.current = activeNotePath;
  const vaultPathRef = useRef(vaultPath);
  vaultPathRef.current = vaultPath;
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;

  const binarySeqRef = useRef(0);
  const foldersSeqRef = useRef(0);
  const reloadRef = useRef<() => void>(() => {});
  reloadRef.current = () => setReloadToken((value) => value + 1);

  const setIncludeBlocks = useCallback((next: boolean | ((prev: boolean) => boolean)) => {
    setIncludeBlocksState((prev) => (typeof next === 'function' ? next(prev) : next));
  }, []);

  const applyStatus = useCallback((status: NeuralProjectionStatus | null, allowReload: boolean) => {
    if (!status) return;
    setLayoutKind(status.layoutKind ?? 'none');
    setProgress(clamp01(status.progress));
    setMessage(status.message ?? null);
    if (status.state === 'computing') {
      setComputing(true);
      setError(null);
    } else if (status.state === 'error') {
      setComputing(false);
      setError(status.message ?? 'Neural projection failed');
    } else if (status.state === 'ready') {
      setComputing(false);
      if (allowReload && status.projectionVersion !== versionRef.current) reloadRef.current();
    } else if (status.state === 'empty' || status.state === 'idle') {
      setComputing(false);
    }
  }, []);

  // Load the binary snapshot. Reloads when the projection finishes, when the
  // Blocks toggle changes, or when folders/hover metadata report staleness.
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    const seq = ++binarySeqRef.current;
    setLoading(true);
    setError(null);
    (async () => {
      try {
        const buffer = await getNeuralProjectionBinary(includeBlocks);
        const parsed = parseNeuralBinary(buffer);
        if (cancelled || seq !== binarySeqRef.current) return;
        binaryRef.current = parsed;
        versionRef.current = parsed.projectionVersion;
        setBinary(parsed);
        setLoading(false);
        setLayoutKind(parsed.geometricFallback ? 'geometric_fallback' : parsed.noteCount > 0 ? 'umap' : 'none');
        if (parsed.computing) {
          setComputing(true);
          setMessage(null);
          // Progress is telemetry; command responses remain authoritative.
          getNeuralProjectionStatus()
            .then((status) => {
              if (cancelled || seq !== binarySeqRef.current) return;
              applyStatus(status, false);
            })
            .catch(() => undefined);
        } else {
          setComputing(false);
          if (!parsed.stale) setProgress((current) => (parsed.noteCount > 0 ? 1 : current));
        }
      } catch (err) {
        if (cancelled || seq !== binarySeqRef.current) return;
        binaryRef.current = null;
        versionRef.current = null;
        setBinary(null);
        setLoading(false);
        setComputing(false);
        setError(errorText(err));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [enabled, includeBlocks, reloadToken, applyStatus]);

  // Folder metadata follows the binary snapshot's projectionVersion and the
  // active note. A stale answer asks for a fresh binary snapshot.
  useEffect(() => {
    if (!enabled || !binary) return;
    const requestedVersion = binary.projectionVersion;
    const seq = ++foldersSeqRef.current;
    let cancelled = false;
    (async () => {
      try {
        const payload = await getNeuralFolders(requestedVersion, activeNotePathRef.current);
        if (cancelled || seq !== foldersSeqRef.current) return;
        if (payload.stale || payload.projectionVersion !== requestedVersion) {
          reloadRef.current();
          return;
        }
        setFolders(payload);
        setActiveNoteIndex(payload.activeNoteIndex ?? null);
      } catch {
        if (cancelled || seq !== foldersSeqRef.current) return;
        // Points are still drawable without folder labels.
        setFolders({ stale: false, projectionVersion: requestedVersion, activeNoteIndex: null, folders: [] });
        setActiveNoteIndex(null);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [enabled, binary, activeNotePath]);

  // Background recompute telemetry. Listener failures (browser harnesses
  // without the Tauri event bridge) are ignored; polling/commands still work.
  useEffect(() => {
    if (!enabled) return;
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    const onProgress = (event: { payload: NeuralProjectionProgressEvent }) => {
      const data = event?.payload;
      if (!data || typeof data !== 'object') return;
      const expectedVault = vaultPathRef.current;
      if (expectedVault && data.vaultPath && normalizePath(expectedVault) !== normalizePath(data.vaultPath)) {
        return;
      }
      if (data.layoutKind) setLayoutKind(data.layoutKind);
      setProgress(clamp01(data.progress));
      setMessage(data.message ?? null);
      if (data.state === 'computing') {
        setComputing(true);
        setError(null);
      } else if (data.state === 'ready') {
        setComputing(false);
        setProgress(1);
        // A finished recompute publishes new coordinates: reload them.
        reloadRef.current();
      } else if (data.state === 'error') {
        setComputing(false);
        setError(data.message ?? 'Neural projection failed');
      }
    };
    listen<NeuralProjectionProgressEvent>('neural-projection-progress', onProgress)
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [enabled]);

  const recompute = useCallback(
    async (matryoshkaDim?: 128 | 256): Promise<NeuralProjectionStatus | null> => {
      if (!enabledRef.current) return null;
      setError(null);
      setComputing(true);
      setProgress(0);
      try {
        const status = await recomputeNeuralProjection(matryoshkaDim);
        applyStatus(status, true);
        return status;
      } catch (err) {
        setComputing(false);
        setError(errorText(err));
        return null;
      }
    },
    [applyStatus],
  );

  // Bounded LRU hover metadata cache keyed by projectionVersion:kind:index.
  const hoverCacheRef = useRef<Map<string, NeuralHoverMetaItem>>(new Map());
  useEffect(() => {
    hoverCacheRef.current.clear();
  }, [binary?.projectionVersion]);

  const cacheGet = useCallback((key: string): NeuralHoverMetaItem | undefined => {
    const cache = hoverCacheRef.current;
    const value = cache.get(key);
    if (!value) return undefined;
    cache.delete(key);
    cache.set(key, value);
    return value;
  }, []);

  const cachePut = useCallback((key: string, value: NeuralHoverMetaItem) => {
    const cache = hoverCacheRef.current;
    if (cache.has(key)) cache.delete(key);
    cache.set(key, value);
    while (cache.size > HOVER_CACHE_LIMIT) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined) break;
      cache.delete(oldest);
    }
  }, []);

  const getHoverMeta = useCallback(
    async (kind: 'note' | 'block', indices: number[]): Promise<NeuralHoverMetaItem[]> => {
      const version = versionRef.current;
      if (version === null || !Array.isArray(indices) || indices.length === 0) return [];
      const deduped = Array.from(
        new Set(indices.filter((index) => Number.isInteger(index) && index >= 0)),
      );
      const found: NeuralHoverMetaItem[] = [];
      const missing: number[] = [];
      for (const index of deduped) {
        const cached = cacheGet(`${version}:${kind}:${index}`);
        if (cached) found.push(cached);
        else missing.push(index);
      }
      if (!missing.length) return found;

      const seen = new Set(found.map((item) => `${item.index}:${item.kind}`));
      for (let start = 0; start < missing.length; start += HOVER_BATCH_LIMIT) {
        const chunk = missing.slice(start, start + HOVER_BATCH_LIMIT);
        try {
          const payload = await getNeuralHoverMeta(version, kind, chunk);
          if (!payload || payload.stale) {
            // The snapshot moved on; ignore stale metadata and reload points.
            reloadRef.current();
            continue;
          }
          for (const item of payload.items ?? []) {
            if (!item || item.kind !== kind || !chunk.includes(item.index)) continue;
            cachePut(`${version}:${item.kind}:${item.index}`, item);
            const key = `${item.index}:${item.kind}`;
            if (!seen.has(key)) {
              seen.add(key);
              found.push(item);
            }
          }
        } catch {
          // Hover metadata is optional; no tooltip beats a broken overlay.
        }
      }
      return found;
    },
    [cacheGet, cachePut],
  );

  const retry = useCallback(() => {
    setError(null);
    reloadRef.current();
  }, []);

  return {
    binary,
    folders,
    folderEntries: folders?.folders ?? [],
    activeNoteIndex,
    loading,
    computing,
    progress,
    error,
    message,
    layoutKind,
    includeBlocks,
    setIncludeBlocks,
    recompute,
    retry,
    getHoverMeta,
  };
}
