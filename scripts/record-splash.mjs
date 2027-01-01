// Records the startup animation: the original ReactDrops Liquid Glass Logo, one
// WebM and one resting frame per Prism logo, in src/assets/splash/.
//
// To re-record after a logo changes: put its 1000 px square, transparent PNG in
// src/assets/logos/splash/<id>.png (the id from src/services/appIcon.ts), run
// `node scripts/record-splash.mjs` (or `... record-splash.mjs <id>` for that logo
// alone), then `node scripts/record-splash.mjs --check`, and commit the two files
// in src/assets/splash/. A new id also needs a line in
// src/components/splashMedia.ts. Needs ffmpeg on PATH, Playwright's Chromium and
// a real GPU (Direct3D on Windows); --sheet <folder> writes side-by-side pictures
// of the live component and the recording.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { chromium } from '@playwright/test';
import { createServer } from 'vite';

const root = path.resolve(import.meta.dirname, '..');
const outDir = path.join(root, 'src/assets/splash');
const FPS = 60;
/** Side of the recorded square in device pixels, at 2x: 336 CSS pixels at full size. */
const CROP = 672;
const CRF = 30;
const SHEET_TIMES = [0.1, 0.2, 0.3, 0.45, 0.6, 0.85, 1.15, 1.75];
/** Largest mean difference (0-255) a recorded frame may have from the live one. */
const FRAME_LIMIT = 1.5;
/** The resting frame is lossless; the video ending under it must be this close. */
const REST_LIMIT = 0.4;

