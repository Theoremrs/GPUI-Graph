# GPUI Graph

Build a native graph in Rust with [gpui-graph](crates/gpui-graph) and [gpui-graph-canvas](crates/gpui-graph-canvas). The model handles typed relationships and persistence. The canvas handles camera movement, selection, measured ports and wire routing. Your app supplies the cards and decides what a connection means.

## Fleet, the sample app

**Which run is using the build server’s memory, and where could the next job fit?**

Fleet runs on macOS with GPUI Fast. Follow a connection from a machine to an agent run, inspect what it’s doing, then compare available memory, disk space and idle cores across machines. The [recorder](src/film.rs) and [regression tests](tests/fleet.rs) drive the same [pointer and keyboard journey](src/story.rs) through the app.

[Download the 21-second walkthrough](https://raw.githubusercontent.com/Theoremrs/GPUI-Graph/main/docs/Fleet-Walkthrough.mp4) · [View the still](docs/placement.png) · [Connect your machines](docs/live-data.md)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/placement.png">
  <img src="docs/Fleet.webp" alt="Fleet traces the build server’s memory use to an index rebuild and previews the integration tests on a Mac mini.">
</picture>

## Try the sample

On macOS with Xcode Command Line Tools and rustup installed, run the following commands. The repository pins Rust 1.100.0. The sample runs offline after the first build.

```sh
git clone https://github.com/Theoremrs/GPUI-Graph.git
cd GPUI-Graph
cargo run --locked
```

1. Press **⌘J** to open the strained build server. The integration tests need 8 GB, and the server has 5.9 GB available.
2. Click **Rebuild search index** under **Memory by run**. The agent is holding two versions of the index for comparison, using 38.4 GB.
3. Press **Esc** twice to return to the same spot on the canvas. Press **⌘P** to preview the tests on the Mac mini. It would have 15.8 GB left.

The five machines and conversation in the walkthrough are [sample data](src/fixture.rs). Live mode is opt-in. It reads a JSON snapshot or probes the machines you specify. It never reads conversation transcripts. The live queue is an example. A preview checks capacity only, prefers the largest remaining fraction of memory and never dispatches a job.

## How it works

| Component | What it does |
| --- | --- |
| [Telemetry](src/telemetry.rs) | Tracks the age and origin of each reading. A measured shortage can rule out a machine. Stale, missing or estimated readings cannot establish a fit. |
| [Fleet view](src/host.rs) | Lays out the queue, machines and runs. Previewing a job adds a temporary connection without changing assignments. |
| [Graph canvas](crates/gpui-graph-canvas) | Measures sockets on the rendered cards, routes wires around obstacles and restores the camera and keyboard focus after inspection. |
| [Graph](crates/gpui-graph) | Stores typed graph objects and relationships independently of the UI. [A second host](crates/gpui-graph-canvas/tests/second_host_app.rs) exercises the canvas outside Fleet. |

## Verify the walkthrough

```sh
cargo test --workspace --locked
cargo run --locked -- --verify
cargo run --locked -- --verify --compact
```

These checks exercise the real controls at two window sizes and verify the evidence behind the captions, the placement decision and whether each connection meets its card.

For a smaller window, use `cargo run --locked -- --compact`. For a light appearance, add `--theme light` after the argument separator. The local machine probe test is opt-in and skipped by default. The app uses IBM Plex Sans when available. Capturing stills requires that font, and video recording also requires FFmpeg.

```sh
cargo run --locked -- --stills captures
cargo run --locked -- --record captures/fleet.mp4
```

If a build launcher selects an older compiler, run `rustup which rustc` inside this checkout and pass the pinned tools explicitly.

```sh
RUSTC="$(rustup which rustc)" RUSTDOC="$(rustup which rustdoc)" cargo run --locked
```

Built with GPUI Kit 1.1.0 and GPUI Fast 0.1.24. The treatment of estimated CPU and available memory follows [orca-fleet-monitor](https://github.com/mswdev/orca-fleet-monitor). [MIT license](LICENSE).
