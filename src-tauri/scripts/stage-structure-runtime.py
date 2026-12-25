#!/usr/bin/env python3
"""No-op structure runtime staging.

The structure layer no longer runs a `llama-cli` worker: semantic topic
splitting runs in-process with the shared EmbeddingGemma ONNX embedder via
ONNX Runtime. No llama.cpp executable is staged or bundled for structure
splitting.
"""
from __future__ import annotations


def main() -> int:
    print(
        "No structure runtime staging required: topic splitting runs with the "
        "shared EmbeddingGemma ONNX embedder and ONNX Runtime."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
