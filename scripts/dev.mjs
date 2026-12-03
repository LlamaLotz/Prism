#!/usr/bin/env node
/**
 * Dev launcher for Prism.
 *
 * Two problems this solves:
 *
 * 1. Port collision. The Vite dev server is pinned to 5173 with `strictPort`,
 *    and the Nexus dashboard already serves 5173 on the control-plane node.
 *    Starting Prism there failed with "Port 5173 is already in use". This
 *    picks a free port (or honours PRISM_DEV_PORT), exports it so
 *    vite.config.ts binds it, and passes a matching devUrl to Tauri so the
 *    desktop shell loads the right origin.
 *
 * 2. Python on Windows. `npm run dev` used to call `python3`, which Windows
 *    does not provide. The stage step now goes through run-python.mjs.
 *
 * Usage:
 *   node scripts/dev.mjs                 # auto-pick a port
 *   PRISM_DEV_PORT=5200 node scripts/dev.mjs
 *   node scripts/dev.mjs --port 5200
 */
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);

function argPort() {
  const index = args.indexOf("--port");
  if (index !== -1) {
    return Number(args[index + 1]);
  }
  const inline = args.find((entry) => entry.startsWith("--port="));
  return inline ? Number(inline.split("=")[1]) : undefined;
}

function portFree(port) {
  return new Promise((resolve) => {
    const server = net.createServer();
    server.once("error", () => resolve(false));
    server.once("listening", () => server.close(() => resolve(true)));
    server.listen(port, "127.0.0.1");
  });
}

function isPrismDashboard(port) {
  // A foreign listener on the preferred port is fine only if it is Prism
  // itself; otherwise the desktop shell would load someone else's app.
  return new Promise((resolve) => {
    const socket = net.connect({ port, host: "127.0.0.1" });
    const done = (value) => {
      socket.destroy();
      resolve(value);
    };
    socket.setTimeout(700);
    socket.once("connect", () => done(false)); // occupied by something
    socket.once("timeout", () => done(false));
    socket.once("error", () => done(true));
  });
}

async function choosePort() {
  const requested = argPort() ?? (process.env.PRISM_DEV_PORT ? Number(process.env.PRISM_DEV_PORT) : undefined);
  if (requested) {
    return requested;
  }
  const preferred = 5173;
  if (await portFree(preferred)) {
    return preferred;
  }
  for (let candidate = 5273; candidate < 5400; candidate += 1) {
    if (await portFree(candidate)) {
      console.log(`Port ${preferred} is busy; using ${candidate} for Prism.`);
      return candidate;
    }
  }
  throw new Error("No free port found for the Prism dev server");
}

const port = await choosePort();
const env = { ...process.env, PRISM_DEV_PORT: String(port) };

console.log(`Prism dev server port: ${port}`);

const stage = spawnSync(
  process.execPath,
  [path.join(root, "scripts", "run-python.mjs"), path.join(root, "scripts", "stage-dev-runtime.py")],
  { stdio: "inherit", cwd: root, env, windowsHide: true },
);
if (stage.error || stage.status !== 0) {
  process.exit(stage.status ?? 1);
}

// `src-tauri/onnxruntime/` is gitignored, so a clean checkout has no dylib and
// the app builds fine but panics on first inference with dlopen("no such file").
// Stage it here so `npm run dev` works from a fresh clone.
if (process.platform === "darwin") {
  const dylib = path.join(root, "src-tauri", "onnxruntime", "libonnxruntime.dylib");
  if (!fs.existsSync(dylib)) {
    const onnx = spawnSync(
      process.execPath,
      [path.join(root, "scripts", "run-python.mjs"), path.join(root, "scripts", "stage-macos-onnx.py")],
      { stdio: "inherit", cwd: root, env, windowsHide: true },
    );
    if (onnx.error || onnx.status !== 0) {
      console.error("Could not stage libonnxruntime.dylib; Prism will fail at runtime.");
      process.exit(onnx.status ?? 1);
    }
  }
}

// Tauri's --config accepts inline JSON, but Windows strips the inner quotes
// when the argument crosses a shell, producing "key must be a string".
// A temporary file sidesteps argument quoting entirely.
const overridePath = path.join(os.tmpdir(), `prism-dev-config-${process.pid}.json`);
fs.writeFileSync(
  overridePath,
  JSON.stringify({ build: { devUrl: `http://localhost:${port}` } }, null, 2),
);

const cleanup = () => {
  try {
    fs.unlinkSync(overridePath);
  } catch {
    // Already gone.
  }
};
process.on("exit", cleanup);
process.on("SIGINT", () => {
  cleanup();
  process.exit(130);
});

const tauri = spawnSync(
  process.platform === "win32" ? "node_modules\\.bin\\tauri.cmd" : "node_modules/.bin/tauri",
  ["dev", "--features", "ingest-rust", "--config", overridePath],
  { stdio: "inherit", cwd: root, env, shell: process.platform === "win32", windowsHide: false },
);

cleanup();
process.exit(tauri.status ?? 1);
