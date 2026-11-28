# Third-party licenses

The release package (`ZDisplacement_Su-v*.zip`) contains the following third-party
software and data (the `Z変位_Su.anm2` script itself contains no third-party code). Full license texts are in the [`licenses/`](licenses/) folder,
which is installed next to the plugin (`Plugin/ZDisplacement_Su/licenses/`).

| Component | Where | License | Full text |
|---|---|---|---|
| ONNX Runtime 1.31.0 (© Microsoft Corporation), statically linked through the `ort` / `ort-sys` crates | `depth_map_worker.exe` | MIT | `licenses/onnxruntime-LICENSE.txt` |
| Components bundled in ONNX Runtime (protobuf, Abseil, Eigen, ONNX, flatbuffers, …) | `depth_map_worker.exe` | various (see notices) | `licenses/onnxruntime-ThirdPartyNotices.txt` |
| DirectML 1.15.4 redistributable (© Microsoft Corporation), unmodified | `DirectML.dll` | Microsoft Software License Terms (not open source) | `licenses/DirectML-LICENSE.txt`, `licenses/DirectML-ThirdPartyNotices.txt` |
| Depth Anything V2 Small, ONNX export by `onnx-community` | `models/depth-anything-v2-small.onnx` (unmodified) | Apache-2.0 | `licenses/Apache-2.0.txt` |
| Video Depth Anything Small (© 2025 Bytedance Ltd. and/or its affiliates), **converted to ONNX, split and modified** (see below) | `models/vda/` | Apache-2.0 | `licenses/Apache-2.0.txt`, `licenses/Video-Depth-Anything-NOTICE.txt` |
| Rust crates (226), including egui / eframe / winit / image / serde | `depth_map_su.aux2`, `depth_map_worker.exe` | MIT / Apache-2.0 / BSD / Zlib / … | `licenses/rust-crates.txt` |
| Fonts embedded by egui (Hack, Noto Emoji, Ubuntu Light, emoji-icon-font) | `depth_map_su.aux2` | MIT / OFL-1.1 / Ubuntu Font Licence | `licenses/rust-crates.txt` (`epaint_default_fonts`) |

Sources:

- ONNX Runtime license files were taken from the official `onnxruntime` 1.31.0
  wheel published by Microsoft on PyPI. Eigen (MPL-2.0) source code is available
  at <https://gitlab.com/libeigen/eigen>.
- `DirectML.dll` is `bin/x64-win/DirectML.dll` from Microsoft's NuGet package
  [`Microsoft.AI.DirectML` 1.15.4](https://www.nuget.org/packages/Microsoft.AI.DirectML/1.15.4)
  (byte-identical to the copy the `ort` build downloads; the release script checks its
  SHA-256). The license files come from the same package. It is **not** covered by this
  project's MIT license: it may be used on Windows only and may not be redistributed on
  its own. Its terms (section 2) state that the software may collect information and
  send it to Microsoft.
- Model: <https://huggingface.co/onnx-community/depth-anything-v2-small>
  (base model <https://huggingface.co/depth-anything/Depth-Anything-V2-Small>, Apache-2.0).
  The Base / Large variants of Depth Anything V2 are CC BY-NC 4.0 and are not used.
- Video mode model: code <https://github.com/DepthAnything/Video-Depth-Anything>
  (commit `4f5ae23`, Apache-2.0) and the **Small** weights `video_depth_anything_vits.pth`
  (Apache-2.0, SHA-256 `13379300b739e659f076a59d52e9801bd8d38c541a7e71f73bbca4dcfb013609`).
  The Base / Large weights are CC BY-NC 4.0 and are not used. The upstream code includes
  DINOv2 (© Meta Platforms, Inc. and affiliates) and an attention module from
  HuggingFace (© 2022 The HuggingFace Team), both Apache-2.0.
  **Modifications:** the model was converted to ONNX and split into three graphs
  (per-frame encoder, 32-frame temporal part, per-frame decoder) with shared external
  weight data; the position embedding was turned into a constant for each input shape,
  and `baddbmm(empty, ...)` in the temporal attention was replaced with an equivalent
  `matmul` (neither changes the computation). `tools/export_vda_onnx.py` reproduces
  the files.
- `licenses/rust-crates.txt` is generated from `Cargo.lock` by
  `tools/gen_rust_licenses.py`. Crates licensed "MIT OR Apache-2.0" that do not ship
  a license file are used under Apache-2.0.

ONNX Runtime telemetry is disabled by the worker (`with_telemetry(false)`).

## Not bundled

- **Microsoft Visual C++ Redistributable (x64)**, required by the ONNX Runtime static
  libraries. Users install it from Microsoft.
- **Direct3D 12 / DXGI** and GPU drivers are part of Windows and the GPU vendor's driver.
