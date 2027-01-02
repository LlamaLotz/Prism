// The two 3D graphs and three.js, loaded when a 3D view is first needed.
import { lazyView } from '../lazyView';

let regular: typeof import('../GraphView3D') | null = null;
let nodeColor = '';

/** GraphView3D's setGraphPalette, usable before its code has arrived. */
export function setGraphPalette3D(color: string): void {
  nodeColor = color;
  regular?.setGraphPalette(color);
}

const fallback = <div className="flex-1 min-w-0 min-h-0 h-full w-full" aria-busy="true" />;
const title = 'The 3D graph could not be displayed';

export const GraphView3D = lazyView(async () => {
  regular = await import('../GraphView3D');
  if (nodeColor) regular.setGraphPalette(nodeColor);
  return regular.GraphView3D;
}, { title, fallback });

export const GraphBrain3D = lazyView(
  async () => (await import('./GraphBrain3D')).GraphBrain3D,
  { title, fallback },
);

export const GraphNeural3D = lazyView(
  async () => (await import('./GraphNeural3D')).GraphNeural3D,
  { title, fallback },
);

export function preload3D(): void {
  // A failure is reported by the view itself when it is opened.
  void GraphView3D.preload().catch(() => {});
  void GraphBrain3D.preload().catch(() => {});
  void GraphNeural3D.preload().catch(() => {});
}
