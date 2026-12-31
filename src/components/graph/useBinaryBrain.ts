// Brain data for vaults too large for the object graph: the compact binary graph
// is laid out in a worker, and titles, search focus, the active note and the
// retrieval trace are resolved to node indices on demand. Every index is tied to
// the load it came from and is dropped as soon as that load is replaced.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { tauriAPI, type GraphNode, type NoteFile } from '../../types';
import { GraphIndexResolver, collectTraceQueryIds } from '../../services/graphIndex';
import { graphNodeFromRecord } from '../../services/graphNeighborhood';
import { createCoalescedRunner, type CoalescedRunner } from '../../services/graphCoalesce';
import { buildTraceGlow, type TraceGlow, type TraceGlowNode } from '../../services/traceGlow';
import type { TraceViewState } from '../../services/retrievalTrace';
import { BinaryBrainLoader, type BinaryBrainLayout, type BinaryTractRequest } from './binaryBrainLoader';
import type { BrainNotePlacement, BrainScaffold, BrainSpatialGrid, BrainSynapticTracts } from './brainGeometry';

export interface BinaryBrainSource {
  vaultPath: string;
  /** Notes in the vault, to say what is loading. */
  noteCount: number;
  /** Latest structural version the app has seen; a change triggers a reload. */
  graphVersion: number;
  includeFolders: boolean;
  includeTopics: boolean;
  activePath: string | null;
  focusId: string | null;
  trace: (TraceViewState & { active: boolean; queryAnchor?: string | null }) | null;
  notes: NoteFile[];
}

interface Loaded {
  id: number;
  key: string;
  color: string;
  layout: BinaryBrainLayout;
  resolver: GraphIndexResolver;
}

export interface BinaryBrainFocus {
  hubIndex: number;
  members: Uint32Array;
}

export interface BinaryBrainTrace {
  glow: TraceGlow;
  byIndex: Map<number, TraceGlowNode>;
}

export interface BinaryBrain {
  /** Identifies the load the indices below belong to; 0 while nothing is loaded. */
  loadId: number;
  placement: BrainNotePlacement | null;
  grid: BrainSpatialGrid | null;
  nodeKinds: Uint8Array | null;
  error: string | null;
  retry: () => void;
  activeIndex: number;
  focus: BinaryBrainFocus | null;
  trace: BinaryBrainTrace | null;
  /** `urgent` (a click) reloads at once if the index turns out to be stale. */
  resolveNode: (index: number, urgent?: boolean) => Promise<GraphNode | null>;
  tracts: (request: BinaryTractRequest) => Promise<BrainSynapticTracts>;
}

// While a large vault is indexed the version keeps moving: wait between rebuilds.
const RELOAD_PACE = { minGapMs: 5000, durationFactor: 10 };

const createLoader = () =>
  new BinaryBrainLoader({
    fetchBinary: (options) => tauriAPI.getGraphBinary(options),
    createWorker: () => new Worker(new URL('./brainWorker.ts', import.meta.url), { type: 'module' }),
  });

const sourceKey = (source: BinaryBrainSource | null) =>
  source ? `${source.vaultPath}|${source.includeFolders ? 1 : 0}|${source.includeTopics ? 1 : 0}` : '';

