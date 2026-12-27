"""Unit tests for Round 8 Python extractor AI vision and clean exit handling."""

from __future__ import annotations

import ast
import base64
import contextlib
import io
import json
import os
import socket
import sys
import tempfile
import unittest
import urllib.error
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from extractor_test_utils import EXTRACTOR_PATH, load_extractor_namespace

try:
    from PIL import Image
except Exception:  # pragma: no cover - Pillow is an extractor requirement
    Image = None


TINY_JPEG_B64 = (
    "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYa"
    "HSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgo"
    "KCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgo"
    "KCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wAARCAAMABADASIA"
    "AhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9"
    "AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RF"
    "RkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2"
    "t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAA"
    "AAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKR"
    "obHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0"
    "dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna"
    "4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDnKKKK/TT89P/Z"
)
TINY_PNG_B64 = (
    "iVBORw0KGgoAAAANSUhEUgAAABAAAAAMCAIAAADkharWAAAAGklEQVR4nGMUqbjDQApgIkk1w6gG4sBw"
    "CFYAVVEBgDqelk0AAAAASUVORK5CYII="
)


@contextlib.contextmanager
def vision_config_env(value):
    """Temporarily set (or remove) PRISM_VISION_CONFIG."""
    with mock.patch.dict(os.environ, {}, clear=False):
        if value is None:
            os.environ.pop("PRISM_VISION_CONFIG", None)
        else:
            os.environ["PRISM_VISION_CONFIG"] = value
        yield


class FakeVisionResponse:
    def __init__(self, body):
        self._body = body.encode("utf-8") if isinstance(body, str) else body
        self.closed = False

    def read(self):
        return self._body

    def close(self):
        self.closed = True


class RecordingRequest:
    def __init__(self, url, data=None, headers=None, method=None, **kwargs):
        self.full_url = url
        self.url = url
        self.data = data
        self.headers = dict(headers or {})
        self.method = method
        self.kwargs = kwargs


def make_vision_urllib(responder):
    """Build a fake urllib.request namespace recording requests/timeouts."""
    requests = []
    timeouts = []

    def urlopen(request, *args, **kwargs):
        requests.append(request)
        timeouts.append(kwargs.get("timeout"))
        result = responder(request, len(requests)) if callable(responder) else responder
        if isinstance(result, Exception):
            raise result
        return result

    fake_urllib = SimpleNamespace(
        request=SimpleNamespace(Request=RecordingRequest, urlopen=urlopen)
    )
    return fake_urllib, requests, timeouts


def openai_body(text: str) -> str:
    return json.dumps({"choices": [{"message": {"content": text}}]})


class FakeDoclingDocument:
    def __init__(self, text):
        self._text = text

    def export_to_markdown(self):
        return self._text


class FakeDoclingResult:
    def __init__(self, text):
        self.document = FakeDoclingDocument(text)


class FakeDoclingConverter:
    def __init__(self, responder):
        self._responder = responder
        self.calls = []

    def convert(self, path):
        self.calls.append(path)
        text = (
            self._responder(path, len(self.calls))
            if callable(self._responder)
            else self._responder
        )
        if isinstance(text, Exception):
            raise text
        return FakeDoclingResult(text)


