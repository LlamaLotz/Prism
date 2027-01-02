/**
 * Custom GLSL shaders and color palettes for Neural View GPU morphing,
 * Neural Glow HDR bloom, timeline replay reveal, month window filtering,
 * and folder trail highlights.
 *
 * GLSL ES hygiene: avoid reserved words such as `active`, `filter`, `input`,
 * `output`, or `sample`. Use `isActive`, `isHover`, `isVisible`, etc.
 */
import * as THREE from 'three';
import type { NeuralPalette } from '../../services/neuralBinary';
import { computeBrainExposure, type BrainExposure } from './brainGeometry';

// Dark-background and light-background stops for each palette.
export const NEURAL_PALETTE_STOPS: Record<NeuralPalette, { dark: string[]; light: string[] }> = {
  'prism-cyan': {
    dark: ['#22d3ee', '#38bdf8', '#2dd4bf', '#60a5fa', '#67e8f9'],
    light: ['#0e7490', '#0891b2', '#0284c7', '#0369a1', '#1d4ed8'],
  },
  'synapse-violet': {
    dark: ['#8b5cf6', '#a855f7', '#c084fc', '#e879f9', '#818cf8'],
    light: ['#6d28d9', '#7c3aed', '#9333ea', '#a21caf', '#4f46e5'],
  },
  emerald: {
    dark: ['#10b981', '#34d399', '#2dd4bf', '#4ade80', '#6ee7b7'],
    light: ['#047857', '#059669', '#0d9488', '#15803d', '#065f46'],
  },
  'solar-amber': {
    dark: ['#f59e0b', '#fbbf24', '#fb923c', '#f97316', '#fde047'],
    light: ['#b45309', '#c2410c', '#d97706', '#a16207', '#92400e'],
  },
  monochrome: {
    dark: ['#cbd5e1', '#e2e8f0', '#f1f5f9', '#94a3b8', '#e5e7eb'],
    light: ['#1f2937', '#374151', '#4b5563', '#6b7280', '#111827'],
  },
};

export const NEURAL_PALETTE_OPTIONS: ReadonlyArray<{ value: NeuralPalette; label: string }> = [
  { value: 'prism-cyan', label: 'Prism' },
  { value: 'synapse-violet', label: 'Synapse' },
  { value: 'emerald', label: 'Emerald' },
  { value: 'solar-amber', label: 'Solar' },
  { value: 'monochrome', label: 'Mono' },
] as const;

export const isNeuralPalette = (value: unknown): value is NeuralPalette =>
  typeof value === 'string' && value in NEURAL_PALETTE_STOPS;

export const neuralPaletteColors = (palette: NeuralPalette, dark: boolean): THREE.Color[] => {
  const key = isNeuralPalette(palette) ? palette : 'prism-cyan';
  const stops = dark ? NEURAL_PALETTE_STOPS[key].dark : NEURAL_PALETTE_STOPS[key].light;
  return stops.map((hex) => new THREE.Color(hex));
};

export const sampleNeuralPalette = (
  stops: THREE.Color[],
  t: number,
  out: THREE.Color,
): THREE.Color => {
  const clamped = Math.min(0.9999, Math.max(0, Number.isFinite(t) ? t : 0.5));
  const scaled = clamped * (stops.length - 1);
  const index = Math.floor(scaled);
  const frac = scaled - index;
  const a = stops[index];
  const b = stops[Math.min(stops.length - 1, index + 1)];
  return out.copy(a).lerp(b, frac);
};

export function computeNeuralExposure(noteCount: number, neuralGlow: boolean): BrainExposure {
  return computeBrainExposure(noteCount, neuralGlow);
}

const SHARED_POINT_VERTEX_HEADER = /* glsl */ `
uniform float uPixelRatio;
uniform float uRefDist;
uniform float uSize;
uniform float uMorph;
uniform float uGlow;
uniform float uHoverIndex;
uniform float uActiveIndex;
uniform float uCutoffActive;
uniform float uCutoffTime;
uniform float uArrivalWindow;
uniform float uWindowActive;
uniform float uWindowStart;
uniform float uWindowEnd;
uniform float uActiveFolderIdx;
attribute vec3 aColor;
attribute float aSize;
attribute float aIndex;
attribute float aTimestamp;
attribute float aFolderIdx;
varying vec3 vColor;
varying float vIsHover;
varying float vIsActive;
varying float vArrival;
varying float vFolderFade;
varying float vIsVisible;
`;

