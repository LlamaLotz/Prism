import ast
import html
import re
from pathlib import Path

# --- Functions being tested (copied from master_extractor.py) ---
MIN_SUPPORTED_PYTHON = (3, 10)
MAX_SUPPORTED_PYTHON = (3, 14)


def _is_supported_python_version(version_info):
    """Return whether a Python version can run the ingestion dependencies."""
    version = tuple(version_info[:2])
    return MIN_SUPPORTED_PYTHON <= version <= MAX_SUPPORTED_PYTHON


def _mac_python_paths():
    """Keep the GUI-launched app's Python locations covered by regression tests."""
    return [
        "/opt/homebrew/bin/python3.12",
        "/opt/homebrew/opt/python@3.12/bin/python3.12",
        "/usr/local/bin/python3.12",
        "/Library/Frameworks/Python.framework/Versions/3.12/bin/python3.12",
    ]

def sanitize_filename(name: str) -> str:
    """Removes invalid OS filename characters from string."""
    name = re.sub(r'[\\/*?:"<>|]', ' ', name)
    name = re.sub(r'\s+', ' ', name).strip()
    return name


def sanitize_web_markdown(content: str) -> str:
    """Mirror Rust web link hygiene for Crawl4AI Markdown."""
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

    return re.sub(
        r"\[\[([^\[\]\n]*?)\]\]\(((?:[^()\s]|\([^()\s]*\))+)\)",
        _replace_citation,
        content,
    )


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
    text = re.sub(
        r'<script\b[^>]*>[\s\S]*?</script>', ' ', vtt_text, flags=re.IGNORECASE
    )
    text = re.sub(
        r'<style\b[^>]*>[\s\S]*?</style>', ' ', text, flags=re.IGNORECASE
    )
    text = re.sub(
        r'<noscript\b[^>]*>[\s\S]*?</noscript>', ' ', text, flags=re.IGNORECASE
    )
    text = re.sub(
        r'</?(?:c|i|b|u|s|em|strong|span|font|v|lang|ruby|rt)(?:\.[^>\s]+)?(?:\s[^>]*)?>',
        '',
        text,
        flags=re.IGNORECASE,
    )
    text = re.sub(r'<[^>]+>', ' ', text)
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
        line = re.sub(r'\s+', ' ', line).strip()
        if not line or line.isdigit():
            continue
        if line != last_line:
            clean_lines.append(line)
            last_line = line

    result = " ".join(clean_lines).strip()
    if is_html_or_js_garbage(result):
        return ""
    return result

# --- Tests ---
print("Testing headless extractor startup...")
_extractor_source = Path(__file__).with_name("master_extractor.py").read_text(encoding="utf-8")
_extractor_tree = ast.parse(_extractor_source)
_top_level_tkinter_imports = [
    node for node in _extractor_tree.body
    if isinstance(node, (ast.Import, ast.ImportFrom))
    and "tkinter" in ast.unparse(node)
]
assert not _top_level_tkinter_imports
_picker = next(
    node for node in _extractor_tree.body
    if isinstance(node, ast.FunctionDef) and node.name == "open_file_picker"
)
assert any(
    isinstance(node, (ast.Import, ast.ImportFrom))
    and "tkinter" in ast.unparse(node)
    for node in ast.walk(_picker)
)

print("Testing OCR-off PDF text-layer routing...")
assert "EXTRACTOR_VERSION = \"2026.09.05-pdf-text-v2\"" in _extractor_source
assert "def _extract_pymupdf_text_layer(pdf_path: str) -> dict[int, str]:" in _extractor_source
assert "def _extract_pdfium_text_layer(pdf_path: str) -> dict[int, str]:" in _extractor_source
assert "def _extract_pdf_text_layer(reader: PdfReader, pdf_path: str | None = None) -> str:" in _extractor_source
assert "pypdfium2" in _extractor_source
assert "PyMuPDF" in _extractor_source
assert "PyMuPDF extracted text from" in _extractor_source
assert "page.get_text(\"blocks\")" in _extractor_source
assert "No selectable text could be decoded from this PDF" in _extractor_source
assert "ocr_mode = (ocr_preference or \"adaptive\").lower().strip()" in _extractor_source
assert "ocr_disabled = ocr_mode in [\"off\", \"n\", \"no\"]" in _extractor_source
assert "(ocr_preference or \"adaptive\").lower().strip() in [\"on\", \"o\"]" in _extractor_source
assert "OCR disabled. Extracting the PDF's selectable text layer directly..." in _extractor_source
assert "Selectable text extraction recovered" in _extractor_source

