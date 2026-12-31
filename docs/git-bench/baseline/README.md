# Baseline before reusing layout topology

Application revision `1bd576d1921d5e4e96cb765f004699487ebd11d0`. Each link below opens a report with timing distributions, CPU measurements, peak resident memory, frame counts and the measured budget results. The repository path is redacted. The two upstream builds have the same feature name. The [dependency trace](../../git-renderer.md) distinguishes the stock control from the patched build.

## Integrated results

Times are milliseconds. Search, History and pan show wall time at p50 / p95. The first two time columns are single observations from opening the repository. Full indexing includes the time to show the first 250 commits.

| Renderer | First frame | Full index | Search | History | Pan | Frames over 16.7 ms | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| [Fast 0.1.24](fast.json) | 490.4 | 5168.9 | 17.01 / 33.03 | 19.62 / 24.21 | 5.77 / 14.74 | 0 / 600 | 683.0 |
| [Stock 0.3.0](stock.json) | 407.8 | 4641.6 | 11.15 / 28.68 | 17.65 / 18.02 | 4.64 / 16.01 | 3 / 600 | 618.2 |
| [Patched 0.3.0](patched.json) | 405.2 | 4634.4 | 8.39 / 25.73 | 19.82 / 22.44 | 5.07 / 17.75 | 50 / 600 | 609.6 |

The proposed limits were 2 seconds for the first useful frame, 100 ms for warm search, 50 ms for a History highlight and 16.7 ms for pan. The last three apply to p95. Individual slow frames are counted separately.

- Fast 0.1.24 met all four proposed targets in this run.
- Stock 0.3.0 met all four proposed targets in this run.
- Patched 0.3.0 exceeded `steady_pan_p95_ms` (17.75 ms).

## Reverse-order repeat

The first series ran Fast, stock, then patched. The second used the same binaries in reverse order. Each run opened its own application index and used the same unflushed filesystem cache. Both series are retained. The tables below this repeat summarize the first series. Each JSON includes the full set of groups.

| Renderer | First frame | Full index | Search | History | Pan | Frames over 16.7 ms | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| [Patched 0.3.0](patched-repeat.json) | 412.9 | 4681.1 | 8.60 / 25.38 | 19.52 / 20.07 | 4.96 / 14.38 | 2 / 600 | 608.8 |
| [Stock 0.3.0](stock-repeat.json) | 441.0 | 4644.2 | 11.24 / 28.64 | 18.10 / 18.57 | 4.70 / 16.51 | 3 / 600 | 619.0 |
| [Fast 0.1.24](fast-repeat.json) | 409.7 | 4649.1 | 16.26 / 32.73 | 23.68 / 24.30 | 7.03 / 17.82 | 50 / 600 | 680.0 |

The reverse order exposed a second pan miss. Fast reached 17.82 ms at p95 in the second run and patched upstream reached 17.75 ms in the first. Both misses involved 50 frames out of 600. Each series met the opening, search and History budgets. These timings motivated a review of the visible-window code, which was allocating a graph-wide ID map and walking all edges each time the window moved beyond its overscan.

## Work per frame and operation

Each column reports p50 / p95 in milliseconds. CPU denotes the app process across threads and excludes Git subprocesses. The JSON reports also include main-thread CPU. Overview uses the app at 0.28×. The separate layer runs draw only the specified primitives.

