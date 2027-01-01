import { describe, expect, it, vi } from 'vitest';
import { fitMessages, runAgentTurn, type AgentMessage } from '../agentRunner';

const toolCall = '```json\n{"tool":"create_note","input":{"path":"a.md","content":"half"}}\n```';

describe('a request that is too large', () => {
  it('drops the oldest turns and shortens the sources, not the rules or the question', () => {
    const context = 'x'.repeat(100);
    const history: AgentMessage[] = [{ role: 'user', content: 'old' }, { role: 'assistant', content: 'newer' }];
    const messages: AgentMessage[] = [{ role: 'system', content: `rules\n${context}\nend` }, ...history, { role: 'user', content: 'now' }];
    expect(fitMessages(messages, history, context, 1, 10).map((m) => m.content)).toEqual([`rules\n${'x'.repeat(10)}\nend`, 'newer', 'now']);
    expect(fitMessages(messages, history, context, 0, 500).map((m) => m.role)).toEqual(['system', 'user']);
  });
});

describe('an answer cut off at the output limit', () => {
  it('never runs a tool call, and keeps only the text', async () => {
    const onTool = vi.fn();
    const post = vi.fn();
    const approval = vi.fn();
    await runAgentTurn({
      messages: [{ role: 'user', content: 'write it' }],
      complete: async () => ({ content: `Here is the note.\n${toolCall}`, truncated: true }),
      post, approval, onTool,
    });
    expect(onTool).not.toHaveBeenCalled();
    expect(approval).not.toHaveBeenCalled();
    expect(post.mock.calls).toEqual([['Here is the note.', false, true]]);
  });

  it('fails plainly when nothing but a tool call came', async () => {
    await expect(runAgentTurn({
      messages: [{ role: 'user', content: 'write it' }],
      complete: async () => ({ content: toolCall, truncated: true }),
      post: vi.fn(), approval: vi.fn(),
    })).rejects.toThrow('cut off at the model');
  });
});
