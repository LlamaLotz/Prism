/**
 * Drawing for the app and graph backdrops: one static lighting pass and one
 * cheap particle pass per scene. No React and no three.js, so the 2D canvas,
 * the app shell and the 3D graphs (texture and point data) share it.
 */
import type { AppSettings } from '../../types';

export type BackdropScene = 'prism' | 'solar-system' | 'stars' | 'clouds';

export interface BackdropLook {
  scene: BackdropScene;
  dark: boolean;
  pureBlack: boolean;
  /** Accent colour as #rrggbb. */
  accent: string;
}

/** The graph's scene for these settings, or null for none. */
export function resolveGraphBackdrop(
  appearance: Pick<AppSettings['appearance'], 'graphBackdrop' | 'backgroundEnvironment'>,
): BackdropScene | null {
  const choice = appearance.graphBackdrop ?? 'prism';
  const scene = choice === 'match' ? appearance.backgroundEnvironment : choice;
  return scene === 'prism' || scene === 'solar-system' || scene === 'stars' || scene === 'clouds' ? scene : null;
}

type RGB = [number, number, number];

const WARM_WHITE: RGB = [236, 231, 222];

const mix = (a: RGB, b: RGB, t: number): RGB =>
  [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];

function hexToRgb(hex: string): RGB {
  const match = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  const value = match ? parseInt(match[1], 16) : 0x38bdf8;
  return [(value >> 16) & 255, (value >> 8) & 255, value & 255];
}

/* ------------------------------------------------------------------ noise -- */

