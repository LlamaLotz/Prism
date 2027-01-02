/**
 * GraphNeural3D — interactive GPU point-cloud view of the vault's
 * EmbeddingGemma projection with vertex-shader layout morphing (Galaxy,
 * Brain, Clusters, Lifelines), optional HDR Neural Glow bloom preset,
 * chronological timeline replay, monthly activity filter, and clickable
 * 3D folder trails.
 *
 * Labels are never painted into canvases — hover metadata comes from
 * `get_neural_hover_meta` and only ever shows title, block heading/anchor,
 * folder and date.
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { EffectComposer } from 'three/examples/jsm/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/examples/jsm/postprocessing/RenderPass.js';
import { UnrealBloomPass } from 'three/examples/jsm/postprocessing/UnrealBloomPass.js';
import { OutputPass } from 'three/examples/jsm/postprocessing/OutputPass.js';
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
import {
  buildBlockWorldPositions,
  buildFolderTrailIndices,
  buildMonthlyActivityBins,
  buildNeuralLayout,
  computeNeuralTimeBounds,
  type ClusterGroupBy,
  type MonthlyActivityBin,
  type NeuralLayoutInput,
  type NeuralLayoutMode,
} from './neuralLayouts';
import {
  computeNeuralExposure,
  createNeuralPointMaterial,
  createNeuralTrailMaterial,
  isNeuralPalette,
  neuralPaletteColors,
  sampleNeuralPalette,
} from './neuralShaders';
import { NeuralTimelineDock, type TimelineSpeed } from './NeuralTimelineDock';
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
  /** Persist the Glow dock toggle back into appearance settings. */
  onNeuralGlowChange?: (value: boolean) => void;
  /** Persist the Palette dock selector back into appearance settings. */
  onNeuralPaletteChange?: (value: NeuralPalette) => void;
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
  blockWorld: Float32Array;
}

interface CloudBuffers {
  noteGeometry: THREE.BufferGeometry;
  notePosA: Float32Array;
  notePosB: Float32Array;
  blockGeometry: THREE.BufferGeometry | null;
  blockParentPosA: Float32Array | null;
  blockParentPosB: Float32Array | null;
  blockSource: Uint32Array;
  blockWorld: Float32Array;
  binary: ParsedNeuralBinary;
}

interface TrailObjects {
  line: THREE.Line;
  geometry: THREE.BufferGeometry;
  material: THREE.ShaderMaterial;
  indices: Uint32Array;
  posA: Float32Array;
  posB: Float32Array;
}

interface ResetAnim {
  start: number;
  duration: number;
  fromPos: THREE.Vector3;
  fromTarget: THREE.Vector3;
}

interface MorphAnim {
  start: number;
  duration: number;
  targetNotePos: Float32Array;
}

interface MaterialSet {
  note: THREE.ShaderMaterial | null;
  block: THREE.ShaderMaterial | null;
}

const CAMERA_FOV = 42;
const HOME_POSITION = new THREE.Vector3(4.35, 2.0, 4.1);
const HOME_TARGET = new THREE.Vector3(0, 0, 0);
const REF_DISTANCE = HOME_POSITION.distanceTo(HOME_TARGET);
const PICK_RADIUS_NOTE = 0.055;
const PICK_RADIUS_BLOCK = 0.045;
const MORPH_DURATION_MS = 650;
const BASE_TIMELINE_DURATION_MS = 8000;
const NO_LIMIT_TIME = 1e12;

