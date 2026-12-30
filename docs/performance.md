# Performance

What it takes to draw a frame of the canvas, and to find a way around cards.

## Drawing a frame

The canvas used to draw every node and find every route again on each frame, even when only the camera moved. In a profile of panning four build queues, finding routes took 49% of the frame. Now:

- **Nodes outside the view are not drawn.** Their wires still end where their ports were. A node is drawn once more after a change that could give it another size.
- **Routes are kept.** A route is found again only when its own nodes change, or when something changes in the area it was found in. Routes are kept in canvas units, so panning never needs a search, and zooming only where text settles on another height.

Kept routes must equal what a fresh search finds. A [test](../tests/cases/canvas.rs) checks that after each of 60 random moves, zooms, refreshes and queue changes.

### Results

Milliseconds of CPU time on the main thread to draw one frame, and the instructions it retired. "Before" is commit `0a5966b`. Its library runs the same benchmark.

| Change on each frame | Graph | Before p50 | p95 | Now p50 | p95 | Instructions |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Pan | 1 queue, 51 nodes | 11.4 | 15.6 | 2.3 | 3.9 | 3.3× fewer |
| | 4 queues, 89 nodes | 14.8 | 19.2 | 4.9 | 9.1 | 2.6× |
| | Dense, 300 nodes | 29.5 | 41.2 | 13.3 | 18.9 | 2.1× |
| | 999 nodes | 79.5 | 113.7 | 19.7 | 36.8 | 3.7× |
| Zoom | 1 queue | 16.9 | 25.2 | 6.2 | 12.7 | 2.1× |
| | 4 queues | 21.2 | 31.2 | 11.2 | 18.8 | 1.8× |
| | Dense | 46.7 | 61.1 | 32.6 | 55.0 | 1.6× |
| | 999 nodes | 131.6 | 198.2 | 33.1 | 63.1 | 4.5× |
| Drag a card | 1 queue | 11.8 | 17.2 | 4.9 | 9.1 | 1.8× |
| | 4 queues | 16.2 | 34.0 | 7.1 | 10.1 | 1.8× |
| | Dense | 30.7 | 52.2 | 15.8 | 33.3 | 1.9× |
| | 999 nodes | 84.3 | 121.6 | 20.3 | 31.7 | 3.5× |
| One build leaves, one joins | 1 queue | 11.8 | 19.6 | 6.4 | 9.8 | 1.7× |
| | 4 queues | 12.6 | 20.8 | 7.9 | 13.5 | 1.7× |
| | Dense | 24.4 | 41.2 | 14.3 | 23.6 | 1.9× |
| | 999 nodes | 64.4 | 264.0 | 21.3 | 31.3 | 3.1× |
| Nothing | 4 queues | 14.2 | 20.0 | 6.1 | 11.0 | 2.6× |

The GPU took 1.1 to 4.4 ms at the median, the same before and after.

How much each frame works out again, on average:

| Graph | Nodes drawn while panning | Routes found: pan | drag | one leaves, one joins |
| --- | ---: | ---: | ---: | ---: |
| 1 queue | 8 of 51 | 0 of 50 | 45 | 41 |
| 4 queues | 33 of 89 | 0 of 85 | 37 | 47 |
| Dense | 78 of 300 | 0 of 290 | 48 | 4 |
| 999 nodes | 15 of 999 | 0 of 333 | 1 | 1 |

In the first three graphs the dragged card stands close to its machine, where the wires to many other cards pass.

Live memory grew by 0.6 MB over 3,000 changes to four queues, from 25.6 MB. Most of it came in the first 1,000. After that it gains about 50 bytes per change, as it did before, from a source not yet traced.

### What is left

- **Zooming** costs most. Text is drawn at a new size on every step, and GPUI has to rasterize its glyphs again. That was 28% of the frame with four queues.
- **Crossing 68% zoom** changes how much detail cards show. That one frame draws every node, because only drawing tells their new height. With 999 nodes it can take more than 150 ms.
- **300 dense nodes** miss 120 frames per second even when nothing changes, because 78 of them are in view. Drawing less detail, or not drawing unchanged cards again, would be next.
- Finding routes is no longer visible in a profile of panning.

### Method

Apple M1 with 8 cores and 16 GB, macOS 27.0.1, Rust 1.100.0, Cargo's optimized bench profile. A headless window of 1360×860 points draws through Metal with real text. [Graphs and changes](../crates/gpui-graph-bench/README.md) are fixed. Each number is the median of two runs, alternating between versions, with 10 samples per run.

The machine was busy with other work, at a load average between 74 and 117. Compare the two versions rather than reading the times as what a quiet machine would do. Instruction counts hardly depend on load and say the same.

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
| 15 | 5 | 12.21 | 14.04 | 14.83 | 5.00 | 7.29 | 12.38 |
| 96 | 32 | 86.79 | 88.46 | 92.21 | 5.21 | 5.88 | 6.00 |
| 97 | 32 | 86.71 | 90.42 | 107.42 | 5.21 | 6.21 | 6.92 |
| 300 | 100 | 380.17 | 390.71 | 410.38 | 6.54 | 7.75 | 10.96 |
| 999 | 333 | 2,289.33 | 2,329.67 | 2,390.46 | 9.17 | 10.08 | 10.67 |

This is the last of five runs, when the machine was quietest. In a busy one the 999-card sweep had a median of 2.89 ms and a p99 of 6.66 ms.

The synthetic rows have few local obstructions. Dense clusters can cost more. A full sweep still scans all cards per wire. The single-wire case isolates the cost of a changed connection and does not assume Fleet redraws just one wire. These measurements exclude port measurement, lane assignment, layout, painting, input and presentation. They cannot predict frame rate.

## Drawn machines

Fleet draws each machine as a solid object, from geometry it works out itself. These are millions of CPU cycles for one frame of the sample fleet, without the GPU (median of five runs, release build, GPUI Fast 0.1.24, on a busy M1). "Cards" is commit `99f69ad`, which showed machines as cards with charts.

| Frame | Cards | Machines |
| --- | ---: | ---: |
| Nothing moved | 4.5 | 6.4 |
| Pan | 6.2 | 7.2 |
| Zoom | 9.4 | 8.8 |
| One machine opens or closes | | 15.6 |

Ten million cycles take about 3 ms on this processor. Zooming is no dearer because there is less text to draw at each size.

A machine at rest is one image. It is rasterised once for each of three sizes, on the main thread, which took 1 to 7 ms a machine. The first frame at a new size is slower by that much. While a machine opens, only the part that moves is rasterised for each frame. That took 0.3 to 1.2 ms on average.
