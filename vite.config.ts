import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import path from 'path';
import fs from 'node:fs';

const pdfRoot = path.resolve(import.meta.dirname, 'node_modules/pdfjs-dist');
const pdfFolders = ['cmaps', 'standard_fonts', 'wasm', 'iccs'];
const pdfAssets = () => ({
  name: 'prism-pdf-assets',
  configureServer(server: any) {
    server.middlewares.use('/pdfjs', (req: any, res: any, next: any) => {
      const relative = decodeURIComponent((req.url || '').split('?')[0]).replace(/^\//, '');
      if (!pdfFolders.includes(relative.split('/')[0]) || relative.includes('..')) return next();
      const file = path.join(pdfRoot, relative);
      if (!fs.existsSync(file) || !fs.statSync(file).isFile()) return next();
      res.setHeader('Content-Type', file.endsWith('.wasm') ? 'application/wasm' : 'application/octet-stream');
      fs.createReadStream(file).pipe(res);
    });
  },
  generateBundle(this: any) {
    for (const folder of pdfFolders) for (const name of fs.readdirSync(path.join(pdfRoot, folder))) {
      const file = path.join(pdfRoot, folder, name);
      if (fs.statSync(file).isFile()) this.emitFile({ type: 'asset', fileName: `pdfjs/${folder}/${name}`, source: fs.readFileSync(file) });
    }
  },
});

export default defineConfig({
  plugins: [react(), tailwindcss(), pdfAssets()],
  resolve: {
    alias: {
      '@': path.resolve(import.meta.dirname, './src'),
    },
    // One copy of React, whatever else lives in the checkout.
    dedupe: ['react', 'react-dom'],
  },
  optimizeDeps: {
    // Without this, Vite scans every HTML file under the root. An untracked side
    // project (e.g. `video/`) then supplies its own react-dom and the app crashes
    // with two copies of React before the splash can render.
    entries: ['index.html', 'tests/**/*.html'],
  },
  base: '/',
  build: {
    outDir: 'dist',
    emptyOutDir: true,
  },
  server: {
    // PRISM_DEV_PORT lets a machine that already serves something on 5173
    // (the Nexus dashboard does) move Prism without editing this file.
    // scripts/dev.mjs sets it and passes the matching devUrl to Tauri.
    port: Number(process.env.PRISM_DEV_PORT ?? 5173),
    // Pin the loopback family. Without this, Vite may listen on ::1 only while
    // Tauri waits on 127.0.0.1 (or vice versa), and the shell never loads.
    host: process.env.PRISM_DEV_HOST ?? "127.0.0.1",
    strictPort: true,
    watch: {
      usePolling: true,
      interval: 100,
      // Ignore Rust build output and git objects
      ignored: ['**/target/**', '**/.git/**', '**/node_modules/**'],
    },
  },
});