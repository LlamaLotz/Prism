#!/usr/bin/env python3
"""Generate Prism's branded Windows and macOS installer artwork.

Run from anywhere with Pillow installed:
    python scripts/generate-installer-assets.py

Outputs (deterministic, no network, no random numbers):
    src-tauri/windows/installer-sidebar.bmp   164x314  24-bit uncompressed BMP
    src-tauri/windows/installer-header.bmp    150x57   24-bit uncompressed BMP
    src-tauri/windows/wix-banner.bmp          493x58   24-bit uncompressed BMP
    src-tauri/windows/wix-dialog.bmp          493x312  24-bit uncompressed BMP
    src-tauri/windows/dmg-background.png      660x400  RGB PNG (2x supersampled)

Design contract - lane: Precision software.
  Obsidian instrument panel  #0B0F17 -> #131C2E with a restrained prism bloom
  Frosted studio canvas      #F4F6FA -> #ECEFF6, drafting grid, spectrum accent
  Ink on white               #0F172A on #FFFFFF (17.9:1)
  Light on obsidian          #FFFFFF on <= #16243A (>= 12:1)
  Secondary copy             #9FC4EC on obsidian, #475569 on frost
  Sky accent                 #1F7FE0 -> #42B8FF
  Type                       Inter (repo Fonts/), clean system fallbacks
  Spacing                    4, 8, 12, 16, 24, 32, 48, 64, 96
  Radii                      26px pedestal cards, 1px hairline borders

The script also verifies file dimensions/headers and measures the real
foreground/background contrast of every text region before returning.
"""

from __future__ import annotations

import colorsys
import math
import struct
import sys
from pathlib import Path
from typing import Callable, Iterable, Sequence

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
WINDOWS_DIR = ROOT / "src-tauri" / "windows"
LOGO_DIR = ROOT / "Logo's"
FONT_DIR = ROOT / "Fonts" / "Inter" / "static"

# High-resolution transparent brand marks.  The dark-mode mark carries its own
# soft rim light for obsidian panels; the light-mode mark has crisp blue edges
# that stay legible on pure white.
LOGO_DARK = (
    LOGO_DIR
    / "Dark Mode"
    / "PNG"
    / "With Rainbow"
    / "Transparent"
    / "2X"
    / "Blue AC@2x.png"
)
LOGO_LIGHT = (
    LOGO_DIR
    / "Light Mode"
    / "Transparent"
    / "PNG"
    / "With Rainbow"
    / "2x"
    / "Blue OC@2x.png"
)

FONT_FILES = {
    "bold": [
        FONT_DIR / "Inter_28pt-Bold.ttf",
        FONT_DIR / "Inter_24pt-Bold.ttf",
        FONT_DIR / "Inter_18pt-Bold.ttf",
    ],
    "semibold": [
        FONT_DIR / "Inter_28pt-SemiBold.ttf",
        FONT_DIR / "Inter_24pt-SemiBold.ttf",
        FONT_DIR / "Inter_18pt-SemiBold.ttf",
    ],
    "medium": [
        FONT_DIR / "Inter_28pt-Medium.ttf",
        FONT_DIR / "Inter_24pt-Medium.ttf",
        FONT_DIR / "Inter_18pt-Medium.ttf",
    ],
    "regular": [
        FONT_DIR / "Inter_28pt-Regular.ttf",
        FONT_DIR / "Inter_24pt-Regular.ttf",
        FONT_DIR / "Inter_18pt-Regular.ttf",
    ],
}