function random(seed: number): () => number {
  let state = seed >>> 0 || 1;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t ^= t + Math.imul(t ^ (t >>> 7), 61 | t);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function lattice(x: number, y: number, seed: number): number {
  let h = Math.imul(x, 374761393) ^ Math.imul(y, 668265263) ^ Math.imul(seed, 1442695041);
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

function valueNoise(x: number, y: number, seed: number): number {
  const ix = Math.floor(x), iy = Math.floor(y);
  let fx = x - ix, fy = y - iy;
  fx = fx * fx * (3 - 2 * fx);
  fy = fy * fy * (3 - 2 * fy);
  const a = lattice(ix, iy, seed), b = lattice(ix + 1, iy, seed);
  const c = lattice(ix, iy + 1, seed), d = lattice(ix + 1, iy + 1, seed);
  return a + (b - a) * fx + (c - a) * fy + (a - b - c + d) * fx * fy;
}

function fbm(x: number, y: number, seed: number, octaves = 5): number {
  let sum = 0, amp = 0.5, total = 0;
  for (let i = 0; i < octaves; i++) {
    sum += valueNoise(x, y, seed + i * 31) * amp;
    total += amp;
    x *= 2.03;
    y *= 2.03;
    amp *= 0.52;
  }
  return sum / total;
}

const clamp01 = (v: number) => (v < 0 ? 0 : v > 1 ? 1 : v);
const ramp = (from: number, to: number, v: number) => {
  const t = clamp01((v - from) / (to - from));
  return t * t * (3 - 2 * t);
};
const gauss = (d: number) => Math.exp(-d * d);

/* ------------------------------------------------------------------ beams -- */

/** Where the prism light comes from, as fractions of the canvas. */
const PRISM_SOURCE = { x: -0.06, y: -0.2 };
/** Direction of each beam from its source as a fraction of the corner-to-corner angle. */
const BEAMS = [
  { at: 0.6, width: 0.03, strength: 0.5 },
  { at: 0.93, width: 0.075, strength: 1 },
  { at: 1.36, width: 0.04, strength: 0.6 },
];

/** Light of one beam at a point; `shift` bends it for the dispersion fringe. */
function beam(index: number, px: number, py: number, w: number, h: number, shift: number): number {
  const sx = PRISM_SOURCE.x * w, sy = PRISM_SOURCE.y * h;
  const dx = px - sx, dy = py - sy;
  const diagonal = Math.atan2(h - sy, w - sx);
  const angle = Math.atan2(dy, dx);
  const b = BEAMS[index];
  const off = angle - diagonal * b.at + shift;
  // A beam has a soft but definite edge: a flat-topped falloff across it.
  const across = Math.exp(-Math.pow(Math.abs(off) / b.width, 2.6));
  const reach = Math.hypot(w, h) * 0.78;
  const distance = Math.hypot(dx, dy);
  return across * b.strength / (1 + Math.pow(distance / reach, 2.4));
}

/** 0..1 how strongly the prism beams light a point. Used to light the dust. */
export function beamLight(px: number, py: number, w: number, h: number): number {
  return Math.min(1, beam(0, px, py, w, h, 0) + beam(1, px, py, w, h, 0) + beam(2, px, py, w, h, 0));
}

/* ----------------------------------------------------------------- lights -- */

type Field = (x: number, y: number, out: RGB) => void;

const SUN = { x: 1.04, y: -0.09 };

function lightField(w: number, h: number, look: BackdropLook): Field {
  const { scene, dark, pureBlack } = look;
  const accent = hexToRgb(look.accent);
  const span = Math.hypot(w, h);
  // On Pure Black the ground stays #000 and the light is barely there.
  const dim = pureBlack ? 0.42 : 1;
  const set = (out: RGB, top: RGB, bottom: RGB, v: number) => {
    const ground = pureBlack ? [0, 0, 0] as RGB : mix(top, bottom, ramp(0, 1, v));
    out[0] = ground[0];
    out[1] = ground[1];
    out[2] = ground[2];
  };
  const add = (out: RGB, colour: RGB, amount: number) => {
    out[0] += colour[0] * amount;
    out[1] += colour[1] * amount;
    out[2] += colour[2] * amount;
  };
  const toward = (out: RGB, colour: RGB, amount: number) => {
    out[0] += (colour[0] - out[0]) * amount;
    out[1] += (colour[1] - out[1]) * amount;
    out[2] += (colour[2] - out[2]) * amount;
  };

  if (scene === 'prism') {
    const tint = dark ? mix(accent, WARM_WHITE, 0.7) : mix(accent, [255, 253, 248], 0.86);
    const shade = mix(accent, [120, 128, 142], 0.72);
    return (x, y, out) => {
      if (dark) set(out, [17, 18, 22], [12, 12, 14], y / h);
      else set(out, [226, 228, 233], [216, 218, 224], (x / w + y / h) / 2);
      // Fine streaks along the beams, as light through air is never even.
      const angle = Math.atan2(y - PRISM_SOURCE.y * h, x - PRISM_SOURCE.x * w);
      const streak = 0.78 + 0.44 * valueNoise(angle * 34, 0.5, 7);
      const side = beam(0, x, y, w, h, 0) + beam(2, x, y, w, h, 0);
      const main = beam(1, x, y, w, h, 0);
      let r = (side + main) * streak, g = r, b = r;
      // Dispersion on the lower edge of the widest beam only: red bends least.
      const edge = angle - Math.atan2(h - PRISM_SOURCE.y * h, w - PRISM_SOURCE.x * w) * BEAMS[1].at;
      if (edge > 0) {
        const fringe = ramp(0, BEAMS[1].width, edge);
        r += (beam(1, x, y, w, h, -0.014) - main) * fringe * streak * 1.1;
        b += (beam(1, x, y, w, h, 0.014) - main) * fringe * streak * 1.1;
      }
      const nearSource = gauss(Math.hypot(x - PRISM_SOURCE.x * w, y - PRISM_SOURCE.y * h) / (span * 0.36));
      if (dark) {
        const gain = 0.14 * dim;
        out[0] += tint[0] * (r * gain + nearSource * 0.06 * dim);
        out[1] += tint[1] * (g * gain + nearSource * 0.06 * dim);
        out[2] += tint[2] * (b * gain + nearSource * 0.06 * dim);
      } else {
        toward(out, shade, ramp(0.2, 1.2, (x / w + y / h) / 2) * 0.05 * (1 - clamp01(r * 1.6)));
        out[0] += (tint[0] - out[0]) * clamp01(r * 0.9 + nearSource * 0.5);
        out[1] += (tint[1] - out[1]) * clamp01(g * 0.9 + nearSource * 0.5);
        out[2] += (tint[2] - out[2]) * clamp01(b * 0.9 + nearSource * 0.5);
      }
    };
  }

  if (scene === 'solar-system') {
    return (x, y, out) => {
      const r = Math.hypot(x - SUN.x * w, y - SUN.y * h) / span;
      // Inverse-square-like core with a long warm tail.
      const core = 1 / (1 + Math.pow(r / 0.15, 2.6));
      const tail = gauss(r / 0.62);
      if (dark) {
        set(out, [14, 14, 18], [11, 11, 14], y / h);
        add(out, [214, 142, 78], tail * 0.085 * dim);
        add(out, [255, 206, 150], core * 0.22 * dim);
        if (!pureBlack) add(out, [20, 34, 62], gauss(Math.hypot(x / w, 1 - y / h) / 0.75) * 0.2);
      } else {
        set(out, [227, 228, 233], [219, 222, 229], y / h);
        toward(out, [251, 228, 196], tail * 0.52);
        toward(out, [255, 250, 238], core * 0.9);
      }
    };
  }

  if (scene === 'stars') {
    const cos = Math.cos(-0.42), sin = Math.sin(-0.42);
    return (x, y, out) => {
      // A faint band of unresolved stars and dust crossing the sky.
      const u = ((x - w * 0.58) * cos - (y - h * 0.44) * sin) / span;
      const v = ((x - w * 0.58) * sin + (y - h * 0.44) * cos) / span;
      const band = gauss(v / 0.17) * gauss(u / 0.62);
      const cloud = ramp(0.34, 0.8, fbm(u * 7 + 11, v * 12 + 3, 5));
      const lane = ramp(0.5, 0.72, fbm(u * 9 + 2, v * 22 + 9, 17, 4));
      const glow = band * cloud * (1 - lane * 0.7);
      if (dark) {
        set(out, [11, 12, 17], [13, 13, 16], y / h);
        const hue = mix([128, 148, 190], [188, 158, 132], ramp(0.35, 0.65, fbm(u * 3, v * 3, 23, 3)));
        add(out, hue, glow * 0.15 * (pureBlack ? 0.5 : 1));
        if (!pureBlack) add(out, [40, 52, 80], gauss(Math.hypot(x / w - 0.8, y / h) / 0.7) * 0.09);
      } else {
        set(out, [229, 232, 238], [223, 225, 231], y / h);
        toward(out, [184, 193, 214], glow * 0.42);
        toward(out, [249, 249, 250], gauss(Math.hypot(x / w - 0.15, y / h) / 0.6) * 0.6);
      }
    };
  }

  // Clouds: banks of haze lit from above.
  return (x, y, out) => {
    const v = y / h;
    const wx = x / (span * 0.34), wy = y / (span * 0.13);
    const warp = fbm(wx * 1.6 + 4, wy * 1.6, 41, 3) - 0.5;
    const density = fbm(wx + warp, wy + warp * 0.8, 3, 6);
    const above = fbm(wx + warp, wy + warp * 0.8 - 0.34, 3, 6);
    const body = ramp(0.46, 0.76, density);
    // The top of each bank catches the light, its underside stays in shade.
    const lit = clamp01((density - above) * 4.5 + 0.3);
    if (dark) {
      set(out, [21, 24, 31], [12, 13, 16], v);
      add(out, [118, 132, 158], body * (0.05 + lit * 0.13) * (1 - v * 0.55) * dim);
      add(out, [120, 138, 170], gauss(Math.hypot((x / w - 0.62) * 1.2, v + 0.1) / 0.5) * 0.09 * dim);
    } else {
      set(out, [207, 218, 233], [231, 231, 232], v);
      toward(out, mix([198, 206, 220], [253, 252, 250], lit), body * 0.85);
      toward(out, [255, 252, 246], gauss(Math.hypot(x / w - 0.62, v + 0.15) / 0.5) * 0.6);
    }
  };
}

/* ------------------------------------------------------------ light pass -- */

const NOISE_SIZE = 64;
let noiseTile: Float32Array | null = null;

function noise(): Float32Array {
  if (!noiseTile) {
    const next = random(9);
    noiseTile = new Float32Array(NOISE_SIZE * NOISE_SIZE);
    // Triangular noise around 0.5 hides steps without looking grainy.
    for (let i = 0; i < noiseTile.length; i++) noiseTile[i] = (next() + next()) / 2;
  }
  return noiseTile;
}

/**
 * Smooth light computed on a coarse grid, then scaled up and dithered per
 * pixel so dark gradients do not band. Black stays exactly black.
 */
function renderField(target: HTMLCanvasElement, field: Field, width: number, height: number) {
  const step = 5;
  const cols = Math.ceil((width - 1) / step) + 2;
  const rows = Math.ceil((height - 1) / step) + 2;
  const grid = new Float32Array(cols * rows * 3);
  const sample: RGB = [0, 0, 0];
  for (let j = 0; j < rows; j++) {
    for (let i = 0; i < cols; i++) {
      field(i * step, j * step, sample);
      grid.set(sample, (j * cols + i) * 3);
    }
  }
  const context = target.getContext('2d')!;
  const image = context.createImageData(width, height);
  const data = image.data;
  const tile = noise();
  const line = new Float32Array(cols * 3);
  let offset = 0;
  for (let y = 0; y < height; y++) {
    const j = Math.floor(y / step);
    const fy = y / step - j;
    const top = j * cols * 3, bottom = top + cols * 3;
    for (let k = 0; k < cols * 3; k++) line[k] = grid[top + k] + (grid[bottom + k] - grid[top + k]) * fy;
    for (let x = 0; x < width; x++) {
      const i = Math.floor(x / step);
      const fx = x / step - i;
      const at = i * 3;
      const d = tile[(y % NOISE_SIZE) * NOISE_SIZE + (x % NOISE_SIZE)];
      data[offset++] = line[at] + (line[at + 3] - line[at]) * fx + d | 0;
      data[offset++] = line[at + 1] + (line[at + 4] - line[at + 1]) * fx + d | 0;
      data[offset++] = line[at + 2] + (line[at + 5] - line[at + 2]) * fx + d | 0;
      data[offset++] = 255;
    }
  }
  context.putImageData(image, 0, 0);
}

function paintOrbits(ctx: CanvasRenderingContext2D, w: number, h: number, look: BackdropLook) {
  const cx = SUN.x * w, cy = SUN.y * h;
  const span = Math.hypot(w, h);
  const tilt = -0.33;
  const line = look.dark ? '214,196,174' : '112,98,86';
  const strength = look.dark ? (look.pureBlack ? 0.17 : 0.2) : 0.26;
  const orbits = [
    { rx: 0.34, ry: 0.22, body: null },
    { rx: 0.57, ry: 0.38, body: { angle: 2.33, radius: 5 } },
    { rx: 0.86, ry: 0.6, body: { angle: 1.93, radius: 2.6 } },
  ];
  ctx.save();
  ctx.lineWidth = 1;
  for (const orbit of orbits) {
    const rx = orbit.rx * span, ry = orbit.ry * span;
    const fade = ctx.createLinearGradient(cx, cy, cx - rx, cy + ry);
    fade.addColorStop(0, `rgba(${line},${strength})`);
    fade.addColorStop(1, `rgba(${line},${strength * 0.35})`);
    ctx.strokeStyle = fade;
    ctx.beginPath();
    ctx.ellipse(cx, cy, rx, ry, tilt, 0, Math.PI * 2);
    ctx.stroke();
    if (!orbit.body) continue;
    const { angle, radius } = orbit.body;
    const ex = rx * Math.cos(angle), ey = ry * Math.sin(angle);
    const x = cx + ex * Math.cos(tilt) - ey * Math.sin(tilt);
    const y = cy + ex * Math.sin(tilt) + ey * Math.cos(tilt);
    const toSun = Math.atan2(cy - y, cx - x);
    // Night side first, then the crescent that faces the light.
    ctx.fillStyle = look.dark ? '#1b1a1d' : '#8f8a8a';
    ctx.beginPath();
    ctx.arc(x, y, radius, 0, Math.PI * 2);
    ctx.fill();
    const day = ctx.createLinearGradient(
      x + Math.cos(toSun) * radius, y + Math.sin(toSun) * radius,
      x - Math.cos(toSun) * radius * 0.5, y - Math.sin(toSun) * radius * 0.5,
    );
    day.addColorStop(0, look.dark ? 'rgba(232,196,158,0.9)' : 'rgba(255,240,216,0.95)');
    day.addColorStop(1, look.dark ? 'rgba(232,196,158,0)' : 'rgba(255,240,216,0)');
    ctx.fillStyle = day;
    ctx.fill();
  }
  ctx.restore();
}

/** Paint the static lighting of a scene over the whole w x h area. */
export function paintLight(ctx: CanvasRenderingContext2D, w: number, h: number, look: BackdropLook): void {
  if (w < 1 || h < 1) return;
  // Very large windows render slightly smaller; the light has no fine detail.
  const scale = Math.min(1, Math.sqrt(2_600_000 / (w * h)));
  const width = Math.max(2, Math.round(w * scale)), height = Math.max(2, Math.round(h * scale));
  const buffer = document.createElement('canvas');
  buffer.width = width;
  buffer.height = height;
  renderField(buffer, lightField(width, height, look), width, height);
  ctx.drawImage(buffer, 0, 0, w, h);
  if (look.scene === 'solar-system') paintOrbits(ctx, w, h, look);
}

/* -------------------------------------------------------------- particles -- */

export interface Particles {
  scene: BackdropScene;
  count: number;
  /** Position as a fraction of the area. */
  x: Float32Array;
  y: Float32Array;
  /** 0 far .. 1 near. */
  depth: Float32Array;
  /** Diameter in CSS pixels. */
  size: Float32Array;
  alpha: Float32Array;
  /** Drift in CSS pixels per second. */
  speed: Float32Array;
  /** Colour variant: 0 neutral, 1 warm, 2 cool. */
  tone: Uint8Array;
}

const COUNTS: Record<BackdropScene, number> = { prism: 70, 'solar-system': 90, stars: 620, clouds: 11 };

export function createParticles(scene: BackdropScene, seed: number): Particles {
  const count = COUNTS[scene];
  const next = random(seed);
  const p: Particles = {
    scene,
    count,
    x: new Float32Array(count),
    y: new Float32Array(count),
    depth: new Float32Array(count),
    size: new Float32Array(count),
    alpha: new Float32Array(count),
    speed: new Float32Array(count),
    tone: new Uint8Array(count),
  };
  for (let i = 0; i < count; i++) {
    p.x[i] = next();
    p.y[i] = next();
    const t = next();
    p.tone[i] = t < 0.16 ? 1 : t < 0.34 ? 2 : 0;
    if (scene === 'stars') {
      // Three layers, many dim and few bright.
      const layer = i < 450 ? 0 : i < 585 ? 1 : 2;
      const bright = Math.pow(next(), 3);
      p.depth[i] = layer / 2;
      p.size[i] = [0.9, 1.25, 1.8][layer] + bright * [0.5, 0.9, 1.5][layer];
      p.alpha[i] = [0.2, 0.3, 0.45][layer] + bright * [0.4, 0.5, 0.55][layer];
      p.speed[i] = [0.35, 0.75, 1.5][layer];
    } else if (scene === 'clouds') {
      const depth = (i + 0.5) / count;
      p.depth[i] = depth;
      p.x[i] = (i * 0.618 + next() * 0.2) % 1;
      p.y[i] = 0.02 + Math.pow(next(), 1.4) * 0.85;
      p.size[i] = 420 + next() * 460;
      p.alpha[i] = 0.5 + next() * 0.5;
      p.speed[i] = 2 + depth * 4 + next();
    } else {
      const depth = [0, 0.5, 1][i % 3];
      p.depth[i] = depth;
      p.size[i] = 0.9 + depth * 1.1 + Math.pow(next(), 3) * 1.4;
      p.alpha[i] = 0.35 + next() * 0.65;
      p.speed[i] = 1.4 + depth * 2.6 + next() * 1.5;
    }
  }
  return p;
}

const SPRITE = 32;
const sprites = new Map<string, HTMLCanvasElement>();

/** A soft dot, drawn once per colour. */
function dot(colour: RGB): HTMLCanvasElement {
  const key = colour.map(Math.round).join(',');
  let sprite = sprites.get(key);
  if (sprite) return sprite;
  sprite = document.createElement('canvas');
  sprite.width = sprite.height = SPRITE;
  const ctx = sprite.getContext('2d')!;
  const half = SPRITE / 2;
  const fill = ctx.createRadialGradient(half, half, 0, half, half, half);
  fill.addColorStop(0, `rgba(${key},1)`);
  fill.addColorStop(0.42, `rgba(${key},0.92)`);
  fill.addColorStop(0.7, `rgba(${key},0.25)`);
  fill.addColorStop(1, `rgba(${key},0)`);
  ctx.fillStyle = fill;
  ctx.fillRect(0, 0, SPRITE, SPRITE);
  sprites.set(key, sprite);
  return sprite;
}

/** A wisp of haze with ragged, transparent edges. */
function wisp(colour: RGB, variant: number): HTMLCanvasElement {
  const key = `wisp:${colour.map(Math.round).join(',')}:${variant}`;
  let sprite = sprites.get(key);
  if (sprite) return sprite;
  const width = 192, height = 80;
  sprite = document.createElement('canvas');
  sprite.width = width;
  sprite.height = height;
  const ctx = sprite.getContext('2d')!;
  const image = ctx.createImageData(width, height);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const dx = (x / width) * 2 - 1, dy = (y / height) * 2 - 1;
      const envelope = clamp01(1 - (dx * dx + dy * dy));
      const density = fbm(x / 38 + variant * 9, y / 20, 61 + variant, 5);
      const at = (y * width + x) * 4;
      image.data[at] = colour[0];
      image.data[at + 1] = colour[1];
      image.data[at + 2] = colour[2];
      image.data[at + 3] = envelope * envelope * ramp(0.32, 0.82, density) * 255;
    }
  }
  ctx.putImageData(image, 0, 0);
  sprites.set(key, sprite);
  return sprite;
}

