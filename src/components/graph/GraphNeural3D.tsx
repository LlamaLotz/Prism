/**
 * GraphNeural3D — static Galaxy GPU point-cloud view of the vault's
 * EmbeddingGemma projection.
 *
 * Notes are drawn as one THREE.Points cloud with a custom ShaderMaterial
 * (crisp AA discs: Industrial rings / Liquid Glass soft translucent), and
 * block satellites as an optional second Points cloud. Coordinates arrive
 * normalized to [-1, 1] from `get_neural_projection_binary`; labels are never
 * painted into canvases — hover metadata comes from `get_neural_hover_meta`
 * and only ever shows title, block heading/anchor, folder and date.
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import type { NoteFile } from '../../types';
import {
  useContextMenu,
  type ContextMenuEntry,
} from '../../services/contextMenuBus';
import {
  FLAG_GEOMETRIC_FALLBACK,
  type NeuralHoverMetaItem,
  type NeuralPalette,
  type ParsedNeuralBinary,
} from '../../services/neuralBinary';
import { Home, Network, Orbit, X } from '../icons';
import { GraphStatus } from './GraphStatus';
import { GraphBackdrop3D } from './graphBackdrop3d';
import {
  buildNeuralSpatialGrid,
  pickNeuralPoint,
  type NeuralSpatialGrid,
} from './neuralSpatialIndex';
import { useNeuralProjection } from './useNeuralProjection';
import { registerAmbient, type AmbientHandle } from '../../lib/ambient';
import { usePrefersReducedMotion } from '../../utils/usePrefersReducedMotion';
import type { BackdropLook } from '../backdrop/scenes';

export interface GraphNeural3DProps {
  activeNote: NoteFile | null;
  onSelectNoteByTitle: (title: string, blockId?: string, line?: number) => void;
  toolbarExtra?: React.ReactNode;
  /** Close the graph pane when the workspace is split. */
  onClose?: () => void;
  autoRotateOnLoad?: boolean;
  autoRotateSpeed?: number;
  themeStyle?: 'industrial' | 'gloss';
  themeMode?: 'dark' | 'light';
  darkVariant?: 'default' | 'pure-black';
  /** Request block satellite geometry (`includeBlocks: true`). */
  neuralShowBlocks?: boolean;
  /** Enable glow rendering for the point cloud. */
  neuralGlow?: boolean;
  /** Palette for folder colors. */
  neuralPalette?: NeuralPalette;
  /** Persist the Blocks dock toggle back into appearance settings. */
  onNeuralShowBlocksChange?: (value: boolean) => void;
  /** Switch back to the regular 3D link graph from the neural dock. */
  onSelectGraph3dStyle?: (style: 'regular' | 'neural') => void;
  /** Scene behind the graph; null or absent draws nothing. */
  backdrop?: BackdropLook | null;
  /** Focus chip rendered above the canvas by the container. */
  focusOverlay?: React.ReactNode;
  /** Vault path used to scope projection progress events. */
  vaultPath?: string;
  buildEmptyContextMenu?: (options: {
    onReset: () => void;
    autoRotate?: boolean;
    onToggleAutoRotate?: () => void;
  }) => ContextMenuEntry[];
}

interface TooltipState {
  x: number;
  y: number;
  meta: NeuralHoverMetaItem;
}

interface PickHit {
  kind: 'note' | 'block';
  /** Index into the rendered Points cloud. */
  localIndex: number;
  /** Index in the binary's note/block arrays (used for hover metadata). */
  sourceIndex: number;
  distanceSq: number;
}

interface NeuralGrids {
  notes: NeuralSpatialGrid;
  blocks: NeuralSpatialGrid | null;
  blockSource: Uint32Array;
  noteWorld: Float32Array;
}

interface ResetAnim {
  start: number;
  duration: number;
  fromPos: THREE.Vector3;
  fromTarget: THREE.Vector3;
}

interface MaterialSet {
  note: THREE.ShaderMaterial | null;
  block: THREE.ShaderMaterial | null;
}

const CAMERA_FOV = 42;
const HOME_POSITION = new THREE.Vector3(4.35, 2.0, 4.1);
const HOME_TARGET = new THREE.Vector3(0, 0, 0);
const REF_DISTANCE = HOME_POSITION.distanceTo(HOME_TARGET);
const POSITION_SCALE = 2.2;
const BLOCK_DELTA_SCALE = 0.5;
const PICK_RADIUS_NOTE = 0.055;
const PICK_RADIUS_BLOCK = 0.045;

