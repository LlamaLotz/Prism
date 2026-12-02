#!/usr/bin/env python3
"""Stage the Windows ONNX Runtime 1.18.1 bundle for a local build.

src-tauri/build.rs asserts that src-tauri/onnxruntime/onnxruntime.dll exists
before a Windows build, and scripts/verify-onnxruntime.py additionally requires
msvcp140.dll, vcruntime140.dll, and vcruntime140_1.dll next to it.

The old GitHub release zip for 1.18.1 now returns 404, so this pulls the same
binaries from Microsoft's official NuGet package and copies the x64 release CRT
from the installed Visual Studio Build Tools.

Usage (from the repo root, on Windows):
    python scripts/stage-windows-onnx.py
"""
import io
import pathlib
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

VERSION = "1.18.1"
NUPKG = (
    "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/"
    f"{VERSION}/microsoft.ml.onnxruntime.{VERSION}.nupkg"
)
CRT_DLLS = ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll")


def find_visual_studio() -> pathlib.Path:
    vswhere = pathlib.Path(
        r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
    )
    if not vswhere.is_file():
        raise SystemExit("vswhere.exe not found; install Visual Studio Build Tools")
    result = subprocess.run(
        [
            str(vswhere), "-latest", "-products", "*", "-property", "installationPath",
        ],
        capture_output=True, text=True, check=True,
    )
    install = result.stdout.strip()
    if not install:
        raise SystemExit("No Visual Studio installation reported by vswhere")
    return pathlib.Path(install)


def find_x64_crt(install: pathlib.Path) -> pathlib.Path:
    root = install / "VC" / "Redist" / "MSVC"
    if not root.is_dir():
        raise SystemExit(f"Missing VC redist directory: {root}")

    def is_crt(directory: pathlib.Path) -> bool:
        # Sibling folders such as Microsoft.VC143.OpenMP match a loose
        # "Microsoft.VC*" prefix but do not contain the C runtime DLLs.
        name = directory.name
        return (
            directory.is_dir()
            and name.startswith("Microsoft.VC")
            and name.endswith(".CRT")
        )

    # Prefer the newest redist generation, and the desktop CRT over onecore.
    generations = sorted((p for p in root.iterdir() if p.is_dir()), reverse=True)
    for generation in generations:
        direct = generation / "x64"
        if direct.is_dir():
            for candidate in sorted(direct.iterdir(), reverse=True):
                if is_crt(candidate):
                    return candidate
    for candidate in root.rglob("Microsoft.VC*.CRT"):
        if is_crt(candidate) and r"\x64" in str(candidate) and "onecore" not in str(candidate).lower():
            return candidate
    raise SystemExit(f"No x64 release CRT found under {root}")


def main() -> int:
    repo = pathlib.Path(__file__).resolve().parent.parent
    target = repo / "src-tauri" / "onnxruntime"
    target.mkdir(parents=True, exist_ok=True)

    print(f"Downloading ONNX Runtime {VERSION} from NuGet...")
    with urllib.request.urlopen(NUPKG, timeout=300) as response:
        payload = response.read()

    with zipfile.ZipFile(io.BytesIO(payload)) as archive:
        member = "runtimes/win-x64/native/onnxruntime.dll"
        with archive.open(member) as source, open(target / "onnxruntime.dll", "wb") as dest:
            shutil.copyfileobj(source, dest)
    print(f"Staged {target / 'onnxruntime.dll'}")

    crt = find_x64_crt(find_visual_studio())
    print(f"Using release CRT: {crt}")
    for name in CRT_DLLS:
        source = crt / name
        if not source.is_file():
            raise SystemExit(f"Missing CRT dependency: {source}")
        shutil.copy2(source, target / name)
        print(f"Staged {name}")

    verify = repo / "scripts" / "verify-onnxruntime.py"
    print(f"Verifying with {verify.name}...")
    return subprocess.run(
        [sys.executable, str(verify), str(target / "onnxruntime.dll")],
    ).returncode


if __name__ == "__main__":
    sys.exit(main())
