// @ts-nocheck -- Vitest is resolved by the test runner, not the app tsconfig.
import { afterEach, describe, expect, it } from 'vitest';
import {
  extractToolCalls,
  looksLikeUnparsedToolAttempt,
  repairToolJson,
  runAgentTurn,
  stripToolJsonBlocks,
} from '../agentRunner';
import { knowledge } from '../knowledge';

const originalAgentCall = knowledge.agentCall;

afterEach(() => {
  knowledge.agentCall = originalAgentCall;
});

function mockTool(handler = async (tool: string, input: unknown) => ({
  tool,
  requiresApproval: false,
  approvalId: null,
  preview: null,
  result: { ok: true, relativePath: (input as { path?: string })?.path ?? 'note.md', indexed: true },
  error: null,
})) {
  const calls: Array<{ tool: string; input: unknown }> = [];
  knowledge.agentCall = async (tool: string, input: unknown) => {
    calls.push({ tool, input });
    return handler(tool, input);
  };
  return calls;
}

describe('Round 6 agentRunner — quote-aware tool JSON repair', () => {
  it('extracts and executes create_note after prose with literal newlines inside content', async () => {
    const content = '# Summary\n\nFirst line\nSecond line';
    const reply = `Let me create it for you now.\n\n\`\`\`json\n{"tool":"create_note","input":{"path":"yo/Summary.md","content":"${content}"}}\n\`\`\``;
    expect(extractToolCalls(reply)).toEqual([
      { tool: 'create_note', input: { path: 'yo/Summary.md', content } },
    ]);

    const calls = mockTool();
    const posts: string[] = [];
    let round = 0;
    await runAgentTurn({
      messages: [{ role: 'user', content: 'Create a summary note' }],
      complete: async () => (++round === 1 ? reply : 'Created yo/Summary.md.'),
      post: (text) => {
        posts.push(text);
      },
      approval: async () => ({ approved: true }),
    });

    expect(calls).toEqual([{ tool: 'create_note', input: { path: 'yo/Summary.md', content } }]);
    expect(posts.at(-1)).toBe('Created yo/Summary.md.');
  });

  it('parses and executes create_note whose content contains nested ```ts code fences', async () => {
    const content = '# Notes\n\n```ts\nconst x = 1;\n```\n\nDone';
    const reply =
      'Here is the note:\n\n```json\n' +
      JSON.stringify({ tool: 'create_note', input: { path: 'yo/Code.md', content } }) +
      '\n```';
    // The nested ```ts fence must not truncate the outer JSON envelope.
    expect(extractToolCalls(reply)).toEqual([
      { tool: 'create_note', input: { path: 'yo/Code.md', content } },
    ]);

    const calls = mockTool();
    const posts: string[] = [];
    let round = 0;
    await runAgentTurn({
      messages: [{ role: 'user', content: 'Create a code note' }],
      complete: async () => (++round === 1 ? reply : 'Notes saved.'),
      post: (text) => {
        posts.push(text);
      },
      approval: async () => ({ approved: true }),
    });

    expect(calls).toEqual([{ tool: 'create_note', input: { path: 'yo/Code.md', content } }]);
    expect(posts.at(-1)).toBe('Notes saved.');
  });

  it('repairs trailing commas and escaped control characters without damaging valid escapes', () => {
    const candidate = '{"tool":"create_note","input":{"path":"A.md","content":"line1\\nline2\\t\\\\path",},}';
    expect(() => JSON.parse(repairToolJson(candidate))).not.toThrow();
    expect(JSON.parse(repairToolJson(candidate))).toEqual({
      tool: 'create_note',
      input: { path: 'A.md', content: 'line1\nline2\t\\path' },
    });

    const rawNewline = '{"tool":"create_note","input":{"path":"B.md","content":"First\n\tSecond"}}';
    expect(extractToolCalls('```json\n' + rawNewline + '\n```')).toEqual([
      { tool: 'create_note', input: { path: 'B.md', content: 'First\n\tSecond' } },
    ]);
  });

  it('triggers a self-repair retry for a truncated tool JSON reply after prose', async () => {
    const broken = 'Let me create it for you now.\n\n```json\n{"tool":"create_note","input":{"path":"yo/Summary.md","content":"# Halfway';
    const calls = mockTool();
    const seenPrompts: string[] = [];
    const posts: string[] = [];
    let round = 0;

    await runAgentTurn({
      messages: [{ role: 'user', content: 'Create the note' }],
      complete: async (messages) => {
        round++;
        seenPrompts.push(String(messages.at(-1)?.content ?? ''));
        if (round === 1) return broken;
        if (round === 2) {
          return '```json\n{"tool":"create_note","input":{"path":"yo/Summary.md","content":"# Complete"}}\n```';
        }
        return 'The note is ready.';
      },
      post: (text) => {
        posts.push(text);
      },
      approval: async () => ({ approved: true }),
    });

    expect(round).toBe(3);
    expect(seenPrompts[1]).toContain('malformed JSON tool call');
    expect(seenPrompts[1]).toContain('Re-emit ONLY a valid');
    expect(calls).toEqual([{ tool: 'create_note', input: { path: 'yo/Summary.md', content: '# Complete' } }]);
    expect(posts.every((text) => !text.includes('"tool"'))).toBe(true);
    expect(posts.at(-1)).toBe('The note is ready.');
  });

  it('never posts raw truncated tool JSON after retries are exhausted', async () => {
    const broken = 'Let me create it for you now.\n\n```json\n{"tool":"create_note","input":{"path":"yo/Summary.md","content":"# Halfway';
    const posts: string[] = [];
    let attempts = 0;

    await runAgentTurn({
      messages: [{ role: 'user', content: 'Create the note' }],
      complete: async () => {
        attempts++;
        return broken;
      },
      post: (text) => {
        posts.push(text);
      },
      approval: async () => ({ approved: true }),
    });

    expect(attempts).toBe(3);
    expect(looksLikeUnparsedToolAttempt(broken)).toBe(true);
    expect(posts.some((text) => text.includes('"tool"'))).toBe(false);
  });

  it('executes create_note from a stringified native toolCalls envelope', async () => {
    const input = { path: 'yo/Summary.md', content: '# Hi' };
    const envelope = JSON.stringify({
      content: 'Creating note',
      toolCalls: [
        {
          type: 'function',
          function: { name: 'create_note', arguments: JSON.stringify(input) },
        },
      ],
    });
    const calls = mockTool();
    const completions: Array<Array<{ role: string; content: string }>> = [];
    const posts: string[] = [];
    let round = 0;

    await runAgentTurn({
      messages: [{ role: 'user', content: 'Create a note' }],
      complete: async (messages) => {
        completions.push(messages.map((m) => ({ role: m.role, content: m.content })));
        return ++round === 1 ? envelope : 'Created yo/Summary.md.';
      },
      post: (text) => {
        posts.push(text);
      },
      approval: async () => ({ approved: true }),
    });

    expect(calls).toEqual([{ tool: 'create_note', input }]);
    expect(posts.at(-1)).toBe('Created yo/Summary.md.');
    expect(posts.some((text) => text.includes('"toolCalls"'))).toBe(false);
    const assistantTurn = completions[1].find((message) => message.role === 'assistant');
    expect(assistantTurn?.content).toBe('Creating note');
  });

  it('strips raw tool JSON blocks mixed with final prose', () => {
    const mixed =
      'Here is what I did.\n\n```json\n{"tool":"create_note","input":{"path":"A.md","content":"x"}}\n```\n\nLet me know if you need edits.';
    expect(stripToolJsonBlocks(mixed)).toBe('Here is what I did.\n\nLet me know if you need edits.');
    expect(stripToolJsonBlocks('All done. {"tool":"create_note","input":{}}')).toBe('All done.');
  });
});