export function useBinaryBrain(
  source: BinaryBrainSource | null,
  nodeColor: string,
  scaffold: BrainScaffold,
): BinaryBrain {
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [activeHit, setActiveHit] = useState<{ id: number; index: number } | null>(null);
  const [focusHit, setFocusHit] = useState<{ id: number; key: string; focus: BinaryBrainFocus } | null>(null);
  const [traceHit, setTraceHit] = useState<{ id: number; trace: BinaryBrainTrace } | null>(null);

  const key = sourceKey(source);
  const loaderRef = useRef<BinaryBrainLoader | null>(null);
  const runnerRef = useRef<CoalescedRunner | null>(null);
  const loadedRef = useRef<Loaded | null>(null);
  const latestRef = useRef({ source, nodeColor, key });
  latestRef.current = { source, nodeColor, key };
  const forceRef = useRef(false);
  const staleReloadRef = useRef<number | null>(null);
  const loadingRef = useRef(false);
  const loadCounterRef = useRef(0);

  // Indices of another vault or layer set number different nodes.
  const current = loaded && loaded.key === key ? loaded : null;
  loadedRef.current = current;

  const reload = useCallback(() => {
    forceRef.current = true;
    runnerRef.current?.schedule();
  }, []);

  const enabled = !!source;
  useEffect(() => {
    if (!enabled) return;
    const loader = createLoader();
    loaderRef.current = loader;
    const runner = createCoalescedRunner(async () => {
      const { source: wanted, nodeColor: color, key: wantedKey } = latestRef.current;
      if (!wanted) return false;
      const have = loadedRef.current;
      const force = forceRef.current;
      forceRef.current = false;
      if (!force && have && have.color === color && have.layout.graphVersion === wanted.graphVersion) return false;
      loadingRef.current = true;
      try {
        const layout = await loader.load({
          includeFolders: wanted.includeFolders,
          includeTopics: wanted.includeTopics,
          nodeColor: color,
        });
        if (!layout || latestRef.current.key !== wantedKey) return false;
        const resolver = new GraphIndexResolver({
          version: layout.graphVersion,
          includeFolders: wanted.includeFolders,
          includeTopics: wanted.includeTopics,
          // Reload once per version. The reload replaces this resolver, so the
          // stale lookup itself is never answered from the new numbering.
          onStale: async () => {
            if (staleReloadRef.current !== layout.graphVersion) {
              staleReloadRef.current = layout.graphVersion;
              forceRef.current = true;
              runnerRef.current?.scheduleAuto();
            }
            return null;
          },
        });
        setError(null);
        setLoaded({ id: ++loadCounterRef.current, key: wantedKey, color, layout, resolver });
      } catch (cause) {
        if (latestRef.current.key !== wantedKey) return false;
        console.warn('[brain] Binary graph layout failed.', cause);
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        loadingRef.current = false;
      }
    }, RELOAD_PACE);
    runnerRef.current = runner;
    return () => {
      runner.dispose();
      loader.reset();
      runnerRef.current = null;
      loaderRef.current = null;
      setLoaded(null);
      setError(null);
    };
  }, [enabled]);

  useEffect(() => {
    if (!enabled) return;
    setError(null);
    runnerRef.current?.schedule();
  }, [enabled, key, nodeColor]);

  useEffect(() => {
    if (!enabled) return;
    setError(null);
    runnerRef.current?.scheduleAuto();
  }, [enabled, source?.graphVersion]);

  // A vault or layer switch releases the old worker right away.
  useEffect(() => {
    setLoaded((previous) => (previous && previous.key !== key ? null : previous));
    if (loadedRef.current === null) loaderRef.current?.reset();
    staleReloadRef.current = null;
  }, [key]);

  const activePath = source?.activePath ?? null;
  useEffect(() => {
    if (!current || !activePath) {
      setActiveHit(null);
      return;
    }
    let cancelled = false;
    current.resolver
      .findNodes([activePath])
      .then((found) => {
        if (cancelled || found.stale) return;
        setActiveHit({ id: current.id, index: found.items[0]?.index ?? -1 });
      })
      .catch((cause) => console.warn('[brain] Active note lookup failed.', cause));
    return () => {
      cancelled = true;
    };
  }, [current, activePath]);

  const focusId = source?.focusId ?? null;
  useEffect(() => {
    if (!current || !focusId) {
      setFocusHit(null);
      return;
    }
    let cancelled = false;
    (async () => {
      const found = await current.resolver.findNodes([focusId]);
      if (cancelled || found.stale || found.items.length === 0) return;
      const hubIndex = found.items[0].index;
      const members = await loaderRef.current!.focusSet(hubIndex);
      if (!cancelled) setFocusHit({ id: current.id, key: focusId, focus: { hubIndex, members } });
    })().catch((cause) => console.warn('[brain] Focus lookup failed.', cause));
    return () => {
      cancelled = true;
    };
  }, [current, focusId]);

  const trace = source?.trace ?? null;
  const notes = source?.notes;
  useEffect(() => {
    if (!current || !trace?.active) {
      setTraceHit(null);
      return;
    }
    let cancelled = false;
    (async () => {
      const found = await current.resolver.resolveIds(collectTraceQueryIds(trace));
      if (cancelled || found.stale) return;
      const nodes = found.records.map(graphNodeFromRecord);
      const recordNotes: NoteFile[] = found.records
        .filter((record) => record.kind === 'note')
        .map((record) => ({
          path: record.path,
          relativePath: record.id,
          name: record.title,
          title: record.title,
          updatedAt: 0,
        }));
      const glow = buildTraceGlow(trace, { nodes, links: [] }, [...(notes ?? []), ...recordNotes]);
      if (!glow) return;
      const byIndex = new Map<number, TraceGlowNode>();
      for (const record of found.records) {
        const state = glow.nodes.get(record.id);
        if (state) byIndex.set(record.index, state);
      }
      setTraceHit({ id: current.id, trace: { glow, byIndex } });
    })().catch((cause) => console.warn('[brain] Trace lookup failed.', cause));
    return () => {
      cancelled = true;
    };
  }, [current, trace?.active, trace?.nodes, trace?.edges, trace?.selected, trace?.queryAnchor, notes]);

  const resolveNode = useCallback(async (index: number, urgent = false): Promise<GraphNode | null> => {
    const load = loadedRef.current;
    if (!load) return null;
    const page = await load.resolver.getNodes([index]);
    if (page.stale && urgent && loadedRef.current === load && !loadingRef.current) reload();
    if (page.stale || loadedRef.current !== load) return null;
    const record = page.items.find((item) => item.index === index);
    return record ? graphNodeFromRecord(record) : null;
  }, [reload]);

  const tracts = useCallback(
    (request: BinaryTractRequest) =>
      loaderRef.current?.tracts(request) ?? Promise.reject(new Error('Brain worker unavailable')),
    [],
  );

  const placement = useMemo<BrainNotePlacement | null>(() => {
    if (!current) return null;
    // Same arrays as the object placement, without any per-node strings or maps.
    return {
      ...current.layout,
      ids: [],
      kinds: [],
      domainLabels: [],
      indexById: new Map(),
      scaffold,
    };
  }, [current, scaffold]);

  return {
    loadId: current?.id ?? 0,
    placement,
    grid: current?.layout.grid ?? null,
    nodeKinds: current?.layout.nodeKinds ?? null,
    error,
    retry: reload,
    activeIndex: current && activeHit?.id === current.id ? activeHit.index : -1,
    focus: current && focusHit?.id === current.id && focusHit.key === focusId ? focusHit.focus : null,
    trace: current && traceHit?.id === current.id && trace?.active ? traceHit.trace : null,
    resolveNode,
    tracts,
  };
}
