#!/usr/bin/env python3
"""Verify staged and bundled Prism desktop model, runtime, and installer files.

Supports macOS ``Prism.app`` bundles and Windows Tauri v2 release outputs
(``src-tauri`` staged resources plus ``bundle/nsis/*.exe`` and
``bundle/msi/*.msi`` installers). Uses only the Python standard library.

Usage:
    python scripts/verify-bundle.py --platform macos --root /path/to/Prism.app
    python scripts/verify-bundle.py --platform windows --root src-tauri/target/release --src-tauri src-tauri --require-installers
    python scripts/verify-bundle.py --self-test
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import dataclass
from io import StringIO
from pathlib import Path
from typing import Any, Iterable, Sequence

MIN_RUNTIME_BYTES = 1_000_000
MACHO_MAGICS = frozenset(
    {
        b"\xcf\xfa\xed\xfe",  # MH_MAGIC_64 (little-endian)
        b"\xfe\xed\xfa\xcf",  # MH_CIGAM_64 (big-endian)
        b"\xca\xfe\xba\xbe",  # FAT_MAGIC (universal)
        b"\xbe\xba\xfe\xca",  # FAT_CIGAM (universal)
    }
)
TAURI_MODEL_RESOURCES = (
    "resources/models/chatterbox-nano",
    "resources/models/embeddinggemma",
)


@dataclass(frozen=True)
class ModelFileExpectation:
    name: str
    size: int


@dataclass
class VerifiedRow:
    component: str
    status: str
    path: str


# Keep these tables in sync with scripts/stage-chatterbox-nano.py and
# scripts/stage-embeddinggemma.py.
CHATTERBOX_NANO_FILES: tuple[ModelFileExpectation, ...] = (
    ModelFileExpectation("embed_tokens_q4.onnx", 3197),
    ModelFileExpectation("embed_tokens_q4.onnx_data", 27964788),
    ModelFileExpectation("speech_encoder_q4.onnx", 1105930),
    ModelFileExpectation("speech_encoder_q4.onnx_data", 130857924),
    ModelFileExpectation("language_model_q4.onnx", 108402),
    ModelFileExpectation("language_model_q4.onnx_data", 83330000),
    ModelFileExpectation("conditional_decoder_q4f16.onnx", 2394210),
    ModelFileExpectation("conditional_decoder_q4f16.onnx_data", 162996136),
    ModelFileExpectation("tokenizer.json", 3562272),
    ModelFileExpectation("tokenizer_config.json", 414),
)

EMBEDDINGGEMMA_FILES: tuple[ModelFileExpectation, ...] = (
    ModelFileExpectation("model_quantized.onnx", 567874),
    ModelFileExpectation("model_quantized.onnx_data", 308890624),
    ModelFileExpectation("tokenizer.json", 20323312),
)

REQUIRED_NSIS_NAMES: tuple[str, ...] = tuple(
    dict.fromkeys(
        [item.name for item in CHATTERBOX_NANO_FILES]
        + [item.name for item in EMBEDDINGGEMMA_FILES]
        + ["onnxruntime.dll", "master_extractor.py"]
    )
)


def _first_existing_file(candidates: Sequence[Path]) -> Path | None:
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


def _first_existing_dir(candidates: Sequence[Path]) -> Path | None:
    for candidate in candidates:
        if candidate.is_dir():
            return candidate
    return None


def _format_mb(size_bytes: int) -> str:
    return f"{size_bytes / (1024 * 1024):.2f} MB"


def _verify_model_dir(
    label: str,
    candidates: Sequence[Path],
    expected_files: Iterable[ModelFileExpectation],
    issues: list[str],
) -> tuple[VerifiedRow | None, int]:
    files = tuple(expected_files)
    directory = _first_existing_dir(candidates)
    if directory is None:
        tried = " or ".join(str(candidate) for candidate in candidates)
        issues.append(f"{label} directory missing (checked {tried})")
        return None, 0

    dir_issues: list[str] = []
    for expectation in files:
        path = directory / expectation.name
        if not path.is_file():
            dir_issues.append(
                f"{label}: missing file {expectation.name} in {directory} "
                f"(expected {expectation.size} bytes)"
            )
            continue
        actual_size = path.stat().st_size
        if actual_size != expectation.size:
            dir_issues.append(
                f"{label}: size mismatch for {expectation.name} in {directory}: "
                f"got {actual_size} bytes, expected {expectation.size} bytes"
            )

    if dir_issues:
        issues.extend(dir_issues)
        return None, 0

    total_bytes = sum(item.size for item in files)
    row = VerifiedRow(
        label,
        f"OK ({len(files)} files, {_format_mb(total_bytes)})",
        str(directory),
    )
    return row, total_bytes


def _verify_extractor(
    label: str,
    candidates: Sequence[Path],
    issues: list[str],
    rows: list[VerifiedRow],
) -> None:
    path = _first_existing_file(candidates)
    if path is None:
        tried = " or ".join(str(candidate) for candidate in candidates)
        issues.append(f"{label} missing (checked {tried})")
        return
    size = path.stat().st_size
    if size <= 0:
        issues.append(f"{label} is empty: {path}")
        return
    rows.append(VerifiedRow(label, f"OK ({size} bytes)", str(path)))


def _verify_licenses(
    label: str,
    candidates: Sequence[Path],
    issues: list[str],
    rows: list[VerifiedRow],
) -> None:
    directory = _first_existing_dir(candidates)
    if directory is None:
        tried = " or ".join(str(candidate) for candidate in candidates)
        issues.append(f"{label} directory missing (checked {tried})")
        return
    try:
        entries = list(directory.iterdir())
    except OSError as exc:
        issues.append(f"{label} directory could not be read: {directory}: {exc}")
        return
    if not entries:
        issues.append(f"{label} directory is empty: {directory}")
        return
    rows.append(VerifiedRow(label, f"OK ({len(entries)} entries)", str(directory)))


def _verify_macos_runtime(
    path: Path, issues: list[str], rows: list[VerifiedRow]
) -> None:
    label = "ONNX Runtime (libonnxruntime.dylib)"
    if not path.is_file():
        issues.append(
            f"macOS ONNX Runtime missing: {path} "
            f"(expected > {MIN_RUNTIME_BYTES} bytes)"
        )
        return
    size = path.stat().st_size
    if size <= MIN_RUNTIME_BYTES:
        issues.append(
            f"macOS ONNX Runtime too small: {path}: "
            f"got {size} bytes, expected > {MIN_RUNTIME_BYTES} bytes"
        )
        return
    try:
        with open(path, "rb") as handle:
            magic = handle.read(4)
    except OSError as exc:
        issues.append(f"macOS ONNX Runtime could not be read: {path}: {exc}")
        return
    if magic not in MACHO_MAGICS:
        issues.append(
            f"macOS ONNX Runtime is not a Mach-O binary: {path} "
            f"(unexpected magic {magic!r})"
        )
        return
    rows.append(VerifiedRow(label, f"OK ({size} bytes, Mach-O)", str(path)))


def _verify_windows_runtime(
    candidates: Sequence[Path], issues: list[str], rows: list[VerifiedRow]
) -> None:
    label = "ONNX Runtime (onnxruntime.dll)"
    path = _first_existing_file(candidates)
    if path is None:
        tried = " or ".join(str(candidate) for candidate in candidates)
        issues.append(
            f"Windows ONNX Runtime missing (checked {tried}; "
            f"expected > {MIN_RUNTIME_BYTES} bytes)"
        )
        return
    size = path.stat().st_size
    if size <= MIN_RUNTIME_BYTES:
        issues.append(
            f"Windows ONNX Runtime too small: {path}: "
            f"got {size} bytes, expected > {MIN_RUNTIME_BYTES} bytes"
        )
        return
    rows.append(VerifiedRow(label, f"OK ({size} bytes)", str(path)))


def _normalize_resource_entry(value: str) -> str:
    normalized = value.strip().replace("\\", "/")
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return normalized.rstrip("/")


def _resource_entries(resources: Any) -> set[str]:
    entries: set[str] = set()
    if isinstance(resources, list):
        for item in resources:
            if isinstance(item, str):
                entries.add(_normalize_resource_entry(item))
    elif isinstance(resources, dict):
        for key in resources:
            if isinstance(key, str):
                entries.add(_normalize_resource_entry(key))
    return entries


def _verify_tauri_configs(
    src_tauri: Path,
    issues: list[str],
    rows: list[VerifiedRow],
) -> None:
    required = [_normalize_resource_entry(item) for item in TAURI_MODEL_RESOURCES]
    for config_name in ("tauri.conf.json", "tauri.windows.conf.json"):
        config_path = src_tauri / config_name
        if not config_path.is_file():
            issues.append(f"missing Tauri config: {config_path}")
            continue
        try:
            data = json.loads(config_path.read_text(encoding="utf-8"))
        except Exception as exc:
            issues.append(f"could not parse Tauri config {config_path}: {exc}")
            continue
        bundle = data.get("bundle") if isinstance(data, dict) else None
        resources = bundle.get("resources") if isinstance(bundle, dict) else None
        entries = _resource_entries(resources)
        missing = [resource for resource in required if resource not in entries]
        if missing:
            formatted = ", ".join(f'"{resource}"' for resource in missing)
            issues.append(
                f"{config_name} bundle.resources is missing {formatted} "
                f"({config_path})"
            )
            continue
        rows.append(
            VerifiedRow(
                f"Tauri config ({config_name})",
                "OK (lists chatterbox-nano + embeddinggemma)",
                str(config_path),
            )
        )


def _listing_has_file(listing: str, filename: str) -> bool:
    pattern = re.compile(r"(?:^|[\s/\\])" + re.escape(filename) + r"$")
    return any(pattern.search(line.rstrip()) for line in listing.splitlines())


def _verify_installers(
    root: Path,
    skip_7z: bool,
    issues: list[str],
    rows: list[VerifiedRow],
) -> None:
    nsis_dir = root / "bundle" / "nsis"
    msi_dir = root / "bundle" / "msi"
    nsis_files = sorted(
        path for path in nsis_dir.glob("*.exe") if path.is_file()
    )
    msi_files = sorted(path for path in msi_dir.glob("*.msi") if path.is_file())

    if not nsis_files:
        issues.append(f"missing NSIS installer .exe in {nsis_dir}")

    if not msi_files:
        issues.append(f"missing MSI installer .msi in {msi_dir}")
    else:
        msi = msi_files[0]
        rows.append(
            VerifiedRow("MSI installer", f"OK ({msi.stat().st_size} bytes)", str(msi))
        )

    if not nsis_files:
        return

    exe = nsis_files[0]
    if skip_7z:
        rows.append(
            VerifiedRow(
                "NSIS installer",
                f"OK (7z inspection skipped, {exe.stat().st_size} bytes)",
                str(exe),
            )
        )
        return

    seven_zip = shutil.which("7z")
    if seven_zip is None:
        print(
            "[verify-bundle] 7z not found on PATH; skipping NSIS archive listing "
            f"for {exe}",
            file=sys.stderr,
        )
        rows.append(
            VerifiedRow(
                "NSIS installer",
                f"OK (7z unavailable; listing skipped, {exe.stat().st_size} bytes)",
                str(exe),
            )
        )
        return

    try:
        completed = subprocess.run(
            [seven_zip, "l", str(exe)],
            capture_output=True,
            text=True,
            errors="replace",
            check=False,
        )
    except OSError as exc:
        issues.append(f"failed to run 7z for {exe}: {exc}")
        return

    if completed.returncode != 0:
        output = (completed.stderr or completed.stdout or "").strip()
        issues.append(
            f"7z listing failed for {exe} (exit {completed.returncode}): {output[:400]}"
        )
        return

    listing = completed.stdout or ""
    missing = [
        name for name in REQUIRED_NSIS_NAMES if not _listing_has_file(listing, name)
    ]
    if missing:
        issues.append(
            f"7z listing for {exe} is missing required files: {', '.join(missing)}"
        )
        return

    rows.append(
        VerifiedRow(
            "NSIS installer",
            f"OK (7z verified {len(REQUIRED_NSIS_NAMES)} required filenames, "
            f"{exe.stat().st_size} bytes)",
            str(exe),
        )
    )


def verify_macos(root: Path) -> tuple[list[str], list[VerifiedRow], int]:
    issues: list[str] = []
    rows: list[VerifiedRow] = []
    root = Path(root)
    if not root.is_dir():
        issues.append(f"macOS bundle root does not exist or is not a directory: {root}")
        return issues, rows, 0

    contents = root / "Contents"
    if not contents.is_dir():
        issues.append(f"missing Contents directory in macOS bundle: {contents}")
        return issues, rows, 0

    _verify_macos_runtime(
        contents / "MacOS" / "libonnxruntime.dylib", issues, rows
    )

    resources = contents / "Resources"
    if not resources.is_dir():
        issues.append(f"missing Contents/Resources directory in macOS bundle: {resources}")
        return issues, rows, 0

    _verify_extractor(
        "master_extractor.py",
        [
            resources / "_up_" / "Extractor Final" / "master_extractor.py",
            resources / "Extractor Final" / "master_extractor.py",
        ],
        issues,
        rows,
    )
    _verify_licenses(
        "licenses",
        [resources / "resources" / "licenses", resources / "licenses"],
        issues,
        rows,
    )

    total_model_bytes = 0
    chatterbox_row, chatterbox_bytes = _verify_model_dir(
        "Chatterbox-Nano ONNX",
        [
            resources / "resources" / "models" / "chatterbox-nano",
            resources / "models" / "chatterbox-nano",
        ],
        CHATTERBOX_NANO_FILES,
        issues,
    )
    if chatterbox_row is not None:
        rows.append(chatterbox_row)
        total_model_bytes += chatterbox_bytes

    embedding_row, embedding_bytes = _verify_model_dir(
        "EmbeddingGemma ONNX",
        [
            resources / "resources" / "models" / "embeddinggemma",
            resources / "models" / "embeddinggemma",
        ],
        EMBEDDINGGEMMA_FILES,
        issues,
    )
    if embedding_row is not None:
        rows.append(embedding_row)
        total_model_bytes += embedding_bytes

    return issues, rows, total_model_bytes


def _default_src_tauri(root: Path) -> Path:
    if root.name.lower() == "release" and root.parent.name.lower() == "target":
        return root.parent.parent
    repo_candidate = root.parent.parent
    if (repo_candidate / "tauri.conf.json").is_file():
        return repo_candidate
    return root


def verify_windows(
    root: Path,
    src_tauri: Path | None,
    require_installers: bool,
    skip_7z: bool,
) -> tuple[list[str], list[VerifiedRow], int]:
    issues: list[str] = []
    rows: list[VerifiedRow] = []
    root = Path(root)
    if not root.is_dir():
        issues.append(
            f"Windows release root does not exist or is not a directory: {root}"
        )
        return issues, rows, 0

    resolved_src_tauri = (
        Path(src_tauri) if src_tauri is not None else _default_src_tauri(root)
    )
    if not resolved_src_tauri.is_dir():
        issues.append(
            f"Windows src-tauri directory does not exist or is not a directory: "
            f"{resolved_src_tauri}"
        )
        return issues, rows, 0

    _verify_windows_runtime(
        [
            root / "onnxruntime" / "onnxruntime.dll",
            resolved_src_tauri / "onnxruntime" / "onnxruntime.dll",
        ],
        issues,
        rows,
    )

    extractor_candidates = [
        resolved_src_tauri.parent / "Extractor Final" / "master_extractor.py",
        resolved_src_tauri / "Extractor Final" / "master_extractor.py",
        root.parent.parent / "Extractor Final" / "master_extractor.py",
    ]
    _verify_extractor(
        "master_extractor.py",
        list(dict.fromkeys(extractor_candidates)),
        issues,
        rows,
    )
    _verify_licenses(
        "licenses",
        [
            resolved_src_tauri / "resources" / "licenses",
            root / "resources" / "licenses",
        ],
        issues,
        rows,
    )

    total_model_bytes = 0
    chatterbox_row, chatterbox_bytes = _verify_model_dir(
        "Chatterbox-Nano ONNX",
        [
            resolved_src_tauri / "resources" / "models" / "chatterbox-nano",
            root / "resources" / "models" / "chatterbox-nano",
        ],
        CHATTERBOX_NANO_FILES,
        issues,
    )
    if chatterbox_row is not None:
        rows.append(chatterbox_row)
        total_model_bytes += chatterbox_bytes

    embedding_row, embedding_bytes = _verify_model_dir(
        "EmbeddingGemma ONNX",
        [
            resolved_src_tauri / "resources" / "models" / "embeddinggemma",
            root / "resources" / "models" / "embeddinggemma",
        ],
        EMBEDDINGGEMMA_FILES,
        issues,
    )
    if embedding_row is not None:
        rows.append(embedding_row)
        total_model_bytes += embedding_bytes

    _verify_tauri_configs(resolved_src_tauri, issues, rows)

    if require_installers:
        _verify_installers(root, skip_7z, issues, rows)

    return issues, rows, total_model_bytes


def print_summary(
    platform: str, rows: Sequence[VerifiedRow], total_model_bytes: int
) -> None:
    print(f"Bundle verification passed ({platform})")
    component_width = max(
        [len("Component"), *(len(row.component) for row in rows)]
    )
    status_width = max([len("Status"), *(len(row.status) for row in rows)])
    print(f"{'Component':<{component_width}}  {'Status':<{status_width}}  Path")
    print(f"{'-' * component_width}  {'-' * status_width}  {'-' * 4}")
    for row in rows:
        print(
            f"{row.component:<{component_width}}  "
            f"{row.status:<{status_width}}  {row.path}"
        )
    print()
    print(
        f"Total bundled model size: {_format_mb(total_model_bytes)} "
        f"({total_model_bytes} bytes)"
    )


class VerifyBundleSelfTest(unittest.TestCase):
    """Built-in synthetic bundle scenarios exercised by ``--self-test``."""

    def _run_cli(self, argv: Sequence[str]) -> tuple[int, str, str]:
        stdout = StringIO()
        stderr = StringIO()
        with redirect_stdout(stdout), redirect_stderr(stderr):
            code = main(list(argv))
        return code, stdout.getvalue(), stderr.getvalue()

    def _write_sized(self, path: Path, size: int, header: bytes = b"") -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        with open(path, "wb") as handle:
            if header:
                handle.write(header)
            handle.truncate(size)

    def _build_macos_app(self, base: Path, layout: str) -> Path:
        app = base / "Prism.app"
        contents = app / "Contents"
        macos = contents / "MacOS"
        resources = contents / "Resources"
        macos.mkdir(parents=True, exist_ok=True)
        resources.mkdir(parents=True, exist_ok=True)
        self._write_sized(
            macos / "libonnxruntime.dylib",
            MIN_RUNTIME_BYTES + 4096,
            header=b"\xcf\xfa\xed\xfe",
        )
        if layout == "nested":
            resource_root = resources / "resources"
            self._write_sized(
                resources / "_up_" / "Extractor Final" / "master_extractor.py",
                128,
                header=b"print('extract')\n",
            )
            self._write_sized(
                resource_root / "licenses" / "THIRD-PARTY-NOTICES.md",
                64,
                header=b"licenses\n",
            )
        elif layout == "flat":
            resource_root = resources
            self._write_sized(
                resources / "Extractor Final" / "master_extractor.py",
                128,
                header=b"print('extract')\n",
            )
            self._write_sized(
                resources / "licenses" / "THIRD-PARTY-NOTICES.md",
                64,
                header=b"licenses\n",
            )
        else:
            self.fail(f"unknown macOS test layout: {layout}")

        models = resource_root / "models"
        for expectation in CHATTERBOX_NANO_FILES:
            self._write_sized(
                models / "chatterbox-nano" / expectation.name, expectation.size
            )
        for expectation in EMBEDDINGGEMMA_FILES:
            self._write_sized(
                models / "embeddinggemma" / expectation.name, expectation.size
            )
        return app

    def _build_windows_layout(
        self,
        base: Path,
        omit_embedding_from_windows_conf: bool = False,
        corrupt: tuple[str, ...] = (),
    ) -> tuple[Path, Path]:
        src_tauri = base / "src-tauri"
        root = src_tauri / "target" / "release"
        self._write_sized(
            root / "onnxruntime" / "onnxruntime.dll",
            MIN_RUNTIME_BYTES + 8192,
            header=b"MZ",
        )
        self._write_sized(
            base / "Extractor Final" / "master_extractor.py",
            128,
            header=b"print('extract')\n",
        )
        self._write_sized(
            src_tauri / "resources" / "licenses" / "THIRD-PARTY-NOTICES.md",
            64,
            header=b"licenses\n",
        )
        for expectation in CHATTERBOX_NANO_FILES:
            self._write_sized(
                src_tauri
                / "resources"
                / "models"
                / "chatterbox-nano"
                / expectation.name,
                expectation.size,
            )
        for expectation in EMBEDDINGGEMMA_FILES:
            self._write_sized(
                src_tauri
                / "resources"
                / "models"
                / "embeddinggemma"
                / expectation.name,
                expectation.size,
            )

        resources = [
            "../Extractor Final",
            "onnxruntime/*.dll",
            "resources/models/embeddinggemma.json",
            "resources/models/manifest.json",
            "resources/models/chatterbox-nano",
            "resources/models/embeddinggemma",
            "resources/licenses",
        ]
        windows_resources = list(resources)
        if omit_embedding_from_windows_conf:
            windows_resources.remove("resources/models/embeddinggemma")
        for name, entries in (
            ("tauri.conf.json", resources),
            ("tauri.windows.conf.json", windows_resources),
        ):
            (src_tauri / name).write_text(
                json.dumps({"bundle": {"resources": entries}}, indent=2) + "\n",
                encoding="utf-8",
            )

        nsis_dir = root / "bundle" / "nsis"
        nsis_dir.mkdir(parents=True, exist_ok=True)
        (nsis_dir / "Prism_1.0.0_x64-setup.exe").write_bytes(b"MZ installer stub")
        msi_dir = root / "bundle" / "msi"
        msi_dir.mkdir(parents=True, exist_ok=True)
        (msi_dir / "Prism_1.0.0_x64_en-US.msi").write_bytes(b"MSI installer stub")

        for relative_path in corrupt:
            path = src_tauri / relative_path
            with open(path, "r+b") as handle:
                handle.truncate(path.stat().st_size - 1)
        return root, src_tauri

    def test_macos_valid_layouts(self) -> None:
        for layout in ("nested", "flat"):
            with self.subTest(layout=layout), tempfile.TemporaryDirectory() as tmp:
                app = self._build_macos_app(Path(tmp), layout)
                code, stdout, stderr = self._run_cli(
                    ["--platform", "macos", "--root", str(app)]
                )
                self.assertEqual(code, 0, stderr)
                self.assertIn("Bundle verification passed (macos)", stdout)
                self.assertIn("Chatterbox-Nano ONNX", stdout)
                self.assertIn("EmbeddingGemma ONNX", stdout)
                self.assertIn("Total bundled model size:", stdout)

    def test_macos_missing_file_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app = self._build_macos_app(Path(tmp), "nested")
            target = (
                app
                / "Contents"
                / "Resources"
                / "resources"
                / "models"
                / "embeddinggemma"
                / "tokenizer.json"
            )
            target.unlink()
            code, _, stderr = self._run_cli(
                ["--platform", "macos", "--root", str(app)]
            )
            self.assertEqual(code, 1)
            self.assertIn("tokenizer.json", stderr)
            self.assertIn("missing", stderr)

    def test_macos_corrupted_file_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app = self._build_macos_app(Path(tmp), "flat")
            target = (
                app
                / "Contents"
                / "Resources"
                / "models"
                / "chatterbox-nano"
                / "embed_tokens_q4.onnx"
            )
            with open(target, "r+b") as handle:
                handle.truncate(100)
            code, _, stderr = self._run_cli(
                ["--platform", "macos", "--root", str(app)]
            )
            self.assertEqual(code, 1)
            self.assertIn("embed_tokens_q4.onnx", stderr)
            self.assertIn("size mismatch", stderr)

    def test_windows_valid_layout_with_installers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root, src_tauri = self._build_windows_layout(Path(tmp))
            # Omit --src-tauri to exercise the target/release parent default.
            code, stdout, stderr = self._run_cli(
                [
                    "--platform",
                    "windows",
                    "--root",
                    str(root),
                    "--require-installers",
                    "--skip-7z",
                ]
            )
            self.assertEqual(code, 0, stderr)
            self.assertIn("Bundle verification passed (windows)", stdout)
            self.assertIn("Total bundled model size:", stdout)
            self.assertIn("tauri.conf.json", stdout)
            self.assertIn("tauri.windows.conf.json", stdout)
            self.assertIn("NSIS installer", stdout)
            self.assertIn("MSI installer", stdout)
            self.assertTrue((src_tauri / "tauri.windows.conf.json").is_file())

    def test_windows_missing_embeddinggemma_resource_in_windows_config_fails(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root, src_tauri = self._build_windows_layout(
                Path(tmp), omit_embedding_from_windows_conf=True
            )
            code, _, stderr = self._run_cli(
                [
                    "--platform",
                    "windows",
                    "--root",
                    str(root),
                    "--src-tauri",
                    str(src_tauri),
                    "--require-installers",
                    "--skip-7z",
                ]
            )
            self.assertEqual(code, 1)
            self.assertIn("tauri.windows.conf.json", stderr)
            self.assertIn("resources/models/embeddinggemma", stderr)

    def test_windows_wrong_model_file_size_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root, src_tauri = self._build_windows_layout(
                Path(tmp),
                corrupt=(
                    "resources/models/embeddinggemma/model_quantized.onnx",
                ),
            )
            code, _, stderr = self._run_cli(
                [
                    "--platform",
                    "windows",
                    "--root",
                    str(root),
                    "--src-tauri",
                    str(src_tauri),
                    "--require-installers",
                    "--skip-7z",
                ]
            )
            self.assertEqual(code, 1)
            self.assertIn("model_quantized.onnx", stderr)
            self.assertIn("size mismatch", stderr)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Verify staged and bundled Prism ONNX model weights, extractor, "
            "licenses, ONNX Runtime, and Windows installers."
        )
    )
    parser.add_argument(
        "--platform",
        choices=("macos", "windows"),
        default=None,
        help="Bundle platform to verify",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=None,
        help=(
            "Bundle root: /path/to/Prism.app on macOS or "
            "src-tauri/target/release on Windows"
        ),
    )
    parser.add_argument(
        "--src-tauri",
        type=Path,
        default=None,
        help=(
            "Windows src-tauri directory (default: root.parent.parent when "
            "root ends in target/release)"
        ),
    )
    parser.add_argument(
        "--require-installers",
        action="store_true",
        help="Require NSIS .exe and MSI .msi installers (and inspect the NSIS .exe with 7z when available)",
    )
    parser.add_argument(
        "--skip-7z",
        action="store_true",
        help="Skip 7z listing of the NSIS installer (for synthetic unit tests)",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in unittest scenarios for macOS and Windows layouts",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(
            VerifyBundleSelfTest
        )
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    if args.platform is None or args.root is None:
        parser.error("--platform and --root are required unless --self-test is used")

    if args.platform == "macos":
        issues, rows, total_model_bytes = verify_macos(args.root)
    else:
        issues, rows, total_model_bytes = verify_windows(
            args.root,
            args.src_tauri,
            args.require_installers,
            args.skip_7z,
        )

    if issues:
        print(
            f"Bundle verification failed ({args.platform}) with "
            f"{len(issues)} issue(s):",
            file=sys.stderr,
        )
        for issue in issues:
            print(f"  - {issue}", file=sys.stderr)
        return 1

    print_summary(args.platform, rows, total_model_bytes)
    return 0


if __name__ == "__main__":
    sys.exit(main())