// Dark-background and light-background stops for each palette.
const PALETTE_STOPS: Record<NeuralPalette, { dark: string[]; light: string[] }> = {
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

const isNeuralPalette = (value: unknown): value is NeuralPalette =>
  typeof value === 'string' && value in PALETTE_STOPS;

const paletteColors = (palette: NeuralPalette, dark: boolean): THREE.Color[] => {
  const key = isNeuralPalette(palette) ? palette : 'prism-cyan';
  const stops = dark ? PALETTE_STOPS[key].dark : PALETTE_STOPS[key].light;
  return stops.map((hex) => new THREE.Color(hex));
};

const samplePalette = (stops: THREE.Color[], t: number, out: THREE.Color): THREE.Color => {
  const clamped = Math.min(0.9999, Math.max(0, Number.isFinite(t) ? t : 0.5));
  const scaled = clamped * (stops.length - 1);
  const index = Math.floor(scaled);
  const frac = scaled - index;
  const a = stops[index];
  const b = stops[Math.min(stops.length - 1, index + 1)];
  return out.copy(a).lerp(b, frac);
};

const formatNeuralDate = (updatedAtSec: number): string => {
  if (!Number.isFinite(updatedAtSec) || updatedAtSec <= 0) return '';
  try {
    return new Date(updatedAtSec * 1000).toLocaleDateString(undefined, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
    });
  } catch {
    return '';
  }
};

const POINT_VERTEX = /* glsl */ `
uniform float uPixelRatio;
uniform float uRefDist;
uniform float uSize;
uniform float uGlow;
uniform float uHoverIndex;
uniform float uActiveIndex;
attribute vec3 aColor;
attribute float aSize;
attribute float aIndex;
varying vec3 vColor;
varying float vHover;
varying float vActive;
void main() {
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  float dist = max(0.5, -mv.z);
  float isHover = step(abs(aIndex - uHoverIndex), 0.5);
  float isActive = step(abs(aIndex - uActiveIndex), 0.5);
  float size = aSize * uSize * (1.0 + isHover * 0.9 + isActive * 0.35 + uGlow * 0.35);
  gl_PointSize = clamp(size * (uRefDist / dist) * uPixelRatio, 2.0, 48.0);
  gl_Position = projectionMatrix * mv;
  vColor = aColor;
  vHover = isHover;
  vActive = isActive;
}
`;

