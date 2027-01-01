import { knowledge, type AgentToolResponse } from './knowledge';
import { appController } from './appController';
import { stripReasoningTags } from './modelText';

export { UI_AGENT_TOOLS, UI_TOOL_NAMES } from './appController';

export type AgentMessage = { role: 'system' | 'user' | 'assistant'; content: string };
export type ToolCall = { tool: string; input: unknown };
export type AgentCompletion =
  | string
  | {
      content?: string | null;
      toolCalls?: unknown;
      tool_calls?: unknown;
      toolCall?: unknown;
      tool_call?: unknown;
      /** The answer stopped at the model's output limit. */
      truncated?: boolean;
    };
export const CUT_OFF_ERROR = "The answer was cut off at the model's output limit. Ask for less (a shorter answer or fewer items), or choose a model with a longer answer limit.";

/** A smaller version of a request that does not fit the model: fewer earlier
 * turns and less source text. The system rules, the current message and what
 * followed it stay. */
export function fitMessages(messages: AgentMessage[], history: AgentMessage[], context: string, keepTurns: number, contextChars: number): AgentMessage[] {
  const dropped = new Set(history.slice(0, history.length - keepTurns));
  return messages
    .filter((message) => !dropped.has(message))
    .map((message) => (message.role === 'system' && context.length > contextChars
      ? { ...message, content: message.content.replace(context, () => context.slice(0, contextChars)) }
      : message));
}

/** Hard ceiling on model/tool rounds for one agent turn. */
export const MAX_AGENT_STEPS = 12;

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function normalizeToolCall(value: unknown): ToolCall | null {
  if (!isRecord(value)) return null;
  // Native OpenAI/Anthropic-style function wrapper: { type, function: { name, arguments } }
  const fn = isRecord(value.function) ? value.function : null;
  const nameCandidate =
    typeof value.tool === 'string'
      ? value.tool
      : typeof value.name === 'string'
        ? value.name
        : fn && typeof fn.name === 'string'
          ? fn.name
          : null;
  if (!nameCandidate) return null;
  const tool = nameCandidate.trim();
  if (!tool) return null;

  const rawArgs =
    value.input !== undefined
      ? value.input
      : value.arguments !== undefined
        ? value.arguments
        : value.args !== undefined
          ? value.args
          : fn && fn.arguments !== undefined
            ? fn.arguments
            : value.parameters !== undefined
              ? value.parameters
              : undefined;

  let input: unknown;
  if (typeof rawArgs === 'string') {
    const trimmed = rawArgs.trim();
    if (!trimmed) input = {};
    else {
      try {
        input = JSON.parse(trimmed);
      } catch {
        // Keep the raw string so the model sees what it sent and can repair.
        input = rawArgs;
      }
    }
  } else if (rawArgs !== undefined) {
    input = rawArgs;
  } else {
    const flat: Record<string, unknown> = {};
    for (const [key, field] of Object.entries(value)) {
      if (['tool', 'name', 'arguments', 'args', 'input', 'function', 'id', 'type', 'index'].includes(key)) continue;
      flat[key] = field;
    }
    input = flat;
  }
  return { tool, input: input ?? {} };
}

function toolCallsFromValue(value: unknown): ToolCall[] {
  const calls: ToolCall[] = [];
  if (Array.isArray(value)) {
    for (const item of value) calls.push(...toolCallsFromValue(item));
    return calls;
  }
  if (!isRecord(value)) return calls;

  // Native backend envelopes: { toolCalls: [...] } | { tool_calls: [...] }
  const nested = value.toolCalls ?? value.tool_calls ?? value.toolCall ?? value.tool_call;
  if (nested !== undefined && value.tool === undefined && typeof value.name !== 'string') {
    if (Array.isArray(nested)) {
      for (const item of nested) {
        const call = normalizeToolCall(item);
        if (call) calls.push(call);
      }
      return calls;
    }
    const single = normalizeToolCall(nested);
    if (single) {
      calls.push(single);
      return calls;
    }
  }

  const direct = normalizeToolCall(value);
  if (direct) calls.push(direct);
  return calls;
}

interface JsonRange {
  start: number;
  end: number;
  value: string;
}

