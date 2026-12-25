import { invoke } from '@tauri-apps/api/core';
import type { OcrMode, PrepareDocumentBatchRequest, PrepareDocumentImportRequest, VideoVisualAnalysis, WebCrawlScope } from '../types';
export interface ImportOptions { requireExistingFolder?:boolean; name: string; folder: string; splitLevel: number | null; keepSource: boolean; separateCopy: boolean; excludedOutputs: string[] }
export interface ImportSummary { id: string; title: string; state: string; revision: string; outputs: number; needsRefresh: boolean; batchId?: string | null; batchLabel?: string | null }
export interface PrepareOptions { ocrMode?: OcrMode; videoVisualAnalysis?: VideoVisualAnalysis; webCrawlScope?: WebCrawlScope; maxSublinks?: number }
export type BatchPrepareRequest = PrepareDocumentBatchRequest;
export interface BatchFailure { source: string; error: string }
export interface BatchImportItem extends ImportSummary { source: string; destination: string; cached: boolean; warnings?: string[] | null }
export interface BatchPrepareResult { batchId: string; batchLabel: string; imports: BatchImportItem[]; failures: BatchFailure[]; skipped: BatchFailure[] }
export interface BatchCommitResult { committed: string[]; skipped: BatchFailure[]; failed: BatchFailure[] }
export interface PreviewOutput { key: string; name: string; path: string; markdown: string; totalChars: number; conflict: string | null }
export interface ImportPreview { conflicts: number; retainedTotal: number; skippedTotal: number; skipped: [string, string][]; id: string; token: string; options: ImportOptions; outputs: PreviewOutput[]; offset: number; total: number; warnings: string[]; retained: string[]; needsRefresh: boolean }
export interface DocumentSource { blockId: string; revision: string; title: string; extractor: string; extractorVersion: string; excerpt: string; modified: boolean; source: string; sourceStatus: string; retained: boolean; location: null | { page?: number; slide?: number; sheet?: string; cells?: string; bbox?: number[]; textRange?: number[]; timeRange?: number[]; url?: string } }
export const documents = {
  prepare: (kind: 'file' | 'url', value: string, method = 'yt-dlp', savedRevision: string | null = null, folder = '', options: PrepareOptions = {}) => invoke<ImportSummary>('prepare_document_import', {
    request: {
      kind,
      value,
      method,
      savedRevision,
      folder,
      ocrMode: options.ocrMode ?? 'adaptive',
      videoVisualAnalysis: options.videoVisualAnalysis ?? 'ocr',
      webCrawlScope: options.webCrawlScope ?? 'single',
      maxSublinks: options.maxSublinks ?? 15,
    } satisfies PrepareDocumentImportRequest,
  }),
  prepareBatch: (request: BatchPrepareRequest) => invoke<BatchPrepareResult>('prepare_document_batch', { request }),
  commitBatch: (batchId: string) => invoke<BatchCommitResult>('commit_document_batch', { batchId }),
  list: () => invoke<ImportSummary[]>('list_document_imports'),
  preview: (id: string, offset = 0, limit = 100, contentOffset = 0) => invoke<ImportPreview>('get_document_preview', { id, offset, limit, contentOffset }),
  update: (id: string, options: ImportOptions) => invoke<void>('update_document_import', { id, options }),
  recover: (id: string) => invoke<void>('recover_document_import', { id }),
  commit: (id: string, token: string) => invoke<{ operationId: string; undoAvailable: boolean; paths: string[] }>('commit_document_import', { id, token }),
  noteSources: (path: string, offset = 0) => invoke<{entries: {blockId:string;excerpt:string;line:number}[]; offset:number; total:number}>('list_note_document_sources', {path, offset}),
  source: (blockId: string) => invoke<DocumentSource>('get_document_source', { blockId }),
  openSource: (blockId: string) => invoke<void>('open_document_source', { blockId }),
};
