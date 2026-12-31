# Git performance on a full Zed clone

Application revision `b42f43ab36afbccaa9caf58422dc64482da50180`. Each link below opens a report with timing distributions, CPU measurements, peak resident memory, frame counts and the measured budget results. The repository path is redacted. The two upstream builds have the same feature name. The [dependency trace](../git-renderer.md) distinguishes the stock control from the patched build.

All six runs met all four proposed budgets. The first 250 commits rendered in 403–428 ms. Full indexing took 4.63–5.11 seconds. Across these runs, p95 stayed below 33 ms for search, 23 ms for History and 16.2 ms for pan. Eleven individual Fast frames exceeded 16.7 ms in the first run.

## Change from the baseline

The [six baseline runs](baseline/README.md) showed two p95 misses for steady pan. The optimized build reuses graph topology across camera moves. Both sets use the same clone, zoom, trajectory, warm-ups, release settings and frame counts.

| Renderer | Earlier pan p95, first / repeat | Current pan p95, first / repeat |
|---|---:|---:|
| Fast 0.1.24 | 14.74 / 17.82 | 16.15 / 12.79 |
| Stock 0.3.0 | 16.01 / 16.51 | 11.14 / 14.11 |
| Patched 0.3.0 | 17.75 / 14.38 | 12.06 / 12.09 |

## Integrated results

Times are milliseconds. Search, History and pan show wall time at p50 / p95. The first two time columns are single observations from opening the repository. Full indexing includes the time to show the first 250 commits.

| Renderer | First frame | Full index | Search | History | Pan | Frames over 16.7 ms | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| [Fast 0.1.24](fast.json) | 414.5 | 5114.3 | 15.98 / 32.82 | 22.11 / 22.62 | 7.07 / 16.15 | 11 / 600 | 681.1 |
| [Stock 0.3.0](stock.json) | 428.4 | 4675.5 | 11.59 / 28.00 | 16.10 / 17.85 | 4.66 / 11.14 | 0 / 600 | 626.8 |
| [Patched 0.3.0](patched.json) | 402.7 | 4629.6 | 8.55 / 25.79 | 17.29 / 17.65 | 4.86 / 12.06 | 0 / 600 | 613.9 |

The proposed limits were 2 seconds for the first useful frame, 100 ms for warm search, 50 ms for a History highlight and 16.7 ms for pan. The last three apply to p95. Individual slow frames are counted separately.

- Fast 0.1.24 met all four proposed targets in this run.
- Stock 0.3.0 met all four proposed targets in this run.
- Patched 0.3.0 met all four proposed targets in this run.

## Reverse-order repeat

The first series ran Fast, stock, then patched. The second used the same binaries in reverse order. Each run opened its own application index and used the same unflushed filesystem cache. Both series are retained. The tables below this repeat summarize the first series. Each JSON includes the full set of groups.

| Renderer | First frame | Full index | Search | History | Pan | Frames over 16.7 ms | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| [Patched 0.3.0](patched-repeat.json) | 404.0 | 4645.9 | 8.16 / 25.54 | 17.22 / 17.56 | 4.88 / 12.09 | 0 / 600 | 615.4 |
| [Stock 0.3.0](stock-repeat.json) | 404.9 | 4645.8 | 11.11 / 28.86 | 19.99 / 21.57 | 5.87 / 14.11 | 0 / 600 | 628.4 |
| [Fast 0.1.24](fast-repeat.json) | 409.4 | 4676.5 | 15.79 / 32.77 | 17.63 / 18.16 | 5.71 / 12.79 | 0 / 600 | 680.4 |

## Work per frame and operation

Each column reports p50 / p95 in milliseconds. CPU denotes the app process across threads and excludes Git subprocesses. The JSON reports also include main-thread CPU. Overview uses the app at 0.28×. The separate layer runs draw only the specified primitives.

| Operation | Fast wall | Fast CPU | Stock wall | Stock CPU | Patched wall | Patched CPU |
|---|---:|---:|---:|---:|---:|---:|
| Search | 15.98 / 32.82 | 15.99 / 32.81 | 11.59 / 28.00 | 11.64 / 27.99 | 8.55 / 25.79 | 8.55 / 25.79 |
| History step | 22.11 / 22.62 | 22.11 / 22.63 | 16.10 / 17.85 | 16.11 / 17.85 | 17.29 / 17.65 | 17.29 / 17.65 |
| Pan | 7.07 / 16.15 | 7.07 / 16.14 | 4.66 / 11.14 | 4.66 / 11.14 | 4.86 / 12.06 | 4.86 / 12.06 |
| Overview | 2.77 / 5.90 | 2.77 / 5.89 | 1.67 / 3.56 | 1.67 / 3.56 | 1.22 / 2.63 | 1.22 / 2.62 |
| History scroll | 6.71 / 6.84 | 6.70 / 6.83 | 4.69 / 4.78 | 4.69 / 4.78 | 4.92 / 5.03 | 4.91 / 5.03 |
| Details scroll | 6.26 / 6.39 | 6.26 / 6.39 | 4.50 / 4.56 | 4.50 / 4.55 | 4.72 / 4.77 | 4.72 / 4.77 |
| Expand range | 179.86 / 207.62 | 179.85 / 207.46 | 175.65 / 182.90 | 175.64 / 182.88 | 172.75 / 174.83 | 172.75 / 174.83 |
| Collapse range | 180.24 / 229.15 | 180.23 / 229.14 | 176.09 / 178.70 | 176.08 / 178.69 | 172.73 / 174.85 | 172.73 / 174.66 |
| Dots only | 0.76 / 0.77 | 0.76 / 0.77 | 0.44 / 0.45 | 0.44 / 0.45 | 0.13 / 0.14 | 0.13 / 0.14 |
| Markers only | 0.42 / 0.43 | 0.42 / 0.43 | 0.23 / 0.23 | 0.23 / 0.23 | 0.08 / 0.08 | 0.08 / 0.08 |
| Wires only | 0.15 / 0.19 | 0.15 / 0.19 | 0.14 / 0.14 | 0.14 / 0.14 | 0.14 / 0.14 | 0.14 / 0.14 |
| Text only | 0.56 / 0.64 | 0.56 / 0.64 | 0.66 / 0.85 | 0.65 / 0.85 | 0.64 / 0.84 | 0.64 / 0.83 |
| Illustrations only | 0.34 / 0.35 | 0.34 / 0.35 | 0.45 / 0.46 | 0.45 / 0.46 | 0.46 / 0.47 | 0.46 / 0.46 |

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

Each renderer ran twice on one machine. The p95 values describe samples within each run. Small differences between renderers need replication before drawing conclusions. The isolated marker and dot timings cannot establish the speed of the integrated app. See [driver methodology](../git-metrics.md) and [reproduction commands](../git-verification.md).

### Executable SHA-256

| Renderer | SHA-256 |
|---|---|
| Fast 0.1.24 | `a837144147911ea759a367d1ba7ba1dab16c40e2005f8929b7c24bf4c12bf71e` |
| Stock 0.3.0 | `d3bbe59985fdadf3c4febfd1739babde432f76c54a5ce242cc38246a13ff4adf` |
| Patched 0.3.0 | `5b277037b9dae40de8ff6f966b2ec39949dfdce1ef396fc6c83898ceeddd5e65` |
