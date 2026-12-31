/*
 * Three rules in the `glisse` package end in a subject that names nothing
 * (`> *`, `> :first-child`) behind a `:has()`. With any one of them loaded,
 * Chromium restyles the whole document each time an element is added or
 * removed anywhere, which is what made a list slow to scroll. The package is
 * not ours to edit, so their subjects are given class names in the loaded
 * stylesheets. `:where()` leaves their specificity as it was.
 */

// What `.lg-scroll` holds first, in every component of the package.
const SCROLL_BODY = ':where(.lg-modal-body, .lg-scroll-view, .lg-sheet-body)';
const DIALOG_ACTION = ':where(.lg-glass, .lg-button, [data-glisse-control])';

/** The narrower selector for one of those rules, or null for any other rule. */
export function narrowedSelector(selector: string): string | null {
  const text = selector.trim();
  if (text.startsWith('.lg-scroll[') && text.includes(':has(') && /> :first-child$/.test(text)) {
    return text.replace(/:first-child$/, `${SCROLL_BODY}:first-child`);
  }
  if (/^\.lg-dialog-actions:has\(> ?:nth-child\(3\)\) ?> ?\*$/.test(text)) {
    return text.replace(/\*$/, DIALOG_ACTION);
  }
  return null;
}

function narrowRules(rules: CSSRuleList): number {
  let narrowed = 0;
  for (const rule of Array.from(rules)) {
    const style = rule as CSSStyleRule;
    if (style.selectorText) {
      const next = narrowedSelector(style.selectorText);
      if (next) {
        style.selectorText = next;
        narrowed += 1;
      }
    }
    const nested = (rule as CSSGroupingRule).cssRules;
    if (nested?.length) narrowed += narrowRules(nested);
  }
  return narrowed;
}

/** Rewrites those rules wherever they are loaded; returns how many there were. */
export function narrowGlisseSelectors(document: Document): number {
  let narrowed = 0;
  for (const sheet of Array.from(document.styleSheets)) {
    try {
      narrowed += narrowRules(sheet.cssRules);
    } catch {
      // A stylesheet from another origin cannot be read, and is not glisse's.
    }
  }
  return narrowed;
}