class ExtractorTestBase(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.raw_dir = self.root / "item_raw"
        self.frames_dir = self.root / "frames"
        self.raw_dir.mkdir()
        self.frames_dir.mkdir()
        self.video_path = self.root / "sample.mp4"
        self.video_path.write_bytes(b"fake-video")

    def make_frames(self, count: int, *, payload_b64: str = TINY_JPEG_B64):
        frames = []
        suffix = ".png" if payload_b64 is TINY_PNG_B64 else ".jpg"
        data = base64.b64decode(payload_b64)
        for index in range(1, count + 1):
            frame = self.frames_dir / f"frame-{index:04d}{suffix}"
            frame.write_bytes(data)
            frames.append(frame)
        return frames

    def load_namespace(
        self,
        frames,
        *,
        docling=None,
        urllib_module=None,
        extra=None,
    ):
        overrides = {
            "_extract_video_keyframes": lambda video_path, frames_dir: list(frames),
        }
        if docling is not None:
            overrides["get_docling"] = docling
        if urllib_module is not None:
            overrides["urllib"] = urllib_module
        if extra:
            overrides.update(extra)
        return load_extractor_namespace(**overrides)


class VisionConfigParsingTests(unittest.TestCase):
    def test_loads_snake_case_payload(self):
        ns = load_extractor_namespace()
        payload = {
            "provider": "openai-compatible",
            "base_url": "http://127.0.0.1:8080/v1",
            "model": "qwen3.5",
            "api_key": "sk-local",
            "headers": {"X-Test": "1", "X-Num": 2},
        }
        with vision_config_env(json.dumps(payload)):
            config = ns["_load_vision_config_from_env"]()
        self.assertEqual(
            config,
            {
                "provider": "openai-compatible",
                "base_url": "http://127.0.0.1:8080/v1",
                "model": "qwen3.5",
                "api_key": "sk-local",
                "headers": {"X-Test": "1", "X-Num": "2"},
            },
        )

    def test_loads_camel_case_payload(self):
        ns = load_extractor_namespace()
        payload = {
            "provider": "anthropic",
            "baseUrl": "https://api.anthropic.com",
            "model": "claude-3-5-sonnet",
            "apiKey": "sk-ant",
        }
        with vision_config_env(json.dumps(payload)):
            config = ns["_load_vision_config_from_env"]()
        self.assertEqual(
            config,
            {
                "provider": "anthropic",
                "base_url": "https://api.anthropic.com",
                "model": "claude-3-5-sonnet",
                "api_key": "sk-ant",
                "headers": {},
            },
        )

    def test_defaults_provider_and_accepts_mixed_case_keys(self):
        ns = load_extractor_namespace()
        payload = {
            "baseUrl": "http://localhost:11434/v1",
            "model": "qwen3.5",
            "api_key": "local-key",
        }
        with vision_config_env(json.dumps(payload)):
            config = ns["_load_vision_config_from_env"]()
        self.assertEqual(config["provider"], "openai-compatible")
        self.assertEqual(config["base_url"], "http://localhost:11434/v1")
        self.assertEqual(config["api_key"], "local-key")

    def test_ignores_missing_empty_invalid_and_incomplete_payloads(self):
        ns = load_extractor_namespace()
        load = ns["_load_vision_config_from_env"]
        with vision_config_env(None):
            self.assertIsNone(load())
        for raw in (
            "",
            "   ",
            "{not valid json",
            "[]",
            "null",
            json.dumps({"baseUrl": "", "model": "m"}),
            json.dumps({"baseUrl": "http://localhost:8080/v1"}),
            json.dumps({"model": "qwen3.5"}),
            json.dumps({"base_url": 123, "model": True}),
            json.dumps({"baseUrl": "   ", "model": "m"}),
        ):
            with self.subTest(raw=raw), vision_config_env(raw):
                self.assertIsNone(load())

    def test_invalid_header_values_are_ignored(self):
        ns = load_extractor_namespace()
        payload = {
            "baseUrl": "http://localhost:8080/v1",
            "model": "vision-model",
            "headers": {"X-Good": "ok", "X-None": None, "": "skip"},
        }
        with vision_config_env(json.dumps(payload)):
            config = ns["_load_vision_config_from_env"]()
        self.assertEqual(config["headers"], {"X-Good": "ok"})


class SelectKeyframesTests(unittest.TestCase):
    def test_returns_all_frames_when_at_or_below_cap(self):
        ns = load_extractor_namespace()
        select = ns["_select_keyframes_evenly"]
        frames = [Path(f"frame-{index}.jpg") for index in range(8)]
        self.assertEqual(select(frames), frames)
        self.assertEqual(select(frames[:3]), frames[:3])
        self.assertEqual(select([]), [])

    def test_caps_more_than_eight_frames_evenly_start_to_end(self):
        ns = load_extractor_namespace()
        select = ns["_select_keyframes_evenly"]
        frames = [Path(f"frame-{index:02d}.jpg") for index in range(20)]
        selected = select(frames)
        self.assertEqual(len(selected), 8)
        self.assertEqual(selected[0], frames[0])
        self.assertEqual(selected[-1], frames[-1])
        expected_indices = [0, 3, 5, 8, 11, 14, 16, 19]
        self.assertEqual(selected, [frames[index] for index in expected_indices])
        self.assertEqual(len(set(selected)), len(selected))

    def test_custom_cap_and_degenerate_limits(self):
        ns = load_extractor_namespace()
        select = ns["_select_keyframes_evenly"]
        frames = [Path(f"frame-{index}.jpg") for index in range(5)]
        self.assertEqual(select(frames, max_frames=3), [frames[0], frames[2], frames[4]])
        self.assertEqual(select(frames, max_frames=1), [frames[0]])
        self.assertEqual(select(frames, max_frames=0), [])
        self.assertEqual(select(frames, max_frames=-2), [])


class EncodeFrameTests(ExtractorTestBase):
    def test_missing_or_empty_frame_returns_empty_pair(self):
        ns = load_extractor_namespace()
        encode = ns["_encode_frame_for_vision"]
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(encode(self.root / "missing.jpg"), ("", ""))
        empty = self.root / "empty.jpg"
        empty.write_bytes(b"")
        self.assertEqual(encode(empty), ("", ""))

    @unittest.skipUnless(Image is not None, "Pillow is required for resize test")
    def test_resizes_longest_edge_and_base64_encodes_jpeg(self):
        ns = load_extractor_namespace()
        encode = ns["_encode_frame_for_vision"]
        frame = self.root / "large.png"
        Image.new("RGB", (1600, 900), (30, 120, 210)).save(frame, format="PNG")

        mime_type, encoded = encode(frame)
        self.assertEqual(mime_type, "image/jpeg")
        decoded = base64.b64decode(encoded)
        with Image.open(io.BytesIO(decoded)) as image:
            self.assertEqual(max(image.size), 768)
            self.assertLessEqual(max(image.size), 768)
            self.assertEqual(image.size, (768, 432))

        # Explicit max_dim is also respected and small images never upscale.
        mime_type_small, encoded_small = encode(frame, max_dim=320)
        self.assertEqual(mime_type_small, "image/jpeg")
        with Image.open(io.BytesIO(base64.b64decode(encoded_small))) as image:
            self.assertEqual(image.size, (320, 180))

        tiny = self.root / "tiny.png"
        Image.new("RGB", (64, 40), (200, 10, 10)).save(tiny, format="PNG")
        _, tiny_encoded = encode(tiny)
        with Image.open(io.BytesIO(base64.b64decode(tiny_encoded))) as image:
            self.assertLessEqual(max(image.size), 64)

    def test_raw_fallback_sends_original_bytes_only_under_cap(self):
        ns = load_extractor_namespace()
        encode = ns["_encode_frame_for_vision"]
        raw = b"not-a-decodable-image"
        jpg = self.root / "broken.jpg"
        jpg.write_bytes(raw)
        with contextlib.redirect_stdout(io.StringIO()):
            mime_type, encoded = encode(jpg)
        self.assertEqual(mime_type, "image/jpeg")
        self.assertEqual(base64.b64decode(encoded), raw)

        png = self.root / "broken.png"
        png.write_bytes(raw)
        with contextlib.redirect_stdout(io.StringIO()):
            mime_type, encoded = encode(png)
        self.assertEqual(mime_type, "image/png")
        self.assertEqual(base64.b64decode(encoded), raw)

    def test_oversized_raw_fallback_is_skipped(self):
        ns = load_extractor_namespace()
        encode = ns["_encode_frame_for_vision"]
        oversize = self.root / "huge.jpg"
        cap = ns["VISION_RAW_FRAME_MAX_BYTES"]
        oversize.write_bytes(b"\x00" * (cap + 1))
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            self.assertEqual(encode(oversize), ("", ""))
        self.assertIn("exceeds", stdout.getvalue())


class VisionEndpointAndParsingTests(unittest.TestCase):
    def test_endpoint_resolution(self):
        ns = load_extractor_namespace()
        endpoint = ns["_vision_endpoint"]
        self.assertEqual(
            endpoint({"provider": "openai-compatible", "base_url": "https://openrouter.ai/api/v1"}),
            "https://openrouter.ai/api/v1/chat/completions",
        )
        self.assertEqual(
            endpoint({"provider": "ollama", "base_url": "http://localhost:11434/v1/"}),
            "http://localhost:11434/v1/chat/completions",
        )
        self.assertEqual(
            endpoint({"provider": "openai-compatible", "base_url": "http://x/v1/chat/completions"}),
            "http://x/v1/chat/completions",
        )
        self.assertEqual(
            endpoint({"provider": "anthropic", "base_url": "https://api.anthropic.com"}),
            "https://api.anthropic.com/v1/messages",
        )
        self.assertEqual(
            endpoint({"provider": "anthropic", "base_url": "https://api.anthropic.com/v1"}),
            "https://api.anthropic.com/v1/messages",
        )
        self.assertEqual(
            endpoint({"provider": "anthropic", "base_url": "https://api.anthropic.com/v1/messages"}),
            "https://api.anthropic.com/v1/messages",
        )
        self.assertEqual(endpoint({"provider": "openai-compatible", "base_url": ""}), "")

    def test_parse_vision_response_handles_provider_shapes(self):
        ns = load_extractor_namespace()
        parse = ns["_parse_vision_response"]
        self.assertEqual(
            parse({"choices": [{"message": {"content": "  A diagram.  "}}]}),
            "A diagram.",
        )
        self.assertEqual(
            parse({"content": [{"type": "text", "text": "Line one"}, {"type": "text", "text": "Line two"}]}),
            "Line one\nLine two",
        )
        self.assertEqual(parse({"text": "Plain text summary"}), "Plain text summary")
        self.assertEqual(parse('```json\n["First summary", "Second"]\n```'), "First summary")
        self.assertEqual(parse('{"summaries": ["Wrapped summary"]}'), "Wrapped summary")
        self.assertEqual(parse(b'{"choices":[{"message":{"content":"Byte body"}}]}'), "Byte body")
        self.assertEqual(parse(""), "")
        self.assertEqual(parse({}), "")


class AnalyzeVideoVisualVisionTests(ExtractorTestBase):
    def test_vision_mode_calls_openai_endpoint_without_docling(self):
        frames = self.make_frames(2)
        docling = mock.Mock(side_effect=AssertionError("Docling OCR must not run"))
        responses = []

        def responder(request, call):
            response = FakeVisionResponse(openai_body(f"Diagram summary {call}."))
            responses.append(response)
            return response

        fake_urllib, requests, timeouts = make_vision_urllib(responder)
        ns = self.load_namespace(frames, docling=docling, urllib_module=fake_urllib)
        config = {
            "provider": "openai-compatible",
            "baseUrl": "https://vision.example/v1",
            "model": "gpt-4o-mini",
            "apiKey": "sk-test",
            "headers": {"X-Org": "prism"},
        }
        stdout = io.StringIO()
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](self.video_path, self.raw_dir, "vision")

        docling.assert_not_called()
        self.assertIn("### Keyframe 1 (frame-0001.jpg)", result)
        self.assertIn("### Keyframe 2 (frame-0002.jpg)", result)
        self.assertIn("**AI Vision Summary:** Diagram summary 1.", result)
        self.assertIn("**AI Vision Summary:** Diagram summary 2.", result)
        self.assertNotIn("On-Screen OCR", result)
        self.assertNotIn("Vision summaries are unavailable", stdout.getvalue())

        raw_file = self.raw_dir / "video_visual_raw.md"
        self.assertTrue(raw_file.exists())
        raw_text = raw_file.read_text(encoding="utf-8")
        self.assertIn("# Raw Video Visual Analysis: sample.mp4", raw_text)
        self.assertIn("Diagram summary 1.", raw_text)

        self.assertEqual(len(requests), 2)
        self.assertEqual(timeouts, [30, 30])
        self.assertTrue(all(response.closed for response in responses))
        for request in requests:
            self.assertEqual(
                request.full_url, "https://vision.example/v1/chat/completions"
            )
            self.assertEqual(request.method, "POST")
            self.assertEqual(request.headers["Content-Type"], "application/json")
            self.assertEqual(request.headers["Authorization"], "Bearer sk-test")
            self.assertEqual(request.headers["X-Org"], "prism")
            self.assertIn("Prism/1.0", request.headers["User-Agent"])
            payload = json.loads(request.data.decode("utf-8"))
            self.assertEqual(payload["model"], "gpt-4o-mini")
            self.assertEqual(payload["temperature"], 0.2)
            content = payload["messages"][0]["content"]
            self.assertEqual(content[0]["type"], "text")
            image_url = content[1]["image_url"]["url"]
            self.assertTrue(image_url.startswith("data:image/jpeg;base64,"))
            encoded = image_url.split(",", 1)[1]
            self.assertTrue(base64.b64decode(encoded).startswith(b"\xff\xd8"))

    def test_vision_mode_caps_requests_at_eight_evenly_spaced_frames(self):
        frames = self.make_frames(12)
        fake_urllib, requests, _ = make_vision_urllib(
            lambda request, call: FakeVisionResponse(openai_body(f"Summary {call}"))
        )
        ns = self.load_namespace(frames, docling=mock.Mock(), urllib_module=fake_urllib)
        config = {
            "provider": "openai-compatible",
            "base_url": "https://vision.example/v1",
            "model": "qwen3.5",
            "api_key": "",
        }
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(io.StringIO()):
            result = ns["analyze_video_visual"](self.video_path, self.raw_dir, "vision")

        self.assertEqual(len(requests), 8)
        self.assertEqual(result.count("### Keyframe "), 8)
        self.assertIn("### Keyframe 1 (frame-0001.jpg)", result)
        self.assertIn("### Keyframe 12 (frame-0012.jpg)", result)
        self.assertNotIn("frame-0002.jpg", result)

    def test_anthropic_provider_uses_messages_endpoint(self):
        frames = self.make_frames(1)
        fake_urllib, requests, timeouts = make_vision_urllib(
            FakeVisionResponse(
                json.dumps(
                    {"content": [{"type": "text", "text": "Anthropic slide summary."}]}
                )
            )
        )
        ns = self.load_namespace(
            frames, docling=mock.Mock(), urllib_module=fake_urllib
        )
        config = {
            "provider": "anthropic",
            "baseUrl": "https://api.anthropic.com",
            "model": "claude-3-5-sonnet",
            "apiKey": "sk-ant",
        }
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(io.StringIO()):
            result = ns["analyze_video_visual"](self.video_path, self.raw_dir, "vision")

        self.assertIn("Anthropic slide summary.", result)
        self.assertEqual(len(requests), 1)
        request = requests[0]
        self.assertEqual(timeouts, [30])
        self.assertEqual(request.full_url, "https://api.anthropic.com/v1/messages")
        self.assertEqual(request.headers["x-api-key"], "sk-ant")
        self.assertEqual(request.headers["anthropic-version"], "2023-06-01")
        self.assertNotIn("Authorization", request.headers)
        payload = json.loads(request.data.decode("utf-8"))
        self.assertEqual(payload["model"], "claude-3-5-sonnet")
        self.assertEqual(payload["max_tokens"], 512)
        image_part = payload["messages"][0]["content"][0]
        self.assertEqual(image_part["type"], "image")
        self.assertEqual(image_part["source"]["type"], "base64")
        self.assertEqual(image_part["source"]["media_type"], "image/jpeg")
        self.assertTrue(image_part["source"]["data"])

    def test_off_and_disabled_modes_skip_all_work(self):
        ns = load_extractor_namespace(
            _extract_video_keyframes=mock.Mock(
                side_effect=AssertionError("keyframes must not run")
            )
        )
        for mode in ("off", "none", "disabled", "", "unknown-mode"):
            with self.subTest(mode=mode), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(
                    ns["analyze_video_visual"](self.video_path, self.raw_dir, mode), ""
                )


