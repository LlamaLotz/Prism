from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from extractor_test_utils import load_stage_module


EXPECTED_PINNED_MODEL_FILES = {
    "embed_tokens_q4.onnx": ("onnx/embed_tokens_q4.onnx", 3197),
    "embed_tokens_q4.onnx_data": ("onnx/embed_tokens_q4.onnx_data", 27964788),
    "speech_encoder_q4.onnx": ("onnx/speech_encoder_q4.onnx", 1105930),
    "speech_encoder_q4.onnx_data": ("onnx/speech_encoder_q4.onnx_data", 130857924),
    "language_model_q4.onnx": ("onnx/language_model_q4.onnx", 108402),
    "language_model_q4.onnx_data": ("onnx/language_model_q4.onnx_data", 83330000),
    "conditional_decoder_q4f16.onnx": (
        "onnx/conditional_decoder_q4f16.onnx",
        2394210,
    ),
    "conditional_decoder_q4f16.onnx_data": (
        "onnx/conditional_decoder_q4f16.onnx_data",
        162996136,
    ),
    "tokenizer.json": ("tokenizer.json", 3562272),
    "tokenizer_config.json": ("tokenizer_config.json", 414),
}


class StageChatterboxNanoTests(unittest.TestCase):
    def setUp(self):
        self.module = load_stage_module()
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.model_dir = self.root / "models"
        self.model_dir.mkdir()
        self.pinned_revision = "dd54e272a5706eebebcd781d69cfb47463441218"
        self.specs = [
            self.module.ModelFileSpec("embed.onnx", "onnx/embed.onnx", 4),
            self.module.ModelFileSpec("tokenizer.json", "tokenizer.json", 3),
        ]

    def _write_specs(self, sizes=None):
        sizes = sizes or {}
        for spec in self.specs:
            size = sizes.get(spec.local, spec.size)
            (self.model_dir / spec.local).write_bytes(b"x" * size)

    def test_hardcoded_model_table_matches_pinned_brief(self):
        self.assertEqual(self.module.MODEL_REPO, "Masterx/chatterbox-nano-ONNX")
        self.assertEqual(self.module.MODEL_REVISION, self.pinned_revision)
        actual = {
            spec.local: (spec.remote, spec.size) for spec in self.module.MODEL_FILES
        }
        self.assertEqual(len(self.module.MODEL_FILES), 10)
        self.assertEqual(actual, EXPECTED_PINNED_MODEL_FILES)

    def test_verify_detects_missing_files(self):
        # Only one of the two mocked files exists.
        (self.model_dir / "embed.onnx").write_bytes(b"x" * 4)
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            issues = self.module.verify_directory(self.model_dir)
            self.assertTrue(
                any("missing file tokenizer.json" in issue for issue in issues),
                issues,
            )
            self.assertNotEqual(
                self.module.main(["--verify", str(self.model_dir)]), 0
            )

    def test_verify_detects_size_mismatch(self):
        self._write_specs({"embed.onnx": 2})
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            issues = self.module.verify_directory(self.model_dir)
            self.assertTrue(
                any(
                    "size mismatch for embed.onnx" in issue and "2 bytes" in issue
                    for issue in issues
                ),
                issues,
            )
            self.assertNotEqual(
                self.module.main(["--verify", str(self.model_dir)]), 0
            )

    def test_verify_succeeds_when_expected_sizes_match(self):
        self._write_specs()
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            self.assertEqual(self.module.verify_directory(self.model_dir), [])
            self.assertEqual(self.module.main(["--verify", str(self.model_dir)]), 0)

    def test_verify_detects_missing_directory(self):
        missing = self.root / "does-not-exist"
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            issues = self.module.verify_directory(missing)
            self.assertTrue(any("does not exist" in issue for issue in issues), issues)
            self.assertNotEqual(self.module.main(["--verify", str(missing)]), 0)

    def test_manifest_cross_check_matches_hardcoded_files(self):
        self._write_specs()
        manifest = {
            "source": "Masterx/chatterbox-nano-ONNX",
            "revision": self.pinned_revision,
            "baseUrl": (
                "https://huggingface.co/Masterx/chatterbox-nano-ONNX/resolve/"
                f"{self.pinned_revision}/"
            ),
            "files": [
                {"file": "embed.onnx", "url": "onnx/embed.onnx", "size": 4},
                {
                    "file": "tokenizer.json",
                    "url": (
                        "https://huggingface.co/Masterx/chatterbox-nano-ONNX/resolve/"
                        f"{self.pinned_revision}/tokenizer.json"
                    ),
                    "size": 3,
                },
            ],
        }
        (self.model_dir / "manifest.json").write_text(
            json.dumps(manifest), encoding="utf-8"
        )
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            self.assertEqual(self.module.verify_directory(self.model_dir), [])

        manifest["files"][0]["size"] = 999
        (self.model_dir / "manifest.json").write_text(
            json.dumps(manifest), encoding="utf-8"
        )
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            issues = self.module.verify_directory(self.model_dir)
            self.assertTrue(
                any(
                    "manifest.json size for embed.onnx is 999" in issue
                    for issue in issues
                ),
                issues,
            )

    def test_download_streams_chunks_retries_and_atomically_renames(self):
        target = self.root / "cache" / "embed.onnx"
        attempts = {"count": 0}

        class FakeHttpResponse:
            headers = {"Content-Type": "application/octet-stream"}

            def __init__(self, payload):
                self._payload = payload
                self._offset = 0

            def read(self, size=-1):
                if self._offset >= len(self._payload):
                    return b""
                end = (
                    self._offset + size
                    if size is not None and size > 0
                    else len(self._payload)
                )
                chunk = self._payload[self._offset : end]
                self._offset = end
                return chunk

            def close(self):
                pass

        def fake_urlopen(request, timeout=None):
            attempts["count"] += 1
            if attempts["count"] < 3:
                return FakeHttpResponse(b"xx")  # size mismatch triggers retry
            return FakeHttpResponse(b"abcd")

        with mock.patch.object(
            self.module.urllib.request, "urlopen", side_effect=fake_urlopen
        ), mock.patch.object(self.module.time, "sleep") as sleep:
            self.module.download_file(
                "https://example.invalid/embed.onnx", target, expected_size=4
            )

        self.assertEqual(attempts["count"], 3)
        self.assertEqual(sleep.call_count, 2)
        self.assertEqual(target.read_bytes(), b"abcd")
        self.assertFalse((target.parent / "embed.onnx.part").exists())

    def test_staging_copies_from_cache_and_verifies_dest(self):
        cache_dir = self.root / "cache"
        dest_dir = self.root / "dest"
        cache_dir.mkdir()
        for spec in self.specs:
            (cache_dir / spec.local).write_bytes(b"y" * spec.size)
        with mock.patch.object(self.module, "MODEL_FILES", self.specs):
            issues = self.module.stage_model_files(cache_dir, dest_dir)
            self.assertEqual(issues, [])
            self.assertEqual(
                self.module.main(
                    [
                        "--cache-dir",
                        str(cache_dir),
                        "--dest",
                        str(dest_dir),
                    ]
                ),
                0,
            )
        for spec in self.specs:
            self.assertEqual((dest_dir / spec.local).stat().st_size, spec.size)


if __name__ == "__main__":
    unittest.main()
