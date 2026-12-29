/// <reference lib="webworker" />
/**
 * Brain graph layout worker: runs placeNotesInBrain + buildSynapticTracts off
 * the UI thread for >5,000-node vaults and transfers Float32Array buffers back
 * with zero copy. Small graphs / jsdom stay synchronous in the main thread.
 */
import {
  buildSynapticTracts,
  generateBrainScaffold,
  placeNotesInBrain,
  type BrainLinkInput,
  type BrainNodeInput,
  type BrainNotePlacement,
  type BrainScaffold,
  type BrainTractOptions,
  type BrainSynapticTracts,
} from './brainGeometry';

const ctx = globalThis as unknown as {
  onmessage: ((event: MessageEvent) => void) | null;
  postMessage: (message: unknown, transfer?: Transferable[]) => void;
};

let scaffold: BrainScaffold | null = null;
let cachedLayout: { layoutId: number; placement: BrainNotePlacement } | null = null;

function transferableBuffers(arrays: Array<ArrayBufferView | undefined | null>): Transferable[] {
  const seen = new Set<ArrayBufferLike>();
  const list: Transferable[] = [];
  for (const array of arrays) {
    if (!array || !array.buffer) continue;
    if (seen.has(array.buffer)) continue;
    seen.add(array.buffer);
    list.push(array.buffer as ArrayBuffer);
  }
  return list;
}

ctx.onmessage = (event: MessageEvent) => {
  const msg = event.data as {
    id?: number;
    op?: string;
    layoutId?: number;
    nodes?: BrainNodeInput[];
    links?: BrainLinkInput[];
    nodeColor?: string;
    basePointSize?: number;
    options?: BrainTractOptions;
  };
  if (!msg || typeof msg !== 'object') return;
  const id = msg.id ?? 0;
  try {
    if (msg.op === 'layout') {
      if (!scaffold) scaffold = generateBrainScaffold();
      const placement = placeNotesInBrain(msg.nodes ?? [], msg.links ?? [], {
        scaffold,
        nodeColor: msg.nodeColor,
        basePointSize: msg.basePointSize,
      });
      // Keep a private copy of the arrays tracts need so transferring the
      // placement buffers back to the main thread does not detach them here.
      cachedLayout = {
        layoutId: msg.layoutId ?? 0,
        placement: {
          ...placement,
          ids: placement.ids.slice(),
          kinds: placement.kinds.slice(),
          positions: new Float32Array(placement.positions),
          colors: new Float32Array(placement.colors),
          hdr: new Float32Array(placement.hdr),
          sizes: new Float32Array(placement.sizes),
          phases: new Float32Array(placement.phases),
          regions: new Uint8Array(placement.regions),
          hemispheres: new Uint8Array(placement.hemispheres),
          domains: new Uint32Array(placement.domains),
          domainLabels: placement.domainLabels.slice(),
          domainRegions: new Uint8Array(placement.domainRegions),
          domainHemispheres: new Uint8Array(placement.domainHemispheres),
          indexById: new Map(placement.indexById),
        },
      };
      const payload = {
        count: placement.count,
        ids: placement.ids,
        kinds: placement.kinds,
        positions: placement.positions,
        colors: placement.colors,
        hdr: placement.hdr,
        sizes: placement.sizes,
        phases: placement.phases,
        regions: placement.regions,
        hemispheres: placement.hemispheres,
        domains: placement.domains,
        domainLabels: placement.domainLabels,
        domainCount: placement.domainCount,
        domainRegions: placement.domainRegions,
        domainHemispheres: placement.domainHemispheres,
        pointSize: placement.pointSize,
        accentColor: placement.accentColor,
      };
      const transfer = transferableBuffers([
        placement.positions,
        placement.colors,
        placement.hdr,
        placement.sizes,
        placement.phases,
        placement.regions,
        placement.hemispheres,
        placement.domains,
        placement.domainRegions,
        placement.domainHemispheres,
      ]);
      ctx.postMessage({ id, ok: true, layoutId: cachedLayout.layoutId, placement: payload }, transfer);
      return;
    }
    if (msg.op === 'tracts') {
      if (!cachedLayout) throw new Error('brain worker has no cached layout');
      if (cachedLayout.layoutId !== msg.layoutId) throw new Error('brain worker layout id mismatch');
      const tracts: BrainSynapticTracts = buildSynapticTracts(
        cachedLayout.placement,
        msg.links ?? [],
        msg.options ?? {},
      );
      const transfer = transferableBuffers([
        tracts.positions,
        tracts.progresses,
        tracts.phases,
        tracts.intensities,
        tracts.colors,
        tracts.pulseStarts,
        tracts.pulseControls,
        tracts.pulseEnds,
        tracts.pulsePhases,
        tracts.pulseColors,
        tracts.pulseIntensities,
        tracts.ribbonPositions,
        tracts.ribbonTangents,
        tracts.ribbonSides,
        tracts.ribbonProgresses,
        tracts.ribbonPhases,
        tracts.ribbonIntensities,
        tracts.ribbonColors,
        tracts.ribbonIndices,
      ]);
      ctx.postMessage({ id, ok: true, tracts }, transfer);
      return;
    }
    ctx.postMessage({ id, ok: false, error: `Unknown brain worker op: ${String(msg.op)}` });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    ctx.postMessage({ id, ok: false, error: message });
  }
};
