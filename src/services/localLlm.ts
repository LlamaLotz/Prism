import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  LocalLlmCancelDownloadResponse,
  LocalLlmDeleteResponse,
  LocalLlmDownloadProgressEvent,
  LocalLlmDownloadRequest,
  LocalLlmDownloadResponse,
  LocalLlmStartResponse,
  LocalLlmStatus,
  LocalLlmStopResponse,
  LocalLlmTierId,
} from '../types';
import { serialQueue } from './serialQueue';

/** Optional built-in offline assistant: RAM-tiered Qwen 3.5 models. */
export const LOCAL_QWEN_MODEL_ID = 'Qwen3.5-4B-Q4_K_M';
export const LOCAL_QWEN_TIER_IDS: LocalLlmTierId[] = ['qwen3.5-4b', 'qwen3.5-9b', 'qwen3.5-35b-a3b'];

// A cancel, delete or stop must not overtake the download it follows. Starting
// stays outside: it waits for the server and must not delay a stop.
const change = serialQueue();

export const localLlmStatus = (): Promise<LocalLlmStatus> =>
  invoke<LocalLlmStatus>('local_llm_status');

export const localLlmDownload = (
  request: LocalLlmDownloadRequest,
): Promise<LocalLlmDownloadResponse> =>
  change(() => invoke<LocalLlmDownloadResponse>('local_llm_download', { request }));

export const localLlmCancelDownload = (): Promise<LocalLlmCancelDownloadResponse> =>
  change(() => invoke<LocalLlmCancelDownloadResponse>('local_llm_cancel_download'));

export const localLlmDelete = (tierId?: LocalLlmTierId | null): Promise<LocalLlmDeleteResponse> =>
  change(() =>
    invoke<LocalLlmDeleteResponse>('local_llm_delete', { request: { tierId: tierId ?? null } }),
  );

export const localLlmStart = (tierId?: LocalLlmTierId | null): Promise<LocalLlmStartResponse> =>
  invoke<LocalLlmStartResponse>('local_llm_start', { request: { tierId: tierId ?? null } });

export const localLlmStop = (): Promise<LocalLlmStopResponse> =>
  change(() => invoke<LocalLlmStopResponse>('local_llm_stop'));

export function subscribeLocalLlmDownloadProgress(
  listener: (event: LocalLlmDownloadProgressEvent) => void,
): () => void {
  let stopped = false;
  let unlisten: UnlistenFn | null = null;
  void listen<LocalLlmDownloadProgressEvent>('local-llm-download-progress', ({ payload }) => {
    if (!stopped && payload) listener(payload);
  })
    .then((fn) => {
      if (stopped) fn();
      else unlisten = fn;
    })
    .catch(() => {
      /* Non-Tauri previews have no event bridge. */
    });
  return () => {
    stopped = true;
    unlisten?.();
    unlisten = null;
  };
}

export const localLlm = {
  status: localLlmStatus,
  download: localLlmDownload,
  cancelDownload: localLlmCancelDownload,
  delete: localLlmDelete,
  start: localLlmStart,
  stop: localLlmStop,
  subscribeProgress: subscribeLocalLlmDownloadProgress,
};