class AnalyzeVideoVisualOcrAndVisionTests(ExtractorTestBase):
    def test_ocr_and_vision_combines_vision_and_ocr_sections(self):
        frames = self.make_frames(2)
        converter = FakeDoclingConverter(
            lambda path, call: f"OCR text from keyframe {call}"
        )
        get_docling = mock.Mock(return_value=converter)
        fake_urllib, requests, _ = make_vision_urllib(
            lambda request, call: FakeVisionResponse(
                openai_body(f"Vision summary {call}.")
            )
        )
        ns = self.load_namespace(
            frames, docling=get_docling, urllib_module=fake_urllib
        )
        config = {
            "provider": "openai-compatible",
            "base_url": "https://vision.example/v1",
            "model": "gpt-4o",
            "api_key": "sk-test",
        }
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(io.StringIO()):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "ocr_and_vision"
            )

        get_docling.assert_called_once_with(enable_ocr=True)
        self.assertEqual(len(converter.calls), 2)
        self.assertEqual(len(requests), 2)
        sections = result.split("### Keyframe ")[1:]
        self.assertEqual(len(sections), 2)
        for index, section in enumerate(sections, start=1):
            self.assertIn(f"**On-Screen OCR:**", section)
            self.assertIn(f"OCR text from keyframe {index}", section)
            self.assertIn("**AI Vision Summary:**", section)
            self.assertIn(f"Vision summary {index}.", section)
        raw_text = (self.raw_dir / "video_visual_raw.md").read_text(encoding="utf-8")
        self.assertIn("OCR text from keyframe 1", raw_text)
        self.assertIn("Vision summary 1.", raw_text)

    def test_ocr_vision_alias_matches_ocr_and_vision(self):
        frames = self.make_frames(1)
        converter = FakeDoclingConverter("OCR alias text")
        fake_urllib, requests, _ = make_vision_urllib(
            FakeVisionResponse(openai_body("Alias vision summary."))
        )
        ns = self.load_namespace(
            frames, docling=mock.Mock(return_value=converter), urllib_module=fake_urllib
        )
        config = {"baseUrl": "https://vision.example/v1", "model": "gpt-4o"}
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(io.StringIO()):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "ocr_vision"
            )
        self.assertIn("Alias vision summary.", result)
        self.assertIn("OCR alias text", result)
        self.assertEqual(len(requests), 1)

    def test_ocr_only_mode_never_calls_vision_endpoint(self):
        frames = self.make_frames(1)
        converter = FakeDoclingConverter("Only OCR words")
        fake_urllib, requests, _ = make_vision_urllib(
            AssertionError("vision endpoint must not be called")
        )
        ns = self.load_namespace(
            frames, docling=mock.Mock(return_value=converter), urllib_module=fake_urllib
        )
        config = {"baseUrl": "https://vision.example/v1", "model": "gpt-4o"}
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(io.StringIO()):
            result = ns["analyze_video_visual"](self.video_path, self.raw_dir, "ocr")
        self.assertIn("Only OCR words", result)
        self.assertNotIn("AI Vision Summary", result)
        self.assertEqual(requests, [])

    def test_ocr_and_vision_degrades_to_ocr_on_socket_timeout(self):
        frames = self.make_frames(2)
        converter = FakeDoclingConverter(
            lambda path, call: f"OCR fallback {call}"
        )
        fake_urllib, requests, timeouts = make_vision_urllib(
            socket.timeout("timed out")
        )
        ns = self.load_namespace(
            frames,
            docling=mock.Mock(return_value=converter),
            urllib_module=fake_urllib,
        )
        config = {"baseUrl": "https://vision.example/v1", "model": "gpt-4o"}
        stdout = io.StringIO()
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "ocr_and_vision"
            )

        self.assertIn("OCR fallback 1", result)
        self.assertIn("OCR fallback 2", result)
        self.assertNotIn("AI Vision Summary", result)
        self.assertEqual(len(requests), 2)
        self.assertEqual(timeouts, [30, 30])
        self.assertIn("AI vision request failed", stdout.getvalue())
        self.assertTrue((self.raw_dir / "video_visual_raw.md").exists())

    def test_ocr_and_vision_continues_after_urlerror_on_one_frame(self):
        frames = self.make_frames(2)
        converter = FakeDoclingConverter("OCR text stays")

        def responder(request, call):
            if call == 1:
                return urllib.error.URLError("connection refused")
            return FakeVisionResponse(openai_body("Second frame summary."))

        fake_urllib, requests, _ = make_vision_urllib(responder)
        ns = self.load_namespace(
            frames,
            docling=mock.Mock(return_value=converter),
            urllib_module=fake_urllib,
        )
        config = {"baseUrl": "https://vision.example/v1", "model": "gpt-4o"}
        stdout = io.StringIO()
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "ocr_and_vision"
            )

        self.assertEqual(len(requests), 2)
        self.assertIn("AI vision request failed", stdout.getvalue())
        sections = result.split("### Keyframe ")[1:]
        self.assertEqual(len(sections), 2)
        self.assertNotIn("AI Vision Summary", sections[0])
        self.assertIn("OCR text stays", sections[0])
        self.assertIn("Second frame summary.", sections[1])
        self.assertIn("OCR text stays", sections[1])

    def test_vision_only_timeout_returns_empty_gracefully(self):
        frames = self.make_frames(1)
        fake_urllib, requests, _ = make_vision_urllib(socket.timeout("timed out"))
        ns = self.load_namespace(
            frames, docling=mock.Mock(), urllib_module=fake_urllib
        )
        config = {"baseUrl": "https://vision.example/v1", "model": "gpt-4o"}
        stdout = io.StringIO()
        with vision_config_env(json.dumps(config)), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "vision"
            )
        self.assertEqual(result, "")
        self.assertEqual(len(requests), 1)
        self.assertIn("AI vision request failed", stdout.getvalue())
        self.assertFalse((self.raw_dir / "video_visual_raw.md").exists())