const smoothstep01 = (t: number): number => {
  const c = Math.max(0, Math.min(1, t));
  return c * c * (3 - 2 * c);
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

const formatShortMonthYear = (timestampSec: number): string => {
  if (!Number.isFinite(timestampSec) || timestampSec <= 0) return '';
  try {
    return new Date(timestampSec * 1000).toLocaleDateString(undefined, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
    });
  } catch {
    return '';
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
  onNeuralGlowChange,
  onNeuralPaletteChange,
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
  const activeNotePath = activeNote?.path ?? activeNote?.relativePath ?? null;

  const [glowOverride, setGlowOverride] = useState<boolean | null>(null);
  const [paletteOverride, setPaletteOverride] = useState<NeuralPalette | null>(null);
  const [bloomFailed, setBloomFailed] = useState(false);

  // Sync local overrides when controlled props change externally (e.g. Settings).
  const glowPropMountedRef = useRef(false);
  useEffect(() => {
    if (!glowPropMountedRef.current) {
      glowPropMountedRef.current = true;
      return;
    }
    setGlowOverride(null);
  }, [neuralGlow]);

  const palettePropMountedRef = useRef(false);
  useEffect(() => {
    if (!palettePropMountedRef.current) {
      palettePropMountedRef.current = true;
      return;
    }
    setPaletteOverride(null);
  }, [neuralPalette]);

  const effectiveGlow = glowOverride ?? neuralGlow;
  const effectivePalette: NeuralPalette = isNeuralPalette(paletteOverride ?? neuralPalette)
    ? (paletteOverride ?? neuralPalette)
    : 'prism-cyan';

  // Bloom only engages when Neural Glow is enabled in dark mode, motion is
  // allowed, and WebGL supports half-float render targets without errors.
  const useBloom = effectiveGlow && isDark && !prefersReducedMotion && !bloomFailed;

  const {
    binary,
    folderEntries,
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
  const [layoutMode, setLayoutMode] = useState<NeuralLayoutMode>('galaxy');
  const [clusterGroupBy, setClusterGroupBy] = useState<ClusterGroupBy>('folder');
  const [isMorphing, setIsMorphing] = useState(false);
  const [timelinePlaying, setTimelinePlaying] = useState(false);
  const [timelineProgress, setTimelineProgress] = useState(1);
  const [timelineSpeed, setTimelineSpeed] = useState<TimelineSpeed>(1);
  const [activeMonthKey, setActiveMonthKey] = useState<string | null>(null);
  const [activeFolderIdx, setActiveFolderIdx] = useState<number | null>(null);
  const [renderedBlockCount, setRenderedBlockCount] = useState(0);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const rendererRef = useRef<THREE.WebGLRenderer | null>(null);
  const sceneRef = useRef<THREE.Scene | null>(null);
  const cameraRef = useRef<THREE.PerspectiveCamera | null>(null);
  const controlsRef = useRef<OrbitControls | null>(null);
  const contentGroupRef = useRef<THREE.Group | null>(null);
  const backdropRef = useRef<GraphBackdrop3D | null>(null);
  const composerRef = useRef<EffectComposer | null>(null);
  const bloomPassRef = useRef<UnrealBloomPass | null>(null);
  const bloomFailedRef = useRef(false);
  const useBloomRef = useRef(useBloom);
  useBloomRef.current = useBloom;
  const ambientRef = useRef<AmbientHandle | null>(null);
  const gridsRef = useRef<NeuralGrids | null>(null);
  const cloudRef = useRef<CloudBuffers | null>(null);
  const trailRef = useRef<TrailObjects | null>(null);
  const materialsRef = useRef<MaterialSet>({ note: null, block: null });
  const resetAnimRef = useRef<ResetAnim | null>(null);
  const morphAnimRef = useRef<MorphAnim | null>(null);
  const currentMorphValueRef = useRef(0);
  const currentWorldRef = useRef<Float32Array | null>(null);
  const hoverRef = useRef<PickHit | null>(null);
  const layoutCacheRef = useRef<Map<string, Float32Array>>(new Map());
  const layoutModeRef = useRef<NeuralLayoutMode>(layoutMode);
  layoutModeRef.current = layoutMode;
  const clusterGroupByRef = useRef<ClusterGroupBy>(clusterGroupBy);
  clusterGroupByRef.current = clusterGroupBy;
  const lastBuiltKeyRef = useRef<string | null>(null);

  // Temporal / filter refs read directly by the ambient render loop & picker.
  const binaryRef = useRef<ParsedNeuralBinary | null>(binary);
  binaryRef.current = binary;
  const timelinePlayingRef = useRef(timelinePlaying);
  timelinePlayingRef.current = timelinePlaying;
  const timelineProgressRef = useRef(timelineProgress);
  const timelineSpeedRef = useRef<TimelineSpeed>(timelineSpeed);
  timelineSpeedRef.current = timelineSpeed;
  const lastReadoutCommitRef = useRef(0);

  const timeBounds = useMemo(
    () => (binary ? computeNeuralTimeBounds(binary.noteTimestampSec) : { minSec: 0, maxSec: 0, spanSec: 0, validCount: 0 }),
    [binary],
  );
  const timeBoundsRef = useRef(timeBounds);
  timeBoundsRef.current = timeBounds;

  const monthlyBins = useMemo(
    () => (binary ? buildMonthlyActivityBins(binary.noteTimestampSec) : []),
    [binary],
  );

  const activeMonthBin = useMemo(
    () => (activeMonthKey ? monthlyBins.find((bin) => bin.key === activeMonthKey) ?? null : null),
    [activeMonthKey, monthlyBins],
  );
  const activeMonthBinRef = useRef<MonthlyActivityBin | null>(activeMonthBin);
  activeMonthBinRef.current = activeMonthBin;
  const activeFolderIdxRef = useRef<number | null>(activeFolderIdx);
  activeFolderIdxRef.current = activeFolderIdx;

  // Derived fallback folder list if `get_neural_folders` returned empty but the
  // binary itself carries notes with folder indices.
  const dockFolders = useMemo(() => {
    if (folderEntries.length > 0) return folderEntries;
    if (!binary || binary.noteCount === 0 || binary.folderCount === 0) return [];
    const counts = new Uint32Array(binary.folderCount);
    for (let i = 0; i < binary.noteCount; i += 1) {
      const idx = binary.noteFolderIdx[i];
      if (idx < binary.folderCount) counts[idx] += 1;
    }
    const items = [];
    for (let f = 0; f < binary.folderCount; f += 1) {
      if (counts[f] > 0) {
        items.push({ index: f, path: `Folder ${f}`, name: `Folder ${f}`, count: counts[f] });
      }
    }
    return items;
  }, [folderEntries, binary]);

  // Clear cached layout buffers and stale filters when the binary snapshot changes.
  useEffect(() => {
    layoutCacheRef.current.clear();
    lastBuiltKeyRef.current = null;
    setActiveMonthKey((prev) =>
      prev && monthlyBins.some((bin) => bin.key === prev) ? prev : null,
    );
    if (binary && activeFolderIdx !== null && activeFolderIdx >= binary.folderCount) {
      setActiveFolderIdx(null);
    }
  }, [binary, monthlyBins, activeFolderIdx]);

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

  const getOrBuildLayout = useCallback(
    (source: ParsedNeuralBinary, mode: NeuralLayoutMode, groupBy: ClusterGroupBy): Float32Array => {
      const key = `${source.projectionVersion}:${source.noteCount}:${mode}:${mode === 'clusters' ? groupBy : 'na'}`;
      const cached = layoutCacheRef.current.get(key);
      if (cached) return cached;
      const layoutInput: NeuralLayoutInput = {
        noteCount: source.noteCount,
        noteXYZ: source.noteXYZ,
        noteFolderIdx: source.noteFolderIdx,
        noteTimestampSec: source.noteTimestampSec,
        folderCount: source.folderCount,
      };
      const built = buildNeuralLayout(mode, layoutInput, groupBy);
      layoutCacheRef.current.set(key, built);
      return built;
    },
    [],
  );

  // Sync temporal & folder uniforms directly to all active GPU materials.
  const syncFilterUniforms = useCallback(() => {
    const bounds = timeBoundsRef.current;
    const progressVal = timelineProgressRef.current;
    const playing = timelinePlayingRef.current;
    const cutoffActive = bounds.spanSec > 0 && progressVal < 0.9999;
    const cutoffRel = cutoffActive ? progressVal * bounds.spanSec : NO_LIMIT_TIME;
    const arrivalWindow = playing && cutoffActive ? Math.max(86400, bounds.spanSec * 0.08) : 0;

    const month = activeMonthBinRef.current;
    const windowActive = month !== null && bounds.validCount > 0;
    const windowStartRel = windowActive ? month.startSec - bounds.minSec : 0;
    const windowEndRel = windowActive ? month.endSec - bounds.minSec : NO_LIMIT_TIME;

    const folderVal = activeFolderIdxRef.current !== null ? activeFolderIdxRef.current : -1;

    const mats = [materialsRef.current.note, materialsRef.current.block];
    for (const mat of mats) {
      if (!mat) continue;
      mat.uniforms.uCutoffActive.value = cutoffActive ? 1 : 0;
      mat.uniforms.uCutoffTime.value = cutoffRel;
      mat.uniforms.uArrivalWindow.value = arrivalWindow;
      mat.uniforms.uWindowActive.value = windowActive ? 1 : 0;
      mat.uniforms.uWindowStart.value = windowStartRel;
      mat.uniforms.uWindowEnd.value = windowEndRel;
      mat.uniforms.uActiveFolderIdx.value = folderVal;
    }
    const trailMat = trailRef.current?.material;
    if (trailMat) {
      trailMat.uniforms.uCutoffActive.value = cutoffActive ? 1 : 0;
      trailMat.uniforms.uCutoffTime.value = cutoffRel;
      trailMat.uniforms.uWindowActive.value = windowActive ? 1 : 0;
      trailMat.uniforms.uWindowStart.value = windowStartRel;
      trailMat.uniforms.uWindowEnd.value = windowEndRel;
    }
  }, []);

  // Commit finished morph positions to attribute A, reset uMorph to 0, and
  // rebuild the spatial voxel grids for accurate picking in the new layout.
  const commitMorphTarget = useCallback((targetNotePos: Float32Array) => {
    const cloud = cloudRef.current;
    if (!cloud) return;

    cloud.notePosA.set(targetNotePos);
    cloud.notePosB.set(targetNotePos);
    (cloud.noteGeometry.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
    (cloud.noteGeometry.getAttribute('aPosB') as THREE.BufferAttribute).needsUpdate = true;
    cloud.noteGeometry.computeBoundingSphere();

    if (
      cloud.blockGeometry &&
      cloud.blockParentPosA &&
      cloud.blockParentPosB &&
      cloud.blockSource.length > 0
    ) {
      cloud.blockParentPosA.set(cloud.blockParentPosB);
      (cloud.blockGeometry.getAttribute('aParentPosA') as THREE.BufferAttribute).needsUpdate = true;
      buildBlockWorldPositions(
        targetNotePos,
        cloud.binary.blockParentIdx,
        cloud.binary.blockDeltaXYZ,
        cloud.blockSource,
        cloud.blockWorld,
      );
      (cloud.blockGeometry.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
      cloud.blockGeometry.computeBoundingSphere();
    }

    const trail = trailRef.current;
    if (trail) {
      trail.posA.set(trail.posB);
      (trail.geometry.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
      trail.geometry.computeBoundingSphere();
      trail.material.uniforms.uMorph.value = 0;
    }

    if (materialsRef.current.note) materialsRef.current.note.uniforms.uMorph.value = 0;
    if (materialsRef.current.block) materialsRef.current.block.uniforms.uMorph.value = 0;
    currentMorphValueRef.current = 0;
    currentWorldRef.current = targetNotePos;

    const noteGrid = buildNeuralSpatialGrid(targetNotePos, PICK_RADIUS_NOTE);
    const blockGrid =
      cloud.blockSource.length > 0
        ? buildNeuralSpatialGrid(cloud.blockWorld, PICK_RADIUS_BLOCK)
        : null;
    gridsRef.current = {
      notes: noteGrid,
      blocks: blockGrid,
      blockSource: cloud.blockSource,
      noteWorld: targetNotePos,
      blockWorld: cloud.blockWorld,
    };
  }, []);

  const commitMorphTargetRef = useRef(commitMorphTarget);
  commitMorphTargetRef.current = commitMorphTarget;
  const syncFilterUniformsRef = useRef(syncFilterUniforms);
  syncFilterUniformsRef.current = syncFilterUniforms;

  // Bake current interpolated position into A before starting a new morph mid-flight.
  const bakeCurrentMorph = useCallback(() => {
    const cloud = cloudRef.current;
    const m = smoothstep01(currentMorphValueRef.current);
    if (!cloud || m <= 0.0001) return;
    const oneMinus = 1 - m;
    for (let i = 0; i < cloud.notePosA.length; i += 1) {
      cloud.notePosA[i] = cloud.notePosA[i] * oneMinus + cloud.notePosB[i] * m;
    }
    (cloud.noteGeometry.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
    if (cloud.blockGeometry && cloud.blockParentPosA && cloud.blockParentPosB) {
      for (let i = 0; i < cloud.blockParentPosA.length; i += 1) {
        cloud.blockParentPosA[i] =
          cloud.blockParentPosA[i] * oneMinus + cloud.blockParentPosB[i] * m;
      }
      (cloud.blockGeometry.getAttribute('aParentPosA') as THREE.BufferAttribute).needsUpdate = true;
    }
    const trail = trailRef.current;
    if (trail) {
      for (let i = 0; i < trail.posA.length; i += 1) {
        trail.posA[i] = trail.posA[i] * oneMinus + trail.posB[i] * m;
      }
      (trail.geometry.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
    }
    currentMorphValueRef.current = 0;
  }, []);

  useEffect(() => {
    if (autoRotateOnLoad && !prefersReducedMotion) setAutoRotate(true);
  }, [autoRotateOnLoad, prefersReducedMotion]);

  // ── WebGL scene, controls, bloom composer, ambient loop & picking ─────────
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

    // HDR half-resolution bloom composer (mirrors GraphBrain3D.tsx fallback).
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
        const composer = new EffectComposer(renderer);
        composer.addPass(new RenderPass(scene, camera));
        const bloomPass = new UnrealBloomPass(
          new THREE.Vector2(1, 1),
          0.62,
          0.46,
          0.34,
        );
        composer.addPass(bloomPass);
        composer.addPass(new OutputPass());
        composerRef.current = composer;
        bloomPassRef.current = bloomPass;
      } else {
        bloomFailedRef.current = true;
        setBloomFailed(true);
      }
    } catch (err) {
      composerRef.current = null;
      bloomPassRef.current = null;
      bloomFailedRef.current = true;
      setBloomFailed(true);
      console.warn('[neural] HDR bloom unavailable; rendering directly.', err);
    }

    const sky = new GraphBackdrop3D(invalidate, true);
    backdropRef.current = sky;
    scene.add(sky.group);
    sky.setLook(backdropPropRef.current ?? null);

    const applySize = (width: number, height: number) => {
      sky.setSize(width, height);
      const w = Math.max(1, Math.round(width));
      const h = Math.max(1, Math.round(height));
      renderer.setSize(w, h, false);
      const composer = composerRef.current;
      const bloomPass = bloomPassRef.current;
      if (composer && !bloomFailedRef.current) {
        try {
          composer.setSize(w, h);
          // Half-resolution bloom target keeps GPU cost low at high note counts.
          bloomPass?.setSize(Math.max(1, Math.floor(w / 2)), Math.max(1, Math.floor(h / 2)));
        } catch (err) {
          bloomFailedRef.current = true;
          composerRef.current = null;
          bloomPassRef.current = null;
          setBloomFailed(true);
          console.warn('[neural] Bloom resize failed; falling back to direct rendering.', err);
        }
      }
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

    // ── Ray picking over the spatial voxel grids (skips hidden points) ──────
    const raycaster = new THREE.Raycaster();
    const ndc = new THREE.Vector2();
    const isNoteVisible = (noteIndex: number): boolean => {
      const src = binaryRef.current;
      if (!src || noteIndex < 0 || noteIndex >= src.noteCount) return false;
      const bounds = timeBoundsRef.current;
      const ts = src.noteTimestampSec[noteIndex] ?? 0;
      const progressVal = timelineProgressRef.current;
      if (bounds.spanSec > 0 && progressVal < 0.9999) {
        const cutoffSec = bounds.minSec + progressVal * bounds.spanSec;
        if (!Number.isFinite(ts) || ts <= 0 || ts > cutoffSec) return false;
      }
      const month = activeMonthBinRef.current;
      if (month && bounds.validCount > 0) {
        if (!Number.isFinite(ts) || ts <= 0 || ts < month.startSec || ts >= month.endSec) {
          return false;
        }
      }
      return true;
    };

    const pickHit = (clientX: number, clientY: number): PickHit | null => {
      const grids = gridsRef.current;
      const src = binaryRef.current;
      if (!grids || !src) return null;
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

      const filterActive =
        (timeBoundsRef.current.spanSec > 0 && timelineProgressRef.current < 0.9999) ||
        activeMonthBinRef.current !== null;

      const noteHit = pickNeuralPoint(
        grids.notes,
        originArr,
        dirArr,
        maxDistance,
        filterActive ? isNoteVisible : undefined,
      );
      if (noteHit) {
        best = {
          kind: 'note',
          localIndex: noteHit.index,
          sourceIndex: noteHit.index,
          distanceSq: noteHit.distanceSq,
        };
      }
      if (grids.blocks && grids.blocks.count > 0) {
        const blockHit = pickNeuralPoint(
          grids.blocks,
          originArr,
          dirArr,
          maxDistance,
          filterActive
            ? (localIdx) => {
                const b = grids.blockSource[localIdx];
                return b !== undefined && isNoteVisible(src.blockParentIdx[b]);
              }
            : undefined,
        );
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
    const frame = (now: number, dt: number, _energy: number) => {
      let moving = false;

      // 1. Camera reset animation.
      const anim = resetAnimRef.current;
      if (anim) {
        const t = Math.min(1, Math.max(0, (now - anim.start) / anim.duration));
        const eased = t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
        camera.position.lerpVectors(anim.fromPos, HOME_POSITION, eased);
        controls.target.lerpVectors(anim.fromTarget, HOME_TARGET, eased);
        if (t >= 1) resetAnimRef.current = null;
        moving = true;
      }

      // 2. GPU vertex-shader layout morph (0 ms CPU buffer uploads per frame).
      const morph = morphAnimRef.current;
      if (morph) {
        const t = Math.min(1, Math.max(0, (now - morph.start) / morph.duration));
        currentMorphValueRef.current = t;
        if (materialsRef.current.note) materialsRef.current.note.uniforms.uMorph.value = t;
        if (materialsRef.current.block) materialsRef.current.block.uniforms.uMorph.value = t;
        if (trailRef.current) trailRef.current.material.uniforms.uMorph.value = t;
        if (t >= 1) {
          const target = morph.targetNotePos;
          morphAnimRef.current = null;
          commitMorphTargetRef.current(target);
          setIsMorphing(false);
        } else {
          moving = true;
        }
      }

      // 3. Chronological timeline replay (direct GPU uniform update).
      if (timelinePlayingRef.current) {
        const bounds = timeBoundsRef.current;
        if (bounds.spanSec <= 0) {
          timelinePlayingRef.current = false;
          setTimelinePlaying(false);
        } else {
          const clampedDt = Math.min(100, Math.max(0, dt));
          const step = (clampedDt / BASE_TIMELINE_DURATION_MS) * timelineSpeedRef.current;
          const next = Math.min(1, timelineProgressRef.current + step);
          timelineProgressRef.current = next;
          if (next >= 1) {
            timelinePlayingRef.current = false;
            syncFilterUniformsRef.current();
            setTimelineProgress(1);
            setTimelinePlaying(false);
          } else {
            syncFilterUniformsRef.current();
            if (now - lastReadoutCommitRef.current >= 80) {
              lastReadoutCommitRef.current = now;
              setTimelineProgress(next);
            }
            moving = true;
          }
        }
      }

      // 4. Orbit auto-rotate & damping.
      const wantAuto = autoRotateRef.current && !reduceMotionRef.current;
      controls.autoRotate = wantAuto;
      if (wantAuto) moving = true;
      if (controls.update()) moving = true;

      // 5. Render: direct pass by default, half-res HDR bloom composer when Glow is on.
      const activeComposer = composerRef.current;
      if (useBloomRef.current && activeComposer && !bloomFailedRef.current) {
        try {
          activeComposer.render();
        } catch (err) {
          bloomFailedRef.current = true;
          composerRef.current = null;
          bloomPassRef.current = null;
          setBloomFailed(true);
          console.warn('[neural] Bloom render failed; falling back to direct rendering.', err);
          renderer.render(scene, camera);
        }
      } else {
        renderer.render(scene, camera);
      }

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
      composerRef.current = null;
      bloomPassRef.current = null;
      controls.dispose();
      renderer.dispose();
      try {
        renderer.forceContextLoss();
      } catch {
        // Nothing else to release if the context is already gone.
      }
      if (canvas.parentElement === host) host.removeChild(canvas);
      resetAnimRef.current = null;
      morphAnimRef.current = null;
      hoverRef.current = null;
      gridsRef.current = null;
      cloudRef.current = null;
      trailRef.current = null;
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
      cloudRef.current = null;
      materialsRef.current = { note: null, block: null };
      setRenderedBlockCount(0);
      invalidate();
      return;
    }

    const noteCount = binary.noteCount;
    const baseLayout = getOrBuildLayout(
      binary,
      layoutModeRef.current,
      clusterGroupByRef.current,
    );
    const notePosA = new Float32Array(baseLayout);
    const notePosB = new Float32Array(baseLayout);
    const noteGrid = buildNeuralSpatialGrid(notePosA, PICK_RADIUS_NOTE);

    // Relative timestamps in seconds avoid float32 precision loss around 1.7e9.
    const originSec = timeBounds.minSec;
    const noteTimestamps = new Float32Array(noteCount);
    const noteFolderFloats = new Float32Array(noteCount);
    for (let i = 0; i < noteCount; i += 1) {
      const ts = binary.noteTimestampSec[i] ?? 0;
      noteTimestamps[i] = Number.isFinite(ts) && ts > 0 ? ts - originSec : -1;
      noteFolderFloats[i] = binary.noteFolderIdx[i] ?? 0;
    }

    // Optional block satellites carry parent positions A/B and local delta so
    // layout morphing runs 100% in the vertex shader with zero per-frame uploads.
    const blockLocalList: number[] = [];
    if (includeBlocks && binary.blockCount > 0) {
      for (let b = 0; b < binary.blockCount; b += 1) {
        const parent = binary.blockParentIdx[b];
        if (!Number.isFinite(parent) || parent >= noteCount) continue;
        blockLocalList.push(b);
      }
    }
    const blockCount = blockLocalList.length;
    const blockSource = Uint32Array.from(blockLocalList);
    const blockWorld =
      blockCount > 0
        ? buildBlockWorldPositions(notePosA, binary.blockParentIdx, binary.blockDeltaXYZ, blockSource)
        : new Float32Array(0);
    const blockGrid =
      blockCount > 0 ? buildNeuralSpatialGrid(blockWorld, PICK_RADIUS_BLOCK) : null;
    setRenderedBlockCount(blockCount);

    const stops = neuralPaletteColors(effectivePalette, isDark);
    const folderCount = binary.folderCount;
    const tempColor = new THREE.Color();
    const exposure = computeNeuralExposure(noteCount, effectiveGlow);

    if (bloomPassRef.current) {
      bloomPassRef.current.strength = exposure.bloomStrength;
      bloomPassRef.current.radius = exposure.bloomRadius;
      bloomPassRef.current.threshold = exposure.bloomThreshold;
    }
    if (rendererRef.current) {
      rendererRef.current.toneMappingExposure = useBloom ? exposure.toneMappingExposure : 1.0;
    }

    const noteColors = new Float32Array(noteCount * 3);
    const noteSizes = new Float32Array(noteCount);
    const noteIndices = new Float32Array(noteCount);
    // Density-aware point size scaling keeps 10k+ clouds crisp instead of blown out.
    const baseNoteSize =
      noteCount > 2000
        ? Math.max(4.4, 8.2 / Math.pow(noteCount / 1000, 0.22))
        : 8.2;
    for (let i = 0; i < noteCount; i += 1) {
      const folderIdx = binary.noteFolderIdx[i] ?? 0;
      const folderT = folderCount > 1 ? (folderIdx % folderCount) / (folderCount - 1) : 0.35;
      const degree = binary.noteDegree[i] ?? 0;
      sampleNeuralPalette(stops, folderT, tempColor);
      noteColors[i * 3] = tempColor.r;
      noteColors[i * 3 + 1] = tempColor.g;
      noteColors[i * 3 + 2] = tempColor.b;
      noteSizes[i] = baseNoteSize + Math.min(3.4, Math.log2(1 + degree) * 0.8);
      noteIndices[i] = i;
    }

    const noteGeometry = new THREE.BufferGeometry();
    noteGeometry.setAttribute('position', new THREE.BufferAttribute(notePosA, 3));
    noteGeometry.setAttribute('aPosB', new THREE.BufferAttribute(notePosB, 3));
    noteGeometry.setAttribute('aColor', new THREE.BufferAttribute(noteColors, 3));
    noteGeometry.setAttribute('aSize', new THREE.BufferAttribute(noteSizes, 1));
    noteGeometry.setAttribute('aIndex', new THREE.BufferAttribute(noteIndices, 1));
    noteGeometry.setAttribute('aTimestamp', new THREE.BufferAttribute(noteTimestamps, 1));
    noteGeometry.setAttribute('aFolderIdx', new THREE.BufferAttribute(noteFolderFloats, 1));
    noteGeometry.computeBoundingSphere();

    const bounds = timeBoundsRef.current;
    const progressVal = timelineProgressRef.current;
    const cutoffActive = bounds.spanSec > 0 && progressVal < 0.9999;
    const month = activeMonthBinRef.current;
    const windowActive = month !== null && bounds.validCount > 0;

    const uniformBase = {
      pixelRatio: Math.min(window.devicePixelRatio || 1, 1.5),
      refDist: REF_DISTANCE,
      sharp: isGlass ? 0 : 1,
      glow: effectiveGlow,
      isDark,
      hdrOutput: useBloom,
      hoverIndex: -1,
      activeIndex: activeIndexRef.current ?? -1,
      exposure,
      cutoffActive,
      cutoffTime: cutoffActive ? progressVal * bounds.spanSec : NO_LIMIT_TIME,
      arrivalWindow: timelinePlayingRef.current && cutoffActive ? Math.max(86400, bounds.spanSec * 0.08) : 0,
      windowActive,
      windowStart: windowActive ? month.startSec - bounds.minSec : 0,
      windowEnd: windowActive ? month.endSec - bounds.minSec : NO_LIMIT_TIME,
      activeFolderIdx: activeFolderIdxRef.current !== null ? activeFolderIdxRef.current : -1,
    };

    const noteMaterial = createNeuralPointMaterial(false, uniformBase);
    const notePoints = new THREE.Points(noteGeometry, noteMaterial);
    notePoints.frustumCulled = false;
    notePoints.renderOrder = 2;
    group.add(notePoints);

    let blockGeometry: THREE.BufferGeometry | null = null;
    let blockMaterial: THREE.ShaderMaterial | null = null;
    let blockPoints: THREE.Points | null = null;
    let blockParentPosA: Float32Array | null = null;
    let blockParentPosB: Float32Array | null = null;

    if (blockCount > 0 && blockGrid) {
      blockParentPosA = new Float32Array(blockCount * 3);
      blockParentPosB = new Float32Array(blockCount * 3);
      const blockDeltaAttr = new Float32Array(blockCount * 3);
      const blockColors = new Float32Array(blockCount * 3);
      const blockSizes = new Float32Array(blockCount);
      const blockIndices = new Float32Array(blockCount);
      const blockTimestamps = new Float32Array(blockCount);
      const blockFolders = new Float32Array(blockCount);
      const white = new THREE.Color(1, 1, 1);
      const blockSizeBase = noteCount > 2000 ? 3.2 : 5.2;

      for (let j = 0; j < blockCount; j += 1) {
        const b = blockSource[j];
        const parent = binary.blockParentIdx[b];
        const p3 = parent * 3;
        const j3 = j * 3;
        const b3 = b * 3;
        blockParentPosA[j3] = notePosA[p3];
        blockParentPosA[j3 + 1] = notePosA[p3 + 1];
        blockParentPosA[j3 + 2] = notePosA[p3 + 2];
        blockParentPosB[j3] = notePosA[p3];
        blockParentPosB[j3 + 1] = notePosA[p3 + 1];
        blockParentPosB[j3 + 2] = notePosA[p3 + 2];
        const dx = binary.blockDeltaXYZ[b3];
        const dy = binary.blockDeltaXYZ[b3 + 1];
        const dz = binary.blockDeltaXYZ[b3 + 2];
        blockDeltaAttr[j3] = (Number.isFinite(dx) ? dx : 0) * 0.5;
        blockDeltaAttr[j3 + 1] = (Number.isFinite(dy) ? dy : 0) * 0.5;
        blockDeltaAttr[j3 + 2] = (Number.isFinite(dz) ? dz : 0) * 0.5;

        const folderIdx = binary.noteFolderIdx[parent] ?? 0;
        const folderT = folderCount > 1 ? (folderIdx % folderCount) / (folderCount - 1) : 0.35;
        sampleNeuralPalette(stops, folderT, tempColor).lerp(white, 0.42);
        blockColors[j3] = tempColor.r;
        blockColors[j3 + 1] = tempColor.g;
        blockColors[j3 + 2] = tempColor.b;
        blockSizes[j] = blockSizeBase;
        blockIndices[j] = j;
        blockTimestamps[j] = noteTimestamps[parent];
        blockFolders[j] = folderIdx;
      }

      blockGeometry = new THREE.BufferGeometry();
      blockGeometry.setAttribute('position', new THREE.BufferAttribute(blockWorld, 3));
      blockGeometry.setAttribute('aParentPosA', new THREE.BufferAttribute(blockParentPosA, 3));
      blockGeometry.setAttribute('aParentPosB', new THREE.BufferAttribute(blockParentPosB, 3));
      blockGeometry.setAttribute('aBlockDelta', new THREE.BufferAttribute(blockDeltaAttr, 3));
      blockGeometry.setAttribute('aColor', new THREE.BufferAttribute(blockColors, 3));
      blockGeometry.setAttribute('aSize', new THREE.BufferAttribute(blockSizes, 1));
      blockGeometry.setAttribute('aIndex', new THREE.BufferAttribute(blockIndices, 1));
      blockGeometry.setAttribute('aTimestamp', new THREE.BufferAttribute(blockTimestamps, 1));
      blockGeometry.setAttribute('aFolderIdx', new THREE.BufferAttribute(blockFolders, 1));
      blockGeometry.computeBoundingSphere();

      blockMaterial = createNeuralPointMaterial(true, {
        ...uniformBase,
        activeIndex: -1,
      });
      blockPoints = new THREE.Points(blockGeometry, blockMaterial);
      blockPoints.frustumCulled = false;
      blockPoints.renderOrder = 3;
      group.add(blockPoints);
    }

    cloudRef.current = {
      noteGeometry,
      notePosA,
      notePosB,
      blockGeometry,
      blockParentPosA,
      blockParentPosB,
      blockSource,
      blockWorld,
      binary,
    };
    currentWorldRef.current = notePosA;
    currentMorphValueRef.current = 0;
    morphAnimRef.current = null;
    setIsMorphing(false);
    lastBuiltKeyRef.current = `${layoutModeRef.current}:${clusterGroupByRef.current}`;

    gridsRef.current = {
      notes: noteGrid,
      blocks: blockGrid,
      blockSource,
      noteWorld: notePosA,
      blockWorld,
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
      if (cloudRef.current?.noteGeometry === noteGeometry) cloudRef.current = null;
    };
  }, [
    binary,
    includeBlocks,
    effectivePalette,
    isDark,
    isGlass,
    effectiveGlow,
    useBloom,
    webglFailed,
    timeBounds.minSec,
    getOrBuildLayout,
    invalidate,
  ]);

  // ── Trigger GPU vertex-shader morph when layoutMode or clusterGroupBy changes
  useEffect(() => {
    const cloud = cloudRef.current;
    if (!binary || !cloud || cloud.binary !== binary || webglFailed) return;
    const nextKey = `${layoutMode}:${clusterGroupBy}`;
    if (lastBuiltKeyRef.current === nextKey) return;
    lastBuiltKeyRef.current = nextKey;

    const targetNotePos = getOrBuildLayout(binary, layoutMode, clusterGroupBy);

    if (reduceMotionRef.current) {
      morphAnimRef.current = null;
      setIsMorphing(false);
      cloud.notePosB.set(targetNotePos);
      if (cloud.blockParentPosB) {
        for (let j = 0; j < cloud.blockSource.length; j += 1) {
          const parent = binary.blockParentIdx[cloud.blockSource[j]];
          const p3 = parent * 3;
          const j3 = j * 3;
          cloud.blockParentPosB[j3] = targetNotePos[p3];
          cloud.blockParentPosB[j3 + 1] = targetNotePos[p3 + 1];
          cloud.blockParentPosB[j3 + 2] = targetNotePos[p3 + 2];
        }
      }
      const trail = trailRef.current;
      if (trail) {
        for (let k = 0; k < trail.indices.length; k += 1) {
          const ni3 = trail.indices[k] * 3;
          const k3 = k * 3;
          trail.posB[k3] = targetNotePos[ni3];
          trail.posB[k3 + 1] = targetNotePos[ni3 + 1];
          trail.posB[k3 + 2] = targetNotePos[ni3 + 2];
        }
      }
      commitMorphTarget(targetNotePos);
      invalidate();
      return;
    }

    // If interrupting a morph in flight, bake current interpolated position into A.
    if (morphAnimRef.current) {
      bakeCurrentMorph();
    }

    // Upload target layout B once (0 ms CPU buffer uploads per frame during morph).
    cloud.notePosB.set(targetNotePos);
    (cloud.noteGeometry.getAttribute('aPosB') as THREE.BufferAttribute).needsUpdate = true;

    if (cloud.blockGeometry && cloud.blockParentPosB && cloud.blockSource.length > 0) {
      for (let j = 0; j < cloud.blockSource.length; j += 1) {
        const parent = binary.blockParentIdx[cloud.blockSource[j]];
        const p3 = parent * 3;
        const j3 = j * 3;
        cloud.blockParentPosB[j3] = targetNotePos[p3];
        cloud.blockParentPosB[j3 + 1] = targetNotePos[p3 + 1];
        cloud.blockParentPosB[j3 + 2] = targetNotePos[p3 + 2];
      }
      (cloud.blockGeometry.getAttribute('aParentPosB') as THREE.BufferAttribute).needsUpdate = true;
    }

    const trail = trailRef.current;
    if (trail) {
      for (let k = 0; k < trail.indices.length; k += 1) {
        const ni3 = trail.indices[k] * 3;
        const k3 = k * 3;
        trail.posB[k3] = targetNotePos[ni3];
        trail.posB[k3 + 1] = targetNotePos[ni3 + 1];
        trail.posB[k3 + 2] = targetNotePos[ni3 + 2];
      }
      (trail.geometry.getAttribute('aPosB') as THREE.BufferAttribute).needsUpdate = true;
      trail.material.uniforms.uMorph.value = 0;
    }

    if (materialsRef.current.note) materialsRef.current.note.uniforms.uMorph.value = 0;
    if (materialsRef.current.block) materialsRef.current.block.uniforms.uMorph.value = 0;
    currentMorphValueRef.current = 0;
    hoverRef.current = null;
    setTooltip(null);
    setIsMorphing(true);
    morphAnimRef.current = {
      start: performance.now(),
      duration: MORPH_DURATION_MS,
      targetNotePos,
    };
    invalidate();
  }, [
    binary,
    layoutMode,
    clusterGroupBy,
    webglFailed,
    getOrBuildLayout,
    bakeCurrentMorph,
    commitMorphTarget,
    invalidate,
  ]);

  // ── Chronological 3D Folder Trail (THREE.Line morphing with the points) ───
  useEffect(() => {
    const group = contentGroupRef.current;
    const cloud = cloudRef.current;
    if (!group || !binary || !cloud || activeFolderIdx === null || webglFailed) {
      return;
    }

    const indices = buildFolderTrailIndices(
      binary.noteFolderIdx,
      binary.noteTimestampSec,
      activeFolderIdx,
    );
    if (indices.length < 2) return;

    const vertexCount = indices.length;
    const posA = new Float32Array(vertexCount * 3);
    const posB = new Float32Array(vertexCount * 3);
    const colors = new Float32Array(vertexCount * 3);
    const timestamps = new Float32Array(vertexCount);

    const stops = neuralPaletteColors(effectivePalette, isDark);
    const folderT =
      binary.folderCount > 1
        ? (activeFolderIdx % binary.folderCount) / (binary.folderCount - 1)
        : 0.4;
    const baseCol = sampleNeuralPalette(stops, folderT, new THREE.Color());
    const oldestCol = baseCol.clone().multiplyScalar(isDark ? 0.35 : 0.55);
    const newestCol = baseCol.clone().lerp(new THREE.Color(1, 1, 1), isDark ? 0.65 : 0.15);
    const temp = new THREE.Color();
    const originSec = timeBounds.minSec;

    for (let k = 0; k < vertexCount; k += 1) {
      const ni = indices[k];
      const ni3 = ni * 3;
      const k3 = k * 3;
      posA[k3] = cloud.notePosA[ni3];
      posA[k3 + 1] = cloud.notePosA[ni3 + 1];
      posA[k3 + 2] = cloud.notePosA[ni3 + 2];
      posB[k3] = cloud.notePosB[ni3];
      posB[k3 + 1] = cloud.notePosB[ni3 + 1];
      posB[k3 + 2] = cloud.notePosB[ni3 + 2];

      const t = vertexCount > 1 ? k / (vertexCount - 1) : 1;
      temp.copy(oldestCol).lerp(newestCol, t);
      colors[k3] = temp.r;
      colors[k3 + 1] = temp.g;
      colors[k3 + 2] = temp.b;

      const ts = binary.noteTimestampSec[ni] ?? 0;
      timestamps[k] = Number.isFinite(ts) && ts > 0 ? ts - originSec : -1;
    }

    const geometry = new THREE.BufferGeometry();
    geometry.setAttribute('position', new THREE.BufferAttribute(posA, 3));
    geometry.setAttribute('aPosB', new THREE.BufferAttribute(posB, 3));
    geometry.setAttribute('aColor', new THREE.BufferAttribute(colors, 3));
    geometry.setAttribute('aTimestamp', new THREE.BufferAttribute(timestamps, 1));
    geometry.computeBoundingSphere();

    const material = createNeuralTrailMaterial(useBloom, isDark);
    material.uniforms.uMorph.value = currentMorphValueRef.current;

    const line = new THREE.Line(geometry, material);
    line.frustumCulled = false;
    line.renderOrder = 1;
    group.add(line);

    const trailObj: TrailObjects = { line, geometry, material, indices, posA, posB };
    trailRef.current = trailObj;
    syncFilterUniforms();
    invalidate();

    return () => {
      group.remove(line);
      geometry.dispose();
      material.dispose();
      if (trailRef.current === trailObj) trailRef.current = null;
      invalidate();
    };
  }, [
    binary,
    activeFolderIdx,
    effectivePalette,
    isDark,
    useBloom,
    includeBlocks,
    webglFailed,
    timeBounds.minSec,
    syncFilterUniforms,
    invalidate,
  ]);

  // Sync timeline/month/folder uniforms when controls change.
  useEffect(() => {
    timelineProgressRef.current = timelineProgress;
    syncFilterUniforms();
    invalidate();
  }, [timelineProgress, timelinePlaying, activeMonthKey, activeFolderIdx, binary, syncFilterUniforms, invalidate]);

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

  const toggleGlow = () => {
    const next = !effectiveGlow;
    setGlowOverride(next);
    onNeuralGlowChange?.(next);
  };

  const handlePaletteChange = (next: NeuralPalette) => {
    setPaletteOverride(next);
    onNeuralPaletteChange?.(next);
  };

  const handleRecompute = () => {
    const dim = binary?.matryoshkaDim === 128 ? 128 : 256;
    void recompute(dim);
  };

  const handleToggleTimelinePlay = () => {
    if (timeBounds.spanSec <= 0) return;
    if (timelinePlaying) {
      timelinePlayingRef.current = false;
      setTimelinePlaying(false);
      syncFilterUniforms();
      invalidate();
      return;
    }
    const startProgress = timelineProgressRef.current >= 0.999 ? 0 : timelineProgressRef.current;
    timelineProgressRef.current = startProgress;
    lastReadoutCommitRef.current = performance.now();
    if (reduceMotionRef.current) {
      timelineProgressRef.current = 1;
      setTimelineProgress(1);
      setTimelinePlaying(false);
      syncFilterUniforms();
      invalidate();
      return;
    }
    timelinePlayingRef.current = true;
    setTimelineProgress(startProgress);
    setTimelinePlaying(true);
    syncFilterUniforms();
    invalidate();
  };

  const handleScrubTimeline = (next: number) => {
    const clamped = Math.max(0, Math.min(1, next));
    timelinePlayingRef.current = false;
    timelineProgressRef.current = clamped;
    setTimelinePlaying(false);
    setTimelineProgress(clamped);
    syncFilterUniforms();
    invalidate();
  };

  const handleSelectMonth = (bin: MonthlyActivityBin) => {
    setActiveMonthKey((prev) => (prev === bin.key ? null : bin.key));
  };

  const timelineDateLabel = useMemo(() => {
    if (activeMonthBin) return activeMonthBin.label;
    if (timeBounds.validCount === 0) return '';
    const sec =
      timelineProgress >= 0.9999
        ? timeBounds.maxSec
        : timeBounds.minSec + timelineProgress * timeBounds.spanSec;
    return formatShortMonthYear(sec);
  }, [activeMonthBin, timeBounds, timelineProgress]);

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
        data-neural-layout={layoutMode}
        data-neural-blocks={includeBlocks ? 'true' : 'false'}
        data-neural-palette={effectivePalette}
        data-neural-glow={effectiveGlow ? 'true' : 'false'}
        data-neural-trail={activeFolderIdx !== null ? String(activeFolderIdx) : ''}
        data-neural-month={activeMonthKey ?? ''}
        data-neural-morphing={isMorphing ? 'true' : 'false'}
        data-neural-ready={binary && binary.noteCount > 0 ? 'true' : 'false'}
        data-neural-notes={binary?.noteCount ?? 0}
        data-neural-blocks-count={renderedBlockCount}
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
        <NeuralTimelineDock
          layout={layoutMode}
          onLayoutChange={setLayoutMode}
          clusterGroupBy={clusterGroupBy}
          onClusterGroupByChange={setClusterGroupBy}
          hasTopics={false}
          includeBlocks={includeBlocks}
          onToggleBlocks={toggleBlocks}
          neuralGlow={effectiveGlow}
          onToggleGlow={toggleGlow}
          neuralPalette={effectivePalette}
          onPaletteChange={handlePaletteChange}
          computing={computing}
          onRecompute={handleRecompute}
          onSwitchToLinks={() => onSelectGraph3dStyle?.('regular')}
          hasTimeline={timeBounds.spanSec > 0}
          timelinePlaying={timelinePlaying}
          onToggleTimelinePlay={handleToggleTimelinePlay}
          timelineProgress={timelineProgress}
          onScrubTimeline={handleScrubTimeline}
          timelineSpeed={timelineSpeed}
          onTimelineSpeedChange={setTimelineSpeed}
          timelineDateLabel={timelineDateLabel}
          monthlyBins={monthlyBins}
          activeMonthKey={activeMonthKey}
          onSelectMonth={handleSelectMonth}
          folders={dockFolders}
          activeFolderIdx={activeFolderIdx}
          onSelectFolder={setActiveFolderIdx}
        />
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
