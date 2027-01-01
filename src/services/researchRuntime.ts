import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  ResearchActivityEvent,
  ResearchAnswerEvent,
  ResearchCandidatesEvent,
  ResearchPhaseEvent,
  ResearchSession,
  ResearchStartArgs,
  ResearchSummary,
} from '../types';
import type { Collection } from './study';

export interface ResearchPreview {
  title: string;
  text: string;
  url?: string;
  chars: number;
}

/** What a save could only partly do. */
export interface ResearchSaveShortfall {
  /** Saved sources that hold only a search excerpt. */
  excerpts?: number;
  /** Sources with no text at all; nothing was saved for them. */
  unreadKeys?: string[];
}

export interface ResearchSubscription {
  onPhase?: (event: ResearchPhaseEvent) => void;
  onActivity?: (event: ResearchActivityEvent) => void;
  onCandidates?: (event: ResearchCandidatesEvent) => void;
  onAnswer?: (event: ResearchAnswerEvent) => void;
  /** Called once every listener is registered: the moment to read the session. */
  onReady?: () => void;
}

export interface ResearchSearchStatus {
  exaKey: boolean;
  searxngUrl: string;
}

// "Research settings" asks Settings to show its Research part, not just the page.
let settingsAskedAt = 0;
export const askForResearchSettings = () => { settingsAskedAt = Date.now(); };
/** True once after a request; one that nothing took up in time lapses. */
export function takeResearchSettingsRequest(): boolean {
  const asked = Date.now() - settingsAskedAt < 5000;
  settingsAskedAt = 0;
  return asked;
}

/**
 * Typed bridge to the Rust research runtime. Events are token-scoped: a newer
 * run must never receive a stale candidate list from an older job.
 */
export const researchRuntime = {
  start: (args: ResearchStartArgs) =>
    invoke<{ jobId: string; sessionId: string }>('research_start', { ...args }),
  cancel: (jobId: string) =>
    invoke<void>('research_cancel', { jobId }),
  get: (sessionId: string) =>
    invoke<ResearchSession>('research_get', { sessionId }),
  list: (vaultPath: string, limit?: number) =>
    invoke<ResearchSummary[]>('research_list', { vaultPath, ...(limit ? { limit } : {}) }),
  remove: (vaultPath: string, sessionId: string) =>
    invoke<void>('research_delete', { vaultPath, sessionId }),
  saveReport: (vaultPath: string, sessionId: string) =>
    invoke<{ path: string }>('research_save_report', { vaultPath, sessionId }),
  addSources: (vaultPath: string, collectionId: string, keys: string[]) =>
    invoke<Collection & ResearchSaveShortfall>('research_add_sources', { vaultPath, collectionId, keys }),
  createNotes: (vaultPath: string, keys: string[], folder: string) =>
    invoke<{ folder: string; paths: string[] } & ResearchSaveShortfall>('research_create_notes', { vaultPath, keys, folder }),
  addUrl: (vaultPath: string, collectionId: string, url: string) =>
    invoke<Collection>('research_add_url', { vaultPath, collectionId, url }),
  /** Saves a web page as a note; `existing` when it was saved before. */
  addUrlNote: (vaultPath: string, url: string) =>
    invoke<{ path: string; existing: boolean }>('research_add_url_note', { vaultPath, url }),
  preview: (key: string) =>
    invoke<ResearchPreview>('research_preview', { key }),
  /** An empty key removes the stored one. The key is never read back. */
  setSearchKey: (provider: 'exa', key: string) =>
    invoke<void>('research_set_search_key', { provider, key }),
  searchStatus: () =>
    invoke<ResearchSearchStatus>('research_search_status', {}),
  /** Listen for this job's events. Returns a synchronous stop. */
  subscribe(jobId: string, handlers: ResearchSubscription): () => void {
    let stopped = false;
    let stops: UnlistenFn[] = [];
    const on = <T extends { jobId: string }>(name: string, handler?: (payload: T) => void) =>
      listen<T>(name, ({ payload }) => {
        if (!stopped && payload.jobId === jobId) handler?.(payload);
      });
    const registrations = [
      on<ResearchPhaseEvent>('research-phase', handlers.onPhase),
      on<ResearchActivityEvent>('research-activity', handlers.onActivity),
      on<ResearchCandidatesEvent>('research-candidates', handlers.onCandidates),
      on<ResearchAnswerEvent>('research-answer', handlers.onAnswer),
    ];
    void Promise.all(registrations)
      .then((unlistens) => {
        if (stopped) unlistens.forEach((stop) => stop());
        else {
          stops = unlistens;
          handlers.onReady?.();
        }
      })
      .catch(() => {});
    return () => {
      stopped = true;
      stops.forEach((stop) => stop());
      stops = [];
    };
  },
};
