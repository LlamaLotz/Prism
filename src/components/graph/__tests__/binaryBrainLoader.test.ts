// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { describe, expect, it, vi } from 'vitest';
import { BinaryBrainLoader } from '../binaryBrainLoader';

function fakeWorkers() {
  const workers: any[] = [];
  const createWorker = () => {
    const worker = {
      onmessage: null,
      onerror: null,
      sent: [],
      terminated: false,
      postMessage(message, transfer) {
        this.sent.push({ message, transfer });
      },
      terminate() {
        this.terminated = true;
      },
      reply(extra) {
        const { message } = this.sent.at(-1);
        this.onmessage({ data: { id: message.id, ok: true, ...extra } });
      },
    };
    workers.push(worker);
    return worker;
  };
  return { workers, createWorker };
}

const options = { includeFolders: true, includeTopics: false, nodeColor: '#38bdf8' };
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('BinaryBrainLoader', () => {
  it('transfers the binary buffer to the worker instead of copying it', async () => {
    const { workers, createWorker } = fakeWorkers();
    const buffer = new ArrayBuffer(64);
    const fetchBinary = vi.fn(async () => buffer);
    const loader = new BinaryBrainLoader({ fetchBinary, createWorker });
    const loading = loader.load(options);
    await tick();
    expect(fetchBinary).toHaveBeenCalledWith({ includeFolders: true, includeTopics: false });
    expect(workers[0].sent[0].transfer).toEqual([buffer]);
    workers[0].reply({ placement: { graphVersion: 7 } });
    await expect(loading).resolves.toEqual({ graphVersion: 7 });
  });

  it('rejects when the worker fails, frees it and works again on retry', async () => {
    const { workers, createWorker } = fakeWorkers();
    const loader = new BinaryBrainLoader({ fetchBinary: async () => new ArrayBuffer(8), createWorker });
    const failing = loader.load(options);
    await tick();
    workers[0].onerror({ message: 'out of memory' });
    await expect(failing).rejects.toThrow('out of memory');
    expect(workers[0].terminated).toBe(true);
    const retry = loader.load(options);
    await tick();
    workers[1].reply({ placement: { graphVersion: 1 } });
    await expect(retry).resolves.toEqual({ graphVersion: 1 });
  });

  it('keeps the old worker until the reload succeeds, then terminates it', async () => {
    const { workers, createWorker } = fakeWorkers();
    const loader = new BinaryBrainLoader({ fetchBinary: async () => new ArrayBuffer(8), createWorker });
    const first = loader.load(options);
    await tick();
    workers[0].reply({ placement: {} });
    await first;
    const second = loader.load(options);
    await tick();
    expect(workers[0].terminated).toBe(false);
    workers[1].reply({ placement: {} });
    await second;
    expect(workers[0].terminated).toBe(true);
    expect(workers[1].terminated).toBe(false);
  });

  it('terminates every worker on reset and ignores the load it interrupted', async () => {
    const { workers, createWorker } = fakeWorkers();
    const loader = new BinaryBrainLoader({ fetchBinary: async () => new ArrayBuffer(8), createWorker });
    const loading = loader.load(options);
    await tick();
    loader.reset();
    await expect(loading).resolves.toBeNull();
    expect(workers[0].terminated).toBe(true);
    await expect(loader.tracts({ maxTracts: 1, segments: 1 })).rejects.toThrow('disposed');
  });
});