const SHARED_POINT_VERTEX_BODY = /* glsl */ `
  vec4 mv = modelViewMatrix * vec4(basePos, 1.0);
  float dist = max(0.5, -mv.z);
  float isHover = step(abs(aIndex - uHoverIndex), 0.5);
  float isActive = step(abs(aIndex - uActiveIndex), 0.5);

  float isVisible = 1.0;
  float arrival = 0.0;
  if (uCutoffActive > 0.5) {
    if (aTimestamp < 0.0 || aTimestamp > uCutoffTime) {
      isVisible = 0.0;
    } else if (uArrivalWindow > 0.0) {
      float age = uCutoffTime - aTimestamp;
      arrival = 1.0 - smoothstep(0.0, uArrivalWindow, age);
    }
  }
  if (uWindowActive > 0.5) {
    if (aTimestamp < 0.0 || aTimestamp < uWindowStart || aTimestamp >= uWindowEnd) {
      isVisible = 0.0;
    }
  }

  float folderFade = 1.0;
  float folderBoost = 0.0;
  if (uActiveFolderIdx >= 0.0) {
    float isFolderMatch = step(abs(aFolderIdx - uActiveFolderIdx), 0.5);
    folderFade = mix(0.18, 1.0, isFolderMatch);
    folderBoost = isFolderMatch * 0.25;
  }

  float sizeBoost = 1.0 + isHover * 0.9 + isActive * 0.35 + uGlow * 0.42 + arrival * 0.65 + folderBoost;
  float size = aSize * uSize * sizeBoost * mix(0.76, 1.0, folderFade);
  gl_PointSize = isVisible > 0.5 ? clamp(size * (uRefDist / dist) * uPixelRatio, 1.5, 52.0) : 0.0;
  gl_Position = projectionMatrix * mv;

  vColor = aColor;
  vIsHover = isHover;
  vIsActive = isActive;
  vArrival = arrival;
  vFolderFade = folderFade;
  vIsVisible = isVisible;
`;

export const NEURAL_NOTE_VERTEX = /* glsl */ `
${SHARED_POINT_VERTEX_HEADER}
attribute vec3 aPosB;
void main() {
  float m = smoothstep(0.0, 1.0, uMorph);
  vec3 basePos = mix(position, aPosB, m);
${SHARED_POINT_VERTEX_BODY}
}
`;

export const NEURAL_BLOCK_VERTEX = /* glsl */ `
${SHARED_POINT_VERTEX_HEADER}
attribute vec3 aParentPosA;
attribute vec3 aParentPosB;
attribute vec3 aBlockDelta;
void main() {
  float m = smoothstep(0.0, 1.0, uMorph);
  vec3 parentPos = mix(aParentPosA, aParentPosB, m);
  vec3 basePos = parentPos + aBlockDelta;
${SHARED_POINT_VERTEX_BODY}
}
`;

const POINT_FRAGMENT_BODY = /* glsl */ `
uniform float uGlow;
uniform float uSharp;
uniform float uOpacity;
uniform float uEnergyScale;
uniform float uWhiteHot;
uniform float uHdrPeak;
varying vec3 vColor;
varying float vIsHover;
varying float vIsActive;
varying float vArrival;
varying float vFolderFade;
varying float vIsVisible;
void main() {
  if (vIsVisible < 0.5) discard;
  vec2 c = (gl_PointCoord - 0.5) * 2.0;
  float d = length(c);
  if (d > 1.0) discard;
  float aa = 0.06;
  float disc = 1.0 - smoothstep(1.0 - aa, 1.0, d);
  float inner = 1.0 - smoothstep(0.0, 1.0, d);
  // Industrial: crisp flat disc with a sharp bright rim ring.
  float rim = smoothstep(0.62, 0.72, d) * (1.0 - smoothstep(0.86, 0.96, d));
  // Liquid Glass: soft translucent glass disc with a small specular point.
  float glass = pow(max(0.0, 1.0 - d), 1.7);
  vec3 col = vColor;
  float alpha;
  float highlight = clamp(vIsHover, 0.0, 1.0) * 0.34
    + clamp(vIsActive, 0.0, 1.0) * 0.16
    + clamp(vArrival, 0.0, 1.0) * 0.45;
  if (uSharp > 0.5) {
    col *= 0.86 + 0.34 * inner;
    col = mix(col, vec3(1.0), rim * 0.32 + highlight);
    alpha = disc * (0.78 + 0.18 * inner);
  } else {
    col *= 0.82 + 0.45 * glass;
    float spec = smoothstep(0.42, 0.0, length(c - vec2(-0.26, 0.3)));
    col = mix(col, vec3(1.0), spec * 0.34 + highlight);
    alpha = disc * (0.38 + 0.52 * glass);
  }

  // Neural Glow HDR radial core + halo (density-compensated for bloom).
  if (uGlow > 0.5) {
    float core = exp(-d * d * 5.2);
    float halo = pow(max(0.0, 1.0 - d), 2.4);
    float energy = (0.65 + 1.35 * core + 0.55 * halo) * (0.45 + 0.55 * uEnergyScale);
    col = col * (0.75 + energy) + vec3(1.0) * core * (uWhiteHot + vArrival * 0.35);
    col = min(col, vec3(uHdrPeak));
    alpha = max(alpha, halo * 0.42 + core * 0.55);
  } else if (vArrival > 0.01) {
    col += vColor * vArrival * 0.65;
  }

  alpha *= uOpacity * vFolderFade;
  if (alpha < 0.012) discard;
  gl_FragColor = vec4(col, clamp(alpha, 0.0, 1.0));
  #ifndef NEURAL_HDR_OUTPUT
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
  #endif
}
`;

