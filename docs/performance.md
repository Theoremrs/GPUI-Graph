# Routing under a drag

A 97th card used to turn off detours for the whole canvas. The [regression](../crates/gpui-graph/src/routing.rs) starts with a blocked wire and 96 cards, adds a distant card and reverses the obstacle list. Both curved and elbow routes must keep the same shape and endpoints and stay clear of the blocker.

The router samples each candidate once and checks its segments against nearby card interiors. It scans every card but builds the search grid from the endpoints and actual blockers. If a turn runs into another card, the next search includes that card. Each wire gets up to four searches and 96 local obstacles including the endpoints. An impossible or over-budget search falls back to the direct wire, which can cross a card. Curves use 24 chords and collision checks allow a small inset at borders. The separate 96-source limit on lane allocation is unchanged.

## Reproduce

```sh
cargo bench --locked -p gpui-graph --bench routing
```

The [benchmark](../crates/gpui-graph/benches/routing.rs) uses the public elbow router with default metrics. Each row has a machine and a run, with an intervening card blocking every other row. A sweep rebuilds the obstacle list and routes every wire. A drag moves one target through 41 vertical offsets and reroutes its blocked wire against the whole scene. The benchmark checks all routes and drag positions for intersections outside the timed sections.

Apple M1, 16 GB, macOS 27.0.1, Rust 1.100.0, optimized Cargo bench profile, one measurement thread. Times below are wall-clock **microseconds** for 201 samples after 20 warmups, recorded after capture and compilation finished.

| Cards | Wires | Sweep p50 | p95 | p99 | One dragged wire p50 | p95 | p99 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 15 | 5 | 12.21 | 12.42 | 12.58 | 4.58 | 5.12 | 5.42 |
| 96 | 32 | 86.71 | 287.29 | 558.75 | 5.29 | 6.04 | 6.58 |
| 97 | 32 | 85.33 | 86.92 | 88.46 | 5.00 | 5.38 | 5.46 |
| 300 | 100 | 539.33 | 1,689.04 | 4,471.92 | 7.33 | 20.00 | 21.21 |
| 999 | 333 | 2,963.67 | 20,108.42 | 41,091.46 | 9.25 | 10.00 | 10.58 |

The shared machine showed substantial tail variation. During an earlier run alongside capture, the 999-card sweep reached 57.66 ms at p99. The similar medians at 96 and 97 cards matter alongside the geometry assertion. The difference in their tails is too noisy to infer a speedup.

The synthetic rows have few local obstructions. Dense clusters can cost more. A full sweep still scans all cards per wire. The single-wire case isolates the cost of a changed connection and does not assume Fleet redraws just one wire. These measurements exclude port measurement, lane assignment, layout, painting, input and presentation. They cannot predict frame rate.
