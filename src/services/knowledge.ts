import { invoke } from '@tauri-apps/api/core';
import { vaultGate } from './vaultGate';
import type { RelatedNotesInput, RetrievalTraceEvent, SearchHit, SearchKnowledgeMode, SearchMatchKind } from '../types';
export type { SearchHit, SearchMatchKind };
export interface SearchPage { items: SearchHit[]; degraded: string | null; nextOffset: number | null }
export interface KnowledgeJob { id: string; kind: string; state: string; priority: number; progress: number; error: string | null }
export interface CloudApproval { id: string; destination: string; task: string; scope: string; payloadHash: string; vaultId: string }
export type RetrievedBlock = {
  noteId: string;
  path: string;
  title: string;
  blockId: string | null;
  anchor: string | null;
  text: string;
  kind: string;
  headingPath: unknown;
  snippet: string;
  citation: string;
  scores: { lexical: number | null; semantic: number | null; rrf: number; explicit: number; graphProximity: number; tagOverlap: number; folderSibling: number; finalScore: number };
};
export type Citation = { noteId: string; path: string; title: string; blockId: string | null; anchor: string | null; headingPath: unknown };
export interface RetrievalPlan {
  query: string;
  activeNoteId: string | null;
  activeNotePath: string | null;
  degraded: string | null;
  blocks: RetrievedBlock[];
  citations: Citation[];
  contextCitations?: Citation[];
  contextText: string;
  /** Canonical trace events, present when the request carried a traceId. */
  trace?: RetrievalTraceEvent[];
}
export type RetrievalRequest = { query: string; activeNoteId?: string | null; budgetChars?: number; offset?: number; limit?: number; traceId?: string | null };

export interface AgentToolDefinition { name: string; description: string; requiresApproval: boolean; category: string }
export interface AgentToolResponse { tool: string; requiresApproval: boolean; approvalId: string | null; preview: string | null; result: unknown; error: string | null }
export interface AgentPending { id: string; tool: string; vaultId: string; notePath: string; noteId: string | null; preview: string; createdAt: number; input: unknown }

export interface AgentOperation { id: string; tool: string; notePath: string; state: string; undoAvailable: boolean; error: string | null }
export interface AgentWriteResult { operationId: string; undoAvailable: boolean; notePath: string; newPath?: string; relativePath: string; preview: string; indexed?: boolean }
export interface AgentUndoResult { operationId: string; notePath: string; relativePath: string; restoredVersion: number | null; preview: string }

/** One entry in the unified chat library (Co-Pilot + Notebook history). */
/** Assistant responses longer than this collapse behind a "View response"
 *  toggle in the AI sidebar and shared notebook chat. */
export const CHAT_COLLAPSE_THRESHOLD = 50;

export type ChatOrigin = 'copilot' | 'notebook';
export interface ChatLibrarySession {
  id: string;
  title: string;
  origin: ChatOrigin;
  notebookSessionId: string | null;
  notebookId: string | null;
  sourceId: string | null;
  model: string | null;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
}
export interface ChatLibraryMessage {
  id: string;
  sessionId: string;
  role: 'user' | 'assistant';
  content: string;
  metadata: string | null;
  createdAt: number;
}

export interface SearchOptions {
  tag?: string | null;
  folder?: string | null;
  mode?: SearchKnowledgeMode;
  limit?: number;
  requestGroup?: string | null;
}

// Inline approval ownership: when a study/research surface already renders an
// approval card (e.g. ResearchPanel), RuntimeActivity must not also open its
// modal dialog for the same approval id.
const inlineApprovalIds = new Set<string>();
const inlineApprovalListeners = new Set<() => void>();
let inlineApprovalVersion = 0;
function notifyInlineApprovals() {
  inlineApprovalVersion++;
  for (const listener of inlineApprovalListeners) listener();
}
export function claimInlineApproval(id: string): void {
  if (!id || inlineApprovalIds.has(id)) return;
  inlineApprovalIds.add(id);
  notifyInlineApprovals();
}
export function releaseInlineApproval(id: string): void {
  if (!inlineApprovalIds.delete(id)) return;
  notifyInlineApprovals();
}
export function isInlineApproval(id: string): boolean {
  return inlineApprovalIds.has(id);
}
export function getInlineApprovalVersion(): number {
  return inlineApprovalVersion;
}
export function subscribeInlineApprovals(listener: () => void): () => void {
  inlineApprovalListeners.add(listener);
  return () => inlineApprovalListeners.delete(listener);
}

