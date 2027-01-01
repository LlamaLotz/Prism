import { describe, expect, it, vi } from 'vitest';

const handlers = new Map<string, (event: { payload: unknown }) => void>();
let chat: (requestId: string) => Promise<unknown> = async () => null;
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => { handlers.set(name, handler); return () => {}; },
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: async (command: string, args: { requestId?: string }) =>
    command === 'study_chat' ? chat(args.requestId!) : { session: {}, messages: [] },
}));
vi.stubGlobal('window', { setInterval: () => 0, dispatchEvent: () => true });

const { getStudyDraft, sharedStudy, useSharedStudy } = await import('../study');
vi.mock('react', () => ({ useSyncExternalStore: (_: unknown, read: () => unknown) => read() }));

describe('a streamed answer in the shared chat', () => {
  it('lands in its own draft, leaving the shared state and workspace snapshot alone', async () => {
    const vault = '/v-stream';
    chat = async () => {
      const before = useSharedStudy(vault);
      const delta = handlers.get('study-chat-delta')!;
      for (const piece of ['Warm ', 'water ', 'is here.']) {
        delta({ payload: { vaultPath: vault, conversationId: 's1', delta: piece } });
      }
      expect(useSharedStudy(vault)).toBe(before);
      expect(getStudyDraft(vault, 's1')).toBe('Warm water is here.');
      throw new Error('stop');
    };
    await sharedStudy.send(vault, 's1', 'hello');
    expect(getStudyDraft(vault, 's1')).toBe('');
  });
});