class AnalyzeVideoVisualMissingConfigTests(ExtractorTestBase):
    def test_vision_mode_without_config_warns_and_degrades_to_ocr(self):
        frames = self.make_frames(1)
        converter = FakeDoclingConverter("OCR degraded fallback text")
        get_docling = mock.Mock(return_value=converter)
        fake_urllib, requests, _ = make_vision_urllib(
            AssertionError("vision endpoint must not be called without config")
        )
        ns = self.load_namespace(
            frames, docling=get_docling, urllib_module=fake_urllib
        )
        stdout = io.StringIO()
        with vision_config_env(None), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "vision"
            )

        get_docling.assert_called_once_with(enable_ocr=True)
        self.assertEqual(requests, [])
        self.assertIn("OCR degraded fallback text", result)
        self.assertIn("**On-Screen OCR:**", result)
        self.assertIn("PRISM_VISION_CONFIG", stdout.getvalue())
        self.assertIn("degrading to on-screen OCR only", stdout.getvalue())
        self.assertIn(
            "OCR degraded fallback text",
            (self.raw_dir / "video_visual_raw.md").read_text(encoding="utf-8"),
        )

    def test_vision_mode_without_config_and_failed_ocr_returns_empty(self):
        frames = self.make_frames(1)
        docling = mock.Mock(side_effect=RuntimeError("docling unavailable"))
        fake_urllib, requests, _ = make_vision_urllib(
            AssertionError("vision endpoint must not be called")
        )
        ns = self.load_namespace(
            frames, docling=docling, urllib_module=fake_urllib
        )
        stdout = io.StringIO()
        with vision_config_env(None), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "vision"
            )

        self.assertEqual(result, "")
        self.assertEqual(requests, [])
        output = stdout.getvalue()
        self.assertIn("PRISM_VISION_CONFIG", output)
        self.assertIn("Could not initialize OCR", output)
        self.assertFalse((self.raw_dir / "video_visual_raw.md").exists())

    def test_invalid_config_is_treated_like_missing(self):
        frames = self.make_frames(1)
        converter = FakeDoclingConverter("Invalid config OCR fallback")
        get_docling = mock.Mock(return_value=converter)
        fake_urllib, requests, _ = make_vision_urllib(
            AssertionError("vision endpoint must not be called")
        )
        ns = self.load_namespace(
            frames, docling=get_docling, urllib_module=fake_urllib
        )
        stdout = io.StringIO()
        with vision_config_env("{broken-json"), contextlib.redirect_stdout(stdout):
            result = ns["analyze_video_visual"](
                self.video_path, self.raw_dir, "ocr_and_vision"
            )
        self.assertEqual(requests, [])
        self.assertIn("Invalid config OCR fallback", result)
        self.assertIn("PRISM_VISION_CONFIG", stdout.getvalue())


