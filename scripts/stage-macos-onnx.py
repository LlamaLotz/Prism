#!/usr/bin/env python3
"""Stage the macOS ONNX Runtime 1.18.1 dylib for a local build.

src-tauri/build.rs copies src-tauri/onnxruntime/libonnxruntime.dylib next to the
debug binary during `tauri dev`, because `tauri dev` never runs the release bundle
step that would place it in Contents/Frameworks. Without that file the app builds
and then panics on first inference:

    dlopen(libonnxruntime.dylib, 0x0005): tried: ... (no such file)

`src-tauri/onnxruntime/` is gitignored, so a clean checkout has no dylib at all.
The GitHub release asset the old instructions used now returns 404 for both
arches, so this pulls the same binary from Microsoft's official NuGet package,
which ships runtimes/osx-x64 and runtimes/osx-arm64.

Usage (from the repo root, on macOS):
    python3 scripts/stage-macos-onnx.py
    python3 scripts/stage-macos-onnx.py --arch arm64
"""
import argparse
import io
import pathlib
import shutil
import subprocess
import sys
import urllib.request
import zipfile

VERSION = "1.18.1"
NUPKG = (
    "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/"
    f"{VERSION}/microsoft.ml.onnxruntime.{VERSION}.nupkg"
)


def host_arch() -> str:
    """The architecture cargo will build for, as an ONNX Runtime package name."""
    try:
        output = subprocess.run(
            ["rustc", "-vV"], capture_output=True, text=True, check=True
        ).stdout
    except (OSError, subprocess.CalledProcessError):
        output = ""
    for line in output.splitlines():
        if line.startswith("host:"):
            host = line.split(":", 1)[1].strip()
            if host.startswith("aarch64"):
                return "arm64"
            if host.startswith("x86_64"):
                return "x64"
    # `platform.machine()` lies under Rosetta, so rustc's host triple is
    # preferred above; this is only the last resort.
    machine = (subprocess.run(["uname", "-m"], capture_output=True, text=True).stdout or "").strip()
    return "arm64" if machine == "arm64" else "x64"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--arch", choices=("x64", "arm64"), help="Defaults to the rustc host arch")
    parser.add_argument("--force", action="store_true", help="Re-download even if already staged")
    args = parser.parse_args()

    repo = pathlib.Path(__file__).resolve().parent.parent
    target = repo / "src-tauri" / "onnxruntime"
    dest = target / "libonnxruntime.dylib"
    arch = args.arch or host_arch()

    if dest.is_file() and not args.force:
        print(f"Already staged: {dest}")
        return 0

    target.mkdir(parents=True, exist_ok=True)
    print(f"Downloading ONNX Runtime {VERSION} ({arch}) from NuGet...")
    try:
        with urllib.request.urlopen(NUPKG, timeout=600) as response:
            payload = response.read()
    except OSError as error:
        raise SystemExit(f"Could not download {NUPKG}: {error}")

    member = f"runtimes/osx-{arch}/native/libonnxruntime.dylib"
    with zipfile.ZipFile(io.BytesIO(payload)) as archive:
        if member not in archive.namelist():
            available = [n for n in archive.namelist() if n.endswith(".dylib")]
            raise SystemExit(
                f"{member} missing from the NuGet package. Dylibs present: {available}"
            )
        with archive.open(member) as source, open(dest, "wb") as out:
            shutil.copyfileobj(source, out)
    dest.chmod(0o755)
    print(f"Staged {dest}")

    # The build copies this file next to the debug binary; a mismatch between the
    # staged dylib and the linked ort headers surfaces as a dlopen failure at
    # runtime, so report the arch of what actually landed on disk.
    info = subprocess.run(["file", str(dest)], capture_output=True, text=True).stdout.strip()
    print(info)
    return 0


if __name__ == "__main__":
    sys.exit(main())
