# Third-party licenses

## Bundled in the release binaries

`depth_map_worker.exe` statically links **ONNX Runtime 1.31** (MIT License,
© Microsoft Corporation, <https://github.com/microsoft/onnxruntime>) through the
`ort` / `ort-sys` crates, which download the prebuilt static libraries at build time.

The release binaries include the following Rust crates. Full license texts are
available from each crate's repository or <https://crates.io/>.

| Crate | Version | License |
|---|---|---|
| `aviutl2` / `aviutl2-sys` / `aviutl2-eframe` | 0.50.0 | MIT |
| `eframe` / `egui` | 0.36.2 | MIT OR Apache-2.0 |
| `winit` | 0.30.13 | Apache-2.0 |
| `ort` / `ort-sys` | 2.0.0-rc.15 | MIT OR Apache-2.0 |
| `ndarray` | 0.17.2 | MIT OR Apache-2.0 |
| `image` | 0.25.10 | MIT OR Apache-2.0 |
| `png` | 0.18.1 | MIT OR Apache-2.0 |
| `serde` / `serde_json` | 1.0.x | MIT OR Apache-2.0 |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |
| `anyhow` | 1.0.104 | MIT OR Apache-2.0 |
| `tracing` | 0.1.44 | MIT |

Transitive dependencies are pinned in `Cargo.lock`; their licenses are included
in each crate's source distribution.

## Not bundled

- **Depth Anything V2 Small** (ONNX export by `onnx-community`), Apache-2.0.
  Users download it separately. <https://huggingface.co/onnx-community/depth-anything-v2-small>
  The Base / Large variants of Depth Anything V2 are CC BY-NC 4.0 and are not
  suitable for commercial use.
- **Microsoft Visual C++ Redistributable** (required by the ONNX Runtime static
  libraries). Users install it from Microsoft.
