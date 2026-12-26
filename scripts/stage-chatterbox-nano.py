#!/usr/bin/env python3
"""Stage or verify the bundled Chatterbox-Nano ONNX model files.

Downloads the exact 10 weight/tokenizer files pinned to
``Masterx/chatterbox-nano-ONNX`` revision
``dd54e272a5706eebebcd781d69cfb47463441218`` into a cache directory and
copies them into ``src-tauri/resources/models/chatterbox-nano`` before a
Tauri build. Uses only the Python standard library so it runs immediately
after ``actions/setup-python@v5`` on both Windows and macOS runners.

Usage:
    python scripts/stage-chatterbox-nano.py
    python scripts/stage-chatterbox-nano.py --cache-dir <dir> --dest <dir>
    python scripts/stage-chatterbox-nano.py --verify <dir>
"""

from __future__ import annotations

import argparse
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

MODEL_REPO = "Masterx/chatterbox-nano-ONNX"
MODEL_REVISION = "dd54e272a5706eebebcd781d69cfb47463441218"
MODEL_BASE_URL = f"https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}/"
CHUNK_SIZE = 256 * 1024
MAX_RETRIES = 4
RETRY_BACKOFF_BASE_SECONDS = 1.0
DOWNLOAD_TIMEOUT_SECONDS = 300
USER_AGENT = "Prism-Chatterbox-Nano-Stager/1.0"


@dataclass(frozen=True)
class ModelFileSpec:
    local: str
    remote: str
    size: int


# Keep this table in sync with src-tauri/src/study/podcast_tts.rs and any
# chatterbox-nano manifest.json. A manifest, when present, is cross-checked
# against these pinned values.
MODEL_FILES: list[ModelFileSpec] = [
    ModelFileSpec("embed_tokens_q4.onnx", "onnx/embed_tokens_q4.onnx", 3197),
    ModelFileSpec("embed_tokens_q4.onnx_data", "onnx/embed_tokens_q4.onnx_data", 27964788),
    ModelFileSpec("speech_encoder_q4.onnx", "onnx/speech_encoder_q4.onnx", 1105930),
    ModelFileSpec("speech_encoder_q4.onnx_data", "onnx/speech_encoder_q4.onnx_data", 130857924),
    ModelFileSpec("language_model_q4.onnx", "onnx/language_model_q4.onnx", 108402),
    ModelFileSpec("language_model_q4.onnx_data", "onnx/language_model_q4.onnx_data", 83330000),
    ModelFileSpec(
        "conditional_decoder_q4f16.onnx",
        "onnx/conditional_decoder_q4f16.onnx",
        2394210,
    ),
    ModelFileSpec(
        "conditional_decoder_q4f16.onnx_data",
        "onnx/conditional_decoder_q4f16.onnx_data",
        162996136,
    ),
    ModelFileSpec("tokenizer.json", "tokenizer.json", 3562272),
    ModelFileSpec("tokenizer_config.json", "tokenizer_config.json", 414),
]


def _coerce_spec(item: Any) -> ModelFileSpec:
    if isinstance(item, ModelFileSpec):
        return item
    if isinstance(item, dict):
        local = item.get("local") or item.get("file") or item.get("name")
        remote = item.get("remote") or item.get("url") or item.get("path") or local
        size = item.get("size")
        if local is None or size is None:
            raise ValueError(f"Invalid model file spec: {item!r}")
        return ModelFileSpec(str(local), str(remote), int(size))
    if isinstance(item, (tuple, list)) and len(item) == 3:
        return ModelFileSpec(str(item[0]), str(item[1]), int(item[2]))
    return ModelFileSpec(str(item.local), str(item.remote), int(item.size))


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
            field in value for field in ("size", "url", "remote", "path")
        ):
            item = dict(value)
            item.setdefault("file", key)
            entries.append(item)
        elif isinstance(value, int) and not isinstance(value, bool) and key != "revision":
            entries.append({"file": key, "size": value})
    return entries


def cross_check_manifest(directory: Path, model_files: Iterable[Any] | None = None) -> list[str]:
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
        remote_value = entry.get("url") or entry.get("remote") or entry.get("path") or ""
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


def verify_directory(directory: Path, model_files: Iterable[Any] | None = None) -> list[str]:
    """Return diagnostic strings for missing or size-mismatched model files."""
    directory = Path(directory)
    specs = _coerce_specs(model_files)
    issues: list[str] = []
    if not directory.is_dir():
        return [f"model directory does not exist: {directory}"]

    for spec in specs:
        path = directory / spec.local
        if not path.is_file():
            issues.append(
                f"missing file {spec.local} in {directory} (expected {spec.size} bytes)"
            )
            continue
        actual_size = path.stat().st_size
        if actual_size != spec.size:
            issues.append(
                f"size mismatch for {spec.local} in {directory}: "
                f"got {actual_size} bytes, expected {spec.size} bytes"
            )

    issues.extend(cross_check_manifest(directory, specs))
    return issues


