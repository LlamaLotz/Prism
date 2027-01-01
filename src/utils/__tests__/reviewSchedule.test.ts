import { describe, expect, it } from 'vitest';
import { intervalFor, nextReviewLabel, type Rating } from '../reviewSchedule';

// The same numbers as `hard_and_again_keep_what_was_learned` in artifacts.rs.
describe('review schedule', () => {
  it('matches the backend', () => {
    expect([0, 1, 4, 60, 365].map((days) => intervalFor(days, 'hard'))).toEqual([1, 2, 5, 72, 365]);
    expect([0, 2, 60].map((days) => intervalFor(days, 'again'))).toEqual([0, 1, 15]);
    expect([intervalFor(200, 'easy'), intervalFor(0, 'easy'), intervalFor(4, 'good')]).toEqual([365, 4, 8]);
    let interval = 0;
    const seen = (['good', 'good', 'good', 'again', 'good', 'hard', 'easy'] as Rating[]).map((rating) => (interval = intervalFor(interval, rating)));
    expect(seen).toEqual([1, 2, 4, 1, 2, 3, 9]);
    expect([nextReviewLabel(60, 'again'), nextReviewLabel(60, 'hard')]).toEqual(['10 min', '72 d']);
  });
});