class TqdmCleanupTests(ExtractorTestBase):
    def test_youtube_audio_progress_bars_close_on_download_failure(self):
        class TrackingTqdm:
            instances = []

            def __init__(self, *args, **kwargs):
                self.desc = kwargs.get("desc", "")
                self.closed = False
                self.n = 0
                TrackingTqdm.instances.append(self)

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                self.close()
                return False

            def close(self):
                self.closed = True

            def refresh(self):
                pass

            def update(self, *args, **kwargs):
                pass

        class FailingYoutubeDL:
            def __init__(self, opts):
                self.opts = opts

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def extract_info(self, url, download=False):
                raise RuntimeError("simulated audio download failure")

        notes_dir = self.root / "notes"
        notes_dir.mkdir()
        ns = load_extractor_namespace(
            DOWNLOADS_DIR=self.root,
            tqdm=TrackingTqdm,
            yt_dlp=SimpleNamespace(YoutubeDL=FailingYoutubeDL),
            transcribe_audio_whisper=mock.Mock(
                side_effect=AssertionError("Whisper must not run")
            ),
            _extract_youtube_visual_text=lambda *args: "",
        )
        with contextlib.redirect_stdout(io.StringIO()):
            result = ns["process_youtube_url"](
                "https://www.youtube.com/watch?v=abc123",
                self.raw_dir,
                notes_dir,
                preferred_method="whisper",
                video_visual="off",
            )
        self.assertFalse(result)
        self.assertEqual(len(TrackingTqdm.instances), 2)
        self.assertTrue(all(bar.closed for bar in TrackingTqdm.instances))
        self.assertEqual(
            [bar.desc for bar in TrackingTqdm.instances],
            ["[Downloading Audio Track]", "[Downloading Audio Fallback]"],
        )