FONT_FALLBACKS = {
    "bold": [
        "C:/Windows/Fonts/segoeuib.ttf",
        "C:/Windows/Fonts/arialbd.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ],
    "semibold": [
        "C:/Windows/Fonts/segoeuib.ttf",
        "C:/Windows/Fonts/arialbd.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ],
    "medium": [
        "C:/Windows/Fonts/segoeui.ttf",
        "C:/Windows/Fonts/arial.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ],
    "regular": [
        "C:/Windows/Fonts/segoeui.ttf",
        "C:/Windows/Fonts/arial.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ],
}

# Brand palette (all values are sRGB 0-255 tuples).
OBSIDIAN_TOP = (11, 15, 23)      # #0B0F17
OBSIDIAN_BOTTOM = (19, 28, 46)   # #131C2E
INK = (15, 23, 42)               # #0F172A
WHITE = (255, 255, 255)
SKY_SUBTITLE = (159, 196, 236)   # #9FC4EC
SLATE_SUBTITLE = (71, 85, 105)   # #475569
FROST_TOP = (244, 246, 250)      # #F4F6FA
FROST_BOTTOM = (236, 239, 246)   # #ECEFF6
CARD_BORDER = (210, 222, 236)    # #D2DEEC
FINDER_LABEL_DARK = (29, 29, 31)  # macOS Light Mode Finder label ink
SKY_ARROW_LEFT = (31, 127, 224)   # #1F7FE0
SKY_ARROW_RIGHT = (66, 184, 255)  # #42B8FF
HAIRLINE_BLUE = (124, 190, 255)   # #7CBEFF

SIDEBAR_SIZE = (164, 314)
HEADER_SIZE = (150, 57)
WIX_BANNER_SIZE = (493, 58)
WIX_DIALOG_SIZE = (493, 312)
DMG_SIZE = (660, 400)
DMG_APP_POSITION = (180, 225)
DMG_FOLDER_POSITION = (480, 225)
DMG_ARROW_CENTER = (330, 225)


# ---------------------------------------------------------------------------
# Color and contrast helpers
# ---------------------------------------------------------------------------


def clamp_byte(value: float) -> int:
    return max(0, min(255, int(round(value))))


def lerp_rgb(a: Sequence[int], b: Sequence[int], t: float) -> tuple[int, int, int]:
    t = max(0.0, min(1.0, t))
    return tuple(clamp_byte(a[i] + (b[i] - a[i]) * t) for i in range(3))


def _linear_channel(channel: int) -> float:
    c = channel / 255.0
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def relative_luminance(rgb: Sequence[int]) -> float:
    r, g, b = rgb[:3]
    return (
        0.2126 * _linear_channel(r)
        + 0.7152 * _linear_channel(g)
        + 0.0722 * _linear_channel(b)
    )


def contrast_ratio(fg: Sequence[int], bg: Sequence[int]) -> float:
    l1 = relative_luminance(fg)
    l2 = relative_luminance(bg)
    lighter, darker = max(l1, l2), min(l1, l2)
    return (lighter + 0.05) / (darker + 0.05)


def hex_rgb(rgb: Sequence[int]) -> str:
    return "#{:02X}{:02X}{:02X}".format(rgb[0], rgb[1], rgb[2])


# ---------------------------------------------------------------------------
# Drawing helpers (all shapes/text are drawn at `scale`x and downsampled)
# ---------------------------------------------------------------------------


def vertical_gradient_rgb(
    size: tuple[int, int], top: Sequence[int], bottom: Sequence[int]
) -> Image.Image:
    width, height = size
    image = Image.new("RGB", size)
    draw = ImageDraw.Draw(image)
    for y in range(height):
        t = y / max(1, height - 1)
        draw.line([(0, y), (width - 1, y)], fill=lerp_rgb(top, bottom, t))
    return image


def horizontal_gradient_rgb(
    size: tuple[int, int],
    x_start: float,
    x_end: float,
    left: Sequence[int],
    right: Sequence[int],
) -> Image.Image:
    width, height = size
    image = Image.new("RGB", size, tuple(left))
    draw = ImageDraw.Draw(image)
    x0 = max(0, min(width - 1, int(round(x_start))))
    x1 = max(x0 + 1, min(width, int(round(x_end))))
    for x in range(x0, x1):
        t = (x - x0) / max(1, x1 - x0 - 1)
        draw.line([(x, 0), (x, height - 1)], fill=lerp_rgb(left, right, t))
    if x1 < width:
        draw.rectangle([x1, 0, width - 1, height - 1], fill=tuple(right))
    return image


def soft_layer(
    size: tuple[int, int],
    color: Sequence[int],
    painter: Callable[[ImageDraw.ImageDraw], None],
    blur: float,
    opacity: float = 1.0,
) -> Image.Image:
    """Return a colored RGBA layer whose alpha mask comes from ``painter``.

    Blurring the mask instead of the RGBA pixels avoids dark fringes around
    soft glows and shadows.
    """
    mask = Image.new("L", size, 0)
    painter(ImageDraw.Draw(mask))
    if blur and blur > 0:
        mask = mask.filter(ImageFilter.GaussianBlur(blur))
    if opacity != 1.0:
        mask = mask.point(lambda value: clamp_byte(value * opacity))
    layer = Image.new("RGBA", size, tuple(color) + (0,))
    layer.putalpha(mask)
    return layer


def composite(canvas: Image.Image, layer: Image.Image) -> Image.Image:
    return Image.alpha_composite(canvas, layer)


def load_mark(path: Path, target_height: float) -> Image.Image:
    """Load a high-res Prism mark, trim transparent air, and scale crisply."""
    if not path.exists():
        raise FileNotFoundError(f"Missing Prism logo asset: {path}")
    image = Image.open(path).convert("RGBA")
    bbox = image.getchannel("A").getbbox()
    if bbox:
        image = image.crop(bbox)
    target_h = max(1, int(round(target_height)))
    target_w = max(1, int(round(image.width * (target_h / image.height))))
    return image.resize((target_w, target_h), Image.Resampling.LANCZOS)


def _font_candidates(weight: str) -> Iterable[Path]:
    for candidate in FONT_FILES.get(weight, FONT_FILES["regular"]):
        if candidate.exists():
            yield candidate
    for fallback in FONT_FALLBACKS.get(weight, FONT_FALLBACKS["regular"]):
        path = Path(fallback)
        if path.exists():
            yield path


def get_font(weight: str, size_px: float) -> ImageFont.FreeTypeFont:
    size = max(1, int(round(size_px)))
    for path in _font_candidates(weight):
        try:
            return ImageFont.truetype(str(path), size)
        except OSError:
            continue
    try:
        return ImageFont.load_default(size=size)
    except TypeError:  # older Pillow without sized default font
        return ImageFont.load_default()


def _layout_text(
    font: ImageFont.FreeTypeFont, text: str, tracking: float
) -> dict:
    advances = [float(font.getlength(ch)) for ch in text]
    x = 0.0
    boxes: list[tuple[float, float, float, float]] = []
    for ch, advance in zip(text, advances):
        box = font.getbbox(ch, anchor="ls")
        if box[2] > box[0] and box[3] > box[1]:
            boxes.append((x + box[0], box[1], x + box[2], box[3]))
        x += advance + tracking
    if boxes:
        ink = (
            min(b[0] for b in boxes),
            min(b[1] for b in boxes),
            max(b[2] for b in boxes),
            max(b[3] for b in boxes),
        )
    else:
        ink = (0.0, 0.0, 0.0, 0.0)
    return {
        "advances": advances,
        "advance": sum(advances) + tracking * max(0, len(text) - 1),
        "ink": ink,
    }


def make_text_layer(
    size: tuple[int, int],
    font: ImageFont.FreeTypeFont,
    text: str,
    *,
    fill: Sequence[int],
    tracking: float = 0.0,
    center_x: float | None = None,
    center_y: float | None = None,
    ink_left_x: float | None = None,
    left_x: float | None = None,
    baseline_y: float | None = None,
) -> tuple[Image.Image, tuple[float, float, float, float]]:
    """Draw tracked text onto a transparent layer, returning absolute ink bounds."""
    layout = _layout_text(font, text, tracking)
    ink_l, ink_t, ink_r, ink_b = layout["ink"]
    if ink_left_x is not None:
        origin_x = ink_left_x - ink_l
    elif left_x is not None:
        origin_x = left_x
    elif center_x is not None:
        origin_x = center_x - (ink_l + ink_r) / 2.0
    else:
        origin_x = 0.0
    if baseline_y is not None:
        base_y = baseline_y
    elif center_y is not None:
        base_y = center_y - (ink_t + ink_b) / 2.0
    else:
        base_y = 0.0

    layer = Image.new("RGBA", size, (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    x = origin_x
    rgba_fill = tuple(fill[:3]) + (255,)
    for ch, advance in zip(text, layout["advances"]):
        draw.text((x, base_y), ch, font=font, fill=rgba_fill, anchor="ls")
        x += advance + tracking
    absolute_ink = (
        origin_x + ink_l,
        base_y + ink_t,
        origin_x + ink_r,
        base_y + ink_b,
    )
    return layer, absolute_ink


def snapshot_final(canvas: Image.Image, final_size: tuple[int, int]) -> Image.Image:
    return canvas.convert("RGB").resize(final_size, Image.Resampling.LANCZOS)


def _pixels(image: Image.Image) -> Sequence[tuple[int, ...]]:
    """Pillow 12+ replacement for getdata(), with older-Pillow fallback."""
    getter = getattr(image, "get_flattened_data", None)
    if getter is not None:
        return getter()
    return image.getdata()


def worst_case_contrast(
    fg_rgb: Sequence[int],
    background_rgb: Image.Image,
    box: tuple[float, float, float, float],
    light_text: bool,
) -> tuple[float, tuple[int, int, int]]:
    """Measure contrast against the least favourable pixel inside ``box``."""
    width, height = background_rgb.size
    left = max(0, min(width - 1, int(math.floor(box[0]))))
    top = max(0, min(height - 1, int(math.floor(box[1]))))
    right = max(left + 1, min(width, int(math.ceil(box[2]))))
    bottom = max(top + 1, min(height, int(math.ceil(box[3]))))
    pixels = list(_pixels(background_rgb.crop((left, top, right, bottom))))
    if light_text:
        worst = max(pixels, key=relative_luminance)
    else:
        worst = min(pixels, key=relative_luminance)
    return contrast_ratio(fg_rgb, worst), worst


def add_text_checked(
    canvas: Image.Image,
    layer: Image.Image,
    work_ink_bbox: tuple[float, float, float, float],
    *,
    canvas_before_text: Image.Image,
    final_size: tuple[int, int],
    scale: int,
    fg_rgb: Sequence[int],
    minimum: float,
    light_text: bool,
    label: str,
    checks: list[dict],
) -> Image.Image:
    """Verify measured contrast on the final-resolution background, then composite."""
    final_box = tuple(value / scale for value in work_ink_bbox)
    ratio, worst_bg = worst_case_contrast(
        fg_rgb, canvas_before_text, final_box, light_text
    )
    checks.append(
        {
            "label": label,
            "ratio": ratio,
            "minimum": minimum,
            "worst_bg": worst_bg,
        }
    )
    if ratio + 1e-6 < minimum:
        raise AssertionError(
            f"{label}: measured contrast {ratio:.2f}:1 is below {minimum:.1f}:1 "
            f"(worst background {hex_rgb(worst_bg)})"
        )
    return composite(canvas, layer)


# ---------------------------------------------------------------------------
# Windows obsidian panel (sidebar + WiX dialog left panel)
# ---------------------------------------------------------------------------


def render_obsidian_panel(
    height: int, *, label: str, scale: int = 4
) -> tuple[Image.Image, list[dict]]:
    width = 164
    work = (width * scale, height * scale)
    canvas = vertical_gradient_rgb(work, OBSIDIAN_TOP, OBSIDIAN_BOTTOM).convert("RGBA")
    checks: list[dict] = []

    logo_cy = height * 0.280

    def ellipse_layer(
        color: Sequence[int],
        cx: float,
        cy: float,
        rx: float,
        ry: float,
        blur: float,
        opacity: float,
    ) -> Image.Image:
        def paint(draw: ImageDraw.ImageDraw) -> None:
            draw.ellipse(
                [
                    (cx - rx) * scale,
                    (cy - ry) * scale,
                    (cx + rx) * scale,
                    (cy + ry) * scale,
                ],
                fill=255,
            )

        return soft_layer(work, color, paint, blur * scale, opacity)

    # Restrained prism bloom: cool blue light with cyan, indigo and a whisper
    # of warm spectrum behind the emblem.  It fades before the wordmark so
    # white type keeps its >12:1 contrast.
    for color, cx, cy, rx, ry, blur, opacity in (
        ((59, 130, 246), 82, logo_cy + 2, 82, 88, 24, 0.24),
        ((34, 211, 238), 68, logo_cy - 6, 40, 34, 18, 0.12),
        ((139, 92, 246), 97, logo_cy + 9, 38, 42, 18, 0.14),
        ((245, 158, 11), 101, logo_cy - 26, 20, 16, 14, 0.07),
        ((45, 212, 191), 65, logo_cy + 22, 24, 20, 14, 0.07),
    ):
        canvas = composite(
            canvas, ellipse_layer(color, cx, cy, rx, ry, blur, opacity)
        )

    # Crisp Prism mark, generous side padding (never clipped at panel edges).
    mark = load_mark(LOGO_DARK, 80 * scale)
    mark_x = (work[0] - mark.width) // 2
    mark_y = int(round(logo_cy * scale - mark.height / 2.0))
    side_padding = 44 * scale
    if mark_x < side_padding or work[0] - (mark_x + mark.width) < side_padding:
        raise AssertionError(f"{label}: emblem lacks generous side padding")
    canvas.alpha_composite(mark, (mark_x, mark_y))

    # White PRISM wordmark, optically centered.
    word_font = get_font("bold", 26 * scale)
    word_layer, word_bbox = make_text_layer(
        work,
        word_font,
        "PRISM",
        fill=WHITE,
        tracking=4.4 * scale,
        center_x=(width / 2.0) * scale,
        center_y=round(height * 0.500) * scale,
    )
    bg_before_text = snapshot_final(canvas, (width, height))
    canvas = add_text_checked(
        canvas,
        word_layer,
        word_bbox,
        canvas_before_text=bg_before_text,
        final_size=(width, height),
        scale=scale,
        fg_rgb=WHITE,
        minimum=12.0,
        light_text=True,
        label=f"{label} PRISM wordmark",
        checks=checks,
    )

    # Subtle sky-tinted subtitle.
    sub_font = get_font("medium", 10 * scale)
    sub_layer, sub_bbox = make_text_layer(
        work,
        sub_font,
        "Connected Knowledge",
        fill=SKY_SUBTITLE,
        tracking=0.35 * scale,
        center_x=(width / 2.0) * scale,
        center_y=round(height * 0.585) * scale,
    )
    bg_before_text = snapshot_final(canvas, (width, height))
    canvas = add_text_checked(
        canvas,
        sub_layer,
        sub_bbox,
        canvas_before_text=bg_before_text,
        final_size=(width, height),
        scale=scale,
        fg_rgb=SKY_SUBTITLE,
        minimum=4.5,
        light_text=True,
        label=f"{label} subtitle",
        checks=checks,
    )

    # Delicate vertical hairline accent with a soft sky glow.
    y0 = round(height * 0.660) * scale
    y1 = round(height * 0.840) * scale
    x_col = (width // 2) * scale
    line_height = max(1, y1 - y0)

    glow_mask = Image.new("L", work, 0)
    ImageDraw.Draw(glow_mask).rectangle(
        [x_col, y0, x_col + scale - 1, y0 + line_height - 1], fill=255
    )
    glow_mask = glow_mask.filter(ImageFilter.GaussianBlur(2.6 * scale)).point(
        lambda value: clamp_byte(value * 0.45)
    )
    glow = Image.new("RGBA", work, (76, 155, 245, 0))
    glow.putalpha(glow_mask)
    canvas = composite(canvas, glow)

    strip = Image.new("RGBA", (scale, line_height), (0, 0, 0, 0))
    strip_px = strip.load()
    for yy in range(line_height):
        t = yy / max(1, line_height - 1)
        envelope = math.sin(math.pi * t) ** 0.75
        alpha = clamp_byte(envelope * 205)
        color = lerp_rgb(HAIRLINE_BLUE, (90, 167, 244), t)
        for xx in range(scale):
            strip_px[xx, yy] = color + (alpha,)
    line_layer = Image.new("RGBA", work, (0, 0, 0, 0))
    line_layer.paste(strip, (x_col, y0))
    canvas = composite(canvas, line_layer)

    final = canvas.convert("RGB").resize((width, height), Image.Resampling.LANCZOS)
    return final, checks


def build_installer_sidebar() -> tuple[Image.Image, list[dict]]:
    return render_obsidian_panel(
        SIDEBAR_SIZE[1], label="installer-sidebar"
    )


def build_wix_dialog() -> tuple[Image.Image, list[dict]]:
    panel, checks = render_obsidian_panel(WIX_DIALOG_SIZE[1], label="wix-dialog")
    width, height = WIX_DIALOG_SIZE
    final = Image.new("RGB", (width, height), WHITE)
    final.paste(panel, (0, 0))
    # The right 329px pane must stay pure white for WiX wizard text.
    right_pane = final.crop((panel.width, 0, width, height))
    if any(pixel != WHITE for pixel in _pixels(right_pane)):
        raise AssertionError("wix-dialog: right pane is not pure white")
    return final, checks


# ---------------------------------------------------------------------------
# Windows white header lockups (NSIS header + WiX banner)
# ---------------------------------------------------------------------------


def render_white_lockup(
    size: tuple[int, int],
    *,
    label: str,
    mark_height: float,
    font_size: float,
    tracking: float,
    gap: float,
    right_margin: float,
    min_left_margin: float,
    left_clear_px: int = 0,
    scale: int = 4,
) -> tuple[Image.Image, list[dict]]:
    width, height = size
    work = (width * scale, height * scale)
    canvas = Image.new("RGBA", work, WHITE + (255,))
    checks: list[dict] = []

    mark = load_mark(LOGO_LIGHT, mark_height * scale)
    font = get_font("bold", font_size * scale)
    layout = _layout_text(font, "PRISM", tracking * scale)
    ink_l, _ink_t, ink_r, _ink_b = layout["ink"]
    text_ink_width = ink_r - ink_l
    gap_px = gap * scale
    total_width = mark.width + gap_px + text_ink_width

    right_edge = (width - right_margin) * scale
    mark_x = int(round(right_edge - total_width))
    center_y = (height / 2.0) * scale
    mark_y = int(round(center_y - mark.height / 2.0))
    if mark_x < min_left_margin * scale:
        raise AssertionError(
            f"{label}: lockup starts at {mark_x / scale:.1f}px, "
            f"below the {min_left_margin}px margin"
        )
    if left_clear_px and mark_x < left_clear_px * scale:
        raise AssertionError(
            f"{label}: lockup intrudes into the clear left {left_clear_px}px"
        )

    text_ink_left = mark_x + mark.width + gap_px
    word_layer, word_bbox = make_text_layer(
        work,
        font,
        "PRISM",
        fill=INK,
        tracking=tracking * scale,
        ink_left_x=text_ink_left,
        center_y=center_y,
    )
    bg_before_text = snapshot_final(canvas, size)
    canvas = add_text_checked(
        canvas,
        word_layer,
        word_bbox,
        canvas_before_text=bg_before_text,
        final_size=size,
        scale=scale,
        fg_rgb=INK,
        minimum=15.0,
        light_text=False,
        label=f"{label} PRISM wordmark",
        checks=checks,
    )
    canvas.alpha_composite(mark, (mark_x, mark_y))

    final = canvas.convert("RGB").resize(size, Image.Resampling.LANCZOS)
    # Seamless white: the NSIS/WiX header area outside the artwork is #FFFFFF.
    if left_clear_px:
        clear = final.crop((0, 0, left_clear_px, height))
        if any(pixel != WHITE for pixel in _pixels(clear)):
            raise AssertionError(
                f"{label}: left {left_clear_px}px clear zone is not pure white"
            )
    return final, checks


def build_installer_header() -> tuple[Image.Image, list[dict]]:
    return render_white_lockup(
        HEADER_SIZE,
        label="installer-header",
        mark_height=34,
        font_size=15,
        tracking=1.5,
        gap=6.5,
        right_margin=11,
        min_left_margin=8,
    )


def build_wix_banner() -> tuple[Image.Image, list[dict]]:
    return render_white_lockup(
        WIX_BANNER_SIZE,
        label="wix-banner",
        mark_height=34,
        font_size=16,
        tracking=1.8,
        gap=7,
        right_margin=16,
        min_left_margin=24,
        left_clear_px=360,
    )


# ---------------------------------------------------------------------------
# macOS DMG background (2x supersampled -> 660x400 RGB PNG)
# ---------------------------------------------------------------------------


def spectrum_band_layer(
    work_size: tuple[int, int], scale: int, width: int, height: int
) -> Image.Image:
    """Layered prism-dispersion band across the header's top-center."""
    x0, x1 = 176, 484
    rgb = Image.new("RGB", work_size, FROST_TOP)
    draw = ImageDraw.Draw(rgb)
    for logical_x in range(x0, x1 + 1):
        t = (logical_x - x0) / max(1, x1 - x0)
        hue = 0.01 + 0.78 * t
        r, g, b = colorsys.hsv_to_rgb(hue, 0.72, 1.0)
        color = (
            clamp_byte(r * 255),
            clamp_byte(g * 255),
            clamp_byte(b * 255),
        )
        draw.rectangle(
            [logical_x * scale, 0, (logical_x + 1) * scale - 1, work_size[1] - 1],
            fill=color,
        )

    layer = rgb.convert("RGBA")

    def build_mask(cx: float, cy: float, rx: float, ry: float, blur: float, opacity: float) -> Image.Image:
        mask = Image.new("L", work_size, 0)
        ImageDraw.Draw(mask).ellipse(
            [
                (cx - rx) * scale,
                (cy - ry) * scale,
                (cx + rx) * scale,
                (cy + ry) * scale,
            ],
            fill=255,
        )
        mask = mask.filter(ImageFilter.GaussianBlur(blur * scale))
        return mask.point(lambda value: clamp_byte(value * opacity))

    # Wide whisper + tighter core concentration keep the accent readable as
    # a soft refraction, not a heavy rainbow sticker.
    wide = build_mask(width / 2.0, 63, 150, 27, 18, 0.16)
    core = build_mask(width / 2.0, 61, 96, 13, 11, 0.13)
    combined = ImageChops.add(wide, core)
    layer.putalpha(combined)
    return layer


def registration_marks_layer(
    work_size: tuple[int, int], scale: int, width: int, height: int
) -> Image.Image:
    layer = Image.new("RGBA", work_size, (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    color = (100, 116, 139, 85)
    arm = 5
    for cx, cy in (
        (24, 24),
        (width - 24, 24),
        (24, height - 24),
        (width - 24, height - 24),
    ):
        draw.rectangle(
            [
                (cx - arm) * scale,
                cy * scale,
                (cx + arm + 1) * scale - 1,
                cy * scale + scale - 1,
            ],
            fill=color,
        )
        draw.rectangle(
            [
                cx * scale,
                (cy - arm) * scale,
                cx * scale + scale - 1,
                (cy + arm + 1) * scale - 1,
            ],
            fill=color,
        )
    return layer


def drafting_grid_layer(
    work_size: tuple[int, int], scale: int, width: int, height: int
) -> Image.Image:
    layer = Image.new("RGBA", work_size, (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    minor = (148, 163, 184, 42)   # slate-400 at ~16%
    major = (128, 145, 170, 68)   # every fifth line is a touch stronger
    for x in range(28, width, 28):
        color = major if x % 140 == 0 else minor
        draw.rectangle(
            [x * scale, 0, x * scale + scale - 1, work_size[1] - 1], fill=color
        )
    for y in range(28, height, 28):
        color = major if y % 140 == 0 else minor
        draw.rectangle(
            [0, y * scale, work_size[0] - 1, y * scale + scale - 1], fill=color
        )
    return layer


def header_hairline_layer(
    work_size: tuple[int, int], scale: int, width: int, height: int
) -> Image.Image:
    x0, x1 = 84, width - 84
    y = 112
    strip_width = (x1 - x0) * scale
    strip = Image.new("RGBA", (strip_width, scale), (0, 0, 0, 0))
    pixels = strip.load()
    color = (148, 165, 188)
    for xx in range(strip_width):
        t = xx / max(1, strip_width - 1)
        envelope = math.sin(math.pi * t) ** 0.7
        alpha = clamp_byte(envelope * 135)
        for yy in range(scale):
            pixels[xx, yy] = color + (alpha,)
    layer = Image.new("RGBA", work_size, (0, 0, 0, 0))
    layer.paste(strip, (x0 * scale, y * scale))
    return layer


def frosted_card_layer(
    work_size: tuple[int, int],
    scale: int,
    cx: int,
    cy: int,
    *,
    card: int = 140,
    radius: int = 26,
) -> Image.Image:
    left = (cx - card // 2) * scale
    top = (cy - card // 2) * scale
    right = left + card * scale - 1
    bottom = top + card * scale - 1
    layer = Image.new("RGBA", work_size, (0, 0, 0, 0))

    # Soft ambient shadow (kept below the label band's 10:1 contrast floor).
    ambient_mask = Image.new("L", work_size, 0)
    ImageDraw.Draw(ambient_mask).rounded_rectangle(
        [left, top + 6 * scale, right, bottom + 6 * scale],
        radius=radius * scale,
        fill=255,
    )
    ambient_mask = ambient_mask.filter(
        ImageFilter.GaussianBlur(11 * scale)
    ).point(lambda value: clamp_byte(value * 0.10))
    ambient = Image.new("RGBA", work_size, (15, 23, 42, 0))
    ambient.putalpha(ambient_mask)
    layer = Image.alpha_composite(layer, ambient)

    # Tight contact shadow under the card lip.
    contact_mask = Image.new("L", work_size, 0)
    ImageDraw.Draw(contact_mask).rounded_rectangle(
        [left, top + 2 * scale, right, bottom + 2 * scale],
        radius=radius * scale,
        fill=255,
    )
    contact_mask = contact_mask.filter(
        ImageFilter.GaussianBlur(3 * scale)
    ).point(lambda value: clamp_byte(value * 0.07))
    contact = Image.new("RGBA", work_size, (15, 23, 42, 0))
    contact.putalpha(contact_mask)
    layer = Image.alpha_composite(layer, contact)

    # Translucent frosted fill lets the drafting grid ghost through.
    fill_mask = Image.new("L", work_size, 0)
    ImageDraw.Draw(fill_mask).rounded_rectangle(
        [left, top, right, bottom], radius=radius * scale, fill=255
    )
    fill_mask = fill_mask.point(lambda value: clamp_byte(value * 0.82))
    fill = Image.new("RGBA", work_size, (255, 255, 255, 0))
    fill.putalpha(fill_mask)
    layer = Image.alpha_composite(layer, fill)

    # 1 logical pixel border.
    border = Image.new("RGBA", work_size, (0, 0, 0, 0))
    ImageDraw.Draw(border).rounded_rectangle(
        [left, top, right, bottom],
        radius=radius * scale,
        outline=CARD_BORDER + (255,),
        width=scale,
    )
    layer = Image.alpha_composite(layer, border)
    return layer


def arrow_layer(
    work_size: tuple[int, int],
    scale: int,
    cx: int = DMG_ARROW_CENTER[0],
    cy: int = DMG_ARROW_CENTER[1],
) -> Image.Image:
    """Minimalist sky-blue drag arrow, mathematically centered on (cx, cy)."""
    stroke = 5.0
    half = stroke / 2.0
    tail = (cx - 30.5, float(cy))
    tip = (cx + 30.5, float(cy))
    head_base_x = float(cx + 14.0)
    head_dy = 11.5

    def scaled(point: tuple[float, float]) -> tuple[float, float]:
        return (point[0] * scale, point[1] * scale)

    mask = Image.new("L", work_size, 0)
    draw = ImageDraw.Draw(mask)
    stroke_px = max(1, int(round(stroke * scale)))
    radius_px = max(1, int(round(half * scale)))

    def dot(point: tuple[float, float]) -> None:
        x, y = scaled(point)
        draw.ellipse(
            [x - radius_px, y - radius_px, x + radius_px, y + radius_px], fill=255
        )

    draw.line([scaled(tail), scaled(tip)], fill=255, width=stroke_px)
    dot(tail)
    dot(tip)

    upper_base = (head_base_x, cy - head_dy)
    lower_base = (head_base_x, cy + head_dy)
    draw.line(
        [scaled(upper_base), scaled(tip), scaled(lower_base)],
        fill=255,
        width=stroke_px,
        joint="curve",
    )
    for point in (upper_base, lower_base, tip):
        dot(point)

    layer = Image.new("RGBA", work_size, (0, 0, 0, 0))

    # Soft blue-slate contact shadow.
    shadow_mask = mask.filter(ImageFilter.GaussianBlur(4.0 * scale)).point(
        lambda value: clamp_byte(value * 0.20)
    )
    shadow = Image.new("RGBA", work_size, (30, 64, 110, 0))
    shadow.putalpha(shadow_mask)
    shadow = ImageChops.offset(shadow, 0, int(round(3 * scale)))
    layer = Image.alpha_composite(layer, shadow)

    gradient = horizontal_gradient_rgb(
        work_size,
        (cx - 36) * scale,
        (cx + 36) * scale,
        SKY_ARROW_LEFT,
        SKY_ARROW_RIGHT,
    ).convert("RGBA")
    gradient.putalpha(mask)
    layer = Image.alpha_composite(layer, gradient)
    return layer


def build_dmg_background() -> tuple[Image.Image, list[dict]]:
    width, height = DMG_SIZE
    scale = 2
    work = (width * scale, height * scale)
    canvas = vertical_gradient_rgb(work, FROST_TOP, FROST_BOTTOM).convert("RGBA")
    checks: list[dict] = []

    # Architectural studio ground: drafting grid, registration marks, and a
    # quiet prism-dispersion glow across the top-center header.
    canvas = composite(canvas, drafting_grid_layer(work, scale, width, height))
    canvas = composite(
        canvas, registration_marks_layer(work, scale, width, height)
    )
    canvas = composite(canvas, spectrum_band_layer(work, scale, width, height))
    canvas = composite(canvas, header_hairline_layer(work, scale, width, height))

    # Header lockup (y: 28..112): emblem + bold obsidian "Prism" + slate cue.
    lockup_center_y = 59.0
    mark = load_mark(LOGO_LIGHT, 52 * scale)
    word_font = get_font("bold", 44 * scale)
    word_layout = _layout_text(word_font, "Prism", 0.0)
    word_ink_width = word_layout["ink"][2] - word_layout["ink"][0]
    gap = 13.0 * scale
    total_lockup_width = mark.width + gap + word_ink_width
    lockup_left = (work[0] - total_lockup_width) / 2.0
    mark_x = int(round(lockup_left))
    mark_y = int(round(lockup_center_y * scale - mark.height / 2.0))
    word_ink_left = lockup_left + mark.width + gap

    word_layer, word_bbox = make_text_layer(
        work,
        word_font,
        "Prism",
        fill=INK,
        tracking=0.0,
        ink_left_x=word_ink_left,
        center_y=lockup_center_y * scale,
    )
    bg_before_text = snapshot_final(canvas, DMG_SIZE)
    canvas = add_text_checked(
        canvas,
        word_layer,
        word_bbox,
        canvas_before_text=bg_before_text,
        final_size=DMG_SIZE,
        scale=scale,
        fg_rgb=INK,
        minimum=10.0,
        light_text=False,
        label="dmg-background Prism wordmark",
        checks=checks,
    )
    canvas.alpha_composite(mark, (mark_x, mark_y))

    sub_font = get_font("medium", 15 * scale)
    sub_layer, sub_bbox = make_text_layer(
        work,
        sub_font,
        "Drag Prism to Applications to install",
        fill=SLATE_SUBTITLE,
        tracking=0.2 * scale,
        center_x=(width / 2.0) * scale,
        center_y=97.0 * scale,
    )
    bg_before_text = snapshot_final(canvas, DMG_SIZE)
    canvas = add_text_checked(
        canvas,
        sub_layer,
        sub_bbox,
        canvas_before_text=bg_before_text,
        final_size=DMG_SIZE,
        scale=scale,
        fg_rgb=SLATE_SUBTITLE,
        minimum=4.5,
        light_text=False,
        label="dmg-background install cue",
        checks=checks,
    )

    # Frosted pedestals centered exactly behind the Finder icon positions.
    for cx, cy in (DMG_APP_POSITION, DMG_FOLDER_POSITION):
        canvas = composite(canvas, frosted_card_layer(work, scale, cx, cy))

    # Minimalist sky-blue directional arrow.
    canvas = composite(canvas, arrow_layer(work, scale))

    final = canvas.convert("RGB").resize(DMG_SIZE, Image.Resampling.LANCZOS)

    # Real contrast of macOS Finder's dark Light Mode labels over the label
    # band directly beneath each pedestal.
    for label_name, zone in (
        ("left app label zone", (95, 300, 265, 342)),
        ("right Applications label zone", (395, 300, 565, 342)),
    ):
        pixels = list(_pixels(final.crop(zone)))
        worst = min(pixels, key=relative_luminance)
        ratio = contrast_ratio(FINDER_LABEL_DARK, worst)
        checks.append(
            {
                "label": f"dmg-background {label_name}",
                "ratio": ratio,
                "minimum": 10.0,
                "worst_bg": worst,
            }
        )
        if ratio + 1e-6 < 10.0:
            raise AssertionError(
                f"DMG {label_name}: Finder dark-label contrast {ratio:.2f}:1 "
                f"is below 10:1 (worst background {hex_rgb(worst)})"
            )

    return final, checks


# ---------------------------------------------------------------------------
# Output verification and entry point
# ---------------------------------------------------------------------------


def save_bmp_verified(
    image: Image.Image, path: Path, expected_size: tuple[int, int]
) -> None:
    WINDOWS_DIR.mkdir(parents=True, exist_ok=True)
    if image.size != expected_size or image.mode != "RGB":
        raise AssertionError(
            f"{path.name}: generated image is {image.size} {image.mode}, "
            f"expected {expected_size} RGB"
        )
    image.save(path, format="BMP")
    data = path.read_bytes()
    if len(data) < 54 or data[:2] != b"BM":
        raise AssertionError(f"{path.name}: not a Windows BMP file")
    header_size, width, height = struct.unpack_from("<Iii", data, 14)
    planes, bits_per_pixel = struct.unpack_from("<HH", data, 26)
    compression = struct.unpack_from("<I", data, 30)[0]
    if (
        header_size < 40
        or planes != 1
        or bits_per_pixel != 24
        or compression != 0
        or (abs(width), abs(height)) != expected_size
    ):
        raise AssertionError(
            f"{path.name}: expected {expected_size} 24-bit uncompressed BMP, "
            f"got {(abs(width), abs(height))} {bits_per_pixel}-bit "
            f"compression={compression}"
        )


def save_png_verified(
    image: Image.Image, path: Path, expected_size: tuple[int, int]
) -> None:
    WINDOWS_DIR.mkdir(parents=True, exist_ok=True)
    if image.size != expected_size or image.mode != "RGB":
        raise AssertionError(
            f"{path.name}: generated image is {image.size} {image.mode}, "
            f"expected {expected_size} RGB"
        )
    image.save(path, format="PNG", optimize=True)
    with Image.open(path) as saved:
        if saved.format != "PNG" or saved.size != expected_size or saved.mode != "RGB":
            raise AssertionError(
                f"{path.name}: expected {expected_size} RGB PNG, got "
                f"{saved.format} {saved.size} {saved.mode}"
            )


def main() -> int:
    assets: list[tuple[str, Image.Image, list[dict], str]] = []

    sidebar, sidebar_checks = build_installer_sidebar()
    assets.append(
        ("installer-sidebar.bmp", sidebar, sidebar_checks, "24-bit uncompressed BMP")
    )

    header, header_checks = build_installer_header()
    assets.append(
        ("installer-header.bmp", header, header_checks, "24-bit uncompressed BMP")
    )

    wix_banner, banner_checks = build_wix_banner()
    assets.append(
        ("wix-banner.bmp", wix_banner, banner_checks, "24-bit uncompressed BMP")
    )

    wix_dialog, dialog_checks = build_wix_dialog()
    assets.append(
        ("wix-dialog.bmp", wix_dialog, dialog_checks, "24-bit uncompressed BMP")
    )

    dmg, dmg_checks = build_dmg_background()
    assets.append(
        ("dmg-background.png", dmg, dmg_checks, "RGB PNG (2x supersampled)")
    )

    print(f"Prism installer assets -> {WINDOWS_DIR}")
    for name, image, checks, kind in assets:
        path = WINDOWS_DIR / name
        if name.endswith(".bmp"):
            save_bmp_verified(image, path, image.size)
        else:
            save_png_verified(image, path, image.size)
        width, height = image.size
        print(
            f"  [ok] {name:<22} {width}x{height}  {kind}  "
            f"{path.stat().st_size} bytes"
        )
        for item in checks:
            print(
                f"       contrast {item['label']}: {item['ratio']:.2f}:1 "
                f"(required >= {item['minimum']:.1f}:1, "
                f"worst background {hex_rgb(item['worst_bg'])})"
            )
    print("All installer assets generated and verified.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