| Operation | Fast wall | Fast CPU | Stock wall | Stock CPU | Patched wall | Patched CPU |
|---|---:|---:|---:|---:|---:|---:|
| Search | 17.01 / 33.03 | 17.01 / 33.02 | 11.15 / 28.68 | 11.14 / 28.67 | 8.39 / 25.73 | 8.35 / 25.73 |
| History step | 19.62 / 24.21 | 19.62 / 24.22 | 17.65 / 18.02 | 17.64 / 18.03 | 19.82 / 22.44 | 19.82 / 22.44 |
| Pan | 5.77 / 14.74 | 5.77 / 14.74 | 4.64 / 16.01 | 4.64 / 16.01 | 5.07 / 17.75 | 5.07 / 17.75 |
| Overview | 2.80 / 7.95 | 2.80 / 7.94 | 1.68 / 5.58 | 1.68 / 5.58 | 1.21 / 4.55 | 1.21 / 4.55 |
| History scroll | 5.45 / 5.57 | 5.45 / 5.57 | 5.18 / 5.28 | 5.18 / 5.29 | 5.05 / 5.15 | 5.05 / 5.15 |
| Details scroll | 5.06 / 5.33 | 5.05 / 5.32 | 4.97 / 5.47 | 4.97 / 5.47 | 4.89 / 5.03 | 4.89 / 5.02 |
| Expand range | 176.52 / 188.06 | 176.52 / 188.06 | 179.60 / 182.63 | 179.60 / 182.62 | 175.79 / 178.10 | 175.79 / 178.06 |
| Collapse range | 176.65 / 189.16 | 176.65 / 189.16 | 179.77 / 199.63 | 179.77 / 199.45 | 176.28 / 180.84 | 176.27 / 180.74 |
| Dots only | 0.81 / 0.82 | 0.81 / 0.82 | 0.44 / 0.45 | 0.44 / 0.45 | 0.13 / 0.14 | 0.13 / 0.14 |
| Markers only | 0.44 / 0.45 | 0.44 / 0.44 | 0.23 / 0.25 | 0.23 / 0.25 | 0.08 / 0.08 | 0.08 / 0.08 |
| Wires only | 0.15 / 0.21 | 0.15 / 0.21 | 0.14 / 0.14 | 0.14 / 0.14 | 0.14 / 0.14 | 0.14 / 0.14 |
| Text only | 0.56 / 0.64 | 0.56 / 0.64 | 0.64 / 0.83 | 0.64 / 0.83 | 0.65 / 0.84 | 0.64 / 0.84 |
| Illustrations only | 0.35 / 0.36 | 0.35 / 0.36 | 0.45 / 0.47 | 0.45 / 0.47 | 0.46 / 0.47 | 0.46 / 0.46 |

## Visible work

Counts show minimum / median / maximum across the measured samples. Mounted nodes include overscan and the selected node. The drawing count is taken from the canvas after rendering.

| Renderer | History mounted | Pan mounted | Pan drawn | Overview mounted | Overview drawn |
|---|---|---|---|---|---|
| Fast 0.1.24 | 13 / 17 / 17 | 16 / 18 / 18 | 12 / 12 / 18 | 29 / 32 / 38 | 28 / 32 / 38 |
| Stock 0.3.0 | 13 / 17 / 17 | 16 / 18 / 18 | 12 / 12 / 18 | 29 / 32 / 38 | 28 / 32 / 38 |
| Patched 0.3.0 | 13 / 17 / 17 | 16 / 18 / 18 | 12 / 12 / 18 | 29 / 32 / 38 | 28 / 32 / 38 |

## Conditions and interpretation

The host was an Apple M1 Mac mini with 8 CPU cores and 16 GiB of memory, macOS 27.0.1, Git 2.54.0 and Rust 1.100.0. Three separate optimized binaries ran sequentially on the same complete local clone at `a83ce67129ca2ba66addf5f5707cd2aa775f9f5b` with 41,356 reachable commits. Each process opened a new application index. The operating system file cache was left intact. The application window was ready before the open request. All runs used a 1360 × 860 offscreen Metal window at 2×, light appearance, IBM Plex Sans and the same pan trajectory at reading zoom.

Each run produced 100 nonempty searches and 100 selection changes after ten warm-ups each, followed by 600 pan frames after 30 warm-ups. Search starts at the final keystroke of a prepared query. History starts at the arrow key. Both stop at the GPUI render call returning. This measures application work through the frame, excluding compositor presentation, GPU completion and display scanout. A nonempty hit count alone cannot establish ranking correctness. The separate search vectors and native walkthrough exercise destinations.

Each renderer ran twice on one machine. The p95 values describe samples within each run. Small differences between renderers need replication before drawing conclusions. The isolated marker and dot timings cannot establish the speed of the integrated app. See [driver methodology](../../git-metrics.md) and [reproduction commands](../../git-verification.md).

### Executable SHA-256

| Renderer | SHA-256 |
|---|---|
| Fast 0.1.24 | `e027b6ac3957c809e90771d433e5c30a904ba8e1d731f4e1f251fa6b9dd31f22` |
| Stock 0.3.0 | `97e0dac8d405f031a862702243cccf7a11f98139e93e8519f61f1f8182a33c26` |
| Patched 0.3.0 | `dce50b6c961aecba043e59fb3be38a58ea69c57d080bda5de16341cfa3c250f5` |
