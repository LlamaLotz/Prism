#!/usr/bin/env python3
"""No-op structure model staging.

Topic segmentation now uses the shared EmbeddingGemma 300M ONNX model, which
is downloaded on demand into the app cache on first semantic use (verified by
size and SHA-256) and is not bundled with the installer. No GGUF model is
downloaded or staged by the release pipeline.
"""
from __future__ import annotations


def main() -> int:
    print(
        "No structure model staging required: EmbeddingGemma 300M is fetched "
        "on demand into the app cache."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
