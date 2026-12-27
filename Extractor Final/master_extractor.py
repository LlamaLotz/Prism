import os
import sys
import subprocess
import shutil
import hashlib
import json
import time
import threading
import importlib.metadata
import importlib.util
from pathlib import Path

# ---------------------------------------------------------------------------
# Prevent SIGSEGV from duplicate OpenMP runtimes (libiomp5.dylib).
#
# torch and ctranslate2 each bundle their own copy of the Intel OpenMP
# runtime.  When both load into the same process, each initialises its
# own global thread table (__kmp_threads) and spawns worker threads.
# The two runtimes unknowingly fight over the same logical thread
# indices, and the second runtime's __kmp_hyper_barrier_release
# dereferences a null pointer in the first runtime's (now-corrupted)
# thread table.  KMP_DUPLICATE_LIB_OK suppresses only the initial
# duplicate-load fatal error, not the later thread-state corruption.
#
# The real fix: OMP_NUM_THREADS=1 forces both runtimes to run
# single-threaded, so neither spawns worker threads that can collide.
# ONNX Runtime (layout engine) uses its own thread pool, not OpenMP,
# and is unaffected.  Must be set BEFORE any module that pulls in
# OpenMP (numpy, scipy, torch, ctranslate2, onnxruntime) is imported.
# ---------------------------------------------------------------------------
os.environ.setdefault("KMP_DUPLICATE_LIB_OK", "TRUE")
os.environ.setdefault("OMP_NUM_THREADS", "1")
# Also prevent MKL's internal threading (used by numpy/scipy on Intel).
os.environ.setdefault("MKL_NUM_THREADS", "1")


# =============================================================================
# Isolated ingestion environment (~/.prism/env)
# =============================================================================
# Homebrew Python on macOS (3.12+) is an "externally-managed" environment
# (PEP 668), so `pip install` into it fails with exit status 1 unless you pass
# `--break-system-packages`. Instead of breaking the system interpreter, the
# extractor runs inside a dedicated virtualenv at ~/.prism/env. A venv's pip is
# never externally managed, so installs succeed on every OS with no special
# flags.

PRISM_ENV_DIR = Path.home() / ".prism" / "env"
MIN_SUPPORTED_PYTHON = (3, 10)
# onnxruntime currently publishes no Python 3.15 wheels, which makes
# faster-whisper uninstallable there. Keep the ceiling on a version the full
# dependency stack can actually resolve, and let the installer provide 3.12.
MAX_SUPPORTED_PYTHON = (3, 14)
# Prefer the version Prism's installer and CI use, then newer and older
# supported interpreters. This avoids silently selecting a bleeding-edge
# Python that the native wheels do not cover yet.
PREFERRED_PYTHON_MINORS = (12, 13, 14, 11, 10)


def _is_supported_python_version(version_info):
    """Return whether a Python version can run the ingestion dependencies."""
    version = tuple(version_info[:2])
    return MIN_SUPPORTED_PYTHON <= version <= MAX_SUPPORTED_PYTHON


def _env_python_pip():
    """Paths to the venv interpreter/pip without creating anything."""
    env_dir = PRISM_ENV_DIR
    if sys.platform == "win32":
        return str(env_dir / "Scripts" / "python.exe"), str(env_dir / "Scripts" / "pip.exe")
    return str(env_dir / "bin" / "python"), str(env_dir / "bin" / "pip")


def _python_version_of(python_bin):
    """Return ``(major, minor)`` for an interpreter, or None if it cannot run."""
    try:
        result = subprocess.run(
            [python_bin, "-c", "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')"],
            capture_output=True,
            text=True,
            check=False,
        )
        major, minor = (int(part) for part in result.stdout.strip().split(".", 1))
        return (major, minor)
    except (OSError, ValueError):
        return None


def _is_supported_python(python_bin):
    """Return whether an interpreter supports the current ingestion stack."""
    version = _python_version_of(python_bin)
    return version is not None and _is_supported_python_version(version)


def _windows_launcher_pythons():
    """Return interpreters registered with the Windows ``py`` launcher.

    ``py -3`` selects the newest Python, which may be newer than the ingestion
    stack supports. Ask for each supported minor explicitly instead.
    """
    if sys.platform != "win32":
        return []
    found = []
    for minor in PREFERRED_PYTHON_MINORS:
        try:
            result = subprocess.run(
                ["py", f"-3.{minor}", "-c", "import sys; print(sys.executable)"],
                capture_output=True,
                text=True,
                check=False,
                timeout=10,
            )
        except (OSError, subprocess.TimeoutExpired):
            break
        path = result.stdout.strip()
        if result.returncode == 0 and path:
            found.append(path)
    return found


def _python_candidates():
    """Return likely Python executable names and paths.

    macOS GUI apps do not inherit the shell's PATH, so names such as
    ``python3.12`` are not enough when Prism is launched from Finder or a
    packaged .app. Include the standard Homebrew and python.org locations.

    Windows has two common per-user layouts: the classic
    ``%LOCALAPPDATA%\\Programs\\Python\\Python3xx`` install and the newer
    Python install manager's ``%LOCALAPPDATA%\\Python\\pythoncore-3.xx-*``
    runtime directories. Check both, and never let an unversioned ``python``
    on PATH outrank a supported interpreter.
    """
    candidates = []
    if _is_supported_python_version(sys.version_info):
        candidates.append(sys.executable)

    if sys.platform == "win32":
        candidates.extend(_windows_launcher_pythons())
        local_appdata = os.environ.get("LOCALAPPDATA")
        program_files = os.environ.get("ProgramFiles")
        for minor in PREFERRED_PYTHON_MINORS:
            if local_appdata:
                candidates.extend((
                    str(Path(local_appdata) / "Python" / f"pythoncore-3.{minor}-64" / "python.exe"),
                    str(Path(local_appdata) / "Python" / f"pythoncore-3.{minor}-32" / "python.exe"),
                    str(Path(local_appdata) / "Programs" / "Python" / f"Python3{minor}" / "python.exe"),
                ))
            if program_files:
                candidates.append(
                    str(Path(program_files) / f"Python3{minor}" / "python.exe")
                )
        candidates.extend(("python.exe", "python3.exe"))
    elif sys.platform == "darwin":
        for minor in PREFERRED_PYTHON_MINORS:
            candidates.extend((
                f"/opt/homebrew/bin/python3.{minor}",
                f"/opt/homebrew/opt/python@3.{minor}/bin/python3.{minor}",
                f"/usr/local/bin/python3.{minor}",
                f"/usr/local/opt/python@3.{minor}/bin/python3.{minor}",
                f"/Library/Frameworks/Python.framework/Versions/3.{minor}/bin/python3.{minor}",
                f"python3.{minor}",
            ))
        candidates.extend((
            "/opt/homebrew/bin/python3",
            "/opt/homebrew/opt/python/bin/python3",
            "/usr/local/bin/python3",
            "/usr/local/opt/python/bin/python3",
            "python3",
            "python",
        ))
    else:
        for minor in PREFERRED_PYTHON_MINORS:
            candidates.extend((
                f"python3.{minor}",
                f"/usr/bin/python3.{minor}",
                f"/usr/local/bin/python3.{minor}",
            ))
        candidates.extend(("python3", "python"))
    return candidates


def _find_compatible_base_python():
    """Find a system Python capable of creating a supported venv."""
    seen = set()
    for candidate in _python_candidates():
        resolved = candidate if Path(candidate).is_file() else shutil.which(candidate)
        if not resolved:
            continue
        resolved = str(Path(resolved).resolve())
        if resolved in seen:
            continue
        seen.add(resolved)
        if _is_supported_python(resolved):
            return resolved
    return None


def get_prism_env(python_creator=None):
    """Create (if missing) and return (python_bin, pip_bin) for the isolated
    ~/.prism/env virtualenv."""
    env_dir = PRISM_ENV_DIR
    env_python, _env_pip = _env_python_pip()
    if not Path(env_python).exists():
        if env_dir.exists():
            shutil.rmtree(env_dir)
        creator = python_creator or sys.executable
        print(f"[Prism Ingestion] Creating isolated virtual environment at {env_dir}...")
        subprocess.run([creator, "-m", "venv", str(env_dir)], check=True)
    return _env_python_pip()


def is_prism_env_active():
    """True when this interpreter IS the one inside ~/.prism/env."""
    try:
        return Path(sys.executable).resolve() == Path(_env_python_pip()[0]).resolve()
    except Exception:
        return False


def pip_install_args(*packages):
    """Build a `pip install` command for the current interpreter.

    Inside the venv this is a plain `pip install`. On macOS, if we're still on
    the externally-managed Homebrew interpreter (venv bootstrap failed), add
    `--break-system-packages` to bypass PEP 668.

    ``--prefer-binary`` keeps installs from falling back to source builds
    (and thus requiring MSVC on Windows) whenever a wheel exists.
    """
    cmd = [sys.executable, "-m", "pip", "install", "--prefer-binary"]
    in_venv = sys.prefix != sys.base_prefix
    if sys.platform == "darwin" and not in_venv:
        cmd.append("--break-system-packages")
    cmd.extend(packages)
    return cmd


def _version_tuple(version):
    """Return ``(major, minor)`` from a version string, ignoring suffixes."""
    parts = []
    for part in str(version).split(".")[:2]:
        digits = "".join(ch for ch in part if ch.isdigit())
        parts.append(int(digits) if digits else 0)
    return tuple(parts)


def _installed_version(package):
    """Read an installed distribution version without importing the package."""
    try:
        return importlib.metadata.version(package)
    except importlib.metadata.PackageNotFoundError:
        return None


def _module_available(module_name):
    """Return whether a module can be located without importing it."""
    try:
        return importlib.util.find_spec(module_name) is not None
    except (ImportError, ValueError):
        return False


