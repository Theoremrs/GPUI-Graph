# Git Metrics, Scale Stress & Benchmark Driver

Methodology, reproducibility commands, JSON schema, and verified measurements for §8 (scale and 1,000 simulated agent identities), §10 (native GPUI Metal renderer performance groups and budgets), and §11 Test H (scale, two checkouts, revocation, and offline operation).

## Components

1. **Scale, Agent Concurrency, Revocation & Zed Parity Suite** — [`crates/gpui-graph-history/tests/stress.rs`](../crates/gpui-graph-history/tests/stress.rs)
   - Generates a deterministic synthetic stress fixture explicitly marked as test data (`test-data/simulated-agent-fleet`) covering **1,000 distinct simulated agent identities** (`agent-0000`..`agent-0999`) across:
     - Parallel work waves with overlapping intervals (verifying interval lane reuse instead of 1-lane-per-agent allocation)
     - Forks (divergent proposal branches, unmerged fork heads, 2-parent and 3-parent merges)
     - Retries (issues with `closed_without_explanation`, `superseded`, `withdrawn`, `disputed`, and `merged` proposal dispositions linked by typed relations)
     - **Two checkouts pointing at the same branch** (`checkout:alpha` and `checkout:beta`, both at `refs/heads/main` and identical tip OID) verifying distinct scoped identities and search disambiguation
   - Tests **revocation while search is open** (§11 Test H): revoking a source immediately purges restricted rows, counts, cached excerpts, stale `NavigationHistory` Back targets, and pre-revocation `RequestGate` tokens while leaving the other checkout intact.
   - Verifies **two real Git checkouts and a linked worktree** pointing at the same branch/commit via `local::Repository::open` with strictly read-only guarantees (`git status --porcelain` and `git show-ref` unchanged).
   - Verifies **visible work independent of total history size** (§8.6): compares viewport-culled `layout::Layout::visible_window` counts and lane counts across >2× total history growth, plus range folding/expansion invariants.
   - Verifies **pinned Zed full-clone parity** against `git rev-list --parents` and `--first-parent --count` at `a83ce67129ca2ba66addf5f5707cd2aa775f9f5b` (41,356 reachable commits, 27,797 first-parent commits, exact OID set and exact ordered parent list for every commit, non-shallow, zero replace refs).
   - Runs 100% offline with zero accounts, agents, Delta installations, network requests, or model calls.

2. **Native GPUI Metal Benchmark Driver** — [`src/git_metrics.rs`](../src/git_metrics.rs) (+ [`src/git_metrics/`](../src/git_metrics/))
   - Invoked via `fleet --bench-git <repository> [--compact] [--theme light|dark]`.
   - Entry point: `crate::git_metrics::run(path: &Path, size: (f32, f32), theme: ThemeMode)`.
   - Opens an offscreen Metal-backed `HeadlessAppContext` window (modeled on [`src/film.rs`](../src/film.rs)) hosting the real integrated `FleetApp`, opens `<repository>` via `FleetApp::open_repository`, drives real GPUI inputs (`cmd-k`, text input, `up`/`down`, `escape`, wheel scroll, camera pan/zoom, range expansion), and prints a machine-readable JSON document (`schema: "gpui-graph.git-metrics.v1"`) to `stdout` (progress to `stderr`).

## Running the Tests & Benchmarks

Use the pinned Rust toolchain from `rust-toolchain.toml` (per README):

```sh
RUST_PATH="$(dirname "$(rustup which rustc)"):$PATH"
```

### 1. Scale, 1,000-Agent Stress, Revocation & Zed Parity

```sh
PATH="$RUST_PATH" cargo test --locked -p gpui-graph-history --test stress -- --nocapture
```

Run the opt-in parity test with an explicit full clone.

```sh
ZED_REPOSITORY=/path/to/zed PATH="$RUST_PATH" cargo test --locked -p gpui-graph-history --test stress zed_pin -- --ignored --nocapture
```

### 2. Native GPUI Benchmark Driver (`--bench-git`)

Compare backends with identical repository, viewport size, theme, and hardware (§10):

```sh
# Default backend (gpui-fast) — release build
PATH="$RUST_PATH" cargo run --release --locked -- --bench-git /path/to/repo --theme light > bench-fast.json

# Patched upstream backend (GPUI #1280) — release build
PATH="$RUST_PATH" cargo run --release --locked --no-default-features --features upstream -- --bench-git /path/to/repo --theme light > bench-upstream.json

# Compact viewport (940x640) and dark theme
PATH="$RUST_PATH" cargo run --release --locked -- --bench-git /path/to/repo --compact --theme dark > bench-compact-dark.json
```

## Measurement Methodology (§10)

