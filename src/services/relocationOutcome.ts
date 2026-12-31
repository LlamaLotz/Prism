import type { VaultRelocationProgress } from '../types';

// How each move ended. The backend accepts a move at once and reports later.
type Outcome = 'done' | 'failed';
const ended = new Map<string, Outcome>();
const waiting = new Map<string, (outcome: Outcome) => void>();

export function recordRelocation({ relocationId, state }: VaultRelocationProgress): void {
  if (state !== 'done' && state !== 'failed') return;
  const resolve = waiting.get(relocationId);
  waiting.delete(relocationId);
  if (resolve) return resolve(state);
  // Ended before anyone asked; only the latest few are of interest.
  ended.set(relocationId, state);
  if (ended.size > 20) ended.delete(ended.keys().next().value!);
}

export function relocationOutcome(relocationId: string): Promise<Outcome> {
  const outcome = ended.get(relocationId);
  ended.delete(relocationId);
  return outcome ? Promise.resolve(outcome) : new Promise((resolve) => waiting.set(relocationId, resolve));
}
