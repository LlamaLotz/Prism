import { requestServiceRecovery } from './modelRecovery';
import { invoke } from '@tauri-apps/api/core';
import { OmniRouteConfig } from '../types';
import { getSystemMessages, MAX_NOTE_CONTEXT_CHARS } from './systemMessages';
import { traceRuntime } from './traceRuntime';
import { completionText, stripReasoningTags } from './modelText';
import type { RetrievalPlan } from './knowledge';

export { stripReasoningTags };
function truncateForPrompt(content: string): string {
  return content.length <= MAX_NOTE_CONTEXT_CHARS ? content : `${content.slice(0, MAX_NOTE_CONTEXT_CHARS)}\n...[note truncated]`;
}
/** The text of an answer that stopped at the model's output limit. */
function cutOffText(value: unknown): string | null {
  const record = value as { truncated?: unknown; content?: unknown } | null;
  return record && typeof record === 'object' && record.truncated === true ? String(record.content ?? '') : null;
}
/** Correlates a model call with the conversation activity that can cancel it. */
export type ModelProgress = { requestId: string; vaultPath: string; sessionId: string };

type ExecuteModelRequest = {
  providerId?: string;
  task: string;
  messages: Array<{ role: string; content: string }>;
  requestId?: string;
  vaultPath?: string;
  sessionId?: string;
  /** Optional native function/tool schemas for OpenAI-compatible providers. */
  tools?: unknown;
};

function modelResultText(value: unknown): string {
  // Native tool-call responses can arrive as structured objects; preserve
  // them as a JSON envelope that the agent runner understands.
  if (value && typeof value === 'object') {
    const record = value as { content?: unknown; toolCalls?: unknown; tool_calls?: unknown };
    if (record.toolCalls !== undefined || record.tool_calls !== undefined) {
      return JSON.stringify({
        content: typeof record.content === 'string' ? stripReasoningTags(record.content) : '',
        toolCalls: record.toolCalls ?? record.tool_calls,
      });
    }
    return completionText(value);
  }
  return stripReasoningTags(String(value ?? ''));
}

async function executeModel(request: ExecuteModelRequest, onCutOff?: () => void): Promise<string> {
  const { tools, ...base } = request;
  // Forward `tools` only when a caller actually supplies schemas.
  const payload = tools !== undefined ? { ...base, tools } : base;
  const read = (result: unknown) => {
    const cut = cutOffText(result);
    if (cut === null) return modelResultText(result);
    onCutOff?.();
    return stripReasoningTags(cut);
  };
  try {
    return read(await invoke<unknown>('execute_model', { request: payload }));
  } catch (error) {
    if (String(error).includes('SERVICE_UNAVAILABLE:') && await requestServiceRecovery(request.task)) {
      return read(await invoke<unknown>('execute_model', { request: payload }));
    }
    throw error;
  }
}
export async function sendChatMessage(
  _config: OmniRouteConfig,
  messages: Array<{ role: 'user' | 'assistant' | 'system'; content: string }>,
  task = 'CHAT',
  providerId?:string,
  progress?: ModelProgress,
  tools?: unknown,
  onCutOff?: () => void,
): Promise<string> {
  const result = await executeModel({
    task,
    messages,
    providerId,
    ...progress,
    ...(tools !== undefined ? { tools } : {}),
  }, onCutOff);
  return stripReasoningTags(result).trim();
}