export const knowledge = {
  search: (text: string, offset = 0, traceId?: string | null, options: SearchOptions = {}) => invoke<SearchPage>('search_knowledge', {
    query: {
      text,
      mode: options.mode ?? 'hybrid',
      folder: options.folder ?? null,
      tag: options.tag ?? null,
      offset,
      limit: options.limit ?? 100,
      traceId: traceId ?? null,
      requestGroup: options.requestGroup ?? null,
    },
  }),
  /** Upgraded `get_related_notes` tool input: { noteId?, query?, topic?, limit? }. */
  getRelatedNotes: (input: RelatedNotesInput, options: { traceId?: string | null } = {}) =>
    invoke<AgentToolResponse>('agent_call_tool', {
      request: { tool: 'get_related_notes', input, webEnabled: true, readOnly: true, traceId: options.traceId ?? null },
    }),
  jobs: () => invoke<KnowledgeJob[]>('list_knowledge_jobs'),
  cancel: (id: string) => invoke<void>('cancel_knowledge_job', { id }),
  approvals: () => invoke<CloudApproval[]>('list_approvals'),
  approve: (id: string, approved: boolean) => invoke<void>('resolve_approval', { id, approved }),
  planRetrieval: (request: RetrievalRequest) => invoke<RetrievalPlan>('plan_retrieval', { request }),
  getContext: (request: RetrievalRequest) => invoke<RetrievalPlan>('get_context', { request }),
  agentTools: () => invoke<AgentToolDefinition[]>('agent_list_tools'),
  agentCall: (tool: string, input: unknown, options: { webEnabled?: boolean; readOnly?: boolean; traceId?: string | null } = {}) => invoke<AgentToolResponse>('agent_call_tool', { request: { tool, input, webEnabled: options.webEnabled ?? true, readOnly: options.readOnly ?? false, traceId: options.traceId ?? null } }),
  agentPending: () => invoke<AgentPending[]>('agent_list_pending'),
  agentApprove: (id: string, approved: boolean) => invoke<{ approved: boolean; id: string; result?: AgentWriteResult }>('agent_resolve_pending', { id, approved }),
  agentRecheckOperation: (operationId: string) => invoke<void>('agent_recheck_operation', { operationId }),
  agentOperations: () => invoke<AgentOperation[]>('agent_list_operations'),
  agentUndoOperation: (operationId: string) => invoke<AgentUndoResult>('agent_undo_operation', { operationId }),
  agentUndo: (notePath: string) => invoke<{ notePath: string; relativePath: string; restoredVersion: number | null; preview: string }>('agent_undo_last', { notePath }),
  cancelModelRequest: (requestId: string) => invoke<void>('cancel_model_request', { requestId }),
  createChat: (title: string, origin: ChatOrigin) => invoke<ChatLibrarySession>('create_chat_session', { title, origin }),
  listChats: (query?: string | null, origin?: ChatOrigin | null, limit?: number) => vaultGate.whenOpen().then(() => invoke<ChatLibrarySession[]>('list_chat_sessions', { query: query ?? null, origin: origin ?? null, limit: limit ?? 100 })),
  renameChat: (id: string, title: string) => invoke<ChatLibrarySession>('rename_chat_session', { id, title }),
  deleteChat: (id: string) => invoke<boolean>('delete_chat_session', { id }),
  chatMessages: (sessionId: string, limit = 200, offset = 0) => invoke<ChatLibraryMessage[]>('get_chat_messages', { sessionId, limit, offset }),
  appendChat: (sessionId: string, role: 'user' | 'assistant', content: string, metadata?: string | null) => invoke<ChatLibraryMessage>('append_chat_message', { sessionId, role, content, metadata: metadata ?? null }),
  replaceTranscript: (sessionId: string, messages: Array<{ role: 'user' | 'assistant'; content: string; metadata?: string | null }>) => invoke<number>('replace_chat_transcript', { sessionId, messages: messages.map((m) => [m.role, m.content, m.metadata ?? null] as [string, string, string | null]) }),
  unlinkNotebookChat: (notebookSessionId: string) => invoke<boolean>('unlink_notebook_session', { notebookSessionId }),
};
