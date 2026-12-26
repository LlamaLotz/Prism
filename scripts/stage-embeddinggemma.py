#!/usr/bin/env python3
"""Stage or verify the bundled EmbeddingGemma 300M ONNX model files.

Downloads the exact 3 weight/tokenizer files pinned to
``onnx-community/embeddinggemma-300m-ONNX`` revision
``5090578d9565bb06545b4552f76e6bc2c93e4a66`` into a cache directory and
copies them into ``src-tauri/resources/models/embeddinggemma`` before a Tauri
build. Every file is verified by both exact byte size and SHA-256 before it is
trusted. Uses only the Python standard library so it runs immediately after
``actions/setup-python@v5`` on both Windows and macOS runners.

Usage:
    python scripts/stage-embeddinggemma.py
    python scripts/stage-embeddinggemma.py --cache-dir <dir> --dest <dir>
    python scripts/stage-embeddinggemma.py --verify <dir> [--check-sha256]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import sys
import time
import urllib.parse
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable

MODEL_REPO = "onnx-community/embeddinggemma-300m-ONNX"
MODEL_REVISION = "5090578d9565bb06545b4552f76e6bc2c93e4a66"
MODEL_BASE_URL = f"https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}/"
CHUNK_SIZE = 256 * 1024
MAX_RETRIES = 4
RETRY_BACKOFF_BASE_SECONDS = 1.0
DOWNLOAD_TIMEOUT_SECONDS = 600
USER_AGENT = "Prism-EmbeddingGemma-Stager/1.0"


@dataclass(frozen=True)
class ModelFileSpec:
    local: str
    remote: str
    size: int
    sha256: str


# Keep this table in sync with src-tauri/resources/models/manifest.json,
# src-tauri/resources/models/embeddinggemma.json, and
# src-tauri/src/structure/gemma.rs. A manifest.json in the target directory,
# when present, is cross-checked against these pinned values.
MODEL_FILES: list[ModelFileSpec] = [
    ModelFileSpec(
        "model_quantized.onnx",
        "onnx/model_quantized.onnx",
        567874,
        "172efde319fe1542dc41f31be6154910b05b78f7a861c265c4600eec906bd6d8",
    ),
    ModelFileSpec(
        "model_quantized.onnx_data",
        "onnx/model_quantized.onnx_data",
        308890624,
        "705626e28e4c23c82ade34566b4197d97f534c12275fa406dfb71e9937d388c0",
    ),
    ModelFileSpec(
        "tokenizer.json",
        "tokenizer.json",
        20323312,
        "4dda02faaf32bc91031dc8c88457ac272b00c1016cc679757d1c441b248b9c47",
    ),
]


def _coerce_spec(item: Any) -> ModelFileSpec:
    if isinstance(item, ModelFileSpec):
        return item
    if isinstance(item, dict):
        local = item.get("local") or item.get("file") or item.get("name")
        remote = item.get("remote") or item.get("url") or item.get("path") or local
        size = item.get("size")
        sha256 = item.get("sha256") or item.get("hash")
        if local is None or size is None or sha256 is None:
            raise ValueError(f"Invalid model file spec: {item!r}")
        return ModelFileSpec(str(local), str(remote), int(size), str(sha256))
    if isinstance(item, (tuple, list)) and len(item) == 4:
        return ModelFileSpec(str(item[0]), str(item[1]), int(item[2]), str(item[3]))
    return ModelFileSpec(
        str(item.local), str(item.remote), int(item.size), str(item.sha256)
    )


def _coerce_specs(model_files: Iterable[Any] | None = None) -> list[ModelFileSpec]:
    items = MODEL_FILES if model_files is None else model_files
    return [_coerce_spec(item) for item in items]


def _normalize_remote_path(value: str) -> str:
    value = str(value).strip()
    if not value:
        return ""
    if "://" in value:
        parsed = urllib.parse.urlparse(value)
        path = parsed.path
        marker = f"/resolve/{MODEL_REVISION}/"
        if marker in path:
            path = path.split(marker, 1)[1]
        else:
            parts = path.split("/")
            if "resolve" in parts:
                idx = parts.index("resolve")
                if len(parts) > idx + 2:
                    path = "/".join(parts[idx + 2 :])
        value = path
    return value.lstrip("/")


def _manifest_file_entries(data: Any) -> list[dict[str, Any]]:
    entries: list[dict[str, Any]] = []
    if isinstance(data, list):
        return [entry for entry in data if isinstance(entry, dict)]
    if not isinstance(data, dict):
        return entries

    for key in ("files", "models", "weights", "assets"):
        value = data.get(key)
        if isinstance(value, list):
            return [entry for entry in value if isinstance(entry, dict)]
        if isinstance(value, dict):
            for name, entry in value.items():
                if isinstance(entry, dict):
                    item = dict(entry)
                    item.setdefault("file", name)
                    entries.append(item)
                elif isinstance(entry, int) and not isinstance(entry, bool):
                    entries.append({"file": name, "size": entry})
            return entries

    for key, value in data.items():
        if isinstance(value, dict) and any(
            field in value for field in ("size", "url", "remote", "path", "sha256")
        ):
            item = dict(value)
            item.setdefault("file", key)
            entries.append(item)
        elif isinstance(value, int) and not isinstance(value, bool) and key != "revision":
            entries.append({"file": key, "size": value})
    return entries


def cross_check_manifest(
    directory: Path, model_files: Iterable[Any] | None = None
) -> list[str]:
    """Compare an optional manifest.json against the pinned model table."""
    specs = _coerce_specs(model_files)
    manifest_path = Path(directory) / "manifest.json"
    if not manifest_path.is_file():
        return []

    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return [f"could not read manifest.json in {directory}: {exc}"]

    issues: list[str] = []
    if isinstance(data, dict):
        revision = data.get("revision")
        if revision and str(revision) != MODEL_REVISION:
            issues.append(
                f"manifest.json revision {revision!r} does not match pinned {MODEL_REVISION}"
            )

    entries = _manifest_file_entries(data)
    if not entries:
        issues.append(
            f"manifest.json in {directory} contains no recognizable model file entries"
        )
        return issues

    expected = {spec.local: spec for spec in specs}
    seen: set[str] = set()
    for entry in entries:
        raw_file = (
            entry.get("file")
            or entry.get("local")
            or entry.get("name")
            or entry.get("filename")
        )
        remote_value = (
            entry.get("url") or entry.get("remote") or entry.get("path") or ""
        )
        if not raw_file and remote_value:
            raw_file = Path(str(remote_value)).name
        if not raw_file:
            issues.append(f"manifest.json contains an entry without a file name: {entry!r}")
            continue
        local = Path(str(raw_file)).name
        if local in seen:
            issues.append(f"manifest.json lists duplicate file: {local}")
            continue
        seen.add(local)

        spec = expected.get(local)
        if spec is None:
            issues.append(f"manifest.json lists unexpected file: {local}")
            continue

        if entry.get("size") is not None:
            try:
                manifest_size = int(entry["size"])
            except (TypeError, ValueError):
                issues.append(
                    f"manifest.json has invalid size for {local}: {entry.get('size')!r}"
                )
            else:
                if manifest_size != spec.size:
                    issues.append(
                        f"manifest.json size for {local} is {manifest_size}, "
                        f"expected {spec.size}"
                    )

        manifest_sha = entry.get("sha256") or entry.get("hash")
        if manifest_sha is not None and str(manifest_sha).lower() != spec.sha256.lower():
            issues.append(
                f"manifest.json sha256 for {local} is {manifest_sha!r}, "
                f"expected {spec.sha256!r}"
            )

        if remote_value:
            manifest_remote = _normalize_remote_path(str(remote_value))
            if manifest_remote and manifest_remote != spec.remote:
                issues.append(
                    f"manifest.json remote path for {local} is {manifest_remote!r}, "
                    f"expected {spec.remote!r}"
                )

    for local in expected:
        if local not in seen:
            issues.append(f"manifest.json is missing expected file: {local}")
    return issues


def sha256_file(path: Path) -> str:
    """Compute the lowercase hex SHA-256 digest of a file."""
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        while True:
            chunk = handle.read(CHUNK_SIZE)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def file_matches(path: Path, spec: ModelFileSpec, check_sha256: bool = True) -> bool:
    """Return True when *path* exists and matches the expected size/SHA-256."""
    try:
        if not path.is_file():
            return False
        if path.stat().st_size != spec.size:
            return False
        if not check_sha256:
            return True
        return sha256_file(path).lower() == spec.sha256.lower()
    except OSError:
        return False


def _file_issue(
    path: Path, spec: ModelFileSpec, check_sha256: bool = True
) -> str | None:
    if not path.is_file():
        return (
            f"missing file {spec.local} at {path} "
            f"(expected {spec.size} bytes)"
        )
    try:
        actual_size = path.stat().st_size
    except OSError as exc:
        return f"could not stat {path}: {exc}"
    if actual_size != spec.size:
        return (
            f"size mismatch for {spec.local} at {path}: "
            f"got {actual_size} bytes, expected {spec.size} bytes"
        )
    if check_sha256:
        try:
            actual_hash = sha256_file(path)
        except OSError as exc:
            return f"could not hash {path}: {exc}"
        if actual_hash.lower() != spec.sha256.lower():
            return (
                f"SHA-256 mismatch for {spec.local} at {path}: "
                f"got {actual_hash}, expected {spec.sha256}"
            )
    return None


def verify_directory(
    directory: Path,
    model_files: Iterable[Any] | None = None,
    check_sha256: bool = False,
) -> list[str]:
    """Return diagnostic strings for missing, size-mismatched, or bad-hash files."""
    directory = Path(directory)
    specs = _coerce_specs(model_files)
    issues: list[str] = []
    if not directory.is_dir():
        return [f"model directory does not exist: {directory}"]

    for spec in specs:
        issue = _file_issue(directory / spec.local, spec, check_sha256)
        if issue:
            issues.append(issue)

    issues.extend(cross_check_manifest(directory, specs))
    return issues


def _stream_download(
    url: str,
    part_path: Path,
    expected_size: int,
    expected_sha256: str,
) -> None:
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    response = None
    try:
        try:
            response = urllib.request.urlopen(request, timeout=DOWNLOAD_TIMEOUT_SECONDS)
        except TypeError:
            response = urllib.request.urlopen(request)
        headers = getattr(response, "headers", None)
        content_type = ""
        if headers is not None:
            try:
                content_type = str(headers.get("Content-Type") or "").lower()
            except Exception:
                content_type = ""
        if "text/html" in content_type:
            raise RuntimeError(f"HuggingFace returned an HTML page instead of {url}")

        digest = hashlib.sha256()
        written = 0
        with open(part_path, "wb") as handle:
            while True:
                chunk = response.read(CHUNK_SIZE)
                if not chunk:
                    break
                handle.write(chunk)
                digest.update(chunk)
                written += len(chunk)
    finally:
        close = getattr(response, "close", None)
        if callable(close):
            try:
                close()
            except Exception:
                pass

    actual_size = part_path.stat().st_size
    if written != expected_size or actual_size != expected_size:
        raise RuntimeError(
            f"download size mismatch for {url}: streamed {written} bytes, "
            f"wrote {actual_size} bytes, expected {expected_size} bytes"
        )

    actual_sha256 = digest.hexdigest()
    if actual_sha256.lower() != expected_sha256.lower():
        raise RuntimeError(
            f"download SHA-256 mismatch for {url}: "
            f"got {actual_sha256}, expected {expected_sha256}"
        )


def download_file(
    url: str,
    target: Path,
    expected_size: int,
    expected_sha256: str,
    retries: int = MAX_RETRIES,
) -> None:
    """Download to a ``.part`` file with exponential backoff, then rename."""
    target = Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    part_path = target.with_name(target.name + ".part")
    attempts = max(1, retries + 1)
    last_error: Exception | None = None

    for attempt in range(attempts):
        try:
            try:
                part_path.unlink()
            except FileNotFoundError:
                pass
            _stream_download(url, part_path, expected_size, expected_sha256)
            os.replace(part_path, target)
            return
        except Exception as exc:
            last_error = exc
            try:
                part_path.unlink()
            except OSError:
                pass
            if attempt + 1 >= attempts:
                break
            delay = RETRY_BACKOFF_BASE_SECONDS * (2 ** attempt)
            print(
                f"[embeddinggemma] Attempt {attempt + 1}/{attempts} failed for "
                f"{target.name}: {exc}; retrying in {delay:g}s..."
            )
            time.sleep(delay)

    raise RuntimeError(
        f"Failed to download {url} after {attempts} attempts: {last_error}"
    )


def _copy_atomic(
    source: Path,
    destination: Path,
    expected_size: int,
    expected_sha256: str,
) -> None:
    destination = Path(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    temp_destination = destination.with_name(destination.name + ".part")
    try:
        try:
            temp_destination.unlink()
        except FileNotFoundError:
            pass
        shutil.copyfile(source, temp_destination)
        actual_size = temp_destination.stat().st_size
        if actual_size != expected_size:
            raise RuntimeError(
                f"copied {actual_size} bytes to {temp_destination}, "
                f"expected {expected_size}"
            )
        actual_sha256 = sha256_file(temp_destination)
        if actual_sha256.lower() != expected_sha256.lower():
            raise RuntimeError(
                f"copied SHA-256 mismatch for {temp_destination}: "
                f"got {actual_sha256}, expected {expected_sha256}"
            )
        os.replace(temp_destination, destination)
    finally:
        if temp_destination.exists():
            try:
                temp_destination.unlink()
            except OSError:
                pass


def stage_model_files(
    cache_dir: Path,
    dest_dir: Path,
    model_files: Iterable[Any] | None = None,
) -> list[str]:
    """Download missing/mismatched files into cache and copy them to dest."""
    specs = _coerce_specs(model_files)
    cache_dir = Path(cache_dir)
    dest_dir = Path(dest_dir)

    manifest_issues = cross_check_manifest(dest_dir, specs)
    if manifest_issues:
        return manifest_issues

    cache_dir.mkdir(parents=True, exist_ok=True)
    dest_dir.mkdir(parents=True, exist_ok=True)

    for spec in specs:
        destination = dest_dir / spec.local
        if file_matches(destination, spec, check_sha256=True):
            print(f"[embeddinggemma] Already staged: {spec.local}")
            continue

        cached = cache_dir / spec.local
        if file_matches(cached, spec, check_sha256=True):
            print(f"[embeddinggemma] Cache hit: {spec.local}")
        else:
            try:
                if cached.exists():
                    cached.unlink()
            except OSError:
                pass
            url = MODEL_BASE_URL + urllib.parse.quote(spec.remote)
            print(
                f"[embeddinggemma] Downloading {spec.local} "
                f"({spec.size} bytes) from {MODEL_REPO}@{MODEL_REVISION[:12]}..."
            )
            download_file(url, cached, spec.size, spec.sha256)
            cached_issue = _file_issue(cached, spec, check_sha256=True)
            if cached_issue:
                return [
                    f"cached file {cached} failed verification for {spec.local}: "
                    f"{cached_issue}"
                ]

        _copy_atomic(cached, destination, spec.size, spec.sha256)

    return verify_directory(dest_dir, specs, check_sha256=True)


def _default_dest() -> Path:
    return (
        Path(__file__).resolve().parent.parent
        / "src-tauri"
        / "resources"
        / "models"
        / "embeddinggemma"
    )


def _default_cache_dir() -> Path:
    return Path.home() / ".cache" / "prism" / "embeddinggemma"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Stage or verify pinned EmbeddingGemma 300M ONNX model files "
            "(exact size + SHA-256)."
        )
    )
    parser.add_argument(
        "--cache-dir",
        type=Path,
        default=None,
        help="Download cache directory (default: ~/.cache/prism/embeddinggemma)",
    )
    parser.add_argument(
        "--dest",
        type=Path,
        default=None,
        help=(
            "Destination model directory "
            "(default: src-tauri/resources/models/embeddinggemma)"
        ),
    )
    parser.add_argument(
        "--verify",
        type=Path,
        metavar="DIR",
        default=None,
        help="Verify all 3 expected model files in DIR without downloading",
    )
    parser.add_argument(
        "--check-sha256",
        action="store_true",
        help=(
            "Also verify SHA-256 digests when used with --verify "
            "(staging always verifies SHA-256)"
        ),
    )
    args = parser.parse_args(argv)

    if args.verify is not None:
        directory = Path(args.verify)
        specs = _coerce_specs()
        issues = verify_directory(directory, specs, check_sha256=args.check_sha256)
        if issues:
            print(
                f"ERROR: EmbeddingGemma verification failed for {directory}:",
                file=sys.stderr,
            )
            for issue in issues:
                print(f"  - {issue}", file=sys.stderr)
            return 1
        mode = "size + SHA-256" if args.check_sha256 else "size"
        print(
            f"EmbeddingGemma verified ({mode}): {len(specs)} files in {directory}"
        )
        return 0

    cache_dir = (
        Path(args.cache_dir) if args.cache_dir is not None else _default_cache_dir()
    )
    dest_dir = Path(args.dest) if args.dest is not None else _default_dest()
    try:
        issues = stage_model_files(cache_dir, dest_dir, _coerce_specs())
    except Exception as exc:
        print(f"ERROR: EmbeddingGemma staging failed: {exc}", file=sys.stderr)
        return 1

    if issues:
        print(
            f"ERROR: EmbeddingGemma staging verification failed for {dest_dir}:",
            file=sys.stderr,
        )
        for issue in issues:
            print(f"  - {issue}", file=sys.stderr)
        return 1

    print(
        f"[embeddinggemma] Staged and verified {len(_coerce_specs())} files "
        f"(size + SHA-256) in {dest_dir}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
