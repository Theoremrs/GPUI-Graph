# Git 1.0 verification

## Inputs

The implementation started on `main` at `b22d651be1dbe7de7ff5402d7a21b447282d5948`. The application is GPUI Graph. Cargo still calls the executable `fleet` so existing launch commands and stored settings remain usable.

The handoff's [offline validator](../crates/gpui-graph-history/verify.py) checks the two JSON files. Run it from the history crate. Its results describe data integrity only.

```sh
(cd crates/gpui-graph-history && python3 verify.py)
```

The fixture has 100 commits, five merges, 30 comparisons and 17 evidence records. The 20 search vectors and 22 illustration vectors refer to valid targets. The Zed example is opt-in. A **source** is an authorized example or a specific local repository and worktree. A **window** is an isolated slice of history in that source. A **comparison** reads a revision relative to one chosen parent or base. A **passage** preserves a versioned excerpt or an exact span at its original revision. A **location** identifies what Back and Forward restore. A **range** folds a run of commits without changing parentage.

## Full repository

Use Rust 1.100.0. If the launcher resolves Homebrew Rust instead, prepend the pinned toolchain to PATH. Run the following from the project root with a complete local Zed clone.

```sh
export PATH="$(dirname "$(rustup which rustc)"):$PATH"
export ZED_REPOSITORY=/path/to/zed
pin=a83ce67129ca2ba66addf5f5707cd2aa775f9f5b
git -C "$ZED_REPOSITORY" rev-parse --is-shallow-repository
git -C "$ZED_REPOSITORY" replace -l
git -C "$ZED_REPOSITORY" rev-list --count "$pin"
git -C "$ZED_REPOSITORY" rev-list --first-parent --count "$pin"
cargo test --locked -p gpui-graph-history --test pinned_zed -- --ignored
cargo test --locked -p gpui-graph-history --test stress zed_pin -- --ignored
cargo run --locked -p gpui-graph-history --example parity -- "$ZED_REPOSITORY" "$pin" --json
```

The local clone had no shallow boundary, replacement refs or partial-clone filter. Pack verification and connectivity checks passed. Git reported 41,356 reachable commits, 27,797 on the first-parent walk, 3,172 merges and one root. Of the handoff's 100 commit identities, 97 are in this ancestry with exactly matching ordered parent lists. The three outside it are `ace2932`, `13fc525` and `bf8152b`, the separate proposal. The clone was made with `--no-checkout` so opening it exercises committed objects without relying on checked-out files.

The offline review and the full-clone test cover different material. The validator checks the supplied data. The parity runner compares the local object set and the ordered parents of every commit with the output of Git. All 41,356 commits matched. The 17 evidence records describe a mix of issues, reviews and outcomes.

## Engineering log

- Inspected the supplied archive, validated its vectors, compared the base revision with origin and preserved both pre-existing sibling worktrees.
- Tried the Better Design system, visual and interaction calls before implementation. The monthly quota prevented guidance. Used the supplied native reference and existing GPUI Kit conventions.
- Added a separate history library so tests can use real data without a window. Assigned Gemini Neon workers separate responsibilities for model and evidence, local Git, layout and canvas, search, illustrations, navigation and shell, drawer, palette, walkthrough, measurements and renderer integration.
- The initial native build invoked Homebrew Rust 1.99 through the host launcher and failed on `DropGuard`. Retried with the pinned compiler and ran the existing Compute verifier as a baseline. The wide walkthrough passed using requested frames.
- Added launcher tests and observed both fail against the original executable. Isolated argument parsing from window creation to reject conflicting sources before starting a connection. The first mutation run exposed gaps in compact-size, recording-mode and help tests. Added assertions and made help a parsed outcome. All four parser tests and all 14 mutations in the second run passed.
- Checked the full clone separately from the fixture to avoid mistaking offline sample coverage for local repository parity.
- Routed the request through Gemini 4 Neon. A separate review supplied 12 adversarial Git probes and another supplied 33 domain probes. These exposed shallow roots, raw filenames, parent-filter behavior, incorrect relation wording, offset ordering, incomplete range expansion, stale evidence and authorization problems. The owners added regressions. I reran both independent suites after the repairs. All 45 passed.
- The navigation boundary suite initially left 11 mutations alive. After adding tests for saved locations, activation, stale responses and expiry, all 77 mutations in the isolated navigation harness were detected. The harness uses the actual Rust module and its boundary tests. A later CLI check caught an unknown flag being reported as a missing value. The corrected parser still detected all 14 mutations.
- Tested the requested GPUI revision directly. Its link identity and API changes conflict with GPUI Kit 1.1.0. The [renderer notes](git-renderer.md) describe the small-quad backport on GPUI 0.3.0, provenance, tests, stock comparison and resolved dependency trees. All three release builds of the two-node example showed two nodes and one wire.
- The integrated launcher exposed missing GPUI traits and overlapping theme borrows. Fixed these at the UI call sites. The first wide Compute verification passed. The first compact Git verification reached the 19-file commit, then failed because the reported scroll was zero. The initial full-clone smoke measurement also showed excessive warm input latency. Review found a full snapshot copy in each History render and repeated prefix calculation. Neither run counts as acceptance.

