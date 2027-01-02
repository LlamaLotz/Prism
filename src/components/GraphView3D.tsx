import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import ForceGraph3D from 'react-force-graph-3d';
import * as THREE from 'three';
import { UnrealBloomPass } from 'three/examples/jsm/postprocessing/UnrealBloomPass.js';
import { GraphNode, GraphLink, NoteFile, DarkVariant } from '../types';
import { focusColor, type GraphFocus } from '../services/graphFocus';
import { useContextMenu, type ContextMenuEntry } from '../services/contextMenuBus';
import { Network, Home, Orbit, X } from './icons';
import { mixHex, hexToRgba } from '../utils/accentColor';
import { usePrefersReducedMotion } from '../utils/usePrefersReducedMotion';
import { useClearOfStatusBadge } from '../utils/useClearOfStatusBadge';
import type { TraceGlow } from '../services/traceGlow';
import { computeBrainExposure } from './graph/brainGeometry';
import {
  limitInteractiveGraph,
  MAX_INTERACTIVE_FORCE_NODES,
  type GraphHighScaleInfo,
} from '../utils/graphScale';
import {
  chooseLabels,
  LabelPool,
  rankLabelNodes,
  textureBytes,
} from './graph/labelPool';
import { registerAmbient, type AmbientHandle } from '../lib/ambient';
import type { BackdropLook } from './backdrop/scenes';
import { backdropLight, GraphBackdrop3D } from './graph/graphBackdrop3d';
import { GraphBatch } from './graph/graphBatch';

interface GraphView3DProps {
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
  themeStyle?: 'industrial' | 'gloss';
  themeMode?: 'dark' | 'light';
  /** Dark-only palette variant (Default Dark / Pure Black) for the 3D canvas. */
  darkVariant?: DarkVariant;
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
  /** Trace glow applied natively to the real graph nodes and links. */
  traceGlow?: TraceGlow | null;
  /** An AI trace is still arriving: it keeps the picture moving until it ends. */
  traceRunning?: boolean;
  /** Scene behind the graph; null or absent draws nothing. */
  backdrop?: BackdropLook | null;
  buildNodeContextMenu?: (node: GraphNode | null) => ContextMenuEntry[];
  buildEmptyContextMenu?: (options: { onReset: () => void; autoRotate?: boolean; onToggleAutoRotate?: () => void }) => ContextMenuEntry[];
  /** High-scale banner action: switch to full-vault Brain 3D. */
  onSwitchToBrain3D?: () => void;
  /** Backend neighborhood totals (truncated/hidden counts) for the banner. */
  highScaleInfo?: GraphHighScaleInfo | null;
}

interface TooltipState {
  x: number;
  y: number;
  title: string;
  linksCount: number;
  exists: boolean;
}

// Prism palette (matches the 2D graph's legend): active note primary sky,
// existing notes lighter sky, uncreated wiki-link targets slate-grey.
let COLOR_ACTIVE = '#38BDF8'; // brand-500
let COLOR_EXISTS = '#64CCFA'; // brand-400 (lighter sky)
const COLOR_MISSING = '#3c3b39'; // slate-grey
let COLOR_HOVER = '#7ED4FA'; // brand-300 (light sky)
const LINK_COLOR_DARK = 'rgba(245, 242, 242, 0.08)';
// Topic layer mirrors the 2D graph's teal treatment.
const TOPIC_COLOR = '#2dd4bf';
const TOPIC_HOVER_COLOR = '#5eead4';
const TOPIC_LINK_COLOR = 'rgba(45, 212, 191, 0.4)';

// Scratch colors for the ~100ms visual tween loop (single-threaded render).
const _baseColorTmp = new THREE.Color();
const _hoverColorTmp = new THREE.Color();
const _blendColorTmp = new THREE.Color();
const _emissiveColorTmp = new THREE.Color();
const _traceColorTmp = new THREE.Color();

export function setGraphPalette(nodeColor: string): void {
  const base = /^#[0-9a-f]{6}$/i.test(nodeColor) ? nodeColor.toLowerCase() : '#38BDF8';
  COLOR_ACTIVE = base;
  COLOR_EXISTS = mixHex(base, '#ffffff', 0.22);
  COLOR_HOVER = mixHex(base, '#ffffff', 0.35);
}

const nodeRadius = (linksCount: number) => Math.max(1.4, Math.min(9, 1.4 + linksCount * 0.55));
const LABEL_HEIGHT = 6;
// Link spring tension. A drag has to carry the connected nodes with it, which
// the resting springs are too slack for, so they are stiffened for the
// duration of a gesture (see beginNodeDrag/endNodeDrag). The centering pull
// that keeps the resting layout tidy fights a drag just as hard, so it is
// relaxed at the same time.
const DRAG_LINK_STRENGTH = 0.6;
const CENTER_STRENGTH = 0.28;
const DRAG_CENTER_STRENGTH = 0.05;
const CHARGE_STRENGTH = -320;
const CHARGE_DISTANCE_MAX = 560;
const LINK_DISTANCE_NOTE = 105;
const LINK_DISTANCE_HUB = 125;
const FIBONACCI_GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

const applyForceTuning = (g: any) => {
  const charge = g.d3Force?.('charge');
  charge?.strength?.(CHARGE_STRENGTH);
  charge?.distanceMax?.(CHARGE_DISTANCE_MAX);
  const link = g.d3Force?.('link');
  link?.distance?.((l: any) =>
    l?.kind === 'contains' || l?.kind === 'topic' ? LINK_DISTANCE_HUB : LINK_DISTANCE_NOTE,
  );
  g.d3Force?.('center')?.strength?.(CENTER_STRENGTH);
  g.numDimensions?.(3);
};

/** Seed any node without coordinates on a deterministic Fibonacci sphere. */
function seedUnpositionedFibonacci(nodes: any[]): void {
  const count = nodes.length;
  if (count === 0) return;
  const radius = Math.max(65, Math.min(220, 45 + Math.cbrt(count) * 28));
  for (let i = 0; i < count; i += 1) {
    const node = nodes[i];
    if (
      !node ||
      (Number.isFinite(node.x) && Number.isFinite(node.y) && Number.isFinite(node.z))
    ) {
      continue;
    }
    const y = 1 - ((i + 0.5) * 2) / count;
    const ring = Math.sqrt(Math.max(0, 1 - y * y));
    const theta = i * FIBONACCI_GOLDEN_ANGLE;
    node.x = Math.cos(theta) * ring * radius;
    node.y = y * radius;
    node.z = Math.sin(theta) * ring * radius;
  }
}