interface Palette { key: string; dots: HTMLCanvasElement[]; wisps: HTMLCanvasElement[]; gain: number }

let palette: Palette | null = null;

function paletteFor(look: BackdropLook): Palette {
  // Compared without building a string so a steady frame allocates nothing.
  if (palette && paletteLook.scene === look.scene && paletteLook.dark === look.dark
    && paletteLook.pureBlack === look.pureBlack && paletteLook.accent === look.accent) return palette;
  Object.assign(paletteLook, look);
  const accent = hexToRgb(look.accent);
  let colours: RGB[];
  if (look.scene === 'prism') {
    const main = look.dark ? mix(accent, [250, 247, 240], 0.75) : mix(accent, [92, 96, 108], 0.75);
    colours = [main, main, main];
  } else if (look.scene === 'solar-system') {
    colours = look.dark ? [[230, 214, 196], [255, 204, 150], [186, 198, 220]] : [[128, 112, 98], [150, 108, 72], [96, 104, 124]];
  } else {
    colours = look.dark ? [[232, 234, 240], [255, 218, 180], [188, 208, 255]] : [[84, 92, 112], [128, 96, 76], [68, 90, 140]];
  }
  const clouds = look.scene === 'clouds';
  palette = {
    key: look.scene,
    dots: clouds ? [] : colours.map(dot),
    wisps: clouds ? [0, 1, 2].map(v => wisp(look.dark ? [128, 142, 170] : [255, 255, 255], v)) : [],
    gain: look.dark ? 1 : 0.8,
  };
  return palette;
}