## Reproduce the native checks

Install IBM Plex Sans for the reference typography. Full walkthrough recording also needs ffmpeg on PATH. Start in the workspace root with the toolchain set as above. Use an ordinary, complete clone whose current HEAD is the pin for the timing comparison. The parity test reads the pin by identity regardless of HEAD.

```sh
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features --features upstream
cargo run --locked -p gpui-graph-canvas --example two_nodes -- --verify
scripts/git-renderer.sh verify
scripts/git-renderer.sh trees

cargo build --release --locked --bin fleet
for mode in --verify --verify-git
do
  target/release/fleet "$mode"
  target/release/fleet "$mode" --compact
done

cargo build --release --locked --bin fleet --no-default-features --features upstream
for mode in --verify --verify-git
do
  target/release/fleet "$mode"
  target/release/fleet "$mode" --compact
done

for theme in light dark
do
  target/release/fleet --stills-git "captures/git-$theme" --theme "$theme"
  target/release/fleet --stills-git "captures/git-$theme-compact" --compact --theme "$theme"
done
target/release/fleet --record-git captures/git-film --theme light
```

The window checks exercise real input routes. The capture commands draw GPUI frames offscreen with Metal. They save the application window alone. Each capture directory contains the stills and a receipt. The movie is written to `git-walkthrough.mp4`. The timing comparison uses the separate [benchmark driver](git-metrics.md). The walkthrough includes deliberate pauses and is unsuitable for latency measurements.

```sh
mkdir -p captures/bench
cargo build --release --locked --bin fleet
cp target/release/fleet captures/bench/fast
scripts/git-renderer.sh stock-app build --release --no-default-features --features upstream --bin fleet
cp target/release/fleet captures/bench/stock
cargo build --release --locked --no-default-features --features upstream --bin fleet
cp target/release/fleet captures/bench/patched
for mode in fast stock patched
do
  "captures/bench/$mode" --bench-git "$ZED_REPOSITORY" --theme light > "captures/bench/$mode.json"
done
```

Repeat the last loop with `patched stock fast` in that order and separate output names for a second sample. The two upstream variants report the same Cargo feature. Keep the binaries separate and check their trees before comparing results.

## Integrated checks

The tested application revision for the [comparison](git-bench/README.md) and [recording](Git-Walkthrough.mp4) is `b42f43ab36afbccaa9caf58422dc64482da50180`. The [earlier comparison](git-bench/baseline/README.md) used the same workflow at `1bd576d`. Hash checks confirmed the graph sources stayed unchanged through the three release builds. Documentation and evidence follow the tested application code in Git.

| Check | Observed result |
|---|---|
| Locked Fast workspace | 397 passed, zero failed, five ignored |
| Locked patched upstream workspace | 397 passed, zero failed, five ignored |
| Optimized history suite with the full-clone tests | 112 passed, zero ignored |
| Offline fixture | Four windows, 100 commits, five merges, 30 parent comparisons, 17 evidence records and one anchored passage |
| Pinned Zed parity | 41,356 reachable, 27,797 first-parent, zero missing or extra commits, zero parent-order or topological violations |
| Formatting and linting | Workspace format check passed. Workspace Clippy passed for all targets with warnings denied |
| Fast and patched window checks | All eight runs passed. Each backend completed 33 Git and eight Compute steps in each of two window sizes |
| Patched Metal captures | 17 stills and 33 successful steps in each of four runs, 68 stills total. 2,859 H.264 frames at 30 fps decoded without error |
| Renderer | Verified active dependency trees, feature separation and the small-quad regression. The [timing table](git-bench/README.md) reports the three builds separately |

The five opt-in tests in each workspace run are two drawing exports, one local process probe and two clone-specific history tests. The separate history suite includes both clone tests. Drawing exports and the process probe were left disabled. Test counts include checks compiled into more than one target.