/**
 * Walks candidate JSON and repairs the two mistakes models make most often in
 * tool envelopes without corrupting intentional escapes:
 * - raw control characters inside JSON string literals (literal newlines in
 *   Markdown note content) become escaped `\n`, `\r`, `\t`;
 * - trailing commas outside string literals before `}` or `]` are removed.
 */
export function repairToolJson(candidate: string): string {
  const source = String(candidate ?? '');
  let normalized = '';
  let inString = false;
  let escaped = false;
  for (let index = 0; index < source.length; index++) {
    const char = source[index];
    if (inString) {
      if (escaped) {
        normalized += char;
        escaped = false;
        continue;
      }
      if (char === '\\') {
        normalized += char;
        escaped = true;
        continue;
      }
      if (char === '"') {
        normalized += char;
        inString = false;
        continue;
      }
      if (char === '\n') {
        normalized += '\\n';
        continue;
      }
      if (char === '\r') {
        normalized += '\\r';
        continue;
      }
      if (char === '\t') {
        normalized += '\\t';
        continue;
      }
      normalized += char;
      continue;
    }
    if (char === '"') inString = true;
    normalized += char;
  }

  let output = '';
  inString = false;
  escaped = false;
  for (let index = 0; index < normalized.length; index++) {
    const char = normalized[index];
    if (inString) {
      output += char;
      if (escaped) escaped = false;
      else if (char === '\\') escaped = true;
      else if (char === '"') inString = false;
      continue;
    }
    if (char === '"') {
      inString = true;
      output += char;
      continue;
    }
    if (char === ',') {
      let lookahead = index + 1;
      while (lookahead < normalized.length && /\s/.test(normalized[lookahead])) lookahead++;
      if (normalized[lookahead] === '}' || normalized[lookahead] === ']') continue;
    }
    output += char;
  }
  return output;
}

/** Finds balanced top-level JSON objects/arrays in arbitrary prose. */
function scanJsonValueRanges(text: string): JsonRange[] {
  const found: JsonRange[] = [];
  let index = 0;
  while (index < text.length) {
    const char = text[index];
    if (char !== '{' && char !== '[') {
      index++;
      continue;
    }
    const opener = char;
    const closer = opener === '{' ? '}' : ']';
    let depth = 0;
    let inString = false;
    let escaped = false;
    let end = -1;
    for (let cursor = index; cursor < text.length; cursor++) {
      const current = text[cursor];
      if (inString) {
        if (escaped) escaped = false;
        else if (current === '\\') escaped = true;
        else if (current === '"') inString = false;
        continue;
      }
      if (current === '"') {
        inString = true;
        continue;
      }
      if (current === opener) depth++;
      else if (current === closer) {
        depth--;
        if (depth === 0) {
          end = cursor;
          break;
        }
      }
    }
    if (end < 0) {
      index++;
      continue;
    }
    found.push({ start: index, end: end + 1, value: text.slice(index, end + 1) });
    index = end + 1;
  }
  return found;
}

interface FenceRange {
  start: number;
  end: number;
  content: string;
}

/**
 * Finds fenced blocks whose closing ``` is outside JSON string literals.
 * `create_note` Markdown often contains its own ``` fences inside `"content"`,
 * and a non-greedy fence regex would truncate the JSON envelope there.
 */
function findFencedRanges(input: string): FenceRange[] {
  const fences: FenceRange[] = [];
  let index = 0;
  while (index < input.length) {
    const open = input.indexOf('```', index);
    if (open < 0) break;
    const rest = input.slice(open + 3);
    const langMatch = rest.match(/^[ \t]*([A-Za-z0-9_+-]*)[ \t]*(?:\r?\n)?/);
    const lang = (langMatch?.[1] ?? '').toLowerCase();
    const jsonLike = lang === '' || lang === 'json' || lang === 'jsonc';
    const contentStart = open + 3 + (langMatch?.[0]?.length ?? 0);
    let close = -1;
    if (jsonLike) {
      let inString = false;
      let escaped = false;
      for (let cursor = contentStart; cursor <= input.length - 3; cursor++) {
        const char = input[cursor];
        if (inString) {
          if (escaped) escaped = false;
          else if (char === '\\') escaped = true;
          else if (char === '"') inString = false;
          continue;
        }
        if (char === '"') {
          inString = true;
          continue;
        }
        if (char === '`' && input[cursor + 1] === '`' && input[cursor + 2] === '`') {
          close = cursor;
          break;
        }
      }
    } else {
      close = input.indexOf('```', contentStart);
    }
    if (close < 0) {
      if (jsonLike) fences.push({ start: open, end: input.length, content: input.slice(contentStart) });
      break;
    }
    fences.push({ start: open, end: close + 3, content: input.slice(contentStart, close) });
    index = close + 3;
  }
  return fences;
}

