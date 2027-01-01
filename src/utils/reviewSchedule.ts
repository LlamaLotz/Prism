export const RATINGS = ['again', 'hard', 'good', 'easy'] as const;
export type Rating = (typeof RATINGS)[number];

/** Days until the next review. Mirrors `schedule` in src-tauri/src/study/artifacts.rs. */
export function intervalFor(previous: number, rating: Rating): number {
  const days = {
    again: previous ? Math.max(1, Math.floor(previous / 4)) : 0,
    hard: previous ? Math.max(previous + 1, Math.floor((previous * 6) / 5)) : 1,
    good: previous ? previous * 2 : 1,
    easy: previous ? previous * 3 : 4,
  }[rating];
  return Math.min(365, days);
}

/** When the card comes back, as shown under a rating. */
export const nextReviewLabel = (previous: number, rating: Rating) =>
  rating === 'again' ? '10 min' : `${intervalFor(previous, rating)} d`;