const args = process.argv.slice(2);
const check = args.includes('--check');
const sheetAt = args.indexOf('--sheet');
const sheetDir = sheetAt >= 0 ? path.resolve(args[sheetAt + 1]) : null;
const known = [
  ...fs.readFileSync(path.join(root, 'src/services/appIcon.ts'), 'utf8').matchAll(/\{ id: '([a-z-]+)', label: '[^']*', url:/g),
].map((match) => match[1]);
const named = args.filter((arg, i) => !arg.startsWith('--') && (sheetAt < 0 || i !== sheetAt + 1));
const ids = named.length ? named : known;
for (const id of ids) if (!known.includes(id)) throw new Error(`Unknown logo "${id}". Known: ${known.join(', ')}`);

const ffmpeg = (...options) => execFileSync('ffmpeg', ['-v', 'error', '-y', ...options], { maxBuffer: 1 << 30 });
const rgb = (...input) => ffmpeg(...input, '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-');
const decodeVideo = (file) =>
  rgb('-c:v', 'libvpx-vp9', '-i', file, '-vf', 'scale=in_color_matrix=bt709:in_range=tv:flags=accurate_rnd+full_chroma_int,format=rgb24');

function meanDifference(a, b) {
  let sum = 0;
  for (let i = 0; i < a.length; i++) sum += Math.abs(a[i] - b[i]);
  return sum / a.length;
}

function encode(frames, file) {
  ffmpeg(
    '-framerate', String(FPS), '-i', path.join(frames, '%03d.png'),
    '-vf', 'scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format=yuv420p',
    '-c:v', 'libvpx-vp9', '-b:v', '0', '-crf', String(CRF), '-deadline', 'good', '-cpu-used', '0',
    '-auto-alt-ref', '1', '-lag-in-frames', '25', '-g', '240', '-threads', '1', '-row-mt', '0',
    // sRGB transfer: the web view must show the values as rendered, with no colour shift.
    '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'iec61966-2-1', '-color_range', 'tv',
    '-map_metadata', '-1', '-fflags', '+bitexact', '-flags:v', '+bitexact', '-an', file,
  );
}

const server = await createServer({
  root,
  logLevel: 'error',
  server: { port: 5291, strictPort: false, hmr: false, watch: null },
});
await server.listen();
const browser = await chromium.launch({ args: ['--use-angle=d3d11', '--enable-gpu', '--ignore-gpu-blocklist'] });
const work = fs.mkdtempSync(path.join(os.tmpdir(), 'prism-splash-'));
const failures = [];
try {
  fs.mkdirSync(outDir, { recursive: true });
  for (const id of ids) {
    const page = await browser.newPage({ viewport: { width: 800, height: 520 }, deviceScaleFactor: 2 });
    await page.goto(`${server.resolvedUrls.local[0]}scripts/record-splash/index.html?logo=${id}`);
    await page.waitForSelector('[data-liquid-glass-ready]', { timeout: 240_000 });
    const finish = await page.evaluate(() => window.recorder.finishTime);
    const count = Math.round(finish * FPS) + 1;
    const frames = path.join(work, id);
    fs.mkdirSync(frames);
    let reach = 0;
    for (let i = 0; i < count; i++) {
      const time = Math.min(finish, i / FPS);
      reach = Math.max(reach, await page.evaluate((t) => window.recorder.reach(t, 0), time));
      const url = await page.evaluate(([t, crop]) => window.recorder.grab(t, crop), [time, CROP]);
      fs.writeFileSync(path.join(frames, `${String(i).padStart(3, '0')}.png`), Buffer.from(url.split(',')[1], 'base64'));
    }
    await page.close();
    if (reach > CROP / 2) failures.push(`${id}: the animation reaches ${reach} px from the centre, outside the crop`);

    const video = path.join(outDir, `${id}.webm`);
    const still = path.join(outDir, `${id}.webp`);
    const live = rgb('-framerate', String(FPS), '-i', path.join(frames, '%03d.png'));
    const frameBytes = CROP * CROP * 3;
    const last = live.subarray(frameBytes * (count - 1));
    if (!check && !sheetDir) {
      encode(frames, video);
      ffmpeg('-i', path.join(frames, `${String(count - 1).padStart(3, '0')}.png`), '-c:v', 'libwebp', '-lossless', '1', '-compression_level', '6', still);
    }

    const recorded = decodeVideo(video);
    if (recorded.length !== live.length) {
      failures.push(`${id}: ${recorded.length / frameBytes} recorded frames, ${count} expected`);
      continue;
    }
    const differences = Array.from({ length: count }, (_, i) =>
      meanDifference(recorded.subarray(i * frameBytes, (i + 1) * frameBytes), live.subarray(i * frameBytes, (i + 1) * frameBytes)),
    );
    const worst = Math.max(...differences);
    const rest = rgb('-i', still);
    const restFromLive = meanDifference(rest, last);
    const jump = meanDifference(rest, recorded.subarray(frameBytes * (count - 1)));
    if (worst > FRAME_LIMIT) failures.push(`${id}: a frame differs from the live component by ${worst.toFixed(3)}`);
    if (restFromLive > 0.01) failures.push(`${id}: the resting frame differs from the live component by ${restFromLive.toFixed(3)}`);
    if (jump > REST_LIMIT) failures.push(`${id}: the video ends ${jump.toFixed(3)} away from the resting frame`);
    console.log(
      `${id}: ${count} frames, reach ${reach} px, ${(fs.statSync(video).size / 1024).toFixed(1)} + ${(fs.statSync(still).size / 1024).toFixed(1)} KiB, ` +
        `mean difference ${(differences.reduce((a, b) => a + b) / count).toFixed(3)} (worst ${worst.toFixed(3)}), video to resting frame ${jump.toFixed(3)}`,
    );

    if (sheetDir) {
      // Rows: the sheet times. Columns: live component, recording, difference x8.
      fs.mkdirSync(sheetDir, { recursive: true });
      const rows = SHEET_TIMES.map((time) => {
        const i = Math.round(time * FPS);
        const a = live.subarray(i * frameBytes, (i + 1) * frameBytes);
        const b = recorded.subarray(i * frameBytes, (i + 1) * frameBytes);
        const row = Buffer.alloc(frameBytes * 3);
        for (let y = 0; y < CROP; y++) {
          const from = y * CROP * 3;
          const to = y * CROP * 9;
          a.copy(row, to, from, from + CROP * 3);
          b.copy(row, to + CROP * 3, from, from + CROP * 3);
          for (let x = 0; x < CROP * 3; x++) row[to + CROP * 6 + x] = Math.min(255, Math.abs(a[from + x] - b[from + x]) * 8);
        }
        console.log(`  ${time.toFixed(2)} s: mean difference ${differences[i].toFixed(3)}`);
        return row;
      });
      const raw = path.join(work, `${id}.rgb`);
      fs.writeFileSync(raw, Buffer.concat(rows));
      ffmpeg('-f', 'rawvideo', '-pix_fmt', 'rgb24', '-s', `${CROP * 3}x${CROP * SHEET_TIMES.length}`, '-i', raw, '-frames:v', '1', path.join(sheetDir, `sheet-${id}.png`));
    }
  }
} finally {
  await browser.close();
  await server.close();
  fs.rmSync(work, { recursive: true, force: true });
}
const total = fs.readdirSync(outDir).reduce((sum, name) => sum + fs.statSync(path.join(outDir, name)).size, 0);
console.log(`src/assets/splash: ${(total / 1024).toFixed(1)} KiB`);
if (failures.length) {
  console.error(failures.join('\n'));
  process.exit(1);
}