| Handoff ID | Evidence and scope |
|---|---|
| A · Refresh | The initial window exposes 13 commits. After replay it has 14. The return to `9bf75d5` preserves its collapsed files. The 19-file control uses real wheel input and checks the leading path and offset. A separate test changes the selection during reload. |
| B · Prerequisites | The 40-commit case keeps #65502 and #65504 distinct from #65420, expands the 37 intervening changes and treats the external Delta content as unavailable. |
| C · Reversal | The fixture tests check the chain from #48321 through #48416 to #48433, the unknown reversal reason and the added path under `multi_buffer`. |
| D · Branches | Five merges retain ordered parents. The walkthrough compares `fb3a190` against `0a2d2aa` and `40980ed` with 12 and zero changed paths respectively. |
| E · Search | Provider, palette, window and navigation tests exercise the supplied queries, ties, cancellation, permissions, stale hits, pinning, Back and cross-feature restoration. |
| F · Visual fit | The resolver and drawing tests cover the 22 vectors, fallback, bounds and terminal geometry at 1× and 2×. The four capture sets exercise both appearance modes at 2×. The separate design-service review remains unavailable. |
| G · Real Git | Temporary repositories exercise raw paths, renames, binary patches, roots, detached and linked worktrees, shallow boundaries, replacement refs, tags, multi-parent merges, disappearing refs and large diffs. The checks compare raw Git results, files, refs, index and checkout state. |
| H · Scale and permissions | The full-pin test compares every ordered parent list. A separate stress test covers 1,000 simulated identities and two checkouts. Revocation checks cover active search, cached entries, stale completions, the inspector and navigation history. |
| I · Existing app | Both backend configurations run the existing Compute journey. Host tests keep Git relations out of the executor. The [renderer trace](git-renderer.md) shows the actual dependency paths and the stock control. |

### Corrections after integration

- Fixed the wheel target in the drawer and used input events to reveal controls below the fold. The driver checks the leading file and local offset before and after replay. It also opens the overflow menu at compact widths.
- Reused immutable snapshots and cached History row measurements. The first full-clone run had cloned the entire history during each render. The initial warm search timed out and was excluded from the release comparison.
- Deferred full indexing until the initial window was ready. A diagnostic run then exposed a headless-only error. The driver drew the window without delivering the next frame callback. It reported 250 commits for both the first neighborhood and the full index. The corrected driver delivers the callback and rejects absent, canceled or inconsistent path-index coverage.
- A review of the launcher, search, return paths and Git environment prompted additional regressions. Local launches now defer sample Compute data, opening Git preserves the prior Compute location, revocation purges stale destinations and the Git oracle reads raw objects even if an unrelated repository is selected by the environment.
- The final mutation runs detected 19 of 19 changes in the command parser and 79 of 79 in the navigation harness. These counts apply to those focused runs only. The duplicate scan reported 72 candidates, including icon catalog literals. The full history coverage run passed 112 tests, including the two explicit clone tests, with 88.85% line coverage. The final coverage-based scan still had 91 entries scoring 10 or higher. Repository-wide mutation and complexity targets remain open.

- The first independent replay passed its scripted steps but found four cases beyond the walkthrough. Restoring Details above the first changed file could jump to the list. Restoring History by raw position lost the visible commit after a prepend. The inspector kept a cache for revoked sources. Escape could leave the view while a text field was composing. The repaired tests cover all four. The History regression loads 250 rows first, delivers a headless frame and checks the same partially visible row after 40 commits are prepended.
- The first camera measurement mounted three nodes yet drew none. It changed zoom without transforming the old pan offset. The corrected driver zooms around the viewport center, pans through the canvas API, measures drawn nodes and centers the range before expansion. Results from the empty viewport are excluded. The [active trees](git-bench/trees.txt) and renderer regression were checked again offline.

- After two of six runs exceeded the pan budget, the graph owner moved node and edge lookup construction out of the pan path. A fresh equivalence test compares the indexed result with the reference algorithm across shifted viewports and selection changes. The [final comparison](git-bench/README.md) keeps both measurement orders and links to the earlier runs.
- A separate Gemini Neon reviewer replayed the optimized Fast executable from the integrated build, matched the SHA-256 and completed all 33 steps in each window size. The reviewer checked selection, boundaries, ordering and source changes with the new index. No blocking findings remained.

### What was visible

The [native walkthrough](Git-Walkthrough.mp4) follows the app's input routes, with pauses to read each step. The [landed change](git-selection.png) shows separate proposal and main lanes, a single selected commit and a linked passage. The [Decisions view](git-decisions.png) distinguishes evidence links from ancestry. Compared with the supplied Compute reference, both keep the toolbar above the dotted canvas, thin wires, IBM Plex Sans and one right-hand drawer. At the compact width, secondary commands move into menus.