def _stream_download(url: str, part_path: Path, expected_size: int) -> None:
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    try:
        response = urllib.request.urlopen(request, timeout=DOWNLOAD_TIMEOUT_SECONDS)
    except TypeError:
        response = urllib.request.urlopen(request)
    try:
        headers = getattr(response, "headers", None)
        content_type = ""
        if headers is not None:
            try:
                content_type = str(headers.get("Content-Type") or "").lower()
            except Exception:
                content_type = ""
        if "text/html" in content_type:
            raise RuntimeError(f"HuggingFace returned an HTML page instead of {url}")

        written = 0
        with open(part_path, "wb") as handle:
            while True:
                chunk = response.read(CHUNK_SIZE)
                if not chunk:
                    break
                handle.write(chunk)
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


def download_file(
    url: str,
    target: Path,
    expected_size: int,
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
            _stream_download(url, part_path, expected_size)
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
                f"[chatterbox-nano] Attempt {attempt + 1}/{attempts} failed for "
                f"{target.name}: {exc}; retrying in {delay:g}s..."
            )
            time.sleep(delay)

    raise RuntimeError(
        f"Failed to download {url} after {attempts} attempts: {last_error}"
    )


def _copy_atomic(source: Path, destination: Path, expected_size: int) -> None:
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
                f"copied {actual_size} bytes to {temp_destination}, expected {expected_size}"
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
        if destination.is_file() and destination.stat().st_size == spec.size:
            print(f"[chatterbox-nano] Already staged: {spec.local}")
            continue

        cached = cache_dir / spec.local
        cached_ok = cached.is_file() and cached.stat().st_size == spec.size
        if not cached_ok:
            try:
                if cached.exists():
                    cached.unlink()
            except OSError:
                pass
            url = MODEL_BASE_URL + urllib.parse.quote(spec.remote)
            print(
                f"[chatterbox-nano] Downloading {spec.local} "
                f"({spec.size} bytes) from {MODEL_REPO}@{MODEL_REVISION[:12]}..."
            )
            download_file(url, cached, spec.size)
        else:
            print(f"[chatterbox-nano] Cache hit: {spec.local}")

        if not cached.is_file() or cached.stat().st_size != spec.size:
            return [
                f"cached file {cached} failed size verification for {spec.local}"
            ]

        _copy_atomic(cached, destination, spec.size)

    return verify_directory(dest_dir, specs)


def _default_dest() -> Path:
    return (
        Path(__file__).resolve().parent.parent
        / "src-tauri"
        / "resources"
        / "models"
        / "chatterbox-nano"
    )


def _default_cache_dir() -> Path:
    return Path.home() / ".cache" / "prism" / "chatterbox-nano"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Stage or verify pinned Chatterbox-Nano ONNX model files."
    )
    parser.add_argument(
        "--cache-dir",
        type=Path,
        default=None,
        help="Download cache directory (default: ~/.cache/prism/chatterbox-nano)",
    )
    parser.add_argument(
        "--dest",
        type=Path,
        default=None,
        help="Destination model directory (default: src-tauri/resources/models/chatterbox-nano)",
    )
    parser.add_argument(
        "--verify",
        type=Path,
        metavar="DIR",
        default=None,
        help="Verify all 10 expected model files in DIR without downloading",
    )
    args = parser.parse_args(argv)

    if args.verify is not None:
        directory = Path(args.verify)
        specs = _coerce_specs()
        issues = verify_directory(directory, specs)
        if issues:
            print(
                f"ERROR: Chatterbox-Nano verification failed for {directory}:",
                file=sys.stderr,
            )
            for issue in issues:
                print(f"  - {issue}", file=sys.stderr)
            return 1
        print(f"Chatterbox-Nano verified: {len(specs)} files in {directory}")
        return 0

    cache_dir = Path(args.cache_dir) if args.cache_dir is not None else _default_cache_dir()
    dest_dir = Path(args.dest) if args.dest is not None else _default_dest()
    try:
        issues = stage_model_files(cache_dir, dest_dir, _coerce_specs())
    except Exception as exc:
        print(f"ERROR: Chatterbox-Nano staging failed: {exc}", file=sys.stderr)
        return 1

    if issues:
        print(
            f"ERROR: Chatterbox-Nano staging verification failed for {dest_dir}:",
            file=sys.stderr,
        )
        for issue in issues:
            print(f"  - {issue}", file=sys.stderr)
        return 1

    print(
        f"[chatterbox-nano] Staged and verified {len(_coerce_specs())} files in {dest_dir}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