export const GraphView3D: React.FC<GraphView3DProps> = ({
  graphData: fullGraphData,
  activeNote,
  onSelectNoteByTitle,
  toolbarExtra,
  onClose,
  backgroundPattern = 'grid',
  autoRotateOnLoad = false,
  autoRotateSpeed = 0.67,
  labelQuality = 'high',
  nodeColor = '#38BDF8',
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
  buildNodeContextMenu,
  buildEmptyContextMenu,
  onSwitchToBrain3D,
  highScaleInfo = null,
}) => {
  // High-scale guard: cap the interactive force graph at 2,500 nodes (active
  // note + focused cluster + 2-hop neighborhood + top-degree hubs).
  // A backend neighbourhood is already capped; capping it again would drop notes
  // to make room for its folder hubs.
  const bounded = !!highScaleInfo;
  const highScaleSubset = useMemo(
    () => limitInteractiveGraph(fullGraphData, {
      activeNote,
      focus,
      maxNodes: bounded ? Math.max(MAX_INTERACTIVE_FORCE_NODES, fullGraphData.nodes.length) : MAX_INTERACTIVE_FORCE_NODES,
    }),
    [fullGraphData, activeNote, focus, bounded],
  );
  const graphData = useMemo(
    () => (highScaleSubset.truncated ? { nodes: highScaleSubset.nodes, links: highScaleSubset.links } : fullGraphData),
    [fullGraphData, highScaleSubset],
  );
  const graphRef = useRef<any>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  // The library's own loop stays paused: every frame of it is drawn from the
  // shared scheduler, so a settled graph draws nothing.
  const ambientRef = useRef<AmbientHandle | null>(null);
  const awakeUntilRef = useRef(0);
  const engineRunningRef = useRef(false);
  const pointerHeldRef = useRef(false);
  /** Something changed: draw, and keep drawing for `ms` while it takes effect. */
  /** Frames whose objects may have changed; others only move the camera. */
  const changedUntilRef = useRef({ time: 0, frames: 0 });
  const markChanged = useCallback((ms = 250) => {
    changedUntilRef.current = { time: performance.now() + ms, frames: 3 };
  }, []);
  const wake = useCallback((ms = 250, changed = true) => {
    if (changed) markChanged(ms);
    awakeUntilRef.current = Math.max(awakeUntilRef.current, performance.now() + ms);
    ambientRef.current?.invalidate();
  }, []);
  const backdropRef = useRef<GraphBackdrop3D | null>(null);
  const backdropTimeRef = useRef(0);
  const traceRunningRef = useRef(traceRunning);
  traceRunningRef.current = traceRunning;
  const graphVisible = useCallback(() => {
    const el = containerRef.current;
    return !!el && !document.hidden && el.clientWidth > 0 && el.clientHeight > 0;
  }, []);
  const [size, setSize] = useState({ width: 800, height: 600 });
  const prefersReducedMotion = usePrefersReducedMotion();
  const reduceMotionRef = useRef(prefersReducedMotion);
  reduceMotionRef.current = prefersReducedMotion;

  const sphereGeoRef = useRef<THREE.SphereGeometry | null>(null);
  if (!sphereGeoRef.current) sphereGeoRef.current = new THREE.SphereGeometry(1, 24, 24);
  const matCacheRef = useRef<Map<string, THREE.MeshStandardMaterial | THREE.MeshPhysicalMaterial>>(new Map());
  const nodeMeshesRef = useRef<Map<string, THREE.Mesh>>(new Map());
  const nodeSpritesRef = useRef<Map<string, THREE.Sprite>>(new Map());
  const nodeRingsRef = useRef<Map<string, THREE.Sprite>>(new Map());
  const nodeHalosRef = useRef<Map<string, THREE.Sprite>>(new Map());
  const ringTextureRef = useRef<THREE.CanvasTexture | null>(null);
  const glowTextureRef = useRef<THREE.CanvasTexture | null>(null);
  const bloomPassRef = useRef<UnrealBloomPass | null>(null);
  const bloomComposerRef = useRef<any>(null);
  const labelPoolRef = useRef<LabelPool<THREE.Sprite> | null>(null);
  labelPoolRef.current ??= new LabelPool<THREE.Sprite>((sprite) => {
    sprite.userData.texture?.dispose?.();
    sprite.material?.dispose?.();
  });
  const labelSizesRef = useRef<Map<string, { label: string; w: number }>>(new Map());
  const labelFontReadyRef = useRef<boolean>(typeof document === 'undefined' || !document.fonts?.load);
  const measureCtxRef = useRef<CanvasRenderingContext2D | null>(null);
  // Every label at one scale (`base`), and a few at full quality (`sharp`).
  const baseLabelsRef = useRef<{ suffix: string; titles: string[] }>({ suffix: '', titles: [] });
  const sharpLabelsRef = useRef<{ suffix: string; titles: Set<string> }>({ suffix: '', titles: new Set() });
  const labelSpecsRef = useRef<Map<string, { title: string; scale: number }>>(new Map());
  const pinnedLabelsRef = useRef<{ hubId: string; ids: Set<string> } | null>(null);
  const labelsDirtyRef = useRef(true);
  const sharpDirtyRef = useRef(true);
  const labelRafRef = useRef<number | null>(null);
  const nodeGroupsRef = useRef<Map<string, { group: THREE.Group; title: string; radius: number }>>(new Map());
  const focusRafRef = useRef<number | null>(null);
  const traceGlowRef = useRef<TraceGlow | null>(traceGlow ?? null);
  traceGlowRef.current = traceGlow ?? null;
  const tracePulseRef = useRef<number | null>(null);
  // Force tuning saved at drag start so it can be restored on drag end.
  const dragTuningRef = useRef<{
    link: any;
    linkStrength: any;
    center: any;
    centerStrength: any;
  } | null>(null);

  // True while a node is being dragged. Reduce Motion freezes the engine after
  // a single tick, so an active drag suspends that budget (see beginNodeDrag).
  const [dragging, setDragging] = useState(false);
  const [autoRotate, setAutoRotate] = useState(autoRotateOnLoad && !prefersReducedMotion);
  const autoRotateRef = useRef(autoRotate);
  autoRotateRef.current = autoRotate;
  // Keep the runtime control synchronized when the saved preference changes
  // while this graph instance is already mounted. Reduce Motion suppresses
  // the automatic orbit; a manual toggle remains available.
  useEffect(() => {
    setAutoRotate(autoRotateOnLoad && !prefersReducedMotion);
  }, [autoRotateOnLoad, prefersReducedMotion]);
  const [tooltip, setTooltip] = useState<TooltipState | null>(null);
  const hoveredNodeRef = useRef<any>(null);
  const activeTitle = activeNote?.title?.toLowerCase();
  const lastTooltipRef = useRef('');
  const activeTitleRef = useRef(activeTitle);
  activeTitleRef.current = activeTitle;
  const themeModeRef = useRef(themeMode);
  themeModeRef.current = themeMode;
  const bioluminescenceRef = useRef(bioluminescence);
  bioluminescenceRef.current = bioluminescence;
  const detachBloomPass = useCallback(() => {
    const composer = bloomComposerRef.current;
    const bloom = bloomPassRef.current;
    if (composer && bloom) {
      try { composer.removePass(bloom); } catch { /* composer already disposed */ }
    }
    try { bloom?.dispose?.(); } catch { /* pass already disposed */ }
    bloomPassRef.current = null;
    bloomComposerRef.current = null;
  }, []);
  const onSelectNoteByTitleRef = useRef(onSelectNoteByTitle);
  onSelectNoteByTitleRef.current = onSelectNoteByTitle;
  const pinnedFocusIdRef = useRef(pinnedFocusId);
  pinnedFocusIdRef.current = pinnedFocusId;
  const hoverFocusRef = useRef(onHoverFocus);
  hoverFocusRef.current = onHoverFocus;
  const clearFocusRef = useRef(onClearFocus);
  clearFocusRef.current = onClearFocus;
  const clearTraceRef = useRef(onClearTrace);
  clearTraceRef.current = onClearTrace;
  const focusRef = useRef(focus);
  focusRef.current = focus;
  // After clicking a pinned hub off, ignore hover on that same hub until the
  // pointer leaves it — otherwise the preview would immediately re-appear.
  const suppressedHubRef = useRef<string | null>(null);
  const lastHoveredIdRef = useRef<string | null>(null);
  const graphDataRef = useRef(graphData);
  graphDataRef.current = graphData;
  const pendingFrameRef = useRef(false);
  const lastNodeCountRef = useRef(-1);

  const stableGraphRef = useRef<{ nodes: any[]; links: any[] } | null>(null);
  const positionsCarriedRef = useRef(false);
  const stableData = useMemo(() => {
    const normalize = (id: any) => String(id ?? '').toLowerCase();
    const endpointId = (e: any) => (typeof e === 'object' && e !== null ? e.id ?? e.title ?? '' : e);
    const nodes: any[] = graphData.nodes.map((n) => ({ ...n }));
    const links: any[] = graphData.links.map((l) => ({
      ...l,
      source: endpointId(l.source),
      target: endpointId(l.target),
    }));
    positionsCarriedRef.current = false;
    const prev = stableGraphRef.current;
    if (prev && prev.nodes.length) {
      const prevById = new Map<string, any>();
      for (const p of prev.nodes) prevById.set(normalize(p.id), p);
      for (const n of nodes) {
        const old = prevById.get(normalize(n.id));
        if (old && Number.isFinite(old.x)) {
          n.x = old.x; n.y = old.y; n.z = old.z;
          if (Number.isFinite(old.fx)) n.fx = old.fx;
          if (Number.isFinite(old.fy)) n.fy = old.fy;
          if (Number.isFinite(old.fz)) n.fz = old.fz;
          positionsCarriedRef.current = true;
        }
      }
      const nextById = new Map<string, any>();
      for (const n of nodes) nextById.set(normalize(n.id), n);
      const sums = new Map<string, { x: number; y: number; z: number; c: number }>();
      const accumulate = (id: string, from: any) => {
        const s = sums.get(id) ?? { x: 0, y: 0, z: 0, c: 0 };
        s.x += from.x; s.y += from.y; s.z += from.z; s.c += 1;
        sums.set(id, s);
      };
      for (const l of links) {
        const sId = normalize(endpointId(l.source));
        const tId = normalize(endpointId(l.target));
        const sn = nextById.get(sId);
        const tn = nextById.get(tId);
        if (!sn || !tn) continue;
        if (!Number.isFinite(sn.x) && Number.isFinite(tn.x)) accumulate(sId, tn);
        if (!Number.isFinite(tn.x) && Number.isFinite(sn.x)) accumulate(tId, sn);
      }
      for (const n of nodes) {
        if (Number.isFinite(n.x)) continue;
        const s = sums.get(normalize(n.id));
        if (s && s.c > 0) { n.x = s.x / s.c; n.y = s.y / s.c; n.z = s.z / s.c; }
      }
    }
    // Spread brand-new or isolated nodes across a deterministic Fibonacci
    // sphere before the force engine starts, so the graph opens spacious
    // instead of crowding around the origin.
    seedUnpositionedFibonacci(nodes);
    stableGraphRef.current = { nodes, links };
    return { nodes, links };
  }, [graphData]);

  const isGlassTheme = themeStyle === 'gloss';
  const isDarkMode = themeMode === 'dark';
  const bioluminescenceActive = bioluminescence && isDarkMode;
  const canvasBackgroundColor =
    isDarkMode && darkVariant === 'pure-black'
      ? '#000000'
      : themeStyle === 'gloss'
        ? (isDarkMode ? '#111318' : '#eef0f3')
        : isGlassTheme
          ? (isDarkMode ? '#060608' : '#E2E5EB')
          : (isDarkMode ? '#0D0E12' : '#EDEDF0');
  const configuredNodeColor = /^#[0-9a-f]{6}$/i.test(nodeColor) ? nodeColor : COLOR_ACTIVE;
  // On a light canvas pale nodes vanish, so they take a darker tone there.
  const lightInk = (hex: string, amount: number) => (isDarkMode ? hex : mixHex(hex, '#000000', amount));
  const configuredActiveColor = lightInk(configuredNodeColor, 0.2);
  const configuredExistsColor = isDarkMode
    ? mixHex(configuredNodeColor, '#ffffff', 0.22)
    : mixHex(configuredNodeColor, '#000000', 0.4);
  const configuredHoverColor = isDarkMode
    ? mixHex(configuredNodeColor, '#ffffff', 0.35)
    : mixHex(configuredNodeColor, '#000000', 0.15);
  const topicColor = lightInk(TOPIC_COLOR, 0.4);
  const topicHoverColor = lightInk(TOPIC_HOVER_COLOR, 0.3);
  const folderColor = lightInk('#a78bfa', 0.3);
  const themeCacheKey = `|${themeStyle}|${themeMode}`;

  // ── ~100 ms visual tween state (hover glow, focus dim, trace fade) ────────
  const hoverWeightsRef = useRef<Map<string, number>>(new Map());
  const focusOpacityRef = useRef<Map<string, number>>(new Map());
  const traceFadeRef = useRef(0);
  const lastTraceGlowRef = useRef<TraceGlow | null>(traceGlow ?? null);
  if (traceGlow) lastTraceGlowRef.current = traceGlow;
  const visualRafRef = useRef<number | null>(null);
  const visualLastRef = useRef(0);
  const tracePulseBoostRef = useRef(0);
  const hoveredIdRef = useRef<string | null>(null);
  const nodeColors = {
    active: configuredActiveColor,
    exists: configuredExistsColor,
    hover: configuredHoverColor,
    topic: topicColor,
    topicHover: topicHoverColor,
    folder: folderColor,
  };
  const configuredColorsRef = useRef(nodeColors);
  configuredColorsRef.current = nodeColors;
  const isGlassRef = useRef(isGlassTheme);
  isGlassRef.current = isGlassTheme;
  const applyNodeVisualsRef = useRef<() => void>(() => {});

  const applyNodeVisuals = () => {
    markChanged();
    const glowOn = bioluminescenceRef.current && themeModeRef.current === 'dark';
    const isGlass = isGlassRef.current;
    const colors = configuredColorsRef.current;
    const activeTitle = activeTitleRef.current;
    const focusIds = focusRef.current?.ids ?? null;
    const traceFade = traceFadeRef.current;
    const lastTrace = lastTraceGlowRef.current;
    const traceActive = traceFade > 0.001 && !!lastTrace;
    const pulseBoost = tracePulseBoostRef.current;

    for (const [id, mesh] of nodeMeshesRef.current) {
      const kind = mesh.userData.kind as string | undefined;
      const title = String(mesh.userData.title ?? '');
      const isActive = !!activeTitle && title.toLowerCase() === activeTitle;
      const focusTarget = !focusIds || focusIds.has(id) ? 1 : 0.2;
      const focusCurrent = focusOpacityRef.current.get(id) ?? focusTarget;
      const hover = hoverWeightsRef.current.get(id) ?? 0;

      const normalHex =
        kind === 'topic'
          ? colors.topic
          : isActive
            ? colors.active
            : kind === 'folder'
              ? colors.folder
              : mesh.userData.exists
                ? colors.exists
                : COLOR_MISSING;
      const hoverHex = kind === 'topic' ? colors.topicHover : colors.hover;
      _baseColorTmp.set(normalHex);
      _hoverColorTmp.set(hoverHex);
      _blendColorTmp.copy(_baseColorTmp).lerp(_hoverColorTmp, hover);

      const state = traceActive ? lastTrace!.nodes.get(id) : undefined;
      const score = Math.max(0, Math.min(1, state?.score ?? 0));
      const traceOpacity = !traceActive ? 1 : state ? (state.pruned ? 0.16 : 1) : 0.14;
      const opacity = focusCurrent + (traceOpacity - focusCurrent) * traceFade;
      const traceLabelOpacity = !traceActive ? 1 : state ? (state.pruned ? 0.18 : 1) : 0.18;
      const labelOpacity = focusCurrent + (traceLabelOpacity - focusCurrent) * traceFade;

      const baseScale = Number(mesh.userData.baseScale ?? 1);
      let traceScale = 1;
      if (traceActive && state) {
        traceScale = state.pruned
          ? 0.88 - score * 0.05
          : state.origin
            ? 1.5 + score * 0.25
            : state.firing
              ? 1.32 + score * 0.22
              : state.selected
                ? 1.25 + score * 0.25
                : state.visited
                  ? 1.02 + score * 0.22
                  : 1;
      }
      const combinedScale =
        baseScale * (1 + 0.3 * hover) * (1 + (traceScale - 1) * traceFade);

      const baseEmissive = isGlass
        ? glowOn
          ? isActive
            ? 1.1
            : 0.62
          : isActive
            ? 0.65
            : 0.15
        : glowOn
          ? isActive
            ? 0.95
            : 0.64
          : 0.35;
      _emissiveColorTmp.copy(_blendColorTmp);
      let traceIntensity = 0;
      if (traceActive) {
        const traceHex = state
          ? state.pending
            ? '#fbbf24'
            : state.selected ||
                state.visited ||
                state.origin ||
                state.firing ||
                state.matched
              ? colors.active
              : '#000000'
          : '#000000';
        _traceColorTmp.set(traceHex);
        _emissiveColorTmp.lerp(_traceColorTmp, traceFade);
        if (state && !state.pruned) {
          traceIntensity = state.pending
            ? 0.42 + score * 0.22
            : state.origin
              ? 0.95 + score * 0.45
              : state.firing
                ? 0.52 + score * 0.32
                : state.selected
                  ? 0.55 + score * 0.4
                  : 0.3 + score * 0.32;
          traceIntensity += pulseBoost;
        }
      }
      // Emissive light washes the darker tone out again on a light canvas.
      const baseIntensity = baseEmissive * (1 + 0.45 * hover) * (themeModeRef.current === 'dark' ? 1 : 0.3);
      const emissiveIntensity = baseIntensity + (traceIntensity - baseIntensity) * traceFade;

      const material = mesh.material as any;
      material.color?.copy(_blendColorTmp);
      material.emissive?.copy(_emissiveColorTmp);
      if (typeof material.emissiveIntensity === 'number') material.emissiveIntensity = emissiveIntensity;
      material.opacity = opacity;
      const transparent = opacity < 0.999;
      if (material.transparent !== transparent) {
        material.transparent = transparent;
        material.needsUpdate = true;
      }
      mesh.scale.set(combinedScale, combinedScale, combinedScale);

      const label = nodeSpritesRef.current.get(id);
      if (label) {
        label.material.opacity = labelOpacity;
        const labelTransparent = labelOpacity < 0.999;
        if (label.material.transparent !== labelTransparent) {
          label.material.transparent = labelTransparent;
          label.material.needsUpdate = true;
        }
      }

      const halo = nodeHalosRef.current.get(id);
      if (halo) {
        const baseOpacity = Number(halo.userData.baseOpacity ?? 0.34);
        const baseHaloOpacity = glowOn ? baseOpacity * focusCurrent : 0;
        let traceHaloOpacity = baseHaloOpacity;
        if (traceActive) {
          if (!state) {
            traceHaloOpacity = glowOn ? baseOpacity * 0.12 : 0;
          } else {
            const factor = state.pruned
              ? 0.25
              : state.origin
                ? 1.6
                : state.firing
                  ? 1.35
                  : 1.15;
            traceHaloOpacity = glowOn ? baseOpacity * factor : 0;
          }
        }
        const haloOpacity = Math.min(
          1,
          (baseHaloOpacity + (traceHaloOpacity - baseHaloOpacity) * traceFade) *
            (1 + 0.5 * hover),
        );
        const baseHaloScale = Number(halo.userData.baseScale ?? halo.scale.x);
        const haloScale = baseHaloScale * (1 + 0.35 * hover);
        halo.material.opacity = haloOpacity;
        halo.material.color.copy(_blendColorTmp);
        halo.scale.set(haloScale, haloScale, 1);
        halo.visible = haloOpacity > 0.01;
      }
    }
    wake();
  };
  applyNodeVisualsRef.current = applyNodeVisuals;

  const kickVisualLoop = useCallback(() => {
    if (typeof window === 'undefined' || visualRafRef.current !== null) return;
    if (!graphVisible()) return;
    visualLastRef.current = performance.now();
    const run = () => {
      if (!graphVisible()) {
        visualRafRef.current = null;
        visualLastRef.current = 0;
        return;
      }
      const now = performance.now();
      const dt = Math.min(0.05, Math.max(0, (now - visualLastRef.current) / 1000));
      visualLastRef.current = now;
      const alpha = reduceMotionRef.current ? 1 : 1 - Math.exp(-dt / 0.1);
      let settled = true;

      const traceTarget = traceGlowRef.current ? 1 : 0;
      if (traceFadeRef.current !== traceTarget) {
        const current = traceFadeRef.current;
        let next = current + (traceTarget - current) * alpha;
        if (Math.abs(traceTarget - next) < 0.001) next = traceTarget;
        else settled = false;
        traceFadeRef.current = next;
      }

      const hoveredId = hoveredIdRef.current;
      const hoverMap = hoverWeightsRef.current;
      for (const [id, current] of Array.from(hoverMap)) {
        const target = id === hoveredId ? 1 : 0;
        if (current === target) continue;
        let next = current + (target - current) * alpha;
        if (Math.abs(target - next) < 0.001) next = target;
        else settled = false;
        hoverMap.set(id, next);
      }

      const focusIds = focusRef.current?.ids ?? null;
      for (const id of nodeMeshesRef.current.keys()) {
        const target = !focusIds || focusIds.has(id) ? 1 : 0.2;
        const current = focusOpacityRef.current.get(id);
        if (current === undefined) {
          focusOpacityRef.current.set(id, target);
          continue;
        }
        if (current === target) continue;
        let next = current + (target - current) * alpha;
        if (Math.abs(target - next) < 0.001) next = target;
        else settled = false;
        focusOpacityRef.current.set(id, next);
      }

      applyNodeVisualsRef.current();
      if (settled) {
        visualRafRef.current = null;
        visualLastRef.current = 0;
      } else {
        visualRafRef.current = requestAnimationFrame(run);
      }
    };
    visualRafRef.current = requestAnimationFrame(run);
  }, [reduceMotionRef, graphVisible]);

  // ── Scene lighting for glass materials ──────────────────────────────
  // MeshPhysicalMaterial with transmission needs lights + tone mapping to
  // render visible specular refraction. Without these the glass is black.
  const lightsRef = useRef<THREE.Light[]>([]);
  const setupLighting = useCallback((scene: THREE.Scene, accentColor: string) => {
    for (const l of lightsRef.current) { scene.remove(l); if ((l as any).dispose) (l as any).dispose(); }
    lightsRef.current = [];
    if (!isGlassTheme) return;
    const accent = new THREE.Color(configuredNodeColor || accentColor);
    const top = new THREE.DirectionalLight(0xffffff, 2.5);
    top.position.set(10, 20, 15); scene.add(top); lightsRef.current.push(top);
    const rim = new THREE.DirectionalLight(accent, 1.8);
    rim.position.set(-15, -10, -10); scene.add(rim); lightsRef.current.push(rim);
    const amb = new THREE.AmbientLight(0xffffff, 0.6);
    scene.add(amb); lightsRef.current.push(amb);
  }, [configuredNodeColor, isGlassTheme]);

  // Rebuild shared base materials when theme/mode/glow change. Node meshes own
  // per-node clones (needed for focus opacity), so they copy from these bases.
  useEffect(() => {
    for (const m of matCacheRef.current.values()) m.dispose();
    matCacheRef.current.clear();
  }, [backgroundPattern, configuredNodeColor, isGlassTheme, isDarkMode, bioluminescenceActive]);

  const materialFor = (color: string, isActive: boolean) => {
    const key = `${color}|${isActive ? 'a' : 'n'}${themeCacheKey}|${bioluminescenceActive ? 'bio' : 'plain'}`;
    let m = matCacheRef.current.get(key);
    if (!m) {
      if (isGlassTheme) {
        m = new THREE.MeshPhysicalMaterial({
          color: new THREE.Color(color),
          emissive: new THREE.Color(color),
          emissiveIntensity: bioluminescenceActive
            ? (isActive ? 1.1 : 0.62)
            : (isActive ? 0.65 : 0.15),
          roughness: 0.05,
          metalness: 0.1,
          transmission: 0,
          specularIntensity: 1.0,
          specularColor: new THREE.Color(0xffffff),
          transparent: false,
          opacity: 1.0,
        });
      } else {
        m = new THREE.MeshStandardMaterial({
          color,
          emissive: color,
          emissiveIntensity: bioluminescenceActive ? (isActive ? 0.95 : 0.64) : 0.35,
          roughness: 0.45,
          metalness: 0.2,
        });
      }
      matCacheRef.current.set(key, m);
    }
    return m;
  };

  // ── World-space backdrop ─────────────────────────────────────────────
  const bgObjectRef = useRef<THREE.Mesh | null>(null);
  const BG_CELLS = 32;

  const createBackgroundTexture = (pattern: 'grid' | 'mesh') => {
    const px = 1024;
    const canvas = document.createElement('canvas');
    canvas.width = px; canvas.height = px;
    const ctx = canvas.getContext('2d')!;
    if (pattern === 'grid') {
      ctx.strokeStyle = isGlassTheme
        ? (isDarkMode ? 'rgba(255, 255, 255, 0.06)' : 'rgba(60, 60, 67, 0.06)')
        : (isDarkMode ? 'rgba(254, 176, 93, 0.12)' : 'rgba(0, 0, 0, 0.08)');
      ctx.lineWidth = 1;
      const step = px / BG_CELLS;
      for (let i = 0; i <= BG_CELLS; i++) {
        const p = Math.round(i * step);
        ctx.beginPath(); ctx.moveTo(p, 0); ctx.lineTo(p, px); ctx.stroke();
        ctx.beginPath(); ctx.moveTo(0, p); ctx.lineTo(px, p); ctx.stroke();
      }
    } else {
      const step = px / 24;
      ctx.fillStyle = isGlassTheme
        ? (isDarkMode ? 'rgba(255, 255, 255, 0.1)' : 'rgba(60, 60, 67, 0.12)')
        : (isDarkMode ? 'rgba(254, 176, 93, 0.22)' : 'rgba(0, 0, 0, 0.12)');
      for (let x = step / 2; x < px; x += step)
        for (let y = step / 2; y < px; y += step)
        { ctx.beginPath(); ctx.arc(x, y, 1.6, 0, Math.PI * 2); ctx.fill(); }
    }
    const texture = new THREE.CanvasTexture(canvas);
    texture.colorSpace = THREE.SRGBColorSpace;
    return texture;
  };

  const createBackgroundObject = (pattern: 'grid' | 'mesh') => {
    const texture = createBackgroundTexture(pattern);
    const mesh = new THREE.Mesh(
      new THREE.PlaneGeometry(1, 1),
      new THREE.MeshBasicMaterial({ map: texture, transparent: true, depthWrite: false })
    );
    mesh.rotation.x = -Math.PI / 2;
    mesh.userData.texture = texture;
    return mesh;
  };
  const disposeBackground = (mesh: THREE.Mesh) => {
    mesh.geometry.dispose();
    const mat = mesh.material as THREE.MeshBasicMaterial;
    mat.map?.dispose(); mat.dispose();
  };
  const updateBackground = () => {
    const bg = bgObjectRef.current;
    if (!bg) return;
    const nodes: any[] = stableGraphRef.current?.nodes ?? graphDataRef.current.nodes;
    if (!nodes.length) return;
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity, minZ = Infinity, maxZ = -Infinity;
    for (const n of nodes) {
      if (!Number.isFinite(n.x)) continue;
      minX = Math.min(minX, n.x); maxX = Math.max(maxX, n.x);
      minY = Math.min(minY, n.y); maxY = Math.max(maxY, n.y);
      minZ = Math.min(minZ, n.z); maxZ = Math.max(maxZ, n.z);
    }
    if (minX === Infinity) return;
    const span = Math.max(maxX - minX, maxZ - minZ, 100);
    const size = span * 3;
    bg.scale.set(size, size, 1);
    bg.position.set((minX + maxX) / 2, minY - span * 0.2, (minZ + maxZ) / 2);
  };

  const colorForNode = (node: any) => {
    if (node.kind === 'topic') return topicColor;
    if (activeTitleRef.current && node.title?.toLowerCase() === activeTitleRef.current) return configuredActiveColor;
    return node.kind==='folder' ? folderColor : node.exists ? configuredExistsColor : COLOR_MISSING;
  };

  // ── Canvas-texture label sprites ─────────────────────────────────────
  // Every label is a texture of its own (up to megabytes each), so only the
  // ones that fit the budget exist, made a few per frame.
  const fontPx = 116;
  const padX = 52; const maxTextW = 1176; const pillH = 264; const radius = 60;
  const labelFont = `600 ${fontPx}px 'Inter', 'Segoe UI', system-ui, -apple-system, sans-serif`;

  /** The text as drawn (cut to fit) and the label's width. */
  const measureLabel = (text: string) => {
    let measured = labelSizesRef.current.get(text);
    if (measured) return measured;
    const mctx = (measureCtxRef.current ??= document.createElement('canvas').getContext('2d')!);
    mctx.font = labelFont;
    mctx.textBaseline = 'middle';
    let label = text;
    if (mctx.measureText(label).width > maxTextW) {
      let lo = 0, hi = label.length;
      while (lo < hi) { const mid = (lo + hi + 1) >> 1; if (mctx.measureText(label.slice(0, mid) + '\u2026').width <= maxTextW) lo = mid; else hi = mid - 1; }
      label = label.slice(0, lo).trimEnd() + '\u2026';
    }
    measured = { label, w: Math.min(mctx.measureText(label).width, maxTextW) + padX * 2 };
    labelSizesRef.current.set(text, measured);
    return measured;
  };

  const labelBytes = (text: string, scale: number) =>
    textureBytes(Math.max(1, Math.ceil(measureLabel(text).w * scale)), Math.ceil(pillH * scale));

  const makeLabelSprite = (text: string, scale: number): THREE.Sprite => {
    const { label, w } = measureLabel(text);
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.ceil(w * scale)); canvas.height = Math.ceil(pillH * scale);
    const ctx = canvas.getContext('2d')!;
    ctx.scale(scale, scale);
    ctx.font = labelFont;
    ctx.textBaseline = 'middle';
    const isLight = themeModeRef.current === 'light';
    const grad = ctx.createLinearGradient(0, 0, 0, pillH);
    if (isLight) {
      grad.addColorStop(0, 'rgba(241, 245, 249, 0.95)');
      grad.addColorStop(1, 'rgba(226, 232, 240, 0.88)');
    } else {
      grad.addColorStop(0, 'rgba(43, 42, 42, 0.88)');
      grad.addColorStop(1, 'rgba(13, 14, 18, 0.78)');
    }
    ctx.fillStyle = grad;
    ctx.beginPath(); ctx.roundRect(0, 0, w, pillH, radius); ctx.fill();
    ctx.strokeStyle = isLight ? 'rgba(148, 163, 184, 0.4)' : 'rgba(185, 182, 179, 0.35)';
    ctx.lineWidth = 2;
    ctx.beginPath(); ctx.roundRect(1, 1, w - 2, pillH - 2, radius - 1); ctx.stroke();
    ctx.shadowColor = isLight ? 'rgba(0, 0, 0, 0.15)' : 'rgba(0, 0, 0, 0.65)';
    ctx.shadowBlur = isLight ? 4 : 10;
    ctx.shadowOffsetY = isLight ? 1 : 2;
    ctx.fillStyle = isLight ? '#1e293b' : '#F5F2F2';
    ctx.textAlign = 'center';
    // Stroke halo behind text for extra contrast against pill background
    ctx.lineWidth = 3;
    ctx.strokeStyle = isLight ? 'rgba(255, 255, 255, 0.8)' : 'rgba(0, 0, 0, 0.7)';
    ctx.lineJoin = 'round';
    ctx.strokeText(label, w / 2, pillH / 2 + 1);
    ctx.fillText(label, w / 2, pillH / 2 + 1);
    const texture = new THREE.CanvasTexture(canvas);
    texture.colorSpace = THREE.SRGBColorSpace;
    try { const renderer = graphRef.current?.renderer?.(); const maxAniso = renderer?.capabilities?.getMaxAnisotropy?.() ?? 4; texture.anisotropy = Math.min(maxAniso, 8); } catch {}
    const sprite = new THREE.Sprite(new THREE.SpriteMaterial({ map: texture, transparent: true, depthWrite: false }));
    sprite.scale.set((LABEL_HEIGHT * w) / pillH, LABEL_HEIGHT, 1);
    sprite.userData.texture = texture;
    return sprite;
  };

  const labelTitle = (node: any) => String(node.title ?? node.id);

  const detachLabel = (id: string) => {
    const label = nodeSpritesRef.current.get(id);
    if (!label) return;
    label.removeFromParent();
    label.material.dispose();
    nodeSpritesRef.current.delete(id);
  };

  /** Gives every node whose label exists a sprite and takes the others away. */
  const syncLabels = () => {
    let added = false;
    for (const [id, entry] of nodeGroupsRef.current) {
      const sharp = sharpLabelsRef.current;
      let key = entry.title + sharp.suffix;
      if (!sharp.titles.has(entry.title) || !labelPoolRef.current!.get(key)) key = entry.title + baseLabelsRef.current.suffix;
      const template = labelPoolRef.current!.get(key);
      const current = nodeSpritesRef.current.get(id);
      if (current && (current.userData.key !== key || !template)) detachLabel(id);
      if (!template || nodeSpritesRef.current.has(id)) continue;
      // A clone of the material (sharing the texture) so each node can fade
      // independently and no sprite is re-parented between groups.
      const label = new THREE.Sprite(template.material.clone());
      label.scale.copy(template.scale);
      label.position.set(0, entry.radius + LABEL_HEIGHT / 2 + 1.5, 0);
      label.userData.key = key;
      nodeSpritesRef.current.set(id, label);
      entry.group.add(label);
      added = true;
    }
    if (added) applyNodeVisualsRef.current();
  };

  const planLabels = () => {
    const nodes = graphDataRef.current.nodes;
    const quality = Math.min(window.devicePixelRatio || 1, labelQuality === 'high' ? 3 : 1);
    // Theme and scale are part of what a texture shows.
    const suffix = (scale: number) => `::${themeModeRef.current}::${scale}`;
    if (labelsDirtyRef.current) {
      labelsDirtyRef.current = false;
      const ranked = rankLabelNodes(nodes, pinnedLabelsRef.current);
      const chosen = chooseLabels(ranked.map(labelTitle), labelBytes, quality);
      baseLabelsRef.current = { suffix: suffix(chosen.scale), titles: chosen.titles };
    }
    // The open note, the hovered node and the focused hub stay sharp.
    const sharp = new Set<string>();
    const activeTitle = activeTitleRef.current;
    for (const node of nodes) {
      if (
        node.id === hoveredIdRef.current ||
        node.id === focusRef.current?.hubId ||
        (!!activeTitle && labelTitle(node).toLowerCase() === activeTitle)
      ) sharp.add(labelTitle(node));
    }
    sharpLabelsRef.current = { suffix: suffix(quality), titles: sharp };
    labelSpecsRef.current.clear();
    const request = (scale: number, end: string) => (title: string) => {
      const key = title + end;
      labelSpecsRef.current.set(key, { title, scale });
      return { key, bytes: labelBytes(title, scale) };
    };
    const base = baseLabelsRef.current;
    labelPoolRef.current!.plan([
      ...[...sharp].map(request(quality, sharpLabelsRef.current.suffix)),
      ...base.titles.map(request(Number(base.suffix.split('::')[2]), base.suffix)),
    ]);
  };

  const pumpLabelsRef = useRef<() => void>(() => {});
  pumpLabelsRef.current = () => {
    labelRafRef.current = null;
    // Measuring before the bundled face is ready would cache fallback widths
    // and produce labels in whatever font the OS happens to supply.
    if (!labelFontReadyRef.current) return;
    if (labelsDirtyRef.current || sharpDirtyRef.current) {
      sharpDirtyRef.current = false;
      planLabels();
    }
    const started = performance.now();
    labelPoolRef.current!.fill(
      (key) => {
        const spec = labelSpecsRef.current.get(key)!;
        return makeLabelSprite(spec.title, spec.scale);
      },
      () => performance.now() - started < 8,
    );
    syncLabels();
    wake();
    if (labelPoolRef.current!.pending) labelRafRef.current = requestAnimationFrame(() => pumpLabelsRef.current());
  };

  const scheduleLabels = useCallback(() => {
    if (labelRafRef.current === null) labelRafRef.current = requestAnimationFrame(() => pumpLabelsRef.current());
  }, []);
  /** Only which labels are sharp changed (hover, focus). */
  const refreshSharpLabels = useCallback(() => {
    sharpDirtyRef.current = true;
    scheduleLabels();
  }, [scheduleLabels]);

  /** What should carry a label changed: plan again on the next frame. */
  const refreshLabels = useCallback(() => {
    labelsDirtyRef.current = true;
    scheduleLabels();
  }, [scheduleLabels]);

  // Offscreen label canvases use the bundled Inter. Canvas measureText() does
  // not trigger a lazy @font-face download, so wait for the face (or a short
  // fallback timeout) before measuring or caching any label width.
  useEffect(() => {
    if (labelFontReadyRef.current) return;
    let cancelled = false;
    let settled = false;
    let timer = 0;
    const finish = () => {
      if (cancelled || settled) return;
      settled = true;
      window.clearTimeout(timer);
      labelFontReadyRef.current = true;
      labelSizesRef.current.clear();
      labelsDirtyRef.current = true;
      scheduleLabels();
    };
    const timeout = new Promise<void>((resolve) => {
      timer = window.setTimeout(resolve, 500);
    });
    Promise.race([
      document.fonts.load(`600 ${fontPx}px 'Inter'`, 'Idea 0').catch(() => undefined),
      timeout,
    ]).then(finish);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [scheduleLabels]);

  // The sphere and sprite geometries are shared, so only materials go.
  const disposeNodeMaterials = (group: THREE.Group) => {
    group.traverse((child) => {
      const material = (child as THREE.Mesh).material;
      if (material && !Array.isArray(material)) material.dispose();
    });
  };

  const disposeNodeGroup = (group: THREE.Group) => {
    group.traverse((child) => {
      if ((child as THREE.Mesh).geometry) (child as THREE.Mesh).geometry.dispose();
      if ((child as THREE.Mesh).material) {
        const mat = (child as THREE.Mesh).material;
        if (Array.isArray(mat)) mat.forEach((m) => m.dispose()); else mat.dispose();
      }
      if ((child as THREE.Sprite).material) {
        const spriteMat = (child as THREE.Sprite).material;
        // Label/ring textures are shared templates owned by their caches;
        // only the per-node sprite material is disposed here.
        spriteMat.dispose();
      }
    });
  };

  // Camera-facing halo for a focused hub. One shared white ring texture is
  // tinted per kind, and per-node sprite materials fade independently.
  const ringTexture = () => {
    if (ringTextureRef.current) return ringTextureRef.current;
    const size = 128;
    const canvas = document.createElement('canvas');
    canvas.width = size; canvas.height = size;
    const ctx = canvas.getContext('2d')!;
    ctx.strokeStyle = '#ffffff';
    ctx.lineWidth = 9;
    ctx.beginPath();
    ctx.arc(size / 2, size / 2, size / 2 - 8, 0, Math.PI * 2);
    ctx.stroke();
    const texture = new THREE.CanvasTexture(canvas);
    texture.colorSpace = THREE.SRGBColorSpace;
    ringTextureRef.current = texture;
    return texture;
  };

  // Soft radial halo used for bioluminescent note/folder/topic glow.
  const glowTexture = () => {
    if (glowTextureRef.current) return glowTextureRef.current;
    const size = 128;
    const canvas = document.createElement('canvas');
    canvas.width = size; canvas.height = size;
    const ctx = canvas.getContext('2d')!;
    const gradient = ctx.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
    gradient.addColorStop(0, 'rgba(255, 255, 255, 0.92)');
    gradient.addColorStop(0.26, 'rgba(255, 255, 255, 0.46)');
    gradient.addColorStop(0.6, 'rgba(255, 255, 255, 0.12)');
    gradient.addColorStop(1, 'rgba(255, 255, 255, 0)');
    ctx.fillStyle = gradient;
    ctx.fillRect(0, 0, size, size);
    const texture = new THREE.CanvasTexture(canvas);
    texture.colorSpace = THREE.SRGBColorSpace;
    glowTextureRef.current = texture;
    return texture;
  };

  // Copy only the visual properties from a shared base material; per-node
  // opacity/transparency belong to the node and must survive hover/focus.
  const copyMaterial = (target: THREE.Material, base: THREE.Material) => {
    const to = target as any;
    const from = base as any;
    if (to.color && from.color) to.color.copy(from.color);
    if (to.emissive && from.emissive) to.emissive.copy(from.emissive);
    if (typeof from.emissiveIntensity === 'number') to.emissiveIntensity = from.emissiveIntensity;
    if (typeof from.roughness === 'number') to.roughness = from.roughness;
    if (typeof from.metalness === 'number') to.metalness = from.metalness;
  };

  const nodeThreeObject = useCallback((node: any) => {
    const col = colorForNode(node);
    const isActive = activeTitleRef.current && node.title?.toLowerCase() === activeTitleRef.current;
    const base = materialFor(col, !!isActive);
    // Per-node clone: focus dimming is an opacity change, and mutating the
    // shared cached material would dim every node that uses it.
    const mesh = new THREE.Mesh(sphereGeoRef.current!, base.clone());
    const r = nodeRadius(node.linksCount ?? 0);
    mesh.scale.set(r, r, r); mesh.userData.baseScale = r;
    mesh.userData.title = node.title ?? node.id;
    mesh.userData.traceId = node.id;
    mesh.userData.exists = !!node.exists;mesh.userData.kind=node.kind;
    // A node built again (theme, open note) replaces what it had before.
    const replaced = nodeGroupsRef.current.get(node.id);
    if (replaced) {
      detachLabel(node.id);
      disposeNodeMaterials(replaced.group);
    }
    mesh.userData.batch = 'node';
    nodeMeshesRef.current.set(node.id, mesh);

    const group = new THREE.Group();
    // Soft glow halo on every note, folder and topic node. It stays mounted so
    // the bioluminescence toggle updates it live without rebuilding objects.
    const isHub = node.kind === 'folder' || node.kind === 'topic';
    const haloBaseOpacity = isHub ? 0.5 : 0.34;
    const haloMaterial = new THREE.SpriteMaterial({
      map: glowTexture(),
      color: new THREE.Color(col),
      transparent: true,
      opacity: bioluminescenceActive ? haloBaseOpacity : 0,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
      depthTest: true,
    });
    const halo = new THREE.Sprite(haloMaterial);
    const haloScale = r * (isHub ? 5.2 : 4.2);
    halo.scale.set(haloScale, haloScale, 1);
    halo.visible = bioluminescenceActive;
    halo.userData.batch = 'halo';
    halo.userData.baseOpacity = haloBaseOpacity;
    halo.userData.baseScale = haloScale;
    nodeHalosRef.current.set(node.id, halo);
    group.add(halo);

    let ring: THREE.Sprite | null = null;
    if (isHub) {
      const ringMaterial = new THREE.SpriteMaterial({
        map: ringTexture(),
        color: new THREE.Color(focusColor(node.kind)),
        transparent: true,
        opacity: 0,
        depthWrite: false,
      });
      ring = new THREE.Sprite(ringMaterial);
      const ringScale = r * 2.9;
      ring.scale.set(ringScale, ringScale, 1);
      ring.visible = false;
      nodeRingsRef.current.set(node.id, ring);
      group.add(ring);
    }
    group.add(mesh);
    nodeGroupsRef.current.set(node.id, { group, title: labelTitle(node), radius: r });
    refreshLabels();

    // Nodes created while a spotlight is active must match it immediately,
    // before the focus effect gets a chance to run.
    const currentFocus = focusRef.current;
    if (currentFocus) {
      const opacity = currentFocus.ids.has(node.id) ? 1 : 0.2;
      const material = mesh.material as THREE.Material;
      material.transparent = opacity < 1;
      material.opacity = opacity;
      halo.material.opacity = bioluminescenceActive ? haloBaseOpacity * opacity : 0;
      halo.visible = halo.material.opacity > 0.01;
      if (ring) {
        ring.visible = currentFocus.hubId === node.id;
        ring.material.opacity = ring.visible ? 1 : 0;
        ring.material.color.set(focusColor(currentFocus.kind));
      }
    }
    if (typeof window !== 'undefined') kickVisualLoop();
    return group;
  }, [activeTitle, bioluminescenceActive, configuredNodeColor, configuredExistsColor, labelQuality, themeCacheKey, kickVisualLoop]);

  const startTracePulse = () => {
    if (reduceMotionRef.current || !graphVisible()) return;
    if (tracePulseRef.current !== null) cancelAnimationFrame(tracePulseRef.current);
    const started = performance.now();
    const duration = 620;
    const tick = (now: number) => {
      if (!graphVisible()) {
        tracePulseBoostRef.current = 0;
        tracePulseRef.current = null;
        return;
      }
      const progress = Math.min(1, (now - started) / duration);
      tracePulseBoostRef.current = Math.sin(Math.PI * progress) * 0.45;
      applyNodeVisualsRef.current();
      if (progress < 1) {
        tracePulseRef.current = requestAnimationFrame(tick);
      } else {
        tracePulseBoostRef.current = 0;
        applyNodeVisualsRef.current();
        tracePulseRef.current = null;
      }
    };
    tracePulseRef.current = requestAnimationFrame(tick);
  };

  const updateTooltip = (node: any) => {
    const g = graphRef.current;
    if (!g || typeof g.graph2ScreenCoords !== 'function') return;
    try {
      const { x, y } = g.graph2ScreenCoords(node.x, node.y, node.z);
      const next: TooltipState = { x, y, title: node.title ?? node.id, linksCount: node.linksCount ?? 0, exists: !!node.exists };
      const key = `${Math.round(x)}:${Math.round(y)}:${next.title}:${next.linksCount}:${next.exists}`;
      if (key === lastTooltipRef.current) return;
      lastTooltipRef.current = key;
      setTooltip(next);
    } catch {}
  };

  const handleNodeHover = useCallback((node: any | null) => {
    const nextId = node?.id ?? null;
    const previousId = lastHoveredIdRef.current;
    if (previousId && previousId !== nextId && suppressedHubRef.current === previousId) {
      suppressedHubRef.current = null;
    }
    lastHoveredIdRef.current = nextId;
    hoveredIdRef.current = nextId;
    refreshSharpLabels();
    if (nextId !== null && !hoverWeightsRef.current.has(nextId)) {
      hoverWeightsRef.current.set(nextId, 0);
    }
    kickVisualLoop();

    const isHub = node && (node.kind === 'folder' || node.kind === 'topic');
    if (isHub) {
      if (suppressedHubRef.current !== node.id) hoverFocusRef.current?.(node.id);
    } else {
      hoverFocusRef.current?.(null);
    }

    hoveredNodeRef.current = node;
    if (!node) { setTooltip(null); return; }
    updateTooltip(node);
  }, [activeTitle, configuredNodeColor, configuredExistsColor, configuredHoverColor, kickVisualLoop]);

  const handlePointerLeave = useCallback(() => {
    hoveredNodeRef.current = null;
    setTooltip(null);
    lastHoveredIdRef.current = null;
    hoveredIdRef.current = null;
    refreshSharpLabels();
    suppressedHubRef.current = null;
    hoverFocusRef.current?.(null);
    kickVisualLoop();
  }, [kickVisualLoop]);

  const traceLink = useCallback((link?: any) => {
    if (!link) return undefined;
    const endpoint = (value: any) => String(value && typeof value === 'object' ? value.id ?? value.title ?? '' : value ?? '')
      .toLowerCase().replace(/\\/g, '/').replace(/\.md$/, '').trim();
    const key = [endpoint(link.source), endpoint(link.target)].sort().join('|');
    return traceGlow?.links.get(key);
  }, [traceGlow]);
  const linkColor = useCallback(
    (link?: any) => {
      const state = traceLink(link);
      if (traceGlow) {
        if (!state) return isDarkMode ? 'rgba(148, 163, 184, 0.06)' : 'rgba(71, 85, 105, 0.08)';
        if (state.pending) return '#fbbf24';
        if (state.selectedPath) return configuredNodeColor;
        return mixHex(configuredNodeColor, isDarkMode ? '#ffffff' : '#000000', 0.2);
      }
      return link?.kind === 'topic'
        ? TOPIC_LINK_COLOR
        : isGlassTheme
          ? (isDarkMode ? 'rgba(255, 255, 255, 0.25)' : '#475569')
          : (isDarkMode ? LINK_COLOR_DARK : '#475569');
    },
    [configuredNodeColor, isDarkMode, isGlassTheme, traceLink, traceGlow]
  );
  const linkWidth = useCallback((link?: any) => {
    const state = traceLink(link);
    if (traceGlow && !state) return 0.5;
    return state?.selectedPath ? 2.6 : state?.pending ? 1.8 : state?.visited ? 1.4 : 0.8;
  }, [traceLink, traceGlow]);
  const particleCount = useCallback((link?: any) => {
    if (prefersReducedMotion) return 0;
    const state = traceLink(link);
    if (!state) return 0;
    return state.selectedPath ? 4 : state.pending ? 2 : 3;
  }, [prefersReducedMotion, traceLink]);
  const particleColor = useCallback((link?: any) => {
    const state = traceLink(link);
    return state?.pending ? '#fbbf24' : hexToRgba(configuredNodeColor, 0.9);
  }, [configuredNodeColor, traceLink]);

  const handleNodeClick = useCallback((node: any) => {
    const isHub = node.kind === 'folder' || node.kind === 'topic';
    if (isHub && pinnedFocusIdRef.current === node.id) {
      // A second click on the pinned hub clears it and suppresses hover until
      // the pointer leaves the node.
      suppressedHubRef.current = node.id;
      hoverFocusRef.current?.(null);
    } else if (isHub) {
      suppressedHubRef.current = null;
    }
    onSelectNoteByTitleRef.current(node.id);
  }, []);
  // ── Drag coupling ────────────────────────────────────────────────────
  // Dragging a node has to carry its connected nodes along. The resting
  // springs are too slack for that, and the centring pull drags every node
  // back toward the middle, so both are retuned for the gesture. Reduce
  // Motion also stops the engine's countdown after a single tick, which would
  // leave a drag with no simulation at all, so its budget is suspended until
  // the gesture ends.
  const beginNodeDrag = useCallback(() => {
    if (dragTuningRef.current) return;
    const g = graphRef.current;
    const link = g?.d3Force?.('link');
    if (!link?.strength) return;
    const center = g.d3Force?.('center');
    const linkStrength = link.strength();
    dragTuningRef.current = { link, linkStrength, center, centerStrength: center?.strength?.() };
    // Keep each link's own (degree-based) stiffness and raise only the slack
    // ones, so a leaf keeps its firm spring instead of being loosened.
    link.strength((l: any, i: number, links: any[]) =>
      Math.max(Number(linkStrength?.(l, i, links)) || 0, DRAG_LINK_STRENGTH)
    );
    center?.strength?.(DRAG_CENTER_STRENGTH);
    setDragging(true);
  }, []);

  const endNodeDrag = useCallback(() => {
    const tuning = dragTuningRef.current;
    if (!tuning) return;
    dragTuningRef.current = null;
    tuning.link.strength(tuning.linkStrength);
    tuning.center?.strength?.(tuning.centerStrength);
    setDragging(false);
  }, []);

  const handleEngineTick = useCallback(() => { engineRunningRef.current = true; }, []);

  const handleEngineStop = useCallback(() => {
    engineRunningRef.current = false;
    markChanged();
    if (!pendingFrameRef.current) return;
    pendingFrameRef.current = false;
    updateBackground();
    frameCamera(reduceMotionRef.current ? 0 : 400);
  }, []);

  const frameCamera = (duration: number) => {
    const g = graphRef.current;
    if (!g) return;
    const nodes: any[] = stableGraphRef.current?.nodes ?? graphDataRef.current.nodes;
    if (!nodes.length) return;
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity, minZ = Infinity, maxZ = -Infinity;
    for (const n of nodes) {
      if (!Number.isFinite(n.x)) continue;
      const x = n.x ?? 0, y = n.y ?? 0, z = n.z ?? 0;
      minX = Math.min(minX, x); maxX = Math.max(maxX, x);
      minY = Math.min(minY, y); maxY = Math.max(maxY, y);
      minZ = Math.min(minZ, z); maxZ = Math.max(maxZ, z);
    }
    if (minX === Infinity) { try { g.zoomToFit?.(duration, 40); } catch {} return; }
    const cx = (minX + maxX) / 2, cy = (minY + maxY) / 2, cz = (minZ + maxZ) / 2;
    const maxSide = Math.max(maxX - minX, maxY - minY, maxZ - minZ, 1);
    const size = maxSide + LABEL_HEIGHT * 2.5;
    const fov = ((g.camera?.()?.fov ?? 50) * Math.PI) / 180;
    const dist = (size / 2 / Math.tan(fov / 2)) * 1.25;
    const dir = new THREE.Vector3(0.55, 0.8, 0.95).normalize();
    const pos = new THREE.Vector3(cx, cy, cz).addScaledVector(dir, dist);
    updateBackground();
    wake(duration + 200);
    g.cameraPosition?.({ x: pos.x, y: pos.y, z: pos.z }, { x: cx, y: cy, z: cz }, duration);
  };

  useEffect(() => {
    const g = graphRef.current; if (!g) return;
    applyForceTuning(g);
    if (positionsCarriedRef.current) g.alpha?.(0.35);
  }, [graphData]);

  useEffect(() => {
    if (graphData.nodes.length === lastNodeCountRef.current) return;
    lastNodeCountRef.current = graphData.nodes.length;
    if (graphData.nodes.length === 0) return;
    pendingFrameRef.current = true;
  }, [graphData.nodes.length]);

  // Any visual target change (hover, focus, accent, data, bioluminescence)
  // kicks the ~100ms tween loop; it runs once even when already settled.
  useEffect(() => {
    kickVisualLoop();
  }, [
    activeTitle,
    bioluminescenceActive,
    configuredNodeColor,
    configuredExistsColor,
    focus,
    graphData,
    kickVisualLoop,
  ]);

  // Focus rings (hub spotlight) fade smoothly over ~100ms; node opacity/halo
  // dimming is blended by the visual tween loop above.
  useEffect(() => {
    const targets: Array<{ material: THREE.Material; from: number; to: number; sprite: THREE.Sprite }> = [];
    for (const [id, ring] of nodeRingsRef.current) {
      const isHub = !!focus && id === focus.hubId;
      if (isHub && focus) ring.material.color.set(focusColor(focus.kind));
      // Keep every ring visible while its opacity fades; the apply step hides
      // fully transparent sprites so no ring pops out of existence.
      ring.visible = true;
      targets.push({ material: ring.material, from: ring.material.opacity, to: isHub ? 1 : 0, sprite: ring });
    }

    if (focusRafRef.current !== null) {
      cancelAnimationFrame(focusRafRef.current);
      focusRafRef.current = null;
    }

    const apply = (value: number) => {
      for (const target of targets) {
        const material = target.material as any;
        const opacity = target.from + (target.to - target.from) * value;
        material.opacity = opacity;
        const transparent = !!material.isSpriteMaterial || opacity < 1;
        if (material.transparent !== transparent) {
          material.transparent = transparent;
          material.needsUpdate = true;
        }
        if (target.sprite) target.sprite.visible = opacity > 0.01;
      }
    };

    if (reduceMotionRef.current || targets.every((target) => target.from === target.to)) {
      apply(1);
      return;
    }

    const started = performance.now();
    const duration = 100;
    const tick = (now: number) => {
      if (!graphVisible()) {
        apply(1);
        focusRafRef.current = null;
        return;
      }
      const progress = Math.min(1, (now - started) / duration);
      apply(progress);
      if (progress < 1) focusRafRef.current = requestAnimationFrame(tick);
      else focusRafRef.current = null;
    };
    focusRafRef.current = requestAnimationFrame(tick);
  }, [focus, bioluminescenceActive, graphVisible]);

  // Trace glow fades in/out natively on the real nodes; clearing the trace
  // keeps the last trace available while traceFade decays over ~100ms.
  useEffect(() => {
    if (traceGlow) {
      lastTraceGlowRef.current = traceGlow;
      startTracePulse();
    } else if (tracePulseRef.current !== null) {
      cancelAnimationFrame(tracePulseRef.current);
      tracePulseRef.current = null;
      tracePulseBoostRef.current = 0;
    }
    kickVisualLoop();
  }, [traceGlow, configuredNodeColor, bioluminescenceActive, kickVisualLoop]);

  useEffect(() => {
    const g = graphRef.current, controls = g?.controls?.();
    if (!controls) return;
    controls.autoRotateSpeed = autoRotate ? autoRotateSpeed : 0;
  }, [autoRotate, autoRotateSpeed]);

  // Rebuild backdrop + set up glass lighting + tone mapping when theme changes.
  useEffect(() => {
    const g = graphRef.current; if (!g) return;
    const scene = g.scene?.(); if (!scene) return;
    // Paint the canvas background through the scene so three clears the HDR
    // composer buffer in linear working space (the renderer clear colour is
    // stored in output sRGB and would otherwise double-encode to grey when the
    // last composer pass copies the buffer to the sRGB canvas).
    scene.background = new THREE.Color(canvasBackgroundColor);
    setupLighting(scene, COLOR_ACTIVE);
    const renderer = g.renderer?.();
    if (renderer) {
      // Never force ACES filmic without a dedicated HDR output pass: the
      // composer writes directly to the sRGB canvas, so tone mapping here
      // would lift the deep dark background into washed-out grey.
      renderer.toneMapping = isGlassTheme ? THREE.ACESFilmicToneMapping : THREE.NoToneMapping;
      renderer.toneMappingExposure =
        isGlassTheme && bioluminescenceActive
          ? computeBrainExposure(graphData.nodes.length, true).toneMappingExposure
          : 1.0;
    }
    if (bgObjectRef.current) { scene.remove(bgObjectRef.current); disposeBackground(bgObjectRef.current); bgObjectRef.current = null; }
    if (backgroundPattern === 'solid') return;
    const bg = createBackgroundObject(backgroundPattern);
    scene.add(bg); bgObjectRef.current = bg; updateBackground();
    return () => {
      for (const l of lightsRef.current) { scene.remove(l); if ((l as any).dispose) (l as any).dispose(); }
      lightsRef.current = [];
      if (bgObjectRef.current) { scene.remove(bgObjectRef.current); disposeBackground(bgObjectRef.current); bgObjectRef.current = null; }
    };
  }, [backgroundPattern, configuredNodeColor, isGlassTheme, isDarkMode, darkVariant, canvasBackgroundColor, bioluminescenceActive, graphData.nodes.length]);

  // The backdrop lives in the same scene; the key light takes its direction
  // and a little of its tint. Declared after the theme effect, which rebuilds
  // the lights.
  useEffect(() => {
    const scene: THREE.Scene | undefined = graphRef.current?.scene?.();
    if (!scene) return;
    if (backdrop && !backdropRef.current) {
      backdropRef.current = new GraphBackdrop3D(() => wake());
      scene.add(backdropRef.current.group);
    }
    backdropRef.current?.setSize(size.width, size.height);
    backdropRef.current?.setLook(backdrop);
    const source = backdrop ? backdropLight(backdrop.scene) : null;
    for (const child of scene.children) {
      const light = child as THREE.DirectionalLight;
      // The rim light from behind keeps its place.
      if (!light.isDirectionalLight || light.position.y <= 0) continue;
      const original: { position: THREE.Vector3; colour: THREE.Color } =
        (light.userData.original ??= { position: light.position.clone(), colour: light.color.clone() });
      light.position.copy(original.position);
      light.color.copy(original.colour);
      if (!source) continue;
      light.position.set(...source.position);
      light.color.lerp(new THREE.Color(source.colour), 0.6);
    }
    wake();
  }, [backdrop, size, backgroundPattern, configuredNodeColor, isGlassTheme, isDarkMode, canvasBackgroundColor, wake]);

  // Attach / detach ONLY the UnrealBloomPass on ForceGraph3D's
  // postProcessingComposer. The composer always starts with a RenderPass; a
  // disabled bioluminescence toggle or Light mode leaves that chain untouched
  // so rendering stays crisp with zero bloom glow. We deliberately do not add
  // an OutputPass: three-render-objects supplies its clear colour already in
  // output space, so a final sRGB output pass would double-encode the
  // background into washed-out grey (#0D0E12 -> #42444C).
  useEffect(() => {
    const g = graphRef.current;
    if (!g) return;
    const renderer = g.renderer?.();
    const composer = g.postProcessingComposer?.();
    detachBloomPass();
    if (!renderer || !composer) return;
    if (!bioluminescenceActive) {
      renderer.toneMapping = isGlassTheme ? THREE.ACESFilmicToneMapping : THREE.NoToneMapping;
      renderer.toneMappingExposure = 1.0;
      return;
    }
    const exposure = computeBrainExposure(graphData.nodes.length, true);
    let bloom: UnrealBloomPass;
    try {
      const gl = renderer.getContext();
      const canRenderHalfFloat = !!(
        gl.getExtension('EXT_color_buffer_float') ||
        gl.getExtension('EXT_color_buffer_half_float')
      );
      if (!canRenderHalfFloat) {
        renderer.toneMapping = isGlassTheme ? THREE.ACESFilmicToneMapping : THREE.NoToneMapping;
        renderer.toneMappingExposure = 1.0;
        return;
      }
      const resolution = renderer.getSize(new THREE.Vector2());
      bloom = new UnrealBloomPass(
        new THREE.Vector2(Math.max(1, resolution.x), Math.max(1, resolution.y)),
        exposure.bloomStrength * 0.78,
        exposure.bloomRadius,
        Math.max(0.24, exposure.bloomThreshold),
      );
      const passes = composer.passes as any[];
      const renderPassIndex = passes.findIndex((pass) => pass?.isRenderPass === true);
      if (renderPassIndex >= 0) {
        composer.insertPass(bloom, renderPassIndex + 1);
      } else {
        composer.addPass(bloom);
      }
    } catch (error) {
      detachBloomPass();
      console.warn('[graph3d] HDR bloom unavailable; rendering without bloom.', error);
      return;
    }
    bloomPassRef.current = bloom;
    bloomComposerRef.current = composer;
    renderer.toneMapping = isGlassTheme ? THREE.ACESFilmicToneMapping : THREE.NoToneMapping;
    renderer.toneMappingExposure = isGlassTheme ? exposure.toneMappingExposure : 1.0;
    return () => {
      detachBloomPass();
      const liveRenderer = graphRef.current?.renderer?.();
      if (liveRenderer) {
        liveRenderer.toneMapping = isGlassTheme
          ? THREE.ACESFilmicToneMapping
          : THREE.NoToneMapping;
        liveRenderer.toneMappingExposure = 1.0;
      }
    };
  }, [
    bioluminescenceActive,
    isDarkMode,
    isGlassTheme,
    graphData.nodes.length,
    detachBloomPass,
  ]);

  // Labels follow the data, the theme and the quality; the sharp ones also the
  // open note and the focus. A pinned hub's members rank first.
  useEffect(() => {
    refreshLabels();
  }, [graphData, themeMode, labelQuality, refreshLabels]);
  useEffect(() => {
    const pinned = pinnedLabelsRef.current;
    if (!pinnedFocusId) pinnedLabelsRef.current = null;
    else if (focus?.hubId === pinnedFocusId) pinnedLabelsRef.current = focus;
    if (pinnedLabelsRef.current?.hubId !== pinned?.hubId) refreshLabels();
    else refreshSharpLabels();
  }, [activeTitle, focus, pinnedFocusId, refreshLabels, refreshSharpLabels]);

  useEffect(() => {
    const nodeIds = new Set(graphData.nodes.map((n) => n.id));
    for (const id of nodeMeshesRef.current.keys()) { if (!nodeIds.has(id)) nodeMeshesRef.current.delete(id); }
    for (const id of nodeSpritesRef.current.keys()) { if (!nodeIds.has(id)) nodeSpritesRef.current.delete(id); }
    for (const id of nodeRingsRef.current.keys()) { if (!nodeIds.has(id)) nodeRingsRef.current.delete(id); }
    for (const id of nodeHalosRef.current.keys()) { if (!nodeIds.has(id)) nodeHalosRef.current.delete(id); }
    for (const [id, entry] of nodeGroupsRef.current) {
      if (nodeIds.has(id)) continue;
      disposeNodeMaterials(entry.group);
      nodeGroupsRef.current.delete(id);
    }
  }, [graphData]);

  useEffect(() => {
    return () => {
      detachBloomPass();
      hoveredNodeRef.current = null;
      if (graphRef.current) { const controls = graphRef.current.controls?.(); if (controls) controls.dispose?.(); }
      if (focusRafRef.current !== null) cancelAnimationFrame(focusRafRef.current);
      if (tracePulseRef.current !== null) cancelAnimationFrame(tracePulseRef.current);
      if (visualRafRef.current !== null) cancelAnimationFrame(visualRafRef.current);
      visualRafRef.current = null;
      focusRafRef.current = null;
      tracePulseRef.current = null;
      tracePulseBoostRef.current = 0;
      hoverWeightsRef.current.clear();
      focusOpacityRef.current.clear();
      if (labelRafRef.current !== null) cancelAnimationFrame(labelRafRef.current);
      labelRafRef.current = null;
      for (const { group } of nodeGroupsRef.current.values()) disposeNodeGroup(group);
      nodeGroupsRef.current.clear();
      sphereGeoRef.current?.dispose();
      for (const m of matCacheRef.current.values()) m.dispose();
      labelPoolRef.current?.clear();
      backdropRef.current?.dispose();
      backdropRef.current = null;
      ringTextureRef.current?.dispose();
      glowTextureRef.current?.dispose();
      nodeMeshesRef.current.clear();
      nodeSpritesRef.current.clear();
      nodeRingsRef.current.clear();
      nodeHalosRef.current.clear();
    };
  }, [detachBloomPass]);

  const handleResetCamera = () => {
    const g = graphRef.current; if (!g) return;
    const duration = reduceMotionRef.current ? 0 : 600;
    wake(duration + 200);
    try { g.zoomToFit?.(duration, 40); } catch { frameCamera(duration); }
  };

  const pickNodeAt = (clientX: number, clientY: number): GraphNode | null => {
    const g = graphRef.current;
    const rect = containerRef.current?.getBoundingClientRect();
    const nodes = stableGraphRef.current?.nodes ?? [];
    if (!g || !rect || !nodes.length) return null;
    const px = clientX - rect.left;
    const py = clientY - rect.top;
    let best: GraphNode | null = null;
    let bestDistance = Infinity;
    for (const node of nodes) {
      if (!Number.isFinite(node.x) || !Number.isFinite(node.y) || !Number.isFinite(node.z)) continue;
      const projected = g.graph2ScreenCoords?.(node.x, node.y, node.z) as { x: number; y: number } | undefined;
      if (!projected || !Number.isFinite(projected.x) || !Number.isFinite(projected.y)) continue;
      const distance = Math.hypot(projected.x - px, projected.y - py);
      const hit = Math.max(18, Math.min(32, 10 + (node.linksCount ?? 1) * 1.5));
      if (distance <= hit && distance < bestDistance) {
        bestDistance = distance;
        best = node as GraphNode;
      }
    }
    return best;
  };

  const withPaneClose = (items: ContextMenuEntry[]): ContextMenuEntry[] => {
    if (!onClose) return items;
    return [
      ...items,
      { kind: 'separator', id: 'sep-close-graph-pane' },
      { kind: 'item', id: 'close-graph-pane', label: 'Close Graph Pane', icon: X, onSelect: onClose },
    ];
  };

  useContextMenu('graph', (event, target) => {
    if (!target) return null;
    if (!target.closest?.('.graph-canvas') || target.closest?.('button, a')) return 'suppress';
    const mouse = event as MouseEvent;
    const node = pickNodeAt(mouse.clientX, mouse.clientY);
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

  useEffect(() => {
    const el = containerRef.current; if (!el) return;
    let disposed = false;
    let raf = 0;

    // Cap the renderer pixel ratio to 1.5 (ForceGraph3D defaults to 2) to
    // avoid 4x-9x HiDPI overdraw and thermal load while staying crisp.
    const capPixelRatio = () => {
      const renderer = graphRef.current?.renderer?.();
      if (!renderer?.setPixelRatio) return;
      try {
        const ratio = Math.min(window.devicePixelRatio || 1, 1.5);
        if (renderer.getPixelRatio?.() !== ratio) renderer.setPixelRatio(ratio);
      } catch { /* renderer unavailable during teardown */ }
    };

    let hidden = false;
    const applyVisibility = () => {
      if (!graphRef.current) return;
      if (!graphVisible()) {
        hidden = true;
      } else if (hidden) {
        hidden = false;
        applyNodeVisualsRef.current();
        kickVisualLoop();
        if (traceGlowRef.current) startTracePulse();
      }
      wake();
    };

    let batch: GraphBatch | null = null;
    let lastStep = 0;
    let lastTooltipAt = 0;
    let controls: any = null;
    const onCameraChange = () => wake(250, false);
    /** Draws one frame of the force graph; true while it is still moving. */
    const drawFrame = (now: number, dt: number, energy: number) => {
      const g = graphRef.current;
      if (!g) return false;
      const focused = document.hasFocus();
      if (!controls) {
        controls = g.controls?.();
        controls?.addEventListener?.('change', onCameraChange);
      }
      const orbit = autoRotateRef.current && focused;
      // The first frame after a pause would turn by the whole pause at once.
      if (controls) controls.autoRotate = orbit && now - lastStep < 100;
      lastStep = now;
      const sky = backdropRef.current;
      if (sky?.active) {
        if (!reduceMotionRef.current) backdropTimeRef.current += dt * energy;
        sky.update(backdropTimeRef.current, g.camera());
      }
      // Resuming runs one tick of the library at once; pausing drops the next.
      g.resumeAnimation?.();
      g.pauseAnimation?.();
      // The tooltip follows its node a few times a second; each move of it is a
      // React render.
      const tooltipDue = !!hoveredNodeRef.current && now - lastTooltipAt >= 120;
      if (tooltipDue) {
        lastTooltipAt = now;
        updateTooltip(hoveredNodeRef.current);
      }
      return (
        orbit ||
        engineRunningRef.current ||
        !!dragTuningRef.current ||
        pointerHeldRef.current ||
        now < awakeUntilRef.current ||
        (traceRunningRef.current && focused && !reduceMotionRef.current) ||
        [visualRafRef, focusRafRef, tracePulseRef, labelRafRef].some((ref) => ref.current !== null)
      );
    };

    const onPointerDown = () => { pointerHeldRef.current = true; wake(250, false); };
    const onPointerUp = () => {
      if (!pointerHeldRef.current) return;
      pointerHeldRef.current = false;
      wake();
    };
    const onActivity = () => wake(250, false);
    el.addEventListener('pointerdown', onPointerDown, true);
    el.addEventListener('pointermove', onActivity, true);
    el.addEventListener('pointerleave', onActivity);
    el.addEventListener('wheel', onActivity, { capture: true, passive: true });
    el.addEventListener('webglcontextrestored', onActivity, true);
    window.addEventListener('pointerup', onPointerUp, true);
    window.addEventListener('pointercancel', onPointerUp, true);
    // Auto-rotate stops with the window's focus and starts again with it.
    window.addEventListener('focus', onActivity);

    capPixelRatio();
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0]; if (!entry) return;
      const { width, height } = entry.contentRect;
      if (width > 0 && height > 0) setSize({ width, height });
      capPixelRatio();
      applyVisibility();
    });
    observer.observe(el);
    document.addEventListener('visibilitychange', applyVisibility);
    // Wait one frame so the ForceGraph3D animation loop is initialized before
    // stopping it and before capping the renderer pixel ratio.
    raf = requestAnimationFrame(() => {
      raf = 0;
      if (disposed) return;
      capPixelRatio();
      graphRef.current?.pauseAnimation?.();
      const scene: THREE.Scene | undefined = graphRef.current?.scene?.();
      if (scene) {
        batch = new GraphBatch();
        scene.add(batch.group);
        // World matrices and batches follow only frames where objects changed,
        // so turning the camera costs neither.
        scene.matrixWorldAutoUpdate = false;
        scene.onBeforeRender = () => {
          const changed = changedUntilRef.current;
          if (!(
            engineRunningRef.current || dragTuningRef.current || traceGlowRef.current ||
            [visualRafRef, focusRafRef, tracePulseRef, labelRafRef].some((ref) => ref.current !== null) ||
            changed.frames > 0 || performance.now() < changed.time
          )) return;
          changed.frames -= 1;
          scene.updateMatrixWorld();
          batch!.sync(scene);
        };
      }
      ambientRef.current = registerAmbient({
        frame: drawFrame,
        isVisible: graphVisible,
        // Trace particles are the only thing that moves by itself; the backdrop
        // drifts only in frames drawn for another reason.
        drifts: () => !reduceMotionRef.current && !!traceGlowRef.current?.links.size,
      });
      wake(1000);
    });

    return () => {
      disposed = true;
      if (raf) cancelAnimationFrame(raf);
      batch?.dispose();
      batch?.group.removeFromParent();
      ambientRef.current?.dispose();
      ambientRef.current = null;
      controls?.removeEventListener?.('change', onCameraChange);
      el.removeEventListener('pointerdown', onPointerDown, true);
      el.removeEventListener('pointermove', onActivity, true);
      el.removeEventListener('pointerleave', onActivity);
      el.removeEventListener('wheel', onActivity, true);
      el.removeEventListener('webglcontextrestored', onActivity, true);
      window.removeEventListener('pointerup', onPointerUp, true);
      window.removeEventListener('pointercancel', onPointerUp, true);
      window.removeEventListener('focus', onActivity);
      observer.disconnect();
      document.removeEventListener('visibilitychange', applyVisibility);
    };
  }, [graphVisible, kickVisualLoop, wake]);

  // Data, theme, colours, focus, trace, labels and size all arrive as a commit.
  useEffect(() => {
    wake();
  });

  const renderedNoteCount = useMemo(
    () =>
      graphData.nodes.reduce(
        (count, node) => count + (node.kind === 'folder' || node.kind === 'topic' ? 0 : 1),
        0,
      ),
    [graphData],
  );
  // Folder and topic hubs are not notes.
  const totalNoteCount = useMemo(
    () =>
      fullGraphData.nodes.reduce(
        (count, node) => count + (node.kind === 'folder' || node.kind === 'topic' ? 0 : 1),
        0,
      ),
    [fullGraphData],
  );
  const bannerVisible = highScaleInfo
    ? highScaleInfo.truncated || highScaleInfo.hiddenTopics > 0
    : highScaleSubset.truncated;
  const bannerTotalNotes = highScaleInfo?.totalNotes ?? totalNoteCount;
  const bannerHiddenNotes = highScaleInfo ? Math.max(0, bannerTotalNotes - renderedNoteCount) : 0;
  const bannerHiddenTopics = highScaleInfo?.hiddenTopics ?? 0;
  const bannerRef = useClearOfStatusBadge();

  return (
    <div data-region="graph" className="flex-1 bg-neutral-950/20 border-r border-slate-900/60 flex flex-col h-full relative select-none overflow-hidden">
      <div className="graph-header px-6 py-3.5 border-b border-slate-900/60 bg-slate-950/20 shrink-0">
        <div className="graph-header-title flex items-center gap-2">
          <Network className="w-4 h-4 text-brand-400 shrink-0" />
          <h2 className="ui-heading text-sm font-semibold text-slate-100">Knowledge Network</h2>
        </div>
        <div className="graph-header-controls text-xs text-slate-500 font-medium flex items-center gap-2">
          {toolbarExtra}
          <span className="graph-hint">Drag to rotate • Scroll to zoom • Right-drag to pan</span>
          <button onClick={() => setAutoRotate((v) => !v)} title="Slowly rotate the camera around the graph" aria-pressed={autoRotate}
            className={`graph-icon-btn p-1.5 rounded-md border transition-colors flex items-center gap-1 ${autoRotate ? 'bg-brand-500/20 border-brand-500/50 text-brand-400' : 'bg-slate-900/60 border-slate-800/80 text-slate-400 hover:text-brand-400 hover:border-brand-500/50'}`}>
            <Orbit className="w-3.5 h-3.5" filled={autoRotate} />
          </button>
          <button onClick={handleResetCamera} title="Reset camera to fit all nodes in view"
            className="graph-icon-btn p-1.5 rounded-md bg-slate-900/60 border border-slate-800/80 text-slate-400 hover:text-brand-400 hover:border-brand-500/50 transition-colors flex items-center gap-1">
            <Home className="w-3.5 h-3.5" />
          </button>
          {onClose && (
            <button type="button" onClick={onClose} title="Close graph pane" aria-label="Close graph pane"
              className="graph-icon-btn graph-pane-close p-1.5 rounded-md bg-slate-900/60 border border-slate-800/80 text-slate-400 hover:text-brand-400 hover:border-brand-500/50 transition-colors flex items-center gap-1">
              <X className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>
      <div
        ref={containerRef}
        data-bioluminescence={bioluminescence ? 'true' : 'false'}
        data-graph-backdrop={backdrop?.scene ?? 'none'}
        className="graph-canvas flex-1 overflow-hidden relative bg-[var(--color-base)]"
        title="Drag to rotate • Scroll to zoom • Right-drag to pan"
        onPointerLeave={handlePointerLeave}
      >
        <ForceGraph3D
          ref={graphRef} graphData={stableData} width={size.width} height={size.height}
          controlType="orbit"
          backgroundColor={canvasBackgroundColor}
          nodeThreeObject={nodeThreeObject} linkColor={linkColor}
          linkOpacity={isDarkMode ? 0.2 : 0.45}
          linkWidth={linkWidth} linkDirectionalParticles={particleCount} linkDirectionalParticleSpeed={0.006}
          linkDirectionalParticleWidth={1.7} linkDirectionalParticleColor={particleColor}
          onNodeClick={handleNodeClick} onNodeHover={handleNodeHover}
          onNodeDrag={beginNodeDrag} onNodeDragEnd={endNodeDrag}
          onBackgroundClick={() => { clearFocusRef.current?.(); clearTraceRef.current?.(); }}
          onEngineStop={handleEngineStop}
          onEngineTick={handleEngineTick}
          warmupTicks={prefersReducedMotion ? 160 : 0}
          cooldownTicks={prefersReducedMotion && !dragging ? 1 : Infinity}
          cooldownTime={prefersReducedMotion && !dragging ? 0 : 1200}
        />
        {focusOverlay}
        {bannerVisible && (
          <div
            ref={bannerRef}
            className="graph-high-scale-banner max-w-[calc(100%-2rem)] absolute bottom-4 right-4 z-20 flex items-center gap-3 rounded-xl border border-slate-700/70 bg-slate-900/90 px-3.5 py-2 text-[11px] text-slate-300 shadow-lg backdrop-blur-md"
            role="status"
            data-graph-high-scale-banner
            data-graph-total-notes={bannerTotalNotes}
            data-graph-hidden-notes={bannerHiddenNotes}
            data-graph-hidden-topics={bannerHiddenTopics}
          >
            <span>
              {highScaleInfo ? (
                <>
                  Showing {renderedNoteCount.toLocaleString()} of {bannerTotalNotes.toLocaleString()} notes
                  {bannerHiddenNotes > 0 && ` · ${bannerHiddenNotes.toLocaleString()} notes not shown`}
                  {bannerHiddenTopics > 0 && ` · ${bannerHiddenTopics.toLocaleString()} topics not shown`}
                </>
              ) : (
                <>
                  Showing top {renderedNoteCount.toLocaleString()} connected hubs &amp; active
                  neighborhood of {totalNoteCount.toLocaleString()} notes
                </>
              )}{' '}
              &middot; Switch to Brain 3D for full-vault view
            </span>
            <button
              type="button"
              className="shrink-0 rounded-md border border-brand-500/40 bg-brand-500/10 px-2 py-1 font-medium text-brand-300 transition-colors hover:bg-brand-500/20"
              onClick={() => onSwitchToBrain3D?.()}
            >
              Switch to Brain 3D
            </button>
          </div>
        )}
        {tooltip && (
          <div className="absolute z-10 pointer-events-none bg-slate-900/95 border border-slate-700/80 rounded-lg px-3 py-2 shadow-2xl backdrop-blur-sm"
            style={{ left: tooltip.x + 14, top: tooltip.y - 8, transform: 'translateY(-100%)' }}>
            <div className="text-xs font-semibold text-slate-100 max-w-[220px] truncate">{tooltip.title}</div>
            <div className="text-xs text-slate-400 mt-0.5 flex items-center gap-1.5">
              <span className={`w-1.5 h-1.5 rounded-full ${tooltip.exists ? (tooltip.title.toLowerCase() === activeTitle ? 'bg-brand-500' : 'bg-brand-400') : 'bg-slate-600'}`} />
              {tooltip.linksCount} connection{tooltip.linksCount === 1 ? '' : 's'}{!tooltip.exists && ' \u2022 uncreated'}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};