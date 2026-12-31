import * as d3 from 'd3';

// Dragging in a graph that is otherwise still: a small simulation of the
// dragged node and its direct neighbours. Every other node stays where it is.

/** Neighbours that move with the dragged node, nearest first. */
export const LOCAL_DRAG_NEIGHBOURS = 60;

interface Point {
  x: number;
  y: number;
}

export interface PointLink<N extends Point> {
  source: N;
  target: N;
}

// A copy of a node: the graph's own simulation keeps its index on the node.
type Body<N> = d3.SimulationNodeDatum & { node: N };

export function localDrag<N extends Point, L extends PointLink<N>>(
  dragged: N,
  linksOf: (node: N) => L[],
  options: {
    /** Spring of the links that end in the dragged node, and of the others. */
    strength: number;
    restStrength: number;
    /** `moved` have new positions; `links` are those that end in one of them. */
    render: (moved: Set<N>, links: Set<L>) => void;
    stopped: () => void;
  },
) {
  const away = (node: N) => Math.hypot(node.x - dragged.x, node.y - dragged.y);
  const neighbours = [...new Set(linksOf(dragged).map((l) => (l.source === dragged ? l.target : l.source)))]
    .sort((a, b) => away(a) - away(b))
    .slice(0, LOCAL_DRAG_NEIGHBOURS);
  const moved = new Set<N>([dragged, ...neighbours]);
  const links = new Set<L>([...moved].flatMap(linksOf));

  const bodies = new Map<N, Body<N>>();
  const body = (node: N) => {
    let entry = bodies.get(node);
    if (!entry) {
      entry = { node, x: node.x, y: node.y };
      if (!moved.has(node)) Object.assign(entry, { fx: node.x, fy: node.y });
      bodies.set(node, entry);
    }
    return entry;
  };
  const held = body(dragged);
  held.fx = dragged.x;
  held.fy = dragged.y;
  // Each spring rests at the length it has now, so nothing jumps: the graph was
  // not laid out at the simulation's usual distance alone.
  const springs = [...links].map((l) => ({
    source: body(l.source),
    target: body(l.target),
    length: Math.hypot(l.target.x - l.source.x, l.target.y - l.source.y),
    strength: l.source === dragged || l.target === dragged ? options.strength : options.restStrength,
  }));

  const apply = () => {
    for (const node of moved) {
      const { x, y } = bodies.get(node)!;
      node.x = x!;
      node.y = y!;
    }
    options.render(moved, links);
  };
  let done = false;
  const finish = () => {
    if (done) return;
    done = true;
    simulation.stop();
    options.stopped();
  };
  const simulation = d3.forceSimulation([...bodies.values()])
    .velocityDecay(0.72)
    .force('link', d3.forceLink<Body<N>, (typeof springs)[number]>(springs)
      .distance((s) => s.length)
      .strength((s) => s.strength))
    .alpha(0.3)
    .alphaTarget(0.3)
    .on('tick', apply)
    .on('end', finish);

  return {
    move(x: number, y: number) {
      held.fx = x;
      held.fy = y;
    },
    /** The node stays where it was dropped; its neighbours come to rest. */
    release() {
      simulation.alphaTarget(0).alphaDecay(0.15);
    },
    /** Ends at once, on the current positions. */
    finish() {
      if (done) return;
      held.x = held.fx!;
      held.y = held.fy!;
      apply();
      finish();
    },
    cancel() {
      done = true;
      simulation.stop();
    },
  };
}
