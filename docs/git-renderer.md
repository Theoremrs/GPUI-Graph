# GPUI Graph · Git Renderer Integration (§10)

This document records the pinned upstream GPUI renderer integration for the small-quad optimization from [zed-industries/gpui#1280](https://github.com/zed-industries/gpui/pull/1280) ([`29b8dc47cc70751295ab694337b11f29908f60c4`](https://github.com/Travis-Gilbert/gpui/commit/29b8dc47cc70751295ab694337b11f29908f60c4)), the exact conflicts that prevented pointing Cargo directly at that git revision, the verified minimal vendored patch used in both workspaces, active dependency trees, and reproducible build/comparison commands.

## 1. Summary of Active Renderer Modes

| Mode | Active GPUI crate | Platform / Bench family | How to select |
| --- | --- | --- | --- |
| **Default (`fast`)** | `gpui-fast v0.1.24` (crates.io) | `gpui-fast-platform v0.1.24` (`gpui-kit 1.1.0` `gpui-fast`) | Default root workspace build (no extra flags) |
| **Patched upstream (`upstream`)** | `gpui v0.3.0` (`vendor/gpui-0.3.0-pr1280`, crates.io `0.3.0` + PR #1280 backport) | `gpui_platform v0.3.0`, `gpui_platform_macos v0.3.0`, `gpui_platform_apple v0.3.0`, `gpui_bench_metrics v0.3.0` | Root: `--no-default-features --features upstream`<br>Bench: default in `crates/gpui-graph-bench` |
| **Stock upstream (`0.3.0`)** | `gpui v0.3.0` (crates.io, checksum `92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c`, VCS `531fd5df`) | Same coherent `0.3.0` family | `scripts/git-renderer.sh stock-app …` / `stock-bench …` |

Default builds (`fast`) never activate `gpui` or `gpui_platform`. Patched `upstream` builds never activate `gpui-fast`. Both root and benchmark workspaces share one `CARGO_TARGET_DIR` and never mix backend features in a single build.

## 2. Direct Git Integration Conflict Report (`29b8dc47`)

Before vendoring, direct `[patch.crates-io]` integration against `https://github.com/Travis-Gilbert/gpui` at `rev = "29b8dc47cc70751295ab694337b11f29908f60c4"` was probed with `gpui-kit 1.1.0` (and `1.2.0`) on Rust `1.100.0`. Direct git patching is blocked by two hard upstream incompatibilities:

1. **Cargo `links = "gpui"` resolution conflict:**
   - `gpui-kit 1.1.0` (and `1.2.0`, including `longbridge/gpui-kit@main`) declares both `gpui = "=0.3.0"` (under `gpui-pre`) and `gpui-fast = "0.1.24"` / `"0.1.25"` (under `gpui-fast`) as optional dependencies in one crate.
   - `gpui-fast` declares `links = "gpui"`. Published crates.io `gpui 0.3.0` (`531fd5df`) has no `links` key, so Cargo can resolve both optional dependencies in one lockfile.
   - Upstream `zed-industries/gpui` subsequently added `links = "gpui"` to `crates/gpui/Cargo.toml` (to pass `DEP_GPUI_ROOT` to `gpui_renderer_metal/build.rs`), which is present at `29b8dc47`. Cargo refuses to resolve a lockfile containing two crates with `links = "gpui"`.
2. **Breaking GPUI API drift across 444 commits (`531fd5df..29b8dc47`):**
   - Even with `gpui-fast` stubbed out in an isolated probe on Rust `1.100.0`, `gpui-base` (required by `gpui-kit 1.1.0` and `1.2.0`) fails to compile against `gpui@29b8dc47` with 9 errors:
     - `ScrollDelta::pixel_delta` changed from 1 argument (`line_height`) to 2 arguments (`line_height`, `viewport_size`) (`E0061` in `gpui-base/src/event.rs` and `src/scroll_bounce.rs`),
     - `ScrollDelta::Pages(Point<f32>)` was added, breaking exhaustive matches (`E0004` in `gpui-base/src/scrollable_mask.rs`), and
     - `Scheduler::as_test()` was removed (`E0599` in `gpui-base/src/layout_direction.rs` and `src/reduce_motion.rs`).
3. **Upstream publication status (checked 2026-12-30):**
   - `zed-industries/gpui#1280` is open (`MERGED: false`).
   - Latest crates.io `gpui` is `0.3.0`.
   - Latest `gpui-kit` (`1.2.0` on crates.io and `main`) still pins `gpui = "=0.3.0"`.

### Why the Minimal Vendored Patch is Sound

Comparing stock crates.io `gpui 0.3.0` (`531fd5df`) against `Travis-Gilbert/gpui@29b8dc47` confirmed:
- `Window::largest_border_interior` is identical.
- `Background::as_solid` is identical.
- `gpui_platform_apple 0.3.0`'s Metal `quad_fragment` shader (`shaders.metal`) is byte-for-byte identical to `gpui_renderer_metal` at `29b8dc47`.
- `Window::insert_quad` has the exact same `plain_border`, `outer_bounds`, `inner_bounds`, and `strip_quad` structure (differing only in the scene field name `self.next_frame.scene` vs `self.rendered_frame`).

Therefore, backporting the exact 28-line `MIN_SPLIT_AREA = 1024.` guard from `29b8dc47` onto crates.io `gpui 0.3.0` in `vendor/gpui-0.3.0-pr1280` delivers the exact small-quad optimization to both `fleet` (`--features upstream`) and `gpui-graph-bench`, keeps the entire `0.3.0` upstream family coherent, preserves `fast` as default, and uses only relative in-repo paths.

## 3. Exact Code & Lockfile Changes

- **`vendor/gpui-0.3.0-pr1280/`**: Vendored crates.io `gpui 0.3.0` (`531fd5df`, Apache-2.0 preserved in `LICENSE-APACHE`; provenance recorded in `PATCH-PR1280.md`), with unused `examples/` (5 MB of media assets) and integration `tests/` omitted except the 378-byte `examples/image/exif-orientation-rotate-180.jpg` fixture.
  - `src/window.rs`: Added the 28-line PR #1280 `MIN_SPLIT_AREA = 1024.` fast path inside `Window::insert_quad` (retaining transparent-gradient interior exclusion and center-containment checks).
  - `tests/small_quad.rs`: Regression test covering all cases from `29b8dc47`'s `test_quads_split_by_interior_and_border_width` plus GPUI Graph's 9 px overview marker at 2× scale across `[1., 1.25, 1.5, 2., 3.]` backing scales via `window.painted_quads()`.
    - Verified TDD red (failed on unpatched `gpui 0.3.0`: `8x8` rounded bordered quad emitted `5` primitives instead of `1`) -> TDD green (passes after applying the 28-line patch).
- **Root `Cargo.toml`**: Added `"vendor/gpui-0.3.0-pr1280"` to `[workspace] exclude` and `[patch.crates-io] gpui = { path = "vendor/gpui-0.3.0-pr1280" }`. Preserved `default = ["fast"]` and `gpui-graph-history`.
- **`crates/gpui-graph-bench/Cargo.toml`**: Added `[patch.crates-io] gpui = { path = "../../vendor/gpui-0.3.0-pr1280" }`.
- **Both lockfiles (`Cargo.lock` and `crates/gpui-graph-bench/Cargo.lock`)**: Only the `gpui 0.3.0` package entry changed (removing `source` and `checksum` so it resolves to `vendor/gpui-0.3.0-pr1280`). Zero other crate versions drifted.

## 4. Active Dependency Trees

### Root default (`fast`) — `gpui-fast` active, `gpui` absent

```text
gpui-fast v0.1.24
├── gpui-base v1.1.0
│   ├── gpui-component v1.1.0
│   │   └── gpui-kit v1.1.0
│   │       ├── fleet v1.0.0 (<repo>)
│   │       └── gpui-graph-canvas v1.0.0 (<repo>/crates/gpui-graph-canvas)
│   │           └── fleet v1.0.0 (<repo>)
│   └── gpui-kit v1.1.0 (*)
├── gpui-fast-platform v0.1.24 -> gpui-kit v1.1.0 (*)
└── gpui-kit-assets v1.1.0 -> gpui-kit v1.1.0 (*)
```

### Root patched `upstream` — `fleet` -> `vendor/gpui-0.3.0-pr1280`, `gpui-fast` absent

```text
gpui v0.3.0 (<repo>/vendor/gpui-0.3.0-pr1280)
├── gpui-base v1.1.0
│   ├── gpui-component v1.1.0
│   │   └── gpui-kit v1.1.0
│   │       ├── fleet v1.0.0 (<repo>)
│   │       └── gpui-graph-canvas v1.0.0 (<repo>/crates/gpui-graph-canvas)
│   │           └── fleet v1.0.0 (<repo>)
│   └── gpui-kit v1.1.0 (*)
├── gpui-component v1.1.0 (*)
├── gpui-kit v1.1.0 (*)
├── gpui-kit-assets v1.1.0
├── gpui_platform v0.3.0 -> gpui-kit v1.1.0 (*)
├── gpui_platform_apple v0.3.0 -> gpui_platform_macos v0.3.0 -> gpui_platform v0.3.0 (*)
└── gpui_platform_macos v0.3.0 (*)
```

### Benchmark workspace (`crates/gpui-graph-bench`) — patched `vendor/gpui-0.3.0-pr1280`, zero `test-support`

```text
gpui v0.3.0 (<repo>/vendor/gpui-0.3.0-pr1280)
├── gpui-base v1.1.0 -> gpui-component v1.1.0 -> gpui-kit v1.1.0
│   ├── gpui-graph-bench v1.0.0 (<repo>/crates/gpui-graph-bench)
│   └── gpui-graph-canvas v1.0.0 (<repo>/crates/gpui-graph-canvas) -> gpui-graph-bench v1.0.0
├── gpui-graph-bench v1.0.0 (*)
├── gpui_platform v0.3.0 -> gpui-graph-bench v1.0.0 (*), gpui-kit v1.1.0 (*)
└── gpui_platform_apple v0.3.0 -> gpui_platform_macos v0.3.0 -> gpui_platform v0.3.0 (*)
```

`crates/gpui-graph-bench/check-features.sh` confirms `test-support` is absent from the benchmark feature graph.

## 5. Reproducible Build, Verification & Comparison Commands

Always run with Rust `1.100.0` and a single shared target directory (`CARGO_TARGET_DIR="$PWD/target"`). If Homebrew's `rustc`/`rustdoc` precede `~/.cargo/bin` on `PATH`, prepend `$(dirname "$(rustup which --toolchain 1.100.0 rustc)")` to `PATH` (which `scripts/git-renderer.sh` does automatically alongside `RUSTC` and `RUSTDOC`).

```sh
# 1. Verify active trees, bench feature hygiene, PR #1280 marker, and small_quad regression test
scripts/git-renderer.sh verify

# 2. Print all five active dependency trees (fast, patched app/bench, stock app/bench)
scripts/git-renderer.sh trees

# 3. Default build (`fast`, gpui-fast 0.1.24)
CARGO_TARGET_DIR="$PWD/target" RUSTC="$(rustup which --toolchain 1.100.0 rustc)" \
  rustup run 1.100.0 cargo build --locked

# 4. Patched upstream build (fleet -> vendor/gpui-0.3.0-pr1280)
CARGO_TARGET_DIR="$PWD/target" RUSTC="$(rustup which --toolchain 1.100.0 rustc)" \
  rustup run 1.100.0 cargo build --locked --no-default-features --features upstream --bin fleet

# 5. Stock upstream build (fleet -> crates.io gpui 0.3.0, zero tracked file edits)
scripts/git-renderer.sh stock-app build --no-default-features --features upstream --bin fleet

# 6. Headless canvas benchmarks: patched upstream vs stock upstream (lead release runs)
CARGO_TARGET_DIR="$PWD/target" RUSTC="$(rustup which --toolchain 1.100.0 rustc)" \
  rustup run 1.100.0 cargo bench --locked --manifest-path crates/gpui-graph-bench/Cargo.toml --bench canvas -- --save-baseline patched

scripts/git-renderer.sh stock-bench bench --bench canvas -- --save-baseline stock
```

For final §10 acceptance measurements on the M1 Mac mini (owned by the lead), compare **default (`fast`)**, **stock upstream (`0.3.0`)**, and **patched upstream (`0.3.0+pr1280`)** with identical fixture, window size, zoom, display scale, and hardware, isolating background dots, overview markers, wires, text, illustrated nodes, drawer scrolling, and range expansion, and reporting p50/p95 CPU, input-to-visible-selection, frame time, peak RSS, and mounted node count.

## 6. Licenses & Remaining Limitations

- **License compliance:** `vendor/gpui-0.3.0-pr1280/LICENSE-APACHE` preserves Zed Industries' Apache-2.0 license verbatim. Modified files (`src/window.rs`, `Cargo.toml`) carry prominent modification notices and `PATCH-PR1280.md` records provenance.
- **Remaining limitations / upstream migration path:**
  1. The vendored patch backports only the PR #1280 small-quad change (`Window::insert_quad`), not the other 444 commits between `v0.3.0` (`531fd5df`) and `29b8dc47` (e.g. `gpui_renderer_metal` extraction, `ScrollDelta::Pages`, `snap_corner_radii`).
  2. `gpui-fast 0.1.24` (default) does not include the `MIN_SPLIT_AREA` small-quad change and still cannot build `gpui-graph-bench` without `test-support` (see `crates/gpui-graph-bench/README.md`).
  3. Once `zed-industries/gpui#1280` merges into a published `gpui` release and a matching `gpui-kit` release adopts it (and resolves the `links = "gpui"` coexistence with `gpui-fast`), `vendor/gpui-0.3.0-pr1280` and `[patch.crates-io]` can be deleted cleanly.