- **Wall-clock time**: `std::time::Instant` around each operation / rendered Metal frame.
- **CPU time**: POSIX `clock_gettime(CLOCK_THREAD_CPUTIME_ID)` for main-thread CPU time and `clock_gettime(CLOCK_PROCESS_CPUTIME_ID)` for process-wide CPU time (including background indexing/search threads).
- **Resident memory (RSS)**: macOS `task_info(MACH_TASK_BASIC_INFO)` (`resident_size`, `resident_size_max`) combined with `getrusage(RUSAGE_SELF).ru_maxrss` (bytes on macOS), sampled at startup, window ready, cold neighborhood, cold full index, warm search, warm history, steady pan, integrated complete, and final completion.
- **Percentiles**: Exact nearest-rank `p50`, `p95`, `p99`, plus `min`, `mean`, `max` in milliseconds (`round3`).
- **Warm-up and sample counts**:
  - `cold_neighborhood`: ticks `background_executor().tick()` until stage-1 neighborhood data arrives and immediately renders the first visible Metal frame (`first_frame_rendered: true`), reporting `open_to_data_ms`, `first_frame_render_ms`, and total `wall_ms` separately before background full-commit / path indexing runs (budget: `<= 2000 ms`).
  - `cold_full_commits`: optional stage-2 checkpoint when full commit ancestry finishes streaming (for repos larger than the initial neighborhood).
  - `cold_full_index`: full background history + changed-path index completion.
  - `warm_search`: 10 warm-up queries + **100 measured warm single-keystroke queries** (`cmd-k` -> prefix typed outside timing -> single real final character keystroke via `dispatch_keystroke` -> search settles -> 1 Metal frame rendered; budget: `p95 <= 100 ms`).
  - `warm_history`: 10 warm-up steps + **100 measured warm single-keystroke steps** (`up`/`down` via `KeyDownEvent`/`KeyUpEvent` -> 1 Metal frame rendered with matching highlight; asynchronous background diff loads drained outside the highlight window; budget: `p95 <= 50 ms`).
  - `steady_pan`: 30 warm-up frames + **600 measured steady pan frames** at reading zoom (`1.0`) with mounted node, `nodes_drawn`, and `routes_found` counts (budget: `p95 <= 16.7 ms` at 60 Hz).
  - `overview_markers`: 15 warm-up + 120 measured frames on the real integrated Git graph at overview zoom (`0.28`), plus isolated Metal `overview_markers` layer (9-unit markers at 18-unit lane pitch).
  - `drawer_scrolling`: 15 warm-up + 60 measured single-event `ScrollEvent` + 1 Metal render frames each on History (`git-history-scroll`) and Details (`git-details-scroll`).
  - `range_expansion`: 3 warm-up + 15 measured expand/collapse cycles on a real folded range, reporting mounted nodes before and after.
  - Isolated Metal layers for §10 attribution (20 warm-up + 120 measured frames each at identical viewport and theme):
    - `background_dots` (exact 1.5×1.5 rounded `CanvasPalette` dot grid small-quad path)
    - `wires` (96 orthogonal/turn 1.25-unit ancestry paths)
    - `text` (42 IBM Plex Sans commit/author/stat rows)
    - `illustrated_nodes` (32 reading-zoom 56×56 nodes using `crate::git_art::glyph`)

## Machine-Readable Output Schema (`gpui-graph.git-metrics.v1`)

```json
{
  "schema": "gpui-graph.git-metrics.v1",
  "environment": {
    "os": "macos",
    "arch": "aarch64",
    "cpu_count": 8,
    "backend": "fast",
    "build_profile": "release",
    "timestamp_unix_s": 0,
    "window_size": [1360.0, 860.0],
    "scale_factor": 1.0,
    "theme": "light",
    "ibm_plex_sans": true
  },
  "repository": {
    "path": "/path/to/repo",
    "tip_oid": "...",
    "total_commits_loaded": 200,
    "total_commits_indexed": 41356
  },
  "groups": {
    "cold_neighborhood": { "...": "..." },
    "cold_full_index": { "...": "..." },
    "warm_search": { "...": "..." },
    "warm_history": { "...": "..." },
    "steady_pan": { "...": "..." },
    "overview_markers": { "integrated_app": {}, "isolated_layer": {} },
    "drawer_scrolling": { "history": {}, "details": {} },
    "range_expansion": { "...": "..." },
    "background_dots": { "...": "..." },
    "wires": { "...": "..." },
    "text": { "...": "..." },
    "illustrated_nodes": { "...": "..." }
  },
  "budgets": {
    "met_count": 4,
    "total_count": 4,
    "all_met": true,
    "items": []
  },
  "memory": {
    "peak_rss_bytes": 0,
    "peak_rss_mib": 0.0,
    "phases": []
  },
  "notes": []
}
```

## Release results

See the [three-renderer comparison](git-bench/README.md) for the measured values and per-run reports on the full Zed clone. The [verification record](git-verification.md) explains the distinction between native input journeys, offscreen rendering and latency measurements.