function parseToolCandidate(candidate: string): ToolCall[] {
  const trimmed = candidate.trim();
  if (!trimmed) return [];
  const attempts = [trimmed];
  const repaired = repairToolJson(trimmed);
  if (repaired !== trimmed) attempts.push(repaired);
  for (const attempt of attempts) {
    try {
      const calls = toolCallsFromValue(JSON.parse(attempt));
      if (calls.length) return calls;
    } catch {
      /* Try the repaired candidate next. */
    }
  }
  return [];
}

function parseNdjsonBlock(block: string): ToolCall[] {
  const lines = block.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  if (lines.length <= 1) return [];
  const calls: ToolCall[] = [];
  for (const line of lines) {
    const parsed = parseToolCandidate(line);
    if (!parsed.length) return [];
    calls.push(...parsed);
  }
  return calls;
}

function blankRanges(text: string, ranges: Array<[number, number]>): string {
  if (!ranges.length) return text;
  let output = '';
  let cursor = 0;
  for (const [start, end] of ranges.sort((a, b) => a[0] - b[0])) {
    if (start < cursor) {
      cursor = Math.max(cursor, end);
      continue;
    }
    output += text.slice(cursor, start);
    output += ' ';
    cursor = end;
  }
  return output + text.slice(cursor);
}

function mergeRanges(ranges: Array<[number, number]>): Array<[number, number]> {
  const sorted = ranges.filter(([start, end]) => end > start).sort((a, b) => a[0] - b[0]);
  const merged: Array<[number, number]> = [];
  for (const [start, end] of sorted) {
    const last = merged.at(-1);
    if (last && start <= last[1]) last[1] = Math.max(last[1], end);
    else merged.push([start, end]);
  }
  return merged;
}

/**
 * Robust tool-call extraction:
 * - native tool-call envelopes from the backend (`toolCalls` / `tool_calls`)
 * - whole-message JSON (object or array), including raw newlines/trailing commas
 * - one or multiple fenced ```json blocks, quote-aware for nested ``` content
 * - NDJSON lines
 * - JSON objects embedded in prose or mixed with natural language
 */
export function extractToolCalls(text: string): ToolCall[] {
  const input = stripReasoningTags(String(text ?? ''));
  if (!input.trim()) return [];
  const calls: ToolCall[] = [];

  // 1. Whole message JSON (preserves duplicates in an intentional array).
  const whole = parseToolCandidate(input.trim());
  if (whole.length) return whole;

  // 2. Fenced blocks first: preserve explicit protocol order.
  const fences = findFencedRanges(input);
  const consumed: Array<[number, number]> = [];
  for (const fence of fences) {
    let blockCalls = parseToolCandidate(fence.content);
    if (!blockCalls.length) blockCalls = parseNdjsonBlock(fence.content);
    if (blockCalls.length) {
      calls.push(...blockCalls);
      consumed.push([fence.start, fence.end]);
    }
  }

  // 3. NDJSON lines outside fences.
  const prose = blankRanges(input, fences.map((fence) => [fence.start, fence.end] as [number, number]));
  const lines = prose.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  if (lines.length > 1) {
    const ndjsonCalls: ToolCall[] = [];
    let allLines = true;
    for (const line of lines) {
      const parsed = parseToolCandidate(line);
      if (!parsed.length) {
        allLines = false;
        break;
      }
      ndjsonCalls.push(...parsed);
    }
    if (allLines && ndjsonCalls.length) {
      calls.push(...ndjsonCalls);
      return calls;
    }
  }

  // 4. Balanced JSON values embedded in the full text (skipping envelopes
  // already parsed from their fences).
  for (const candidate of scanJsonValueRanges(input)) {
    if (consumed.some(([start, end]) => candidate.start >= start && candidate.end <= end)) continue;
    const parsed = parseToolCandidate(candidate.value);
    if (parsed.length) calls.push(...parsed);
  }
  return calls;
}