def _installed_version_fresh(package):
    """Read a distribution version in a fresh interpreter (post-install check)."""
    try:
        result = subprocess.run(
            [
                sys.executable,
                "-c",
                "import importlib.metadata as m, sys; print(m.version(sys.argv[1]))",
                package,
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        return result.stdout.strip() or None
    except OSError:
        return None


def _pinned_specs(version=None):
    """Choose NumPy/SciPy/pandas constraints for the target Python.

    NumPy 1.x has no wheels for Python 3.13+, and current ctranslate2 and
    PyTorch releases support NumPy 2.  Older interpreters keep the pinned
    NumPy 1.x stack, which torch 2.2.x (macOS Intel) still needs; pandas 3.x
    requires NumPy >= 2, so those interpreters must stay on pandas 2.x.
    """
    version = tuple(version or sys.version_info[:2])
    if version >= (3, 13):
        return "numpy>=2", "scipy>=1.13", "pandas"
    return "numpy<2", "scipy<1.13", "pandas<3"


def required_packages(version=None):
    """Everything the extractor imports, for the target Python version."""
    numpy_spec, scipy_spec, pandas_spec = _pinned_specs(version)
    return [
        "yt-dlp",
        "docling",
        "faster-whisper",
        "requests",
        "beautifulsoup4",
        "tqdm",
        "pypdf",
        "pypdfium2",
        "PyMuPDF",
        "crawl4ai",
        pandas_spec,
        numpy_spec,
        scipy_spec,
        "Pillow",
        "opencv-python",
        "pydantic-settings",
        "typer",
    ]


ENV_READY_MARKER = PRISM_ENV_DIR / ".prism-ready"
ENV_LOCK_FILE = PRISM_ENV_DIR.parent / ".env-bootstrap.lock"


def _script_hash():
    try:
        return hashlib.sha256(Path(__file__).resolve().read_bytes()).hexdigest()
    except OSError:
        return ""


def _write_env_ready_marker():
    """Record that the isolated environment is fully prepared.

    The app uses this marker to skip the one-time setup on later launches and
    to detect when a new build changed the extractor or its requirements.
    """
    try:
        PRISM_ENV_DIR.mkdir(parents=True, exist_ok=True)
        payload = {
            "scriptHash": _script_hash(),
            "python": f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}",
            "requirements": required_packages(),
            "completedAt": int(time.time()),
        }
        temp = ENV_READY_MARKER.with_suffix(".tmp")
        temp.write_text(json.dumps(payload, indent=2), encoding="utf-8")
        os.replace(temp, ENV_READY_MARKER)
    except OSError as exc:
        print(f"[Prism Ingestion] Could not write environment marker: {exc}")


_ENV_LOCK_STOP = None


def _env_lock_heartbeat(stop):
    while not stop.wait(60):
        try:
            os.utime(ENV_LOCK_FILE, None)
        except OSError:
            return


def _acquire_env_lock(timeout_seconds=1800):
    """Serialize venv creation/installs across setup and extraction processes.

    Returns ``(token, owns_lock)``.  A child relaunched by this process
    inherits ``PRISM_ENV_LOCK_TOKEN`` and must not release the parent's lock.
    """
    global _ENV_LOCK_STOP
    inherited = os.environ.get("PRISM_ENV_LOCK_TOKEN")
    if inherited:
        return inherited, False

    ENV_LOCK_FILE.parent.mkdir(parents=True, exist_ok=True)
    token = f"{os.getpid()}-{time.time_ns()}"
    deadline = time.time() + timeout_seconds
    while True:
        try:
            fd = os.open(ENV_LOCK_FILE, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
            try:
                os.write(fd, token.encode("utf-8"))
            finally:
                os.close(fd)
            os.environ["PRISM_ENV_LOCK_TOKEN"] = token
            _ENV_LOCK_STOP = threading.Event()
            threading.Thread(
                target=_env_lock_heartbeat,
                args=(_ENV_LOCK_STOP,),
                daemon=True,
            ).start()
            return token, True
        except FileExistsError:
            try:
                age = time.time() - ENV_LOCK_FILE.stat().st_mtime
                # The owner refreshes the mtime every minute.  A lock that has
                # not moved for ten minutes belongs to a crashed setup.
                if age > 600:
                    ENV_LOCK_FILE.unlink(missing_ok=True)
                    continue
            except OSError:
                pass
            if time.time() > deadline:
                raise SystemExit(
                    "[Prism Ingestion ERROR] Another Prism environment setup is "
                    "still running. Wait for it to finish and try again."
                )
            time.sleep(1)


def _release_env_lock(token, owns_lock):
    global _ENV_LOCK_STOP
    if _ENV_LOCK_STOP is not None:
        _ENV_LOCK_STOP.set()
        _ENV_LOCK_STOP = None
    if not owns_lock:
        return
    try:
        if ENV_LOCK_FILE.read_text(encoding="utf-8").strip() == token:
            ENV_LOCK_FILE.unlink(missing_ok=True)
    except OSError:
        pass
    finally:
        if os.environ.get("PRISM_ENV_LOCK_TOKEN") == token:
            os.environ.pop("PRISM_ENV_LOCK_TOKEN", None)


def _relaunch_inside_venv(python_bin):
    """Re-run this script under the venv interpreter and wait for it.

    ``os.execv`` cannot replace a process on Windows: it starts a child and
    exits the parent with success.  Prism's host then believes extraction
    finished, deletes the staging directory, and reports "Extraction produced
    no Markdown documents" while the child is still starting.  Running the
    child synchronously keeps the host blocked until extraction really
    finishes, and passes the script path explicitly instead of relying on
    ``sys.argv[0]``.
    """
    script = str(Path(__file__).resolve())
    command = [python_bin, "-u", script, *sys.argv[1:]]
    print(f"[Prism Ingestion] Relaunching inside isolated environment: {python_bin}")
    sys.stdout.flush()
    sys.stderr.flush()
    raise SystemExit(subprocess.call(command))


def bootstrap_isolated_environment():
    """Ensure ~/.prism/env uses a supported Python and run inside it.

    Crawl4AI's current releases use the ``X | None`` annotation syntax, which
    Python 3.9 cannot evaluate. Recreate stale venvs created by older Prism
    releases, or by Python versions newer than the dependency stack supports,
    before importing any third-party package.
    """
    env_python, _env_pip = _env_python_pip()
    env_is_compatible = Path(env_python).exists() and _is_supported_python(env_python)

    if env_is_compatible and is_prism_env_active():
        return

    try:
        if not env_is_compatible:
            base_python = _find_compatible_base_python()
            if not base_python:
                raise RuntimeError(
                    "Prism could not find a supported Python (3.10-3.14). "
                    "Python 3.15 is not yet supported by the ingestion dependencies. "
                    "Install Python 3.12 with Homebrew (brew install python@3.12) "
                    "or from python.org, then try again."
                )
            if PRISM_ENV_DIR.exists():
                print("[Prism Ingestion] Replacing the existing unusable Python environment...")
                shutil.rmtree(PRISM_ENV_DIR)
            python_bin, _pip_bin = get_prism_env(base_python)
        else:
            python_bin, _pip_bin = get_prism_env()

        target_version = _python_version_of(python_bin) or sys.version_info[:2]
        packages = required_packages(target_version)
        print(f"[Prism Ingestion] Using Python {target_version[0]}.{target_version[1]} at {python_bin}")
        print("[Prism Ingestion] Installing/upgrading ingestion packages "
              "(first run can take several minutes)...")
        # Use `python -m pip` (not the pip shim) so installs work even if the
        # venv was created without a pip entrypoint script.
        subprocess.run(
            [python_bin, "-m", "pip", "install", "--prefer-binary", "--upgrade", "pip"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        subprocess.run(
            [python_bin, "-m", "pip", "install", "--prefer-binary", "--upgrade", *packages],
            check=True,
        )
    except Exception as e:
        # Never install the whole ingestion stack into the system interpreter:
        # that pollutes the user's Python, can require --break-system-packages,
        # and leaves a half-broken venv that Prism keeps preferring.
        print(f"[Prism Ingestion ERROR] Failed to set up isolated environment: {e}")
        print(
            "Prism could not prepare its isolated Python environment. "
            "Install a supported Python (3.12 recommended; 3.10-3.14 supported) "
            "and try again. On Windows: "
            "winget install -e --id Python.Python.3.12\n"
        )
        raise SystemExit(1) from e

    _relaunch_inside_venv(python_bin)


# Self-Healing Environment: Check and auto-install core dependencies before importing them
def _ensure_numpy_v1():
    """Force NumPy < 2 where the pinned 1.x ABI stack is required.

    Python 3.13+ has no NumPy 1.x wheels, and current ctranslate2/PyTorch
    releases support NumPy 2, so those interpreters use the modern stack.
    The version is read from metadata without importing NumPy; therefore a
    downgrade does not need a process restart.
    """
    if sys.version_info[:2] >= (3, 13):
        return
    installed = _installed_version("numpy")
    if installed is None or installed.startswith("1."):
        return
    print(f"[Prism Self-Healing] NumPy {installed} detected — "
          "ctranslate2/PyTorch require NumPy < 2. Downgrading…")
    try:
        # Fail fast instead of attempting a source build when no wheel exists.
        subprocess.check_call(
            pip_install_args("--only-binary=:all:", "numpy<2"),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception as e:
        print(f"[Prism Self-Healing] Failed to downgrade NumPy: {e}")
        print("ctranslate2 / PyTorch may crash. Try manual: pip install 'numpy<2'\n")


def _ensure_scipy_compat():
    """scipy >= 1.13 requires NumPy >= 2.  Since the pinned stack uses
    NumPy < 2, keep scipy < 1.13 on those interpreters."""
    if sys.version_info[:2] >= (3, 13):
        return
    installed = _installed_version("scipy")
    if installed is None or _version_tuple(installed) < (1, 13):
        return
    print(f"[Prism Self-Healing] scipy {installed} detected — "
          "scipy >= 1.13 requires NumPy >= 2. Downgrading…")
    try:
        subprocess.check_call(
            pip_install_args("--only-binary=:all:", "scipy<1.13"),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception as e:
        print(f"[Prism Self-Healing] Failed to downgrade scipy: {e}")


def _ensure_pandas_compat():
    """pandas 3.x requires NumPy >= 2; keep pandas 2.x on the NumPy 1 stack."""
    if sys.version_info[:2] >= (3, 13):
        return
    installed = _installed_version("pandas")
    if installed is None or _version_tuple(installed) < (3, 0):
        return
    print(f"[Prism Self-Healing] pandas {installed} detected — "
          "pandas >= 3 requires NumPy >= 2. Downgrading…")
    try:
        subprocess.check_call(
            pip_install_args("--only-binary=:all:", "pandas<3"),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception as e:
        print(f"[Prism Self-Healing] Failed to downgrade pandas: {e}")


def _ensure_torch_v2_4_plus():
    """PyTorch >= 2.4 is required by the installed transformers for docling's
    layout detection model (AutoImageProcessor).  On platforms where a
    newer PyTorch isn't available (e.g., macOS Intel, where the last wheel
    is 2.2.2), we fall back to a compatible transformers version instead.

    The persistent marker in the venv skips the check on later runs once the
    fallback is in place.  No process restart is used: the version is read
    from metadata and the upgraded module is not imported yet.
    """
    _fallback_marker = PRISM_ENV_DIR / ".torch_fallback_active"
    if _fallback_marker.exists():
        return  # Already handled — skip the entire check

    installed = _installed_version("torch")
    if installed is None or _version_tuple(installed) >= (2, 4):
        return

    print(f"[Prism Self-Healing] PyTorch {installed} detected — "
          "transformers requires PyTorch >= 2.4. Attempting upgrade…")
    try:
        subprocess.check_call(
            pip_install_args("--upgrade", "torch", "torchvision", "torchaudio"),
        )
    except Exception as e:
        print(f"[Prism Self-Healing] Failed to upgrade PyTorch: {e}")
        _install_compatible_transformers()
        _fallback_marker.touch()
        return

    upgraded = _installed_version_fresh("torch")
    if upgraded is None or _version_tuple(upgraded) < (2, 4):
        # pip reported success but this platform has no newer wheel.
        print(f"[Prism Self-Healing] PyTorch is still {upgraded or 'missing'}.")
        _install_compatible_transformers()
        _fallback_marker.touch()


def _install_compatible_transformers():
    """Install a transformers release that works with torch 2.2.x.

    transformers >= 4.48 bumped the minimum torch requirement to >= 2.4,
    so on Intel Macs (last torch wheel: 2.2.2) we need an older release.
    docling works fine with transformers 4.42–4.47."""
    print(f"[Prism Self-Healing] PyTorch cannot be upgraded on this platform. "
          "Installing transformers<4.48 (compatible with torch 2.2)…")
    try:
        subprocess.check_call(
            pip_install_args("transformers<4.48"),
        )
        print("[Prism Self-Healing] Compatible transformers installed.\n")
    except Exception as e:
        print(f"[Prism Self-Healing] Failed to install compatible transformers: {e}")
        print("Docling layout detection may fail. "
              "Try manual: pip install 'transformers<4.48'\n")


def _patch_hf_model_configs():
    """Patch cached HuggingFace model configs to use `rt_detr` model_type
    instead of the unsupported `rt_detr_v2`.  transformers < 4.48 doesn't
    know `rt_detr_v2`, but the ONNX engine only reads `id2label` from the
    config — the actual model architecture doesn't matter.

    Patches both the transformers and ONNX cached model directories.
    """
    import json
    from pathlib import Path as _P
    _cache = _P.home() / ".cache" / "huggingface" / "hub"
    for glob_pat in ("models--docling-project--docling-layout-heron*/snapshots/*/config.json",
                     "models--docling-project--docling-layout-heron-onnx*/snapshots/*/config.json"):
        for cfg_path in _cache.glob(glob_pat):
            try:
                cfg = json.loads(cfg_path.resolve().read_text())
                if cfg.get("model_type") == "rt_detr_v2":
                    cfg["model_type"] = "rt_detr"
                    cfg_path.resolve().write_text(json.dumps(cfg, indent=2))
            except Exception:
                pass  # Model not cached yet — no-op


def auto_heal_environment():
    # ---------------------------------------------------------------------
    # PREFLIGHT: on Python < 3.13 the compiled extensions in ctranslate2 /
    # PyTorch may need the NumPy 1.x ABI, so force-downgrade before any
    # import.  Python 3.13+ has no NumPy 1.x wheels and the current stack
    # supports NumPy 2, so those interpreters keep the modern versions.
    # ---------------------------------------------------------------------
    _ensure_numpy_v1()

    # ---------------------------------------------------------------------
    # PREFLIGHT: scipy >= 1.13 also demands NumPy >= 2 — pin it back too
    # on interpreters that use the NumPy 1.x stack.
    # ---------------------------------------------------------------------
    _ensure_scipy_compat()

    # ---------------------------------------------------------------------
    # PREFLIGHT: pandas 3.x also requires NumPy >= 2 — keep pandas 2.x on
    # the interpreters that use the NumPy 1.x stack.
    # ---------------------------------------------------------------------
    _ensure_pandas_compat()

    # ---------------------------------------------------------------------
    # PREFLIGHT: transformers (used by docling's layout engine) requires
    # PyTorch >= 2.4.  Upgrade if needed.
    # ---------------------------------------------------------------------
    _ensure_torch_v2_4_plus()

    # ---------------------------------------------------------------------
    # PREFLIGHT: on platforms where torch >= 2.4 is unavailable (macOS
    # Intel), force docling to use docling_layout_default instead of the
    # Transformers-based layout-object-detection engine.  The latter
    # requires both torch >= 2.4 AND the rt_detr_v2 model architecture
    # (transformers >= 4.48), which is impossible to satisfy on Intel Mac.
    # ---------------------------------------------------------------------
    # ---------------------------------------------------------------------
    # PREFLIGHT: on platforms where torch >= 2.4 is unavailable (macOS
    # Intel), the latest docling-layout-heron model uses `rt_detr_v2` in
    # its config.json, which transformers < 4.48 doesn't recognise.  The
    # ONNX engine only needs the id2label mapping from the config (not
    # the architecture), so patch `rt_detr_v2` → `rt_detr` (supported by
    # transformers 4.47) in any cached model snapshots.  Also force
    # docling to use the ONNX Runtime layout engine.
    # ---------------------------------------------------------------------
    global _FORCE_DOCLING_DEFAULT_LAYOUT
    if (PRISM_ENV_DIR / ".torch_fallback_active").exists():
        _FORCE_DOCLING_DEFAULT_LAYOUT = True
        _patch_hf_model_configs()
        
    # Modules to check
    # Maps: "import_module_name": "pip_package_name"
    numpy_spec, scipy_spec, pandas_spec = _pinned_specs()
    standard_required = {
        "yt_dlp": "yt-dlp",
        "tqdm": "tqdm",
        "pypdf": "pypdf",
        "pypdfium2": "pypdfium2",
        "pymupdf": "PyMuPDF",
        "crawl4ai": "crawl4ai",
        "faster_whisper": "faster-whisper",
        "docling": "docling",
        "pandas": pandas_spec,
        "numpy": numpy_spec,
        "scipy": scipy_spec,
        "PIL": "Pillow",
        "cv2": "opencv-python",
        "pydantic_settings": "pydantic-settings",
        "typer": "typer",
        "requests": "requests",
        "bs4": "beautifulsoup4",
    }

    # find_spec() only checks that a distribution is importable; it does not
    # execute the package.  Importing docling/crawl4ai here made startup slow
    # and caused any import-time error to be mistaken for a missing package.
    missing_standard = [
        package
        for module_name, package in standard_required.items()
        if not _module_available(module_name)
    ]

    missing_torch = not _module_available("torch")

    if missing_standard or missing_torch:
        print(f"\n[Prism Self-Healing] Environment needs repair.")
        try:
            # Upgrade pip first
            subprocess.check_call(pip_install_args("--upgrade", "pip"), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

            # Install Standard Packages
            if missing_standard:
                print(f"Installing missing packages: {missing_standard}")
                subprocess.check_call(pip_install_args(*missing_standard))

            # Install Torch Packages
            if missing_torch:
                print("Installing torch, torchvision, torchaudio (this may take a while)...")
                subprocess.check_call(pip_install_args("torch", "torchvision", "torchaudio"))

            # Nothing heavy has been imported yet, so the current process can
            # safely continue with the newly installed packages.  Restarting
            # via os.execv is broken on Windows (spawn + immediate exit), which
            # made the host treat the still-running child as a finished job.
            importlib.invalidate_caches()
            print("[Prism Self-Healing] Environment repaired. Continuing…\n")
        except Exception as e:
            print(f"[Prism Self-Healing ERROR] Failed to auto-install: {e}")
            print("Repair Prism's Python environment and try again.\n")
            raise SystemExit(1) from e


_ENV_LOCK_TOKEN, _ENV_LOCK_OWNS = _acquire_env_lock()
try:
    bootstrap_isolated_environment()
    auto_heal_environment()
    _write_env_ready_marker()
finally:
    _release_env_lock(_ENV_LOCK_TOKEN, _ENV_LOCK_OWNS)

if "--bootstrap-only" in sys.argv:
    # The readiness marker is authoritative. A closed stdout pipe on Windows
    # must not turn an already-completed setup into a failed one.
    try:
        print("[Prism Ingestion] Extractor environment ready.")
        sys.stdout.flush()
    except Exception:
        pass
    raise SystemExit(0)

import re
import html
import json
import time
import gc
import base64
import io
import traceback
import shutil
import urllib.request
import concurrent.futures
import argparse
import logging
from datetime import datetime
from pathlib import Path
import yt_dlp

# Lazy-load docling to prevent crashes during auto-healing
def get_docling_imports():
    from docling.document_converter import DocumentConverter, PdfFormatOption
    from docling.datamodel.pipeline_options import PdfPipelineOptions
    from docling.datamodel.base_models import InputFormat
    from docling.backend.pypdfium2_backend import PyPdfiumDocumentBackend
    return DocumentConverter, PdfFormatOption, PdfPipelineOptions, InputFormat, PyPdfiumDocumentBackend


# Suppress non-critical warnings
os.environ["HF_HUB_DISABLE_SYMLINKS_WARNING"] = "1"
os.environ["HF_HUB_ENABLE_HF_TRANSFER"] = "0"
os.environ["TOKENIZERS_PARALLELISM"] = "false"
os.environ["TORCH_COMPILE_DISABLE"] = "1"
os.environ["TORCHDYNAMO_DISABLE"] = "1"

from tqdm import tqdm
from pypdf import PdfReader, PdfWriter

# Crawl4AI Import
from crawl4ai import AsyncWebCrawler, CrawlerRunConfig, CacheMode

# Optional across Crawl4AI releases: pruning and fit_markdown are preferred
# when present, while the crawler still works on older builds that only
# return raw_markdown.
try:
    from crawl4ai import DefaultMarkdownGenerator
except ImportError:
    try:
        from crawl4ai.markdown_generation_strategy import DefaultMarkdownGenerator
    except ImportError:
        DefaultMarkdownGenerator = None

try:
    from crawl4ai.content_filter_strategy import PruningContentFilter
except ImportError:
    try:
        from crawl4ai import PruningContentFilter
    except ImportError:
        PruningContentFilter = None

# Site chrome that Crawl4AI should drop before Markdown generation.  The tag
# list covers generic page furniture; the selector list targets Wikipedia's
# Vector/legacy interface plus infoboxes, navboxes, citations and print-only
# elements.
WEB_CHROME_TAGS = ["nav", "footer", "aside", "header", "script", "style", "noscript"]
WEB_CHROME_SELECTOR = (
    ".mw-editsection, .navbox, .vertical-navbox, .infobox, .reference, "
    ".reflist, .hatnote, .toc, #toc, .catlinks, .sistersitebox, "
    ".mw-jump-link, .vector-header, .vector-column-start, .vector-column-end, "
    ".vector-page-toolbar, #mw-navigation, #p-lang-btn, .printfooter, .noprint"
)

# ==========================================
# 1. SETUP BASE PATHS & ENGINE LOADERS
# ==========================================

SCRIPT_DIR = Path(__file__).parent.resolve()
OUTPUT_DIR = SCRIPT_DIR / "prism_output"
DOWNLOADS_DIR = SCRIPT_DIR / "downloads"
LOGS_DIR = SCRIPT_DIR / "logs"


class TeeStream:
    """Duplicates stdout/stderr to a timestamped log file in the logs directory."""
    def __init__(self, original_stream, log_file):
        self.terminal = original_stream
        self.log_file = log_file

    def write(self, message):
        self.terminal.write(message)
        if message:
            clean_msg = message.replace('\r', '')
            if clean_msg:
                try:
                    with open(self.log_file, "a", encoding="utf-8") as f:
                        f.write(clean_msg)
                except Exception:
                    pass

    def flush(self):
        self.terminal.flush()

    def isatty(self):
        return getattr(self.terminal, 'isatty', lambda: False)()


def setup_logging():
    LOGS_DIR.mkdir(parents=True, exist_ok=True)
    timestamp = datetime.now().strftime("%Y-%m-%d_%H-%M-%S")
    log_file = LOGS_DIR / f"prism_{timestamp}.log"
    
    # Redirect stdout and stderr so ALL prints, logs, and errors are captured
    sys.stdout = TeeStream(sys.__stdout__, log_file)
    sys.stderr = TeeStream(sys.__stderr__, log_file)
    
    print(f"==================================================")
    print(f"PRISM INGESTION PIPELINE LOG")
    print(f"Date/Time: {datetime.now().strftime('%Y-%m-%d %H:%M:%S')}")
    print(f"Log Destination: {log_file.resolve()}")
    print(f"==================================================\n")
    
    # Configure the standard logger
    logging.basicConfig(
        level=logging.INFO,
        format='%(asctime)s - %(levelname)s - %(message)s',
        handlers=[
            logging.FileHandler(log_file, encoding='utf-8'),
            logging.StreamHandler(sys.__stdout__)  # Log directly to raw stdout to avoid Tee duplication
        ]
    )
    
    return logging.getLogger("Prism")

WHISPER_MODEL = None
CONVERTER_NO_OCR = None
CONVERTER_WITH_OCR = None

# Use the ONNX Runtime layout engine (no transformers/torch required) on
# platforms where PyTorch >= 2.4 cannot be installed (macOS Intel).
# Set by auto_heal_environment() when the .torch_fallback_active marker exists.
_FORCE_DOCLING_DEFAULT_LAYOUT = False

def get_whisper():
    """Lazy loader for Faster-Whisper."""
    global WHISPER_MODEL
    if WHISPER_MODEL is None:
        try:
            import torch
            from faster_whisper import WhisperModel
            print("Initializing Faster-Whisper local model...")
            device = "cuda" if torch.cuda.is_available() else "cpu"
            compute_type = "float16" if torch.cuda.is_available() else "int8"
            WHISPER_MODEL = WhisperModel("small", device=device, compute_type=compute_type)
        except Exception as e:
            logger.error(f"CRITICAL: Cannot initialize transcription (missing torch/faster-whisper or build error): {e}")
            WHISPER_MODEL = False # Mark as permanently unavailable
    return WHISPER_MODEL if WHISPER_MODEL is not False else None

def get_docling(enable_ocr=False):
    """Lazy loader for Optimized Docling Engine."""
    global CONVERTER_NO_OCR, CONVERTER_WITH_OCR
    
    # Dynamically import docling components to prevent startup crashes
    DocumentConverter, PdfFormatOption, PdfPipelineOptions, InputFormat, PyPdfiumDocumentBackend = get_docling_imports()

    def _mk_options():
        """Shared pipeline-options constructor."""
        pipeline_options = PdfPipelineOptions()
        pipeline_options.generate_picture_images = False
        pipeline_options.generate_table_images = False
        # On Intel Mac (torch 2.2.2 max), the transformers-based layout
        # engine fails because it needs torch>=2.4 AND rt_detr_v2 support
        # (transformers>=4.48).  Use the ONNX Runtime engine instead —
        # onnxruntime is already installed, and the ONNX-exported model
        # needs neither torch nor transformers.  Also checks the marker
        # file directly (not just the module global) so subprocess
        # workers pick it up too.
        if _FORCE_DOCLING_DEFAULT_LAYOUT or \
           (PRISM_ENV_DIR / ".torch_fallback_active").exists():
            from docling.datamodel.object_detection_engine_options import \
                OnnxRuntimeObjectDetectionEngineOptions
            pipeline_options.layout_options.engine_options = \
                OnnxRuntimeObjectDetectionEngineOptions()
        return pipeline_options
    
    if enable_ocr:
        if CONVERTER_WITH_OCR is None:
            pipeline_options = _mk_options()
            pipeline_options.do_ocr = True
    
            CONVERTER_WITH_OCR = DocumentConverter(
                format_options={
                    InputFormat.PDF: PdfFormatOption(
                        pipeline_options=pipeline_options,
                        backend=PyPdfiumDocumentBackend
                    ),
                    InputFormat.IMAGE: PdfFormatOption(
                        pipeline_options=pipeline_options,
                        backend=PyPdfiumDocumentBackend
                    ),
                }
            )
        return CONVERTER_WITH_OCR
    else:
        if CONVERTER_NO_OCR is None:
            pipeline_options = _mk_options()
            pipeline_options.do_ocr = False
    
            CONVERTER_NO_OCR = DocumentConverter(
                format_options={
                    InputFormat.PDF: PdfFormatOption(
                        pipeline_options=pipeline_options,
                        backend=PyPdfiumDocumentBackend
                    ),
                    InputFormat.IMAGE: PdfFormatOption(
                        pipeline_options=pipeline_options,
                        backend=PyPdfiumDocumentBackend
                    ),
                }
            )
        return CONVERTER_NO_OCR


EXTRACTOR_VERSION = "2026.09.05-pdf-text-v2"

IMAGE_EXTENSIONS = {".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tif", ".tiff"}
AUDIO_EXTENSIONS = {".mp3", ".wav", ".m4a", ".flac", ".aac", ".ogg"}
VIDEO_EXTENSIONS = {".mp4", ".mov", ".mkv", ".avi", ".webm"}


def _extract_pymupdf_page_text(page) -> str:
    text = (page.get_text("text") or "").strip()
    if not text:
        blocks = page.get_text("blocks") or []
        text = "\n".join(
            str(block[4]).strip()
            for block in blocks
            if len(block) > 4 and str(block[4]).strip()
        ).strip()
    if not text:
        words = page.get_text("words") or []
        text = " ".join(
            str(word[4]).strip()
            for word in words
            if len(word) > 4 and str(word[4]).strip()
        ).strip()
    return text


def _extract_pymupdf_text_layer(pdf_path: str) -> dict[int, str]:
    """Extract selectable PDF text with PyMuPDF."""
    try:
        import pymupdf
    except ImportError:
        import fitz as pymupdf

    extracted: dict[int, str] = {}
    with pymupdf.open(pdf_path) as document:
        for page_number, page in enumerate(document, start=1):
            text = _extract_pymupdf_page_text(page)
            if text:
                extracted[page_number] = text
    return extracted


def _extract_pdfium_text_layer(pdf_path: str) -> dict[int, str]:
    """Extract PDF text with PDFium when pypdf cannot decode a text layer."""
    import pypdfium2

    extracted: dict[int, str] = {}
    document = pypdfium2.PdfDocument(pdf_path)
    try:
        for page_number in range(len(document)):
            page = document[page_number]
            text_page = page.get_textpage()
            try:
                text = (text_page.get_text_range() or "").strip()
            finally:
                text_page.close()
                page.close()
            if text:
                extracted[page_number + 1] = text
    finally:
        document.close()
    return extracted


def _extract_pdf_text_layer(reader: PdfReader, pdf_path: str | None = None) -> str:
    """Extract selectable PDF text without layout/OCR image placeholders."""
    page_text_by_number: dict[int, str] = {}
    if pdf_path:
        try:
            page_text_by_number.update(_extract_pymupdf_text_layer(pdf_path))
            print(f"PyMuPDF extracted text from {len(page_text_by_number)} pages.")
        except Exception as exc:
            print(f"WARNING: PyMuPDF text extraction failed: {exc}")

    # Fill pages PyMuPDF could not decode with pypdf, then PDFium as a final
    # native-engine fallback. This preserves text from mixed-content PDFs.
    for page_number, page in enumerate(reader.pages, start=1):
        if page_number in page_text_by_number:
            continue
        try:
            page_text = (page.extract_text() or "").strip()
        except Exception as exc:
            print(f"WARNING: Could not extract text from PDF page {page_number} with pypdf: {exc}")
            page_text = ""
        if page_text:
            page_text_by_number[page_number] = page_text

    if pdf_path and len(page_text_by_number) < len(reader.pages):
        try:
            pdfium_text = _extract_pdfium_text_layer(pdf_path)
            for page_number, page_text in pdfium_text.items():
                page_text_by_number.setdefault(page_number, page_text)
        except Exception as exc:
            print(f"WARNING: PDFium text fallback failed: {exc}")

    pages = [
        f"### Page {page_number}\n\n{page_text_by_number[page_number]}"
        for page_number in sorted(page_text_by_number)
    ]
    print(
        f"Selectable text extraction recovered {len(page_text_by_number)}/{len(reader.pages)} "
        f"pages ({sum(len(text) for text in page_text_by_number.values())} characters)."
    )
    return "\n\n---\n\n".join(pages)


def _count_pdf_words(text: str) -> int:
    return len(re.findall(r"\w+", text or ""))


def extract_pdf_fast_text(
    pdf_path: str, min_words_per_page: float = 50.0
) -> tuple[str, bool]:
    """Quickly inspect a PDF's selectable text layer before invoking Docling/OCR.

    Uses PyMuPDF first, then pypdf and PDFium for pages PyMuPDF could not
    decode. Returns ``(markdown_text, is_clean_text_layer)``. The layer is
    considered clean when every content page has selectable text, no page is
    image-only, and the average word count per page meets
    ``min_words_per_page``.
    """
    page_text_by_number: dict[int, str] = {}
    total_pages = 0
    image_only_pages: set[int] = set()
    pymupdf_inspected = False

    try:
        import pymupdf
    except ImportError:
        try:
            import fitz as pymupdf
        except ImportError:
            pymupdf = None

    if pymupdf is not None:
        try:
            with pymupdf.open(pdf_path) as document:
                total_pages = len(document)
                pymupdf_inspected = True
                for page_number, page in enumerate(document, start=1):
                    text = _extract_pymupdf_page_text(page)
                    if text:
                        page_text_by_number[page_number] = text
                        continue
                    try:
                        has_images = bool(page.get_images(full=True))
                    except Exception:
                        has_images = False
                    if has_images:
                        image_only_pages.add(page_number)
        except Exception as exc:
            print(f"WARNING: PyMuPDF fast text inspection failed: {exc}")
            page_text_by_number = {}
            total_pages = 0
            image_only_pages = set()
            pymupdf_inspected = False

    reader = None
    try:
        reader = PdfReader(pdf_path)
        if total_pages == 0:
            total_pages = len(reader.pages)
    except Exception as exc:
        print(f"WARNING: pypdf could not open PDF for fast text check: {exc}")

    if reader is not None and len(page_text_by_number) < total_pages:
        for page_number, page in enumerate(reader.pages, start=1):
            if page_number in page_text_by_number:
                continue
            try:
                page_text = (page.extract_text() or "").strip()
            except Exception as exc:
                print(f"WARNING: Could not extract text from PDF page {page_number} with pypdf: {exc}")
                page_text = ""
            if page_text:
                page_text_by_number[page_number] = page_text
                image_only_pages.discard(page_number)

    if total_pages and len(page_text_by_number) < total_pages:
        try:
            for page_number, page_text in _extract_pdfium_text_layer(pdf_path).items():
                if page_number not in page_text_by_number and page_text.strip():
                    page_text_by_number[page_number] = page_text.strip()
                    image_only_pages.discard(page_number)
        except Exception as exc:
            print(f"WARNING: PDFium fast text fallback failed: {exc}")

    pages = [
        f"### Page {page_number}\n\n{page_text_by_number[page_number]}"
        for page_number in sorted(page_text_by_number)
    ]
    markdown = "\n\n---\n\n".join(pages)

    if not pymupdf_inspected:
        # Without PyMuPDF we cannot distinguish blank pages from image-only
        # pages, so any page lacking selectable text is treated as unclean.
        image_only_pages = {
            page_number
            for page_number in range(1, total_pages + 1)
            if page_number not in page_text_by_number
        }

    total_words = sum(
        _count_pdf_words(page_text) for page_text in page_text_by_number.values()
    )
    average_words = (total_words / total_pages) if total_pages else 0.0
    is_clean = (
        total_pages > 0
        and not image_only_pages
        and len(page_text_by_number) > 0
        and average_words >= min_words_per_page
    )

    print(
        f"Fast PDF text check: {len(page_text_by_number)}/{total_pages} pages, "
        f"{average_words:.1f} words/page, image-only pages: {len(image_only_pages)}, "
        f"clean text layer: {is_clean}."
    )
    return markdown, is_clean


# Worker function for process pool execution
def _docling_worker(pdf_path: str, ocr_preference: str = "adaptive") -> str:
    # Explicit OCR-off mode should preserve the PDF text layer directly. The
    # Docling layout exporter may emit an image placeholder for a page even
    # when that page contains selectable text.
    preference = (ocr_preference or "adaptive").lower().strip()
    if preference in ["off", "n", "no"]:
        return _extract_pdf_text_layer(PdfReader(pdf_path), pdf_path)

    if preference in ["adaptive", "a"]:
        fast_text, is_clean = extract_pdf_fast_text(pdf_path)
        if is_clean:
            print(f"Fast selectable PDF text layer accepted for {pdf_path}.")
            return fast_text
        print(
            f"Fast text layer incomplete for {pdf_path}; running single-pass Docling OCR."
        )

    # OCR is required (forced on, or adaptive after the fast text check failed).
    # Run one do_ocr=True pass directly instead of a no-OCR pass followed by a
    # redundant full-document OCR pass.
    docling_ocr = get_docling(enable_ocr=True)
    res = docling_ocr.convert(pdf_path)
    return res.document.export_to_markdown()


def safe_write_file(file_path: Path, content: str, encoding: str = "utf-8"):
    """Writes content to a local temp file first, then moves it to the final destination to avoid network share permission issues."""
    try:
        temp_dir = Path(os.environ.get("TEMP", "/tmp"))
        temp_file = temp_dir / f"prism_{int(time.time())}_{file_path.name}"
        
        with open(temp_file, "w", encoding=encoding) as f:
            f.write(content)
        
        # Ensure target directory exists
        file_path.parent.mkdir(parents=True, exist_ok=True)
        
        # Move temp file to final destination (overwrite if exists)
        shutil.move(str(temp_file), str(file_path))
    except Exception as e:
        print(f"CRITICAL ERROR writing file {file_path}: {e}")
        # Final attempt: try direct write if move fails
        try:
            with open(file_path, "w", encoding=encoding) as f:
                f.write(content)
        except Exception as e2:
            print(f"FAILED direct write fallback: {e2}")

def sanitize_filename(name: str) -> str:
    """Removes invalid OS filename characters from string."""
    name = re.sub(r'[\\/*?:"<>|]', ' ', name)
    name = re.sub(r'\s+', ' ', name).strip()
    return name


_WIKI_UI_LINES = {
    "jump to content",
    "main menu",
    "toggle the table of contents",
    "from wikipedia, the free encyclopedia",
}
_WIKI_TRAILING_SECTIONS = {
    "references",
    "external links",
    "categories",
    "navbox",
    "navboxes",
    "navigation boxes",
}
_WIKI_SIGNALS = (
    "from wikipedia, the free encyclopedia",
    "wikipedia.org",
    "jump to content",
    "toggle the table of contents",
    "mw-parser-output",
    "vector-header",
)
_HEADING_RE = re.compile(r"^\s{0,3}(#{2,6})\s+(.*?)\s*#*\s*$")
_EDIT_TOKEN_RE = re.compile(
    r"[ \t]*(?:\[\[\s*(?:edit|edit source)\s*\]\]|\[\s*(?:edit|edit source)\s*\])"
    r"(?:\([^()\s]*(?:\([^()\s]*\)[^()\s]*)*\))?[ \t]*",
    re.IGNORECASE,
)
_CITATION_RE = re.compile(r"[ \t]*\[\d{1,4}\](?![(:])")
_NAVBOX_MARKER_RE = re.compile(
    r"^\s*(?:v\s*[·•|]?\s*t\s*[·•|]?\s*e|Navbox)\s*$",
    re.IGNORECASE,
)


def _markdown_plain_line(line: str) -> str:
    """Reduce a Markdown line to its visible label for UI-chrome matching."""
    text = re.sub(r"<[^>]+>", " ", line)
    text = re.sub(r"!\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text)
    text = re.sub(
        r"\[\[([^\]|]+)(?:\|([^\]]+))?\]\]",
        lambda match: match.group(2) or match.group(1),
        text,
    )
    text = re.sub(r"^#{1,6}\s*", "", text.strip())
    text = re.sub(r"[*_`~]+", "", text)
    text = text.replace("&nbsp;", " ")
    text = re.sub(r"\s+", " ", text).strip().strip(".:").casefold()
    return text


def _wiki_heading_title(line: str) -> str | None:
    """Return a normalized Markdown heading title, or None if not a heading."""
    match = _HEADING_RE.match(line)
    if not match:
        return None
    title = _markdown_plain_line(match.group(2))
    return title or None


def sanitize_web_markdown(content: str) -> str:
    """Mirror Rust web link hygiene and scrub web-page chrome from Crawl4AI Markdown.

    Crawl4AI can preserve Wikipedia-style citation anchors as
    ``[[label]](url)``. Obsidian would read those as broken wikilinks, so
    rewrite them to plain citation text (``[label]``) or an ordinary Markdown
    link (``[label](url)``). URLs using scripting/data schemes are rejected
    and reduced to citation text. Ordinary Markdown links are left untouched.

    The cleanup then removes leftover Wikipedia interface text ("Jump to
    content", "Main menu", "Toggle the table of contents", "From Wikipedia,
    the free encyclopedia"), edit links, plain citation brackets such as
    ``[1]``, and - when the page came from Wikipedia - trailing References /
    External links / Categories / navbox sections. Fenced code blocks and
    ordinary Markdown links are preserved.
    """
    if not content:
        return content

    unsafe_schemes = ("javascript:", "data:", "vbscript:")

    def _is_unsafe_url(url: str) -> bool:
        # Ignore whitespace/control characters so ``java\nscript:`` cannot
        # slip past the scheme check.
        normalized = re.sub(r"[\s\x00-\x1f]+", "", url).lower()
        return normalized.startswith(unsafe_schemes)

    def _replace_citation(match: "re.Match[str]") -> str:
        label = re.sub(r"[\[\]]", "", match.group(1)).strip()
        url = match.group(2).strip()
        if "|" in label:
            label = label.split("|", 1)[1].strip()
        citation = f"[{label}]" if label else "[citation]"
        if not url or _is_unsafe_url(url):
            return citation
        return f"{citation}({url})"

    content = re.sub(
        r"\[\[([^\[\]\n]*?)\]\]\(((?:[^()\s]|\([^()\s]*\))+)\)",
        _replace_citation,
        content,
    )

    # UI/tail detection runs before UI lines are stripped: only Wikipedia-ish
    # pages (UI markers, wikipedia.org links, or section [edit] tokens) get
    # their trailing footer sections (References, External links, ...) pruned.
    lowered = content.casefold()
    has_wiki_signal = any(signal in lowered for signal in _WIKI_SIGNALS)
    found_edit_token = False

    cleaned_lines: list[str] = []
    in_code_fence = False
    for raw_line in content.splitlines():
        stripped_left = raw_line.lstrip()
        if stripped_left.startswith("```") or stripped_left.startswith("~~~"):
            in_code_fence = not in_code_fence
            cleaned_lines.append(raw_line.rstrip())
            continue
        if in_code_fence:
            cleaned_lines.append(raw_line.rstrip())
            continue

        indent_match = re.match(r"[ \t]*", raw_line)
        indent = indent_match.group(0) if indent_match else ""
        body = raw_line[len(indent):]
        original_body = body
        if _EDIT_TOKEN_RE.search(body):
            found_edit_token = True

        body = _EDIT_TOKEN_RE.sub(" ", body)
        body = _CITATION_RE.sub("", body)
        if body != original_body:
            body = re.sub(r"[ \t]{2,}", " ", body).strip()
        else:
            body = body.rstrip()

        plain_line = _markdown_plain_line(body)
        if plain_line in _WIKI_UI_LINES or plain_line.startswith(
            "from wikipedia, the free encyclopedia"
        ):
            continue
        if raw_line.strip() and (
            not body or re.fullmatch(r"(?:#{1,6}|[-*+])", body.strip())
        ):
            # Drop lines that were nothing but UI tokens/edit links.
            continue
        cleaned_lines.append((indent + body).rstrip() if body else "")

    is_wikipedia = has_wiki_signal or found_edit_token
    if is_wikipedia:
        # Find trailing footer sections (References, External links,
        # Categories, navboxes) while respecting heading levels so nested
        # subheadings inside a footer section are removed with their parent.
        headings: list[tuple[int, int, str]] = []
        for index, line in enumerate(cleaned_lines):
            title = _wiki_heading_title(line)
            if title is None:
                continue
            match = _HEADING_RE.match(line)
            level = len(match.group(1)) if match else 2
            headings.append((index, level, title))
        if headings:
            levels = {level for _, level, _ in headings}
            # Wikipedia keeps the page title as H1 and sections as H2; fall
            # back to the shallowest heading level when there is no H2.
            section_level = 2 if 2 in levels else min(levels)
            last_body_index: int | None = None
            for index, level, title in headings:
                if level == section_level and title not in _WIKI_TRAILING_SECTIONS:
                    last_body_index = index
            cut_index = len(cleaned_lines)
            for index, level, title in headings:
                if (
                    level >= section_level
                    and title in _WIKI_TRAILING_SECTIONS
                    and (last_body_index is None or index > last_body_index)
                ):
                    cut_index = index
                    break
            if cut_index < len(cleaned_lines):
                cleaned_lines = cleaned_lines[:cut_index]
        cleaned_lines = [
            line for line in cleaned_lines if not _NAVBOX_MARKER_RE.match(line)
        ]

    text = "\n".join(cleaned_lines)
    text = re.sub(r"[ \t]+\n", "\n", text)
    text = re.sub(r"\n{3,}", "\n\n", text)
    return text.strip()


_HTML_JS_PREFIX_LIMIT = 32 * 1024
_HTML_JS_MARKERS = (
    "<!doctype html",
    "<html",
    "<head",
    "<body",
    "window.wiz_global_data",
    "ytcfg.set",
    "var ytcfg",
    "ytinitialdata",
    "ytinitialplayerresponse",
    "emergency_base_url",
    "client_canary_state",
    "polymer.legacyoptimizations",
    "window.yterr",
)


def _contains_html_or_js_markers(text: str) -> bool:
    """Check the first 32 KB and then the rest for HTML/JS runtime markers."""
    if not text:
        return False
    prefix = text[:_HTML_JS_PREFIX_LIMIT].lower()
    if any(marker in prefix for marker in _HTML_JS_MARKERS):
        return True
    if len(text) > _HTML_JS_PREFIX_LIMIT:
        remainder = text[_HTML_JS_PREFIX_LIMIT:].lower()
        if any(marker in remainder for marker in _HTML_JS_MARKERS):
            return True
    return False


def is_html_or_js_garbage(text: str) -> bool:
    """Return True for HTML documents, YouTube JS dumps, or JS-dense blobs."""
    if not text:
        return False
    if _contains_html_or_js_markers(text):
        return True
    brace_semicolon_count = text.count("{") + text.count("}") + text.count(";")
    word_count = len(text.split())
    return brace_semicolon_count > max(40, word_count * 0.35)


def clean_vtt_text(vtt_text: str) -> str:
    """Cleans VTT/SRT/TTML caption files by removing timestamps, tags, and metadata."""
    if not vtt_text or is_html_or_js_garbage(vtt_text):
        return ""
    # Remove script/style/noscript blocks before generic tag stripping so their
    # bodies can never leak into the final caption text.
    text = re.sub(
        r'<script\b[^>]*>[\s\S]*?</script>', ' ', vtt_text, flags=re.IGNORECASE
    )
    text = re.sub(
        r'<style\b[^>]*>[\s\S]*?</style>', ' ', text, flags=re.IGNORECASE
    )
    text = re.sub(
        r'<noscript\b[^>]*>[\s\S]*?</noscript>', ' ', text, flags=re.IGNORECASE
    )
    # Remove inline caption styling tags without introducing spaces around the
    # styled word (e.g. <i>cue</i> -> cue), then replace any remaining XML/HTML
    # tags with a separator so adjacent cues never merge.
    text = re.sub(
        r'</?(?:c|i|b|u|s|em|strong|span|font|v|lang|ruby|rt)(?:\.[^>\s]+)?(?:\s[^>]*)?>',
        '',
        text,
        flags=re.IGNORECASE,
    )
    text = re.sub(r'<[^>]+>', ' ', text)
    # Unescape basic HTML entities left in caption text
    text = html.unescape(text)
    # Strip WebVTT headers / metadata
    text = re.sub(r'WEBVTT.*?\n', '\n', text, flags=re.IGNORECASE)
    text = re.sub(r'Kind:.*?\n', '\n', text, flags=re.IGNORECASE)
    text = re.sub(r'Language:.*?\n', '\n', text, flags=re.IGNORECASE)
    text = re.sub(r'STYLE[\s\S]*?\n\n', '\n\n', text, flags=re.IGNORECASE)
    # Remove timestamps (e.g., 00:00:00.000 --> 00:00:00.000 or 00:00.000 --> 00:00.000)
    text = re.sub(r'\d{1,2}:?\d{2}:\d{2}[\.,]\d{3}\s*-->\s*\d{1,2}:?\d{2}:\d{2}[\.,]\d{3}.*', '', text)
    text = re.sub(r'\d{2}:\d{2}[\.,]\d{3}\s*-->\s*\d{2}:\d{2}[\.,]\d{3}.*', '', text)
    # Strip positioning attributes (e.g., align:start position:0%)
    text = re.sub(r'align:\S+|position:\S+|line:\S+|size:\S+', '', text)
    # Remove duplicate adjacent lines (common in VTT rolling captions)
    lines = text.splitlines()
    clean_lines = []
    last_line = ""
    for line in lines:
        line = re.sub(r"\s+", " ", line).strip()
        if not line or line.isdigit():
            continue
        if line != last_line:
            clean_lines.append(line)
            last_line = line

    result = " ".join(clean_lines).strip()
    if is_html_or_js_garbage(result):
        return ""
    return result


_BROWSER_USER_AGENT = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36"
)
_CAPTION_FORMAT_PRIORITY = ("json3", "vtt", "srt", "ttml", "srv3", "srv2", "srv1", "srv")


def _response_content_type(response) -> str:
    """Read a Content-Type header from urllib or simple test doubles."""
    headers = getattr(response, "headers", None)
    if headers is not None:
        try:
            value = headers.get("Content-Type") or headers.get("content-type")
        except Exception:
            value = None
        if value:
            return str(value)
    getter = getattr(response, "getheader", None)
    if callable(getter):
        try:
            value = getter("Content-Type")
        except Exception:
            value = None
        if value:
            return str(value)
    info = getattr(response, "info", None)
    if callable(info):
        try:
            headers = info()
            value = headers.get("Content-Type") or headers.get("content-type")
        except Exception:
            value = None
        if value:
            return str(value)
    return ""


def _fetch_caption_url_text(url: str) -> str:
    """Fetch a caption URL with browser headers and reject HTML/JS responses."""
    request = urllib.request.Request(
        url,
        headers={
            "User-Agent": _BROWSER_USER_AGENT,
            "Accept": "text/vtt,application/json,text/xml;q=0.9,*/*;q=0.8",
            "Accept-Language": "en-US,en;q=0.9",
        },
    )
    try:
        response = urllib.request.urlopen(request, timeout=30)
    except TypeError:
        # Compatibility with simple urlopen test doubles that only accept the
        # request argument.
        response = urllib.request.urlopen(request)
    try:
        content_type = _response_content_type(response).lower()
        if "text/html" in content_type or "javascript" in content_type:
            raise ValueError(
                f"Caption URL returned non-caption Content-Type: {content_type}"
            )
        payload = response.read()
    finally:
        close = getattr(response, "close", None)
        if callable(close):
            try:
                close()
            except Exception:
                pass
    if isinstance(payload, bytes):
        return payload.decode("utf-8", errors="ignore")
    return str(payload)


def _parse_json3_caption_text(raw_json: str) -> str:
    """Parse YouTube json3 captions, rejecting HTML/JS garbage payloads."""
    if not raw_json or not raw_json.strip():
        return ""
    stripped = raw_json.lstrip()
    if _contains_html_or_js_markers(raw_json):
        raise ValueError("json3 caption response contains HTML/JS markers")
    raw_is_garbage = is_html_or_js_garbage(raw_json)
    if raw_is_garbage and (
        not stripped.startswith(("{", "[")) or _contains_html_or_js_markers(raw_json)
    ):
        raise ValueError("json3 caption response is HTML/JS garbage, not JSON3")
    if not stripped.startswith(("{", "[")):
        raise ValueError("json3 caption response is not a JSON object")
    data = json.loads(raw_json)
    if not isinstance(data, dict):
        return ""
    parts = [
        seg.get("utf8", "")
        for event in data.get("events", [])
        if isinstance(event, dict) and "segs" in event
        for seg in event.get("segs", [])
        if isinstance(seg, dict)
    ]
    text = re.sub(r"\s+", " ", " ".join(parts)).strip()
    if is_html_or_js_garbage(text):
        raise ValueError("Extracted json3 caption text looks like HTML/JS garbage")
    return text


def _caption_format_priority(path: Path) -> tuple[int, str]:
    extension = path.suffix.lower().lstrip(".")
    if extension in _CAPTION_FORMAT_PRIORITY:
        return (_CAPTION_FORMAT_PRIORITY.index(extension), path.name)
    return (len(_CAPTION_FORMAT_PRIORITY), path.name)


def _downloaded_caption_files(item_raw_folder: Path) -> list[Path]:
    candidates = []
    for path in item_raw_folder.glob("yt_sub.*"):
        if not path.is_file():
            continue
        lowered = path.name.lower()
        if lowered.endswith((".part", ".ytdl")):
            continue
        candidates.append(path)
    return sorted(candidates, key=_caption_format_priority)


def _cleanup_downloaded_caption_files(item_raw_folder: Path) -> None:
    for path in item_raw_folder.glob("yt_sub.*"):
        try:
            if path.is_file():
                path.unlink()
        except OSError:
            pass


def _parse_downloaded_caption_files(item_raw_folder: Path) -> str:
    """Parse subtitle files written by yt-dlp, preferring json3 over vtt/srt."""
    for path in _downloaded_caption_files(item_raw_folder):
        try:
            raw_text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError as exc:
            print(f"DEBUG: Could not read downloaded subtitle {path.name}: {exc}")
            continue
        if not raw_text:
            continue
        extension = path.suffix.lower().lstrip(".")
        if extension == "json3" or (
            raw_text.lstrip().startswith("{")
            and extension not in ("vtt", "srt", "ttml")
        ):
            try:
                parsed = _parse_json3_caption_text(raw_text)
            except Exception as exc:
                print(f"DEBUG: Rejected downloaded json3 subtitle {path.name}: {exc}")
                continue
        else:
            if is_html_or_js_garbage(raw_text):
                print(
                    f"DEBUG: Rejected downloaded subtitle {path.name}: HTML/JS garbage"
                )
                continue
            parsed = clean_vtt_text(raw_text)
        if parsed and not is_html_or_js_garbage(parsed):
            return parsed
    return ""


def _fetch_native_captions_from_info_urls(target_sub: list[dict]) -> str:
    """Fallback: fetch caption URLs with browser headers, json3 first."""
    if not target_sub:
        return ""

    ordered = sorted(
        (
            (index, fmt)
            for index, fmt in enumerate(target_sub)
            if isinstance(fmt, dict)
        ),
        key=lambda pair: (
            0
            if (
                str(pair[1].get("ext", "")).lower() == "json3"
                or "json3" in str(pair[1].get("url", ""))
            )
            else 1,
            pair[0],
        ),
    )
    for _, fmt in ordered:
        fmt_url = fmt.get("url")
        fmt_ext = str(fmt.get("ext") or "unknown").lower()
        if not fmt_url:
            continue
        try:
            print(f"DEBUG: Attempting caption fallback format ({fmt_ext})...")
            raw_sub_data = _fetch_caption_url_text(str(fmt_url))
            stripped = raw_sub_data.lstrip()
            if is_html_or_js_garbage(raw_sub_data):
                looks_like_json = stripped.startswith(("{", "[")) and not _contains_html_or_js_markers(
                    raw_sub_data
                )
                if not looks_like_json:
                    raise ValueError("Caption response is HTML/JS garbage")
            if fmt_ext == "json3" or stripped.startswith(("{", "[")):
                cleaned = _parse_json3_caption_text(raw_sub_data)
            else:
                cleaned = clean_vtt_text(raw_sub_data)
            if cleaned and not is_html_or_js_garbage(cleaned):
                return cleaned
        except Exception as fmt_err:
            print(f"DEBUG: Failed downloading format {fmt_ext}: {fmt_err}")
    return ""





# ==========================================
# 3. LOCAL EVALUATION & ROUTING ENGINE
# ==========================================

def count_meaningful_words(text: str) -> int:
    """Count words while ignoring punctuation-only tokens and non-speech caption tags."""
    if not text:
        return 0
    cleaned = re.sub(r"\[[^\]]*\]", " ", text)
    cleaned = re.sub(r"[♪♫♬]", " ", cleaned)
    return sum(1 for token in cleaned.split() if any(ch.isalnum() for ch in token))


def native_captions_meet_quality_threshold(
    text: str, duration_seconds: float | None
) -> bool:
    """Return whether native YouTube captions are complete enough to skip Whisper.

    Requires at least 50 meaningful words, or 10 for a short video (<= 60s).
    """
    words = count_meaningful_words(text)
    is_short = duration_seconds is not None and duration_seconds <= 60
    threshold = 10 if is_short else 50
    return words >= threshold


def inspect_text_quality(text: str) -> dict:
    """Calculates word count and punctuation density locally."""
    if not text:
        return {"words": 0, "punc_ratio": 0.0, "score": 0.0}

    words = text.split()
    total_words = len(words)
    if total_words == 0:
        return {"words": 0, "punc_ratio": 0.0, "score": 0.0}

    punctuation_count = len(re.findall(r"[.,!?]", text))
    punc_ratio = punctuation_count / total_words
    score = total_words + (punc_ratio * 300)

    return {"words": total_words, "punc_ratio": punc_ratio, "score": score}


def select_best_extract_locally(native_sub: str, whisper_sub: str) -> tuple[str, str, str]:
    """Compares Native vs Whisper extracts locally."""
    native_stats = inspect_text_quality(native_sub)
    whisper_stats = inspect_text_quality(whisper_sub)

    if native_stats["words"] == 0 and whisper_stats["words"] > 0:
        return "Whisper ASR", whisper_sub, "Native captions were empty. Selected Whisper transcript."
    if whisper_stats["words"] == 0 and native_stats["words"] > 0:
        return "yt-dlp Native", native_sub, "Whisper transcript empty. Selected Native captions."

    print("\nLocal Quality Comparison:")
    print(f"   - yt-dlp Native Captions: {native_stats['words']} words | Punc Ratio: {native_stats['punc_ratio']:.2f}")
    print(f"   - Faster-Whisper ASR:    {whisper_stats['words']} words | Punc Ratio: {whisper_stats['punc_ratio']:.2f}")

    if whisper_stats["words"] > (native_stats["words"] * 1.25) and whisper_stats["punc_ratio"] >= 0.02:
        return "Whisper ASR", whisper_sub, f"Whisper is significantly more complete ({whisper_stats['words']} vs {native_stats['words']} words)."

    if native_stats["words"] > (whisper_stats["words"] * 1.25) and native_stats["punc_ratio"] >= 0.02:
        return "yt-dlp Native", native_sub, f"Native captions are significantly more complete ({native_stats['words']} vs {whisper_stats['words']} words)."

    if native_stats["score"] >= whisper_stats["score"]:
        return "yt-dlp Native", native_sub, "Native captions selected (Higher quality score/structure)."
    else:
        return "Whisper ASR", whisper_sub, "Whisper transcript selected (Higher quality score/structure)."


# ==========================================
# 4. EXTRACTION MODULES WITH PROGRESS BARS
# ==========================================

def _install_playwright_chromium():
    """Install the browser used by the active Prism Python environment.

    Crawl4AI installs the Python Playwright package, but it does not always
    download Playwright's separately managed browser binaries. This is safe to
    run only after a launch failure and keeps the repair tied to the interpreter
    that is actually running this extractor.
    """
    print("[Crawl4AI] Chromium browser is missing. Installing it now...")
    result = subprocess.run(
        [sys.executable, "-m", "playwright", "install", "chromium"],
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(
            "Playwright could not install Chromium. "
            "Run `python -m playwright install chromium` and try again."
        )


def _build_crawl4ai_run_config():
    """Configure Crawl4AI to strip page chrome and prune boilerplate.

    Older Crawl4AI releases may not accept every modern keyword or expose the
    pruning generator; unsupported fields are dropped instead of breaking the
    crawl, and extraction falls back to raw Markdown.
    """
    kwargs = {
        "cache_mode": CacheMode.BYPASS,
        "word_count_threshold": 10,
        "remove_overlay_elements": True,
        "excluded_tags": list(WEB_CHROME_TAGS),
        "excluded_selector": WEB_CHROME_SELECTOR,
    }
    if PruningContentFilter is not None and DefaultMarkdownGenerator is not None:
        try:
            try:
                content_filter = PruningContentFilter(
                    threshold=0.45,
                    threshold_type="fixed",
                    min_word_threshold=5,
                )
            except TypeError:
                # Older PruningContentFilter builds only accept the threshold.
                content_filter = PruningContentFilter(threshold=0.45)
            kwargs["markdown_generator"] = DefaultMarkdownGenerator(
                content_filter=content_filter
            )
        except Exception as exc:
            print(f"WARNING: Crawl4AI content pruning unavailable: {exc}")

    # Keep only keywords this installed Crawl4AI version understands.
    try:
        import inspect

        parameters = inspect.signature(CrawlerRunConfig).parameters
        accepts_kwargs = any(
            parameter.kind is inspect.Parameter.VAR_KEYWORD
            for parameter in parameters.values()
        )
        if not accepts_kwargs:
            unsupported = [key for key in kwargs if key not in parameters]
            for key in unsupported:
                kwargs.pop(key)
            if unsupported:
                print(
                    "WARNING: Crawl4AI build does not support config fields: "
                    + ", ".join(unsupported)
                )
    except (TypeError, ValueError):
        pass

    try:
        return CrawlerRunConfig(**kwargs)
    except TypeError as exc:
        print(f"WARNING: Crawl4AI config fallback after TypeError: {exc}")
        for key in ("markdown_generator", "excluded_selector", "excluded_tags"):
            kwargs.pop(key, None)
        return CrawlerRunConfig(**kwargs)


def _extract_crawl4ai_markdown(result) -> str:
    """Prefer pruned fit_markdown when available, falling back to raw_markdown."""
    fallbacks: list[str] = []
    for source in (
        getattr(result, "markdown", None),
        getattr(result, "markdown_v2", None),
        result,
    ):
        if source is None:
            continue
        fit_markdown = getattr(source, "fit_markdown", None)
        if isinstance(fit_markdown, str) and fit_markdown.strip():
            return fit_markdown
        raw_markdown = getattr(source, "raw_markdown", None)
        if isinstance(raw_markdown, str) and raw_markdown.strip():
            fallbacks.append(raw_markdown)
        if isinstance(source, str) and source.strip():
            fallbacks.append(source)
    return fallbacks[0] if fallbacks else ""


def process_web_url(url: str, item_raw_folder: Path, main_extractions_folder: Path) -> bool:
    """Crawls a web page using Crawl4AI and converts it to clean markdown."""
    print(f"Web URL detected. Routing to Crawl4AI pipeline: {url}")

    import asyncio

    async def crawl():
        config = _build_crawl4ai_run_config()
        async with AsyncWebCrawler() as crawler:
            result = await crawler.arun(url=url, config=config)
            if not result.success:
                raise ValueError(f"Crawl failed: {result.error_message}")
            metadata = getattr(result, "metadata", None) or {}
            page_title = metadata.get("title") or "Web Page"
            return _extract_crawl4ai_markdown(result), page_title

    try:
        with tqdm(total=1, desc="[Crawl4AI Web Scraping]", leave=False) as pbar:
            try:
                content, title = asyncio.run(crawl())
            except Exception as first_error:
                # A missing Playwright executable is repairable. Install once,
                # then retry the crawl before falling back to plain HTTP.
                if "Executable doesn't exist" not in str(first_error):
                    raise
                print(f"WARNING: Crawl4AI browser launch failed: {first_error}")
                _install_playwright_chromium()
                content, title = asyncio.run(crawl())
            pbar.update(1)

        if not content or not content.strip():
            raise ValueError("Crawl4AI returned empty content.")
        if is_html_or_js_garbage(content):
            raise ValueError("Crawl4AI returned HTML/JS garbage instead of readable content.")

        # Sanitize once so both the raw copy and the final note are free of
        # wikilink-style citation anchors and unsafe URL schemes.
        content = sanitize_web_markdown(content)

        raw_out_file = item_raw_folder / "crawl4ai_raw.md"
        safe_write_file(raw_out_file, f"# Raw Web Crawl: {url}\n\n{content}")

        sanitized_title = sanitize_filename(title)
        master_out_file = main_extractions_folder / f"{sanitized_title}.md"
        safe_write_file(master_out_file, f"# {title}\n\n**Source URL:** {url}\n\n---\n\n{content}")
        print(f"Successfully crawled and saved: {title}")
        return True

    except Exception as e:
        print(f"ERROR: Crawl4AI failed for {url}: {e}")
        try:
            print("Falling back to simple text extraction...")
            req = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
            response = urllib.request.urlopen(req)
            try:
                html_text = response.read().decode("utf-8", errors="ignore")
            finally:
                close = getattr(response, "close", None)
                if callable(close):
                    try:
                        close()
                    except Exception:
                        pass
            # Remove non-content elements before stripping tags. A response
            # containing only scripts/styles is not a valid extracted note.
            html_text = re.sub(r"<(script|style|noscript)[^>]*>.*?</(?:script|style|noscript)>", " ", html_text, flags=re.IGNORECASE | re.DOTALL)
            text = re.sub(r"<[^>]*>", " ", html_text)
            content = " ".join(text.split())
            if is_html_or_js_garbage(content):
                raise ValueError("Fallback response looks like HTML/JS garbage.")
            if len(content) < 80:
                raise ValueError("Fallback returned too little readable text.")
            master_out_file = main_extractions_folder / f"fallback_{int(time.time())}.md"
            safe_write_file(master_out_file, f"# Fallback Web Extract\n\n**Source:** {url}\n\n---\n\n{content}")
            print(f"Fallback web extraction saved: {master_out_file}")
            return True
        except Exception as e2:
            print(f"CRITICAL: Fallback also failed: {e2}")
            return False


def transcribe_audio_whisper(audio_path: str) -> str:
    """Transcribes audio using Faster-Whisper with real-time ETA progress bar."""
    whisper = get_whisper()
    if not whisper:
        return "Audio transcription failed: Required libraries (torch/faster-whisper) not installed."
        
    try:
        segments, info = whisper.transcribe(audio_path, beam_size=1, vad_filter=True)
        
        total_duration = round(info.duration, 2)
        transcript_text = []
        last_timestamp = 0.0

        print(f"Audio Duration: {total_duration}s | Language: {info.language.upper()}")
        with tqdm(total=total_duration, unit="s", desc="[Audio Speech-to-Text]", leave=False) as pbar:
            for segment in segments:
                transcript_text.append(segment.text.strip())
                segment_length = segment.end - last_timestamp
                pbar.update(segment_length)
                last_timestamp = segment.end
            if last_timestamp < total_duration:
                pbar.update(total_duration - last_timestamp)
        
        result_text = " ".join(transcript_text).strip()
        
        if not result_text:
            print("WARNING: vad_filter=True returned no text. Retrying without VAD...")
            segments, info = whisper.transcribe(audio_path, beam_size=1, vad_filter=False)
            transcript_text = [segment.text.strip() for segment in segments]
            result_text = " ".join(transcript_text).strip()

        return result_text
    except Exception as e:
        print(f"ERROR: Whisper transcription failed: {e}")
        return ""


def _download_youtube_visual_video(video_url: str, target_path: Path) -> bool:
    """Download a compact low-res mp4 for on-screen OCR. Never raises."""
    try:
        target_path.parent.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        print(f"WARNING: Could not prepare YouTube visual download folder: {exc}")
        return False

    yt_dlp_bin = shutil.which("yt-dlp")
    if not yt_dlp_bin:
        sibling = Path(sys.executable).with_name(
            "yt-dlp.exe" if sys.platform == "win32" else "yt-dlp"
        )
        if sibling.exists():
            yt_dlp_bin = str(sibling)
    cmd = [yt_dlp_bin] if yt_dlp_bin else [sys.executable, "-m", "yt_dlp"]
    cmd.extend([
        "-f",
        "bestvideo[height<=480]+bestaudio/best[height<=480]/worst",
        "--merge-output-format",
        "mp4",
        "--no-playlist",
        "-o",
        str(target_path),
        video_url,
    ])
    try:
        print("[YouTube Visual] Downloading low-res video for on-screen text analysis...")
        result = subprocess.run(
            cmd, capture_output=True, text=True, timeout=240, check=False
        )
    except Exception as exc:
        print(f"WARNING: YouTube visual video download failed; continuing with transcript only: {exc}")
        return False

    if result.returncode != 0 or not target_path.exists():
        detail = (result.stderr or result.stdout or "").strip().splitlines()
        reason = detail[-1] if detail else f"exit code {result.returncode}"
        print(
            "WARNING: YouTube visual video download unavailable; continuing with transcript only. "
            f"{reason}"
        )
        try:
            if target_path.exists():
                target_path.unlink()
        except OSError:
            pass
        return False
    return True


def _extract_youtube_visual_text(
    video_url: str, item_raw_folder: Path, video_visual: str
) -> str:
    """Download and OCR/vision-analyze a YouTube video, degrading gracefully."""
    mode = (video_visual or "off").lower().strip().replace("-", "_")
    if mode not in ("ocr", "ocr_and_vision", "ocr_vision", "vision"):
        return ""
    visual_path = item_raw_folder / "youtube_visual.mp4"
    if visual_path.exists():
        try:
            visual_path.unlink()
        except OSError:
            pass
    if not _download_youtube_visual_video(video_url, visual_path):
        return ""

    visual_content = ""
    try:
        visual_content = analyze_video_visual(visual_path, item_raw_folder, video_visual)
    except Exception as exc:
        print(f"WARNING: YouTube visual analysis failed; continuing with transcript only: {exc}")
    finally:
        try:
            if visual_path.exists():
                visual_path.unlink()
        except OSError:
            pass
    if visual_content:
        print(
            "YouTube visual analysis extracted "
            f"{len(visual_content)} characters of on-screen text."
        )
    return visual_content or ""


def process_youtube_url(video_url: str, item_raw_folder: Path, main_extractions_folder: Path, preferred_method: str = "auto", video_visual: str = "off"):
    """Fetches native captions and Whisper ASR transcripts, respecting user preference with fallback."""
    # Only process if it's actually a YouTube URL
    if "youtube.com" not in video_url.lower() and "youtu.be" not in video_url.lower():
        return process_web_url(video_url, item_raw_folder, main_extractions_folder)

    # Normalize preference method aliases
    preferred_method = preferred_method.lower().strip()
    if preferred_method in ["yt-dlp", "yt_dlp", "native", "captions", "caption"]:
        preferred_method = "captions"
    elif preferred_method in ["whisper", "asr", "whisper_asr"]:
        preferred_method = "whisper"
    elif preferred_method not in ["auto", "captions", "whisper"]:
        preferred_method = "auto"

    DOWNLOADS_DIR.mkdir(exist_ok=True)
    native_text = ""
    whisper_text = ""
    video_title = "YouTube Video"
    video_duration = None
    
    # Define priorities based on preference
    # "auto": native -> whisper (original logic)
    # "captions": native (primary), whisper (fallback)
    # "whisper": whisper (primary), native (fallback)
    
    # Step A: Fetch Native Captions via yt-dlp
    # First let yt-dlp itself write subtitle files into item_raw_folder so its
    # cookies/headers/client session fetch captions instead of a bare urllib
    # request that YouTube can answer with a bot-challenge HTML page.
    ydl_opts_subs = {
        "skip_download": True,
        "writesubtitles": True,
        "writeautomaticsub": True,
        "subtitleslangs": ["all"],
        "subtitlesformat": "json3/vtt/srv1/ttml/best",
        "outtmpl": str(item_raw_folder / "yt_sub.%(ext)s"),
        "quiet": True,
    }

    should_try_native = (preferred_method == "auto" or preferred_method == "captions")

    if should_try_native:
        info = None
        try:
            with tqdm(total=1, desc="[Fetching Subtitle Stream]", leave=False) as pbar:
                try:
                    with yt_dlp.YoutubeDL(ydl_opts_subs) as ydl:
                        info = ydl.extract_info(video_url, download=True)
                except Exception as dl_err:
                    print(
                        "WARNING: yt-dlp subtitle download failed; trying caption metadata: "
                        f"{dl_err}"
                    )
                    info = None

                if not info:
                    try:
                        with yt_dlp.YoutubeDL(ydl_opts_subs) as ydl:
                            info = ydl.extract_info(video_url, download=False)
                    except Exception as meta_err:
                        print(f"WARNING: Native caption metadata unavailable: {meta_err}")
                        info = None

                if info:
                    video_title = info.get("title") or video_title
                    raw_duration = info.get("duration")
                    if isinstance(raw_duration, (int, float)):
                        video_duration = float(raw_duration)

                    # Priority 1: subtitle files downloaded by yt-dlp itself.
                    native_text = _parse_downloaded_caption_files(item_raw_folder)

                    # Combine manual subtitles and auto-generated ones
                    manual_subs = info.get("subtitles") or {}
                    auto_subs = info.get("automatic_captions") or {}
                    all_subs = {**auto_subs, **manual_subs}

                    # Log available captions for debugging
                    available_keys = list(all_subs.keys())
                    if available_keys:
                        print(f"DEBUG: Available captions: {available_keys}")

                    # Priority: Manual English variants -> Auto English variants -> Any Manual -> Any Auto
                    # Explicitly check for en-orig as a high-priority variant
                    target_sub_key = (
                        next((k for k in manual_subs if k == "en-orig"), None) or
                        next((k for k in manual_subs if k.startswith("en")), None) or
                        next((k for k in auto_subs if k.startswith("en")), None) or
                        (next(iter(manual_subs.keys()), None) if manual_subs else None) or
                        (next(iter(auto_subs.keys()), None) if auto_subs else None)
                    )
                    target_sub = all_subs.get(target_sub_key) if target_sub_key else None

                    # Fallback: fetch caption URLs with browser headers and
                    # strict content-type / HTML-JS rejection.
                    if not native_text and target_sub:
                        native_text = _fetch_native_captions_from_info_urls(target_sub)

                pbar.update(1)
        except Exception as e:
            print(f"WARNING: Native caption stream skipped: {e}")
        finally:
            _cleanup_downloaded_caption_files(item_raw_folder)

        if is_html_or_js_garbage(native_text):
            print("WARNING: Rejected HTML/JS content returned for native captions.")
            native_text = ""

    # In auto mode, avoid downloading the full audio track and running Whisper
    # redundantly when native captions already meet the quality threshold.
    skip_whisper_for_native = (
        preferred_method == "auto"
        and bool(native_text.strip())
        and native_captions_meet_quality_threshold(native_text, video_duration)
    )
    if skip_whisper_for_native:
        print(
            "[Fast Path]: Native YouTube captions passed the quality threshold "
            f"({count_meaningful_words(native_text)} meaningful words). "
            "Skipping audio download and Whisper ASR."
        )

    # Step B: Download Audio Track and transcribe with Whisper
    audio_file = DOWNLOADS_DIR / f"temp_{int(time.time())}.mp3"
    
    should_try_whisper = (
        preferred_method == "whisper"
        or (preferred_method == "captions" and not native_text)
        or (preferred_method == "auto" and not skip_whisper_for_native)
    )
    
    if should_try_whisper:
        ydl_opts_audio = {
            "format": "bestaudio/best",
            "postprocessors": [{"key": "FFmpegExtractAudio", "preferredcodec": "mp3", "preferredquality": "192"}],
            "outtmpl": str(audio_file.with_suffix("")),
            "progress_hooks": [],
            "quiet": True,
        }

        download_success = False
        try:
            # Context manager guarantees tqdm.close() runs in finally even if
            # yt-dlp raises or the interpreter is interrupted.
            with tqdm(total=100, unit="%", desc="[Downloading Audio Track]", leave=False) as pbar_dl:
                def yt_dlp_hook(d):
                    if d['status'] == 'downloading':
                        total = d.get('total_bytes') or d.get('total_bytes_estimate') or 1
                        downloaded = d.get('downloaded_bytes', 0)
                        percent = int((downloaded / total) * 100)
                        pbar_dl.n = percent
                        pbar_dl.refresh()
                    elif d['status'] == 'finished':
                        pbar_dl.n = 100
                        pbar_dl.refresh()

                ydl_opts_audio["progress_hooks"] = [yt_dlp_hook]
                with yt_dlp.YoutubeDL(ydl_opts_audio) as ydl:
                    info = ydl.extract_info(video_url, download=True)
                    if not video_title or video_title == "YouTube Video":
                        video_title = info.get("title", "YouTube Video")
            whisper_text = transcribe_audio_whisper(str(audio_file))
            if audio_file.exists():
                audio_file.unlink()
            download_success = True
        except Exception as e:
            print(f"WARNING: Standard MP3 download failed (FFmpeg might be missing): {e}")

        if not download_success:
            # Fallback: Download raw audio directly (FFmpeg not required)
            print("Attempting raw audio download fallback (no FFmpeg)...")
            raw_audio_file = DOWNLOADS_DIR / f"temp_raw_{int(time.time())}.%(ext)s"
            ydl_opts_raw = {
                "format": "bestaudio/best",
                "outtmpl": str(raw_audio_file),
                "progress_hooks": [],
                "quiet": True,
            }
            try:
                with tqdm(total=100, unit="%", desc="[Downloading Audio Fallback]", leave=False) as pbar_dl_fallback:
                    def yt_dlp_hook_fallback(d):
                        if d['status'] == 'downloading':
                            total = d.get('total_bytes') or d.get('total_bytes_estimate') or 1
                            downloaded = d.get('downloaded_bytes', 0)
                            percent = int((downloaded / total) * 100)
                            pbar_dl_fallback.n = percent
                            pbar_dl_fallback.refresh()
                        elif d['status'] == 'finished':
                            pbar_dl_fallback.n = 100
                            pbar_dl_fallback.refresh()

                    ydl_opts_raw["progress_hooks"] = [yt_dlp_hook_fallback]
                    with yt_dlp.YoutubeDL(ydl_opts_raw) as ydl:
                        info = ydl.extract_info(video_url, download=True)
                        if not video_title or video_title == "YouTube Video":
                            video_title = info.get("title", "YouTube Video")
                        filename = ydl.prepare_filename(info)
                whisper_text = transcribe_audio_whisper(filename)
                if os.path.exists(filename):
                    os.unlink(filename)
            except Exception as e_fallback:
                print(f"WARNING: Fallback Whisper pipeline also failed: {e_fallback}")

    # Step C: Local Evaluation / Winner Selection
    # If "auto", we use the original quality comparison unless native captions
    # already qualified and Whisper was intentionally skipped.
    if preferred_method == "auto":
        if skip_whisper_for_native:
            winner_name, winner_text, reason = (
                "yt-dlp Native",
                native_text,
                f"Native captions passed quality threshold ({count_meaningful_words(native_text)} meaningful words); Whisper skipped.",
            )
        else:
            winner_name, winner_text, reason = select_best_extract_locally(native_text, whisper_text)
    elif preferred_method == "captions":
        if native_text:
            winner_name, winner_text, reason = "yt-dlp Native", native_text, "Preferred method (Captions) succeeded."
        elif whisper_text:
            winner_name, winner_text, reason = "Whisper ASR", whisper_text, "Preferred (Captions) failed, fell back to Whisper."
        else:
            winner_name, winner_text, reason = "None", "", "Both extraction methods failed."
    elif preferred_method == "whisper":
        if whisper_text:
            winner_name, winner_text, reason = "Whisper ASR", whisper_text, "Preferred method (Whisper) succeeded."
        elif native_text:
            winner_name, winner_text, reason = "yt-dlp Native", native_text, "Preferred (Whisper) failed, fell back to Captions."
        else:
            winner_name, winner_text, reason = "None", "", "Both extraction methods failed."
    else:
        # Default to "auto" logic if method is unknown or empty
        winner_name, winner_text, reason = select_best_extract_locally(native_text, whisper_text)
        reason = f"Invalid preference method '{preferred_method}', defaulted to Auto selection."

    print(f"[Local Decision]: Chosen Winner -> {winner_name} ({reason})")

    visual_content = _extract_youtube_visual_text(video_url, item_raw_folder, video_visual)

    if is_html_or_js_garbage(winner_text):
        print("WARNING: Rejected HTML/JS content selected as transcript.")
        winner_text = ""
    winner_text = winner_text.strip() if isinstance(winner_text, str) else ""
    visual_content = visual_content.strip() if isinstance(visual_content, str) else ""

    if winner_text and visual_content:
        note_body = (
            f"{winner_text}\n\n---\n\n"
            f"## On-screen Visual Text\n\n{visual_content}"
        )
    elif visual_content:
        # Instrumental/music videos may have no speech transcript at all, but
        # on-screen lyrics or titles are still valuable note content.
        note_body = f"## On-screen Visual Text\n\n{visual_content}"
    elif winner_text:
        note_body = winner_text
    else:
        print(
            "ERROR: No transcript or on-screen visual text could be extracted from "
            f"YouTube video: {video_url}"
        )
        return False

    # Save outputs (identical to original)
    is_native_selected = "[SELECTED]" if winner_name == "yt-dlp Native" else "[NOT SELECTED]"
    is_whisper_selected = "[SELECTED]" if winner_name == "Whisper ASR" else "[NOT SELECTED]"

    native_out_file = item_raw_folder / f"yt_dlp_native_{is_native_selected.lower().strip('[]')}.md"
    safe_write_file(native_out_file, f"# {video_title} (yt-dlp Native Captions) {is_native_selected}\n\n{native_text or 'No native captions available.'}")

    whisper_out_file = item_raw_folder / f"whisper_asr_{is_whisper_selected.lower().strip('[]')}.md"
    safe_write_file(whisper_out_file, f"# {video_title} (Faster-Whisper ASR) {is_whisper_selected}\n\n{whisper_text or 'No Whisper transcript available.'}")

    meta_file = item_raw_folder / "extraction_meta.json"
    safe_write_file(meta_file, json.dumps({
        "title": video_title,
        "url": video_url,
        "selected_service": winner_name,
        "reason": reason,
        "timestamp": time.time()
    }, indent=2), encoding="utf-8")

    sanitized_title = sanitize_filename(video_title)
    master_out_file = main_extractions_folder / f"{sanitized_title}.md"
    safe_write_file(master_out_file,
        f"# {video_title}\n\n"
        f"{note_body}"
    )

    # Sidecar metadata: keeps extraction info out of the note body so it can
    # only ever surface in the app's Note Metadata UI. Stored in a dedicated
    # "note metadata" folder inside the vault — never next to the notes.
    meta_folder = main_extractions_folder / "note metadata"
    meta_folder.mkdir(parents=True, exist_ok=True)
    meta_sidecar_file = meta_folder / f"{sanitized_title}.md.meta.json"
    safe_write_file(meta_sidecar_file, json.dumps({
        "source": video_url,
        "engine": winner_name
    }, indent=2), encoding="utf-8")
    return True


def _extract_video_keyframes(
    video_path: Path, frames_dir: Path, max_frames: int = 12
) -> list[Path]:
    """Extract up to ``max_frames`` scene-change keyframes with ffmpeg."""
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        print("WARNING: ffmpeg is not available; skipping video keyframe extraction.")
        return []

    try:
        frames_dir.mkdir(parents=True, exist_ok=True)
        for existing in frames_dir.glob("frame-*.jpg"):
            existing.unlink()
    except OSError as exc:
        print(f"WARNING: Could not prepare keyframe folder: {exc}")
        return []

    output_pattern = str(frames_dir / "frame-%04d.jpg")
    scene_filter = (
        "select='gt(scene,0.28)+isnan(prev_selected_t)',"
        "showinfo,scale='min(960,iw)':-2"
    )

    def _run_ffmpeg(vf: str, flag_args: list[str]) -> tuple[bool, str]:
        cmd = [
            ffmpeg, "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
            "-i", str(video_path),
            "-vf", vf, *flag_args,
            "-frames:v", str(max_frames), "-q:v", "3",
            output_pattern,
        ]
        try:
            result = subprocess.run(
                cmd, capture_output=True, text=True, timeout=300, check=False
            )
        except Exception as exc:
            return False, str(exc)
        return result.returncode == 0, (result.stderr or "").strip()

    scene_succeeded = False
    last_error = ""
    for flag in ("-fps_mode", "-vsync"):
        ok, error = _run_ffmpeg(scene_filter, [flag, "vfr"])
        if ok:
            scene_succeeded = True
            break
        last_error = error
        lowered = error.lower()
        if "unrecognized option" in lowered or "option not found" in lowered:
            continue
        break

    frames = sorted(frames_dir.glob("frame-*.jpg"))
    if scene_succeeded and frames:
        return frames

    # Fallback for videos with no scene cuts (e.g. static talking-head shots).
    if not scene_succeeded:
        for stale in frames_dir.glob("frame-*.jpg"):
            try:
                stale.unlink()
            except OSError:
                pass

    ok, error = _run_ffmpeg("fps=1/30,scale='min(960,iw)':-2", [])
    if ok:
        frames = sorted(frames_dir.glob("frame-*.jpg"))
        if frames:
            return frames

    error_text = (error or last_error).strip()
    last_line = error_text.splitlines()[-1] if error_text else ""
    print(
        "WARNING: Video keyframe extraction failed; continuing without visual analysis. "
        f"{last_line}".strip()
    )
    return []


MAX_VISION_KEYFRAMES = 8
VISION_FRAME_MAX_DIM = 768
VISION_REQUEST_TIMEOUT_SECONDS = 30
VISION_RAW_FRAME_MAX_BYTES = 2 * 1024 * 1024


def _load_vision_config_from_env() -> dict | None:
    """Parse ``PRISM_VISION_CONFIG`` into a normalized config, or ``None``.

    Rust writes camelCase keys (``baseUrl``/``apiKey``/``model``/``provider``)
    while other callers may use snake_case. Accept both shapes defensively and
    ignore malformed or incomplete payloads.
    """
    raw = (os.environ.get("PRISM_VISION_CONFIG") or "").strip()
    if not raw:
        return None
    try:
        data = json.loads(raw)
    except (TypeError, ValueError):
        return None
    if not isinstance(data, dict):
        return None

    def pick(*keys: str) -> str:
        for key in keys:
            value = data.get(key)
            if isinstance(value, str):
                value = value.strip()
                if value:
                    return value
        return ""

    base_url = pick("baseUrl", "base_url", "baseURL", "endpoint", "url")
    model = pick("model", "modelId", "model_id")
    if not base_url or not model:
        return None

    raw_headers = data.get("headers")
    if raw_headers is None:
        raw_headers = data.get("extraHeaders")
    if raw_headers is None:
        raw_headers = data.get("extra_headers")
    headers: dict[str, str] = {}
    if isinstance(raw_headers, dict):
        for key, value in raw_headers.items():
            if (
                isinstance(key, str)
                and key.strip()
                and isinstance(value, (str, int, float))
            ):
                headers[key.strip()] = str(value)

    return {
        "provider": pick("provider", "providerType", "provider_type")
        or "openai-compatible",
        "base_url": base_url,
        "model": model,
        "api_key": pick("apiKey", "api_key", "key", "token"),
        "headers": headers,
    }


def _select_keyframes_evenly(frames, max_frames: int = 8) -> list:
    """Return at most ``max_frames`` frames spread evenly first-to-last."""
    frame_list = list(frames)
    if max_frames <= 0 or not frame_list:
        return []
    if len(frame_list) <= max_frames:
        return frame_list
    if max_frames == 1:
        return [frame_list[0]]
    last_index = len(frame_list) - 1
    selected: list[int] = []
    for position in range(max_frames):
        index = round(position * last_index / (max_frames - 1))
        if not selected or index != selected[-1]:
            selected.append(index)
    return [frame_list[index] for index in selected]


def _encode_frame_for_vision(frame_path: Path, max_dim: int = 768) -> tuple[str, str]:
    """Return ``(mime_type, base64_data)`` for a keyframe, bounded in size.

    Resizes the image so its longest edge is at most ``max_dim`` pixels using
    Pillow (or OpenCV when Pillow is unavailable), re-encodes as JPEG, and
    base64-encodes the bytes. When neither resizer can decode the frame, the
    raw file is sent only if it fits under the safety cap.
    """
    path = Path(frame_path)
    try:
        raw_bytes = path.read_bytes()
    except OSError as exc:
        print(f"WARNING: Could not read keyframe {path.name} for AI vision: {exc}")
        return "", ""
    if not raw_bytes:
        return "", ""
    max_dim = max(1, int(max_dim))

    try:
        from PIL import Image
    except Exception:
        Image = None
    if Image is not None:
        try:
            with Image.open(io.BytesIO(raw_bytes)) as source:
                source.load()
                width, height = source.size
                image = source
                if image.mode not in ("RGB", "L"):
                    image = image.convert("RGB")
                longest = max(width, height)
                if longest > max_dim:
                    scale = max_dim / float(longest)
                    target_size = (
                        max(1, int(round(width * scale))),
                        max(1, int(round(height * scale))),
                    )
                    resampling = getattr(getattr(Image, "Resampling", Image), "LANCZOS")
                    image = image.resize(target_size, resampling)
                if image.mode == "L":
                    image = image.convert("RGB")
                buffer = io.BytesIO()
                image.save(buffer, format="JPEG", quality=85, optimize=True)
                encoded = base64.b64encode(buffer.getvalue()).decode("ascii")
                return "image/jpeg", encoded
        except Exception as exc:
            print(
                f"WARNING: Pillow could not prepare keyframe {path.name}; "
                f"trying fallback: {exc}"
            )

    try:
        import cv2
    except Exception:
        cv2 = None
    if cv2 is not None:
        try:
            image = cv2.imread(str(path), cv2.IMREAD_COLOR)
            if image is not None:
                height, width = image.shape[:2]
                longest = max(width, height)
                if longest > max_dim:
                    scale = max_dim / float(longest)
                    image = cv2.resize(
                        image,
                        (
                            max(1, int(round(width * scale))),
                            max(1, int(round(height * scale))),
                        ),
                        interpolation=cv2.INTER_AREA,
                    )
                ok, buffer = cv2.imencode(
                    ".jpg", image, [int(cv2.IMWRITE_JPEG_QUALITY), 85]
                )
                if ok:
                    encoded = base64.b64encode(buffer.tobytes()).decode("ascii")
                    return "image/jpeg", encoded
        except Exception as exc:
            print(
                f"WARNING: OpenCV could not prepare keyframe {path.name}; "
                f"using raw fallback: {exc}"
            )

    if len(raw_bytes) > VISION_RAW_FRAME_MAX_BYTES:
        print(
            f"WARNING: Skipping keyframe {path.name}: could not resize it and raw "
            f"size {len(raw_bytes)} exceeds {VISION_RAW_FRAME_MAX_BYTES} bytes."
        )
        return "", ""
    suffix = path.suffix.lower()
    if suffix == ".png":
        mime = "image/png"
    elif suffix == ".webp":
        mime = "image/webp"
    else:
        mime = "image/jpeg"
    return mime, base64.b64encode(raw_bytes).decode("ascii")


def _vision_endpoint(config: dict) -> str:
    """Resolve the chat/messages endpoint for a vision provider config."""
    base_url = str(config.get("base_url") or "").strip().rstrip("/")
    if not base_url:
        return ""
    provider = str(config.get("provider") or "").strip().lower()
    if provider == "anthropic":
        if base_url.endswith("/messages"):
            return base_url
        if base_url.endswith("/v1"):
            return f"{base_url}/messages"
        return f"{base_url}/v1/messages"
    if base_url.endswith("/chat/completions"):
        return base_url
    return f"{base_url}/chat/completions"


def _vision_request_payload(config: dict, mime_type: str, image_data: str) -> dict:
    """Build a one-keyframe AI vision request payload."""
    prompt = (
        "You are analyzing one keyframe image from an instructional video. "
        "Give a concise one-sentence summary focusing on diagrams, charts, code, "
        "UI demonstrations, or other visual information that is not readable as "
        "spoken words. Return only the summary text."
    )
    media_type = mime_type or "image/jpeg"
    if str(config.get("provider") or "").strip().lower() == "anthropic":
        return {
            "model": config.get("model", ""),
            "max_tokens": 512,
            "temperature": 0.2,
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": image_data,
                            },
                        },
                        {"type": "text", "text": prompt},
                    ],
                }
            ],
        }
    return {
        "model": config.get("model", ""),
        "temperature": 0.2,
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": prompt},
                    {
                        "type": "image_url",
                        "image_url": {
                            "url": f"data:{media_type};base64,{image_data}",
                        },
                    },
                ],
            }
        ],
    }


def _parse_vision_response(body) -> str:
    """Extract summary text from OpenAI-compatible or Anthropic JSON responses."""
    if isinstance(body, bytes):
        body = body.decode("utf-8", errors="ignore")
    if isinstance(body, str):
        stripped = body.strip()
        if not stripped:
            return ""
        try:
            body = json.loads(stripped)
        except ValueError:
            body = stripped
    if isinstance(body, dict):
        content = None
        choices = body.get("choices")
        if isinstance(choices, list) and choices and isinstance(choices[0], dict):
            message = choices[0].get("message")
            if isinstance(message, dict):
                content = message.get("content")
        if content is None:
            content = body.get("content")
        if content is None:
            for key in ("summaries", "items"):
                values = body.get(key)
                if isinstance(values, list):
                    for item in values:
                        if isinstance(item, str) and item.strip():
                            return item.strip()
        if content is None:
            content = body.get("text")
        if isinstance(content, str):
            text = content
        elif isinstance(content, list):
            parts = []
            for part in content:
                if isinstance(part, dict) and isinstance(part.get("text"), str):
                    parts.append(part["text"])
                elif isinstance(part, str):
                    parts.append(part)
            text = "\n".join(parts)
        else:
            text = ""
    elif isinstance(body, str):
        text = body
    else:
        return ""

    text = text.strip()
    if not text:
        return ""
    if text.startswith("```"):
        lines = text.splitlines()
        if lines and lines[0].strip().startswith("```"):
            lines = lines[1:]
        if lines and lines[-1].strip().endswith("```"):
            lines = lines[:-1]
        text = "\n".join(lines).strip()
    try:
        parsed = json.loads(text)
    except ValueError:
        parsed = None
    if isinstance(parsed, list):
        for item in parsed:
            if isinstance(item, str) and item.strip():
                return item.strip()
        return ""
    if isinstance(parsed, dict):
        for key in ("summaries", "items"):
            values = parsed.get(key)
            if isinstance(values, list):
                for item in values:
                    if isinstance(item, str) and item.strip():
                        return item.strip()
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    if not lines:
        return ""
    return "\n".join(lines)


def _request_vision_summary(config: dict, frame_path: Path) -> str:
    """Request one AI vision summary for a keyframe; return '' on failure."""
    mime_type, image_data = _encode_frame_for_vision(
        frame_path, max_dim=VISION_FRAME_MAX_DIM
    )
    if not image_data:
        return ""
    endpoint = _vision_endpoint(config)
    if not endpoint:
        print(
            f"WARNING: Vision endpoint is not configured; skipping AI vision for {frame_path.name}."
        )
        return ""
    payload = _vision_request_payload(config, mime_type, image_data)
    headers = {
        "Content-Type": "application/json",
        "Accept": "application/json",
        "User-Agent": "Prism/1.0 (video vision analysis)",
    }
    custom_headers = config.get("headers")
    if isinstance(custom_headers, dict):
        for key, value in custom_headers.items():
            if isinstance(key, str) and key.strip():
                headers[key.strip()] = str(value)
    provider = str(config.get("provider") or "").strip().lower()
    api_key = str(config.get("api_key") or "").strip()
    if provider == "anthropic":
        if api_key:
            headers["x-api-key"] = api_key
        headers["anthropic-version"] = "2023-06-01"
    elif api_key:
        headers["Authorization"] = f"Bearer {api_key}"

    try:
        request_body = json.dumps(payload).encode("utf-8")
        request = urllib.request.Request(
            endpoint, data=request_body, headers=headers, method="POST"
        )
        try:
            response = urllib.request.urlopen(
                request, timeout=VISION_REQUEST_TIMEOUT_SECONDS
            )
        except TypeError:
            # Compatibility with simple urlopen test doubles lacking timeout.
            response = urllib.request.urlopen(request)
        try:
            raw_response = response.read()
        finally:
            close = getattr(response, "close", None)
            if callable(close):
                try:
                    close()
                except Exception:
                    pass
    except Exception as exc:
        print(
            f"WARNING: AI vision request failed for keyframe {frame_path.name}: {exc}; "
            "continuing without a vision summary for this frame."
        )
        return ""
    summary = _parse_vision_response(raw_response)
    if not summary:
        print(
            f"WARNING: AI vision returned no readable summary for keyframe {frame_path.name}."
        )
    return summary


def analyze_video_visual(
    video_path: Path, item_raw_folder: Path, video_visual: str = "off"
) -> str:
    """Optionally analyze keyframes with AI vision summaries and/or OCR."""
    mode = (video_visual or "off").lower().strip().replace("-", "_")
    if mode in ("", "off", "none", "disabled"):
        return ""
    if mode not in ("ocr", "ocr_and_vision", "ocr_vision", "vision"):
        print(f"WARNING: Unknown video visual mode '{video_visual}'; skipping visual analysis.")
        return ""

    wants_vision = mode in ("vision", "ocr_and_vision", "ocr_vision")
    wants_ocr = mode in ("ocr", "ocr_and_vision", "ocr_vision")
    vision_config = _load_vision_config_from_env() if wants_vision else None
    if wants_vision and vision_config is None:
        print(
            "WARNING: Vision analysis was requested but PRISM_VISION_CONFIG is missing "
            "or invalid; degrading to on-screen OCR only."
        )
        if mode == "vision":
            wants_ocr = True

    frames = _extract_video_keyframes(video_path, item_raw_folder / "video_keyframes")
    if not frames:
        gc.collect()
        return ""

    vision_frames: list = []
    if wants_vision and vision_config is not None:
        vision_frames = _select_keyframes_evenly(
            frames, max_frames=MAX_VISION_KEYFRAMES
        )
        print(
            f"[AI Vision] Analyzing {len(vision_frames)} evenly-spaced keyframe(s) "
            f"with provider '{vision_config['provider']}' model '{vision_config['model']}'."
        )
    vision_frame_ids = {id(frame) for frame in vision_frames}

    try:
        docling_ocr = None
        if wants_ocr:
            try:
                docling_ocr = get_docling(enable_ocr=True)
            except Exception as exc:
                print(f"WARNING: Could not initialize OCR for video frames: {exc}")
                if not (wants_vision and vision_config is not None):
                    print(
                        "WARNING: Video visual analysis unavailable: OCR initialization failed."
                    )
                    return ""
                print("WARNING: Continuing with AI vision summaries only.")
                wants_ocr = False

        sections = []
        vision_summary_count = 0
        ocr_text_count = 0
        for index, frame in enumerate(frames, start=1):
            parts = []
            if wants_ocr and docling_ocr is not None:
                try:
                    result = docling_ocr.convert(str(frame))
                    text = (result.document.export_to_markdown() or "").strip()
                except Exception as exc:
                    print(f"WARNING: OCR failed for video keyframe {frame.name}: {exc}")
                    text = ""
                if text:
                    ocr_text_count += 1
                    parts.append(f"**On-Screen OCR:**\n\n{text}")
            if (
                wants_vision
                and vision_config is not None
                and id(frame) in vision_frame_ids
            ):
                summary = _request_vision_summary(vision_config, frame)
                if summary:
                    vision_summary_count += 1
                    parts.append(f"**AI Vision Summary:** {summary}")
            if parts:
                sections.append(
                    f"### Keyframe {index} ({frame.name})\n\n" + "\n\n".join(parts)
                )

        if not sections:
            print(
                "Video visual analysis found no readable on-screen text or vision summaries."
            )
            return ""

        visual_markdown = "\n\n".join(sections)
        safe_write_file(
            item_raw_folder / "video_visual_raw.md",
            f"# Raw Video Visual Analysis: {video_path.name}\n\n{visual_markdown}",
        )
        if vision_summary_count:
            print(
                f"Video visual analysis produced {vision_summary_count} AI vision summary(ies) "
                f"and {ocr_text_count} OCR block(s) across {len(sections)} keyframe(s)."
            )
        else:
            print(f"Video visual OCR extracted text from {len(sections)} keyframe(s).")
        return visual_markdown
    finally:
        # Drop potentially large image/response buffers promptly and force GC
        # so repeated imports never accumulate RAM from vision/OCR work.
        frames = None
        vision_frames = None
        gc.collect()


def process_local_file(
    file_path: str,
    item_raw_folder: Path,
    main_extractions_folder: Path,
    ocr_preference: str = "adaptive",
    video_visual: str = "off",
):
    """Processes local documents/media via Docling or Whisper, routing cleanly."""
    path = Path(file_path).resolve()
    if not path.exists():
        print(f"ERROR: Local file does not exist: {path}")
        return

    # Audio & Video Media Extensions to Route to Faster-Whisper ASR
    media_extensions = AUDIO_EXTENSIONS | VIDEO_EXTENSIONS
    is_media_file = path.suffix.lower() in media_extensions

    content = ""

    if is_media_file:
        # Transcribe local media with Whisper
        print(f"Media File Detected ({path.suffix.upper()}). Routing to Faster-Whisper ASR pipeline...")
        content = transcribe_audio_whisper(str(path))

        visual_content = ""
        if path.suffix.lower() in VIDEO_EXTENSIONS:
            visual_content = analyze_video_visual(path, item_raw_folder, video_visual)
        
        # Save raw to item-specific folder
        raw_out_file = item_raw_folder / "whisper_asr_raw.md"
        safe_write_file(raw_out_file, f"# Raw Whisper ASR: {path.name}\n\n{content}")

        note_content = content
        if visual_content:
            note_content = (
                f"{content}\n\n---\n\n"
                f"## On-screen Visual Text\n\n{visual_content}"
            )
            
        # Save clean winning note
        sanitized_name = sanitize_filename(path.stem)
        master_out_file = main_extractions_folder / f"{sanitized_name}.md"
        safe_write_file(master_out_file, 
            f"# Transcript: {path.name}\n\n"
            f"**Source File:** `{path.name}`\n"
            f"**Engine:** `Faster-Whisper ASR`\n\n"
            f"---\n\n"
            f"{note_content}"
        )

    elif path.suffix.lower() == ".pdf":
        # Safe Handling for Large PDFs
        reader = PdfReader(str(path))
        total_pages = len(reader.pages)

        ocr_mode = (ocr_preference or "adaptive").lower().strip()
        ocr_disabled = ocr_mode in ["off", "n", "no"]
        if ocr_disabled:
            print("OCR disabled. Extracting the PDF's selectable text layer directly...")
            content = _extract_pdf_text_layer(reader, str(path))
            if not content.strip():
                diagnostic = (
                    "No selectable text could be decoded from this PDF with PyMuPDF, "
                    "pypdf, or PDFium. If text is visible/selectable in Preview, "
                    "rebuild and reinstall Prism so the packaged extractor is current."
                )
                print(f"ERROR: {diagnostic}")
                content = f"[PDF extraction produced no text] {diagnostic}"
        else:
            use_docling = True
            docling_ocr_preference = ocr_preference

            if ocr_mode in ["adaptive", "a"]:
                # Fast text-first bypass: clean selectable PDFs should never
                # pay for neural layout analysis or OCR.
                print("Checking PDF for a clean selectable text layer before Docling/OCR...")
                fast_text, is_clean = extract_pdf_fast_text(str(path))
                if is_clean and fast_text.strip():
                    print("Clean selectable PDF text layer found; skipping Docling/OCR.")
                    content = fast_text
                    use_docling = False
                else:
                    # Docling is needed for scanned/image-only pages: run a
                    # single OCR pass directly instead of no-OCR then OCR.
                    print("PDF requires OCR for scanned/low-text pages; running single-pass Docling OCR...")
                    docling_ocr_preference = "on"

            if use_docling and total_pages > 100:
                print(f"Large PDF Detected ({total_pages} pages). Processing in 50-page chunks in parallel with process timeout safety...")
                chunk_size = 50
                DOWNLOADS_DIR.mkdir(exist_ok=True)

                # Create all temp chunk files first
                chunk_files = []
                for start in range(0, total_pages, chunk_size):
                    end = min(start + chunk_size, total_pages)
                    writer = PdfWriter()
                    for i in range(start, end):
                        writer.add_page(reader.pages[i])
                    temp_chunk_path = DOWNLOADS_DIR / f"temp_chunk_{start}_{end}.pdf"
                    with open(temp_chunk_path, "wb") as f:
                        writer.write(f)
                    chunk_files.append((start, end, temp_chunk_path))

                # Run parallel execution using a shared ProcessPoolExecutor outside the loop
                results_dict = {}
                max_workers = min(4, len(chunk_files)) # process chunks in parallel using up to 4 worker processes

                with tqdm(total=total_pages, unit="page", desc="[Docling PDF Parsing]", leave=False) as pbar:
                    with concurrent.futures.ProcessPoolExecutor(max_workers=max_workers) as executor:
                        # Submit all chunks to pool
                        future_to_chunk = {
                            executor.submit(_docling_worker, str(p), docling_ocr_preference): (start, end, p)
                            for start, end, p in chunk_files
                        }

                        # Gather results as they complete
                        for future in concurrent.futures.as_completed(future_to_chunk):
                            start, end, p = future_to_chunk[future]
                            chunk_md = None
                            try:
                                # 90 seconds timeout per chunk
                                chunk_md = future.result(timeout=90)
                            except concurrent.futures.TimeoutError:
                                print(f"\nWARNING: Chunk pages {start+1}-{end} timed out. Falling back to raw text extraction...")
                            except Exception as err:
                                print(f"\nWARNING: Chunk pages {start+1}-{end} failed layout conversion ({err}). Falling back to raw text extraction...")

                            # Fallback if docling failed or timed out
                            if chunk_md is None:
                                fallback_text = []
                                for i in range(start, end):
                                    page_text = reader.pages[i].extract_text() or ""
                                    fallback_text.append(f"### Page {i+1}\n\n{page_text}")
                                chunk_md = "\n\n".join(fallback_text)

                            results_dict[start] = chunk_md
                            pbar.update(end - start)

                            # Cleanup temp file
                            if p.exists():
                                p.unlink()

                # Sort by start page to maintain order
                full_markdown = [results_dict[start] for start in sorted(results_dict.keys())]
                content = "\n\n---\n\n".join(full_markdown)
                gc.collect()
            elif use_docling and total_pages <= 100:
                with tqdm(total=total_pages, unit="page", desc="[Docling PDF Parsing]", leave=False) as pbar:
                    content = _docling_worker(str(path), ocr_preference=docling_ocr_preference)
                    pbar.update(total_pages)
        # Save raw to raw_service_files folder
        raw_out_file = item_raw_folder / "docling_raw.md"
        safe_write_file(raw_out_file, f"# Raw Docling Extraction: {path.name}\n\n{content}")

        # Save clean note to main extractions directory
        sanitized_name = sanitize_filename(path.stem)
        master_out_file = main_extractions_folder / f"{sanitized_name}.md"
        safe_write_file(master_out_file, f"# Note: {path.stem}\n\n**Source File:** `{path.name}`\n\n{content}")

            
    else:
        # standard office files / images layout extraction via Docling
        is_image_file = path.suffix.lower() in IMAGE_EXTENSIONS
        with tqdm(total=1, desc=f"[Docling Parsing {path.suffix.upper()}]", leave=False) as pbar:
            # Images have no selectable text layer, so OCR is always required
            # regardless of the user's OCR preference.
            enable_ocr = is_image_file or (
                (ocr_preference or "adaptive").lower().strip() in ["on", "o"]
            )
            if is_image_file:
                print(f"Image file detected ({path.suffix.lower()}). Running OCR extraction...")
            docling = get_docling(enable_ocr=enable_ocr)
            if not docling:
                content = "Office conversion failed: 'docling' not installed."
            else:
                result = docling.convert(str(path))
                content = result.document.export_to_markdown()
            pbar.update(1)
            
        # Save raw to raw_service_files folder
        raw_out_file = item_raw_folder / "docling_raw.md"
        safe_write_file(raw_out_file, f"# Raw Docling Extraction: {path.name}\n\n{content}")
        
        # Save clean note to main extractions directory
        sanitized_name = sanitize_filename(path.stem)
        master_out_file = main_extractions_folder / f"{sanitized_name}.md"
        safe_write_file(master_out_file, f"# Note: {path.stem}\n\n**Source File:** `{path.name}`\n\n{content}")



def open_file_picker() -> list[str]:
    """Opens system file explorer modal when Tk is available."""
    try:
        import tkinter as tk
        from tkinter import filedialog
    except ImportError as exc:
        raise RuntimeError(
            "The interactive file picker requires Tk. "
            "Use CLI ingestion with --files/--urls, or install a Python build with Tk support."
        ) from exc

    root = tk.Tk()
    root.withdraw()
    root.attributes("-topmost", True)

    files = filedialog.askopenfilenames(
        title="Prism - Select Local File(s)",
        filetypes=[
            ("All Supported Files", "*.pdf *.docx *.pptx *.xlsx *.mp3 *.wav *.m4a *.mp4 *.mov *.png *.jpg *.jpeg *.html"),
            ("PDF Documents", "*.pdf"),
            ("Audio / Speech", "*.mp3 *.wav *.m4a *.flac"),
            ("Video Files", "*.mp4 *.mov *.mkv *.avi"),
            ("Office Documents", "*.docx *.pptx *.xlsx"),
            ("Images / OCR", "*.png *.jpg *.jpeg *.webp *.bmp *.tif *.tiff"),
            ("All Files", "*.*")
        ]
    )
    return list(files)


# ==========================================
# 5. MAIN PIPELINE ROUTER
# ==========================================

def run_prism():
    global logger
    logger = setup_logging()
    print(f"Extractor version: {EXTRACTOR_VERSION}")
    print(f"Extractor path: {Path(__file__).resolve()}")
    
    # Parse Command Line Arguments first (For automation / Prism App button integration)
    parser = argparse.ArgumentParser(description="Prism Master Extractor Pipeline")
    parser.add_argument("--vault", type=str, help="Outputs clean final notes directly to this folder")
    parser.add_argument("--files", type=str, nargs="+", help="Automated batch files processing list")
    parser.add_argument(
        "--files-from",
        type=str,
        help="JSON manifest containing local files to process (avoids command-line length limits)",
    )
    parser.add_argument("--urls", type=str, nargs="+", help="Automated batch URLs processing list")
    parser.add_argument("--yt_method", type=str, default="auto", help="YouTube extraction method: 'auto', 'captions', or 'whisper'")
    parser.add_argument("--ocr", type=str, default="adaptive", choices=["on", "off", "adaptive"], help="OCR mode: 'on', 'off', or 'adaptive' (default)")
    parser.add_argument(
        "--video-visual",
        dest="video_visual",
        type=str,
        default="off",
        choices=["off", "ocr", "vision", "ocr_vision", "ocr_and_vision"],
        help="Local video visual analysis mode: 'off', 'ocr', 'vision', or 'ocr_and_vision' (default 'off')",
    )
    
    args = parser.parse_args()

    # Determine Output Directory paths
    main_extractions_folder = OUTPUT_DIR / "main_extractions"
    raw_service_folder = OUTPUT_DIR / "raw_service_files"

    if args.vault:
        # Override clean notes destination directly to Prism note vault
        main_extractions_folder = Path(args.vault).resolve()
        logger.info(f"Note vault specified! Redirecting final clean notes to: {main_extractions_folder}")

    # Ensure directories are created
    main_extractions_folder.mkdir(parents=True, exist_ok=True)
    raw_service_folder.mkdir(parents=True, exist_ok=True)

    sources = [] # Will be list of (path, ocr_mode)
    automated_mode = False
    default_ocr_pref = args.ocr

    # CLI / Automated Mode Trigger
    if args.files or args.files_from or args.urls:
        automated_mode = True
        
        # If OCR mode is passed via CLI, we need to respect it
        # Note: When called via Tauri/Rust, the OCR mode is passed via the --yt_method argument
        # because the Rust backend reuses the yt_method slot for OCR mode when ingest_type is 'file'.
        
        # Let's check args.yt_method to see if it contains an OCR override
        ocr_mode_from_args = args.yt_method if args.yt_method in ["A", "O", "N"] else args.ocr
        
        all_sources = []
        if args.files:
            all_sources.extend(args.files)
        if args.files_from:
            try:
                manifest = json.loads(Path(args.files_from).read_text(encoding="utf-8"))
                if not isinstance(manifest, list) or not all(isinstance(v, str) for v in manifest):
                    raise ValueError("expected a JSON array of strings")
                all_sources.extend(manifest)
            except (OSError, ValueError) as exc:
                print(f"ERROR: Could not read --files-from manifest: {exc}")
                raise SystemExit(2) from exc
        if args.urls:
            all_sources.extend(args.urls)
        
        # Check for OCR override in filename
        for s in all_sources:
            if "|" in s:
                path, mode = s.split("|", 1)
                sources.append((path, mode))
            else:
                sources.append((s, ocr_mode_from_args))

        logger.info(f"Batch mode activated via CLI! Loaded {len(sources)} sources to extract.")
    else:
        # Standard Interactive Terminal Menu Mode
        logger.info("\n" + "="*50)
        logger.info("PRISM UNIFIED INGESTION SYSTEM")
        logger.info("="*50)
        logger.info("OCR Mode Settings: [A] Adaptive (Default) | [O] Force OCR ON | [N] Force OCR OFF")
        ocr_mode = input("Select OCR Mode [A, O, or N]: ").strip().upper()
        ocr_pref = "adaptive" if ocr_mode == "A" else "on" if ocr_mode == "O" else "off"
        
        logger.info("\nSources:")
        logger.info("1. Select Local File(s) (Opens File Explorer)")
        logger.info("2. Process YouTube URL(s) / Web Link(s)")

        choice = input("\nSelect Option [1 or 2]: ").strip()
        print(choice)

        if choice == "1":
            logger.info("\nOpening System File Explorer...")
            files = open_file_picker()
            if not files:
                logger.warning("WARNING: No file selected. Exiting.")
                return
            for f in files:
                sources.append((f, ocr_pref))
        elif choice == "2":
            raw_urls = input("\nEnter YouTube URL(s) (comma-separated for multiple): ").strip()
            print(raw_urls)
            if raw_urls:
                for u in raw_urls.split(","):
                    if u.strip():
                        sources.append((u.strip(), ocr_pref))
            else:
                logger.warning("WARNING: No URL entered. Exiting.")
                return
        else:
            logger.error(f"ERROR: Invalid selection '{choice}'. Exiting.")
            return

    total_batch_start = time.time()
    total_items = len(sources)

    logger.info(f"\nProcessing {total_items} item(s)...")

    # Overall Batch Progress Bar
    failed_items = 0
    with tqdm(total=total_items, desc="[Batch Progress]", unit="item") as batch_pbar:
        for idx, (source, ocr_mode) in enumerate(sources, start=1):
            item_start_time = time.time()
            
            # Isolated item-specific folder inside raw service files directory
            item_raw_folder = raw_service_folder / f"item_{idx}_{int(time.time())}"
            item_raw_folder.mkdir(parents=True, exist_ok=True)

            logger.info(f"\n" + "-"*50)
            logger.info(f"Processing Item [{idx}/{total_items}]: {source}")
            logger.info(f"OCR Mode: {ocr_mode}")
            logger.info("-" * 50)

            # Route Logic
            if source.startswith("http://") or source.startswith("https://"):
                item_succeeded = process_youtube_url(source, item_raw_folder, main_extractions_folder, preferred_method=args.yt_method if args.yt_method else "auto", video_visual=args.video_visual)
            else:
                process_local_file(
                    source,
                    item_raw_folder,
                    main_extractions_folder,
                    ocr_preference=ocr_mode,
                    video_visual=args.video_visual,
                )
                item_succeeded = True

            if item_succeeded is False:
                failed_items += 1
                logger.error(f"Item #{idx} failed: no usable extraction was produced.")

            item_elapsed = time.time() - item_start_time
            logger.info(f"\nItem #{idx} Finished in {item_elapsed:.2f}s")
            logger.info(f"Main Clean Extraction: {main_extractions_folder.absolute()}")
            logger.info(f"Raw Service Files: {item_raw_folder.absolute()}")

            batch_pbar.update(1)

    total_elapsed = time.time() - total_batch_start
    logger.info("\n" + "="*50)
    if failed_items:
        logger.error(f"{failed_items} OF {total_items} ITEM(S) FAILED.")
    else:
        logger.info(f"ALL {total_items} ITEM(S) COMPLETED SUCCESSFULLY!")
    logger.info(f"Total Execution Time: {total_elapsed:.2f}s")
    logger.info(f"Clean Notes Folder: {main_extractions_folder.absolute()}")
    logger.info(f"Raw Services Folder: {raw_service_folder.absolute()}")
    logger.info("="*50)
    if failed_items:
        raise SystemExit(1)


def _flush_logging_and_streams() -> None:
    """Flush/close logging handlers and flush stdout/stderr before exit."""
    try:
        for handler in list(logging.getLogger().handlers):
            try:
                handler.flush()
            except Exception:
                pass
    except Exception:
        pass
    try:
        logging.shutdown()
    except Exception:
        pass
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.flush()
        except Exception:
            pass


def _main_entrypoint() -> None:
    """Run the CLI and terminate promptly without waiting on stray threads."""
    exit_code = 0
    try:
        run_prism()
    except SystemExit as exc:
        code = exc.code
        if code is None:
            exit_code = 0
        elif isinstance(code, int):
            exit_code = code
        else:
            try:
                print(code, file=sys.stderr)
            except Exception:
                pass
            exit_code = 1
    except KeyboardInterrupt:
        exit_code = 130
    except BaseException:
        try:
            traceback.print_exc()
        except Exception:
            pass
        exit_code = 1
    finally:
        _flush_logging_and_streams()
        # Only invoked from the script entrypoint: hard-exit so lingering
        # non-daemon threads (PyTorch/ONNX/tqdm/yt-dlp/etc.) cannot hang the
        # subprocess after every log and output stream has been flushed.
        os._exit(exit_code)


if __name__ == "__main__":
    import multiprocessing
    # Required for macOS and Windows subprocess stability within PyPdfium chunk pools
    multiprocessing.set_start_method("spawn", force=True)
    multiprocessing.freeze_support()
    _main_entrypoint()
