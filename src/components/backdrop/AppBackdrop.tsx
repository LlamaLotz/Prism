/**
 * The backdrop behind the app panels: static light on one canvas, drifting
 * particles on a second one driven by the shared ambient scheduler.
 */
import { useEffect, useRef } from 'react';
import { registerAmbient, type AmbientHandle } from '../../lib/ambient';
import { createParticles, drawParticles, paintLight, particleResolution, type BackdropLook } from './scenes';
import './backdrop.css';

const REPAINT_DELAY_MS = 150;

export default function AppBackdrop({ scene, dark, pureBlack, accent }: BackdropLook) {
  const rootRef = useRef<HTMLDivElement>(null);
  const lightRef = useRef<HTMLCanvasElement>(null);
  const particleRef = useRef<HTMLCanvasElement>(null);
  const look = useRef<BackdropLook>({ scene, dark, pureBlack, accent });
  const redraw = useRef<() => void>(() => {});

  useEffect(() => {
    const root = rootRef.current!;
    const light = lightRef.current!;
    const layer = particleRef.current!;
    const context = layer.getContext('2d');
    let particles = createParticles(look.current.scene, 11);
    let width = 0, height = 0, time = 0, timer = 0;
    let handle: AmbientHandle | null = null;

    const paint = () => {
      const lightContext = light.getContext('2d');
      if (!lightContext || !width || !height) return;
      // The light is static, so it can be sharp; moving particles stay at 1x.
      const ratio = Math.min(2, window.devicePixelRatio || 1);
      light.width = Math.round(width * ratio);
      light.height = Math.round(height * ratio);
      lightContext.setTransform(ratio, 0, 0, ratio, 0, 0);
      paintLight(lightContext, width, height, look.current);
      light.dataset.painted = look.current.scene;
    };

    const sizeLayer = () => {
      const resolution = particleResolution(look.current.scene);
      layer.width = Math.round(width * resolution);
      layer.height = Math.round(height * resolution);
      context?.setTransform(resolution, 0, 0, resolution, 0, 0);
    };
    const measure = () => {
      width = root.clientWidth;
      height = root.clientHeight;
      sizeLayer();
    };

    redraw.current = () => {
      if (particles.scene !== look.current.scene) {
        particles = createParticles(look.current.scene, 11);
        sizeLayer();
      }
      paint();
      handle?.invalidate();
    };

    // Industrial has no see-through chrome: only an empty screen shows the scene.
    const app = root.parentElement!;
    const gap = () => document.documentElement.classList.contains('theme-gloss') ||
      [...app.querySelectorAll('.backdrop-open')].some((el) => el.checkVisibility({ visibilityProperty: true }));
    let shown = gap();
    let pending = 0;
    const lookAgain = () => {
      pending = 0;
      const now = gap();
      if (now === shown) return;
      shown = now;
      handle?.invalidate();
    };
    // One deferred look per burst of changes, not one per frame.
    const changes = new MutationObserver(() => { pending ||= window.setTimeout(lookAgain, 100); });
    const watched: MutationObserverInit = { subtree: true, childList: true, attributes: true, attributeFilter: ['class', 'hidden'] };
    changes.observe(app, watched);
    changes.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] });

    measure();
    paint();
    handle = registerAmbient({
      frame(_now, dt, energy) {
        if (!context) return;
        time += dt * energy;
        context.clearRect(0, 0, width, height);
        drawParticles(context, width, height, particles, time, look.current);
      },
      isVisible: () => shown && width > 0 && height > 0,
    });

    const observer = new ResizeObserver(() => {
      if (root.clientWidth === width && root.clientHeight === height) return;
      const first = !width || !height;
      measure();
      handle?.invalidate();
      window.clearTimeout(timer);
      timer = window.setTimeout(paint, first ? 0 : REPAINT_DELAY_MS);
    });
    observer.observe(root);

    return () => {
      observer.disconnect();
      changes.disconnect();
      window.clearTimeout(pending);
      window.clearTimeout(timer);
      handle?.dispose();
      redraw.current = () => {};
    };
  }, []);

  useEffect(() => {
    const now = look.current;
    if (now.scene === scene && now.dark === dark && now.pureBlack === pureBlack && now.accent === accent) return;
    look.current = { scene, dark, pureBlack, accent };
    redraw.current();
  }, [scene, dark, pureBlack, accent]);

  return (
    <div ref={rootRef} className="app-backdrop" data-scene={scene} aria-hidden="true">
      <canvas ref={lightRef} className="app-backdrop-light" />
      <canvas ref={particleRef} className="app-backdrop-particles" />
    </div>
  );
}