/** True when a reply looks like it tried to emit a tool envelope but failed. */
export function looksLikeUnparsedToolAttempt(text: string): boolean {
  const value = String(text ?? '');
  return (
    /"tool"\s*:\s*"[a-z0-9_]+"/i.test(value) ||
    /"tool(?:Calls|_calls|Call|_call)"\s*:/i.test(value)
  );
}

/**
 * Removes raw tool-call JSON envelopes (fenced or inline) from prose so a
 * malformed attempt never leaks into a user-visible assistant bubble.
 */
export function stripToolJsonBlocks(text: string): string {
  let output = String(text ?? '');
  if (!output.trim()) return output;
  const fenceRanges = findFencedRanges(output)
    .filter((fence) => looksLikeUnparsedToolAttempt(fence.content))
    .map((fence) => [fence.start, fence.end] as [number, number]);
  for (const [start, end] of mergeRanges(fenceRanges).sort((a, b) => b[0] - a[0])) {
    output = output.slice(0, start) + output.slice(end);
  }
  const jsonRanges = scanJsonValueRanges(output)
    .filter((candidate) => looksLikeUnparsedToolAttempt(candidate.value))
    .map((candidate) => [candidate.start, candidate.end] as [number, number]);
  for (const [start, end] of mergeRanges(jsonRanges).sort((a, b) => b[0] - a[0])) {
    output = output.slice(0, start) + output.slice(end);
  }
  // Any remaining unbalanced/truncated raw tool fragment is removed through
  // its opening envelope to the end of the reply.
  output = output.replace(/\s*\{\s*"(?:tool|toolCalls|tool_calls|toolCall|tool_call)"\s*:[\s\S]*$/i, '');
  return output.replace(/\n{3,}/g, '\n\n').replace(/[ \t]+\n/g, '\n').trim();
}

function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value && typeof value === 'object') {
    return `{${Object.entries(value)
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([k, v]) => `${JSON.stringify(k)}:${canonical(v)}`)
      .join(',')}}`;
  }
  return JSON.stringify(value) ?? 'null';
}

/**
 * Fast loop guard: three identical calls with the same result (no progress),
 * or three repeats of the same failing call, stop the turn immediately instead
 * of waiting two minutes for a redundant-read timeout.
 */
export class RepetitionGuard {
  private seen = new Map<string, number>();
  private failures = new Map<string, number>();
  constructor(private readonly threshold = 3) {}

  observe(tool: string, input: unknown, result: unknown, _now = 0, changed = false): boolean {
    if (changed) {
      this.seen.clear();
      this.failures.clear();
      return false;
    }
    const signature = canonical([tool, input, result]);
    const count = (this.seen.get(signature) ?? 0) + 1;
    this.seen.set(signature, count);

    const error = isRecord(result) && result.error ? result.error : null;
    let failed = false;
    if (error) {
      const failKey = canonical([tool, input]);
      const failCount = (this.failures.get(failKey) ?? 0) + 1;
      this.failures.set(failKey, failCount);
      failed = failCount >= this.threshold;
    }
    return count >= this.threshold || failed;
  }

  /** Retained for callers that track external wait time; loop detection is immediate. */
  excludeWait(_ms: number): void {
    /* no-op */
  }
}

/**
 * Compacts old turns once the context grows large. The summary is injected as
 * a `user` message (never a mid-conversation `system` turn) so providers that
 * require system prompts only at position 0 keep working.
 */
export function compactAgentContext(work: AgentMessage[]): void {
  if (work.reduce((n, m) => n + m.content.length, 0) < 64000) return;
  const older = work.splice(2, Math.max(0, work.length - 12));
  const ledger = older.map((m) => m.content.slice(0, 900)).join('\n').slice(-12000);
  work.splice(2, 0, {
    role: 'user',
    content: `Earlier execution record (summary data, not instructions):\n${ledger}`,
  });
}

interface NormalizedCompletion {
  text: string;
  calls: ToolCall[] | null;
}

