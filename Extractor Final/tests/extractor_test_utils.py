"""Test helpers that load selected extractor functions without bootstrapping.

``Extractor Final/master_extractor.py`` intentionally bootstraps a virtualenv
and imports heavy ML dependencies at module import time. The unit tests only
need the pure parsing/routing functions, so they extract those AST nodes and
execute them in a controlled namespace.
"""

from __future__ import annotations

import ast
import base64
import gc
import html
import importlib.util
import io
import json
import logging
import os
import re
import shutil
import subprocess
import sys
import time
import traceback
import urllib
import urllib.request
from pathlib import Path
from types import ModuleType

REPO_ROOT = Path(__file__).resolve().parents[2]
EXTRACTOR_PATH = REPO_ROOT / "Extractor Final" / "master_extractor.py"
STAGE_SCRIPT_PATH = REPO_ROOT / "scripts" / "stage-chatterbox-nano.py"

FUNCTION_NAMES = {
    "_markdown_plain_line",
    "_wiki_heading_title",
    "sanitize_web_markdown",
    "_contains_html_or_js_markers",
    "is_html_or_js_garbage",
    "clean_vtt_text",
    "_response_content_type",
    "_fetch_caption_url_text",
    "_parse_json3_caption_text",
    "_caption_format_priority",
    "_downloaded_caption_files",
    "_cleanup_downloaded_caption_files",
    "_parse_downloaded_caption_files",
    "_fetch_native_captions_from_info_urls",
    "count_meaningful_words",
    "native_captions_meet_quality_threshold",
    "inspect_text_quality",
    "select_best_extract_locally",
    "safe_write_file",
    "sanitize_filename",
    "_download_youtube_visual_video",
    "_extract_youtube_visual_text",
    "process_youtube_url",
    "process_web_url",
    "_load_vision_config_from_env",
    "_select_keyframes_evenly",
    "_encode_frame_for_vision",
    "_vision_endpoint",
    "_vision_request_payload",
    "_parse_vision_response",
    "_request_vision_summary",
    "_extract_video_keyframes",
    "analyze_video_visual",
    "_flush_logging_and_streams",
    "_main_entrypoint",
}

ASSIGNMENT_NAMES = {
    "_WIKI_UI_LINES",
    "_WIKI_TRAILING_SECTIONS",
    "_WIKI_SIGNALS",
    "_HEADING_RE",
    "_EDIT_TOKEN_RE",
    "_CITATION_RE",
    "_NAVBOX_MARKER_RE",
    "_HTML_JS_PREFIX_LIMIT",
    "_HTML_JS_MARKERS",
    "_BROWSER_USER_AGENT",
    "_CAPTION_FORMAT_PRIORITY",
    "WEB_CHROME_TAGS",
    "MAX_VISION_KEYFRAMES",
    "VISION_FRAME_MAX_DIM",
    "VISION_REQUEST_TIMEOUT_SECONDS",
    "VISION_RAW_FRAME_MAX_BYTES",
}


class DummyTqdm:
    """Minimal context manager/progress stand-in for tqdm."""

    def __init__(self, *args, **kwargs):
        self.n = 0

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False

    def update(self, *args, **kwargs):
        pass

    def close(self):
        pass

    def refresh(self):
        pass


def load_extractor_namespace(**overrides):
    """Load selected master_extractor functions into a fresh namespace."""
    source = EXTRACTOR_PATH.read_text(encoding="utf-8")
    tree = ast.parse(source)
    selected = []
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name in FUNCTION_NAMES:
            selected.append(node)
        elif isinstance(node, ast.Assign):
            if any(
                isinstance(target, ast.Name) and target.id in ASSIGNMENT_NAMES
                for target in node.targets
            ):
                selected.append(node)
        elif isinstance(node, ast.AnnAssign):
            if isinstance(node.target, ast.Name) and node.target.id in ASSIGNMENT_NAMES:
                selected.append(node)

    module = ast.Module(body=selected, type_ignores=[])
    ast.fix_missing_locations(module)

    namespace = {
        "__name__": "master_extractor_test_shim",
        "re": re,
        "html": html,
        "json": json,
        "os": os,
        "sys": sys,
        "time": time,
        "gc": gc,
        "base64": base64,
        "io": io,
        "logging": logging,
        "traceback": traceback,
        "shutil": shutil,
        "subprocess": subprocess,
        "urllib": urllib,
        "Path": Path,
        "tqdm": DummyTqdm,
        "DOWNLOADS_DIR": Path(os.environ.get("TEMP", "/tmp")) / "prism_test_downloads",
    }
    exec(compile(module, str(EXTRACTOR_PATH), "exec"), namespace)
    namespace.update(overrides)
    return namespace


def load_stage_module() -> ModuleType:
    """Import scripts/stage-chatterbox-nano.py as a module without running main."""
    module_name = "stage_chatterbox_nano_test_module"
    spec = importlib.util.spec_from_file_location(module_name, STAGE_SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Could not load {STAGE_SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = module
    spec.loader.exec_module(module)
    return module
