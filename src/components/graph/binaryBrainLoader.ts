// Owns the brain worker that lays out the compact binary graph. The raw buffer
// is transferred to the worker (never copied) and each reload gets a fresh
// worker, so the previous graph's memory is released with it. There is no
// main-thread fallback: at this size a worker failure is reported to the user.
import type { BrainSpatialGrid, BrainSynapticTracts } from './brainGeometry';
import type { BrainBinaryPlacement } from './brainBinaryGeometry';

export interface BinaryBrainLayout extends BrainBinaryPlacement {
  graphVersion: number;
  nodeCount: number;
  edgeCount: number;
  grid: BrainSpatialGrid;
}

export interface BinaryLoadOptions {
  includeFolders: boolean;
  includeTopics: boolean;
  nodeColor: string;
}

export interface BinaryTractRequest {
  maxTracts: number;
  segments: number;
  priorityIndices?: Uint32Array | number[] | null;
  activeIndex?: number | null;
}

export interface BrainWorkerLike {
  onmessage: ((event: MessageEvent) => void) | null;
  onerror: ((event: ErrorEvent) => void) | null;
  postMessage(message: unknown, transfer?: Transferable[]): void;
  terminate(): void;
}

export interface BinaryBrainLoaderDeps {
  fetchBinary: (options: { includeFolders: boolean; includeTopics: boolean }) => Promise<ArrayBuffer>;
  createWorker: () => BrainWorkerLike;
}

interface Channel {
  worker: BrainWorkerLike;
  pending: Map<number, { resolve: (value: any) => void; reject: (reason: Error) => void }>;
  failed: Error | null;
}

const DISPOSED = 'Brain worker disposed';

export class BinaryBrainLoader {
  private channel: Channel | null = null;
  /** Worker still laying out; not yet serving requests. */
  private loading: Channel | null = null;
  private nextId = 0;
  private generation = 0;

  constructor(private readonly deps: BinaryBrainLoaderDeps) {}

  private open(): Channel {
    const worker = this.deps.createWorker();
    const channel: Channel = { worker, pending: new Map(), failed: null };
    worker.onmessage = (event: MessageEvent) => {
      const data = event.data as { id?: number; ok?: boolean; error?: string };
      const entry = channel.pending.get(data?.id ?? -1);
      if (!entry) return;
      channel.pending.delete(data.id as number);
      if (data.ok) entry.resolve(data);
      else entry.reject(new Error(data.error || 'Brain worker request failed'));
    };
    worker.onerror = (event: ErrorEvent) => {
      channel.failed = new Error(event.message || 'Brain worker crashed');
      this.close(channel, channel.failed);
    };
    return channel;
  }

  private close(channel: Channel | null, reason: Error = new Error(DISPOSED)): void {
    if (!channel) return;
    channel.worker.terminate();
    for (const entry of channel.pending.values()) entry.reject(reason);
    channel.pending.clear();
  }

  private send(channel: Channel | null, message: Record<string, unknown>, transfer?: Transferable[]): Promise<any> {
    if (!channel) return Promise.reject(new Error(DISPOSED));
    if (channel.failed) return Promise.reject(channel.failed);
    const id = ++this.nextId;
    return new Promise((resolve, reject) => {
      channel.pending.set(id, { resolve, reject });
      try {
        channel.worker.postMessage({ ...message, id }, transfer);
      } catch (error) {
        channel.pending.delete(id);
        reject(error instanceof Error ? error : new Error(String(error)));
      }
    });
  }

  /** Fetches and lays out the graph. Resolves `null` when superseded or reset. */
  async load(options: BinaryLoadOptions): Promise<BinaryBrainLayout | null> {
    const generation = ++this.generation;
    this.close(this.loading);
    this.loading = null;
    let channel: Channel | null = null;
    try {
      const buffer = await this.deps.fetchBinary({
        includeFolders: options.includeFolders,
        includeTopics: options.includeTopics,
      });
      if (generation !== this.generation) return null;
      channel = this.loading = this.open();
      const result = await this.send(channel, { op: 'binaryLayout', buffer, nodeColor: options.nodeColor }, [buffer]);
      if (generation !== this.generation) return null;
      this.close(this.channel);
      this.channel = channel;
      this.loading = null;
      return result.placement as BinaryBrainLayout;
    } catch (error) {
      if (generation !== this.generation) return null;
      this.close(channel);
      this.loading = null;
      throw error;
    }
  }

  async tracts(options: BinaryTractRequest): Promise<BrainSynapticTracts> {
    const { priorityIndices, activeIndex, ...rest } = options;
    const message = { op: 'binaryTracts', options: rest, priorityIndices, activeIndex };
    return (await this.send(this.channel, message)).tracts;
  }

  /** Indices a folder, topic or note spotlights (the hub included). */
  async focusSet(index: number): Promise<Uint32Array> {
    return (await this.send(this.channel, { op: 'binaryFocus', index })).indices;
  }

  /** Terminates the workers and supersedes any load in flight. */
  reset(): void {
    this.generation += 1;
    this.close(this.loading);
    this.close(this.channel);
    this.loading = null;
    this.channel = null;
  }
}
