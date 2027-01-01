import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { StudySource } from '../../services/study';
import { CitationChips } from './CitationChips';

export interface MindMapNodeData {
  id: string;
  parentId: string | null;
  label: string;
  sourceIds?: string[];
}

export interface MindMapCanvasProps {
  nodes: MindMapNodeData[];
  sources: StudySource[];
  editing?: boolean;
  onLabelChange?: (id: string, label: string) => void;
  onSource: (id: string) => void;
}

const CARD_WIDTH = 220;
const LEVEL_GAP = 270;
const SIBLING_GAP = 18;
const ROOT_GAP = 36;
const PADDING = 24;
const CHARS_PER_LINE = 26;
const LINE_HEIGHT = 19;
const CARD_BASE_HEIGHT = 30;
const CITATION_ROW_HEIGHT = 24;
const MIN_ZOOM = 0.4;
const MAX_ZOOM = 2.2;
const ZOOM_STEP = 0.1;

const round = (value: number) => Math.round(value * 10) / 10;

/** Greedy estimate of wrapped lines at ~26 chars per line before layout. */
export function estimateWrappedLines(label: string): number {
  const paragraphs = String(label ?? '').split(/\r?\n/);
  let total = 0;
  for (const paragraph of paragraphs) {
    const words = paragraph.trim().split(/\s+/).filter(Boolean);
    if (!words.length) {
      total += 1;
      continue;
    }
    let lines = 1;
    let lineLength = 0;
    for (const word of words) {
      if (word.length > CHARS_PER_LINE) {
        const wholeLines = Math.floor((word.length - 1) / CHARS_PER_LINE);
        lines += wholeLines;
        lineLength = word.length - wholeLines * CHARS_PER_LINE;
        continue;
      }
      const nextLength = lineLength === 0 ? word.length : lineLength + 1 + word.length;
      if (nextLength <= CHARS_PER_LINE) {
        lineLength = nextLength;
      } else {
        lines += 1;
        lineLength = word.length;
      }
    }
    total += lines;
  }
  return Math.max(1, total);
}

export function estimateNodeCardHeight(node: MindMapNodeData): number {
  const lines = estimateWrappedLines(node.label);
  const citations = Array.isArray(node.sourceIds) && node.sourceIds.length > 0 ? CITATION_ROW_HEIGHT : 0;
  return Math.max(48, CARD_BASE_HEIGHT + lines * LINE_HEIGHT + citations);
}

interface LayoutNode {
  node: MindMapNodeData;
  x: number;
  y: number;
  cardHeight: number;
  root: boolean;
  hasChildren: boolean;
  collapsed: boolean;
  hiddenCount: number;
}

interface LayoutConnector {
  key: string;
  from: string;
  to: string;
  d: string;
}

interface LayoutResult {
  nodes: LayoutNode[];
  connectors: LayoutConnector[];
  width: number;
  height: number;
}

function buildForest(nodes: MindMapNodeData[]) {
  const byId = new Map<string, MindMapNodeData>();
  for (const node of Array.isArray(nodes) ? nodes : []) {
    if (!node || typeof node.id !== 'string' || !node.id || byId.has(node.id)) continue;
    byId.set(node.id, { ...node, label: typeof node.label === 'string' ? node.label : String(node.label ?? '') });
  }
  const parentOf = new Map<string, string | null>();
  for (const node of byId.values()) {
    let parentId: string | null =
      typeof node.parentId === 'string' && node.parentId !== node.id && byId.has(node.parentId)
        ? node.parentId
        : null;
    if (parentId) {
      let cursor: string | null = parentId;
      const seen = new Set<string>([node.id]);
      let cycle = false;
      while (cursor && byId.has(cursor)) {
        if (seen.has(cursor)) {
          cycle = true;
          break;
        }
        seen.add(cursor);
        const nextParent: unknown = byId.get(cursor)?.parentId;
        cursor = typeof nextParent === 'string' ? nextParent : null;
      }
      if (cycle) parentId = null;
    }
    parentOf.set(node.id, parentId);
  }
  const children = new Map<string, string[]>();
  for (const id of byId.keys()) children.set(id, []);
  for (const [id, parentId] of parentOf) {
    if (parentId) children.get(parentId)!.push(id);
  }
  const roots = [...byId.keys()].filter((id) => !parentOf.get(id));
  const descendantCount = new Map<string, number>();
  const countDescendants = (id: string, visiting: Set<string>): number => {
    if (descendantCount.has(id)) return descendantCount.get(id)!;
    if (visiting.has(id)) return 0;
    visiting.add(id);
    let total = 0;
    for (const childId of children.get(id) ?? []) total += 1 + countDescendants(childId, visiting);
    visiting.delete(id);
    descendantCount.set(id, total);
    return total;
  };
  for (const id of byId.keys()) countDescendants(id, new Set());
  return { byId, children, roots, descendantCount };
}

