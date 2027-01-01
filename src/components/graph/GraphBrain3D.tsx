/**
 * GraphBrain3D — Living Infinite-Capacity 3D Brain Particle Graph.
 *
 * Design lane: "restrained scientific instrument". The canvas is 100% HUD-free:
 * only the procedural brain particle cloud, synaptic fiber pulses, the standard
 * graph header controls, and the standard hover tooltip. Everything else
 * (2D|3D mode lives in the container toolbar, Brain style/display live in
 * Settings → Graph) stays outside the canvas.
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { EffectComposer } from 'three/examples/jsm/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/examples/jsm/postprocessing/RenderPass.js';
import { UnrealBloomPass } from 'three/examples/jsm/postprocessing/UnrealBloomPass.js';
import { OutputPass } from 'three/examples/jsm/postprocessing/OutputPass.js';
import { GraphNode, GraphLink, NoteFile } from '../../types';
import type { GraphFocus } from '../../services/graphFocus';
import { openContextMenu, useContextMenu, type ContextMenuEntry } from '../../services/contextMenuBus';
import { Network, Home, Orbit, X } from '../icons';
import { mixHex, normalizeAccent } from '../../utils/accentColor';
import { usePrefersReducedMotion } from '../../utils/usePrefersReducedMotion';
import type { TraceGlow } from '../../services/traceGlow';
import {
  buildBrainSpatialGrid,
  buildCortexWebThreads,
  buildSynapticTracts,
  computeBrainExposure,
  generateBrainScaffold,
  placeNotesInBrain,
  queryBrainSpatialRay,
  type BrainNotePlacement,
  type BrainScaffold,
  type BrainSpatialGrid,
  type BrainSynapticTracts,
} from './brainGeometry';
import { useBinaryBrain, type BinaryBrainSource } from './useBinaryBrain';
import { GraphStatus } from './GraphStatus';
import { BRAIN_BUFFER_SLICE_NODES, runSlicedUpload, type SlicedUpload } from './slicedUpload';
import { BRAIN_BINARY_NOTE_THRESHOLD, BRAIN_WORKER_THRESHOLD } from '../../utils/graphScale';
import { clampBrainNodeSize } from '../../defaultSettings';
import { registerAmbient, type AmbientHandle } from '../../lib/ambient';
import type { BackdropLook } from '../backdrop/scenes';
import { GraphBackdrop3D } from './graphBackdrop3d';

export type BrainDisplay = 'living' | 'nodes';

/** Living neurons are drawn a little darker on a light canvas. */
const LIGHT_NODE_ENERGY = 0.34;

export interface GraphBrain3DProps {
  graphData: { nodes: GraphNode[]; links: GraphLink[] };
  activeNote: NoteFile | null;
  onSelectNoteByTitle: (title: string) => void;
  toolbarExtra?: React.ReactNode;
  /** Close the graph pane when the workspace is split. */
  onClose?: () => void;
  backgroundPattern?: 'grid' | 'mesh' | 'solid';
  autoRotateOnLoad?: boolean;
  autoRotateSpeed?: number;
  labelQuality?: 'standard' | 'high';
  nodeColor?: string;
  /** App-wide accent color; Brain notes/links follow it while graphNodeColor is legacy default. */
  accentColor?: string;
  themeStyle?: 'industrial' | 'gloss';
  themeMode?: 'dark' | 'light';
  /** Dark-only palette variant (Default Dark / Pure Black). */
  darkVariant?: 'default' | 'pure-black';
  /** Subtle bloom and luminous glow (default true). */
  bioluminescence?: boolean;
  /** Folder/topic spotlight currently previewed or pinned by the container. */
  focus?: (GraphFocus & { pinned: boolean }) | null;
  /** Id of the sticky hub, used to suppress hover after a second click. */
  pinnedFocusId?: string | null;
  onHoverFocus?: (id: string | null) => void;
  onClearFocus?: () => void;
  /** Dismisses the retrieval trace on an empty-canvas click. */
  onClearTrace?: () => void;
  /** Focus chip rendered above the canvas by the container. */
  focusOverlay?: React.ReactNode;
  /** Trace glow applied natively to the real graph notes and fibers. */
  traceGlow?: TraceGlow | null;
  /** An AI trace is still arriving: it keeps the picture moving until it ends. */
  traceRunning?: boolean;
  /** Scene behind the graph; null or absent draws nothing. */
  backdrop?: BackdropLook | null;
  /** Brain render mode: living particle neurons or explicit note-node spheres. */
  brainDisplay?: BrainDisplay;
  /** Node/link size multiplier (0.35..2.5, default 1). Scales nodes, ribbons, pulses. */
  brainNodeSize?: number;
  buildNodeContextMenu?: (node: GraphNode | null) => ContextMenuEntry[];
  buildEmptyContextMenu?: (options: { onReset: () => void; autoRotate?: boolean; onToggleAutoRotate?: () => void }) => ContextMenuEntry[];
  /** Set for vaults above 10,000 notes: draw the compact binary graph instead of `graphData`. */
  binary?: BinaryBrainSource | null;
}

/** The parts of a buffer attribute the state animation touches, across upload slices. */
interface StateAttribute {
  array: ArrayLike<number>;
  needsUpdate: boolean;
}

interface TooltipState {
  x: number;
  y: number;
  title: string;
  linksCount: number;
  exists: boolean;
}

const HOME_POSITION = new THREE.Vector3(3.85, 1.05, 1.6);
const HOME_TARGET = new THREE.Vector3(0, -0.18, 0);
const REF_DISTANCE = HOME_POSITION.distanceTo(HOME_TARGET);
const CAMERA_FOV = 42;
const MAX_TRACTS = 1100;
const TRACT_SEGMENTS = 14;
const FRAME_SPHERE = new THREE.Sphere(new THREE.Vector3(0, -0.2, 0), 2.2);

// Cortical dust stays clearly dimmer than note/folder/topic nodes, but lifted
// enough in dark mode to read as a subtle slate-mist anatomy.
const CORTEX_OPACITY = {
  dark: { living: 0.36, nodes: 0.3 },
  light: { living: 0.42, nodes: 0.34 },
} as const;
const CORTEX_THREAD_OPACITY = { dark: 0.075, light: 0.06 } as const;
const CORTEX_COLOR_DEEP = { dark: '#6c80a0', light: '#6b7280' } as const;
const CORTEX_COLOR_CREST = { dark: '#9fb5d6', light: '#9ca3af' } as const;

// Dark mode with bioluminescence OFF skips additive blending + bloom, so the
// cortical dust and neural web switch to a boosted, strictly neutral silver
// grey (no blue/cyan cast) that stays visible on Dark and Pure Black.
const CORTEX_CLEAN_OPACITY = { living: 0.60, nodes: 0.52 } as const;
const CORTEX_CLEAN_THREAD_OPACITY = 0.14;
const CORTEX_CLEAN_COLOR_DEEP = '#8b929c';
const CORTEX_CLEAN_COLOR_CREST = '#c4cad2';
const CORTEX_CLEAN_THREAD_COLOR = '#9ca3af';
const CORTEX_CLEAN_SIZE = 4.8;
const CORTEX_DEFAULT_SIZE_MAX = 4.2;
const CORTEX_CLEAN_SIZE_MAX = 6.0;
const CORTEX_THREAD_COLOR = { dark: '#8798b3', light: '#9aa1ac' } as const;

interface CortexLook {
  deep: string;
  crest: string;
  opacity: number;
  size: number;
  sizeMax: number;
  threadColor: string;
  threadOpacity: number;
}

function cortexLook(dark: boolean, bioluminescence: boolean, display: BrainDisplay): CortexLook {
  if (dark && !bioluminescence) {
    return {
      deep: CORTEX_CLEAN_COLOR_DEEP,
      crest: CORTEX_CLEAN_COLOR_CREST,
      opacity: display === 'living' ? CORTEX_CLEAN_OPACITY.living : CORTEX_CLEAN_OPACITY.nodes,
      size: CORTEX_CLEAN_SIZE,
      sizeMax: CORTEX_CLEAN_SIZE_MAX,
      threadColor: CORTEX_CLEAN_THREAD_COLOR,
      threadOpacity: CORTEX_CLEAN_THREAD_OPACITY,
    };
  }
  return {
    deep: dark ? CORTEX_COLOR_DEEP.dark : CORTEX_COLOR_DEEP.light,
    crest: dark ? CORTEX_COLOR_CREST.dark : CORTEX_COLOR_CREST.light,
    opacity: dark
      ? display === 'living'
        ? CORTEX_OPACITY.dark.living
        : CORTEX_OPACITY.dark.nodes
      : display === 'living'
        ? CORTEX_OPACITY.light.living
        : CORTEX_OPACITY.light.nodes,
    size: display === 'living' ? 4.0 : 3.6,
    sizeMax: CORTEX_DEFAULT_SIZE_MAX,
    threadColor: dark ? CORTEX_THREAD_COLOR.dark : CORTEX_THREAD_COLOR.light,
    threadOpacity: dark ? CORTEX_THREAD_OPACITY.dark : CORTEX_THREAD_OPACITY.light,
  };
}

interface BrainStateArrays {
  vis: Float32Array;
  glow: Float32Array;
  pending: Float32Array;
  halo: Float32Array;
}

function cloneStateArrays(source: BrainStateArrays): BrainStateArrays {
  return {
    vis: new Float32Array(source.vis),
    glow: new Float32Array(source.glow),
    pending: new Float32Array(source.pending),
    halo: new Float32Array(source.halo),
  };
}

const _matrix = new THREE.Matrix4();
const _color = new THREE.Color();

function clamp(value: number, min: number, max: number): number {
  return value < min ? min : value > max ? max : value;
}

function hexToRgb01(hex: string): { r: number; g: number; b: number } {
  const clean = /^#[0-9a-f]{6}$/i.test(hex) ? hex : '#38BDF8';
  return {
    r: parseInt(clean.slice(1, 3), 16) / 255,
    g: parseInt(clean.slice(3, 5), 16) / 255,
    b: parseInt(clean.slice(5, 7), 16) / 255,
  };
}

/**
 * Three's ColorManagement converts sRGB hex inputs into the linear working
 * space used by the HDR render targets. Custom shaders blend these linear
 * colors and write HDR values (> 1.0) for bloom; the final tone mapping and
 * sRGB encode happen in OutputPass (dark composer) or the shader's
 * tonemapping/colorspace chunks (direct light rendering).
 */
function rawColor(hex: string): THREE.Color {
  return new THREE.Color(hex);
}

function createEmptyPlacement(scaffold: BrainScaffold, accentColor: string): BrainNotePlacement {
  return {
    count: 0,
    ids: [],
    kinds: [],
    positions: new Float32Array(0),
    colors: new Float32Array(0),
    hdr: new Float32Array(0),
    sizes: new Float32Array(0),
    phases: new Float32Array(0),
    regions: new Uint8Array(0),
    hemispheres: new Uint8Array(0),
    domains: new Uint32Array(0),
    domainLabels: [],
    domainCount: 0,
    domainRegions: new Uint8Array(0),
    domainHemispheres: new Uint8Array(0),
    pointSize: 1,
    accentColor,
    indexById: new Map(),
    scaffold,
  };
}

function brainEndpointId(value: unknown): string {
  if (value && typeof value === 'object') {
    const record = value as { id?: unknown; title?: unknown };
    if (record.id !== undefined) return String(record.id);
    if (record.title !== undefined) return String(record.title);
  }
  return String(value ?? '');
}

function rehydrateBrainPlacement(payload: any, scaffold: BrainScaffold): BrainNotePlacement {
  const ids = (payload?.ids ?? []) as string[];
  const indexById = new Map<string, number>();
  for (let i = 0; i < ids.length; i += 1) indexById.set(ids[i], i);
  return {
    count: Number(payload?.count ?? ids.length),
    ids,
    kinds: payload?.kinds ?? [],
    positions: payload?.positions as Float32Array,
    colors: payload?.colors as Float32Array,
    hdr: payload?.hdr as Float32Array,
    sizes: payload?.sizes as Float32Array,
    phases: payload?.phases as Float32Array,
    regions: payload?.regions as Uint8Array,
    hemispheres: payload?.hemispheres as Uint8Array,
    domains: payload?.domains as Uint32Array,
    domainLabels: payload?.domainLabels ?? [],
    domainCount: Number(payload?.domainCount ?? 0),
    domainRegions: payload?.domainRegions as Uint8Array,
    domainHemispheres: payload?.domainHemispheres as Uint8Array,
    pointSize: Number(payload?.pointSize ?? 1),
    accentColor: String(payload?.accentColor ?? '#38BDF8'),
    indexById,
    scaffold,
  };
}

function clearGroup(group: THREE.Group): void {
  for (let i = group.children.length - 1; i >= 0; i -= 1) {
    const child = group.children[i];
    group.remove(child);
    const renderable = child as unknown as {
      geometry?: { dispose?: () => void };
      material?: { dispose?: () => void } | Array<{ dispose?: () => void }>;
    };
    renderable.geometry?.dispose?.();
    const material = renderable.material;
    if (Array.isArray(material)) material.forEach((entry) => entry.dispose?.());
    else material?.dispose?.();
  }
}

// ---------------------------------------------------------------------------
// GLSL — dormant cortical scaffold (soft gyri/sulci shaded particle shell)
// ---------------------------------------------------------------------------

const CORTEX_VERTEX = /* glsl */ `
uniform float uTime;
uniform float uPixelRatio;
uniform float uSize;
uniform float uSizeMax;
uniform float uRefDist;
uniform float uDepthFloor;
attribute vec3 aNormal;
attribute float aFolding;
attribute float aScale;
attribute float aRandom;
varying float vShade;
varying float vFolding;
varying float vDepthFade;
varying float vTwinkle;
void main() {
  // organic shimmer / breathing; frozen when prefers-reduced-motion stops uTime
  float phase = uTime * 0.8 + aRandom * 6.2831853;
  float breathe = 1.0 + 0.06 * sin(phase);
  vec3 drifted = position + aNormal * (0.0045 * sin(phase));
  vec4 mv = modelViewMatrix * vec4(drifted, 1.0);
  float dist = max(0.6, -mv.z);
  // tiny crisp screen dots: 1.5px..uSizeMax
  float screenSize = clamp(uSize * aScale * breathe * (uRefDist / dist), 1.5, uSizeMax);
  gl_PointSize = screenSize * uPixelRatio;
  vec3 n = normalize(normalMatrix * aNormal);
  vec3 viewDir = normalize(-mv.xyz);
  float facing = dot(n, viewDir);
  vShade = 0.46 + 0.54 * smoothstep(0.0, 0.85, abs(facing));
  // Front-facing cortex dominates; the far hemisphere recedes so inner
  // structures (cerebellum, brainstem) never bleed through as a flat overlay.
  vDepthFade = mix(uDepthFloor, 1.0, smoothstep(-0.25, 0.45, facing));
  vFolding = aFolding;
  vTwinkle = 0.72 + 0.28 * sin(phase);
  gl_Position = projectionMatrix * mv;
}
`;

