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
   - Entry point: `crate::git_metrics::run(path: &Path, viewport: (f32, f32), theme: ThemeMode)`.
   - Opens an offscreen Metal window with the real `FleetApp` and local repository reader. The driver sends GPUI keyboard and wheel events to search, History and the drawer. Pan uses the canvas pan API. Range expansion uses the same graph synchronization as the app. These two groups measure rendering and layout after programmatic changes. They exclude pointer dispatch and hit testing.
   - Emits JSON on standard output and progress on standard error. The measurement ends when the GPUI frame returns. The display compositor and physical refresh are outside this interval.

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

## What is measured

- Wall time uses Rust's monotonic `Instant`. Two CPU clocks measure the main thread and the whole application process, including its indexing tasks. Git subprocess CPU is excluded. Their elapsed time still contributes to wall time.
- The memory reports include current resident memory and the process peak in bytes and MiB. Per-operation distributions use nearest-rank percentiles.
- Cold opening starts in a ready window. The first frame presents a bounded neighborhood. The headless driver delivers the next-frame callback, then times full history and changed-path indexing from the same starting point. Missing first frames, truncated history and incomplete path indexes fail the run.
- Search and History each use ten warm-ups and 100 single-key samples. Search types a prefix before timing the last character. History renders the new highlight before draining asynchronous diff work.
- Pan uses 30 warm-ups and 600 frames at 1×. It moves toward older commits and back in 14-point steps. Overview uses 15 warm-ups and 120 frames at 0.28×. Zoom preserves the viewport center. Both groups report mounted and drawn nodes. A run with no drawn nodes fails.
- History and Details each get 15 warm-ups and 60 timed wheel events. Expansion centers a folded range, checks that a member mounts and runs three warm-ups and 15 expand/collapse cycles. An unavailable range has zero measured cycles.
- The isolated layer groups draw dots, overview markers, wires, type and illustrated nodes separately. Each uses 15 warm-ups and 120 measurements. These are diagnostics for specific paint operations.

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
