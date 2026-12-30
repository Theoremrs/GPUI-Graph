# gpui-graph-bench

Production-shaped headless GPUI benchmarks for `gpui-graph-canvas::GraphCanvasView` using the real headless renderer (Metal on macOS, wgpu on Linux) and real platform text system, with zero `test-support` in the feature graph.

The package is a workspace of its own, so run every command from this directory. Built together with the app, Cargo would add `test-support` and the second GPUI backend to what is measured.

## Backend

Benchmarks run on official GPUI 0.3.0. `gpui-fast` 0.1.24 does not compile with `bench-support` unless `test-support` is on too: `src/platform/test/platform.rs` calls `idle_frame_power::count_query`, which only `test-support` provides. The canvas code is the same on both backends, but no frame times were measured on GPUI Fast.

`./check-features.sh` fails if `test-support` enters the feature graph.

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

```sh
cd crates/gpui-graph-bench

cargo test --locked                                   # topology invariants
cargo bench --locked --bench canvas -- --test         # one iteration of everything
cargo bench --locked --bench canvas -- pan            # measure one scenario

# Judge by retired instructions, which vary less than time on a busy machine
BENCH_MEASUREMENT=foreground-instructions cargo bench --locked --bench canvas -- pan

# Compare two commits
cargo bench --locked --bench canvas -- --save-baseline before
cargo bench --locked --bench canvas -- --baseline before

# Live heap after 0, 1,000 and 5,000 changes
cargo run --release --locked --bin churn-memory -- --topology four_queues
```

Results and how to read them are in [docs/performance.md](../../docs/performance.md).