const CORTEX_FRAGMENT = /* glsl */ `
uniform vec3 uColorDeep;
uniform vec3 uColorCrest;
uniform float uOpacity;
varying float vShade;
varying float vFolding;
varying float vDepthFade;
varying float vTwinkle;
void main() {
  vec2 c = (gl_PointCoord - 0.5) * 2.0;
  float d = length(c);
  if (d > 1.0) discard;
  // Pinpoint glowing dust: hot core + soft aura; dense folds stack into a
  // delicate, faded cortical mist instead of competing with real nodes.
  float core = exp(-d * d * 14.0);
  float aura = pow(max(1.0 - d, 0.0), 3.0) * 0.35;
  float intensity = (core + aura) * vTwinkle;
  vec3 col = mix(uColorDeep, uColorCrest, clamp(vFolding * 0.7 + vShade * 0.3, 0.0, 1.0));
  col *= 0.55 + 0.45 * vShade;
  float alpha = intensity * vDepthFade * uOpacity;
  if (alpha < 0.004) discard;
  gl_FragColor = vec4(col, clamp(alpha, 0.0, 1.0));
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

// ---------------------------------------------------------------------------
// GLSL — living note neurons (domain colors, breathing glow, halo, trace states)
// ---------------------------------------------------------------------------

const LIVING_VERTEX = /* glsl */ `
uniform float uTime;
uniform float uPixelRatio;
uniform float uRefDist;
uniform float uPointScale;
attribute vec3 aColor;
attribute float aHdr;
attribute float aSize;
attribute float aPhase;
attribute float aIndex;
attribute float aHover;
attribute vec4 aState;
varying vec3 vColor;
varying float vHdr;
varying float vVisibility;
varying float vGlow;
varying float vPending;
varying float vHalo;
varying float vTwinkle;
void main() {
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  float dist = max(0.5, -mv.z);
  float hover = aHover;
  float breathe = 0.9 + 0.1 * sin(uTime * 1.15 + aPhase);
  float boost = aState.y + hover * 0.55;
  float halo = max(aState.w, hover * 0.6);
  float size = aSize * uPointScale * uPixelRatio * (uRefDist / dist) * (0.92 + 0.18 * breathe + boost * 0.42 + halo * 0.35);
  gl_PointSize = clamp(size, 1.5, 26.0 * max(1.0, uPointScale));
  vColor = aColor;
  vHdr = aHdr;
  vVisibility = aState.x;
  vGlow = boost;
  vPending = aState.z;
  vHalo = halo;
  vTwinkle = 0.78 + 0.22 * sin(uTime * 2.1 + aPhase * 1.7);
  gl_Position = projectionMatrix * mv;
}
`;

const LIVING_FRAGMENT = /* glsl */ `
uniform float uTime;
uniform float uOpacity;
uniform float uHdrScale;
uniform float uWhiteHot;
uniform float uEnergyScale;
uniform float uHdrPeak;
uniform vec3 uAccentLight;
varying vec3 vColor;
varying float vHdr;
varying float vVisibility;
varying float vGlow;
varying float vPending;
varying float vHalo;
varying float vTwinkle;
void main() {
  vec2 c = (gl_PointCoord - 0.5) * 2.0;
  float d = length(c);
  if (d > 1.0) discard;
  float core = smoothstep(0.62, 0.05, d);
  float glow = pow(max(0.0, 1.0 - d), 2.0);
  float ring = smoothstep(0.085, 0.0, abs(d - (0.66 + 0.03 * sin(uTime * 2.4)))) * step(0.02, vHalo);
  // Real vault nodes are the only HDR-bright stars: boost the linear domain
  // color (notes > 1.25, folder/topic hubs higher) and add a white-hot core.
  vec3 base = pow(max(vColor, vec3(0.0)), vec3(2.2)) * vHdr * uHdrScale;
  vec3 hot = uAccentLight * mix(1.15, 1.7, uWhiteHot);
  vec3 col = mix(base, hot, clamp(vGlow * 0.62, 0.0, 0.9));
  col = mix(col, vec3(1.0, 0.74, 0.26) * mix(1.0, 1.5, uWhiteHot), clamp(vPending, 0.0, 1.0) * 0.75);
  col *= 0.86 + vGlow * 0.42 + vHalo * 0.2;
  col += vec3(1.0) * pow(core, 3.0) * (0.25 + vGlow * 0.45) * uHdrScale;
  // Neutral warm-white core: never shifts coral/rose/amber/emerald/purple
  // accents toward cyan/blue when the center saturates.
  col = mix(col, vec3(1.55, 1.55, 1.55) * uHdrScale, clamp(core * 0.65, 0.0, 1.0) * uWhiteHot);
  // Density-compensated energy keeps 1,000,000-note vaults from washing out
  // into a white cloud; the hard ceiling bounds every fragment's HDR output.
  col *= uEnergyScale;
  col = min(col, vec3(uHdrPeak));
  float alpha = core * 0.92 + glow * (0.42 + vGlow * 0.4) * vTwinkle;
  alpha += ring * vHalo * 0.5;
  alpha *= vVisibility * uOpacity;
  if (alpha < 0.008) discard;
  gl_FragColor = vec4(col, clamp(alpha, 0.0, 1.0));
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

// ---------------------------------------------------------------------------
// GLSL — white-matter fiber tracts + travelling synaptic packets
// ---------------------------------------------------------------------------

// Screen-space quad ribbon shader: WebGL2 clamps gl.lineWidth to 1px on
// Windows/ANGLE and macOS/Metal, so link thickness is expanded in clip space.
const TRACT_VERTEX = /* glsl */ `
uniform float uLineWidthPx;
uniform vec2 uResolution;
attribute vec3 aTangent;
attribute float aSide;
attribute float aProgress;
attribute float aPhase;
attribute float aIntensity;
attribute vec3 aColor;
varying float vSide;
varying float vProgress;
varying float vPhase;
varying float vIntensity;
varying vec3 vColor;
void main() {
  vSide = aSide;
  vProgress = aProgress;
  vPhase = aPhase;
  vIntensity = aIntensity;
  vColor = aColor;
  vec4 clipCurr = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
  vec4 clipNext = projectionMatrix * modelViewMatrix * vec4(position + aTangent * 0.05, 1.0);
  float wCurr = abs(clipCurr.w) < 1e-5 ? 1e-5 : clipCurr.w;
  float wNext = abs(clipNext.w) < 1e-5 ? 1e-5 : clipNext.w;
  vec2 ndcDir = (clipNext.xy / wNext - clipCurr.xy / wCurr) * uResolution;
  float dirLen = length(ndcDir);
  vec2 dir = dirLen > 1e-5 ? ndcDir / dirLen : vec2(1.0, 0.0);
  vec2 perp = vec2(-dir.y, dir.x);
  // Priority/focused tracts render proportionally thicker.
  float widthMul = 1.0 + 0.45 * clamp(aIntensity, 0.0, 1.0);
  vec2 offset = (perp * aSide * (uLineWidthPx * 0.5) / max(uResolution, vec2(1.0))) * widthMul;
  clipCurr.xy += offset * clipCurr.w * 2.0;
  gl_Position = clipCurr;
}
`;

const TRACT_FRAGMENT = /* glsl */ `
uniform float uTime;
uniform float uSpeed;
uniform float uBaseAlpha;
uniform float uPulseBoost;
uniform float uContrast;
uniform float uOpacity;
uniform float uFiberMix;
uniform vec3 uFiberColor;
varying float vSide;
varying float vProgress;
varying float vPhase;
varying float vIntensity;
varying vec3 vColor;
void main() {
  // Smooth antialiased ribbon edges for both thin and thick lines.
  float edge = smoothstep(1.0, 0.35, abs(vSide));
  if (edge <= 0.002) discard;
  float inten = pow(max(vIntensity, 0.001), uContrast);
  float head = fract(uTime * uSpeed + vPhase);
  float delta = vProgress - head;
  delta -= floor(delta + 0.5);
  float band = exp(-(delta * delta) / 0.005);
  float trailDelta = delta + 0.12;
  float trail = exp(-(trailDelta * trailDelta) / 0.012) * 0.3;
  float pulse = (band + trail) * inten * uPulseBoost;
  vec3 colBase = pow(max(vColor, vec3(0.0)), vec3(2.2));
  vec3 col = mix(colBase * 1.35, uFiberColor * 1.25, uFiberMix);
  col = mix(col, vec3(1.55, 1.55, 1.55), clamp(band * inten * 0.55, 0.0, 0.6));
  float alpha = (uBaseAlpha * inten + pulse) * uOpacity * edge;
  if (alpha < 0.004) discard;
  gl_FragColor = vec4(col, clamp(alpha, 0.0, 1.0));
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

// Lit-sphere impostor for >100,000-note "nodes" mode (one camera-facing point
// per note instead of 60M+ sphere triangles).
const NODE_IMPOSTOR_VERTEX = /* glsl */ `
uniform float uPixelRatio;
uniform float uViewportHeight;
uniform float uTanHalfFov;
uniform float uPointScale;
uniform float uTime;
attribute vec3 aColor;
attribute float aHdr;
attribute float aSize;
attribute float aPhase;
attribute float aHover;
attribute vec4 aState;
varying vec3 vColor;
varying float vHdr;
varying float vVisibility;
varying float vGlow;
varying float vHover;
void main() {
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  float dist = max(0.5, -mv.z);
  float hover = aHover;
  float radius = max(0.0008, aSize * 0.0022 * uPointScale * (0.9 + 0.08 * sin(uTime * 0.9 + aPhase)));
  float diameterPx = (radius * uViewportHeight) / (dist * uTanHalfFov);
  gl_PointSize = clamp(diameterPx, 1.5, 512.0 * max(1.0, uPointScale));
  vColor = aColor;
  vHdr = aHdr;
  vVisibility = aState.x;
  vGlow = aState.y + hover * 0.6;
  vHover = hover;
  gl_Position = projectionMatrix * mv;
}
`;

const NODE_IMPOSTOR_FRAGMENT = /* glsl */ `
uniform float uTime;
uniform float uOpacity;
uniform float uHdrScale;
uniform float uHdrPeak;
uniform float uWhiteHot;
uniform vec3 uAccentLight;
varying vec3 vColor;
varying float vHdr;
varying float vVisibility;
varying float vGlow;
varying float vHover;
void main() {
  vec2 c = (gl_PointCoord - 0.5) * 2.0;
  float r2 = dot(c, c);
  if (r2 > 1.0) discard;
  vec3 normal = vec3(c.x, -c.y, sqrt(max(0.0, 1.0 - r2)));
  float diffuse = max(0.0, dot(normal, normalize(vec3(0.35, 0.55, 0.75))));
  float rim = pow(1.0 - normal.z, 2.2);
  vec3 base = pow(max(vColor, vec3(0.0)), vec3(2.2)) * vHdr * uHdrScale;
  vec3 hot = uAccentLight * mix(1.05, 1.55, uWhiteHot);
  vec3 col = mix(base, hot, clamp(vGlow * 0.55, 0.0, 0.85));
  col *= 0.45 + diffuse * 0.72 + rim * 0.28;
  col += vec3(1.0) * rim * 0.16 * uHdrScale;
  col = min(col, vec3(uHdrPeak));
  float alpha = smoothstep(1.0, 0.82, sqrt(r2)) * vVisibility * uOpacity;
  if (alpha < 0.008) discard;
  gl_FragColor = vec4(col, clamp(alpha, 0.0, 1.0));
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

const PULSE_VERTEX = /* glsl */ `
uniform float uTime;
uniform float uPixelRatio;
uniform float uRefDist;
uniform float uPulseSize;
uniform float uPulseScale;
uniform float uSpeed;
attribute vec3 aControl;
attribute vec3 aEnd;
attribute float aPhase;
attribute vec3 aColor;
attribute float aIntensity;
varying vec3 vColor;
varying float vIntensity;
void main() {
  float t = fract(uTime * uSpeed + aPhase);
  vec3 p = mix(mix(position, aControl, t), mix(aControl, aEnd, t), t);
  vec4 mv = modelViewMatrix * vec4(p, 1.0);
  float dist = max(0.5, -mv.z);
  gl_PointSize = clamp(uPulseSize * uPulseScale * uPixelRatio * (uRefDist / dist) * (0.7 + aIntensity * 0.65), 2.0, 30.0 * max(1.0, uPulseScale));
  vColor = aColor;
  vIntensity = aIntensity;
  gl_Position = projectionMatrix * mv;
}
`;

const PULSE_FRAGMENT = /* glsl */ `
uniform float uOpacity;
varying vec3 vColor;
varying float vIntensity;
void main() {
  vec2 c = (gl_PointCoord - 0.5) * 2.0;
  float d = length(c);
  if (d > 1.0) discard;
  float core = smoothstep(0.55, 0.0, d);
  float halo = pow(max(0.0, 1.0 - d), 2.2);
  vec3 base = pow(max(vColor, vec3(0.0)), vec3(2.2)) * 1.8;
  vec3 col = mix(base, vec3(1.55, 1.55, 1.55), 0.55) + vec3(1.0) * core * 0.6;
  float alpha = (core + halo * 0.55) * clamp(vIntensity, 0.0, 1.4) * uOpacity;
  if (alpha < 0.006) discard;
  gl_FragColor = vec4(col, clamp(alpha, 0.0, 1.0));
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

export const GraphBrain3D: React.FC<GraphBrain3DProps> = ({
  graphData,
  activeNote,
  onSelectNoteByTitle,
  toolbarExtra,
  onClose,
  autoRotateOnLoad = false,
  autoRotateSpeed = 0.67,
  nodeColor = '#38BDF8',
  accentColor = '#38BDF8',
  themeStyle = 'industrial',
  themeMode = 'dark',
  darkVariant = 'default',
  bioluminescence = true,
  focus = null,
  pinnedFocusId = null,
  onHoverFocus,
  onClearFocus,
  onClearTrace,
  focusOverlay,
  traceGlow,
  traceRunning = false,
  backdrop = null,
  brainDisplay = 'living',
  brainNodeSize = 1,
  buildNodeContextMenu,
  buildEmptyContextMenu,
  binary = null,
}) => {
  const normalizedBrainNodeSize = clampBrainNodeSize(brainNodeSize);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const sceneRef = useRef<THREE.Scene | null>(null);
  const cameraRef = useRef<THREE.PerspectiveCamera | null>(null);
  const rendererRef = useRef<THREE.WebGLRenderer | null>(null);
  const composerRef = useRef<EffectComposer | null>(null);
  const bloomPassRef = useRef<UnrealBloomPass | null>(null);
  const bloomFailedRef = useRef(false);
  const controlsRef = useRef<OrbitControls | null>(null);
  const contentGroupRef = useRef<THREE.Group | null>(null);
  const tractGroupRef = useRef<THREE.Group | null>(null);
  const cortexMaterialRef = useRef<THREE.ShaderMaterial | null>(null);
  const threadMaterialRef = useRef<THREE.LineBasicMaterial | null>(null);
  const livingMaterialRef = useRef<THREE.ShaderMaterial | null>(null);
  const tractMaterialRef = useRef<THREE.ShaderMaterial | null>(null);
  const pulseMaterialRef = useRef<THREE.ShaderMaterial | null>(null);
  const nodeImpostorMaterialRef = useRef<THREE.ShaderMaterial | null>(null);
  const spatialGridRef = useRef<BrainSpatialGrid | null>(null);
  const pixelRatioRef = useRef(1);
  const viewportPxRef = useRef({ width: 0, height: 0 });
  const brainNodeSizeRef = useRef(normalizedBrainNodeSize);
  brainNodeSizeRef.current = normalizedBrainNodeSize;
  // Large-graph worker state (>5,000 nodes): placements/tracts compute off the
  // UI thread with zero-copy Float32Array buffer transfers.
  const [workerFailed, setWorkerFailed] = useState(false);
  const useWorkerLayout =
    !binary && typeof Worker !== 'undefined' && graphData.nodes.length > BRAIN_WORKER_THRESHOLD && !workerFailed;
  // Above this size a layout on the main thread would freeze the app, so a
  // worker failure is reported instead of being worked around.
  const tooLargeForMainThread = graphData.nodes.length > BRAIN_BINARY_NOTE_THRESHOLD;
  const workerRef = useRef<Worker | null>(null);
  const workerPendingRef = useRef<
    Map<number, { resolve: (value: any) => void; reject: (reason: any) => void }>
  >(new Map());
  const workerRequestIdRef = useRef(0);
  const workerLayoutCounterRef = useRef(0);
  const [workerLayoutId, setWorkerLayoutId] = useState(0);
  const [asyncPlacement, setAsyncPlacement] = useState<BrainNotePlacement | null>(null);
  const workerRequest = useCallback((message: Record<string, unknown>): Promise<any> => {
    const worker = workerRef.current;
    if (!worker) return Promise.reject(new Error('Brain worker unavailable'));
    const id = ++workerRequestIdRef.current;
    return new Promise((resolve, reject) => {
      workerPendingRef.current.set(id, { resolve, reject });
      worker.postMessage({ ...message, id });
    });
  }, []);
  const bioluminescenceRef = useRef(bioluminescence);
  bioluminescenceRef.current = bioluminescence;
  const noteInstancesRef = useRef<THREE.InstancedMesh | null>(null);
  const noteStateAttrRef = useRef<StateAttribute | null>(null);
  const noteHoverAttrRef = useRef<StateAttribute | null>(null);
  const instanceBaseColorsRef = useRef<Float32Array | null>(null);
  const instanceBaseHdrRef = useRef<Float32Array | null>(null);
  const instanceBaseRadiiRef = useRef<Float32Array | null>(null);
  const placementRef = useRef<BrainNotePlacement | null>(null);
  const nodesByIndexRef = useRef<Array<GraphNode | undefined>>([]);
  /** Current smoothed aState arrays (lerped toward the active target). */
  const stateArraysRef = useRef<BrainStateArrays | null>(null);
  /** Target state without trace glow; trace targets blend over it by traceFade. */
  const baseTargetsRef = useRef<BrainStateArrays | null>(null);
  const traceTargetsRef = useRef<BrainStateArrays | null>(null);
  const statePlacementRef = useRef<BrainNotePlacement | null>(null);
  const stateAnimatingRef = useRef(false);
  const lastTraceGlowRef = useRef<TraceGlow | null>(null);
  const traceFadeRef = useRef(0);
  /** Per-node eased hover weight (shared with the living shader aHover attribute). */
  const hoverWeightsRef = useRef<Float32Array | null>(null);
  const hoverAnimIndicesRef = useRef<Set<number>>(new Set());
  const highlightScalarsRef = useRef({
    cortexFactor: 1,
    tractContrast: 1,
    tractPulse: 0.9,
    pulseOpacity: 0.9,
  });
  const highlightTargetsRef = useRef({
    cortexFactor: 1,
    tractContrast: 1,
    tractPulse: 0.9,
    pulseOpacity: 0.9,
  });
  const hoveredIndexRef = useRef(-1);
  const suppressedHubRef = useRef<string | null>(null);
  const resetAnimRef = useRef<{
    start: number;
    duration: number;
    fromPos: THREE.Vector3;
    fromTarget: THREE.Vector3;
  } | null>(null);
  const sizeRef = useRef({ width: 0, height: 0 });
  const pickAtRef = useRef<((clientX: number, clientY: number) => number) | null>(null);
  const lookupNodeRef = useRef<((index: number) => Promise<GraphNode | undefined>) | null>(null);
  const pendingMenuRef = useRef<(() => void) | null>(null);
  useEffect(() => () => pendingMenuRef.current?.(), []);
  const lastTooltipKeyRef = useRef('');
  const shaderTimeRef = useRef(0);
  const ambientRef = useRef<AmbientHandle | null>(null);
  /** Anything that changes the picture outside a frame asks for one here. */
  const invalidate = useCallback(() => ambientRef.current?.invalidate(), []);
  const backdropRef = useRef<GraphBackdrop3D | null>(null);
  const traceRunningRef = useRef(traceRunning);
  traceRunningRef.current = traceRunning;

  const prefersReducedMotion = usePrefersReducedMotion();
  const reduceMotionRef = useRef(prefersReducedMotion);
  reduceMotionRef.current = prefersReducedMotion;

  const [webglFailed, setWebglFailed] = useState(false);
  const [autoRotate, setAutoRotate] = useState(autoRotateOnLoad && !prefersReducedMotion);
  const autoRotateRef = useRef(autoRotate);
  autoRotateRef.current = autoRotate && !prefersReducedMotion;
  const [tooltip, setTooltip] = useState<TooltipState | null>(null);

  const onSelectNoteByTitleRef = useRef(onSelectNoteByTitle);
  onSelectNoteByTitleRef.current = onSelectNoteByTitle;
  const onHoverFocusRef = useRef(onHoverFocus);
  onHoverFocusRef.current = onHoverFocus;
  const onClearFocusRef = useRef(onClearFocus);
  onClearFocusRef.current = onClearFocus;
  const onClearTraceRef = useRef(onClearTrace);
  onClearTraceRef.current = onClearTrace;
  const pinnedFocusIdRef = useRef(pinnedFocusId);
  pinnedFocusIdRef.current = pinnedFocusId;
  const brainDisplayRef = useRef(brainDisplay);
  brainDisplayRef.current = brainDisplay;

  const activeTitleLower = (activeNote?.title ?? '').toLowerCase();
  const activeTitleRef = useRef(activeTitleLower);
  activeTitleRef.current = activeTitleLower;

  const isDark = themeMode === 'dark';
  const isGlass = themeStyle === 'gloss';
  const darkModeRef = useRef(isDark);
  darkModeRef.current = isDark;
  // Deep-void scene background in Dark modes, light paper in Light mode.
  const bgHex = isDark
    ? darkVariant === 'pure-black'
      ? '#000000'
      : '#030408'
    : isGlass
      ? '#eef0f3'
      : '#EDEDF0';
  // Brain notes, note-to-note tracts and trace pulses follow the user's accent
  // color unless Graph node color was explicitly customized away from the
  // legacy sky default.
  const LEGACY_NODE_COLOR = '#38bdf8';
  const normalizedNodeColor = normalizeAccent(nodeColor).toLowerCase();
  const accent = normalizedNodeColor === LEGACY_NODE_COLOR
    ? normalizeAccent(accentColor)
    : normalizedNodeColor;
  const accentLightHex = mixHex(accent, '#ffffff', 0.35);
  const bgRgbRef = useRef({ r: 0, g: 0, b: 0 });
  bgRgbRef.current = hexToRgb01(bgHex);
  const accentLightRef = useRef({ r: 0, g: 0, b: 0 });
  accentLightRef.current = hexToRgb01(accentLightHex);
  const bgHexRef = useRef(bgHex);
  bgHexRef.current = bgHex;

  const scaffold = useMemo<BrainScaffold>(() => generateBrainScaffold(), []);
  const binaryBrain = useBinaryBrain(binary, accent, scaffold);
  const isBinary = !!binary;
  const effectiveTraceGlow = isBinary ? binaryBrain.trace?.glow ?? null : traceGlow ?? null;
  const traceGlowRef = useRef<TraceGlow | null>(effectiveTraceGlow);
  traceGlowRef.current = effectiveTraceGlow;
  const binaryRef = useRef<typeof binaryBrain | null>(null);
  binaryRef.current = isBinary ? binaryBrain : null;
  const emptyPlacement = useMemo<BrainNotePlacement>(
    () => createEmptyPlacement(scaffold, accent),
    [scaffold, accent],
  );
  const syncPlacement = useMemo<BrainNotePlacement | null>(
    () =>
      isBinary || useWorkerLayout || tooLargeForMainThread
        ? null
        : placeNotesInBrain(graphData.nodes, graphData.links, { nodeColor: accent, scaffold }),
    [isBinary, useWorkerLayout, tooLargeForMainThread, graphData, accent, scaffold],
  );
  const placement = isBinary
    ? binaryBrain.placement ?? emptyPlacement
    : syncPlacement ?? asyncPlacement ?? emptyPlacement;
  const layoutError = isBinary
    ? binaryBrain.error
    : tooLargeForMainThread && !useWorkerLayout
      ? 'The layout worker failed.'
      : null;
  const retryLayout = isBinary ? binaryBrain.retry : () => setWorkerFailed(false);

  // Large-graph worker lifecycle + layout request (>5,000 nodes only).
  useEffect(() => {
    if (!useWorkerLayout || typeof Worker === 'undefined') return;
    let worker: Worker;
    try {
      worker = new Worker(new URL('./brainWorker.ts', import.meta.url), { type: 'module' });
    } catch (error) {
      console.warn('[brain] Worker unavailable.', error);
      setWorkerFailed(true);
      return;
    }
    workerRef.current = worker;
    worker.onmessage = (event: MessageEvent) => {
      const data = event.data as { id?: number; ok?: boolean; error?: string } | null;
      if (!data || typeof data.id !== 'number') return;
      const pending = workerPendingRef.current.get(data.id);
      if (!pending) return;
      workerPendingRef.current.delete(data.id);
      if (data.ok) pending.resolve(data);
      else pending.reject(new Error(data.error || 'Brain worker request failed'));
    };
    worker.onerror = (event: ErrorEvent) => {
      console.warn('[brain] Worker error.', event.message);
      setWorkerFailed(true);
      for (const pending of workerPendingRef.current.values()) {
        pending.reject(new Error(event.message || 'Brain worker error'));
      }
      workerPendingRef.current.clear();
    };
    return () => {
      for (const pending of workerPendingRef.current.values()) {
        pending.reject(new Error('Brain worker disposed'));
      }
      workerPendingRef.current.clear();
      worker.terminate();
      workerRef.current = null;
      setWorkerLayoutId(0);
    };
  }, [useWorkerLayout]);

  useEffect(() => {
    if (!useWorkerLayout) {
      setAsyncPlacement(null);
      setWorkerLayoutId(0);
      return;
    }
    if (!workerRef.current) return;
    let cancelled = false;
    const layoutId = ++workerLayoutCounterRef.current;
    setAsyncPlacement(null);
    setWorkerLayoutId(0);
    const nodes = graphData.nodes.map((node) => ({
      id: node.id,
      title: node.title,
      kind: node.kind,
      folderPath: node.folderPath,
      tag: node.tag,
      linksCount: node.linksCount,
      exists: node.exists,
    }));
    const links = graphData.links.map((link) => ({
      source: brainEndpointId(link.source),
      target: brainEndpointId(link.target),
      kind: link.kind,
    }));
    workerRequest({ op: 'layout', layoutId, nodes, links, nodeColor: accent })
      .then((result) => {
        if (cancelled) return;
        setAsyncPlacement(rehydrateBrainPlacement(result.placement, scaffold));
        setWorkerLayoutId(Number(result.layoutId ?? layoutId));
      })
      .catch((error) => {
        if (cancelled) return;
        console.warn('[brain] Worker layout failed.', error);
        setWorkerFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [useWorkerLayout, graphData, accent, scaffold, workerRequest]);

  const exposure = useMemo(
    () => computeBrainExposure(placement.count, bioluminescence),
    [placement.count, bioluminescence],
  );
  const exposureRef = useRef(exposure);
  exposureRef.current = exposure;

  // Keep the placement ref fresh for callbacks that run outside effects.
  placementRef.current = placement;

  const projectVecRef = useRef(new THREE.Vector3());
  const projectPlacementIndex = useCallback((index: number): { x: number; y: number } | null => {
    const p = placementRef.current;
    const camera = cameraRef.current;
    if (!p || index < 0 || index >= p.count || !camera) return null;
    const { width, height } = sizeRef.current;
    if (width < 1 || height < 1) return null;
    const v = projectVecRef.current
      .set(p.positions[index * 3], p.positions[index * 3 + 1], p.positions[index * 3 + 2])
      .project(camera);
    if (!Number.isFinite(v.x) || !Number.isFinite(v.y)) return null;
    return { x: (v.x + 1) * 0.5 * width, y: (1 - v.y) * 0.5 * height };
  }, []);

  const writeInstance = useCallback((index: number) => {
    const mesh = noteInstancesRef.current;
    const baseColors = instanceBaseColorsRef.current;
    const radii = instanceBaseRadiiRef.current;
    const positions = placementRef.current?.positions;
    const states = stateArraysRef.current;
    if (!mesh || !baseColors || !radii || !positions || !states || index < 0 || index >= mesh.count) {
      return;
    }
    const vis = states.vis[index] ?? 1;
    const hover = hoverWeightsRef.current?.[index] ?? 0;
    const glow = (states.glow[index] ?? 0) + hover * 0.6;
    const pending = Math.min(1, states.pending[index] ?? 0);
    const radius =
      radii[index] *
      brainNodeSizeRef.current *
      (1 + glow * 0.4 + hover * 0.35) *
      (0.72 + 0.28 * vis);
    _matrix.makeScale(radius, radius, radius);
    _matrix.setPosition(positions[index * 3], positions[index * 3 + 1], positions[index * 3 + 2]);
    mesh.setMatrixAt(index, _matrix);

    const bg = bgRgbRef.current;
    const acc = accentLightRef.current;
    let r = baseColors[index * 3];
    let g = baseColors[index * 3 + 1];
    let b = baseColors[index * 3 + 2];
    const mix = Math.min(1, glow * 0.6);
    r += (acc.r - r) * mix;
    g += (acc.g - g) * mix;
    b += (acc.b - b) * mix;
    const pv = pending * 0.75;
    r += (1 - r) * pv;
    g += (0.74 - g) * pv;
    b += (0.26 - b) * pv;
    const bright = 0.92 + glow * 0.32;
    r = Math.min(1, r * bright);
    g = Math.min(1, g * bright);
    b = Math.min(1, b * bright);
    const fade = 1 - vis;
    r += (bg.r - r) * fade;
    g += (bg.g - g) * fade;
    b += (bg.b - b) * fade;
    // Placement colors are sRGB base components; convert into the linear
    // working space, then push into HDR (> 1.0) so the nodes catch bloom.
    _color.setRGB(r, g, b, THREE.SRGBColorSpace);
    const hdrBoost = instanceBaseHdrRef.current?.[index] ?? 1.4;
    const exposureNow = exposureRef.current;
    _color.multiplyScalar(
      hdrBoost * (darkModeRef.current ? 1 : 0.32) * exposureNow.energyScale,
    );
    _color.r = Math.min(_color.r, exposureNow.hdrPeak);
    _color.g = Math.min(_color.g, exposureNow.hdrPeak);
    _color.b = Math.min(_color.b, exposureNow.hdrPeak);
    mesh.setColorAt(index, _color);
  }, []);

  const applyInstanceAt = useCallback(
    (index: number) => {
      const mesh = noteInstancesRef.current;
      if (!mesh || index < 0 || index >= mesh.count) return;
      writeInstance(index);
      mesh.instanceMatrix.needsUpdate = true;
      if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
    },
    [writeInstance],
  );

  // ── Engine lifecycle (renderer, camera, controls, pointer picking, RAF) ────
  useEffect(() => {
    const host = hostRef.current;
    const container = containerRef.current;
    if (!host || !container) return;

    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({
        antialias: true,
        alpha: true,
        powerPreference: 'high-performance',
      });
    } catch {
      // Headless / WebGL-unavailable environments get the clean empty fallback.
      setWebglFailed(true);
      return;
    }

    const pixelRatio = Math.min(window.devicePixelRatio || 1, 1.5);
    pixelRatioRef.current = pixelRatio;
    renderer.setPixelRatio(pixelRatio);
    renderer.setClearColor(bgHexRef.current, 1);
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = exposureRef.current.toneMappingExposure;
    const canvas = renderer.domElement;
    canvas.style.width = '100%';
    canvas.style.height = '100%';
    canvas.style.display = 'block';
    canvas.style.touchAction = 'none';
    canvas.style.cursor = 'grab';
    canvas.setAttribute('aria-hidden', 'true');
    host.appendChild(canvas);

    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(CAMERA_FOV, 1, 0.05, 100);
    camera.position.copy(HOME_POSITION);
    camera.lookAt(HOME_TARGET);

    const controls = new OrbitControls(camera, canvas);
    controls.enableDamping = true;
    controls.dampingFactor = 0.08;
    controls.rotateSpeed = 0.62;
    controls.zoomSpeed = 0.85;
    controls.panSpeed = 0.7;
    controls.minDistance = 1.6;
    controls.maxDistance = 9.5;
    controls.target.copy(HOME_TARGET);
    controls.update();

    const contentGroup = new THREE.Group();
    const tractGroup = new THREE.Group();
    scene.add(tractGroup);
    scene.add(contentGroup);

    sceneRef.current = scene;
    cameraRef.current = camera;
    rendererRef.current = renderer;
    controlsRef.current = controls;
    contentGroupRef.current = contentGroup;
    tractGroupRef.current = tractGroup;

    // HDR bloom pipeline (Dark modes): RenderPass → UnrealBloomPass → OutputPass
    // (ACES tone mapping + sRGB). Falls back to direct rendering in Light mode
    // or when half-float render targets are unavailable (software WebGL).
    bloomFailedRef.current = false;
    composerRef.current = null;
    bloomPassRef.current = null;
    try {
      const gl = renderer.getContext();
      const canRenderHalfFloat = !!(
        gl.getExtension('EXT_color_buffer_float') ||
        gl.getExtension('EXT_color_buffer_half_float')
      );
      if (canRenderHalfFloat) {
        const initialExposure = exposureRef.current;
        const composer = new EffectComposer(renderer);
        composer.addPass(new RenderPass(scene, camera));
        const bloomPass = new UnrealBloomPass(
          new THREE.Vector2(1, 1),
          initialExposure.bloomStrength,
          initialExposure.bloomRadius,
          initialExposure.bloomThreshold,
        );
        composer.addPass(bloomPass);
        composer.addPass(new OutputPass());
        composerRef.current = composer;
        bloomPassRef.current = bloomPass;
      }
    } catch (error) {
      composerRef.current = null;
      bloomPassRef.current = null;
      bloomFailedRef.current = true;
      console.warn('[brain] HDR bloom unavailable; rendering directly.', error);
    }

    // The brain sits in the middle of the view, so the light is softened there.
    const sky = new GraphBackdrop3D(invalidate, true);
    backdropRef.current = sky;
    scene.add(sky.group);

    const applySize = (width: number, height: number) => {
      sky.setSize(width, height);
      const w = Math.max(1, Math.round(width));
      const h = Math.max(1, Math.round(height));
      renderer.setSize(w, h, false);
      const composer = composerRef.current;
      if (composer && !bloomFailedRef.current) {
        try {
          composer.setSize(w, h);
        } catch (error) {
          bloomFailedRef.current = true;
          composerRef.current = null;
          console.warn('[brain] Bloom resize failed; falling back to direct rendering.', error);
        }
      }
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      sizeRef.current = { width: w, height: h };
      viewportPxRef.current = { width: w * pixelRatio, height: h * pixelRatio };
      const tractMat = tractMaterialRef.current;
      if (tractMat) {
        tractMat.uniforms.uResolution.value.set(w * pixelRatio, h * pixelRatio);
      }
      const impostorMat = nodeImpostorMaterialRef.current;
      if (impostorMat) {
        impostorMat.uniforms.uViewportHeight.value = h * pixelRatio;
      }
    };
    const initialRect = container.getBoundingClientRect();
    applySize(
      initialRect.width || container.clientWidth || 800,
      initialRect.height || container.clientHeight || 600,
    );
    const resizeObserver = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const { width, height } = entry.contentRect;
      if (width > 0 && height > 0) {
        applySize(width, height);
        invalidate();
      }
    });
    resizeObserver.observe(container);

    const pickVec = new THREE.Vector3();
    const pickAt = (clientX: number, clientY: number): number => {
      const p = placementRef.current;
      const cam = cameraRef.current;
      if (!p || p.count === 0 || !cam) return -1;
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return -1;
      const px = clientX - rect.left;
      const py = clientY - rect.top;
      if (px < 0 || py < 0 || px > rect.width || py > rect.height) return -1;
      const positions = p.positions;
      const sizes = p.sizes;
      const count = p.count;
      const display = brainDisplayRef.current;
      const hitScale = Math.min(2.2, Math.max(0.75, clampBrainNodeSize(brainNodeSizeRef.current)));
      const maxHit = 28 * hitScale;
      let best = -1;
      let bestD2 = Infinity;

      const testIndex = (i: number) => {
        const ix = i * 3;
        pickVec.set(positions[ix], positions[ix + 1], positions[ix + 2]).project(cam);
        if (pickVec.z < -1 || pickVec.z > 1) return;
        const sx = (pickVec.x + 1) * 0.5 * rect.width;
        const dx = sx - px;
        if (dx > maxHit || dx < -maxHit) return;
        const sy = (1 - pickVec.y) * 0.5 * rect.height;
        const dy = sy - py;
        if (dy > maxHit || dy < -maxHit) return;
        const d2 = dx * dx + dy * dy;
        const hit = Math.min(22, (display === 'nodes' ? 4 : 5) + sizes[i] * 0.55) * hitScale;
        if (d2 <= hit * hit && d2 < bestD2) {
          bestD2 = d2;
          best = i;
        }
      };

      const grid = spatialGridRef.current;
      if (grid && count > 2000) {
        cam.updateMatrixWorld();
        pickVec
          .set((px / rect.width) * 2 - 1, -(py / rect.height) * 2 + 1, 0.5)
          .unproject(cam)
          .sub(cam.position)
          .normalize();
        const candidates = queryBrainSpatialRay(
          grid,
          [cam.position.x, cam.position.y, cam.position.z],
          [pickVec.x, pickVec.y, pickVec.z],
          { neighborRadius: 1 },
        );
        for (let k = 0; k < candidates.length; k += 1) {
          testIndex(candidates[k]);
        }
      } else {
        for (let i = 0; i < count; i += 1) testIndex(i);
      }
      return best;
    };
    pickAtRef.current = pickAt;

    // Binary graphs know only indices: fetch a node's record when it is needed,
    // one hover lookup at a time.
    let hoverLookup = false;
    let tooltipDue = false;
    const lookupNode = async (index: number, urgent = false): Promise<GraphNode | undefined> => {
      const brain = binaryRef.current;
      if (!brain) return undefined;
      const target = nodesByIndexRef.current;
      const node = await brain.resolveNode(index, urgent).catch(() => null);
      if (!node || target !== nodesByIndexRef.current) return undefined;
      target[index] = node;
      tooltipDue = true;
      invalidate();
      return node;
    };
    lookupNodeRef.current = (index) => lookupNode(index, true);
    const lookupHovered = () => {
      const index = hoveredIndexRef.current;
      if (!binaryRef.current || hoverLookup || index < 0 || nodesByIndexRef.current[index]) return;
      hoverLookup = true;
      void lookupNode(index).then((node) => {
        hoverLookup = false;
        if (hoveredIndexRef.current !== index) {
          lookupHovered();
          return;
        }
        if (node && (node.kind === 'folder' || node.kind === 'topic')) {
          if (suppressedHubRef.current !== node.id) onHoverFocusRef.current?.(node.id);
        }
      });
    };
    const selectPicked = (node: GraphNode) => {
      const isHub = node.kind === 'folder' || node.kind === 'topic';
      if (isHub && pinnedFocusIdRef.current === node.id) {
        suppressedHubRef.current = node.id;
        onHoverFocusRef.current?.(null);
      } else if (isHub) {
        suppressedHubRef.current = null;
      }
      onSelectNoteByTitleRef.current(node.id);
    };

    const setHoveredIndex = (index: number) => {
      const prev = hoveredIndexRef.current;
      if (prev === index) return;
      hoveredIndexRef.current = index;
      tooltipDue = true;
      invalidate();
      // Hover boost/halo/scale ease over ~100ms in the RAF loop instead of
      // snapping in one frame.
      if (prev >= 0) hoverAnimIndicesRef.current.add(prev);
      if (index >= 0) hoverAnimIndicesRef.current.add(index);
      const prevNode = prev >= 0 ? nodesByIndexRef.current[prev] : undefined;
      const nextNode = index >= 0 ? nodesByIndexRef.current[index] : undefined;
      if (
        prevNode &&
        (prevNode.kind === 'folder' || prevNode.kind === 'topic') &&
        prevNode.id !== nextNode?.id &&
        suppressedHubRef.current === prevNode.id
      ) {
        suppressedHubRef.current = null;
      }
      if (nextNode && (nextNode.kind === 'folder' || nextNode.kind === 'topic')) {
        if (suppressedHubRef.current !== nextNode.id) onHoverFocusRef.current?.(nextNode.id);
      } else {
        onHoverFocusRef.current?.(null);
      }
      if (index < 0) {
        lastTooltipKeyRef.current = '';
        setTooltip(null);
      }
      canvas.style.cursor = index >= 0 ? 'pointer' : 'grab';
      lookupHovered();
    };

    let pointerInside = false;
    let pointerDirty = false;
    let pointerX = 0;
    let pointerY = 0;
    let downX = 0;
    let downY = 0;
    let downButton = -1;

    const onPointerMove = (event: PointerEvent) => {
      pointerInside = true;
      pointerX = event.clientX;
      pointerY = event.clientY;
      pointerDirty = true;
      invalidate();
    };
    const onPointerLeave = () => {
      pointerInside = false;
      pointerDirty = false;
      setHoveredIndex(-1);
      onHoverFocusRef.current?.(null);
      suppressedHubRef.current = null;
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 0) return;
      downX = event.clientX;
      downY = event.clientY;
      downButton = 0;
    };
    const onPointerUp = (event: PointerEvent) => {
      if (downButton !== 0) return;
      downButton = -1;
      if (event.button !== 0) return;
      const moved = Math.hypot(event.clientX - downX, event.clientY - downY);
      if (moved > 6) return;
      const index = pickAt(event.clientX, event.clientY);
      setHoveredIndex(index);
      const node = index >= 0 ? nodesByIndexRef.current[index] : undefined;
      if (node) {
        selectPicked(node);
      } else if (index >= 0 && binaryRef.current) {
        void lookupNode(index, true).then((found) => found && selectPicked(found));
      } else {
        onClearFocusRef.current?.();
        onClearTraceRef.current?.();
      }
    };
    const onPointerCancel = () => {
      downButton = -1;
    };
    const onContextMenu = (event: Event) => {
      event.preventDefault();
    };

    canvas.addEventListener('pointermove', onPointerMove);
    canvas.addEventListener('pointerleave', onPointerLeave);
    canvas.addEventListener('pointerdown', onPointerDown);
    canvas.addEventListener('pointerup', onPointerUp);
    canvas.addEventListener('pointercancel', onPointerCancel);
    canvas.addEventListener('contextmenu', onContextMenu);

    let lastTooltipAt = 0;
    /** How much a running trace keeps the shaders moving, eased out when it ends. */
    let traceDrive = 0;
    const canRender = () => container.clientWidth > 0 && container.clientHeight > 0;
    /** Draws one frame; true while something is still on its way. */
    const drawFrame = (now: number, dt: number, energy: number): boolean => {
      const focused = document.hasFocus();
      const traceRunning = traceRunningRef.current && focused && !reduceMotionRef.current;
      traceDrive = traceRunning ? 1 : Math.max(0, traceDrive - dt);
      if (!reduceMotionRef.current) shaderTimeRef.current += dt * Math.max(energy, traceDrive);
      const time = shaderTimeRef.current;
      const cortexMat = cortexMaterialRef.current;
      if (cortexMat) cortexMat.uniforms.uTime.value = time;
      const livingMat = livingMaterialRef.current;
      if (livingMat) livingMat.uniforms.uTime.value = time;
      const tractMat = tractMaterialRef.current;
      if (tractMat) tractMat.uniforms.uTime.value = time;
      const pulseMat = pulseMaterialRef.current;
      if (pulseMat) pulseMat.uniforms.uTime.value = time;
      const impostorMat = nodeImpostorMaterialRef.current;
      if (impostorMat) impostorMat.uniforms.uTime.value = time;

      // Frame-rate-independent exponential damping (~100 ms time constant;
      // instantaneous under reduced motion).
      const alpha = reduceMotionRef.current ? 1 : 1 - Math.exp(-dt / 0.1);

      // Hover weights: boost/halo/scale for the hovered node.
      const hoverWeights = hoverWeightsRef.current;
      const hoverAttr = noteHoverAttrRef.current;
      const hoverAnim = hoverAnimIndicesRef.current;
      if (hoverWeights && hoverAnim.size) {
        let attrChanged = false;
        const attrArray = hoverAttr?.array as Float32Array | undefined;
        for (const idx of Array.from(hoverAnim)) {
          if (idx < 0 || idx >= hoverWeights.length) {
            hoverAnim.delete(idx);
            continue;
          }
          const target = idx === hoveredIndexRef.current ? 1 : 0;
          const current = hoverWeights[idx];
          let next = current + (target - current) * alpha;
          if (Math.abs(target - next) < 0.001) {
            next = target;
            hoverAnim.delete(idx);
          }
          if (next !== current) {
            hoverWeights[idx] = next;
            if (attrArray && idx < attrArray.length) {
              attrArray[idx] = next;
              attrChanged = true;
            }
            if (noteInstancesRef.current) applyInstanceAt(idx);
          }
        }
        if (attrChanged && hoverAttr) hoverAttr.needsUpdate = true;
      }

      // Trace glow fades in/out smoothly; the last trace remains available
      // while it decays so clearing an AI trace never snaps.
      const traceTarget = traceGlowRef.current ? 1 : 0;
      const hugeStateCount = (placementRef.current?.count ?? 0) > 50_000;
      if (Math.abs(traceFadeRef.current - traceTarget) > 0.0005) {
        if (hugeStateCount) {
          // 1M-node vaults: snap the trace fade and apply state arrays once on
          // the transition instead of rewriting 4M floats every animation frame.
          traceFadeRef.current = traceTarget;
          stateAnimatingRef.current = true;
        } else {
          let next = traceFadeRef.current + (traceTarget - traceFadeRef.current) * alpha;
          if (Math.abs(traceTarget - next) < 0.001) next = traceTarget;
          traceFadeRef.current = next;
          stateAnimatingRef.current = true;
        }
      }

      // Lerp the real node state (visibility, glow, pending, halo) toward the
      // blended base/trace target.
      const baseTargets = baseTargetsRef.current;
      const currentStates = stateArraysRef.current;
      if (stateAnimatingRef.current && baseTargets && currentStates) {
        // Keep the last trace targets only after a trace has actually existed,
        // so clearing an AI trace decays smoothly instead of snapping.
        const traceTargets = lastTraceGlowRef.current ? traceTargetsRef.current : null;
        const traceF = traceFadeRef.current;
        const count = currentStates.vis.length;
        const stateAttr = noteStateAttrRef.current;
        const stateArray = stateAttr?.array as Float32Array | undefined;
        const mesh = noteInstancesRef.current;
        const hugeStateSnap = count > 50_000;
        if (hugeStateSnap) {
          for (let i = 0; i < count; i += 1) {
            const bVis = baseTargets.vis[i];
            const bGlow = baseTargets.glow[i];
            const bPending = baseTargets.pending[i];
            const bHalo = baseTargets.halo[i];
            const vVis = traceTargets ? baseTargets.vis[i] + (traceTargets.vis[i] - bVis) * traceF : bVis;
            const vGlow = traceTargets ? baseTargets.glow[i] + (traceTargets.glow[i] - bGlow) * traceF : bGlow;
            const vPending = traceTargets
              ? baseTargets.pending[i] + (traceTargets.pending[i] - bPending) * traceF
              : bPending;
            const vHalo = traceTargets ? baseTargets.halo[i] + (traceTargets.halo[i] - bHalo) * traceF : bHalo;
            currentStates.vis[i] = vVis;
            currentStates.glow[i] = vGlow;
            currentStates.pending[i] = vPending;
            currentStates.halo[i] = vHalo;
            if (stateArray && i * 4 + 3 < stateArray.length) {
              const offset = i * 4;
              stateArray[offset] = vVis;
              stateArray[offset + 1] = vGlow;
              stateArray[offset + 2] = vPending;
              stateArray[offset + 3] = vHalo;
            }
          }
          if (stateAttr) stateAttr.needsUpdate = true;
          if (mesh) {
            for (let i = 0; i < mesh.count; i += 1) writeInstance(i);
            mesh.instanceMatrix.needsUpdate = true;
            if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
          }
        }
        let pendingAnim = false;
        let attrUpdated = false;
        const dampedCount = hugeStateSnap ? 0 : count;
        for (let i = 0; i < dampedCount; i += 1) {
          const bVis = baseTargets.vis[i];
          const bGlow = baseTargets.glow[i];
          const bPending = baseTargets.pending[i];
          const bHalo = baseTargets.halo[i];
          const tVis = traceTargets ? bVis + (traceTargets.vis[i] - bVis) * traceF : bVis;
          const tGlow = traceTargets ? bGlow + (traceTargets.glow[i] - bGlow) * traceF : bGlow;
          const tPending = traceTargets
            ? bPending + (traceTargets.pending[i] - bPending) * traceF
            : bPending;
          const tHalo = traceTargets ? bHalo + (traceTargets.halo[i] - bHalo) * traceF : bHalo;
          let settled = true;
          const stepValue = (current: number, target: number) => {
            let next = current + (target - current) * alpha;
            if (Math.abs(target - next) < 0.001) next = target;
            else settled = false;
            return next;
          };
          const nVis = stepValue(currentStates.vis[i], tVis);
          const nGlow = stepValue(currentStates.glow[i], tGlow);
          const nPending = stepValue(currentStates.pending[i], tPending);
          const nHalo = stepValue(currentStates.halo[i], tHalo);
          if (
            nVis !== currentStates.vis[i] ||
            nGlow !== currentStates.glow[i] ||
            nPending !== currentStates.pending[i] ||
            nHalo !== currentStates.halo[i]
          ) {
            currentStates.vis[i] = nVis;
            currentStates.glow[i] = nGlow;
            currentStates.pending[i] = nPending;
            currentStates.halo[i] = nHalo;
            if (stateArray && i * 4 + 3 < stateArray.length) {
              const offset = i * 4;
              stateArray[offset] = nVis;
              stateArray[offset + 1] = nGlow;
              stateArray[offset + 2] = nPending;
              stateArray[offset + 3] = nHalo;
              attrUpdated = true;
            }
            if (mesh) applyInstanceAt(i);
          }
          if (!settled) pendingAnim = true;
        }
        if (attrUpdated && stateAttr) stateAttr.needsUpdate = true;
        if (!pendingAnim) stateAnimatingRef.current = false;
      }

      // Smoothly ease focus/trace highlight intensity on the cortex and fibers.
      const ht = highlightTargetsRef.current;
      const hs = highlightScalarsRef.current;
      const dampScalar = (
        key: 'cortexFactor' | 'tractContrast' | 'tractPulse' | 'pulseOpacity',
      ) => {
        const current = hs[key];
        const target = ht[key];
        if (Math.abs(target - current) < 0.0005) {
          hs[key] = target;
          return;
        }
        let next = current + (target - current) * alpha;
        if (Math.abs(target - next) < 0.001) next = target;
        hs[key] = next;
      };
      dampScalar('cortexFactor');
      dampScalar('tractContrast');
      dampScalar('tractPulse');
      dampScalar('pulseOpacity');
      const look = cortexLook(
        darkModeRef.current,
        bioluminescenceRef.current,
        brainDisplayRef.current,
      );
      if (cortexMat) cortexMat.uniforms.uOpacity.value = look.opacity * hs.cortexFactor;
      if (tractMat) {
        tractMat.uniforms.uContrast.value = hs.tractContrast;
        tractMat.uniforms.uPulseBoost.value =
          brainDisplayRef.current === 'living' ? hs.tractPulse : 0;
      }
      if (pulseMat) pulseMat.uniforms.uOpacity.value = hs.pulseOpacity;

      const resetAnim = resetAnimRef.current;
      if (resetAnim) {
        const progress =
          resetAnim.duration <= 0 ? 1 : clamp((now - resetAnim.start) / resetAnim.duration, 0, 1);
        const eased =
          progress < 0.5
            ? 4 * progress * progress * progress
            : 1 - Math.pow(-2 * progress + 2, 3) / 2;
        camera.position.lerpVectors(resetAnim.fromPos, HOME_POSITION, eased);
        controls.target.lerpVectors(resetAnim.fromTarget, HOME_TARGET, eased);
        if (progress >= 1) resetAnimRef.current = null;
      }
      // Auto-rotate only turns while someone can be looking at it.
      controls.autoRotate = autoRotateRef.current && focused;
      const cameraMoved = controls.update();
      if (cameraMoved) tooltipDue = true;
      camera.updateMatrixWorld();
      camera.matrixWorldInverse.copy(camera.matrixWorld).invert();

      if (pointerInside) {
        if (pointerDirty) {
          pointerDirty = false;
          setHoveredIndex(pickAt(pointerX, pointerY));
        }
        const hovered = hoveredIndexRef.current;
        if (hovered >= 0 && now - lastTooltipAt > 70) {
          lastTooltipAt = now;
          tooltipDue = false;
          const node = nodesByIndexRef.current[hovered];
          const screen = projectPlacementIndex(hovered);
          if (node && screen) {
            const next: TooltipState = {
              x: screen.x,
              y: screen.y,
              title: node.title ?? node.id,
              linksCount: node.linksCount ?? 0,
              exists: node.exists !== false,
            };
            const key = `${Math.round(next.x)}:${Math.round(next.y)}:${next.title}:${next.linksCount}:${next.exists}`;
            if (key !== lastTooltipKeyRef.current) {
              lastTooltipKeyRef.current = key;
              setTooltip(next);
            }
          }
        }
      }

      sky.update(shaderTimeRef.current, camera);

      const activeComposer = composerRef.current;
      if (
        darkModeRef.current &&
        bioluminescenceRef.current &&
        activeComposer &&
        !bloomFailedRef.current
      ) {
        try {
          activeComposer.render();
        } catch (error) {
          bloomFailedRef.current = true;
          composerRef.current = null;
          console.warn('[brain] Bloom render failed; falling back to direct rendering.', error);
          renderer.render(scene, camera);
        }
      } else {
        // Bioluminescence off (or Light mode): skip the bloom pipeline and
        // render directly with crisp non-bloom alpha blending.
        renderer.render(scene, camera);
      }
      return (
        cameraMoved ||
        controls.autoRotate ||
        traceDrive > 0 ||
        hoverAnim.size > 0 ||
        stateAnimatingRef.current ||
        resetAnimRef.current !== null ||
        Math.abs(traceFadeRef.current - (traceGlowRef.current ? 1 : 0)) > 0.0005 ||
        (Object.keys(ht) as Array<keyof typeof ht>).some((key) => hs[key] !== ht[key]) ||
        (tooltipDue && pointerInside && hoveredIndexRef.current >= 0)
      );
    };
    ambientRef.current = registerAmbient({
      frame: drawFrame,
      isVisible: canRender,
      drifts: () => !reduceMotionRef.current,
    });
    // The wheel and a drag move the camera between frames.
    controls.addEventListener('change', invalidate);
    canvas.addEventListener('pointerup', invalidate);
    canvas.addEventListener('webglcontextrestored', invalidate);
    // Auto-rotate stops with the window's focus and starts again with it.
    window.addEventListener('focus', invalidate);

    return () => {
      ambientRef.current?.dispose();
      ambientRef.current = null;
      sky.dispose();
      backdropRef.current = null;
      window.removeEventListener('focus', invalidate);
      controls.removeEventListener('change', invalidate);
      canvas.removeEventListener('pointerup', invalidate);
      canvas.removeEventListener('webglcontextrestored', invalidate);
      resizeObserver.disconnect();
      canvas.removeEventListener('pointermove', onPointerMove);
      canvas.removeEventListener('pointerleave', onPointerLeave);
      canvas.removeEventListener('pointerdown', onPointerDown);
      canvas.removeEventListener('pointerup', onPointerUp);
      canvas.removeEventListener('pointercancel', onPointerCancel);
      canvas.removeEventListener('contextmenu', onContextMenu);
      controls.dispose();
      const activeComposer = composerRef.current;
      if (activeComposer) {
        for (const pass of activeComposer.passes) {
          try {
            (pass as unknown as { dispose?: () => void }).dispose?.();
          } catch {
            /* Pass already disposed. */
          }
        }
        try {
          activeComposer.dispose();
        } catch {
          /* Render targets already released. */
        }
      }
      composerRef.current = null;
      bloomPassRef.current = null;
      bloomFailedRef.current = false;
      if (canvas.parentElement === host) host.removeChild(canvas);
      sceneRef.current = null;
      cameraRef.current = null;
      rendererRef.current = null;
      controlsRef.current = null;
      contentGroupRef.current = null;
      tractGroupRef.current = null;
      pickAtRef.current = null;
      lookupNodeRef.current = null;
      resetAnimRef.current = null;
      hoveredIndexRef.current = -1;
      renderer.dispose();
    };
  }, [applyInstanceAt, projectPlacementIndex, invalidate]);

  useEffect(() => {
    backdropRef.current?.setLook(backdrop);
    invalidate();
  }, [backdrop, webglFailed, invalidate]);

  // ── Content build: dormant cortex + living neurons / instanced note spheres ─
  useEffect(() => {
    // Binary graphs fill this as records are looked up, so it starts empty.
    const nodesByIndex: Array<GraphNode | undefined> = new Array(isBinary ? 0 : placement.count);
    for (const node of graphData.nodes) {
      const index = placement.indexById.get(node.id);
      if (index !== undefined) nodesByIndex[index] = node;
    }
    nodesByIndexRef.current = nodesByIndex;
    placementRef.current = placement;
    // Build the coarse voxel grid once per placement for sub-millisecond hover
    // picking at 1,000,000 nodes (~24x24x24 cells over [-1.5, 1.5]^3).
    spatialGridRef.current = isBinary
      ? binaryBrain.grid
      : placement.count > 0 ? buildBrainSpatialGrid(placement.positions, placement.count) : null;
    hoveredIndexRef.current = -1;
    lastTooltipKeyRef.current = '';
    setTooltip(null);

    const group = contentGroupRef.current;
    if (!group || webglFailed) return;
    clearGroup(group);
    cortexMaterialRef.current = null;
    threadMaterialRef.current = null;
    livingMaterialRef.current = null;
    nodeImpostorMaterialRef.current = null;
    noteInstancesRef.current = null;
    noteStateAttrRef.current = null;
    noteHoverAttrRef.current = null;
    instanceBaseColorsRef.current = null;
    instanceBaseHdrRef.current = null;
    instanceBaseRadiiRef.current = null;
    hoverWeightsRef.current = null;
    hoverAnimIndicesRef.current.clear();
    stateArraysRef.current = null;
    baseTargetsRef.current = null;
    traceTargetsRef.current = null;
    traceFadeRef.current = 0;
    stateAnimatingRef.current = false;
    statePlacementRef.current = null;

    const dark = themeMode === 'dark';
    const glowBlend = dark && bioluminescenceRef.current;
    const pixelRatio = Math.min(window.devicePixelRatio || 1, 1.5);
    const look = cortexLook(dark, bioluminescenceRef.current, brainDisplay);
    const hoverWeights = new Float32Array(placement.count);
    hoverWeightsRef.current = hoverWeights;

    // Subtle cortical dust: ~16k micro-dots. With bioluminescence ON it is a
    // cool slate mist; with it OFF in dark mode it becomes a boosted neutral
    // silver-grey silhouette that stays visible without additive blending.
    const cortexGeo = new THREE.BufferGeometry();
    cortexGeo.setAttribute('position', new THREE.BufferAttribute(scaffold.positions, 3));
    cortexGeo.setAttribute('aNormal', new THREE.BufferAttribute(scaffold.normals, 3));
    cortexGeo.setAttribute('aFolding', new THREE.BufferAttribute(scaffold.folding, 1));
    cortexGeo.setAttribute('aScale', new THREE.BufferAttribute(scaffold.scales, 1));
    cortexGeo.setAttribute('aRandom', new THREE.BufferAttribute(scaffold.randoms, 1));
    cortexGeo.boundingSphere = FRAME_SPHERE;
    const cortexMat = new THREE.ShaderMaterial({
      uniforms: {
        uTime: { value: shaderTimeRef.current },
        uPixelRatio: { value: pixelRatio },
        uSize: { value: look.size },
        uSizeMax: { value: look.sizeMax },
        uRefDist: { value: REF_DISTANCE },
        uDepthFloor: { value: dark ? 0.28 : 0.8 },
        uOpacity: { value: look.opacity },
        uColorDeep: { value: rawColor(look.deep) },
        uColorCrest: { value: rawColor(look.crest) },
      },
      vertexShader: CORTEX_VERTEX,
      fragmentShader: CORTEX_FRAGMENT,
      transparent: true,
      depthWrite: false,
      depthTest: true,
      blending: glowBlend ? THREE.AdditiveBlending : THREE.NormalBlending,
    });
    const cortexPoints = new THREE.Points(cortexGeo, cortexMat);
    cortexPoints.frustumCulled = false;
    cortexPoints.renderOrder = 0;
    group.add(cortexPoints);
    cortexMaterialRef.current = cortexMat;

    // Ultra-faint hairline web threads connecting nearby cortical dust points.
    const threadPositions = buildCortexWebThreads(scaffold);
    if (threadPositions.length > 0) {
      const threadGeo = new THREE.BufferGeometry();
      threadGeo.setAttribute('position', new THREE.BufferAttribute(threadPositions, 3));
      threadGeo.boundingSphere = FRAME_SPHERE;
      const threadMat = new THREE.LineBasicMaterial({
        color: rawColor(look.threadColor),
        transparent: true,
        opacity: look.threadOpacity,
        blending: glowBlend ? THREE.AdditiveBlending : THREE.NormalBlending,
        depthWrite: false,
        depthTest: true,
      });
      const threads = new THREE.LineSegments(threadGeo, threadMat);
      threads.frustumCulled = false;
      threads.renderOrder = 1;
      group.add(threads);
      threadMaterialRef.current = threadMat;
    }

    // One point cloud per upload slice. A binary graph is added over several
    // frames so no frame uploads it all; smaller graphs are a single slice.
    let upload: SlicedUpload | null = null;
    const addPointSlices = (material: THREE.ShaderMaterial, withIndex: boolean) => {
      const count = placement.count;
      const indices = withIndex ? new Float32Array(count) : null;
      if (indices) for (let i = 0; i < count; i += 1) indices[i] = i;
      const stateArray = new Float32Array(count * 4);
      const hoverAttrs: THREE.BufferAttribute[] = [];
      const stateAttrs: THREE.BufferAttribute[] = [];
      const addSlice = (start: number, end: number) => {
        const geo = new THREE.BufferGeometry();
        const attribute = (name: string, array: Float32Array, size: number) => {
          const view = start === 0 && end === count ? array : array.subarray(start * size, end * size);
          const result = new THREE.BufferAttribute(view, size);
          geo.setAttribute(name, result);
          return result;
        };
        attribute('position', placement.positions, 3);
        attribute('aColor', placement.colors, 3);
        attribute('aHdr', placement.hdr, 1);
        attribute('aSize', placement.sizes, 1);
        attribute('aPhase', placement.phases, 1);
        if (indices) attribute('aIndex', indices, 1);
        hoverAttrs.push(attribute('aHover', hoverWeights, 1).setUsage(THREE.DynamicDrawUsage));
        stateAttrs.push(attribute('aState', stateArray, 4).setUsage(THREE.DynamicDrawUsage));
        geo.boundingSphere = FRAME_SPHERE;
        const points = new THREE.Points(geo, material);
        points.frustumCulled = false;
        points.renderOrder = 2;
        group.add(points);
      };
      const across = (array: ArrayLike<number>, attrs: THREE.BufferAttribute[]): StateAttribute => ({
        array,
        set needsUpdate(value: boolean) {
          for (const attr of attrs) attr.needsUpdate = value;
        },
        get needsUpdate() {
          return false;
        },
      });
      noteHoverAttrRef.current = across(hoverWeights, hoverAttrs);
      noteStateAttrRef.current = across(stateArray, stateAttrs);
      if (isBinary) {
        upload = runSlicedUpload({ total: count, sliceSize: BRAIN_BUFFER_SLICE_NODES, onSlice: (start, end) => { addSlice(start, end); invalidate(); } });
      } else {
        addSlice(0, count);
      }
    };

    if (brainDisplay === 'living' && placement.count > 0) {
      const currentExposure = exposureRef.current;
      const mat = new THREE.ShaderMaterial({
        uniforms: {
          uTime: { value: shaderTimeRef.current },
          uPixelRatio: { value: pixelRatio },
          uRefDist: { value: REF_DISTANCE },
          uPointScale: { value: brainNodeSizeRef.current },
          uAccentLight: { value: rawColor(accentLightHex) },
          uOpacity: { value: dark ? 1 : 0.95 },
          // Bioluminescence off renders crisp non-HDR-boosted colour; light
          // mode keeps its softer 0.45 HDR scale while glow is active.
          uHdrScale: { value: dark || !bioluminescenceRef.current ? 1 : 0.45 },
          uWhiteHot: { value: glowBlend ? currentExposure.whiteHot : 0 },
          uEnergyScale: { value: currentExposure.energyScale * (dark ? 1 : LIGHT_NODE_ENERGY) },
          uHdrPeak: { value: currentExposure.hdrPeak },
        },
        vertexShader: LIVING_VERTEX,
        fragmentShader: LIVING_FRAGMENT,
        transparent: true,
        depthWrite: false,
        depthTest: true,
        blending: glowBlend ? THREE.AdditiveBlending : THREE.NormalBlending,
      });
      livingMaterialRef.current = mat;
      addPointSlices(mat, true);
    }

    if (brainDisplay === 'nodes' && placement.count > 0) {
      if (isBinary || placement.count > 100_000) {
        // 1M-node nodes mode: lit-sphere impostor points (one point per note,
        // O(1) uniform scaling) instead of hundreds of millions of triangles.
        const currentExposure = exposureRef.current;
        const impostorMat = new THREE.ShaderMaterial({
          uniforms: {
            uTime: { value: shaderTimeRef.current },
            uPixelRatio: { value: pixelRatio },
            uViewportHeight: { value: viewportPxRef.current.height || 600 * pixelRatio },
            uTanHalfFov: { value: Math.tan((CAMERA_FOV * Math.PI) / 360) },
            uPointScale: { value: brainNodeSizeRef.current },
            uOpacity: { value: dark ? 1 : 0.95 },
            uHdrScale: { value: dark || !bioluminescenceRef.current ? 1 : 0.45 },
            uWhiteHot: { value: glowBlend ? currentExposure.whiteHot : 0 },
            uHdrPeak: { value: currentExposure.hdrPeak },
            uAccentLight: { value: rawColor(accentLightHex) },
          },
          vertexShader: NODE_IMPOSTOR_VERTEX,
          fragmentShader: NODE_IMPOSTOR_FRAGMENT,
          transparent: true,
          depthWrite: false,
          depthTest: true,
          blending: glowBlend ? THREE.AdditiveBlending : THREE.NormalBlending,
        });
        nodeImpostorMaterialRef.current = impostorMat;
        addPointSlices(impostorMat, false);
        noteInstancesRef.current = null;
        instanceBaseColorsRef.current = null;
        instanceBaseHdrRef.current = null;
        instanceBaseRadiiRef.current = null;
      } else {
        const detail = placement.count > 25_000 ? 6 : 16;
        const sphereGeo = new THREE.SphereGeometry(1, detail, detail === 16 ? 16 : 5);
        const mat = new THREE.MeshBasicMaterial({ color: 0xffffff });
        const mesh = new THREE.InstancedMesh(sphereGeo, mat, placement.count);
        mesh.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
        const colorArray = new Float32Array(placement.count * 3);
        const colorAttr = new THREE.InstancedBufferAttribute(colorArray, 3);
        colorAttr.setUsage(THREE.DynamicDrawUsage);
        mesh.instanceColor = colorAttr;
        mesh.frustumCulled = false;
        mesh.renderOrder = 2;
        group.add(mesh);
        noteInstancesRef.current = mesh;
        nodeImpostorMaterialRef.current = null;
        instanceBaseColorsRef.current = new Float32Array(placement.colors);
        instanceBaseHdrRef.current = new Float32Array(placement.hdr);
        const radii = new Float32Array(placement.count);
        for (let i = 0; i < placement.count; i += 1) {
          radii[i] = Math.max(0.0035, placement.sizes[i] * 0.0022);
        }
        instanceBaseRadiiRef.current = radii;
      }
    }

    return () => {
      upload?.cancel();
      clearGroup(group);
      cortexMaterialRef.current = null;
      threadMaterialRef.current = null;
      livingMaterialRef.current = null;
      nodeImpostorMaterialRef.current = null;
      noteInstancesRef.current = null;
      noteStateAttrRef.current = null;
      noteHoverAttrRef.current = null;
      instanceBaseColorsRef.current = null;
      instanceBaseHdrRef.current = null;
      instanceBaseRadiiRef.current = null;
      hoverWeightsRef.current = null;
      hoverAnimIndicesRef.current.clear();
      stateArraysRef.current = null;
      baseTargetsRef.current = null;
      traceTargetsRef.current = null;
      stateAnimatingRef.current = false;
      statePlacementRef.current = null;
    };
  }, [
    placement,
    scaffold,
    graphData,
    brainDisplay,
    themeMode,
    themeStyle,
    accentLightHex,
    webglFailed,
  ]);

  // ── White-matter fiber tracts (rebuilt when priority/trace links change) ───
  useEffect(() => {
    const group = tractGroupRef.current;
    if (!group || webglFailed) return;
    clearGroup(group);
    tractMaterialRef.current = null;
    pulseMaterialRef.current = null;
    if (placement.count < 2 || (!isBinary && graphData.links.length === 0)) return;

    const priorityIds = new Set<string>();
    if (focus) for (const id of focus.ids) priorityIds.add(id);
    let priorityPairs: string[] | null = null;
    if (effectiveTraceGlow) {
      for (const [id, state] of effectiveTraceGlow.nodes) {
        if (!state.pruned) priorityIds.add(id);
      }
      // Real trace links are promoted ahead of ambient tracts so they carry
      // the active pulse energy natively in the brain.
      priorityPairs = [...effectiveTraceGlow.links.keys()];
    }
    let activeId: string | null = null;
    if (activeTitleLower) {
      for (const node of graphData.nodes) {
        if (
          (node.title ?? node.id).toLowerCase() === activeTitleLower ||
          node.id.toLowerCase() === activeTitleLower
        ) {
          activeId = node.id;
          break;
        }
      }
    }

    const tractOptions = {
      maxTracts: MAX_TRACTS,
      segments: TRACT_SEGMENTS,
      priorityIds,
      priorityPairs,
      activeId,
    };
    const dark = themeMode === 'dark';
    const living = brainDisplay === 'living';
    const pixelRatio = Math.min(window.devicePixelRatio || 1, 1.5);
    const nodeSize = brainNodeSizeRef.current;

    const applyTracts = (tracts: BrainSynapticTracts) => {
      if (!tracts || tracts.tractCount === 0) return;
      // Camera-facing screen-space quad ribbons (WebGL2/Metal clamp gl.lineWidth
      // to 1px, so thickness must be expanded in clip space).
      const lineGeo = new THREE.BufferGeometry();
      lineGeo.setAttribute('position', new THREE.BufferAttribute(tracts.ribbonPositions, 3));
      lineGeo.setAttribute('aTangent', new THREE.BufferAttribute(tracts.ribbonTangents, 3));
      lineGeo.setAttribute('aSide', new THREE.BufferAttribute(tracts.ribbonSides, 1));
      lineGeo.setAttribute('aProgress', new THREE.BufferAttribute(tracts.ribbonProgresses, 1));
      lineGeo.setAttribute('aPhase', new THREE.BufferAttribute(tracts.ribbonPhases, 1));
      lineGeo.setAttribute('aIntensity', new THREE.BufferAttribute(tracts.ribbonIntensities, 1));
      lineGeo.setAttribute('aColor', new THREE.BufferAttribute(tracts.ribbonColors, 3));
      lineGeo.setIndex(new THREE.BufferAttribute(tracts.ribbonIndices, 1));
      lineGeo.boundingSphere = FRAME_SPHERE;
      const viewport = viewportPxRef.current;
      const lineMat = new THREE.ShaderMaterial({
        uniforms: {
          uTime: { value: shaderTimeRef.current },
          uSpeed: { value: 0.14 },
          uBaseAlpha: { value: living ? (dark ? 0.075 : 0.1) : dark ? 0.34 : 0.32 },
          uPulseBoost: { value: living ? 0.9 : 0 },
          uContrast: { value: 1 },
          uOpacity: { value: 1 },
          uFiberMix: { value: living ? (dark ? 0.42 : 0.5) : 0.86 },
          uFiberColor: {
            value: rawColor(
              living ? (dark ? '#cbd5e1' : '#64748b') : dark ? '#e2e8f0' : '#475569',
            ),
          },
          uLineWidthPx: { value: (living ? 1.35 : 1.75) * nodeSize * pixelRatio },
          uResolution: {
            value: new THREE.Vector2(
              viewport.width || 800 * pixelRatio,
              viewport.height || 600 * pixelRatio,
            ),
          },
        },
        vertexShader: TRACT_VERTEX,
        fragmentShader: TRACT_FRAGMENT,
        transparent: true,
        depthWrite: false,
        depthTest: true,
        side: THREE.DoubleSide,
        blending: living && dark && bioluminescenceRef.current
          ? THREE.AdditiveBlending
          : THREE.NormalBlending,
      });
      const lines = new THREE.Mesh(lineGeo, lineMat);
      lines.frustumCulled = false;
      lines.renderOrder = 1;
      group.add(lines);
      tractMaterialRef.current = lineMat;

      if (living && tracts.pulseCount > 0) {
        const pulseGeo = new THREE.BufferGeometry();
        pulseGeo.setAttribute('position', new THREE.BufferAttribute(tracts.pulseStarts, 3));
        pulseGeo.setAttribute('aControl', new THREE.BufferAttribute(tracts.pulseControls, 3));
        pulseGeo.setAttribute('aEnd', new THREE.BufferAttribute(tracts.pulseEnds, 3));
        pulseGeo.setAttribute('aPhase', new THREE.BufferAttribute(tracts.pulsePhases, 1));
        pulseGeo.setAttribute('aColor', new THREE.BufferAttribute(tracts.pulseColors, 3));
        pulseGeo.setAttribute('aIntensity', new THREE.BufferAttribute(tracts.pulseIntensities, 1));
        pulseGeo.boundingSphere = FRAME_SPHERE;
        const pulseMat = new THREE.ShaderMaterial({
          uniforms: {
            uTime: { value: shaderTimeRef.current },
            uPixelRatio: { value: pixelRatio },
            uRefDist: { value: REF_DISTANCE },
            uPulseSize: { value: 7.6 },
            uPulseScale: { value: nodeSize },
            uSpeed: { value: 0.14 },
            uOpacity: { value: dark ? 0.95 : 0.8 },
          },
          vertexShader: PULSE_VERTEX,
          fragmentShader: PULSE_FRAGMENT,
          transparent: true,
          depthWrite: false,
          depthTest: true,
          blending: dark && bioluminescenceRef.current
            ? THREE.AdditiveBlending
            : THREE.NormalBlending,
        });
        const pulses = new THREE.Points(pulseGeo, pulseMat);
        pulses.frustumCulled = false;
        pulses.renderOrder = 3;
        group.add(pulses);
        pulseMaterialRef.current = pulseMat;
      }
      invalidate();
    };

    if (isBinary) {
      let cancelled = false;
      const priority = new Set<number>(binaryBrain.focus?.members ?? []);
      for (const [index, state] of binaryBrain.trace?.byIndex ?? []) {
        if (!state.pruned) priority.add(index);
      }
      binaryBrain
        .tracts({
          maxTracts: MAX_TRACTS,
          segments: TRACT_SEGMENTS,
          priorityIndices: Uint32Array.from(priority),
          activeIndex: binaryBrain.activeIndex >= 0 ? binaryBrain.activeIndex : null,
        })
        .then((tracts) => {
          if (!cancelled) applyTracts(tracts);
        })
        .catch((error) => {
          if (!cancelled) console.warn('[brain] Worker tracts failed.', error);
        });
      return () => {
        cancelled = true;
        clearGroup(group);
        tractMaterialRef.current = null;
        pulseMaterialRef.current = null;
      };
    }

    if (useWorkerLayout && workerRef.current && workerLayoutId > 0) {
      let cancelled = false;
      const links = graphData.links.map((link) => ({
        source: brainEndpointId(link.source),
        target: brainEndpointId(link.target),
        kind: link.kind,
      }));
      workerRequest({
        op: 'tracts',
        layoutId: workerLayoutId,
        links,
        options: {
          maxTracts: MAX_TRACTS,
          segments: TRACT_SEGMENTS,
          priorityIds: [...priorityIds],
          priorityPairs: priorityPairs ?? [],
          activeId,
        },
      })
        .then((result) => {
          if (cancelled) return;
          applyTracts(result.tracts as BrainSynapticTracts);
        })
        .catch((error) => {
          if (cancelled) return;
          console.warn('[brain] Worker tracts failed.', error);
          if (!tooLargeForMainThread) applyTracts(buildSynapticTracts(placement, graphData.links, tractOptions));
        });
      return () => {
        cancelled = true;
        clearGroup(group);
        tractMaterialRef.current = null;
        pulseMaterialRef.current = null;
      };
    }

    const tracts = buildSynapticTracts(placement, graphData.links, tractOptions);
    applyTracts(tracts);

    return () => {
      clearGroup(group);
      tractMaterialRef.current = null;
      pulseMaterialRef.current = null;
    };
  }, [
    placement,
    graphData,
    brainDisplay,
    themeMode,
    themeStyle,
    accentLightHex,
    effectiveTraceGlow,
    focus,
    activeTitleLower,
    webglFailed,
    useWorkerLayout,
    workerLayoutId,
    workerRequest,
    binaryBrain.focus,
    binaryBrain.trace,
    binaryBrain.activeIndex,
  ]);

  // Live O(1) brainNodeSize scaling: uniforms for living neurons, impostor
  // spheres and link ribbons + sparse instanced-mesh rewrite when needed.
  useEffect(() => {
    const nodeSize = normalizedBrainNodeSize;
    const pixelRatio = pixelRatioRef.current || Math.min(window.devicePixelRatio || 1, 1.5);
    const livingMat = livingMaterialRef.current;
    if (livingMat) livingMat.uniforms.uPointScale.value = nodeSize;
    const impostorMat = nodeImpostorMaterialRef.current;
    if (impostorMat) impostorMat.uniforms.uPointScale.value = nodeSize;
    const tractMat = tractMaterialRef.current;
    if (tractMat) {
      const living = brainDisplayRef.current === 'living';
      tractMat.uniforms.uLineWidthPx.value = (living ? 1.35 : 1.75) * nodeSize * pixelRatio;
      const viewport = viewportPxRef.current;
      if (viewport.width > 0 && viewport.height > 0) {
        tractMat.uniforms.uResolution.value.set(viewport.width, viewport.height);
      }
    }
    const pulseMat = pulseMaterialRef.current;
    if (pulseMat) pulseMat.uniforms.uPulseScale.value = nodeSize;
    const mesh = noteInstancesRef.current;
    if (mesh) {
      for (let i = 0; i < mesh.count; i += 1) writeInstance(i);
      mesh.instanceMatrix.needsUpdate = true;
      if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
    }
  }, [normalizedBrainNodeSize, brainDisplay, placement, webglFailed, themeMode, writeInstance]);

  // ── Highlight / focus / traceGlow state (targets; RAF eases them ~100ms) ──
  useEffect(() => {
    const p = placementRef.current;
    if (!p) return;
    const count = p.count;
    const nodeByIndex = nodesByIndexRef.current;
    const baseVis = new Float32Array(count);
    baseVis.fill(1);
    const baseGlow = new Float32Array(count);
    const basePending = new Float32Array(count);
    const baseHalo = new Float32Array(count);

    const kinds = isBinary ? binaryBrain.nodeKinds : null;
    for (let i = 0; i < count; i += 1) {
      const node = kinds ? undefined : nodeByIndex[i];
      const hub = kinds ? kinds[i] === 1 || kinds[i] === 2 : node?.kind === 'folder' || node?.kind === 'topic';
      if (hub) baseHalo[i] = 0.26;
    }

    const activeLower = activeTitleRef.current;
    let activeIndex = isBinary ? binaryBrain.activeIndex : -1;
    if (!isBinary && activeLower) {
      for (let i = 0; i < count; i += 1) {
        const node = nodeByIndex[i];
        if (!node) continue;
        if (
          (node.title ?? node.id).toLowerCase() === activeLower ||
          node.id.toLowerCase() === activeLower
        ) {
          activeIndex = i;
          break;
        }
      }
    }
    if (activeIndex >= 0) {
      baseGlow[activeIndex] += 0.55;
      baseHalo[activeIndex] = Math.max(baseHalo[activeIndex], 0.45);
    }

    if (isBinary && binaryBrain.focus) {
      const { hubIndex, members } = binaryBrain.focus;
      baseVis.fill(0.2);
      for (const i of members) {
        const isHub = i === hubIndex;
        baseVis[i] = 1;
        baseGlow[i] += isHub ? 0.75 : 0.26;
        baseHalo[i] = Math.max(baseHalo[i], isHub ? 1.0 : 0.3);
      }
    } else if (!isBinary && focus) {
      for (let i = 0; i < count; i += 1) {
        const node = nodeByIndex[i];
        if (!node) continue;
        if (focus.ids.has(node.id)) {
          const isHub = node.id === focus.hubId;
          baseGlow[i] += isHub ? 0.75 : 0.26;
          baseHalo[i] = Math.max(baseHalo[i], isHub ? 1.0 : 0.3);
        } else {
          baseVis[i] *= 0.2;
        }
      }
    }
    const base: BrainStateArrays = {
      vis: baseVis,
      glow: baseGlow,
      pending: basePending,
      halo: baseHalo,
    };
    baseTargetsRef.current = base;

    if (effectiveTraceGlow) {
      lastTraceGlowRef.current = effectiveTraceGlow;
      const trace = cloneStateArrays(base);
      const byIndex = isBinary ? binaryBrain.trace?.byIndex : null;
      for (let i = 0; i < count; i += 1) {
        const node = byIndex ? undefined : nodeByIndex[i];
        if (!byIndex && !node) continue;
        const state = byIndex ? byIndex.get(i) : effectiveTraceGlow.nodes.get(node!.id);
        if (!state) {
          trace.vis[i] = Math.min(trace.vis[i], 0.12);
          trace.glow[i] = 0;
          trace.pending[i] = 0;
          trace.halo[i] = 0;
          continue;
        }
        const score = Math.max(0, Math.min(1, state.score ?? 0));
        if (state.pruned) {
          trace.vis[i] = 0.22;
          trace.glow[i] = 0.04;
          trace.pending[i] = 0;
          trace.halo[i] = 0;
          continue;
        }
        trace.vis[i] = 1;
        if (state.pending) {
          trace.pending[i] = 1;
          trace.glow[i] = 0.45 + score * 0.25;
          trace.halo[i] = Math.max(trace.halo[i], 0.25);
        } else if (state.origin) {
          trace.glow[i] = 1.15 + score * 0.35;
          trace.halo[i] = 1.0;
        } else if (state.firing) {
          trace.glow[i] = 0.85 + score * 0.35;
          trace.halo[i] = Math.max(trace.halo[i], 0.6);
        } else if (state.selected) {
          trace.glow[i] = 0.8 + score * 0.3;
          trace.halo[i] = Math.max(trace.halo[i], 0.45);
        } else {
          trace.glow[i] = 0.5 + score * 0.3;
          trace.halo[i] = Math.max(trace.halo[i], 0.25);
        }
      }
      traceTargetsRef.current = trace;
    } else if (
      traceTargetsRef.current &&
      traceTargetsRef.current.vis.length !== count
    ) {
      traceTargetsRef.current = null;
    }

    const dark = themeMode === 'dark';
    const dimmed = !!effectiveTraceGlow || !!focus;
    highlightTargetsRef.current = {
      cortexFactor: effectiveTraceGlow ? 0.34 : focus ? 0.58 : 1,
      tractContrast: dimmed ? 2.4 : 1,
      tractPulse: brainDisplay === 'living' ? (dimmed ? 1.25 : 0.9) : 0,
      pulseOpacity: dimmed ? (dark ? 1 : 0.95) : dark ? 0.9 : 0.7,
    };

    const placementChanged = statePlacementRef.current !== placement;
    statePlacementRef.current = placement;
    const existing = stateArraysRef.current;
    const needsSnap = placementChanged || !existing || existing.vis.length !== count;
    if (needsSnap) {
      if (placementChanged) traceFadeRef.current = effectiveTraceGlow ? 1 : 0;
      const traceTargets = traceTargetsRef.current;
      const traceF = traceFadeRef.current;
      const current: BrainStateArrays = {
        vis: new Float32Array(count),
        glow: new Float32Array(count),
        pending: new Float32Array(count),
        halo: new Float32Array(count),
      };
      if (!traceTargets) {
        current.vis.set(base.vis);
        current.glow.set(base.glow);
        current.pending.set(base.pending);
        current.halo.set(base.halo);
      } else {
        for (let i = 0; i < count; i += 1) {
          current.vis[i] = base.vis[i] + (traceTargets.vis[i] - base.vis[i]) * traceF;
          current.glow[i] = base.glow[i] + (traceTargets.glow[i] - base.glow[i]) * traceF;
          current.pending[i] = base.pending[i] + (traceTargets.pending[i] - base.pending[i]) * traceF;
          current.halo[i] = base.halo[i] + (traceTargets.halo[i] - base.halo[i]) * traceF;
        }
      }
      stateArraysRef.current = current;
      stateAnimatingRef.current = false;

      const stateAttr = noteStateAttrRef.current;
      if (stateAttr) {
        const array = stateAttr.array as Float32Array;
        if (array.length >= count * 4) {
          for (let i = 0; i < count; i += 1) {
            const offset = i * 4;
            array[offset] = current.vis[i];
            array[offset + 1] = current.glow[i];
            array[offset + 2] = current.pending[i];
            array[offset + 3] = current.halo[i];
          }
          stateAttr.needsUpdate = true;
        }
      }
      const mesh = noteInstancesRef.current;
      if (mesh) {
        for (let i = 0; i < mesh.count; i += 1) writeInstance(i);
        mesh.instanceMatrix.needsUpdate = true;
        if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
      }
    } else {
      // RAF eases the current arrays toward the new base/trace targets.
      stateAnimatingRef.current = true;
    }
  }, [
    placement,
    brainDisplay,
    themeMode,
    themeStyle,
    activeTitleLower,
    focus,
    effectiveTraceGlow,
    accentLightHex,
    webglFailed,
    writeInstance,
    binaryBrain.focus,
    binaryBrain.trace,
    binaryBrain.activeIndex,
  ]);

  // ── Density-compensated exposure + live bioluminescence toggle ────────────
  // Runs after the content/tract effects so freshly built materials always
  // pick up the current exposure. Toggling bioluminescence only mutates
  // uniforms/blending and pass state — no GPU resources are recreated.
  useEffect(() => {
    const renderer = rendererRef.current;
    if (!renderer) return;
    const dark = themeMode === 'dark';
    const glowOn = dark && bioluminescence;
    renderer.toneMappingExposure = exposure.toneMappingExposure;

    const bloom = bloomPassRef.current;
    if (bloom) {
      bloom.strength = exposure.bloomStrength;
      bloom.radius = exposure.bloomRadius;
      bloom.threshold = exposure.bloomThreshold;
      bloom.enabled = glowOn;
    }

    const blendMode = glowOn ? THREE.AdditiveBlending : THREE.NormalBlending;
    const applyBlend = (material: THREE.Material | null) => {
      if (!material || material.blending === blendMode) return;
      material.blending = blendMode;
      material.needsUpdate = true;
    };
    applyBlend(cortexMaterialRef.current);
    applyBlend(threadMaterialRef.current);

    // Live bioluminescence toggle: update the cortical dust/thread look in
    // place (no geometry rebuild) so OFF stays visible and unsaturated on
    // Dark and Pure Black while ON keeps the cool bioluminescent mist.
    const look = cortexLook(dark, bioluminescence, brainDisplay);
    const cortexMat = cortexMaterialRef.current;
    if (cortexMat) {
      cortexMat.uniforms.uColorDeep.value.set(look.deep);
      cortexMat.uniforms.uColorCrest.value.set(look.crest);
      cortexMat.uniforms.uSize.value = look.size;
      cortexMat.uniforms.uSizeMax.value = look.sizeMax;
      cortexMat.uniforms.uOpacity.value =
        look.opacity * highlightScalarsRef.current.cortexFactor;
    }
    const threadMat = threadMaterialRef.current;
    if (threadMat) {
      threadMat.color.set(look.threadColor);
      threadMat.opacity = look.threadOpacity;
    }

    const livingMat = livingMaterialRef.current;
    if (livingMat) {
      livingMat.uniforms.uAccentLight.value.set(accentLightHex);
      livingMat.uniforms.uOpacity.value = dark ? 1 : 0.95;
      livingMat.uniforms.uHdrScale.value = dark || !bioluminescence ? 1 : 0.45;
      livingMat.uniforms.uWhiteHot.value = glowOn ? exposure.whiteHot : 0;
      livingMat.uniforms.uEnergyScale.value = exposure.energyScale * (dark ? 1 : LIGHT_NODE_ENERGY);
      livingMat.uniforms.uHdrPeak.value = exposure.hdrPeak;
      applyBlend(livingMat);
    }

    const impostorMat = nodeImpostorMaterialRef.current;
    if (impostorMat) {
      impostorMat.uniforms.uAccentLight.value.set(accentLightHex);
      impostorMat.uniforms.uOpacity.value = dark ? 1 : 0.95;
      impostorMat.uniforms.uHdrScale.value = dark || !bioluminescence ? 1 : 0.45;
      impostorMat.uniforms.uWhiteHot.value = glowOn ? exposure.whiteHot : 0;
      impostorMat.uniforms.uHdrPeak.value = exposure.hdrPeak;
      const viewport = viewportPxRef.current;
      if (viewport.height > 0) impostorMat.uniforms.uViewportHeight.value = viewport.height;
      applyBlend(impostorMat);
    }

    applyBlend(tractMaterialRef.current);
    applyBlend(pulseMaterialRef.current);

    const mesh = noteInstancesRef.current;
    if (mesh && stateArraysRef.current) {
      for (let i = 0; i < mesh.count; i += 1) writeInstance(i);
      mesh.instanceMatrix.needsUpdate = true;
      if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
    }
  }, [
    exposure,
    bioluminescence,
    themeMode,
    accentLightHex,
    brainDisplay,
    placement,
    graphData,
    webglFailed,
    writeInstance,
  ]);

  // ── Theme clear color / auto-rotate controls ──────────────────────────────
  useEffect(() => {
    const renderer = rendererRef.current;
    if (!renderer) return;
    renderer.setClearColor(bgHex, 1);
  }, [bgHex, webglFailed]);

  useEffect(() => {
    setAutoRotate(autoRotateOnLoad && !prefersReducedMotion);
  }, [autoRotateOnLoad, prefersReducedMotion]);

  useEffect(() => {
    const controls = controlsRef.current;
    if (!controls) return;
    controls.autoRotateSpeed = autoRotateSpeed;
  }, [autoRotateSpeed, webglFailed]);

  const handleResetCamera = useCallback(() => {
    const camera = cameraRef.current;
    const controls = controlsRef.current;
    if (!camera || !controls) return;
    if (reduceMotionRef.current) {
      resetAnimRef.current = null;
      camera.position.copy(HOME_POSITION);
      controls.target.copy(HOME_TARGET);
      controls.update();
      invalidate();
      return;
    }
    invalidate();
    resetAnimRef.current = {
      start: performance.now(),
      duration: 600,
      fromPos: camera.position.clone(),
      fromTarget: controls.target.clone(),
    };
  }, [invalidate]);

  // Every commit may have changed something the frame reads (data, placement,
  // theme, colours, sizes, focus, trace, settings), so each one redraws once.
  // Declared after the effects above, which prepare what that frame draws.
  useEffect(() => {
    invalidate();
  });

  const withPaneClose = (items: ContextMenuEntry[]): ContextMenuEntry[] => {
    if (!onClose) return items;
    return [
      ...items,
      { kind: 'separator', id: 'sep-close-graph-pane' },
      { kind: 'item', id: 'close-graph-pane', label: 'Close Graph Pane', icon: X, onSelect: onClose },
    ];
  };

  // A right click on a binary node whose record is still on its way: look it up
  // and open the menu there, unless the user has done something else meanwhile.
  const openMenuWhenFound = (index: number, x: number, y: number) => {
    let live = true;
    const events = ['pointerdown', 'wheel', 'keydown', 'contextmenu', 'blur', 'resize'] as const;
    const onMove = (event: PointerEvent) => {
      if (Math.hypot(event.clientX - x, event.clientY - y) > 6) cancel();
    };
    const cancel = () => {
      live = false;
      events.forEach((type) => window.removeEventListener(type, cancel, true));
      window.removeEventListener('pointermove', onMove, true);
    };
    events.forEach((type) => window.addEventListener(type, cancel, true));
    window.addEventListener('pointermove', onMove, true);
    pendingMenuRef.current = cancel;
    void lookupNodeRef.current?.(index).then((node) => {
      const wanted = live;
      cancel();
      // No node: the lookup was stale or the graph was replaced.
      if (!wanted || !node || !buildNodeContextMenu) return;
      openContextMenu({ x, y, ariaLabel: 'Graph actions', items: withPaneClose(buildNodeContextMenu(node)) });
    });
  };

  useContextMenu('graph', (event, target) => {
    pendingMenuRef.current?.();
    if (!target) return null;
    if (!target.closest?.('.graph-canvas') || target.closest?.('button, a')) return 'suppress';
    const mouse = event as MouseEvent;
    const index = pickAtRef.current?.(mouse.clientX, mouse.clientY) ?? -1;
    const node = index >= 0 ? nodesByIndexRef.current[index] : undefined;
    // Not looked up yet (hovering normally does it): no menu for the wrong node.
    if (!node && index >= 0 && isBinary) {
      openMenuWhenFound(index, mouse.clientX, mouse.clientY);
      return 'suppress';
    }
    if (node && buildNodeContextMenu) {
      return { ariaLabel: 'Graph actions', items: withPaneClose(buildNodeContextMenu(node)) };
    }
    if (buildEmptyContextMenu) {
      return {
        ariaLabel: 'Graph actions',
        items: withPaneClose(
          buildEmptyContextMenu({
            onReset: handleResetCamera,
            autoRotate,
            onToggleAutoRotate: () => setAutoRotate((value) => !value),
          }),
        ),
      };
    }
    return 'suppress';
  });

  return (
    <div
      data-region="graph"
      className="flex-1 bg-neutral-950/20 border-r border-slate-900/60 flex flex-col h-full relative select-none overflow-hidden"
    >
      <div className="graph-header px-6 py-3.5 border-b border-slate-900/60 bg-slate-950/20 shrink-0">
        <div className="graph-header-title flex items-center gap-2">
          <Network className="w-4 h-4 text-brand-400 shrink-0" aria-hidden="true" />
          <h2 className="ui-heading text-sm font-semibold text-slate-100">Knowledge Network</h2>
        </div>
        <div className="graph-header-controls text-xs text-slate-500 font-medium flex items-center gap-2">
          {toolbarExtra}
          <span className="graph-hint">Drag to rotate • Scroll to zoom • Right-drag to pan</span>
          <button
            type="button"
            onClick={() => setAutoRotate((value) => !value)}
            title="Slowly rotate the camera around the graph"
            aria-label="Auto-rotate camera"
            aria-pressed={autoRotate}
            className={`graph-icon-btn p-1.5 rounded-md border transition-colors flex items-center gap-1 ${
              autoRotate
                ? 'bg-brand-500/20 border-brand-500/50 text-brand-400'
                : 'bg-slate-900/60 border-slate-800/80 text-slate-400 hover:text-brand-400 hover:border-brand-500/50'
            }`}
          >
            <Orbit className="w-3.5 h-3.5" filled={autoRotate} aria-hidden="true" />
          </button>
          <button
            type="button"
            onClick={handleResetCamera}
            title="Reset camera to fit all nodes in view"
            aria-label="Reset camera"
            className="graph-icon-btn p-1.5 rounded-md bg-slate-900/60 border border-slate-800/80 text-slate-400 hover:text-brand-400 hover:border-brand-500/50 transition-colors flex items-center gap-1"
          >
            <Home className="w-3.5 h-3.5" aria-hidden="true" />
          </button>
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              title="Close graph pane"
              aria-label="Close graph pane"
              className="graph-icon-btn graph-pane-close p-1.5 rounded-md bg-slate-900/60 border border-slate-800/80 text-slate-400 hover:text-brand-400 hover:border-brand-500/50 transition-colors flex items-center gap-1"
            >
              <X className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          )}
        </div>
      </div>
      <div
        ref={containerRef}
        data-brain-graph
        data-graph-backdrop={backdrop?.scene ?? 'none'}
        data-brain-node-count={placement.count}
        data-brain-source={isBinary ? 'binary' : 'graph'}
        data-brain-display={brainDisplay}
        data-node-color={accent}
        data-brain-node-size={normalizedBrainNodeSize}
        data-bioluminescence={bioluminescence ? 'true' : 'false'}
        className="graph-canvas brain-canvas flex-1 overflow-hidden relative"
        style={{ backgroundColor: bgHex }}
        title="Drag to rotate • Scroll to zoom • Right-drag to pan"
      >
        <div ref={hostRef} className="absolute inset-0 overflow-hidden" />
        {focusOverlay}
        {binary && !binaryBrain.loadId && !layoutError && (
          <GraphStatus data-brain-loading>Loading {binary.noteCount.toLocaleString()} notes…</GraphStatus>
        )}
        {layoutError && (
          <div
            role="alert"
            data-brain-error
            className="absolute left-1/2 top-4 z-20 flex -translate-x-1/2 items-center gap-3 rounded-xl border border-slate-700/70 bg-slate-900/95 px-3.5 py-2 text-[11px] text-slate-300 shadow-lg"
          >
            <span className="max-w-[320px]">Could not build the Brain graph: {layoutError}</span>
            <button
              type="button"
              className="rounded px-2 py-1 text-[11px] font-medium text-brand-300 hover:bg-brand-500/10"
              onClick={retryLayout}
            >
              Retry
            </button>
          </div>
        )}
        {tooltip && (
          <div
            className="absolute z-10 pointer-events-none bg-slate-900/95 border border-slate-700/80 rounded-lg px-3 py-2 shadow-2xl backdrop-blur-sm"
            style={{
              left: tooltip.x + 14,
              top: tooltip.y - 8,
              transform: 'translateY(-100%)',
            }}
          >
            <div className="text-xs font-semibold text-slate-100 max-w-[220px] truncate">
              {tooltip.title}
            </div>
            <div className="text-xs text-slate-400 mt-0.5 flex items-center gap-1.5">
              <span
                className={`w-1.5 h-1.5 rounded-full ${
                  tooltip.exists
                    ? tooltip.title.toLowerCase() === activeTitleLower
                      ? 'bg-brand-500'
                      : 'bg-brand-400'
                    : 'bg-slate-600'
                }`}
              />
              {tooltip.linksCount} connection{tooltip.linksCount === 1 ? '' : 's'}
              {!tooltip.exists && ' \u2022 uncreated'}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
