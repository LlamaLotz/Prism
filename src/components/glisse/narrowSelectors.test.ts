import { describe, expect, it } from 'vitest';
import { narrowedSelector } from './narrowSelectors';

describe('narrowedSelector', () => {
  it('names the subject of the glisse rules that restyle everything', () => {
    expect(narrowedSelector('.lg-scroll[data-soften="backdrop"]:has(> .lg-scroll-edge[data-bar]) > :first-child')).toBe(
      '.lg-scroll[data-soften="backdrop"]:has(> .lg-scroll-edge[data-bar]) > :where(.lg-modal-body, .lg-scroll-view, .lg-sheet-body):first-child',
    );
    expect(narrowedSelector('.lg-dialog-actions:has(> :nth-child(3)) > *')).toBe(
      '.lg-dialog-actions:has(> :nth-child(3)) > :where(.lg-glass, .lg-button, [data-glisse-control])',
    );
  });

  it('leaves every other rule alone', () => {
    for (const selector of [
      '.lg-scroll[data-soften] > :first-child',
      '.lg-dialog-actions:has(> :nth-child(3))',
      '.lg-sidebar-wrapper:has(> .lg-sidebar[data-trigger][data-mobile])',
      '.lg-scroll[data-soften="backdrop"]:has(> .lg-scroll-edge[data-bar]) > :where(.lg-modal-body, .lg-scroll-view, .lg-sheet-body):first-child',
    ]) {
      expect(narrowedSelector(selector)).toBeNull();
    }
  });
});
