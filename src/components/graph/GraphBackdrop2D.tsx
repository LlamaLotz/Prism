/**
 * The graph backdrop behind the 2D graph: fixed to the pane, so it does not
 * move or scale with the graph's zoom.
 */
import { useEffect, useRef } from 'react';
import { registerAmbient } from '../../lib/ambient';
import { createParticles, drawParticles, paintLight, type BackdropLook } from '../backdrop/scenes';
import { BACKDROP_SEED } from './graphBackdrop3d';

const REPAINT_DELAY_MS = 150;

export function GraphBackdrop2D({ look }: { look: BackdropLook }) {
  const lightRef = useRef<HTMLCanvasElement>(null);
  const dustRef = useRef<HTMLCanvasElement>(null);
  const { scene, dark, pureBlack, accent } = look;

  useEffect(() => {
    const light = lightRef.current;
    const dust = dustRef.current;
    const pane = light?.parentElement;
    const lightContext = light?.getContext('2d');
    const dustContext = dust?.getContext('2d');
    if (!light || !dust || !pane || !lightContext || !dustContext) return;
    const current = { scene, dark, pureBlack, accent };
    const particles = createParticles(scene, BACKDROP_SEED);
    let width = 0;
    let height = 0;
    let time = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const ambient = registerAmbient({
      frame: (_now, dt, energy) => {
        time += dt * energy;
        dustContext.clearRect(0, 0, width, height);
        drawParticles(dustContext, width, height, particles, time, current);
      },
      isVisible: () => width > 1 && height > 1,
    });

    const paint = () => {
      width = pane.clientWidth;
      height = pane.clientHeight;
      if (width < 2 || height < 2) return;
      const ratio = Math.min(window.devicePixelRatio || 1, 1.5);
      light.width = width;
      light.height = height;
      paintLight(lightContext, width, height, current, { bodies: false });
      dust.width = Math.round(width * ratio);
      dust.height = Math.round(height * ratio);
      dustContext.setTransform(ratio, 0, 0, ratio, 0, 0);
      ambient.invalidate();
    };
    paint();
    const observer = new ResizeObserver(() => {
      if (pane.clientWidth === width && pane.clientHeight === height) return;
      clearTimeout(timer);
      timer = setTimeout(paint, REPAINT_DELAY_MS);
    });
    observer.observe(pane);
    return () => {
      clearTimeout(timer);
      observer.disconnect();
      ambient.dispose();
    };
  }, [scene, dark, pureBlack, accent]);

  const layer = 'absolute inset-0 h-full w-full pointer-events-none';
  return (
    <>
      <canvas ref={lightRef} aria-hidden="true" data-graph-backdrop={scene} className={layer} />
      <canvas ref={dustRef} aria-hidden="true" data-graph-backdrop-particles className={layer} />
    </>
  );
}
