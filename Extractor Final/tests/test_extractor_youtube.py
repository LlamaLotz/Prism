from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))

from extractor_test_utils import load_extractor_namespace


WIZ_PAYLOAD = (
    "<!DOCTYPE html><html><head><title>YouTube</title></head><body>"
    "<script>window.WIZ_global_data = {\"QmlC9b\":\"abc\",\"S06Grb\":\"def\"}; "
    "var ytcfg = {set: function(k, v) { if (window.yterr) { window.yterr(k); } }, "
    "get: function(k) { return 1; }}; "
    "ytcfg.set('EXPERIMENT_FLAGS', {\"web_watch\":true}); "
    "window.ytInitialData = {\"contents\":{\"twoColumnWatchNextResults\":{}}}; "
    "window.ytInitialPlayerResponse = {\"playabilityStatus\":{\"status\":\"LOGIN_REQUIRED\"}}; "
    "window.EMERGENCY_BASE_URL = '/error_204'; "
    "var CLIENT_CANARY_STATE = 'canary'; "
    "window.Polymer = {legacyOptimizations: true}; "
    "if (window.yterr) { window.yterr('boom'); }"
    "</script></body></html>"
)

WIZ_BARE_JS = (
    "window.WIZ_global_data = {QmlC9b: 'abc', S06Grb: 'def'}; "
    "var ytcfg = {set: function() {}}; ytcfg.set('EXPERIMENT_FLAGS', {}); "
    "var x = 1; var y = 2; var z = 3; for (var i = 0; i < 10; i++) { x += i; }"
)


class FakeResponse:
    def __init__(self, body: str | bytes, content_type: str | None = "text/vtt; charset=utf-8"):
        self._body = body.encode("utf-8") if isinstance(body, str) else body
        self._offset = 0
        self.headers = {"Content-Type": content_type} if content_type else {}

    def read(self, size: int = -1) -> bytes:
        if size is None or size < 0:
            data = self._body[self._offset :]
            self._offset = len(self._body)
            return data
        data = self._body[self._offset : self._offset + size]
        self._offset += len(data)
        return data

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


class FakeRequest:
    def __init__(self, url: str, headers=None, **kwargs):
        self.full_url = url
        self.url = url
        self.headers = dict(headers or {})

    def get_header(self, name: str, default=None):
        for key, value in self.headers.items():
            if key.lower() == name.lower():
                return value
        return default

    def add_header(self, key: str, value: str):
        self.headers[key] = value


def make_fake_urllib(responder):
    calls = []

    def urlopen(request, *args, **kwargs):
        calls.append(request)
        result = responder(request) if callable(responder) else responder
        if isinstance(result, Exception):
            raise result
        return result

    fake_urllib = SimpleNamespace(
        request=SimpleNamespace(Request=FakeRequest, urlopen=urlopen)
    )
    return fake_urllib, calls


def make_fake_yt_dlp(info, subtitle_files=None, fail_subtitle_download=False):
    class FakeYoutubeDL:
        instances = []

        def __init__(self, opts):
            self.opts = opts
            self.extract_calls = []
            FakeYoutubeDL.instances.append(self)

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

        def extract_info(self, url, download=False):
            self.extract_calls.append(download)
            if download and "subtitlesformat" in self.opts and "outtmpl" in self.opts:
                if fail_subtitle_download:
                    raise RuntimeError("subtitle download failed")
                for key, content in (subtitle_files or {}).items():
                    path = Path(str(self.opts["outtmpl"]).replace("%(ext)s", key))
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(content, encoding="utf-8")
            return info

    return SimpleNamespace(YoutubeDL=FakeYoutubeDL), FakeYoutubeDL


class ExtractorYoutubeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.raw_dir = self.root / "item_raw"
        self.notes_dir = self.root / "notes"
        self.downloads_dir = self.root / "downloads"
        self.raw_dir.mkdir()
        self.notes_dir.mkdir()
        self.downloads_dir.mkdir()

    def build_namespace(
        self,
        *,
        info=None,
        subtitle_files=None,
        fail_subtitle_download=False,
        urllib_responder=None,
        whisper_text="",
        visual_text="",
    ):
        fake_ytdlp, ydl_cls = make_fake_yt_dlp(
            info if info is not None else {"title": "Test Video", "duration": 30},
            subtitle_files=subtitle_files,
            fail_subtitle_download=fail_subtitle_download,
        )
        if urllib_responder is None:
            fake_urllib, urllib_calls = make_fake_urllib(FakeResponse("", "text/plain"))
        else:
            fake_urllib, urllib_calls = make_fake_urllib(urllib_responder)
        whisper_calls = []

        def fake_whisper(audio_path):
            whisper_calls.append(audio_path)
            return whisper_text

        visual_calls = []

        def fake_visual(video_url, item_raw_folder, video_visual):
            visual_calls.append((video_url, item_raw_folder, video_visual))
            return visual_text

        ns = load_extractor_namespace(
            DOWNLOADS_DIR=self.downloads_dir,
            yt_dlp=fake_ytdlp,
            urllib=fake_urllib,
            transcribe_audio_whisper=fake_whisper,
            _extract_youtube_visual_text=fake_visual,
        )
        return ns, SimpleNamespace(
            ydl_cls=ydl_cls,
            urllib_calls=urllib_calls,
            whisper_calls=whisper_calls,
            visual_calls=visual_calls,
        )

    def run_youtube(self, ns, *, preferred_method="auto", video_visual="off"):
        return ns["process_youtube_url"](
            "https://www.youtube.com/watch?v=abc123",
            self.raw_dir,
            self.notes_dir,
            preferred_method=preferred_method,
            video_visual=video_visual,
        )

    def test_is_html_or_js_garbage_and_clean_vtt_reject_wiz_payload(self):
        ns = load_extractor_namespace()
        is_garbage = ns["is_html_or_js_garbage"]
        clean_vtt = ns["clean_vtt_text"]

        self.assertTrue(is_garbage(WIZ_PAYLOAD))
        self.assertEqual(clean_vtt(WIZ_PAYLOAD), "")
        self.assertTrue(is_garbage(WIZ_BARE_JS))
        self.assertEqual(clean_vtt(WIZ_BARE_JS), "")

        # Pathological JS code density without known runtime markers.
        dense_js = "var a = {b: 1}; " * 60
        self.assertTrue(is_garbage(dense_js))
        self.assertEqual(clean_vtt(dense_js), "")

        # Markers located past the first 32 KB still get caught.
        late_marker = ("A" * 33000) + " window.WIZ_global_data = {};"
        self.assertTrue(is_garbage(late_marker))
        self.assertFalse(is_garbage("Normal caption text. This is fine."))
        self.assertFalse(is_garbage(""))

    def test_clean_vtt_strips_script_style_noscript_and_unescapes_entities(self):
        ns = load_extractor_namespace()
        raw_vtt = """WEBVTT
Kind: captions
Language: en

00:00:01.000 --> 00:00:02.500 align:start position:0%
Hello <script>alert('x')</script><style>.x { color: red; }</style><noscript>hidden</noscript><b>world</b> &amp; friends

00:00:02.500 --> 00:00:04.000
Second &gt; line.
"""
        cleaned = ns["clean_vtt_text"](raw_vtt)
        self.assertEqual(cleaned, "Hello world & friends Second > line.")
        self.assertNotIn("alert", cleaned)
        self.assertNotIn("hidden", cleaned)
        self.assertNotIn("color", cleaned)

    def test_valid_webvtt_srt_and_json3_captions_parse(self):
        ns = load_extractor_namespace()
        clean_vtt = ns["clean_vtt_text"]

        vtt = """WEBVTT
Kind: captions
Language: en

00:00:01.000 --> 00:00:03.000
Hello world.

00:00:03.000 --> 00:00:05.000
Hello world.
This is a test.
"""
        self.assertEqual(clean_vtt(vtt), "Hello world. This is a test.")

        srt = """1
00:00:01,000 --> 00:00:03,000
Hello from SRT.

2
00:00:03,000 --> 00:00:05,000
Second <i>cue</i>.
"""
        self.assertEqual(clean_vtt(srt), "Hello from SRT. Second cue.")

        srv = (
            '<transcript><text start="0">Hello</text>'
            '<text start="1">world</text></transcript>'
        )
        self.assertEqual(clean_vtt(srv), "Hello world")

        json3 = json.dumps(
            {
                "events": [
                    {"tStartMs": 0, "segs": [{"utf8": "Hello "}, {"utf8": "world."}]},
                    {"tStartMs": 1000, "segs": [{"utf8": "Second cue."}]},
                    {"tStartMs": 2000, "dDurationMs": 1000},
                ]
            }
        )
        self.assertEqual(
            ns["_parse_json3_caption_text"](json3), "Hello world. Second cue."
        )

        # Also verify downloaded files for each format parse through the file loader.
        for filename, content, expected in (
            ("yt_sub.en.vtt", vtt, "Hello world. This is a test."),
            ("yt_sub.en.srt", srt, "Hello from SRT. Second cue."),
            ("yt_sub.en.json3", json3, "Hello world. Second cue."),
        ):
            with self.subTest(filename=filename):
                folder = self.root / filename.replace(".", "_")
                folder.mkdir()
                (folder / filename).write_text(content, encoding="utf-8")
                self.assertEqual(ns["_parse_downloaded_caption_files"](folder), expected)

    def test_process_youtube_parses_yt_dlp_downloaded_json3_without_whisper(self):
        json3 = json.dumps(
            {
                "events": [
                    {
                        "segs": [
                            {"utf8": "Hello world this is a valid json3 caption"},
                            {"utf8": " test with enough words."},
                        ]
                    }
                ]
            }
        )
        info = {"title": "Downloaded Captions", "duration": 30}
        ns, helpers = self.build_namespace(
            info=info,
            subtitle_files={"en.json3": json3},
            whisper_text="SHOULD NOT BE USED",
        )

        result = self.run_youtube(ns)
        self.assertTrue(result)
        self.assertEqual(helpers.whisper_calls, [])
        note = (self.notes_dir / "Downloaded Captions.md").read_text(encoding="utf-8")
        self.assertIn(
            "Hello world this is a valid json3 caption test with enough words.", note
        )
        self.assertNotIn("WIZ_global_data", note)
        self.assertNotIn("tags:", note)
        self.assertNotIn("@tags", note)

        subtitle_opts = helpers.ydl_cls.instances[0].opts
        self.assertTrue(subtitle_opts["writesubtitles"])
        self.assertTrue(subtitle_opts["writeautomaticsub"])
        self.assertTrue(subtitle_opts["skip_download"])
        self.assertEqual(subtitle_opts["subtitlesformat"], "json3/vtt/srv1/ttml/best")
        self.assertEqual(
            subtitle_opts["outtmpl"], str(self.raw_dir / "yt_sub.%(ext)s")
        )
        # Temporary downloaded subtitle files are cleaned up.
        self.assertEqual(list(self.raw_dir.glob("yt_sub.*")), [])

    def test_process_youtube_rejects_wiz_html_and_falls_back_to_whisper_and_visual(self):
        info = {
            "title": "WIZ Fallback Video",
            "duration": 120,
            "automatic_captions": {
                "en": [
                    {
                        "ext": "json3",
                        "url": "https://www.youtube.com/api/timedtext?v=x&fmt=json3",
                    },
                    {
                        "ext": "vtt",
                        "url": "https://www.youtube.com/api/timedtext?v=x&fmt=vtt",
                    },
                ]
            },
        }
        ns, helpers = self.build_namespace(
            info=info,
            urllib_responder=lambda request: FakeResponse(
                WIZ_PAYLOAD, "text/vtt; charset=utf-8"
            ),
            whisper_text="Real Whisper transcript from audio.",
            visual_text="VISIBLE ON-SCREEN WORDS",
        )

        result = self.run_youtube(ns, preferred_method="auto", video_visual="ocr")
        self.assertTrue(result)

        # Both caption URLs were rejected rather than accepted as captions.
        self.assertEqual(len(helpers.urllib_calls), 2)
        for request in helpers.urllib_calls:
            self.assertIn("Mozilla/5.0", request.get_header("User-Agent"))
        # Caption rejection forced the Whisper + visual fallback path.
        self.assertEqual(len(helpers.whisper_calls), 1)
        self.assertEqual(len(helpers.visual_calls), 1)
        self.assertEqual(helpers.visual_calls[0][2], "ocr")

        note = (self.notes_dir / "WIZ Fallback Video.md").read_text(encoding="utf-8")
        self.assertIn("Real Whisper transcript from audio.", note)
        self.assertIn("VISIBLE ON-SCREEN WORDS", note)
        self.assertIn("## On-screen Visual Text", note)
        for marker in (
            "window.WIZ_global_data",
            "ytcfg.set",
            "ytInitialData",
            "EMERGENCY_BASE_URL",
            "Polymer.legacyOptimizations",
            "No content extracted.",
        ):
            self.assertNotIn(marker, note)
        self.assertNotIn("tags:", note)
        self.assertNotIn("@tags", note)

    def test_process_youtube_rejects_html_content_type_even_with_valid_body(self):
        valid_json3 = json.dumps(
            {"events": [{"segs": [{"utf8": "Should never parse from HTML header"}]}]}
        )
        info = {
            "title": "Content Type Guard",
            "duration": 120,
            "automatic_captions": {
                "en": [
                    {
                        "ext": "json3",
                        "url": "https://www.youtube.com/api/timedtext?v=x&fmt=json3",
                    }
                ]
            },
        }
        ns, helpers = self.build_namespace(
            info=info,
            urllib_responder=FakeResponse(valid_json3, "text/html; charset=utf-8"),
            whisper_text="Whisper rescued this transcript.",
        )

        self.assertTrue(self.run_youtube(ns))
        self.assertEqual(len(helpers.whisper_calls), 1)
        note = (self.notes_dir / "Content Type Guard.md").read_text(encoding="utf-8")
        self.assertIn("Whisper rescued this transcript.", note)
        self.assertNotIn("Should never parse from HTML header", note)

    def test_downloaded_wiz_subtitle_file_is_rejected(self):
        info = {"title": "Downloaded WIZ", "duration": 120}
        ns, helpers = self.build_namespace(
            info=info,
            subtitle_files={"en.vtt": WIZ_PAYLOAD},
            whisper_text="Fallback transcript after bad subtitle file.",
        )

        self.assertTrue(self.run_youtube(ns))
        self.assertEqual(len(helpers.whisper_calls), 1)
        note = (self.notes_dir / "Downloaded WIZ.md").read_text(encoding="utf-8")
        self.assertIn("Fallback transcript after bad subtitle file.", note)
        self.assertNotIn("WIZ_global_data", note)
        self.assertEqual(list(self.raw_dir.glob("yt_sub.*")), [])

    def test_visual_only_music_video_writes_clean_visual_note(self):
        info = {"title": "Instrumental Music Video", "duration": 30}
        ns, helpers = self.build_namespace(
            info=info,
            whisper_text="",
            visual_text="ON-SCREEN LYRICS",
        )

        result = self.run_youtube(ns, preferred_method="auto", video_visual="ocr")
        self.assertTrue(result)
        self.assertEqual(len(helpers.visual_calls), 1)
        note = (self.notes_dir / "Instrumental Music Video.md").read_text(
            encoding="utf-8"
        )
        self.assertEqual(
            note,
            "# Instrumental Music Video\n\n## On-screen Visual Text\n\nON-SCREEN LYRICS",
        )
        self.assertNotIn("No content extracted.", note)
        self.assertNotIn("tags:", note)
        self.assertNotIn("@tags", note)

    def test_double_empty_extraction_returns_false_without_creating_note(self):
        info = {"title": "Empty Extraction Video", "duration": 30}
        ns, helpers = self.build_namespace(info=info, whisper_text="", visual_text="")

        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            result = self.run_youtube(ns, preferred_method="auto", video_visual="ocr")

        self.assertFalse(result)
        self.assertIn("ERROR:", stdout.getvalue())
        self.assertEqual(list(self.notes_dir.glob("*.md")), [])
        self.assertEqual(len(helpers.visual_calls), 1)

    def test_garbage_winner_text_is_guarded_before_writing_note(self):
        info = {"title": "Garbage Winner", "duration": 30}
        ns, _ = self.build_namespace(info=info, whisper_text=WIZ_PAYLOAD, visual_text="")

        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            result = self.run_youtube(ns)

        self.assertFalse(result)
        self.assertEqual(list(self.notes_dir.glob("*.md")), [])

    def test_process_youtube_vision_mode_passes_through_and_writes_clean_note(self):
        info = {"title": "Vision Mode Video", "duration": 30}
        summary = (
            "### Keyframe 1 (frame-0001.jpg)\n\n"
            "**AI Vision Summary:** Diagram of the pipeline."
        )
        ns, helpers = self.build_namespace(
            info=info,
            whisper_text="Spoken transcript from audio.",
            visual_text=summary,
        )

        result = self.run_youtube(
            ns, preferred_method="whisper", video_visual="vision"
        )
        self.assertTrue(result)
        self.assertEqual(len(helpers.visual_calls), 1)
        self.assertEqual(helpers.visual_calls[0][2], "vision")
        note = (self.notes_dir / "Vision Mode Video.md").read_text(encoding="utf-8")
        self.assertIn("Spoken transcript from audio.", note)
        self.assertIn("## On-screen Visual Text", note)
        self.assertIn("Diagram of the pipeline.", note)
        for marker in ("tags:", "@tags", "WIZ_global_data", "ytcfg.set"):
            self.assertNotIn(marker, note)

    def test_process_web_url_fallback_rejects_js_dump(self):
        class FakeAsyncCrawler:
            def __init__(self, *args, **kwargs):
                pass

            async def __aenter__(self):
                raise RuntimeError("browser unavailable")

            async def __aexit__(self, *exc):
                return False

        fake_urllib, calls = make_fake_urllib(
            lambda request: FakeResponse(WIZ_PAYLOAD, "text/html; charset=utf-8")
        )
        ns = load_extractor_namespace(
            urllib=fake_urllib,
            AsyncWebCrawler=FakeAsyncCrawler,
            _build_crawl4ai_run_config=lambda: SimpleNamespace(),
        )
        # Crawl4AI failure falls back to urllib; the WIZ JS dump must never
        # be written as a fallback web note.
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            result = ns["process_web_url"](
                "https://example.com/page", self.raw_dir, self.notes_dir
            )
        self.assertFalse(result)
        self.assertEqual(list(self.notes_dir.glob("*.md")), [])
        self.assertTrue(calls)
        self.assertIn("ERROR", stdout.getvalue())


if __name__ == "__main__":
    unittest.main()
