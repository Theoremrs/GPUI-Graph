//! The walkthrough as real pointer and keyboard input, checked after every step.
//!
//! The window verifier, the test suite and the recorder all play [`script`], so the recording shows
//! exactly the interaction that was checked. Give every act its own window update: a control's
//! events reach their subscribers only once the update that dispatched the input has finished.

use gpui_graph::{CanvasRect, PlacementId, RelationshipKind, ViewportTransform, WireSegment};
use gpui_graph_canvas::GraphCanvasHost as _;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{App, Entity, MouseButton, Pixels, Point, Window, point, px};

use crate::app::FleetApp;
use crate::fixture::{BUILD, INDEX_RUN, MINI, RIG};
use crate::host::{FleetHost, Subject, View};
use crate::machine;

#[derive(Debug, Clone, Copy)]
pub enum Act {
    PointAt(&'static str),
    Click,
    Press(&'static str),
}

impl Act {
    /// Where a pointing act puts the pointer.
    pub fn aim(self, window: &Window) -> Option<Point<Pixels>> {
        match self {
            Self::PointAt(id) => Some(window.find(id).bounds().center()),
            _ => None,
        }
    }
}

pub struct Beat {
    pub name: &'static str,
    /// What the recording says while the result is on screen.
    pub line: &'static str,
    pub detail: &'static str,
    pub acts: &'static [Act],
    pub still: Option<&'static str>,
    /// Seconds a viewer needs to read the result. Zero leaves the beat out of the recording.
    pub hold: f32,
    pub check: fn(&mut Journey, &mut Window, &mut App),
}

pub struct Journey {
    pub app: Entity<FleetApp>,
    pub pointer: Point<Pixels>,
    home: ViewportTransform,
    wires_at_rest: usize,
    pub receipt: serde_json::Map<String, serde_json::Value>,
}

impl Journey {
    pub fn new(app: Entity<FleetApp>, cx: &App) -> Self {
        let home = app.read(cx).canvas().read(cx).transform();
        Self {
            app,
            pointer: point(px(600.0), px(560.0)),
            home,
            wires_at_rest: 0,
            receipt: serde_json::Map::new(),
        }
    }

    pub fn act(&mut self, act: Act, window: &mut Window, cx: &mut App) {
        window.render_frame(cx);
        match act {
            Act::PointAt(_) => {
                self.pointer = act.aim(window).expect("a pointing act has a target");
                window.pointer_move(self.pointer, None, cx);
            }
            Act::Click => {
                window.pointer_down(self.pointer, MouseButton::Left, cx);
                window.pointer_up(self.pointer, MouseButton::Left, cx);
            }
            Act::Press(key) => window.press(key, cx),
        }
    }

    /// Let the camera arrive and the last measurements settle.
    pub fn rest(&self, window: &mut Window, cx: &mut App) {
        window.render_frame(cx);
        for _ in 0..60 {
            if !self.app.read(cx).is_gliding(cx) {
                break;
            }
            self.app
                .update(cx, |app, cx| app.advance_camera(1.0 / 30.0, cx));
            window.render_frame(cx);
        }
        assert!(!self.app.read(cx).is_gliding(cx), "the camera arrives");
        for _ in 0..3 {
            window.render_frame(cx);
        }
    }

    pub fn check(&mut self, beat: &Beat, window: &mut Window, cx: &mut App) {
        self.rest(window, cx);
        (beat.check)(self, window, cx);
        assert_geometry(&self.app, cx);
        self.receipt.insert(beat.name.into(), "passed".into());
    }

    fn view(&self, cx: &App) -> View {
        self.app.read(cx).host().read(cx).view()
    }

    fn placement(&self, subject: Subject, cx: &App) -> PlacementId {
        let host = self.app.read(cx).host().read(cx);
        host.placement_of(subject).expect("on the canvas").clone()
    }

    fn transform(&self, cx: &App) -> ViewportTransform {
        self.app.read(cx).canvas().read(cx).transform()
    }
}

/// How far below the top of a card its wires arrive.
fn port_of(host: &FleetHost, id: &PlacementId, card: &CanvasRect, zoom: f32) -> f32 {
    match host.subject(id) {
        Some(Subject::Machine(machine)) if host.history().is_none() => host
            .fleet
            .machine(&machine)
            .map_or(card.height * 0.5, |m| machine::port(m.kind) * zoom),
        _ => card.height * 0.5,
    }
}

/// Wires attach to measured ports, run at right angles, and stay out of every other card.
pub fn assert_geometry(app: &Entity<FleetApp>, cx: &App) {
    let canvas = app.read(cx).canvas().read(cx);
    let nodes = canvas.node_bounds();
    let wires = canvas.resolved_wires();
    let host = app.read(cx).host().read(cx);
    let zoom = canvas.transform().zoom;
    let expected = host.connections().len();
    assert_eq!(wires.len(), expected, "every connection is drawn");
    assert!(canvas.unresolved_links().is_empty());
    for wire in &wires {
        assert!(wire.ports_measured, "{:?} uses real ports", wire.to);
        assert!(!wire.has_arrow(), "Fleet connections end in sockets");
        assert!(wire.label.is_none(), "no labels on Fleet connections");
        // The queue port belongs to the next job, a machine's are its jacks, and any other belongs
        // to the whole card. Allow for rounding during zoom and device snapping.
        for (port, point) in [(&wire.from, wire.route.start), (&wire.to, wire.route.end())] {
            if host.subject(&port.placement_id) == Some(Subject::Queue) {
                continue;
            }
            let card = &nodes[&port.placement_id];
            let center = card.y + port_of(host, &port.placement_id, card, zoom);
            assert!(
                (point.y - center).abs() <= 1.5,
                "{port:?} at {} should meet its port at {center}",
                point.y
            );
        }
        let mut from = wire.route.start;
        for segment in &wire.route.segments {
            let to = segment.end();
            if matches!(segment, WireSegment::Line(_)) {
                assert!(
                    (from.x - to.x).abs() < 2.5 || (from.y - to.y).abs() < 2.5,
                    "right angles only: {from:?} to {to:?}"
                );
            }
            from = to;
        }
        for (placement_id, rect) in &nodes {
            if *placement_id != wire.from.placement_id && *placement_id != wire.to.placement_id {
                assert!(
                    !wire.route.enters(rect),
                    "{:?} to {:?} crosses {:?} at {rect:?}: {:?}",
                    host.subject(&wire.from.placement_id),
                    host.subject(&wire.to.placement_id),
                    host.subject(placement_id),
                    wire.route
                );
            }
        }
    }
}

pub fn script() -> Vec<Beat> {
    vec![
        Beat {
            name: "fleet",
            line: "What needs attention?",
            detail: "A strained server, a waiting conversation and an offline rig.",
            acts: &[],
            still: Some("01-fleet.png"),
            hold: 2.6,
            check: |journey, window, cx| {
                journey.home = journey.transform(cx);
                let app = journey.app.read(cx);
                let host = app.host().read(cx);
                journey.wires_at_rest = host.connections().len();
                // Check the numbers behind the recording against the actual example data.
                let job = host.fleet.queue.first().expect("a job is waiting");
                assert_eq!(job.title, "Integration tests");
                assert_eq!(job.memory, 8.0);
                assert_eq!(host.attention().len(), 3);
                let build = host.fleet.machine(BUILD).expect("build server");
                let available = build
                    .memory
                    .available
                    .and_then(|v| v.settled())
                    .expect("measured memory");
                assert_eq!(available, 5.9);
                assert!((job.memory - available - 2.1).abs() < 0.01);
                assert_eq!(host.strained_machine().map(|m| m.id.as_str()), Some(BUILD));
                let bounds = app.canvas().read(cx).viewport_bounds().expect("drawn");
                for (_, card) in app.canvas().read(cx).node_bounds() {
                    let (left, top) = (f32::from(bounds.left()), f32::from(bounds.top()));
                    assert!(
                        card.x >= left
                            && card.y >= top
                            && card.right() <= left + f32::from(bounds.size.width)
                            && card.bottom() <= top + f32::from(bounds.size.height),
                        "the whole fleet is in view"
                    );
                }
                // Even stacks should straddle their machine's jack just as an odd
                // stack puts its middle run there. Only check the initial arrangement.
                let cards = app.canvas().read(cx).node_bounds();
                for machine in &host.fleet.machines {
                    let card = cards[&journey.placement(Subject::Machine(machine.id.clone()), cx)];
                    let mut runs = host.fleet.runs_on(&machine.id);
                    let Some(first) = runs.next() else { continue };
                    let last = runs.last().unwrap_or(first);
                    let top = cards[&journey.placement(Subject::Run(first.id.clone()), cx)].y;
                    let bottom =
                        cards[&journey.placement(Subject::Run(last.id.clone()), cx)].bottom();
                    let zoom = app.canvas().read(cx).transform().zoom;
                    let offset = (top + bottom) * 0.5 - card.y - machine::port(machine.kind) * zoom;
                    assert!(
                        offset.abs() <= 1.5,
                        "{} runs off centre by {offset}",
                        machine.name
                    );
                }
                for (machine, run) in [
                    (MINI, "release-notes"),
                    (BUILD, INDEX_RUN),
                    (RIG, "benchmarks"),
                ] {
                    let machine = journey.placement(Subject::Machine(machine.into()), cx);
                    let run = journey.placement(Subject::Run(run.into()), cx);
                    let wires = app.canvas().read(cx).resolved_wires();
                    let wire = wires
                        .iter()
                        .find(|w| w.from.placement_id == machine && w.to.placement_id == run)
                        .expect("the run is wired to its machine");
                    assert_eq!(wire.route.segments.len(), 1, "level cards, straight wire");
                }
                assert!(window.find("fleet-origin").bounds().size.width > px(100.0));
            },
        },
        Beat {
            name: "machine",
            line: "The build server is 2.1 GB short.",
            detail: "The tests need 8 GB. Only 5.9 GB is available.",
            acts: &[Act::PointAt("fleet-open-strained"), Act::Click],
            still: Some("02-strained-machine.png"),
            hold: 3.0,
            check: |journey, window, cx| {
                assert_eq!(journey.view(cx), View::Machine(BUILD.into()));
                let machine = journey.placement(Subject::Machine(BUILD.into()), cx);
                let run = journey.placement(Subject::Run(INDEX_RUN.into()), cx);
                let nodes = journey.app.read(cx).canvas().read(cx).node_bounds();
                let pane = window.find("fleet-pane").bounds();
                for card in [&nodes[&machine], &nodes[&run]] {
                    assert!(
                        card.x >= 0.0 && card.right() <= f32::from(pane.left()),
                        "the machine and its runs are beside the pane, not under it"
                    );
                }
                window.find("fleet-verdict").bounds();
            },
        },
        Beat {
            name: "run",
            line: "The index rebuild holds 38.4 GB.",
            detail: "The agent is keeping both versions in memory for comparison.",
            acts: &[Act::PointAt("fleet-holder-index-rebuild"), Act::Click],
            still: Some("03-responsible-run.png"),
            hold: 4.0,
            check: |journey, window, cx| {
                assert_eq!(journey.view(cx), View::Run(INDEX_RUN.into()));
                let fleet = &journey.app.read(cx).host().read(cx).fleet;
                let run = fleet.run(INDEX_RUN).expect("index rebuild");
                assert_eq!(run.memory.and_then(|v| v.settled()), Some(38.4));
                assert!(
                    run.thread
                        .iter()
                        .any(|turn| turn.text.contains("Both indexes are loaded"))
                );
                window.find("fleet-blame").bounds();
                window.find("fleet-thread").bounds();
            },
        },
        Beat {
            name: "history",
            line: "Two checkouts of search/index-v2.",
            detail: "The rig went offline. Its commit and second pass are unverified.",
            acts: &[Act::PointAt("fleet-history"), Act::Click],
            still: Some("04-history.png"),
            hold: 4.0,
            check: |journey, window, cx| {
                use crate::history::BENCHMARKS;
                let app = journey.app.read(cx);
                let host = app.host().read(cx);
                let history = host.history().expect("History selected");
                let index = journey.placement(Subject::Run(INDEX_RUN.into()), cx);
                assert_eq!(host.selected_placement_id(cx), Some(index.clone()));
                assert_eq!(app.canvas().read(cx).focused_placement(window), Some(index));
                let (group, entry) = host.checkout(INDEX_RUN).unwrap();
                assert_eq!(group.name, "search/index-v2");
                assert!(entry.commit.is_some());
                assert!(host.checkout(BENCHMARKS).unwrap().1.commit.is_none());
                let target = history
                    .groups
                    .iter()
                    .find(|(_, b)| b.name == group.name)
                    .unwrap()
                    .0;
                let wires = app.canvas().read(cx).resolved_wires();
                for id in [INDEX_RUN, BENCHMARKS] {
                    let run = journey.placement(Subject::Run(id.into()), cx);
                    assert!(
                        wires
                            .iter()
                            .any(|w| w.from.placement_id == run && &w.to.placement_id == target)
                    );
                }
                let rig = host.fleet.machine(crate::fixture::RIG).unwrap();
                assert!(!rig.is_online());
                assert_eq!(host.fleet.run(BENCHMARKS).unwrap().machine, rig.id);
            },
        },
        Beat {
            name: "back to fleet",
            line: "Which machine has room?",
            detail: "Compare the same job across the fleet.",
            acts: &[Act::Press("escape")],
            still: Some("05-back-in-place.png"),
            hold: 1.4,
            check: |journey, window, cx| {
                assert_eq!(journey.view(cx), View::Fleet);
                let (now, home) = (journey.transform(cx), journey.home);
                assert!(
                    now == home,
                    "the camera is back where it was: {home:?}, now {now:?}"
                );
                let run = journey.placement(Subject::Run(INDEX_RUN.into()), cx);
                let app = journey.app.read(cx);
                assert_eq!(
                    app.host().read(cx).selected_placement_id(cx),
                    Some(run.clone())
                );
                assert_eq!(
                    app.canvas().read(cx).focused_placement(window),
                    Some(run),
                    "the keyboard is on the same card"
                );
            },
        },
        Beat {
            name: "preview placement",
            line: "The tests fit on the Mac mini.",
            detail: "After placement, 15.8 GB would remain available.",
            acts: &[Act::PointAt("fleet-preview"), Act::Click],
            still: Some("06-placement-preview.png"),
            hold: 3.6,
            check: |journey, window, cx| {
                let host = journey.app.read(cx).host().read(cx);
                assert_eq!(
                    host.preview().and_then(|p| p.machine.as_deref()),
                    Some(MINI)
                );
                let mini = host.fleet.machine(MINI).expect("Mac mini");
                let job = &host.preview().expect("placement preview").job;
                assert!(matches!(
                    crate::telemetry::fit(mini, job),
                    crate::telemetry::Fit::Fits { left, .. } if (left - 15.8).abs() < 0.01
                ));
                let simulated: Vec<_> = host
                    .connections()
                    .iter()
                    .filter(|c| c.relationship == RelationshipKind::Contains)
                    .collect();
                assert_eq!(simulated.len(), 1, "one simulated wire");
                assert_eq!(host.fleet, crate::fixture::fleet(), "no reading changed");
                window.find("fleet-note-mac-mini").bounds();
                window.find("fleet-note-build-server").bounds();
            },
        },
        Beat {
            name: "clear preview",
            line: "",
            detail: "",
            acts: &[Act::Press("escape")],
            still: None,
            hold: 0.0,
            check: |journey, _, cx| {
                let host = journey.app.read(cx).host().read(cx);
                assert!(host.preview().is_none());
                assert_eq!(host.connections().len(), journey.wires_at_rest);
            },
        },
        Beat {
            name: "overview",
            line: "",
            detail: "",
            acts: &[
                Act::Press("cmd--"),
                Act::Press("cmd--"),
                Act::Press("cmd--"),
            ],
            still: Some("07-overview.png"),
            hold: 0.0,
            check: |journey, _, cx| {
                let app = journey.app.read(cx);
                let layout = app.canvas().read(cx).last_resolved_layout().unwrap();
                assert_eq!(
                    layout.detail_level,
                    gpui_graph::SemanticDetailLevel::CompactSummary
                );
            },
        },
    ]
}
