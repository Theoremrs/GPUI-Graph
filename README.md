# GPUI Graph

Build native graphs in Rust. [gpui-graph](crates/gpui-graph) stores typed objects, relationships and placements. [gpui-graph-canvas](crates/gpui-graph-canvas) measures ports, routes wires and handles selection, dragging, zoom, menus and keyboard focus the way [React Flow](https://reactflow.dev) does. Start with [two nodes and a wire](crates/gpui-graph-canvas/examples/two_nodes.rs) or see how Fleet supplies its own cards and behavior.

## Fleet, the sample app

**The build server is nearly out of memory. Did the index rebuild finish, and can the tests run somewhere else?**

Follow a run from its machine to its conversation. Switch to History to see where two checkouts meet, which revision was reported and where the evidence stops. Preview the next job against every machine. The [recorder](src/film.rs), [regression tests](tests/fleet.rs) and window verifier replay the same [pointer and keyboard journey](src/story.rs).

[Watch the 23-second walkthrough](docs/Fleet-Walkthrough.mp4) · [View the placement still](docs/placement.png) · [Connect your machines](docs/live-data.md)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/placement.png">
  <img src="docs/Fleet.webp" alt="Fleet traces the build server’s memory use to an index rebuild, checks related work on an offline rig and previews integration tests on a Mac mini.">
</picture>

## Try it on macOS

Install Xcode Command Line Tools and rustup. This checkout pins Rust 1.100.0. After the first build, the sample works offline without a Delta installation, an account or access to other machines.

```sh
git clone https://github.com/Theoremrs/GPUI-Graph.git
cd GPUI-Graph
cargo run --locked
```

1. Press **⌘J** for **Needs attention**. The build server has 5.9 GB available. The tests need 8 GB. Repeated presses cycle through a waiting conversation and an offline machine.
2. On the server, open **Rebuild search index** under **Memory by run**. The agent is keeping both indexes in memory for comparison and holds 38.4 GB.
3. Press **⌘2** for **History**. Follow the highlighted run to `search/index-v2`. **Compare index speed** on the offline rig also reaches that branch. Only the build server reported commit `3f82b7a`. Press **Enter** to inspect the selected conversation and **Esc** to close it.
4. From the History canvas, press **Esc** or **⌘1** for **Machines**. Your selection and camera return. Press **⌘P** to preview the tests. The Mac mini would have 15.8 GB left. Click **Build the docs** to compare a smaller job.

Each machine is drawn as the device it is, and says something only when it needs you. A screen shows that machine's own CPU history. Point at a machine and part of it moves: the Mac mini lifts its lid, the server slides out a tray. A tooltip has its CPU, memory and disk. Click to choose a machine, or double-click to open it.

Zoom out with **⌘−** for larger names and shorter run cards. Use **⌘=** to zoom in, **⌘0** to fit, **Tab** and **Enter** to inspect a card, and **Esc** to step back. For a smaller light window run `cargo run --locked -- --compact --theme light`.

![Compact History view. Two search runs on different machines converge on the same sample branch. The offline rig’s revision is unverified.](docs/history.png)

### See what a machine is building

Right-click a machine and choose **Show Build Queue**, or select it and press **⌘B**. Every build becomes a card of its own, connected to the machine. The nearest one is next. The machine opens up, its builds and their connections light up, and the other wires step back.

![The Mac mini has its lid raised. One green rail connects it to its five waiting builds. The other machines and runs keep their places.](docs/build-queue.png)

A build that is compiling stands first, in blue. A small mark shows that a build is held back, for example until there is disk space. Builds that leave the queue leave the canvas, and the others move up. When a machine goes silent, its last known queue stays with dashed outlines. Any number of machines can show their queues. **Esc** hides the highlighted one, and the last to go gives you back the view you had.

Turn the highlight off or pick its color in **Settings** (**⌘,**). To see a queue change, replay two builds that wait for disk space while a later one goes ahead:

```sh
cargo run --locked -- --replay tests/fixtures/full-disk.json
```

### Move around

| To | Do this |
| --- | --- |
| Pan | Drag the canvas, or scroll with two fingers |
| Zoom | Pinch, turn a mouse wheel, hold **⌘** and scroll, or double-click the canvas |
| Open a card | Double-click it, or press **Enter** |
| Move a card | Drag it from anywhere, or use the arrow keys (**Shift** for larger steps) |
| Select several cards | **⌘**- or **Shift**-click them, or hold **Shift** and draw a box |
| Clear the selection | Click the canvas |

Dragging a card to the edge moves the canvas along. Settings decides whether scrolling pans or zooms. Two things differ from React Flow. A card dropped on another one moves beside it, and a build cannot be moved, because its place says when its turn comes.

### What the connections mean

- **Sample.** The five machines, runs and conversations are [invented](src/fixture.rs). History uses [explicit checkout records](src/history.rs) for the same run IDs. A shared branch proves neither a shared commit nor a dependency. The dashed path marks missing contact with the bench rig.
- **Live.** [Opt in](docs/live-data.md) to a JSON file or specified machine probes. Fleet keeps the positions of surviving cards and updates assignments by ID. The job used for capacity previews is an example. Machine build queues come from the reported status. History is available only in the sample. A [saved Delta status](docs/live-data.md#optional-delta-conversation-links) can link a run to its source conversation without copying messages.
- **Preview.** The temporary wire compares memory, idle cores and disk. A measured shortage rules out a machine. Stale, missing or estimated readings cannot establish a fit. The [ranking](src/telemetry.rs) favors the largest remaining fraction of memory. Fleet never dispatches jobs.

## Use the canvas outside Fleet

The [two-node host](crates/gpui-graph-canvas/examples/two_nodes.rs) uses the public graph and canvas APIs, built-in cards and an in-memory graph. Drag a card to see its wire follow. Hosts can add a [menu](crates/gpui-graph-canvas/src/host.rs) to a node or to the canvas, animate a move and choose the corners of a wire. A host that builds on one backend should set `default-features = false`, or Cargo builds both. Add `-- --verify` to render, check both cards and their connection, and exit.

```sh
cargo run --locked -p gpui-graph-canvas --example two_nodes
cargo run --locked -p gpui-graph-canvas --no-default-features --features upstream --example two_nodes -- --verify
```

GPUI Kit 1.1.0 selects GPUI Fast 0.1.24 by default here. To exercise [upstream GPUI](https://zed.dev/blog/gpui-own-repository) 0.3.0 instead, disable the default features and select `upstream`. Keep the same backend for the host and canvas. The model crate has no GPUI dependency.

### Updating an existing host

The model crate is now `gpui-graph`. Update the dependency path to `crates/gpui-graph` and import `GraphOwner`, `GraphError` and `CanvasMode` from `gpui_graph`. The serialized canvas mode and existing graph data keep their previous format.

In `CanvasChrome`, replace `header_drag: true` with `drag_by: DragBy::Header` and `false` with `DragBy::Grip`. Choose `DragBy::Node` for Fleet’s behavior. Use `..Default::default()` to inherit device-specific scrolling. Create captions with `CanvasCaption::new` or `CanvasCaption::centred`.

## Verify and record

```sh
cargo test --workspace --locked
cargo run --locked -- --verify
cargo run --locked -- --verify --compact
cargo test --workspace --locked --no-default-features --features upstream
cargo run --locked --no-default-features --features upstream -- --verify
cargo run --locked --no-default-features --features upstream -- --verify --compact
```

The checks cover the decisions behind the captions, camera return, keyboard focus and measured wire geometry. The local process probe test is skipped by default. For frame times, routing costs and limits, see [measurements and methodology](docs/performance.md).

The app uses IBM Plex Sans when available. Install that font for captures and FFmpeg for video. These commands use only the built-in sample.

```sh
cargo run --locked -- --stills captures
cargo run --locked -- --record captures/fleet.mp4
```

If a build launcher selects an older compiler, run the pinned tools directly from the checkout.

```sh
PATH="$(dirname "$(rustup which rustc)"):$PATH" cargo run --locked
```

The treatment of estimated CPU and available memory follows [orca-fleet-monitor](https://github.com/mswdev/orca-fleet-monitor). The projection behind the [machines](src/hardware.rs) follows [Hairline](https://github.com/lucasmarkes/hairline) by Lucas Marques ([license](LICENSE-Hairline.txt)). [MIT license](LICENSE).
