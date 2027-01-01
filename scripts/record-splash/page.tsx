// The page the recorder drives: the original component, paused, seeked frame by frame.
import { createRef } from 'react';
import { createRoot } from 'react-dom/client';
import {
  LiquidGlassLogo,
  type LiquidGlassLogoHandle,
} from '../../src/components/liquid-glass-logo';
import { liquidGlassLogoFinishTime } from '../../src/components/liquid-glass-logo-renderer';

const logo = new URLSearchParams(location.search).get('logo')!;
const component = createRef<LiquidGlassLogoHandle>();

createRoot(document.getElementById('root')!).render(
  <div style={{ width: 768 }}>
    <LiquidGlassLogo
      ref={component}
      logo={`/src/assets/logos/splash/${logo}.png`}
      ending="logo"
      theme="dark"
      background="#000000"
      logoColor="original"
      depth={2.9}
      height={480}
      paused
    />
  </div>,
);

Object.assign(window, {
  recorder: {
    finishTime: liquidGlassLogoFinishTime({ ending: 'logo', background: '#000000' }),
    /** The moment `seconds`, composited on black and cropped to a centred square. */
    grab(seconds: number, crop: number) {
      component.current!.seek(seconds);
      // Read in the same task as the draw; the drawing buffer is not preserved.
      const source = document.querySelector('canvas')!;
      const target = document.createElement('canvas');
      const side = crop || Math.min(source.width, source.height);
      target.width = target.height = side;
      const context = target.getContext('2d')!;
      context.fillStyle = '#000';
      context.fillRect(0, 0, side, side);
      context.drawImage(
        source,
        Math.round((source.width - side) / 2),
        Math.round((source.height - side) / 2),
        side,
        side,
        0,
        0,
        side,
        side,
      );
      return target.toDataURL('image/png');
    },
    /** How far from the centre any frame lights a pixel, in canvas pixels. */
    reach(seconds: number, floor: number) {
      component.current!.seek(seconds);
      const source = document.querySelector('canvas')!;
      const target = document.createElement('canvas');
      target.width = source.width;
      target.height = source.height;
      const context = target.getContext('2d', { willReadFrequently: true })!;
      context.fillStyle = '#000';
      context.fillRect(0, 0, target.width, target.height);
      context.drawImage(source, 0, 0);
      const { data, width, height } = context.getImageData(0, 0, target.width, target.height);
      let far = 0;
      for (let y = 0; y < height; y++)
        for (let x = 0; x < width; x++) {
          const i = (y * width + x) * 4;
          if (Math.max(data[i], data[i + 1], data[i + 2]) <= floor) continue;
          far = Math.max(far, Math.abs(x + 0.5 - width / 2), Math.abs(y + 0.5 - height / 2));
        }
      return Math.ceil(far);
    },
  },
});