export function computeMindMapLayout(nodes: MindMapNodeData[], collapsed: ReadonlySet<string>): LayoutResult {
  const { byId, children, roots, descendantCount } = buildForest(nodes);
  if (!byId.size) return { nodes: [], connectors: [], width: 480, height: 200 };
  const cardHeights = new Map<string, number>();
  for (const [id, node] of byId) cardHeights.set(id, estimateNodeCardHeight(node));

  const visibleChildren = (id: string): string[] => (collapsed.has(id) ? [] : children.get(id) ?? []);
  const subtreeHeights = new Map<string, number>();
  const measure = (id: string, visiting: Set<string>): number => {
    if (subtreeHeights.has(id)) return subtreeHeights.get(id)!;
    if (visiting.has(id)) return cardHeights.get(id) ?? 44;
    visiting.add(id);
    const kids = visibleChildren(id).filter((kid) => !visiting.has(kid));
    let height = cardHeights.get(id) ?? 44;
    if (kids.length) {
      let childrenHeight = 0;
      for (const kid of kids) childrenHeight += measure(kid, visiting);
      childrenHeight += SIBLING_GAP * (kids.length - 1);
      height = Math.max(height, childrenHeight);
    }
    visiting.delete(id);
    subtreeHeights.set(id, height);
    return height;
  };
  for (const rootId of roots) measure(rootId, new Set());

  const placed = new Map<string, { x: number; y: number; cardHeight: number }>();
  let maxDepth = 0;
  const place = (id: string, depth: number, top: number) => {
    const kids = visibleChildren(id);
    const cardHeight = cardHeights.get(id) ?? 44;
    let childrenHeight = 0;
    for (const kid of kids) childrenHeight += subtreeHeights.get(kid) ?? cardHeights.get(kid) ?? 44;
    if (kids.length) childrenHeight += SIBLING_GAP * (kids.length - 1);
    const blockHeight = Math.max(cardHeight, childrenHeight);
    const y = top + (blockHeight - cardHeight) / 2;
    placed.set(id, { x: PADDING + depth * LEVEL_GAP, y, cardHeight });
    maxDepth = Math.max(maxDepth, depth);
    if (kids.length) {
      let cursor = top + (blockHeight - childrenHeight) / 2;
      for (const kid of kids) {
        place(kid, depth + 1, cursor);
        cursor += (subtreeHeights.get(kid) ?? cardHeights.get(kid) ?? 44) + SIBLING_GAP;
      }
    }
  };

  let cursorY = PADDING;
  for (const rootId of roots) {
    const height = subtreeHeights.get(rootId) ?? cardHeights.get(rootId) ?? 44;
    place(rootId, 0, cursorY);
    cursorY += height + ROOT_GAP;
  }

  const layoutNodes: LayoutNode[] = [];
  for (const [id, position] of placed) {
    const node = byId.get(id)!;
    const kidIds = children.get(id) ?? [];
    layoutNodes.push({
      node,
      x: position.x,
      y: position.y,
      cardHeight: position.cardHeight,
      root: roots.includes(id),
      hasChildren: kidIds.length > 0,
      collapsed: collapsed.has(id),
      hiddenCount: descendantCount.get(id) ?? kidIds.length,
    });
  }

  const layoutConnectors: LayoutConnector[] = [];
  for (const [parentId, parentPosition] of placed) {
    if (collapsed.has(parentId)) continue;
    for (const childId of children.get(parentId) ?? []) {
      const childPosition = placed.get(childId);
      if (!childPosition) continue;
      const x1 = round(parentPosition.x + CARD_WIDTH);
      const y1 = round(parentPosition.y + parentPosition.cardHeight / 2);
      const x2 = round(childPosition.x);
      const y2 = round(childPosition.y + childPosition.cardHeight / 2);
      const bend = round(Math.max(32, (x2 - x1) * 0.5));
      layoutConnectors.push({
        key: `${parentId}->${childId}`,
        from: parentId,
        to: childId,
        d: `M ${x1} ${y1} C ${round(x1 + bend)} ${y1}, ${round(x2 - bend)} ${y2}, ${x2} ${y2}`,
      });
    }
  }

  return {
    nodes: layoutNodes,
    connectors: layoutConnectors,
    width: Math.max(480, PADDING * 2 + maxDepth * LEVEL_GAP + CARD_WIDTH),
    height: Math.max(180, cursorY - ROOT_GAP + PADDING),
  };
}

