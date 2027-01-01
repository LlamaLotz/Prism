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

const { sharedStudy, useSharedStudy, classifyRequestError, isErrorNotice, requestFailureLabel } = await import('../study');
vi.mock('react', () => ({ useSyncExternalStore: (_: unknown, read: () => unknown) => read() }));

const phase = (requestId: string, label: string) =>
  handlers.get('study-chat-phase')!({ payload: { vaultPath: '/v', sessionId: 's', requestId, phase: label } });

describe('provider limits in the shared chat', () => {
  it('does not raise a notice for a request the user cancelled', () => {
    expect(isErrorNotice(requestFailureLabel('cancelled'))).toBe(false);
    expect(isErrorNotice(requestFailureLabel('auth'))).toBe(true);
    expect(isErrorNotice('')).toBe(false);
  });

  it('shows a countdown as one step and the reason a limit ended the request', async () => {
    let labels: string[] = [];
    chat = async (requestId) => {
      for (const label of ["Waiting for Google's limit, 40 s", "Waiting for Google's limit, 39 s", 'Waiting for model', 'Google is busy, retrying in 2 s', 'Google is busy, retrying in 1 s']) phase(requestId, label);
      labels = useSharedStudy('/v').activity.s.events.map((event) => event.label);
      throw "RATE_LIMITED: Google's daily limit is used up (429). Retrying now cannot help; it resets at midnight Pacific time.";
    };
    await sharedStudy.send('/v', 's', 'hello');
    expect(labels.filter((label) => label.startsWith('Waiting for Google'))).toEqual(["Waiting for Google's limit, 39 s"]);
    expect(labels.filter((label) => label.includes('busy'))).toEqual(['Google is busy, retrying in 1 s']);
    const error = useSharedStudy('/v').errors.s;
    expect(error).toBe("Google's daily limit is used up (429). Retrying now cannot help; it resets at midnight Pacific time.");
    expect(classifyRequestError('RATE_LIMITED: limit')).toBe('rate_limit');
  });
});