const paletteLook: BackdropLook = { scene: 'prism', dark: true, pureBlack: false, accent: '' };

const wrap = (value: number, size: number) => ((value % size) + size) % size;

/**
 * Draw the moving layer over whatever is on the canvas (the caller clears it).
 * `time` is in seconds of motion: hold it still and the particles rest.
 */
export function drawParticles(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  particles: Particles,
  time: number,
  look: BackdropLook,
): void {
  const { count, scene, x, y, depth, size, alpha, speed, tone } = particles;
  const { dots, wisps, gain } = paletteFor(look);
  const before = ctx.globalAlpha;

  if (scene === 'clouds') {
    const strength = look.dark ? (look.pureBlack ? 0.07 : 0.14) : 0.7;
    const scale = Math.max(0.6, w / 1440);
    for (let i = 0; i < count; i++) {
      const width = size[i] * scale, height = width * (0.28 + depth[i] * 0.1);
      const px = wrap(x[i] * (w + width) + time * speed[i], w + width) - width;
      ctx.globalAlpha = alpha[i] * strength * (1 - y[i] * 0.5);
      ctx.drawImage(wisps[i % wisps.length], px, y[i] * h - height / 2, width, height);
    }
    ctx.globalAlpha = before;
    return;
  }

  for (let i = 0; i < count; i++) {
    let px: number, py: number, a = alpha[i] * gain;
    if (scene === 'stars') {
      px = wrap(x[i] * w + time * speed[i], w);
      py = wrap(y[i] * h + time * speed[i] * 0.22, h);
    } else {
      px = wrap(x[i] * w + time * speed[i] + Math.sin(time * 0.21 + i * 2.4) * 5, w);
      py = wrap(y[i] * h + time * speed[i] * 0.42 + Math.cos(time * 0.17 + i * 1.7) * 4, h);
      // Dust shows where light falls on it and all but vanishes elsewhere.
      const lit = scene === 'prism'
        ? Math.min(1, beamLight(px, py, w, h) * 1.5)
        : 1 / (1 + Math.pow(Math.hypot(px - SUN.x * w, py - SUN.y * h) / (Math.hypot(w, h) * 0.42), 2));
      a *= 0.07 + 0.93 * lit;
      // Near dust is out of focus: larger and fainter.
      if (depth[i] === 1) a *= 0.72;
    }
    ctx.globalAlpha = a > 1 ? 1 : a;
    const d = size[i];
    ctx.drawImage(dots[tone[i]], px - d / 2, py - d / 2, d, d);
  }
  ctx.globalAlpha = before;
}
