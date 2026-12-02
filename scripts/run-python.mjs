#!/usr/bin/env node
/**
 * Cross-platform Python launcher.
 *
 * The npm scripts used to call `python3`, which macOS and Linux ship but
 * Windows does not (a Windows Python install registers `python` and often a
 * `py` launcher instead). That made `npm run dev` fail on the Windows node
 * before any Rust code was even touched.
 *
 * This resolves the first working interpreter from the usual candidates,
 * verifies it actually runs Python 3, and forwards all arguments.
 *
 * Usage:
 *   node scripts/run-python.mjs scripts/stage-dev-runtime.py [args...]
 */
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const [script, ...args] = process.argv.slice(2);

if (!script) {
  console.error("usage: node scripts/run-python.mjs <script.py> [args...]");
  process.exit(2);
}

const candidates =
  process.platform === "win32"
    ? [["py", ["-3"]], ["python", []], ["python3", []]]
    : [["python3", []], ["python", []]];

// A scheduled task or service does not inherit the interactive user's PATH, so
// a perfectly good Windows Python install can be invisible here. Probe the
// standard install locations before giving up.
function windowsFallbacks() {
  if (process.platform !== "win32") {
    return [];
  }
  const roots = [
    process.env.LOCALAPPDATA,
    process.env.ProgramFiles,
    process.env["ProgramFiles(x86)"],
  ].filter(Boolean);
  const found = [];
  for (const root of roots) {
    for (const name of ["Python314", "Python313", "Python312", "Python311"]) {
      found.push(path.join(root, "Programs", "Python", name, "python.exe"));
      found.push(path.join(root, name, "python.exe"));
    }
  }
  return found.filter((candidate) => {
    try {
      return fs.statSync(candidate).isFile();
    } catch {
      return false;
    }
  });
}

function works(command, prefix) {
  const probe = spawnSync(command, [...prefix, "--version"], {
    encoding: "utf8",
    timeout: 15_000,
    windowsHide: true,
  });
  if (probe.error || probe.status !== 0) {
    return undefined;
  }
  const version = `${probe.stdout ?? ""}${probe.stderr ?? ""}`.trim();
  // Reject the Windows Store stub, which prints nothing useful and exits 0.
  if (!/^Python 3\./i.test(version)) {
    return undefined;
  }
  return version;
}

let chosen;
for (const [command, prefix] of candidates) {
  const version = works(command, prefix);
  if (version) {
    chosen = { command, prefix, version };
    break;
  }
}

if (!chosen) {
  for (const absolute of windowsFallbacks()) {
    const version = works(absolute, []);
    if (version) {
      chosen = { command: absolute, prefix: [], version };
      break;
    }
  }
}

if (!chosen) {
  console.error(
    "No Python 3 interpreter found. Install Python 3 and re-run, or set it on PATH as python3/python/py.",
  );
  process.exit(1);
}

const result = spawnSync(chosen.command, [...chosen.prefix, script, ...args], {
  stdio: "inherit",
  windowsHide: true,
});

if (result.error) {
  console.error(`Failed to run ${chosen.command}: ${result.error.message}`);
  process.exit(1);
}

process.exit(result.status ?? 1);