const MapNode = memo(function MapNode({ node, x, y, root, hasChildren, collapsed: isCollapsed, hiddenCount, editing, sources, onLabelChange, onSource, onToggle }:
  Omit<LayoutNode, 'cardHeight'> & Pick<MindMapCanvasProps, 'sources' | 'onLabelChange' | 'onSource'> & { editing: boolean; onToggle: (id: string) => void }) {
  return (
                <div
                  className="mindmap-node"
                  data-node-id={node.id}
                  data-root={root ? 'true' : undefined}
                  data-collapsed={isCollapsed ? 'true' : undefined}
                  style={{ left: round(x), top: round(y), width: CARD_WIDTH }}
                >
                  <div className="mindmap-node__card">
                    <div className="mindmap-node__head">
                      {editing ? (
                        <input
                          className="mindmap-node__input"
                          aria-label={`Node ${node.id}`}
                          value={node.label}
                          onChange={(event) => onLabelChange?.(node.id, event.target.value)}
                        />
                      ) : (
                        <strong className="mindmap-node__label">{node.label}</strong>
                      )}
                      {hasChildren && (
                        <button
                          type="button"
                          className="mindmap-node__toggle"
                          aria-expanded={!isCollapsed}
                          aria-label={`${isCollapsed ? 'Expand' : 'Collapse'} ${node.label}`}
                          title={isCollapsed ? `Show ${hiddenCount} hidden` : 'Collapse branch'}
                          onClick={(event) => {
                            event.stopPropagation();
                            onToggle(node.id);
                          }}
                        >
                          {isCollapsed ? `+${hiddenCount}` : '−'}
                        </button>
                      )}
                    </div>
                    <CitationChips sourceIds={node.sourceIds} sources={sources} onSource={onSource} />
                  </div>
                </div>
  );
});

/**
 * Interactive curved-connector mind map for saved materials.
 * Cards are laid out with pre-estimated wrapped heights so sibling branches
 * never overlap, while panning, zooming and subtree collapse stay responsive.
 */