const POINT_FRAGMENT = /* glsl */ `
uniform float uGlow;
uniform float uSharp;
uniform float uOpacity;
varying vec3 vColor;
varying float vHover;
varying float vActive;
void main() {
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
  float highlight = clamp(vHover, 0.0, 1.0) * 0.3 + clamp(vActive, 0.0, 1.0) * 0.14;
  if (uSharp > 0.5) {
    col *= 0.86 + 0.34 * inner + uGlow * 0.65;
    col = mix(col, vec3(1.0), rim * 0.32 + highlight);
    alpha = disc * (0.78 + 0.18 * inner);
  } else {
    col *= 0.82 + 0.45 * glass + uGlow * 0.55;
    float spec = smoothstep(0.42, 0.0, length(c - vec2(-0.26, 0.3)));
    col = mix(col, vec3(1.0), spec * 0.34 + highlight);
    alpha = disc * (0.38 + 0.52 * glass);
  }
  float halo = pow(max(0.0, 1.0 - d), 2.6) * uGlow;
  col += vColor * halo * 0.9 + vec3(1.0) * halo * 0.12;
  alpha += halo * 0.32;
  if (alpha < 0.012) discard;
  gl_FragColor = vec4(col, clamp(alpha * uOpacity, 0.0, 1.0));
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

const clearGroup = (group: THREE.Group): void => {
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
};

export const GraphNeural3D: React.FC<GraphNeural3DProps> = ({
  activeNote,
  onSelectNoteByTitle,
  toolbarExtra,
  onClose,
  autoRotateOnLoad = false,
  autoRotateSpeed = 0.67,
  themeStyle = 'industrial',
  themeMode = 'dark',
  darkVariant = 'default',
  neuralShowBlocks = false,
  neuralGlow = false,
  neuralPalette = 'prism-cyan',
  onNeuralShowBlocksChange,
  onSelectGraph3dStyle,
  backdrop = null,
  focusOverlay,
  vaultPath = '',
  buildEmptyContextMenu,
}) => {
  const prefersReducedMotion = usePrefersReducedMotion();
  const reduceMotionRef = useRef(prefersReducedMotion);
  reduceMotionRef.current = prefersReducedMotion;

  const isDark = themeMode === 'dark';
  const isGlass = themeStyle === 'gloss';
  const palette = isNeuralPalette(neuralPalette) ? neuralPalette : 'prism-cyan';
  const activeNotePath = activeNote?.path ?? activeNote?.relativePath ?? null;

  const {
    binary,
    activeNoteIndex,
    loading,
    computing,
    progress,
    error,
    message,
    layoutKind,
    includeBlocks,
    setIncludeBlocks,
    recompute,
    retry,
    getHoverMeta,
  } = useNeuralProjection({
    activeNotePath,
    vaultPath,
    initialIncludeBlocks: neuralShowBlocks,
  });

  // Keep the hook's toggle in sync when appearance settings change, without
  // triggering a refetch on first mount (the hook already initialized from it).
  const blocksPropMountedRef = useRef(false);
  useEffect(() => {
    if (!blocksPropMountedRef.current) {
      blocksPropMountedRef.current = true;
      return;
    }
    setIncludeBlocks(neuralShowBlocks);
  }, [neuralShowBlocks, setIncludeBlocks]);

  const bgHex = isDark
    ? darkVariant === 'pure-black'
      ? '#000000'
      : '#030408'
    : isGlass
      ? '#eef0f3'
      : '#EDEDF0';

  const [webglFailed, setWebglFailed] = useState(false);
  const [autoRotate, setAutoRotate] = useState(false);
  const [tooltip, setTooltip] = useState<TooltipState | null>(null);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const rendererRef = useRef<THREE.WebGLRenderer | null>(null);
  const sceneRef = useRef<THREE.Scene | null>(null);
  const cameraRef = useRef<THREE.PerspectiveCamera | null>(null);
  const controlsRef = useRef<OrbitControls | null>(null);
  const contentGroupRef = useRef<THREE.Group | null>(null);
  const backdropRef = useRef<GraphBackdrop3D | null>(null);
  const ambientRef = useRef<AmbientHandle | null>(null);
  const gridsRef = useRef<NeuralGrids | null>(null);
  const materialsRef = useRef<MaterialSet>({ note: null, block: null });
  const resetAnimRef = useRef<ResetAnim | null>(null);
  const hoverRef = useRef<PickHit | null>(null);

  const invalidate = useCallback(() => ambientRef.current?.invalidate(), []);

  // Latest props/state for callbacks created once inside the WebGL effect.
  const onSelectRef = useRef(onSelectNoteByTitle);
  onSelectRef.current = onSelectNoteByTitle;
  const getHoverMetaRef = useRef(getHoverMeta);
  getHoverMetaRef.current = getHoverMeta;
  const activeIndexRef = useRef<number | null>(activeNoteIndex);
  activeIndexRef.current = activeNoteIndex;
  const autoRotateRef = useRef(autoRotate);
  autoRotateRef.current = autoRotate;
  const autoRotateSpeedRef = useRef(autoRotateSpeed);
  autoRotateSpeedRef.current = autoRotateSpeed;
  const bgHexRef = useRef(bgHex);
  bgHexRef.current = bgHex;
  const backdropPropRef = useRef(backdrop);
  backdropPropRef.current = backdrop;

  useEffect(() => {
    if (autoRotateOnLoad && !prefersReducedMotion) setAutoRotate(true);
  }, [autoRotateOnLoad, prefersReducedMotion]);

  // ── WebGL scene, controls, ambient loop, picking and pointer events ────────
  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({
        antialias: true,
        alpha: false,
        powerPreference: 'high-performance',
      });
    } catch (err) {
      console.warn('[neural] WebGL unavailable; cannot render point cloud.', err);
      setWebglFailed(true);
      return;
    }

    const pixelRatio = Math.min(window.devicePixelRatio || 1, 1.5);
    renderer.setPixelRatio(pixelRatio);
    renderer.setClearColor(bgHexRef.current, 1);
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
    controls.maxDistance = 16;
    controls.autoRotate = autoRotateRef.current && !reduceMotionRef.current;
    controls.autoRotateSpeed = autoRotateSpeedRef.current;
    controls.target.copy(HOME_TARGET);
    controls.update();

    const contentGroup = new THREE.Group();
    scene.add(contentGroup);

    rendererRef.current = renderer;
    sceneRef.current = scene;
    cameraRef.current = camera;
    controlsRef.current = controls;
    contentGroupRef.current = contentGroup;

    const sky = new GraphBackdrop3D(invalidate, true);
    backdropRef.current = sky;
    scene.add(sky.group);
    sky.setLook(backdropPropRef.current ?? null);

    const applySize = (width: number, height: number) => {
      sky.setSize(width, height);
      const w = Math.max(1, Math.round(width));
      const h = Math.max(1, Math.round(height));
      renderer.setSize(w, h, false);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
    };
    const initialRect = containerRef.current?.getBoundingClientRect();
    applySize(
      initialRect?.width || containerRef.current?.clientWidth || 800,
      initialRect?.height || containerRef.current?.clientHeight || 600,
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
    if (containerRef.current) resizeObserver.observe(containerRef.current);

    // ── Ray picking over the spatial voxel grids ────────────────────────────
    const raycaster = new THREE.Raycaster();
    const ndc = new THREE.Vector2();
    const pickHit = (clientX: number, clientY: number): PickHit | null => {
      const grids = gridsRef.current;
      if (!grids) return null;
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return null;
      if (
        clientX < rect.left ||
        clientX > rect.right ||
        clientY < rect.top ||
        clientY > rect.bottom
      ) {
        return null;
      }
      camera.updateMatrixWorld();
      ndc.set(
        ((clientX - rect.left) / rect.width) * 2 - 1,
        -((clientY - rect.top) / rect.height) * 2 + 1,
      );
      raycaster.setFromCamera(ndc, camera);
      const origin = raycaster.ray.origin;
      const dir = raycaster.ray.direction;
      const originArr: [number, number, number] = [origin.x, origin.y, origin.z];
      const dirArr: [number, number, number] = [dir.x, dir.y, dir.z];
      const maxDistance = raycaster.far;
      let best: PickHit | null = null;

      const noteHit = pickNeuralPoint(grids.notes, originArr, dirArr, maxDistance);
      if (noteHit) {
        best = {
          kind: 'note',
          localIndex: noteHit.index,
          sourceIndex: noteHit.index,
          distanceSq: noteHit.distanceSq,
        };
      }
      if (grids.blocks && grids.blocks.count > 0) {
        const blockHit = pickNeuralPoint(grids.blocks, originArr, dirArr, maxDistance);
        if (blockHit) {
          const sourceIndex = grids.blockSource[blockHit.index] ?? blockHit.index;
          if (!best || blockHit.distanceSq < best.distanceSq) {
            best = {
              kind: 'block',
              localIndex: blockHit.index,
              sourceIndex,
              distanceSq: blockHit.distanceSq,
            };
          }
        }
      }
      return best;
    };

    const setHoverUniforms = (hit: PickHit | null) => {
      const materials = materialsRef.current;
      if (materials.note) {
        materials.note.uniforms.uHoverIndex.value =
          hit && hit.kind === 'note' ? hit.localIndex : -1;
      }
      if (materials.block) {
        materials.block.uniforms.uHoverIndex.value =
          hit && hit.kind === 'block' ? hit.localIndex : -1;
      }
    };

    let hoverSeq = 0;
    let pointerInside = false;
    let lastClientX = 0;
    let lastClientY = 0;
    let downButton = -1;
    let downX = 0;
    let downY = 0;

    const resolveMeta = async (
      kind: 'note' | 'block',
      index: number,
    ): Promise<NeuralHoverMetaItem | undefined> => {
      const items = await getHoverMetaRef.current(kind, [index]);
      return (
        items.find((item) => item.kind === kind && item.index === index) ?? items[0]
      );
    };

    const clearHover = () => {
      hoverSeq += 1;
      hoverRef.current = null;
      setHoverUniforms(null);
      setTooltip(null);
      invalidate();
    };

    const requestHover = (hit: PickHit | null) => {
      const seq = ++hoverSeq;
      hoverRef.current = hit;
      setHoverUniforms(hit);
      invalidate();
      if (!hit) {
        setTooltip(null);
        return;
      }
      const { kind, sourceIndex } = hit;
      void resolveMeta(kind, sourceIndex)
        .then((meta) => {
          if (seq !== hoverSeq || !pointerInside || !meta) return;
          setTooltip({ x: lastClientX, y: lastClientY, meta });
        })
        .catch(() => undefined);
    };

    const onPointerMove = (event: PointerEvent) => {
      pointerInside = true;
      lastClientX = event.clientX;
      lastClientY = event.clientY;
      const hit = pickHit(event.clientX, event.clientY);
      const previous = hoverRef.current;
      if (
        hit &&
        previous &&
        hit.kind === previous.kind &&
        hit.sourceIndex === previous.sourceIndex
      ) {
        setTooltip((current) =>
          current ? { ...current, x: lastClientX, y: lastClientY } : current,
        );
        return;
      }
      if (!hit && !previous) return;
      requestHover(hit);
    };

    const onPointerLeave = () => {
      pointerInside = false;
      clearHover();
    };

    const onPointerDown = (event: PointerEvent) => {
      downButton = event.button;
      downX = event.clientX;
      downY = event.clientY;
    };

    const onPointerUp = (event: PointerEvent) => {
      if (downButton !== 0) {
        downButton = -1;
        return;
      }
      downButton = -1;
      if (event.button !== 0) return;
      if (Math.hypot(event.clientX - downX, event.clientY - downY) > 6) return;
      const hit = pickHit(event.clientX, event.clientY);
      if (!hit) return;
      const { kind, sourceIndex } = hit;
      void resolveMeta(kind, sourceIndex)
        .then((meta) => {
          if (!meta) return;
          if (kind === 'block') {
            onSelectRef.current(
              meta.notePath,
              meta.blockAnchor ?? undefined,
              meta.blockLine ?? undefined,
            );
          } else {
            onSelectRef.current(meta.notePath);
          }
        })
        .catch(() => undefined);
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

    // ── Draw-on-demand frame via the shared ambient scheduler ───────────────
    const frame = (now: number, _dt: number, _energy: number) => {
      let moving = false;
      const anim = resetAnimRef.current;
      if (anim) {
        const t = Math.min(1, Math.max(0, (now - anim.start) / anim.duration));
        const eased = t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
        camera.position.lerpVectors(anim.fromPos, HOME_POSITION, eased);
        controls.target.lerpVectors(anim.fromTarget, HOME_TARGET, eased);
        if (t >= 1) resetAnimRef.current = null;
        moving = true;
      }
      const wantAuto = autoRotateRef.current && !reduceMotionRef.current;
      controls.autoRotate = wantAuto;
      if (wantAuto) moving = true;
      if (controls.update()) moving = true;
      renderer.render(scene, camera);
      return moving;
    };

    ambientRef.current = registerAmbient({
      frame,
      isVisible: () => !document.hidden,
      drifts: () => !reduceMotionRef.current,
    });

    controls.addEventListener('change', invalidate);
    window.addEventListener('focus', invalidate);

    return () => {
      ambientRef.current?.dispose();
      ambientRef.current = null;
      resizeObserver.disconnect();
      controls.removeEventListener('change', invalidate);
      window.removeEventListener('focus', invalidate);
      canvas.removeEventListener('pointermove', onPointerMove);
      canvas.removeEventListener('pointerleave', onPointerLeave);
      canvas.removeEventListener('pointerdown', onPointerDown);
      canvas.removeEventListener('pointerup', onPointerUp);
      canvas.removeEventListener('pointercancel', onPointerCancel);
      canvas.removeEventListener('contextmenu', onContextMenu);
      sky.dispose();
      controls.dispose();
      renderer.dispose();
      try {
        renderer.forceContextLoss();
      } catch {
        // Nothing else to release if the context is already gone.
      }
      if (canvas.parentElement === host) host.removeChild(canvas);
      resetAnimRef.current = null;
      hoverRef.current = null;
      gridsRef.current = null;
      materialsRef.current = { note: null, block: null };
      rendererRef.current = null;
      sceneRef.current = null;
      cameraRef.current = null;
      controlsRef.current = null;
      contentGroupRef.current = null;
      backdropRef.current = null;
    };
  }, [invalidate]);

  // ── Build/rebuild the note and block point clouds ─────────────────────────
  useEffect(() => {
    const group = contentGroupRef.current;
    if (!group || webglFailed) return;
    if (!binary || binary.noteCount === 0) {
      gridsRef.current = null;
      materialsRef.current = { note: null, block: null };
      invalidate();
      return;
    }

    const noteCount = binary.noteCount;
    const noteWorld = new Float32Array(noteCount * 3);
    for (let i = 0; i < noteCount * 3; i += 1) {
      const value = binary.noteXYZ[i];
      noteWorld[i] = Number.isFinite(value) ? value * POSITION_SCALE : 0;
    }
    const noteGrid = buildNeuralSpatialGrid(noteWorld, PICK_RADIUS_NOTE);

    // Optional block satellites are computed once: parent note position plus
    // the cached local semantic delta. No per-frame uploads.
    const blockLocal: number[] = [];
    const blockWorldList: number[] = [];
    if (includeBlocks && binary.blockCount > 0) {
      for (let b = 0; b < binary.blockCount; b += 1) {
        const parent = binary.blockParentIdx[b];
        if (!Number.isFinite(parent) || parent >= noteCount) continue;
        const px = noteWorld[parent * 3];
        const py = noteWorld[parent * 3 + 1];
        const pz = noteWorld[parent * 3 + 2];
        const dx = binary.blockDeltaXYZ[b * 3];
        const dy = binary.blockDeltaXYZ[b * 3 + 1];
        const dz = binary.blockDeltaXYZ[b * 3 + 2];
        blockLocal.push(b);
        blockWorldList.push(
          px + (Number.isFinite(dx) ? dx : 0) * BLOCK_DELTA_SCALE,
          py + (Number.isFinite(dy) ? dy : 0) * BLOCK_DELTA_SCALE,
          pz + (Number.isFinite(dz) ? dz : 0) * BLOCK_DELTA_SCALE,
        );
      }
    }
    const blockCount = blockLocal.length;
    const blockWorld = new Float32Array(blockWorldList);
    const blockSource = Uint32Array.from(blockLocal);
    const blockGrid = blockCount > 0 ? buildNeuralSpatialGrid(blockWorld, PICK_RADIUS_BLOCK) : null;

    const stops = paletteColors(palette, isDark);
    const folderCount = binary.folderCount;
    const tempColor = new THREE.Color();

    const noteColors = new Float32Array(noteCount * 3);
    const noteSizes = new Float32Array(noteCount);
    const noteIndices = new Float32Array(noteCount);
    for (let i = 0; i < noteCount; i += 1) {
      const folderIdx = binary.noteFolderIdx[i] ?? 0;
      const folderT = folderCount > 1 ? (folderIdx % folderCount) / (folderCount - 1) : 0.35;
      const degree = binary.noteDegree[i] ?? 0;
      samplePalette(stops, folderT, tempColor);
      noteColors[i * 3] = tempColor.r;
      noteColors[i * 3 + 1] = tempColor.g;
      noteColors[i * 3 + 2] = tempColor.b;
      noteSizes[i] = 8.2 + Math.min(3.6, Math.log2(1 + degree) * 0.9);
      noteIndices[i] = i;
    }

    const noteGeometry = new THREE.BufferGeometry();
    noteGeometry.setAttribute('position', new THREE.BufferAttribute(noteWorld, 3));
    noteGeometry.setAttribute('aColor', new THREE.BufferAttribute(noteColors, 3));
    noteGeometry.setAttribute('aSize', new THREE.BufferAttribute(noteSizes, 1));
    noteGeometry.setAttribute('aIndex', new THREE.BufferAttribute(noteIndices, 1));
    noteGeometry.computeBoundingSphere();

    const makeMaterial = (
      sharp: number,
      hoverIndex: number,
      activeIndex: number,
    ): THREE.ShaderMaterial =>
      new THREE.ShaderMaterial({
        uniforms: {
          uPixelRatio: { value: Math.min(window.devicePixelRatio || 1, 1.5) },
          uRefDist: { value: REF_DISTANCE },
          uSize: { value: 1 },
          uGlow: { value: neuralGlow ? 1 : 0 },
          uSharp: { value: sharp },
          uOpacity: { value: 1 },
          uHoverIndex: { value: hoverIndex },
          uActiveIndex: { value: activeIndex },
        },
        vertexShader: POINT_VERTEX,
        fragmentShader: POINT_FRAGMENT,
        transparent: true,
        depthWrite: false,
        depthTest: true,
        blending: neuralGlow && isDark ? THREE.AdditiveBlending : THREE.NormalBlending,
      });

    const noteMaterial = makeMaterial(
      isGlass ? 0 : 1,
      -1,
      activeIndexRef.current ?? -1,
    );
    const notePoints = new THREE.Points(noteGeometry, noteMaterial);
    notePoints.frustumCulled = false;
    notePoints.renderOrder = 2;
    group.add(notePoints);

    let blockGeometry: THREE.BufferGeometry | null = null;
    let blockMaterial: THREE.ShaderMaterial | null = null;
    let blockPoints: THREE.Points | null = null;
    if (blockCount > 0 && blockGrid) {
      const blockColors = new Float32Array(blockCount * 3);
      const blockSizes = new Float32Array(blockCount);
      const blockIndices = new Float32Array(blockCount);
      const white = new THREE.Color(1, 1, 1);
      for (let j = 0; j < blockCount; j += 1) {
        const parent = binary.blockParentIdx[blockLocal[j]];
        const folderIdx = binary.noteFolderIdx[parent] ?? 0;
        const folderT = folderCount > 1 ? (folderIdx % folderCount) / (folderCount - 1) : 0.35;
        samplePalette(stops, folderT, tempColor).lerp(white, 0.42);
        blockColors[j * 3] = tempColor.r;
        blockColors[j * 3 + 1] = tempColor.g;
        blockColors[j * 3 + 2] = tempColor.b;
        blockSizes[j] = 5.2;
        blockIndices[j] = j;
      }
      blockGeometry = new THREE.BufferGeometry();
      blockGeometry.setAttribute('position', new THREE.BufferAttribute(blockWorld, 3));
      blockGeometry.setAttribute('aColor', new THREE.BufferAttribute(blockColors, 3));
      blockGeometry.setAttribute('aSize', new THREE.BufferAttribute(blockSizes, 1));
      blockGeometry.setAttribute('aIndex', new THREE.BufferAttribute(blockIndices, 1));
      blockGeometry.computeBoundingSphere();
      blockMaterial = makeMaterial(isGlass ? 0 : 1, -1, -1);
      blockPoints = new THREE.Points(blockGeometry, blockMaterial);
      blockPoints.frustumCulled = false;
      blockPoints.renderOrder = 3;
      group.add(blockPoints);
    }

    gridsRef.current = {
      notes: noteGrid,
      blocks: blockGrid,
      blockSource,
      noteWorld,
    };
    materialsRef.current = { note: noteMaterial, block: blockMaterial };
    hoverRef.current = null;
    setTooltip(null);
    invalidate();

    return () => {
      group.remove(notePoints);
      noteGeometry.dispose();
      noteMaterial.dispose();
      if (blockPoints && blockGeometry && blockMaterial) {
        group.remove(blockPoints);
        blockGeometry.dispose();
        blockMaterial.dispose();
      }
      if (materialsRef.current.note === noteMaterial) materialsRef.current.note = null;
      if (materialsRef.current.block === blockMaterial) materialsRef.current.block = null;
      if (gridsRef.current?.notes === noteGrid) gridsRef.current = null;
    };
  }, [
    binary,
    includeBlocks,
    palette,
    isDark,
    isGlass,
    neuralGlow,
    webglFailed,
    invalidate,
  ]);

  // Active-note highlight uniform (no geometry rebuild).
  useEffect(() => {
    const materials = materialsRef.current;
    if (materials.note) {
      materials.note.uniforms.uActiveIndex.value = activeNoteIndex ?? -1;
    }
    if (materials.block) {
      materials.block.uniforms.uActiveIndex.value = -1;
    }
    invalidate();
  }, [activeNoteIndex, binary, includeBlocks, invalidate]);

  // Clear color / backdrop changes.
  useEffect(() => {
    const renderer = rendererRef.current;
    if (!renderer) return;
    renderer.setClearColor(bgHex, 1);
    invalidate();
  }, [bgHex, webglFailed, invalidate]);

  useEffect(() => {
    backdropRef.current?.setLook(backdrop ?? null);
    invalidate();
  }, [backdrop, webglFailed, invalidate]);

  // Auto-rotate sync.
  useEffect(() => {
    const controls = controlsRef.current;
    if (!controls) return;
    controls.autoRotate = autoRotate && !prefersReducedMotion;
    controls.autoRotateSpeed = autoRotateSpeed;
    invalidate();
  }, [autoRotate, autoRotateSpeed, prefersReducedMotion, invalidate]);

  // Redraw once after every commit that may have changed what the frame reads.
  useEffect(() => {
    invalidate();
  });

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

  const withPaneClose = (items: ContextMenuEntry[]): ContextMenuEntry[] => {
    if (!onClose) return items;
    return [
      ...items,
      { kind: 'separator', id: 'sep-close-graph-pane' },
      {
        kind: 'item',
        id: 'close-graph-pane',
        label: 'Close Graph Pane',
        icon: X,
        onSelect: onClose,
      },
    ];
  };

  useContextMenu('graph', (_event, target) => {
    if (!target) return null;
    if (!target.closest?.('.graph-canvas') || target.closest?.('button, a')) {
      return 'suppress';
    }
    if (!buildEmptyContextMenu) return 'suppress';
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
  });

  const statusPill = useMemo(() => {
    if (computing) {
      const pct = Math.round(Math.max(0, Math.min(1, progress)) * 100);
      return { kind: 'computing', text: `Computing projection… ${pct}%` };
    }
    if (binary) {
      if (binary.noteCount === 0 || !binary.gemmaAvailable) {
        return {
          kind: 'empty',
          text: binary.gemmaAvailable
            ? 'No embedded notes yet'
            : 'EmbeddingGemma embeddings unavailable',
        };
      }
      if (
        (binary.flags & FLAG_GEOMETRIC_FALLBACK) !== 0 ||
        binary.geometricFallback ||
        layoutKind === 'geometric_fallback'
      ) {
        return {
          kind: 'geometric',
          text: 'Geometric layout · <16 embedded notes',
        };
      }
    }
    return null;
  }, [computing, progress, binary, layoutKind]);

  const toggleBlocks = () => {
    const next = !includeBlocks;
    setIncludeBlocks(next);
    onNeuralShowBlocksChange?.(next);
  };

  const handleRecompute = () => {
    const dim = binary?.matryoshkaDim === 128 ? 128 : 256;
    void recompute(dim);
  };

  return (
    <div
      data-region="graph"
      className="flex-1 bg-neutral-950/20 border-r border-slate-900/60 flex flex-col h-full relative select-none overflow-hidden"
    >
      <div className="graph-header px-6 py-3.5 border-b border-slate-900/60 bg-slate-950/20 shrink-0">
        <div className="graph-header-title flex items-center gap-2">
          <Network className="w-4 h-4 text-brand-400 shrink-0" aria-hidden="true" />
          <h2 className="ui-heading text-sm font-semibold text-slate-100">Neural View</h2>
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
        data-neural-graph=""
        data-neural-layout="galaxy"
        data-neural-blocks={includeBlocks ? 'true' : 'false'}
        data-neural-palette={palette}
        data-neural-glow={neuralGlow ? 'true' : 'false'}
        data-neural-computing={computing ? 'true' : 'false'}
        data-graph-backdrop={backdrop?.scene ?? 'none'}
        className="graph-canvas neural-canvas flex-1 overflow-hidden relative"
        style={{ backgroundColor: bgHex }}
        title="Drag to rotate • Scroll to zoom • Right-drag to pan"
      >
        <div ref={hostRef} className="absolute inset-0 overflow-hidden" />
        {focusOverlay}
        {loading && !binary && !error && (
          <GraphStatus data-neural-loading>Loading Neural projection…</GraphStatus>
        )}
        {statusPill && (
          <div
            role="status"
            data-neural-status={statusPill.kind}
            className="pointer-events-none absolute left-1/2 top-4 z-20 flex -translate-x-1/2 items-center gap-2 whitespace-nowrap rounded-xl border border-slate-700/70 bg-slate-900/95 px-3.5 py-2 text-[11px] font-medium text-slate-300 shadow-lg"
            title={message ?? undefined}
          >
            {statusPill.text}
          </div>
        )}
        {error && (
          <div
            role="alert"
            data-neural-error
            className="absolute left-1/2 top-4 z-20 flex -translate-x-1/2 items-center gap-3 rounded-xl border border-slate-700/70 bg-slate-900/95 px-3.5 py-2 text-[11px] text-slate-300 shadow-lg"
          >
            <span className="max-w-[320px]">Could not load the Neural View: {error}</span>
            <button
              type="button"
              className="rounded px-2 py-1 text-[11px] font-medium text-brand-300 hover:bg-brand-500/10"
              onClick={retry}
            >
              Retry
            </button>
          </div>
        )}
        {webglFailed && (
          <div
            role="alert"
            data-neural-webgl-error
            className="absolute left-1/2 top-1/2 z-20 -translate-x-1/2 -translate-y-1/2 rounded-xl border border-slate-700/70 bg-slate-900/95 px-3.5 py-2 text-[11px] text-slate-300 shadow-lg"
          >
            WebGL is not available for the Neural View.
          </div>
        )}
        <div
          className="neural-dock absolute bottom-4 left-1/2 z-20 flex -translate-x-1/2 items-center gap-1 rounded-2xl border border-slate-700/70 bg-slate-900/90 px-1.5 py-1 text-xs font-medium text-slate-300 shadow-xl backdrop-blur-sm"
          data-neural-dock
        >
          <button
            type="button"
            className="rounded-lg px-2.5 py-1 text-slate-300 transition-colors hover:bg-slate-800 hover:text-slate-100"
            title="Switch to the 3D link graph"
            onClick={() => onSelectGraph3dStyle?.('regular')}
          >
            Links
          </button>
          <span
            aria-current="true"
            data-neural-dock-active="galaxy"
            className="rounded-lg bg-brand-500/20 px-2.5 py-1 text-brand-300"
          >
            Galaxy
          </span>
          <button
            type="button"
            aria-pressed={includeBlocks}
            data-neural-blocks-toggle
            className={`rounded-lg px-2.5 py-1 transition-colors ${
              includeBlocks
                ? 'bg-brand-500/20 text-brand-300'
                : 'text-slate-300 hover:bg-slate-800 hover:text-slate-100'
            }`}
            title="Show embedding block satellites"
            onClick={toggleBlocks}
          >
            Blocks
          </button>
          <button
            type="button"
            disabled={computing}
            data-neural-recompute
            className="rounded-lg px-2.5 py-1 text-slate-300 transition-colors hover:bg-slate-800 hover:text-slate-100 disabled:cursor-not-allowed disabled:opacity-45"
            title="Recompute the embedding projection"
            onClick={handleRecompute}
          >
            Recompute
          </button>
        </div>
        {tooltip && (
          <div
            data-neural-tooltip
            className="absolute z-10 pointer-events-none bg-slate-900/95 border border-slate-700/80 rounded-lg px-3 py-2 shadow-2xl backdrop-blur-sm"
            style={{
              left: tooltip.x + 14,
              top: tooltip.y - 8,
              transform: 'translateY(-100%)',
            }}
          >
            <div
              data-neural-tooltip-title
              className="text-xs font-semibold text-slate-100 max-w-[220px] truncate"
            >
              {tooltip.meta.title}
            </div>
            {tooltip.meta.kind === 'block' &&
              (tooltip.meta.blockHeading || tooltip.meta.blockAnchor) && (
                <div
                  data-neural-tooltip-block
                  className="text-[11px] text-slate-300 mt-0.5 max-w-[220px] truncate"
                >
                  {tooltip.meta.blockHeading ?? 'Block'}
                  {tooltip.meta.blockAnchor
                    ? ` (#^${tooltip.meta.blockAnchor.replace(/^\^/, '')})`
                    : ''}
                </div>
              )}
            <div
              data-neural-tooltip-meta
              className="text-[11px] text-slate-400 mt-0.5 flex items-center gap-1.5"
            >
              <span data-neural-tooltip-folder>{tooltip.meta.folder || 'Root'}</span>
              {formatNeuralDate(tooltip.meta.updatedAtSec) && (
                <>
                  <span aria-hidden="true">•</span>
                  <span data-neural-tooltip-date>
                    {formatNeuralDate(tooltip.meta.updatedAtSec)}
                  </span>
                </>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};

export default GraphNeural3D;
