# Third-Party Notices

This file documents third-party libraries, models, open-source inspirations, and academic algorithm references used by Prism, including the Neural View subsystem.

---

## Academic Algorithm References

### UMAP (Uniform Manifold Approximation and Projection)
- **Implementation:** Clean-room pure-Rust 3D projection engine in `src-tauri/src/neural/umap.rs` (no copied Python or C source code).
- **Paper:** Leland McInnes, John Healy, and James Melville (2018). *UMAP: Uniform Manifold Approximation and Projection for Dimension Reduction.* arXiv:1802.03426.
- **Reference library:** `umap-learn` (https://github.com/lmcinnes/umap)
- **Reference license:** BSD-3-Clause License

```text
BSD 3-Clause License

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED.
```

### NN-Descent
- **Implementation:** Clean-room pure-Rust approximate k-nearest-neighbor graph builder used for large vaults (`N > 4,000`) in `src-tauri/src/neural/umap.rs`.
- **Paper:** Wei Dong, Charikar Moses, and Kai Li (2011). *Efficient k-Nearest Neighbor Graph Construction for Generic Similarity Measures.* Proceedings of the 20th International Conference on World Wide Web (WWW '11), pp. 577–586.

### Matryoshka Representation Learning (MRL)
- **Usage:** Prefix truncation (128-d / 256-d) and L2 renormalization of 768-d EmbeddingGemma vectors prior to 3D projection.
- **Paper:** Aditya Kusupati, Gantavya Bhatt, Aniket Rege, Matthew Wallingford, Aditya Sinha, Vivek Ramanujan, William Howard-Snyder, Kaifeng Chen, Sham Kakade, Prateek Jain, and Ali Farhadi (2022). *Matryoshka Representation Learning.* Advances in Neural Information Processing Systems (NeurIPS 2022).

---

## Open-Source Libraries & Design Credits

### Three.js
- **Package:** `three` (WebGL / 3D rendering for Neural View)
- **Repository:** https://github.com/mrdoob/three.js
- **License:** MIT License

```text
MIT License

Copyright (c) 2010-2026 three.js authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Brainiac
- **Repository:** https://github.com/lukejacobsen7/brainiac (`lukejacobsen7/brainiac`)
- **Attribution:** Visual and interaction concept & layout inspiration credit for the Neural View 3D galaxy point-cloud experience.
- **License:** MIT License

```text
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Rayon
- **Crate:** `rayon` (data-parallel iteration inside Prism's capped neural thread pool)
- **Repository:** https://github.com/rayon-rs/rayon
- **License:** Dual-licensed under Apache-2.0 OR MIT License

```text
Apache License, Version 2.0
http://www.apache.org/licenses/LICENSE-2.0

MIT License
Copyright (c) Rayon developers
```

---

## Machine Learning Models

### EmbeddingGemma 300M
- **Model:** `google/embeddinggemma-300m` (quantized ONNX distribution via `onnx-community/embeddinggemma-300m-ONNX`)
- **Architecture:** 768-dimensional embedding model supporting Matryoshka Representation Learning (MRL) truncation to lower dimensions such as 256-d and 128-d.
- **Usage in Prism:** Local on-device semantic embeddings downloaded on demand into the user's application cache; Neural View reads cached vectors from SQLite and does not load the ONNX session during projection reopen or display.
- **License / Terms:** Google Gemma Terms of Use (https://ai.google.dev/gemma/terms)
- **Note:** Model weights are not bundled inside the Prism source repository and remain subject to Google's Gemma Terms of Use, including applicable attribution and use-policy requirements.
