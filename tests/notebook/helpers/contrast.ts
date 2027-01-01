// Colour maths shared by the rendered contrast specs; runs inside the page.
export const HELPERS = `
  const colorCanvas = document.createElement('canvas');
  colorCanvas.width = colorCanvas.height = 1;
  const colorContext = colorCanvas.getContext('2d');
  const parse = (value) => {
    if (!value || value === 'none') return null;
    const match = value.match(/rgba?\\(([^)]+)\\)/);
    if (match) {
      const parts = match[1].split(/[ ,/]+/).filter(Boolean).map(Number);
      return { r: parts[0], g: parts[1], b: parts[2], a: parts[3] === undefined ? 1 : parts[3] };
    }
    // color-mix() and gradient stops can compute to color(srgb ...) or
    // oklab(...). Read those through a canvas so the audit measures the
    // rendered colour instead of silently falling back to the parent surface.
    if (!colorContext || !CSS.supports('color', value)) return null;
    colorContext.clearRect(0, 0, 1, 1);
    colorContext.fillStyle = '#010203';
    colorContext.fillStyle = value;
    colorContext.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = colorContext.getImageData(0, 0, 1, 1).data;
    return { r, g, b, a: a / 255 };
  };
  const over = (top, bottom) => ({
    r: top.r * top.a + bottom.r * (1 - top.a),
    g: top.g * top.a + bottom.g * (1 - top.a),
    b: top.b * top.a + bottom.b * (1 - top.a),
    a: 1,
  });
  const luminance = ({ r, g, b }) => {
    const channel = (c) => { const v = c / 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
    return channel(r) * 0.2126 + channel(g) * 0.7152 + channel(b) * 0.0722;
  };
  const ratio = (a, b) => { const la = luminance(a), lb = luminance(b); return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05); };
  const effectiveBackground = (element) => {
    const nodes = [];
    for (let node = element; node; node = node.parentElement) nodes.push(node);
    let backgrounds = [{ r: 255, g: 255, b: 255, a: 1 }];
    while (nodes.length) {
      const style = getComputedStyle(nodes.pop());
      const bg = parse(style.backgroundColor);
      if (bg) backgrounds = backgrounds.map(base => over(bg, base));
      // Test both extrema of the neutral sheen, including nested translucency.
      const stops = (style.backgroundImage.match(/(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\\([^)]*\\)/g) || []).map(parse).filter(Boolean);
      if (stops.length) backgrounds = backgrounds.flatMap(base => stops.map(stop => over(stop, base)));
      backgrounds.sort((a, b) => luminance(a) - luminance(b));
      backgrounds = [backgrounds[0], backgrounds[backgrounds.length - 1]];
    }
    return { background: backgrounds[0], backgrounds };
  };
  const path = (element, root) => {
    const parts = [];
    for (let node = element; node && node !== root && parts.length < 3; node = node.parentElement) {
      parts.unshift(node.tagName.toLowerCase() + (typeof node.className === 'string' && node.className.trim() ? '.' + node.className.trim().split(/\\s+/).join('.') : ''));
    }
    return parts.join(' > ');
  };
  const roots = () => Array.from(document.querySelectorAll('.study-workspace, .study-assistant, .ai-sidebar, .sidebar, .sidebar-collapsed-rail, .sidebar-context-menu, .notebook-library, .prompt-bar, .prism-navigation-menu, .settings-page-overlay, .liquid-gloss-header, .titlebar, .toolbar'));
`;