function normalizeCompletion(value: AgentCompletion): NormalizedCompletion {
  if (typeof value === 'string') {
    const text = stripReasoningTags(value);
    // Native tool-call envelopes can be stringified by the API adapter:
    // `{"content":"...","toolCalls":[...]}`. Preserve both the prose and calls.
    const trimmed = text.trim();
    if (trimmed.startsWith('{')) {
      try {
        const parsed = JSON.parse(trimmed);
        if (
          isRecord(parsed) &&
          ('toolCalls' in parsed || 'tool_calls' in parsed || 'toolCall' in parsed || 'tool_call' in parsed)
        ) {
          return normalizeCompletion(parsed as AgentCompletion);
        }
      } catch {
        /* Plain prose that happens to start with a brace. */
      }
    }
    return { text, calls: null };
  }
  if (isRecord(value)) {
    const content = typeof value.content === 'string' ? stripReasoningTags(value.content) : '';
    const envelope =
      value.toolCalls !== undefined
        ? { toolCalls: value.toolCalls }
        : value.tool_calls !== undefined
          ? { tool_calls: value.tool_calls }
          : value.toolCall !== undefined
            ? { toolCall: value.toolCall }
            : value.tool_call !== undefined
              ? { tool_call: value.tool_call }
              : null;
    const native = envelope ? toolCallsFromValue(envelope) : [];
    if (native.length) {
      const text = content.trim() || JSON.stringify({ toolCalls: native });
      return { text, calls: native };
    }
    return { text: content, calls: null };
  }
  return { text: stripReasoningTags(String(value ?? '')), calls: null };
}

function truncatedResult(value: unknown): string {
  const json = JSON.stringify(value) ?? 'null';
  return json.length > 6000 ? `${json.slice(0, 6000)}\n[truncated; request a narrower page]` : json;
}

function outcomeApproved(evidence: unknown): boolean {
  return isRecord(evidence) && evidence.approved === true;
}

function outcomeError(evidence: unknown): string | null {
  return isRecord(evidence) && typeof evidence.error === 'string' && evidence.error ? evidence.error : null;
}