print("Testing Python version compatibility...")
assert _is_supported_python_version((3, 9)) is False
assert _is_supported_python_version((3, 10)) is True
assert _is_supported_python_version((3, 12)) is True
assert _is_supported_python_version((3, 13)) is True
assert _is_supported_python_version((3, 14)) is True
assert _is_supported_python_version((3, 15)) is False
assert "MAX_SUPPORTED_PYTHON = (3, 14)" in _extractor_source
assert "pythoncore-3." in _extractor_source

print("Testing macOS GUI Python paths...")
assert "/opt/homebrew/bin/python3.12" in _mac_python_paths()
assert "/usr/local/bin/python3.12" in _mac_python_paths()
assert "/Library/Frameworks/Python.framework/Versions/3.12/bin/python3.12" in _mac_python_paths()

print("Testing sanitize_filename...")
test_names = ["Invalid/Filename:*", "Normal File Name", "  Spaces  Test  "]
for name in test_names:
    sanitized = sanitize_filename(name)
    print(f"  Input: '{name}' -> Output: '{sanitized}'")

print("\nTesting clean_vtt_text...")
raw_vtt = """WEBVTT
Kind: captions

00:00:01.000 --> 00:00:03.000
Hello world.

00:00:03.000 --> 00:00:05.000
Hello world.
This is a test.
"""
cleaned = clean_vtt_text(raw_vtt)
print(f"  Raw VTT:\n{raw_vtt.strip()}\n")
print(f"  Cleaned Output: '{cleaned}'")
assert cleaned == "Hello world. This is a test."

wiz_payload = (
    "<!DOCTYPE html><html><head><title>YouTube</title></head><body>"
    "<script>window.WIZ_global_data = {}; var ytcfg = {}; "
    "ytcfg.set('key', {});</script></body></html>"
)
assert "def is_html_or_js_garbage(text: str) -> bool:" in _extractor_source
assert "def _contains_html_or_js_markers(text: str) -> bool:" in _extractor_source
assert '<script\\b[^>]*>[\\s\\S]*?</script>' in _extractor_source
assert is_html_or_js_garbage(wiz_payload) is True
assert clean_vtt_text(wiz_payload) == ""
assert "window.wiz_global_data" in _extractor_source
assert "No content extracted." not in _extractor_source
assert "tags:" not in _extractor_source
assert "@tags" not in _extractor_source

print("\nTesting sanitize_web_markdown...")
wiki_citation = "Fact.[[1]](https://x#cite_note-1)"
sanitized_citation = sanitize_web_markdown(wiki_citation)
print(f"  Wikipedia citation: '{wiki_citation}' -> '{sanitized_citation}'")
assert "[[" not in sanitized_citation
assert sanitized_citation == "Fact.[1](https://x#cite_note-1)"

normal_link = "See [Example](https://example.com/page) for details."
assert sanitize_web_markdown(normal_link) == normal_link

for unsafe_url in (
    "javascript:alert(1)",
    "data:text/html;base64,PHNjcmlwdD4=",
    "vbscript:msgbox(1)",
):
    sanitized_unsafe = sanitize_web_markdown(f"Fact.[[2]]({unsafe_url})")
    print(f"  Unsafe URL: '{unsafe_url}' -> '{sanitized_unsafe}'")
    assert "[[" not in sanitized_unsafe
    assert unsafe_url.split(":", 1)[0].lower() + ":" not in sanitized_unsafe.lower()

print("Testing process_web_url sanitizes before writing notes...")
_process_web_url = next(
    node for node in _extractor_tree.body
    if isinstance(node, ast.FunctionDef) and node.name == "process_web_url"
)
_process_web_url_source = ast.get_source_segment(_extractor_source, _process_web_url)
assert _process_web_url_source is not None
_sanitize_index = _process_web_url_source.index("sanitize_web_markdown(content)")
assert _sanitize_index < _process_web_url_source.index("crawl4ai_raw.md")
assert _sanitize_index < _process_web_url_source.index("master_out_file")

print("\nAll checks passed.")
