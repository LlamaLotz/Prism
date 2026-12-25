# Third-party notices

## EmbeddingGemma 300M q8

- Model: `onnx-community/embeddinggemma-300m-ONNX`
- Upstream revision: `5090578d9565bb06545b4552f76e6bc2c93e4a66`
- Files downloaded on demand (not bundled with the installer): `model_quantized.onnx`, `model_quantized.onnx_data`, `tokenizer.json`. The full manifest lives at `resources/models/embeddinggemma.json`.
- License: Gemma Terms of Use, https://ai.google.dev/gemma/terms. A short attribution is included at `EMBEDDINGGEMMA-NOTICE.txt`.
- Copyright and attribution: Google.
- Modifications: none. Prism downloads the unmodified q8 ONNX export into its cache and executes it locally with ONNX Runtime. The fp16 export is intentionally not used because the model card states the activations do not support fp16.

## llama.cpp (optional local LLM runtime)

- Project: `ggml-org/llama.cpp`
- License: MIT. A copy is included at `LLAMA-CPP-LICENSE.txt`.
- Prism does not bundle or require `llama-cli` or any GGUF model for note structure splitting or embeddings. An optional user-installed `llama-server` runtime may be used for the optional local Qwen model. No model weights or prompts leave the device.