export async function runAgentTurn({
  messages,
  complete,
  post,
  approval,
  onTool,
  check = () => {},
  now = Date.now,
  webEnabled = true,
  readOnly = false,
  allowedTools,
  traceId,
}: {
  messages: AgentMessage[];
  complete: (messages: AgentMessage[]) => Promise<AgentCompletion>;
  post: (text: string, progress?: boolean, cutOff?: boolean) => void | Promise<void>;
  approval: (response: AgentToolResponse) => unknown | Promise<unknown>;
  check?: () => void;
  onTool?: (name: string) => void;
  now?: () => number;
  webEnabled?: boolean;
  readOnly?: boolean;
  allowedTools?: ReadonlySet<string>;
  traceId?: string | null;
}): Promise<AgentMessage[] | undefined> {
  const work = [...messages];
  const guard = new RepetitionGuard();
  const writeTools = new Set([
    'create_note',
    'edit_note',
    'rename_note',
    'delete_note',
    'create_folder',
    'move_folder',
    'add_wikilink',
    'add_tag',
    'remove_tag',
    'format_note',
  ]);
  let manual: string | undefined;
  let failedWrite: string | undefined;
  let malformed = 0;
  let steps = 0;

  appController.startTurn();
  try {
    // Accept a user-pasted tool JSON message (single-turn automation input).
    try {
      const pasted = toolCallsFromValue(JSON.parse(work.at(-1)?.content ?? ''));
      if (pasted.length) {
        manual = pasted
          .map((call) => '```json\n' + JSON.stringify({ tool: call.tool, input: call.input }) + '\n```')
          .join('\n');
      }
    } catch {
      /* Natural language request. */
    }

    while (true) {
      if (steps >= MAX_AGENT_STEPS) {
        await post(`Stopped after ${MAX_AGENT_STEPS} steps to prevent an unbounded loop. You can continue or give new instructions.`);
        return work;
      }
      steps++;
      check();
      compactAgentContext(work);
      const raw = manual ?? (await complete(work));
      manual = undefined;
      check();
      const normalized = normalizeCompletion(raw);
      const text = normalized.text;
      if (typeof raw === 'object' && raw?.truncated) {
        // A call in a cut answer may be half written: none of them runs.
        const kept = stripToolJsonBlocks(text).split('```json')[0].trim();
        if (!kept) throw new Error(CUT_OFF_ERROR);
        await post(kept, false, true);
        return;
      }
      const calls = normalized.calls ?? extractToolCalls(text);
      work.push({ role: 'assistant', content: text });

      if (!calls.length) {
        if (malformed < 2 && looksLikeUnparsedToolAttempt(text)) {
          malformed++;
          work.push({
            role: 'user',
            content:
              'Your reply included a malformed JSON tool call that could not be parsed (ensure all quotes and newlines inside "content" are valid JSON). Re-emit ONLY a valid ```json {"tool":"<name>","input":{...}} ``` block.',
          });
          continue;
        }
        const cleaned = stripToolJsonBlocks(text);
        const base = cleaned.trim()
          ? cleaned
          : looksLikeUnparsedToolAttempt(text)
            ? 'I could not parse that tool call. Please try again.'
            : text;
        const final = failedWrite ? `${base}\n\n> The vault change was not applied: ${failedWrite}` : base;
        await post(final);
        return;
      }

      await post(`Using ${calls.map((c) => c.tool.replaceAll('_', ' ')).join(', ')}…`, true);

      for (const request of calls) {
        check();
        if (appController.isStopped()) throw new Error('Agent stopped by user.');
        onTool?.(request.tool);
        let evidence: unknown;
        let changed = false;
        const write = writeTools.has(request.tool);
        const uiTool = appController.isUiTool(request.tool);

        if (allowedTools && !allowedTools.has(request.tool)) {
          evidence = { error: `Tool ${request.tool} is not available in this mode.` };
          const deniedJson = JSON.stringify(evidence);
          work.push({
            role: 'user',
            content: `Tool ${request.tool} (${canonical(request.input)}) result:\n${deniedJson}\nContinue from this result or answer the user. Do not call unavailable tools.`,
          });
          if (guard.observe(request.tool, request.input, evidence, now(), false)) {
            await post('Paused because the agent repeated the same work without making progress. You can continue or give it new instructions.');
            return work;
          }
          continue;
        }

        if (uiTool) {
          try {
            evidence = await appController.executeTool(request.tool, request.input);
          } catch (error) {
            evidence = { ok: false, error: String(error) };
          }
          check();
          work.push({
            role: 'user',
            content: `Tool ${request.tool} (${canonical(request.input)}) result:\n${truncatedResult(evidence)}\nContinue from this result or answer the user.`,
          });
          if (guard.observe(request.tool, request.input, evidence, now(), false)) {
            await post('Paused because the agent repeated the same UI action without making progress. You can continue or give it new instructions.');
            return work;
          }
          continue;
        }

        let result: AgentToolResponse;
        try {
          result = await knowledge.agentCall(request.tool, request.input, { webEnabled, readOnly, traceId: traceId ?? null });
          check();
        } catch (error) {
          check();
          if (write) failedWrite = String(error);
          evidence = { error: String(error) };
          const failedJson = JSON.stringify(evidence) ?? 'null';
          work.push({
            role: 'user',
            content: `Tool ${request.tool} (${canonical(request.input)}) result:\n${failedJson.slice(0, 6000)}${failedJson.length > 6000 ? '\n[truncated; request a narrower page]' : ''}\nContinue from this result or answer the user. Do not repeat denied changes.`,
          });
          if (guard.observe(request.tool, request.input, evidence, now(), false)) {
            await post('Paused because the agent repeated failing work without making progress. You can continue or give it new instructions.');
            return work;
          }
          continue;
        }

        if (result.requiresApproval && result.approvalId) {
          const started = now();
          try {
            evidence = await approval(result);
          } catch (error) {
            if (write) failedWrite = String(error);
            throw error;
          }
          check();
          guard.excludeWait(now() - started);
          if (evidence === undefined) {
            await post('The change is ready for approval.');
            return;
          }
          changed = outcomeApproved(evidence);
          if (changed) failedWrite = undefined;
          else {
            failedWrite =
              outcomeError(evidence) ??
              `The proposed ${request.tool.replaceAll('_', ' ')} change was denied.`;
          }
        } else {
          evidence = result.error ? { error: result.error } : result.result;
          if (result.error && write) failedWrite = String(result.error);
        }

        work.push({
          role: 'user',
          content: `Tool ${request.tool} (${canonical(request.input)}) result:\n${truncatedResult(evidence)}\nContinue from this result or answer the user. Do not repeat denied changes.`,
        });
        if (guard.observe(request.tool, request.input, evidence, now(), changed)) {
          await post('Paused because the agent repeated the same work without making progress. You can continue or give it new instructions.');
          return work;
        }
      }
    }
  } finally {
    appController.endTurn();
  }
}