export async function sendChatMessageWithRetrieval(
  config: OmniRouteConfig,
  messages: Array<{ role: 'user' | 'assistant' | 'system'; content: string }>,
  activeNote: { title: string; path: string; content?: string } | null,
  task = 'CHAT',
  /** High-level processing phases, for the AI thinking indicator. */
  onPhase?: (phase: 'Reading context…' | 'Generating…') => void,
  providerId?:string,
  progress?: ModelProgress,
  traceId?: string | null,
): Promise<{ text: string; retrieval: RetrievalPlan | null }> {
  const userQuery = [...messages].reverse().find((m) => m.role === 'user')?.content ?? '';
  let retrieval: RetrievalPlan | null = null;
  let injected = messages;
  if (userQuery.trim() || activeNote) {
    try {
      onPhase?.('Reading context…');
      retrieval = await invoke<RetrievalPlan>('plan_retrieval', {
        request: {
          query: userQuery,
          activeNoteId: activeNote?.path ?? null,
          budgetChars: 12_000,
          traceId: traceId ?? null,
        },
      });
      if (retrieval?.trace?.length) traceRuntime.ingestAll(retrieval.trace, { replay: true });
      if (retrieval?.contextText) {
        const sysIdx = messages.findIndex((m) => m.role === 'system');
        const contextBlock = `\n\n--- Vault context (cite sources as [[path]] or [[path#^anchor]]) ---\n${retrieval.contextText}`;
        injected = messages.map((m, i) => (i === sysIdx ? { ...m, content: m.content + contextBlock } : m));
        if (sysIdx < 0) {
          const fallback = getSystemMessages().chatSystemPrompt.replace('{note_context}', '');
          injected = [{ role: 'system', content: fallback + contextBlock }, ...messages.filter((m) => m.role !== 'system')];
        }
        if (retrieval.degraded) {
          injected = injected.map((m, i) => (i === sysIdx || sysIdx < 0 && i === 0 ? { ...m, content: m.content + `\n\n[Retrieval note: ${retrieval?.degraded}]` } : m));
        }
      }
    } catch {
      // retrieval is best-effort — fall back to plain prompt
      if (traceId) traceRuntime.clear();
    }
  }
  onPhase?.('Generating…');
  const result = await executeModel({ task, messages: injected, providerId, ...progress });
  return { text: stripReasoningTags(result).trim(), retrieval };
}

/**
 * Summarizes the active note
 */
export async function summarizeNote(
  config: OmniRouteConfig,
  noteTitle: string,
  noteContent: string
): Promise<string> {
  const systemPrompt = getSystemMessages().summarizeSystemPrompt;

  const userPrompt = `Please summarize my note titled "${noteTitle}". Here is the content:\n\n${truncateForPrompt(noteContent)}`;

  return sendChatMessage(config, [
    { role: 'system', content: systemPrompt },
    { role: 'user', content: userPrompt },
  ], 'SUMMARIZE');
}

/**
 * Proposes relevant connections/links with other existing notes
 */
export async function suggestConnections(
  config: OmniRouteConfig,
  noteTitle: string,
  noteContent: string,
  allNotes: Array<{ title: string; content: string }>
): Promise<string> {
  const existingNotesList = allNotes.map((n) => n.title).join(', ');

  const systemPrompt = getSystemMessages().linkSuggestSystemPrompt;

  const userPrompt = `Active Note Title: "${noteTitle}"
Active Note Content:
"""
${truncateForPrompt(noteContent)}
"""

Other Notes in Vault: [ ${existingNotesList} ]

Please suggest 2 to 5 highly relevant connections from the vault and briefly explain why.`;

  return sendChatMessage(config, [
    { role: 'system', content: systemPrompt },
    { role: 'user', content: userPrompt },
  ]);
}

/**
 * Suggests tags and key metadata for the active note
 */
export async function suggestMetadata(
  config: OmniRouteConfig,
  noteTitle: string,
  noteContent: string
): Promise<string> {
  const systemPrompt = getSystemMessages().metadataSystemPrompt;

  const userPrompt = `Note Title: "${noteTitle}"
Note Content:
"""
${truncateForPrompt(noteContent)}
"""

Please suggest frontmatter and tags in clean markdown format.`;

  return sendChatMessage(config, [
    { role: 'system', content: systemPrompt },
    { role: 'user', content: userPrompt },
  ], 'TAG');
}