export const NEURAL_POINT_FRAGMENT_DIRECT = POINT_FRAGMENT_BODY;
export const NEURAL_POINT_FRAGMENT_HDR = `#define NEURAL_HDR_OUTPUT\n${POINT_FRAGMENT_BODY}`;

export const NEURAL_TRAIL_VERTEX = /* glsl */ `
uniform float uMorph;
uniform float uCutoffActive;
uniform float uCutoffTime;
uniform float uWindowActive;
uniform float uWindowStart;
uniform float uWindowEnd;
attribute vec3 aPosB;
attribute vec3 aColor;
attribute float aTimestamp;
varying vec3 vColor;
varying float vFade;
void main() {
  float m = smoothstep(0.0, 1.0, uMorph);
  vec3 basePos = mix(position, aPosB, m);
  gl_Position = projectionMatrix * modelViewMatrix * vec4(basePos, 1.0);
  vColor = aColor;
  float fade = 1.0;
  if (uCutoffActive > 0.5 && (aTimestamp < 0.0 || aTimestamp > uCutoffTime)) {
    fade = 0.0;
  }
  if (uWindowActive > 0.5 && (aTimestamp < 0.0 || aTimestamp < uWindowStart || aTimestamp >= uWindowEnd)) {
    fade = 0.0;
  }
  vFade = fade;
}
`;

const TRAIL_FRAGMENT_BODY = /* glsl */ `
uniform float uOpacity;
varying vec3 vColor;
varying float vFade;
void main() {
  if (vFade < 0.01) discard;
  gl_FragColor = vec4(vColor, clamp(uOpacity * vFade, 0.0, 1.0));
  #ifndef NEURAL_HDR_OUTPUT
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
  #endif
}
`;

export const NEURAL_TRAIL_FRAGMENT_DIRECT = TRAIL_FRAGMENT_BODY;
export const NEURAL_TRAIL_FRAGMENT_HDR = `#define NEURAL_HDR_OUTPUT\n${TRAIL_FRAGMENT_BODY}`;

export interface NeuralUniformValues {
  pixelRatio: number;
  refDist: number;
  sharp: number;
  glow: boolean;
  isDark: boolean;
  hdrOutput: boolean;
  hoverIndex: number;
  activeIndex: number;
  exposure: BrainExposure;
  cutoffActive: boolean;
  cutoffTime: number;
  arrivalWindow: number;
  windowActive: boolean;
  windowStart: number;
  windowEnd: number;
  activeFolderIdx: number;
}

export function createNeuralPointMaterial(
  isBlock: boolean,
  initial: NeuralUniformValues,
): THREE.ShaderMaterial {
  return new THREE.ShaderMaterial({
    uniforms: {
      uPixelRatio: { value: initial.pixelRatio },
      uRefDist: { value: initial.refDist },
      uSize: { value: 1 },
      uMorph: { value: 0 },
      uGlow: { value: initial.glow ? 1 : 0 },
      uSharp: { value: initial.sharp },
      uOpacity: { value: 1 },
      uEnergyScale: { value: initial.exposure.energyScale },
      uWhiteHot: { value: initial.exposure.whiteHot },
      uHdrPeak: { value: initial.exposure.hdrPeak },
      uHoverIndex: { value: initial.hoverIndex },
      uActiveIndex: { value: initial.activeIndex },
      uCutoffActive: { value: initial.cutoffActive ? 1 : 0 },
      uCutoffTime: { value: initial.cutoffTime },
      uArrivalWindow: { value: initial.arrivalWindow },
      uWindowActive: { value: initial.windowActive ? 1 : 0 },
      uWindowStart: { value: initial.windowStart },
      uWindowEnd: { value: initial.windowEnd },
      uActiveFolderIdx: { value: initial.activeFolderIdx },
    },
    vertexShader: isBlock ? NEURAL_BLOCK_VERTEX : NEURAL_NOTE_VERTEX,
    fragmentShader: initial.hdrOutput ? NEURAL_POINT_FRAGMENT_HDR : NEURAL_POINT_FRAGMENT_DIRECT,
    transparent: true,
    depthWrite: false,
    depthTest: true,
    blending: initial.glow && initial.isDark ? THREE.AdditiveBlending : THREE.NormalBlending,
  });
}

export function createNeuralTrailMaterial(
  hdrOutput: boolean,
  isDark: boolean,
): THREE.ShaderMaterial {
  return new THREE.ShaderMaterial({
    uniforms: {
      uMorph: { value: 0 },
      uOpacity: { value: isDark ? 0.85 : 0.78 },
      uCutoffActive: { value: 0 },
      uCutoffTime: { value: 1e12 },
      uWindowActive: { value: 0 },
      uWindowStart: { value: 0 },
      uWindowEnd: { value: 1e12 },
    },
    vertexShader: NEURAL_TRAIL_VERTEX,
    fragmentShader: hdrOutput ? NEURAL_TRAIL_FRAGMENT_HDR : NEURAL_TRAIL_FRAGMENT_DIRECT,
    transparent: true,
    depthWrite: false,
    depthTest: true,
  });
}
