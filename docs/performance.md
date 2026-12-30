# Performance

What it takes to draw a frame of the canvas, and to find a way around cards.

## Drawing a frame

The canvas used to draw every node and find every route again on each frame, even when only the camera moved. In a profile of panning four build queues, finding routes took 49% of the frame. Now:

- **Nodes outside the view are not drawn.** Their wires still end where their ports were. A node is drawn once more after a change that could give it another size.
- **Routes are kept.** A route is found again only when its own nodes change, or when something changes in the area it was found in. Routes are kept in canvas units, so panning never needs a search, and zooming only where text settles on another height.

Kept routes must equal what a fresh search finds. A [test](../tests/cases/canvas.rs) checks that after each of 60 random moves, zooms, refreshes and queue changes.

### Results

Milliseconds of CPU time on the main thread to draw one frame, and the instructions it retired. "Before" is commit [`ed9dc4e`](https://github.com/Theoremrs/GPUI-Graph/commit/ed9dc4e60d204c597c5325d71ae2bb12c0570212). Its library runs the same benchmark.

| Change on each frame | Graph | Before p50 | p95 | Now p50 | p95 | Instructions |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Pan | 1 queue, 51 nodes | 6.4 | 6.7 | 1.6 | 1.7 | 3.3× fewer |
| | 4 queues, 89 nodes | 8.7 | 9.2 | 2.9 | 3.2 | 2.6× |
| | Dense, 300 nodes | 15.3 | 16.4 | 7.3 | 8.2 | 2.1× |
| | 999 nodes | 43.8 | 45.6 | 10.3 | 13.4 | 3.7× |
| Zoom | 1 queue | 8.8 | 10.6 | 4.4 | 6.5 | 2.0× |
| | 4 queues | 11.8 | 13.8 | 6.9 | 8.7 | 1.7× |
| | Dense | 21.2 | 24.8 | 14.6 | 18.6 | 1.6× |
| | 999 nodes | 69.5 | 70.3 | 14.3 | 47.0 | 4.0× |
| Drag a card | 1 queue | 6.3 | 7.8 | 2.6 | 2.9 | 1.8× |
| | 4 queues | 8.6 | 9.0 | 4.0 | 4.3 | 1.9× |
| | Dense | 15.2 | 16.4 | 7.7 | 8.9 | 1.9× |
| | 999 nodes | 43.1 | 44.1 | 10.4 | 13.4 | 3.5× |
| One build leaves, one joins | 1 queue | 6.5 | 6.9 | 2.6 | 2.9 | 1.8× |
| | 4 queues | 8.8 | 9.4 | 4.0 | 4.6 | 1.7× |
| | Dense | 15.3 | 16.5 | 7.6 | 8.8 | 1.9× |
| | 999 nodes | 43.5 | 44.4 | 10.9 | 14.1 | 3.2× |
| Nothing | 4 queues | 8.6 | 9.2 | 2.9 | 3.2 | 2.6× |

The GPU took 1.1 to 4.4 ms at the median, the same before and after.

How much each frame works out again, on average:

| Graph | Nodes drawn while panning | Routes found: pan | drag | one leaves, one joins |
| --- | ---: | ---: | ---: | ---: |
| 1 queue | 8 of 51 | 0 of 50 | 43 | 35 |
| 4 queues | 33 of 89 | 0 of 85 | 32 | 42 |
| Dense | 78 of 300 | 0 of 290 | 49 | 10 |
| 999 nodes | 15 of 999 | 0 of 333 | 1 | 1 |

In the first three graphs the dragged card stands close to its machine, where the wires to many other cards pass.

Live memory grew by 0.3 MB over 5,000 changes to four queues, from 25.6 MB. After the first 1,000 it gains about 60 bytes per change. It was 0.5 MB and about 90 bytes before. What keeps them is not yet traced.

### What is left

- **Zooming** costs most. Text is drawn at a new size on every step, and GPUI has to rasterize its glyphs again. That was 28% of the frame with four queues.
- **Crossing 68% zoom** changes how much detail cards show. That one frame draws every node, because only drawing tells their new height. With 999 nodes it took 69 ms.
- **300 dense nodes** need 7 to 8 ms even when nothing changes, because 78 of them are in view. That leaves little to spare at 120 frames per second. Drawing less detail, or not drawing unchanged cards again, would be next.
- Finding routes is no longer visible in a profile of panning.

### Method

Apple M1 with 8 cores and 16 GB, macOS 27.0.1, Rust 1.100.0, Cargo's optimized bench profile. A headless window of 1360×860 points draws through Metal with real text. [Graphs and changes](../crates/gpui-graph-bench/README.md) are fixed. Each number is the median of two runs, alternating between versions, with 10 samples per run.

Nothing else was building at the time, and the load average was below 6. Instruction counts hardly depend on load and say the same.

These are measurements of the library with simplified cards, on official GPUI 0.3.0. GPUI Fast 0.1.24, which Fleet uses by default, does not compile with its benchmark support. A headless window also says nothing about input delay or how smoothly frames reach a display.

```sh
cd crates/gpui-graph-bench
cargo bench --locked --bench canvas
GRAPH_WORK=1 cargo bench --locked --bench canvas    # also nodes drawn and routes found
cargo run --release --locked --bin churn-memory -- --topology four_queues
```

## Finding a way around cards

A 97th card used to turn off detours for the whole canvas. The [regression](../crates/gpui-graph/src/routing.rs) starts with a blocked wire and 96 cards, adds a distant card and reverses the obstacle list. Both curved and elbow routes must keep the same shape and endpoints and stay clear of the blocker.

The router samples each candidate once and checks its segments against nearby card interiors. It scans every card but builds the search grid from the endpoints and actual blockers. If a turn runs into another card, the next search includes that card. Each wire gets up to four searches and 96 local obstacles including the endpoints. An impossible or over-budget search falls back to the direct wire, which can cross a card. Curves use 24 chords and collision checks allow a small inset at borders. The separate 96-source limit on lane allocation is unchanged.

### Reproduce

```sh
cargo bench --locked -p gpui-graph --bench routing
```

The [benchmark](../crates/gpui-graph/benches/routing.rs) uses the public elbow router with default metrics. Each row has a machine and a run, with an intervening card blocking every other row. A sweep rebuilds the obstacle list and routes every wire. A drag moves one target through 41 vertical offsets and reroutes its blocked wire against the whole scene. The benchmark checks all routes and drag positions for intersections outside the timed sections.

Times are wall-clock **microseconds** for 201 samples after 20 warmups, on the machine described above.

| Cards | Wires | Sweep p50 | p95 | p99 | One dragged wire p50 | p95 | p99 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 15 | 5 | 11.62 | 11.83 | 12.58 | 4.17 | 4.71 | 4.92 |
| 96 | 32 | 79.71 | 80.04 | 80.33 | 4.54 | 4.79 | 4.83 |
| 97 | 32 | 80.17 | 81.83 | 82.04 | 4.54 | 4.75 | 4.96 |
| 300 | 100 | 356.83 | 358.38 | 363.79 | 5.67 | 5.88 | 5.92 |
| 999 | 333 | 2,120.12 | 2,130.42 | 2,136.29 | 8.50 | 9.29 | 9.83 |

This is the last of three runs. The second was within 2% at the median. The first took up to three times as long for the smallest graphs, while the processor was still speeding up.

The synthetic rows have few local obstructions. Dense clusters can cost more. A full sweep still scans all cards per wire. The single-wire case isolates the cost of a changed connection and does not assume Fleet redraws just one wire. These measurements exclude port measurement, lane assignment, layout, painting, input and presentation. They cannot predict frame rate.

## Drawn machines

Fleet draws each machine as a solid object, from geometry it works out itself. These are millions of CPU cycles for one frame of the sample fleet, without the GPU (median of five runs, release build, GPUI Fast 0.1.24, on the same M1). "Cards" is commit [`f6caf98`](https://github.com/Theoremrs/GPUI-Graph/commit/f6caf98a5bbb0f8adf6db308c7360b87c9e62850), which showed machines as cards with charts.

| Frame | Cards | Machines |
| --- | ---: | ---: |
| Nothing moved | 4.2 | 5.6 |
| Pan | 5.6 | 6.2 |
| Zoom | 8.5 | 7.9 |
| One machine opens or closes | | 14.3 |

Ten million cycles take about 3 ms on this processor. Zooming is no dearer because there is less text to draw at each size.

A machine at rest is one image. It is rasterised once for each of three sizes, on the main thread, which took 1 to 7 ms a machine. The first frame at a new size is slower by that much. While a machine opens, only the part that moves is rasterised for each frame. That took 0.3 to 1.2 ms on average.
