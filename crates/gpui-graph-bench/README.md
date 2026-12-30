# gpui-graph-bench

Production-shaped headless GPUI benchmarks for `gpui-graph-canvas::GraphCanvasView` using the real headless renderer (Metal on macOS, wgpu on Linux) and real platform text system, with zero `test-support` in the feature graph.

## Backend Note

This crate builds against `gpui-graph-canvas`'s `upstream` backend (`gpui =0.3.0` and `gpui_platform =0.3.0` with `bench-support`, via `gpui-kit/gpui-pre`). `gpui-fast` `0.1.24` (and `0.1.25`) currently cannot compile with `bench-support` without `test-support` because `gpui-fast/src/platform/test/platform.rs:449` calls `idle_frame_power::count_query`, which is gated on `#[cfg(any(test, feature = "test-support"))]` instead of also including `feature = "bench-support"`. Because `test-support` is prohibited in benchmark feature graphs, `gpui-graph-bench` uses `upstream` until `gpui-fast` fixes that `#[cfg]` gate.

## Feature Isolation Check

Verify that `test-support` does not appear anywhere in the benchmark package's feature graph:

```sh
./crates/gpui-graph-bench/check-features.sh
```

## Topologies

All four topologies are deterministic, rendered in a `1360x860` headless window with realistic cards (hubs ~304x114, medium ~232x40, small ~140x30) and a custom elbow-routed `EdgePresenter` without arrows or labels:

- `fan_out`: 1 hub wired to 50 small nodes in a horizontal row to its right (51 nodes, 50 wires).
- `four_queues`: 4 hubs with rows of 50, 20, 5, and 1 small nodes plus 9 medium cards (89 nodes, 85 wires).
- `dense`: 12 clusters of 25 nodes each packed so wires detour around cards (300 nodes, 290 wires).
- `thousand`: 333 lanes of hub + alternating blocker + small card mirroring `crates/gpui-graph/benches/routing.rs` (999 nodes, 333 wires).

## Scenarios (`--bench canvas`)

Each scenario runs across all four topologies (`<scenario>/topology/<topology>`):

1. `pan`: pans the camera a few pixels back and forth each iteration.
2. `zoom`: zooms back and forth in small steps, crossing the `0.68` semantic detail threshold (`FullDetail` <-> `CompactSummary`).
3. `drag`: moves one connected card through a dense region via `GraphCanvasHost::move_placement`.
4. `idle`: notifies the view without changing graph or camera state (redundant frame cost).
5. `churn`: removes the oldest small node of a hub and appends a fresh small node and wire each iteration.

## Commands

Always run with `-p gpui-graph-bench` so workspace feature unification does not pull in `test-support` from other packages.

### Unit / invariant tests

```sh
cargo test -p gpui-graph-bench
```

### Smoke run (1 iteration per benchmark, verifies correctness)

```sh
cargo bench -p gpui-graph-bench --bench canvas -- --test
```

### Quick run (short statistical sanity check)

```sh
cargo bench -p gpui-graph-bench --bench canvas -- --quick pan/topology/fan_out
```

### Measured runs (on a quiet machine, one process at a time)

```sh
# Wall time primary + hardware/allocation secondaries:
cargo bench -p gpui-graph-bench --bench canvas -- pan

# Foreground-thread retired instructions primary (low jitter on Apple Silicon / Linux):
BENCH_MEASUREMENT=foreground-instructions cargo bench -p gpui-graph-bench --bench canvas -- pan

# Save and compare baselines across baseline vs. candidate commits:
cargo bench -p gpui-graph-bench --bench canvas -- --save-baseline before
cargo bench -p gpui-graph-bench --bench canvas -- --baseline before
```

### Live heap growth across churn steps

Reports live heap bytes (`bench_metrics::allocation_stats().live_bytes()`) after 0, 1000, and 5000 churn steps:

```sh
# Smoke check (0, 10, 20 steps):
cargo run --release -p gpui-graph-bench --bin churn-memory -- --smoke

# Full report (0, 1000, 5000 steps):
cargo run --release -p gpui-graph-bench --bin churn-memory

# Choose another topology:
cargo run --release -p gpui-graph-bench --bin churn-memory -- --topology four_queues
```