export function MindMapCanvas({
  nodes,
  sources,
  editing = false,
  onLabelChange,
  onSource,
}: MindMapCanvasProps) {
  const [collapsed, setCollapsed] = useState<string[]>([]);
  const [zoom, setZoom] = useState(1);
  const panRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{ x: number; y: number; left: number; top: number } | null>(null);
  const safeNodes = useMemo(() => (Array.isArray(nodes) ? nodes : []), [nodes]);
  const collapsedSet = useMemo(() => new Set(collapsed), [collapsed]);
  const layout = useMemo(() => computeMindMapLayout(safeNodes, collapsedSet), [safeNodes, collapsedSet]);

  const clampZoom = useCallback(
    (value: number) => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.round(value * 10) / 10)),
    [],
  );
  const zoomBy = useCallback((delta: number) => setZoom((current) => clampZoom(current + delta)), [clampZoom]);
  const resetMap = useCallback(() => {
    setZoom(1);
    setCollapsed([]);
    const pan = panRef.current;
    if (pan) {
      pan.scrollLeft = 0;
      pan.scrollTop = 0;
    }
  }, []);

  useEffect(() => {
    const pan = panRef.current;
    if (!pan) return undefined;
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const direction = event.deltaY < 0 ? 1 : -1;
      setZoom((current) => clampZoom(current + direction * ZOOM_STEP));
    };
    pan.addEventListener('wheel', onWheel, { passive: false });
    return () => pan.removeEventListener('wheel', onWheel);
  }, [clampZoom]);

  const toggleNode = useCallback((id: string) => {
    setCollapsed((rows) => (rows.includes(id) ? rows.filter((entry) => entry !== id) : [...rows, id]));
  }, []);

  return (
    <>
      <div className="study-toolbar mindmap-toolbar">
        <button type="button" className="mindmap-zoom-button" onClick={() => zoomBy(-ZOOM_STEP)}>
          Zoom out
        </button>
        <button type="button" className="mindmap-zoom-button" onClick={() => zoomBy(ZOOM_STEP)}>
          Zoom in
        </button>
        <button type="button" className="mindmap-zoom-button" onClick={resetMap}>
          Reset map
        </button>
        <span className="mindmap-zoom-readout" aria-live="polite">{Math.round(zoom * 100)}%</span>
      </div>
      <div
        ref={panRef}
        className="study-map mindmap-canvas"
        data-zoom={zoom}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          if ((event.target as HTMLElement).closest('button, input, select, textarea, a')) return;
          const pan = event.currentTarget;
          dragRef.current = { x: event.clientX, y: event.clientY, left: pan.scrollLeft, top: pan.scrollTop };
          pan.dataset.panning = 'true';
          pan.setPointerCapture(event.pointerId);
        }}
        onPointerMove={(event) => {
          const drag = dragRef.current;
          if (!drag) return;
          event.currentTarget.scrollLeft = drag.left + drag.x - event.clientX;
          event.currentTarget.scrollTop = drag.top + drag.y - event.clientY;
        }}
        onPointerUp={(event) => {
          dragRef.current = null;
          delete event.currentTarget.dataset.panning;
          if (event.currentTarget.hasPointerCapture(event.pointerId)) {
            event.currentTarget.releasePointerCapture(event.pointerId);
          }
        }}
        onPointerCancel={(event) => {
          dragRef.current = null;
          delete event.currentTarget.dataset.panning;
        }}
      >
        <div className="mindmap-stage" style={{ width: layout.width * zoom, height: layout.height * zoom }}>
          <div
            className="mindmap-world"
            style={{
              width: layout.width,
              height: layout.height,
              transform: `scale(${zoom})`,
              transformOrigin: 'top left',
            }}
          >
            <svg
              className="mindmap-connectors"
              width={layout.width}
              height={layout.height}
              viewBox={`0 0 ${layout.width} ${layout.height}`}
              aria-hidden="true"
            >
              {layout.connectors.map((connector, index) => (
                <path
                  key={connector.key}
                  d={connector.d}
                  className="mindmap-connector"
                  data-connector="true"
                  data-from={connector.from}
                  data-to={connector.to}
                  data-branch={index}
                />
              ))}
            </svg>
            {layout.nodes.map((entry) => (
              <MapNode key={entry.node.id} node={entry.node} x={entry.x} y={entry.y} root={entry.root} hasChildren={entry.hasChildren} collapsed={entry.collapsed} hiddenCount={entry.hiddenCount}
                editing={editing} sources={sources} onLabelChange={onLabelChange} onSource={onSource} onToggle={toggleNode} />
            ))}
          </div>
        </div>
      </div>
    </>
  );
}