Compare the compact drawer [before](git-before-compact.png) and [after](git-replay-compact.png) replay. The History count increases from 13 to 14 while the same file paths remain visible. In the list body, excluding the scrollbar, the only changed pixels are in the 24-point row under the pointer before it moves to the toolbar. The selection and disclosure checks also run on the window state. The native window manager may add one logical point to the requested height. The Metal stills use the exact 1360 × 860 and 940 × 640 viewports.

Across the 68 corresponding frames before and after indexing the layout, 48 were pixel-identical. In 18 Git frames the only differences fell in the six-point scrollbar strip at the right edge of the inspector. The remaining two were dark Compute views. The opening overview changed in 4,206 of 14,035,200 RGB channel values. The machine detail changed by one intensity unit in a single pixel. All Git graph regions matched. The Compute checks passed in both sizes on both application backends.

### Limits of verification

The Better Design service reported exhausted quota for the principles and review calls, including the spacing check with native tree evidence. No Better Design approval was obtained. The GPUI accessibility metadata and keyboard tests cover reading labels, focus, shortcuts, composition handling and bounds. The macOS process lacked Accessibility trust. System VoiceOver reading order, live announcements and system input-method candidate handling remain unverified. The checks did not change privacy settings or enable VoiceOver.

## Work record and independent checks

Gemini 4 Neon High handled the component work and independent reviews. The lead chose the integration boundaries, decided the renderer compatibility path, handled command-line behavior, the final benchmark corrections and release verification. The table ties contributions to §11. Repeated IDs describe shared work and count once in the overall result. The retry column records the corrections reported by the workers. Numeric counts appear where the worker recorded a count. A zero in the compaction column means none reported during that assignment.

| Owner | IDs checked | Independent evidence and retries | Compactions |
|---|---|---|---:|
| History and evidence | A–D, H | Domain probes led to fixes for relation semantics, event time, stale evidence and access | 0 |
| Local repository | G, H | Twelve adversarial probes, then repairs for shallow and replacement boundaries, refresh, path walking and the environment | 0 |
| Search providers | E, H | Repeated denied-path, cancellation, matching and ranking cases after domain review | 0 |
| Layout and graph host | A–D, F, I | Three new layout regressions after review, followed by canvas accessibility work and one lint retry on indexed layout tests | 0 |
| Illustration catalog | F | Corrected fallback and permission cases, then checked both backing scales | 0 |
| Application shell | A, E, H, I | Revisited keyboard priority, Compute camera restoration and source revocation after the launcher audit. Reproduced and repaired R4 with two GPUI tests | 1 |
| Inspector | A, D, G, H | Retried wheel routing and full-history rendering after the native and scale checks. Added regression cases for R1–R3 and corrected their frame delivery | 1 |
| Search palette | E, H, I | Retested pending providers, ambiguity, dock state and revocation | 0 |
| Native walkthrough | A–E, I | Replaced shallow scroll attempts with wheel-driven reveals and verified both sizes | 0 |
| Renderer | I, §10 | Tested the source conflict, backported the change and retried doctests with matching rustdoc | 0 |
| Scale and measurement | H, §10 | Repeated the stress tests and separated opening, full indexing and warm operations | 0 |
| Domain review | A–F, H | 33 probes rerun after owner repairs | 0 |
| Local Git review | G, H | 12 probes rerun after owner repairs | 0 |
| Accessibility review | E, F, I | Five window tests, with live OS inspection blocked by trust | 0 |
| Local window review | G, H, I | Six tests passed after three reported edits and reruns | 0 |
| Launcher review | A, E, G–I | Returned five integration findings and documentation notes | 0 |
| First integrated replay | B–E, G, I | Zero replay retries. Accepted the core journeys, flagged R1–R4 for the other paths | 0 |
| Measurement review | H, §10 | Zero replay retries. Confirmed the full-index correction and independently identified the empty viewport | 0 |
| Release recheck | A–E, G–I | Zero retries. Replayed Fast at `1bd576d` in both sizes and verified the repairs for R1–R4 and the benchmark guards | 0 |
| Optimized release review | A–E, G–I | Zero retries. Matched the Fast executable hash and passed both 33-step replays. Reviewed the index lifetime and visible graph equivalence | 0 |
| Lead | A–I, §10 | Repeated failing launch, mutation, native scroll, indexing and visible-work checks on the integrated checkout | 2 |

The measurement reviewer reported ten tool calls. The worker runtime did not expose per-worker FPCU, cost or comparable token totals. Usage per independently accepted requirement is therefore unavailable for every worker. Tool-call counts, elapsed time and commit counts are unsuitable cost estimates.