class ProcessExitTests(unittest.TestCase):
    def make_fake_runtime(self):
        events = []

        class FakeStream:
            def __init__(self, name):
                self.name = name
                self.writes = []

            def write(self, text):
                self.writes.append(text)

            def flush(self):
                events.append(f"flush:{self.name}")

        class FakeHandler:
            def flush(self):
                events.append("flush:handler")

        class FakeLogger:
            handlers = [FakeHandler()]

        def shutdown():
            events.append("logging_shutdown")

        exit_mock = mock.Mock(side_effect=lambda code: events.append(f"exit:{code}"))
        fake_logging = SimpleNamespace(
            getLogger=lambda: FakeLogger(), shutdown=shutdown
        )
        fake_os = SimpleNamespace(_exit=exit_mock)
        fake_sys = SimpleNamespace(
            stdout=FakeStream("stdout"), stderr=FakeStream("stderr")
        )
        return events, fake_logging, fake_os, fake_sys, exit_mock

    def test_main_entrypoint_flushes_logs_streams_before_hard_exit(self):
        events, fake_logging, fake_os, fake_sys, exit_mock = self.make_fake_runtime()
        run_mock = mock.Mock()
        ns = load_extractor_namespace(
            logging=fake_logging,
            os=fake_os,
            sys=fake_sys,
            run_prism=run_mock,
        )
        ns["_main_entrypoint"]()
        run_mock.assert_called_once_with()
        exit_mock.assert_called_once_with(0)
        self.assertEqual(
            events,
            [
                "flush:handler",
                "logging_shutdown",
                "flush:stdout",
                "flush:stderr",
                "exit:0",
            ],
        )

    def test_main_entrypoint_preserves_system_exit_code_one(self):
        events, fake_logging, fake_os, fake_sys, exit_mock = self.make_fake_runtime()
        ns = load_extractor_namespace(
            logging=fake_logging,
            os=fake_os,
            sys=fake_sys,
            run_prism=mock.Mock(side_effect=SystemExit(1)),
        )
        ns["_main_entrypoint"]()
        exit_mock.assert_called_once_with(1)
        self.assertEqual(events[-1], "exit:1")
        self.assertIn("logging_shutdown", events)
        self.assertIn("flush:stdout", events)
        self.assertIn("flush:stderr", events)

    def test_main_entrypoint_maps_none_to_zero_and_string_to_one(self):
        for code, expected in ((None, 0), ("fatal failure", 1)):
            with self.subTest(code=code):
                events, fake_logging, fake_os, fake_sys, exit_mock = (
                    self.make_fake_runtime()
                )
                ns = load_extractor_namespace(
                    logging=fake_logging,
                    os=fake_os,
                    sys=fake_sys,
                    run_prism=mock.Mock(side_effect=SystemExit(code)),
                )
                ns["_main_entrypoint"]()
                exit_mock.assert_called_once_with(expected)
                self.assertEqual(events[-1], f"exit:{expected}")
                if isinstance(code, str):
                    self.assertIn(code, "".join(fake_sys.stderr.writes))

    def test_main_entrypoint_handles_unexpected_exception(self):
        events, fake_logging, fake_os, fake_sys, exit_mock = self.make_fake_runtime()
        trace_calls = []
        ns = load_extractor_namespace(
            logging=fake_logging,
            os=fake_os,
            sys=fake_sys,
            traceback=SimpleNamespace(print_exc=lambda: trace_calls.append(True)),
            run_prism=mock.Mock(side_effect=RuntimeError("boom")),
        )
        ns["_main_entrypoint"]()
        self.assertEqual(trace_calls, [True])
        exit_mock.assert_called_once_with(1)
        self.assertEqual(events[-1], "exit:1")
        self.assertIn("logging_shutdown", events)

    def test_run_prism_never_calls_os_exit(self):
        tree = ast.parse(EXTRACTOR_PATH.read_text(encoding="utf-8"))
        run_prism = next(
            node
            for node in tree.body
            if isinstance(node, ast.FunctionDef) and node.name == "run_prism"
        )
        for node in ast.walk(run_prism):
            if isinstance(node, ast.Call):
                func = node.func
                if isinstance(func, ast.Attribute) and func.attr in ("_exit", "exit"):
                    self.fail("run_prism must not terminate the process directly")
                if isinstance(func, ast.Name) and func.id in ("exit", "quit"):
                    self.fail("run_prism must not terminate the process directly")


if __name__ == "__main__":
    unittest.main()
