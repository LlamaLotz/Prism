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
import type { TraceGlow } from '../services/traceGlow';
import { computeBrainExposure } from './graph/brainGeometry';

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
  buildNodeContextMenu?: (node: GraphNode | null) => ContextMenuEntry[];
  buildEmptyContextMenu?: (options: { onReset: () => void; autoRotate?: boolean; onToggleAutoRotate?: () => void }) => ContextMenuEntry[];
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
  graphData,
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
  buildNodeContextMenu,
  buildEmptyContextMenu,
}) => {
  const graphRef = useRef<any>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const pausedRef = useRef(false);
  const inViewRef = useRef(true);
  const engineRunningRef = useRef(true);
  const controlsActiveRef = useRef(false);
  const draggingRef = useRef(false);
  const holdUntilRef = useRef(0);
  const idleTimerRef = useRef<number | null>(null);
  const wakeRenderRef = useRef<(holdMs?: number) => void>(() => {});
  const maybePauseRef = useRef<() => void>(() => {});
  const graphVisible = useCallback(() => {
    const el = containerRef.current;
    return inViewRef.current && !!el && !document.hidden && el.clientWidth > 0 && el.clientHeight > 0;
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
  const labelCacheRef = useRef<Map<string, THREE.Sprite>>(new Map());
  const nodeGroupsRef = useRef<Set<THREE.Group>>(new Set());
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
  const tooltipTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const activeTitle = activeNote?.title?.toLowerCase();
  const lastTooltipRef = useRef('');
  const activeTitleRef = useRef(activeTitle);
  activeTitleRef.current = activeTitle;
  const activeNoteRef = useRef(activeNote);
  activeNoteRef.current = activeNote;
  const isNodeActive = useCallback((node: any): boolean => {
    if (!node || node.kind === 'folder' || node.kind === 'topic') return false;
    const note = activeNoteRef.current;
    if (!note) return false;
    const norm = (value: unknown) =>
      String(value ?? '').toLowerCase().replace(/\\/g, '/').replace(/\.md$/, '').replace(/^\/+|\/+$/g, '');
    const id = norm(node.id ?? node.traceId);
    if (!id) return false;
    const rel = norm((note as any).relativePath);
    const full = norm(note.path);
    if (rel && id === rel) return true;
    if (full && id === full) return true;
    return !!full && full.endsWith(`/${id}`);
  }, []);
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
  const configuredExistsColor = mixHex(configuredNodeColor, '#ffffff', 0.22);
  const configuredHoverColor = mixHex(configuredNodeColor, '#ffffff', 0.35);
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
  const configuredColorsRef = useRef({
    active: configuredNodeColor,
    exists: configuredExistsColor,
    hover: configuredHoverColor,
  });
  configuredColorsRef.current = {
    active: configuredNodeColor,
    exists: configuredExistsColor,
    hover: configuredHoverColor,
  };
  const isGlassRef = useRef(isGlassTheme);
  isGlassRef.current = isGlassTheme;
  const applyNodeVisualsRef = useRef<() => void>(() => {});

  const applyNodeVisuals = () => {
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
      const isActive = isNodeActive({ id: mesh.userData.traceId, kind });
      const focusTarget = !focusIds || focusIds.has(id) ? 1 : 0.2;
      const focusCurrent = focusOpacityRef.current.get(id) ?? focusTarget;
      const hover = hoverWeightsRef.current.get(id) ?? 0;

      const normalHex =
        kind === 'topic'
          ? TOPIC_COLOR
          : isActive
            ? colors.active
            : kind === 'folder'
              ? '#a78bfa'
              : mesh.userData.exists
                ? colors.exists
                : COLOR_MISSING;
      const hoverHex = kind === 'topic' ? TOPIC_HOVER_COLOR : colors.hover;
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
      const baseIntensity = baseEmissive * (1 + 0.45 * hover);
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
  };
  applyNodeVisualsRef.current = applyNodeVisuals;

  const wakeRender = useCallback((holdMs = 0) => {
    if (typeof window === 'undefined') return;
    const g = graphRef.current;
    if (!g) return;
    const now = performance.now();
    if (holdMs > 0) holdUntilRef.current = Math.max(holdUntilRef.current, now + holdMs);
    if (graphVisible() && pausedRef.current) {
      pausedRef.current = false;
      try { g.resumeAnimation?.(); } catch { /* not initialized yet */ }
    }
    if (idleTimerRef.current) clearTimeout(idleTimerRef.current);
    const delay = Math.max(40, holdUntilRef.current - now + 30);
    idleTimerRef.current = window.setTimeout(() => {
      idleTimerRef.current = null;
      maybePauseRef.current();
    }, delay);
  }, [graphVisible]);
  wakeRenderRef.current = wakeRender;
  const maybePause = useCallback(() => {
    const g = graphRef.current;
    if (!g) return;
    const now = performance.now();
    if (holdUntilRef.current > now) {
      if (idleTimerRef.current) clearTimeout(idleTimerRef.current);
      idleTimerRef.current = window.setTimeout(() => {
        idleTimerRef.current = null;
        maybePauseRef.current();
      }, holdUntilRef.current - now + 20);
      return;
    }
    const active =
      autoRotateRef.current ||
      engineRunningRef.current ||
      controlsActiveRef.current ||
      draggingRef.current ||
      visualRafRef.current !== null ||
      focusRafRef.current !== null ||
      tracePulseRef.current !== null;
    if (!active || !graphVisible()) {
      if (!pausedRef.current) {
        pausedRef.current = true;
        try { g.pauseAnimation?.(); } catch { /* already paused */ }
      }
    } else if (pausedRef.current && graphVisible()) {
      pausedRef.current = false;
      try { g.resumeAnimation?.(); } catch { /* not initialized */ }
    }
  }, [graphVisible]);
  maybePauseRef.current = maybePause;

  const kickVisualLoop = useCallback(() => {
    if (typeof window === 'undefined' || visualRafRef.current !== null) return;
    if (!graphVisible()) return;
    wakeRenderRef.current(200);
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
        maybePauseRef.current();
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
    if (node.kind === 'topic') return TOPIC_COLOR;
    if (isNodeActive(node)) return configuredNodeColor;
    return node.kind==='folder' ? '#a78bfa' : node.exists ? configuredExistsColor : COLOR_MISSING;
  };

  // ── Canvas-texture label sprite ──────────────────────────────────────
  const makeLabelSprite = (text: string): THREE.Sprite => {
    const cacheKey = `${text}::${themeModeRef.current}`;
    const cached = labelCacheRef.current.get(cacheKey);
    if (cached) return cached;
    const dpr = Math.min(window.devicePixelRatio || 1, labelQuality === 'high' ? 3 : 1);
    const fontPx = 116;
    const padX = 52; const maxTextW = 1176; const pillH = 264; const radius = 60;
    const measure = document.createElement('canvas');
    measure.width = maxTextW + padX * 2; measure.height = pillH;
    const mctx = measure.getContext('2d')!;
    mctx.font = `600 ${fontPx}px Inter, 'Segoe UI', system-ui, -apple-system, sans-serif`;
    mctx.textBaseline = 'middle';
    let label = text;
    if (mctx.measureText(label).width > maxTextW) {
      let lo = 0, hi = label.length;
      while (lo < hi) { const mid = (lo + hi + 1) >> 1; if (mctx.measureText(label.slice(0, mid) + '\u2026').width <= maxTextW) lo = mid; else hi = mid - 1; }
      label = label.slice(0, lo).trimEnd() + '\u2026';
    }
    const textW = Math.min(mctx.measureText(label).width, maxTextW);
    const w = textW + padX * 2;
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.ceil(w * dpr)); canvas.height = Math.ceil(pillH * dpr);
    const ctx = canvas.getContext('2d')!;
    ctx.scale(dpr, dpr);
    ctx.font = `600 ${fontPx}px Inter, 'Segoe UI', system-ui, -apple-system, sans-serif`;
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
    labelCacheRef.current.set(cacheKey, sprite);
    return sprite;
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
    const isActive = isNodeActive(node);
    const base = materialFor(col, !!isActive);
    // Per-node clone: focus dimming is an opacity change, and mutating the
    // shared cached material would dim every node that uses it.
    const mesh = new THREE.Mesh(sphereGeoRef.current!, base.clone());
    const r = nodeRadius(node.linksCount ?? 0);
    mesh.scale.set(r, r, r); mesh.userData.baseScale = r;
    mesh.userData.title = node.title ?? node.id;
    mesh.userData.traceId = node.id;
    mesh.userData.exists = !!node.exists;mesh.userData.kind=node.kind;
    nodeMeshesRef.current.set(node.id, mesh);

    // Dense overview graphs skip per-node label sprites and glow halos: 500+
    // canvas textures/sprites dominate frame time and labels are unreadable.
    const denseGraph = graphData.nodes.length > 300;
    const label = denseGraph
      ? null
      : (() => {
          const cachedLabel = makeLabelSprite(node.title ?? node.id);
          // Clone the sprite material (sharing the cached texture) so each node can
          // fade independently and no sprite is re-parented between groups.
          const sprite = new THREE.Sprite(cachedLabel.material.clone());
          sprite.raycast = () => {};
          sprite.scale.copy(cachedLabel.scale);
          sprite.position.set(0, r + LABEL_HEIGHT / 2 + 1.5, 0);
          nodeSpritesRef.current.set(node.id, sprite);
          return sprite;
        })();

    const group = new THREE.Group();
    const isHub = node.kind === 'folder' || node.kind === 'topic';
    let halo: THREE.Sprite | null = null;
    const haloBaseOpacity = isHub ? 0.5 : 0.34;
    if (!denseGraph) {
      // Soft glow halo on every note, folder and topic node. It stays mounted so
      // the bioluminescence toggle updates it live without rebuilding objects.
      const haloMaterial = new THREE.SpriteMaterial({
        map: glowTexture(),
        color: new THREE.Color(col),
        transparent: true,
        opacity: bioluminescenceActive ? haloBaseOpacity : 0,
        blending: THREE.AdditiveBlending,
        depthWrite: false,
        depthTest: true,
      });
      halo = new THREE.Sprite(haloMaterial);
      halo.raycast = () => {};
      const haloScale = r * (isHub ? 5.2 : 4.2);
      halo.scale.set(haloScale, haloScale, 1);
      halo.visible = bioluminescenceActive;
      halo.userData.baseOpacity = haloBaseOpacity;
      halo.userData.baseScale = haloScale;
      nodeHalosRef.current.set(node.id, halo);
      group.add(halo);
    }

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
      ring.raycast = () => {};
      const ringScale = r * 2.9;
      ring.scale.set(ringScale, ringScale, 1);
      ring.visible = false;
      nodeRingsRef.current.set(node.id, ring);
      group.add(ring);
    }
    group.add(mesh);
    if (label) group.add(label);
    nodeGroupsRef.current.add(group);

    // Nodes created while a spotlight is active must match it immediately,
    // before the focus effect gets a chance to run.
    const currentFocus = focusRef.current;
    if (currentFocus) {
      const opacity = currentFocus.ids.has(node.id) ? 1 : 0.2;
      const material = mesh.material as THREE.Material;
      material.transparent = opacity < 1;
      material.opacity = opacity;
      if (label) {
        label.material.transparent = true;
        label.material.opacity = opacity;
      }
      if (halo) {
        halo.material.opacity = bioluminescenceActive ? haloBaseOpacity * opacity : 0;
        halo.visible = halo.material.opacity > 0.01;
      }
      if (ring) {
        ring.visible = currentFocus.hubId === node.id;
        ring.material.opacity = ring.visible ? 1 : 0;
        ring.material.color.set(focusColor(currentFocus.kind));
      }
    }
    if (typeof window !== 'undefined') kickVisualLoop();
    return group;
  }, [bioluminescenceActive, configuredNodeColor, configuredExistsColor, labelQuality, themeCacheKey, kickVisualLoop, graphData.nodes.length]);

  const startTracePulse = () => {
    if (reduceMotionRef.current || !graphVisible()) return;
    if (tracePulseRef.current !== null) cancelAnimationFrame(tracePulseRef.current);
    wakeRenderRef.current(760);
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
        maybePauseRef.current();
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
  const startTooltipPoll = (node: any) => {
    if (tooltipTimerRef.current) clearInterval(tooltipTimerRef.current);
    tooltipTimerRef.current = setInterval(() => updateTooltip(node), 120);
  };
  const stopTooltipPoll = () => {
    if (tooltipTimerRef.current) { clearInterval(tooltipTimerRef.current); tooltipTimerRef.current = null; }
  };

  const handleNodeHover = useCallback((node: any | null) => {
    const nextId = node?.id ?? null;
    const previousId = lastHoveredIdRef.current;
    if (previousId && previousId !== nextId && suppressedHubRef.current === previousId) {
      suppressedHubRef.current = null;
    }
    lastHoveredIdRef.current = nextId;
    hoveredIdRef.current = nextId;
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

    if (!node) { stopTooltipPoll(); setTooltip(null); return; }
    updateTooltip(node);
    startTooltipPoll(node);
  }, [activeTitle, configuredNodeColor, configuredExistsColor, configuredHoverColor, kickVisualLoop]);

  const handlePointerLeave = useCallback(() => {
    stopTooltipPoll();
    setTooltip(null);
    lastHoveredIdRef.current = null;
    hoveredIdRef.current = null;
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
          ? (isDarkMode ? 'rgba(255, 255, 255, 0.25)' : 'rgba(0, 0, 0, 0.20)')
          : (isDarkMode ? LINK_COLOR_DARK : 'rgba(30, 41, 59, 0.15)');
    },
    [configuredNodeColor, isDarkMode, isGlassTheme, traceLink, traceGlow]
  );
  const linkWidth = useCallback((link?: any) => {
    const state = traceLink(link);
    // Resting links use width 0 -> three-forcegraph draws lightweight THREE.Line
    // primitives (1px) instead of thousands of cylinder meshes/draw calls. Only
    // active trace paths promote to thick cylinders.
    if (!state) return 0;
    return state.selectedPath ? 2.6 : state.pending ? 1.8 : state.visited ? 1.4 : 0;
  }, [traceLink]);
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
    engineRunningRef.current = true;
    draggingRef.current = true;
    wakeRenderRef.current(0);
    // A settled/slow simulation must reheat when the user grabs a node.
    try {
      (g as any)?.d3ReheatSimulation?.();
    } catch {
      // best-effort; force-graph also reheats on drag internally
    }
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
    draggingRef.current = false;
    tuning.link.strength(tuning.linkStrength);
    tuning.center?.strength?.(tuning.centerStrength);
    setDragging(false);
    wakeRenderRef.current(500);
  }, []);

  const handleEngineStop = useCallback(() => {
    engineRunningRef.current = false;
    if (pendingFrameRef.current) {
      pendingFrameRef.current = false;
      updateBackground();
      frameCamera(reduceMotionRef.current ? 0 : 400);
    }
    wakeRenderRef.current(reduceMotionRef.current ? 80 : 620);
    maybePauseRef.current();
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
    g.cameraPosition?.({ x: pos.x, y: pos.y, z: pos.z }, { x: cx, y: cy, z: cz }, duration);
  };

  useEffect(() => {
    const g = graphRef.current; if (!g) return;
    applyForceTuning(g);
    engineRunningRef.current = graphData.nodes.length > 0;
    pendingFrameRef.current = true;
    wakeRenderRef.current(0);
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
      wakeRenderRef.current(120);
      return;
    }

    wakeRenderRef.current(220);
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
      else {
        focusRafRef.current = null;
        maybePauseRef.current();
      }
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
    controls.autoRotate = autoRotate;
    controls.autoRotateSpeed = autoRotate ? autoRotateSpeed : 0;
    if (autoRotate) wakeRenderRef.current(0);
    else maybePauseRef.current();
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
      // Half-resolution HDR bloom keeps the same glow with 4x less fill-rate.
      bloom = new UnrealBloomPass(
        new THREE.Vector2(Math.max(1, Math.round(resolution.x * 0.5)), Math.max(1, Math.round(resolution.y * 0.5))),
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

  useEffect(() => {
    const titles = new Set<string>();
    for (const n of graphData.nodes) { const t = n.title ?? n.id; if (t) titles.add(String(t)); }
    const nodeIds = new Set(graphData.nodes.map((n) => n.id));
    for (const id of nodeMeshesRef.current.keys()) { if (!nodeIds.has(id)) nodeMeshesRef.current.delete(id); }
    for (const id of nodeSpritesRef.current.keys()) { if (!nodeIds.has(id)) nodeSpritesRef.current.delete(id); }
    for (const id of nodeRingsRef.current.keys()) { if (!nodeIds.has(id)) nodeRingsRef.current.delete(id); }
    for (const id of nodeHalosRef.current.keys()) { if (!nodeIds.has(id)) nodeHalosRef.current.delete(id); }
    for (const [title, sprite] of labelCacheRef.current) {
      if (titles.has(title)) continue;
      sprite.userData.texture?.dispose?.(); sprite.material?.dispose?.();
      labelCacheRef.current.delete(title);
    }
  }, [graphData]);

  useEffect(() => {
    return () => {
      if (idleTimerRef.current) {
        clearTimeout(idleTimerRef.current);
        idleTimerRef.current = null;
      }
      detachBloomPass();
      stopTooltipPoll();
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
      for (const group of nodeGroupsRef.current) disposeNodeGroup(group);
      nodeGroupsRef.current.clear();
      sphereGeoRef.current?.dispose();
      for (const m of matCacheRef.current.values()) m.dispose();
      for (const sprite of labelCacheRef.current.values()) { sprite.userData.texture?.dispose?.(); sprite.material?.dispose?.(); }
      ringTextureRef.current?.dispose();
      glowTextureRef.current?.dispose();
      nodeMeshesRef.current.clear();
      nodeSpritesRef.current.clear();
      nodeRingsRef.current.clear();
      nodeHalosRef.current.clear();
      labelCacheRef.current.clear();
    };
  }, [detachBloomPass]);

  const handleResetCamera = () => {
    const g = graphRef.current; if (!g) return;
    const duration = reduceMotionRef.current ? 0 : 600;
    wakeRenderRef.current(duration + 200);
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

  // Keep bloom mip chains at half resolution after container resizes.
  useEffect(() => {
    let raf = 0;
    const apply = () => {
      bloomPassRef.current?.setSize(
        Math.max(1, Math.round(size.width * 0.5)),
        Math.max(1, Math.round(size.height * 0.5)),
      );
    };
    raf = requestAnimationFrame(() => {
      raf = requestAnimationFrame(apply);
    });
    return () => cancelAnimationFrame(raf);
  }, [size.width, size.height, bioluminescenceActive, themeMode]);

  // Links are not pickable (and sprites are excluded above), so pointer
  // raycasting tests only the visible node spheres instead of thousands of
  // cylinder/link objects every 50 ms.
  useEffect(() => {
    let raf1 = 0;
    let raf2 = 0;
    const patch = () => {
      const scene = graphRef.current?.scene?.();
      scene?.traverse((obj: any) => {
        if (obj.__graphObjType === 'link') {
          obj.raycast = () => {};
          obj.traverse?.((child: any) => {
            if (child !== obj) child.raycast = () => {};
          });
        }
      });
    };
    patch();
    raf1 = requestAnimationFrame(() => {
      patch();
      raf2 = requestAnimationFrame(patch);
    });
    return () => {
      cancelAnimationFrame(raf1);
      cancelAnimationFrame(raf2);
    };
  }, [stableData, traceGlow]);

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

    const applyVisibility = () => {
      const g = graphRef.current;
      if (!g) return;
      const visible = graphVisible();
      if (!visible) {
        if (!pausedRef.current) {
          pausedRef.current = true;
          if (tooltipTimerRef.current) {
            clearInterval(tooltipTimerRef.current);
            tooltipTimerRef.current = null;
          }
          try { g.pauseAnimation?.(); } catch { /* already paused */ }
        }
      } else {
        pausedRef.current = false;
        try { g.resumeAnimation?.(); } catch { /* retry on next frame */ }
        applyNodeVisualsRef.current();
        kickVisualLoop();
        if (traceGlowRef.current) startTracePulse();
        wakeRenderRef.current(220);
        maybePauseRef.current();
      }
    };

    capPixelRatio();
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0]; if (!entry) return;
      const { width, height } = entry.contentRect;
      if (width > 0 && height > 0) setSize({ width, height });
      bindControls();
      capPixelRatio();
      applyVisibility();
    });
    observer.observe(el);
    const viewObserver = typeof IntersectionObserver !== 'undefined'
      ? new IntersectionObserver((entries) => {
          inViewRef.current = entries.some((entry) => entry.isIntersecting);
          applyVisibility();
        }, { threshold: 0.01 })
      : null;
    viewObserver?.observe(el);
    document.addEventListener('visibilitychange', applyVisibility);

    let pointerTimer: number | null = null;
    const onPointerActivity = () => {
      wakeRenderRef.current(180);
      if (pointerTimer) window.clearTimeout(pointerTimer);
    };
    const onPointerDownActivity = () => wakeRenderRef.current(500);
    el.addEventListener('pointermove', onPointerActivity, { passive: true });
    el.addEventListener('pointerdown', onPointerDownActivity, { passive: true });

    let controlsBound = false;
    const bindControls = () => {
      if (controlsBound) return;
      const g = graphRef.current;
      const controls = g?.controls?.();
      if (!controls?.addEventListener) return;
      controlsBound = true;
      controls.addEventListener('start', () => {
        controlsActiveRef.current = true;
        wakeRenderRef.current(0);
      });
      controls.addEventListener('end', () => {
        controlsActiveRef.current = false;
        wakeRenderRef.current(500);
        maybePauseRef.current();
      });
    };
    bindControls();
    // Wait one frame so the ForceGraph3D animation loop is initialized before
    // pausing/resuming it and before capping the renderer pixel ratio.
    raf = requestAnimationFrame(() => {
      raf = 0;
      if (disposed) return;
      bindControls();
      capPixelRatio();
      applyVisibility();
    });

    return () => {
      disposed = true;
      if (raf) cancelAnimationFrame(raf);
      if (pointerTimer) window.clearTimeout(pointerTimer);
      el.removeEventListener('pointermove', onPointerActivity);
      el.removeEventListener('pointerdown', onPointerDownActivity);
      observer.disconnect();
      viewObserver?.disconnect();
      document.removeEventListener('visibilitychange', applyVisibility);
      pausedRef.current = false;
    };
  }, [graphVisible, kickVisualLoop]);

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
        className="graph-canvas flex-1 overflow-hidden relative bg-[var(--color-base)]"
        title="Drag to rotate • Scroll to zoom • Right-drag to pan"
        onPointerLeave={handlePointerLeave}
      >
        <ForceGraph3D
          ref={graphRef} graphData={stableData} width={size.width} height={size.height}
          controlType="orbit"
          backgroundColor={canvasBackgroundColor}
          nodeThreeObject={nodeThreeObject} linkColor={linkColor}
          linkWidth={linkWidth} linkDirectionalParticles={particleCount} linkDirectionalParticleSpeed={0.006}
          linkDirectionalParticleWidth={1.7} linkDirectionalParticleColor={particleColor}
          onNodeClick={handleNodeClick} onNodeHover={handleNodeHover}
          onNodeDrag={beginNodeDrag} onNodeDragEnd={endNodeDrag}
          onBackgroundClick={() => { clearFocusRef.current?.(); clearTraceRef.current?.(); }}
          onEngineStop={handleEngineStop}
          warmupTicks={prefersReducedMotion ? 160 : 0}
          cooldownTicks={prefersReducedMotion && !dragging ? 1 : 300}
          cooldownTime={prefersReducedMotion && !dragging ? 0 : 5000}
        />
        {focusOverlay}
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