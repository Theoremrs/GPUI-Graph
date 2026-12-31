# Minimal Vendored Patch: `gpui 0.3.0` + `zed-industries/gpui#1280`

## Provenance

- **Base crate:** `gpui v0.3.0` published on crates.io (`checksum: 92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c`), built from `zed-industries/gpui` commit `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9` (`v0.3.0`).
- **Backported change:** `zed-industries/gpui#1280` (*"gpui: Keep small rounded and bordered quads in one primitive"*), pinned head revision `Travis-Gilbert/gpui@29b8dc47cc70751295ab694337b11f29908f60c4` (commits `0d57b73cf8`, `ad4de387f5`, `29b8dc47cc`).
- **License:** Apache-2.0 (see `LICENSE-APACHE` in this directory; Copyright 2022–2025 Zed Industries, Inc.).

## Why Vendored Instead of Direct Git Patch to `29b8dc47`

Direct `[patch.crates-io]` to `https://github.com/Travis-Gilbert/gpui` at `29b8dc47cc70751295ab694337b11f29908f60c4` is blocked against `gpui-kit 1.1.0` (and `1.2.0`):

1. **Cargo `links = "gpui"` conflict:** `gpui-kit` lists both `gpui = "=0.3.0"` (`gpui-pre`) and `gpui-fast = "0.1.24"` (`gpui-fast`) as optional dependencies. `gpui-fast` declares `links = "gpui"`, whereas published `gpui 0.3.0` did not. Upstream `gpui` later added `links = "gpui"` (for `DEP_GPUI_ROOT` in `gpui_renderer_metal/build.rs`), which prevents Cargo from resolving `gpui@29b8dc47` alongside `gpui-fast` in `gpui-kit`.
2. **Breaking API drift across 444 commits (`531fd5df..29b8dc47`):** Even with `gpui-fast` removed in an isolated probe on Rust `1.100.0`, `gpui-base` fails to compile against `gpui@29b8dc47` due to:
   - `ScrollDelta::pixel_delta` changing from 1 argument to 2 arguments (`line_height`, `viewport_size`),
   - the new `ScrollDelta::Pages(Point<f32>)` enum variant, and
   - removal of `Scheduler::as_test()`.

Meanwhile, `Window::insert_quad`, `Window::largest_border_interior`, `Background::as_solid`, and `gpui_platform_apple`'s Metal `quad_fragment` shader in `gpui 0.3.0` match `29b8dc47` in border/interior geometry and shader semantics, allowing the exact 28-line `MIN_SPLIT_AREA = 1024.` optimization and its unit test (`test_quads_split_by_interior_and_border_width`) to apply cleanly while keeping the entire `0.3.0` upstream family (`gpui`, `gpui_platform`, `gpui_platform_macos`, `gpui_platform_apple`, `gpui_bench_metrics`) and `gpui-kit 1.1.0` coherent.

## Exact Modifications from Stock `gpui 0.3.0`

1. `src/window.rs`:
   - Added Apache-2.0 modification notice at top of file.
   - Added the `MIN_SPLIT_AREA = 1024.` small-quad fast path inside `Window::insert_quad` (keeping small rounded/bordered quads with interior area `< 1024` device px², non-transparent-gradient interior, and borders not crossing center in 1 primitive instead of splitting into 4–5 primitives).
   - Added `test_quads_split_by_interior_and_border_width` from `29b8dc47`, adapted to `gpui 0.3.0`'s `window.next_frame.scene` test accessor.
2. `Cargo.toml`:
   - Removed unused `[[example]]` and `[[test]]` declarations (omitting 5 MB of example assets except the 378-byte `examples/image/exif-orientation-rotate-180.jpg` referenced by `src/platform.rs` unit tests).
   - Added `[workspace]` so standalone `cargo test --locked --manifest-path vendor/gpui-0.3.0-pr1280/Cargo.toml --lib` works cleanly.
