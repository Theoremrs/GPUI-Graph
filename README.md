# GPUI Graph

Explore repository history in **Git** and running work in **Compute**. Both use the same native Rust canvas. [gpui-graph](crates/gpui-graph) stores typed objects, relationships and placements. [gpui-graph-canvas](crates/gpui-graph-canvas) measures ports, routes wires and handles selection, dragging, zoom, menus and keyboard focus. [gpui-graph-history](crates/gpui-graph-history) provides read-only history, evidence and search without a GPUI dependency.

## Git

Open the current repository with `cargo run --locked -- --git .` or pass a path to another working tree. Use `cargo run --locked -- --zed-example` for the offline demo. Direct local launches keep example machine results out of search until you open Compute. The executable retains its original name, `fleet`, and reads existing settings.

1. Open **Zed example**, switch to **Compute**, press **⌘K**, type `9bf75d5` and press **Return**. The one-parent result and three proposal changes have separate identities.
2. Follow the linked review on [#63322](https://github.com/zed-industries/zed/pull/63322#pullrequestreview-6020488479) to [the proposal change](https://github.com/zed-industries/zed/commit/13fc52572759aafc5a72c85d5e2a9a10371d26e8) and [the landed code](https://github.com/zed-industries/zed/blob/9bf75d543485f1778362fedf27faf245146da531/crates/git_ui/src/git_graph.rs#L2412-L2423). The excerpt concerns the proposal tip. Its association with the landed lines is a curated reading.
3. Search `#61299` to compare the alternatives. [#61666](https://github.com/zed-industries/zed/pull/61666#issuecomment-5342886901) closed after inactivity. [#67263](https://github.com/zed-industries/zed/pull/67263#issuecomment-7098936506) closed because the earlier fix was ready.
4. Return to `9bf75d5`, collapse the files and use **Replay new HEAD**. Look for the same selection and disclosures. Search `Mac mini` and use **⌘[** to return.

The [offline fixture](crates/gpui-graph-history/fixtures/zed.json) contains four separate windows from [Zed](https://github.com/zed-industries/zed), with public metadata, selected path summaries, one review excerpt and curated links. It omits patch bodies and private thread contents. Replay and reset affect only this in-memory example. See the [verification record](docs/git-verification.md) for test coverage, conditions and remaining limits.

[Watch the Git walkthrough](docs/Git-Walkthrough.mp4) · [Explore a decision](docs/git-decisions.png) · [Compare renderer measurements](docs/git-bench/README.md)

![A selected commit in the Zed example, with its proposal lane and the linked review in Details](docs/git-selection.png)

## Compute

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

## Embed the canvas

The [two-node host](crates/gpui-graph-canvas/examples/two_nodes.rs) uses the public graph and canvas APIs, built-in cards and an in-memory graph. Drag a card to see its wire follow. Hosts can add a [menu](crates/gpui-graph-canvas/src/host.rs) to a node or to the canvas, animate a move and choose the corners of a wire. A host that builds on one backend should set `default-features = false`, or Cargo builds both. Add `-- --verify` to render, check both cards and their connection, and exit.

```sh
cargo run --locked -p gpui-graph-canvas --example two_nodes
cargo run --locked -p gpui-graph-canvas --no-default-features --features upstream --example two_nodes -- --verify
```

GPUI Kit 1.1.0 selects GPUI Fast 0.1.24 by default here. To exercise [upstream GPUI](https://zed.dev/blog/gpui-own-repository) 0.3.0 instead, disable the default features and select `upstream`. Here `upstream` includes the [small-quad backport from GPUI #1280](docs/git-renderer.md). Keep the same backend for the host and canvas. The model crate has no GPUI dependency.

### Updating an existing host

The model crate is now `gpui-graph`. Update the dependency path to `crates/gpui-graph` and import `GraphOwner`, `GraphError` and `CanvasMode` from `gpui_graph`. The serialized canvas mode and existing graph data keep their previous format.

In `CanvasChrome`, replace `header_drag: true` with `drag_by: DragBy::Header` and `false` with `DragBy::Grip`. Choose `DragBy::Node` for Compute’s behavior. Use `..Default::default()` to inherit device-specific scrolling. Create captions with `CanvasCaption::new` or `CanvasCaption::centred`.

## Verify and record

```sh
cargo test --workspace --locked
cargo run --locked -- --verify-git
cargo run --locked -- --verify-git --compact
cargo run --locked -- --verify
cargo run --locked -- --verify --compact
cargo test --workspace --locked --no-default-features --features upstream
cargo run --locked --no-default-features --features upstream -- --verify-git
cargo run --locked --no-default-features --features upstream -- --verify-git --compact
cargo run --locked --no-default-features --features upstream -- --verify
cargo run --locked --no-default-features --features upstream -- --verify --compact
```

The checks cover the decisions behind the captions, camera return, keyboard focus and measured wire geometry. The local process probe test is skipped by default. For frame times, routing costs and limits, see [measurements and methodology](docs/performance.md).

The app uses IBM Plex Sans when available. Install that font for captures and FFmpeg for video. These commands use only the built-in sample.

```sh
cargo run --locked -- --stills captures
cargo run --locked -- --record captures/fleet.mp4
cargo run --locked -- --stills-git captures/git-compact --compact --theme dark
cargo run --locked -- --record-git captures/git --theme light
```

If a build launcher selects an older compiler, run the pinned tools directly from the checkout.

```sh
PATH="$(dirname "$(rustup which rustc)"):$PATH" cargo run --locked
```

The treatment of estimated CPU and available memory follows [orca-fleet-monitor](https://github.com/mswdev/orca-fleet-monitor). The projection behind the [machines](src/hardware.rs) follows [Hairline](https://github.com/lucasmarkes/hairline) by Lucas Marques ([license](LICENSE-Hairline.txt)). [MIT license](LICENSE).
