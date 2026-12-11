export const SQUIRCLE_FILTER_ID = 'glisse-squircle';

/**
 * One shared SVG filter for the non-`corner-shape` fallback.
 *
 * Native `corner-shape: squircle` is preferred (glisse reads the same
 * `--lg-corner-shape` variable for its controls). Where the browser has no
 * native squircle, large surfaces render a background-only layer and clip it
 * with this filter. The filter region is pinned to the element's bounding box
 * (`x/y = 0`, `width/height = 100%`), so the softened edge can never paint over
 * a neighbouring surface.
 */
export const SquircleFilter = () => (
  <svg
    aria-hidden="true"
    focusable="false"
    className="glisse-squircle-defs"
    width="0"
    height="0"
  >
    <defs>
      <filter
        id={SQUIRCLE_FILTER_ID}
        x="0"
        y="0"
        width="100%"
        height="100%"
        colorInterpolationFilters="sRGB"
      >
        <feGaussianBlur in="SourceAlpha" stdDeviation="10" result="blur" />
        <feColorMatrix
          in="blur"
          mode="matrix"
          values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 24 -11"
          result="goo"
        />
        <feComposite in="SourceGraphic" in2="goo" operator="in" />
      </filter>
    </defs>
  </svg>
);
