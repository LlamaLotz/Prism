import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  LocalLlmCancelDownloadResponse,
  LocalLlmDeleteResponse,
  LocalLlmDownloadProgressEvent,
  LocalLlmDownloadResponse,
  LocalLlmStartResponse,
  LocalLlmStatus,
  LocalLlmStopResponse,
} from '../types';

/** Optional built-in offline assistant: Qwen 3.5 4B (Qwen3.5-4B-Q4_K_M). */
export const LOCAL_QWEN_MODEL_ID = 'Qwen3.5-4B-Q4_K_M';
export const LOCAL_QWEN_DOWNLOAD_LABEL = '~2.5 GB';
export const LOCAL_QWEN_VISION_DOWNLOAD_LABEL = '+0.7 GB mmproj';

export const localLlmStatus = (): Promise<LocalLlmStatus> =>
  invoke<LocalLlmStatus>('local_llm_status');

export const localLlmDownload = (includeVision: boolean): Promise<LocalLlmDownloadResponse> =>
  invoke<LocalLlmDownloadResponse>('local_llm_download', { request: { includeVision } });

export const localLlmCancelDownload = (): Promise<LocalLlmCancelDownloadResponse> =>
  invoke<LocalLlmCancelDownloadResponse>('local_llm_cancel_download');

export const localLlmDelete = (): Promise<LocalLlmDeleteResponse> =>
  invoke<LocalLlmDeleteResponse>('local_llm_delete');

export const localLlmStart = (): Promise<LocalLlmStartResponse> =>
  invoke<LocalLlmStartResponse>('local_llm_start');

export const localLlmStop = (): Promise<LocalLlmStopResponse> =>
  invoke<LocalLlmStopResponse>('local_llm_stop');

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
