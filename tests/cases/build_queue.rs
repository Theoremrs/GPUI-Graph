//! Build queues: what is read from a scheduler, and how the graph keeps up with it.

use std::collections::BTreeMap;

use super::*;
use builds::{Build, BuildQueue, BuildState, Hold, from_board};
use gpui_graph::{PlacementId, WireSegment};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{MouseButton, SharedString};
use serde_json::json;

const PLAIN: BuildState = BuildState::Waiting;
const DISK: BuildState = BuildState::Held(Hold::Disk);

fn build(id: &str, name: &str, state: BuildState) -> Build {
    Build {
        id: id.into(),
        name: name.into(),
        state,
    }
}

fn known(builds: Vec<Build>) -> BuildQueue {
    BuildQueue::Known {
        builds,
        current: true,
    }
}

fn many(prefix: &str, count: usize) -> Vec<Build> {
    (0..count)
        .map(|ix| build(&format!("{prefix}{ix}"), "Search engine", PLAIN))
        .collect()
}

fn fleet_with(queues: impl IntoIterator<Item = (&'static str, BuildQueue)>) -> telemetry::Fleet {
    let mut fleet = fleet();
    for (machine, queue) in queues {
        fleet.builds.insert(machine.into(), queue);
    }
    fleet
}

/// Where a card is. Its height can differ between the card and its summary.
fn corner(rect: &CanvasRect) -> (f32, f32) {
    (rect.x, rect.y)
}

fn card_of(machine: &str, id: &str) -> PlacementId {
    PlacementId::new(format!("build/{machine}/{id}"))
}

impl Bench {
    /// Show or hide the build queue from the menu a secondary click on the machine opens.
    fn choose_build_queue(&self, machine: &str, cx: &mut TestAppContext) {
        self.with(cx, |app, window, cx| {
            let host = app.read(cx).host().read(cx);
            let card = host.placement_of(Subject::Machine(machine.into())).unwrap();
            let frame = SharedString::from(format!("gwb-node-frame-{}", card.as_str()));
            window.right_click(frame, cx);
            window.render_frame(cx);
        });
        self.with(cx, |app, window, cx| {
            let host = app.read(cx).host().read(cx);
            let does = match host.open_queue(machine) {
                Some(_) => "Hide Build Queue",
                None => "Show Build Queue",
            };
            let item = window.find_by_label(does).bounds().center();
            window.pointer_move(item, None, cx);
            window.pointer_down(item, MouseButton::Left, cx);
            window.pointer_up(item, MouseButton::Left, cx);
        });
        self.rest(cx);
    }

    pub(super) fn toggle(&self, machine: &str, cx: &mut TestAppContext) {
        self.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.toggle_queue(machine, cx));
        });
        self.rest(cx);
    }

    fn give(&self, fleet: telemetry::Fleet, cx: &mut TestAppContext) {
        refresh_bench(self, fleet, cx);
        self.with(cx, |app, _, cx| assert_wires_clear_of_cards(app, cx));
    }

    fn select(&self, card: &PlacementId, cx: &mut TestAppContext) {
        self.with(cx, |app, window, cx| {
            let (canvas, host) = (app.read(cx).canvas().clone(), app.read(cx).host().clone());
            canvas.update(cx, |canvas, cx| canvas.focus_placement(card, window, cx));
            host.update(cx, |host, cx| host.select_placement(Some(card.clone()), cx));
        });
        self.rest(cx);
        assert_eq!(self.selected(cx).as_ref(), Some(card));
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<PlacementId> {
        self.with(cx, |app, _, cx| {
            app.read(cx).host().read(cx).selected_placement_id(cx)
        })
    }

    /// The builds of a machine from the nearest to the furthest, as they are drawn.
    fn by_distance(&self, machine: &str, cx: &mut TestAppContext) -> Vec<String> {
        let cards = drawn(self, cx);
        let from = cards[&Subject::Machine(machine.into())].center();
        let mut builds: Vec<_> = cards
            .iter()
            .filter_map(|(subject, rect)| match subject {
                Subject::Build(owner, id) if owner == machine => {
                    let at = rect.center();
                    Some(((at.x - from.x).hypot(at.y - from.y), id.clone()))
                }
                _ => None,
            })
            .collect();
        builds.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(
            builds.windows(2).all(|pair| pair[1].0 - pair[0].0 > 20.0),
            "each build is clearly further away than the one before it"
        );
        builds.into_iter().map(|(_, id)| id).collect()
    }
}

/// Follows every wire with its own arithmetic, sharing nothing with the router's collision checks.
fn assert_wires_clear_of_cards(app: &Entity<FleetApp>, cx: &App) {
    let canvas = app.read(cx).canvas().read(cx);
    let nodes = canvas.node_bounds();
    for wire in canvas.resolved_wires() {
        let mut from = wire.route.start;
        for segment in &wire.route.segments {
            let to = segment.end();
            let length = (to.x - from.x).hypot(to.y - from.y);
            let steps = (length / 2.0).ceil().max(8.0) as usize;
            for step in 0..=steps {
                let t = step as f32 / steps as f32;
                let mix = |a: f32, b: f32| a + (b - a) * t;
                let at = match segment {
                    WireSegment::Line(_) => (mix(from.x, to.x), mix(from.y, to.y)),
                    WireSegment::Cubic { first, second, .. } => {
                        let along = |p: [f32; 4]| {
                            let (a, b, c) = (mix(p[0], p[1]), mix(p[1], p[2]), mix(p[2], p[3]));
                            mix(mix(a, b), mix(b, c))
                        };
                        (
                            along([from.x, first.x, second.x, to.x]),
                            along([from.y, first.y, second.y, to.y]),
                        )
                    }
                };
                for (id, card) in &nodes {
                    let ends = *id == wire.from.placement_id || *id == wire.to.placement_id;
                    assert!(
                        ends || at.0 <= card.x + 1.5
                            || at.0 >= card.right() - 1.5
                            || at.1 <= card.y + 1.5
                            || at.1 >= card.bottom() - 1.5,
                        "{:?} runs through {id:?} at {at:?}",
                        wire.to
                    );
                }
            }
            from = to;
        }
    }
}

// What a scheduler says

#[test]
fn a_board_becomes_builds_in_its_own_order_and_nothing_private_is_kept() {
    let board = json!({
        "slots": 1, "read_at_ms": 5, "free_gib": 1, "floor_gib": 25, "lowest_at": "/secret",
        "running": [{"handle": "sched1", "check": "cargo", "cwd": "/secret/app", "owner": "me",
                     "command": "cargo build --token hunter2", "name": "Search"}],
        "waiting": [
            {"rank": "high", "sequence": 416, "handle": "sched9716", "check": "cargo"},
            {"rank": "normal", "sequence": 90, "handle": "b1c2", "check": "77aa"},
            {"rank": "high", "sequence": 12, "handle": "sched3", "check": "cargo", "waiting_for": "disk"},
            {"rank": "high", "sequence": 13, "handle": "sched4", "check": "cargo", "waiting_for": "moon"}
        ]
    });
    let builds = from_board(&board).expect("a board");
    let seen: Vec<_> = builds.iter().map(|b| (b.name.as_str(), b.state)).collect();
    assert_eq!(
        seen,
        [
            ("Search", BuildState::Compiling),
            ("Cargo build", PLAIN),
            ("Build", PLAIN),
            // Little free space is not a reason. Only the scheduler's own word is.
            ("Cargo build", DISK),
            ("Cargo build", BuildState::Held(Hold::Other)),
        ]
    );
    let kept = format!("{builds:?}");
    for private in ["secret", "hunter2", "me\"", "416"] {
        assert!(!kept.contains(private), "{private} was kept: {kept}");
    }
    assert!(
        builds
            .iter()
            .all(|b| !b.name.contains(|c: char| c.is_ascii_digit()))
    );
}

#[test]
fn names_that_are_paths_or_identifiers_are_not_shown() {
    let name = |name: &str| {
        let board =
            json!({"running": [], "waiting": [{"handle": "a", "check": "x", "name": name}]});
        from_board(&board).unwrap()[0].name.clone()
    };
    assert_eq!(name("GPUI-Graph"), "GPUI-Graph");
    for bad in [
        "/Users/me/app",
        "C:\\app",
        "48213",
        "",
        "a\nb",
        &"n".repeat(61),
    ] {
        assert_eq!(name(bad), "Build", "{bad:?}");
    }
}

#[test]
fn a_build_keeps_its_identity_while_the_scheduler_moves_it_around() {
    let id = |entry: serde_json::Value, list: &str| {
        let mut board = json!({"running": [], "waiting": []});
        board[list] = json!([entry]);
        from_board(&board).unwrap()[0].id.clone()
    };
    let waiting = id(
        json!({"rank": "high", "sequence": 4, "handle": "sched7", "check": "cargo"}),
        "waiting",
    );
    // Parked for disk space, back at another rank, with a new sequence after giving way, and at work.
    for (entry, list) in [
        (
            json!({"rank": "high", "sequence": 4, "handle": "sched7", "check": "cargo", "waiting_for": "disk"}),
            "waiting",
        ),
        (
            json!({"rank": "normal", "sequence": 4, "handle": "sched7", "check": "cargo"}),
            "waiting",
        ),
        (
            json!({"rank": "normal", "sequence": 31, "handle": "sched7", "check": "cargo"}),
            "waiting",
        ),
        (
            json!({"handle": "sched7", "check": "cargo", "command": "x"}),
            "running",
        ),
    ] {
        assert_eq!(id(entry, list), waiting);
    }
}

#[test]
fn unusual_boards_neither_lose_builds_nor_pass_for_empty_queues() {
    for bad in [
        json!(null),
        json!({}),
        json!({"waiting": []}),
        json!({"running": [], "waiting": {}}),
        json!({"running": [], "waiting": vec![json!({}); builds::MOST_BUILDS + 1]}),
    ] {
        assert_eq!(from_board(&bad), None);
    }
    // No handles, a slot whose holder is not written down yet, and one ticket listed twice.
    let odd = from_board(&json!({
        "running": [{"slot": 0}, {"handle": "a", "check": "cargo"}],
        "waiting": [{"handle": "a", "check": "cargo"}, {"handle": "b", "check": "c", "sequence": 1},
                    {"handle": "b", "check": "c", "sequence": 2}, {"sequence": 9}, {}]
    }))
    .unwrap();
    assert_eq!(odd.len(), 6, "the one that just started is counted once");
    let ids: std::collections::BTreeSet<_> = odd.iter().map(|b| &b.id).collect();
    assert_eq!(ids.len(), odd.len(), "{odd:?}");
}

#[test]
fn a_failed_or_missing_answer_leaves_the_last_queue_and_marks_it_old() {
    let host = &hosts()[0];
    let mut snapshot = live::Snapshot::of(&hosts());
    let queue = |snapshot: &live::Snapshot, now| snapshot.fleet(now).builds_on("Build").clone();
    assert_eq!(
        queue(&snapshot, 1000),
        BuildQueue::Unavailable,
        "never asked"
    );

    snapshot.record(host, collect::parse_report(PROBED), 1000);
    assert_eq!(
        queue(&snapshot, 1000),
        BuildQueue::Unavailable,
        "no scheduler"
    );

    let board = r#"{"running":[],"waiting":[{"handle":"sched7","check":"cargo","name":"Site"}]}"#;
    let with = |board: &str| PROBED.replace("end\tok", &format!("builds\t{board}\nend\tok"));
    snapshot.record(host, collect::parse_report(&with(board)), 1010);
    assert!(queue(&snapshot, 1010).is_current());
    assert_eq!(queue(&snapshot, 1010).builds()[0].name, "Site");

    for broken in ["", "nonsense", "{}"] {
        let report = collect::parse_report(&with(broken)).expect("its readings still count");
        assert!(report.cpu.is_some() && !report.agents.is_empty());
        snapshot.record(host, Ok(report), 1020);
        let kept = queue(&snapshot, 1020);
        assert_eq!(
            (kept.builds().len(), kept.is_current()),
            (1, false),
            "{broken:?}"
        );
    }
    snapshot.record(host, collect::parse_report(&with(board)), 1030);
    assert!(queue(&snapshot, 1030).is_current());
    snapshot.record(host, Err("Cannot be reached".into()), 1100);
    let kept = queue(&snapshot, 1100);
    assert_eq!((kept.builds().len(), kept.is_current()), (1, false));

    let empty = r#"{"running":[],"waiting":[]}"#;
    snapshot.record(host, collect::parse_report(&with(empty)), 1110);
    assert_eq!(queue(&snapshot, 1110).note(), Some("No builds waiting"));
}

#[test]
fn a_live_file_takes_a_board_as_the_scheduler_prints_it() {
    let with = |board: &str| {
        LIVE.replace(
            r#""id": "two","#,
            &format!(r#""id": "two", "builds": {board},"#),
        )
    };
    let dated = r#"{"slots":1,"running":[],"waiting":[{"handle":"a","check":"cargo"}],"read_at_ms":1015000}"#;
    let old = snapshot(&with(dated));
    assert!(!old.fleet(1014).builds_on("two").is_current());
    assert!(old.fleet(1020).builds_on("two").is_current());
    assert!(!old.fleet(1100).builds_on("two").is_current());
    assert_eq!(old.fleet(1020).builds_on("one"), &BuildQueue::Unavailable);
    let undated = snapshot(&with(&dated.replace(r#","read_at_ms":1015000"#, "")));
    assert!(!undated.fleet(1020).builds_on("two").is_current());
    let mut next = snapshot(LIVE);
    next.remember_queues(&old);
    let kept = next.fleet(1020);
    assert_eq!(kept.builds_on("two").builds().len(), 1);
    assert!(!kept.builds_on("two").is_current());
}

// The interaction

#[gpui_kit::test]
fn the_menu_opens_a_queue_in_order_and_puts_everything_back(cx: &mut TestAppContext) {
    for size in [WIDE, COMPACT] {
        let bench = Bench::open(size, cx);
        let (before, camera) = (drawn(&bench, cx), bench.camera(cx));
        bench.choose_build_queue(MINI, cx);
        bench.with(cx, |app, _, cx| {
            assert_geometry(app, cx);
            assert_wires_clear_of_cards(app, cx);
        });
        let open = drawn(&bench, cx);
        assert_nothing_overlaps(&open);
        for (subject, rect) in &before {
            assert_eq!(corner(&open[subject]), corner(rect), "{subject:?}");
        }
        assert_eq!(open.len(), before.len() + 5, "one card for every build");
        assert_eq!(bench.by_distance(MINI, cx), ["m1", "m2", "m3", "m4", "m5"]);
        assert_eq!(bench.view(cx), View::Fleet, "no inspector");
        bench.with(cx, |app, window, cx| {
            assert!(window.try_find("fleet-pane").is_none());
            // The first builds are in view.
            let canvas = app.read(cx).canvas().read(cx);
            let view = canvas.viewport_bounds().unwrap();
            for id in ["m1", "m2"] {
                let card = canvas.node_bounds()[&card_of(MINI, id)];
                assert!(
                    card.x > 0.0 && card.right() < f32::from(view.right()),
                    "{id}"
                );
            }
        });
        bench.choose_build_queue(MINI, cx);
        assert_eq!(drawn(&bench, cx), before);
        assert_eq!(bench.camera(cx), camera);
        assert!(bench.with(cx, |app, _, cx| {
            app.read(cx).canvas().read(cx).frames_whole_graph()
        }));
    }
}

#[gpui_kit::test]
fn the_keyboard_opens_queues_and_escape_closes_the_latest_first(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let camera = bench.camera(cx);
    let open = |bench: &Bench, cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| app.read(cx).host().read(cx).open_queues())
    };
    for machine in [MINI, BUILD] {
        let card = bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            host.placement_of(Subject::Machine(machine.into()))
                .unwrap()
                .clone()
        });
        bench.select(&card, cx);
        bench.press("cmd-b", cx);
    }
    assert_eq!(open(&bench, cx), [MINI, BUILD]);
    // From inside a queue the same key closes it, and the machine has the keyboard again.
    bench.select(&card_of(BUILD, "b2"), cx);
    bench.press("escape", cx);
    assert_eq!(open(&bench, cx), [MINI]);
    let focused = bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        let card = app.canvas().read(cx).focused_placement(window);
        app.host().read(cx).subject(&card.unwrap())
    });
    assert_eq!(focused, Some(Subject::Machine(BUILD.into())));
    bench.press("escape", cx);
    assert!(open(&bench, cx).is_empty());
    assert_eq!(bench.camera(cx), camera);
    bench.press("escape", cx);
    assert_eq!(bench.view(cx), View::Fleet);
}

#[gpui_kit::test]
fn a_click_selects_a_build_and_opens_nothing(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let card = card_of(MINI, "m2");
    bench.with(cx, |_, window, cx| {
        window.click(
            SharedString::from(format!("gwb-node-frame-{}", card.as_str())),
            cx,
        )
    });
    bench.rest(cx);
    assert_eq!(bench.selected(cx), Some(card));
    bench.press("enter", cx);
    assert_eq!(bench.view(cx), View::Fleet);
}

#[gpui_kit::test]
fn a_camera_moved_with_a_queue_open_is_left_where_it_is(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    bench.press("cmd--", cx);
    let mine = bench.camera(cx);
    bench.toggle(MINI, cx);
    assert_eq!(bench.camera(cx), mine);
}

// Queues that keep changing

#[gpui_kit::test]
fn the_selected_build_stays_selected_through_every_change(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let queue = |entries: &[(&str, BuildState)]| {
        // All of them share one name, so nothing but identity can tell them apart.
        let builds = entries
            .iter()
            .map(|(id, state)| build(id, "Gateway", *state));
        fleet_with([(MINI, known(builds.collect()))])
    };
    bench.give(queue(&[("a", PLAIN), ("b", PLAIN), ("c", PLAIN)]), cx);
    bench.toggle(MINI, cx);
    let mine = card_of(MINI, "c");
    bench.select(&mine, cx);
    let camera = bench.camera(cx);
    let changes: &[&[(&str, BuildState)]] = &[
        &[("a", PLAIN), ("b", PLAIN), ("c", PLAIN), ("d", PLAIN)],
        &[("b", PLAIN), ("c", PLAIN), ("d", PLAIN)],
        &[("c", PLAIN), ("b", PLAIN), ("d", PLAIN)],
        &[("e", PLAIN), ("d", PLAIN), ("b", PLAIN), ("c", PLAIN)],
        &[
            ("e", BuildState::Compiling),
            ("d", PLAIN),
            ("b", PLAIN),
            ("c", DISK),
        ],
        &[("c", BuildState::Compiling)],
    ];
    for change in changes {
        bench.give(queue(change), cx);
        let order: Vec<_> = change.iter().map(|(id, _)| *id).collect();
        assert_eq!(bench.by_distance(MINI, cx), order);
        assert_eq!(bench.selected(cx).as_ref(), Some(&mine), "{change:?}");
        assert_eq!(bench.camera(cx), camera);
    }
    // The machine goes away and comes back. Its last known builds stay, and stay told apart.
    let mut gone = queue(&[("c", PLAIN), ("f", PLAIN)]);
    gone.machines
        .iter_mut()
        .find(|m| m.id == MINI)
        .unwrap()
        .link = Link::Offline { last_seen_s: 90 };
    if let Some(BuildQueue::Known { current, .. }) = gone.builds.get_mut(MINI) {
        *current = false;
    }
    bench.give(gone, cx);
    assert_eq!(bench.selected(cx).as_ref(), Some(&mine));
    bench.give(queue(&[("c", PLAIN), ("f", PLAIN)]), cx);
    assert_eq!(
        bench.by_distance(MINI, cx),
        ["c", "f"],
        "nothing is there twice"
    );
    assert_eq!(bench.selected(cx).as_ref(), Some(&mine));

    // Once it is gone, its machine is selected and has the keyboard.
    bench.give(queue(&[("f", PLAIN)]), cx);
    let (selected, focused) = bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        let host = app.host().read(cx);
        let subject = |id: Option<PlacementId>| host.subject(&id?);
        (
            subject(host.selected_placement_id(cx)),
            subject(app.canvas().read(cx).focused_placement(window)),
        )
    });
    assert_eq!(selected, Some(Subject::Machine(MINI.into())));
    assert_eq!(focused, selected);
}

#[gpui_kit::test]
fn uneven_queues_stay_apart_and_long_ones_stay_whole(cx: &mut TestAppContext) {
    for size in [WIDE, COMPACT] {
        let bench = Bench::open(size, cx);
        let sizes = [(LAPTOP, 50), (MINI, 20), (BUILD, 5), (RUNNER, 1)];
        let before = drawn(&bench, cx);
        bench.give(
            fleet_with(sizes.map(|(machine, count)| (machine, known(many(machine, count))))),
            cx,
        );
        for (machine, _) in sizes {
            bench.toggle(machine, cx);
        }
        bench.with(cx, |app, _, cx| {
            assert_geometry(app, cx);
            assert_wires_clear_of_cards(app, cx);
        });
        let open = drawn(&bench, cx);
        assert_nothing_overlaps(&open);
        assert_eq!(open.len(), before.len() + 76);
        for (subject, rect) in &before {
            assert_eq!(corner(&open[subject]), corner(rect), "{subject:?}");
        }
        for (machine, count) in sizes {
            let expected: Vec<_> = (0..count).map(|ix| format!("{machine}{ix}")).collect();
            assert_eq!(bench.by_distance(machine, cx), expected);
        }
    }
}

#[gpui_kit::test]
fn a_storm_elsewhere_changes_nothing_here_and_leaves_nothing_behind(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    bench.toggle(BUILD, cx);
    bench.select(&card_of(MINI, "m3"), cx);
    let calm = drawn(&bench, cx);
    let camera = bench.camera(cx);
    let here = |cards: &BTreeMap<Subject, CanvasRect>| -> Vec<(Subject, CanvasRect)> {
        cards
            .iter()
            .filter(|(subject, _)| !matches!(subject, Subject::Build(owner, _) if owner == BUILD))
            .map(|(subject, rect)| (subject.clone(), *rect))
            .collect()
    };
    for count in [20, 100, 0, 30] {
        let mut storm = fleet();
        let known_before = storm.builds_on(BUILD).builds().to_vec();
        let queue = [known_before, many("storm", count)].concat();
        storm.builds.insert(BUILD.into(), known(queue));
        bench.give(storm, cx);
        let now = drawn(&bench, cx);
        assert_eq!(here(&now), here(&calm), "{count} arrivals");
        assert_eq!(now.len(), calm.len() + count);
        assert_eq!(bench.camera(cx), camera);
        assert_eq!(bench.selected(cx), Some(card_of(MINI, "m3")));
    }
    bench.give(fleet(), cx);
    assert_eq!(drawn(&bench, cx), calm);
}

#[gpui_kit::test]
fn a_long_session_keeps_only_what_is_there(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    for round in 0..150 {
        // Every build is new each time, and so has an identity never seen before.
        let queue = known(many(&format!("round{round}-"), 1 + round % 7));
        bench.with(cx, |app, window, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.refresh(fleet_with([(MINI, queue)]), cx));
            window.render_frame(cx);
        });
    }
    bench.rest(cx);
    bench.with(cx, |app, _, cx| {
        let app = app.read(cx);
        let host = app.host().read(cx);
        let canvas = app.canvas().read(cx);
        let expected = 15 + 1 + 149 % 7;
        assert_eq!(canvas.node_bounds().len(), expected);
        assert_eq!(canvas.current_metrics().measured_nodes.len(), expected);
        assert_eq!(host.owner(cx).list_canvases()[0].placements.len(), 15);
        assert_eq!(host.owner(cx).list_canvases()[0].connections.len(), 9);
        assert!(host.owner(cx).objects().is_empty());
        assert!(canvas.unresolved_links().is_empty());
    });
}

// Cards someone moved

fn drag_run(bench: &Bench, run: &str, to: CanvasPoint, cx: &mut TestAppContext) {
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| {
            let canvas = host.active_canvas_id(cx).unwrap();
            let card = host.placement_of(Subject::Run(run.into())).unwrap().clone();
            host.move_placement(&canvas, &card, to, cx);
            host.finish_move(&canvas, &card, cx);
        });
    });
    bench.rest(cx);
}

#[gpui_kit::test]
fn a_queue_goes_around_a_card_in_its_way(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let spot = drawn(&bench, cx)[&Subject::Build(MINI.into(), "m2".into())];
    let moved = Subject::Run("link-check".into());
    let check = |bench: &Bench, cx: &mut TestAppContext| {
        let cards = drawn(bench, cx);
        assert_nothing_overlaps(&cards);
        let card = cards[&moved];
        assert_eq!(
            (card.x, card.y),
            (spot.x, spot.y),
            "it stays where it was put"
        );
        assert_eq!(bench.by_distance(MINI, cx), ["m1", "m2", "m3", "m4", "m5"]);
        bench.with(cx, |app, _, cx| assert_wires_clear_of_cards(app, cx));
    };
    // Dropped onto an open queue.
    drag_run(&bench, "link-check", CanvasPoint::new(spot.x, spot.y), cx);
    check(&bench, cx);
    // And there already when the queue opens.
    bench.toggle(MINI, cx);
    bench.toggle(MINI, cx);
    check(&bench, cx);
}

#[gpui_kit::test]
fn new_runs_leave_an_open_queue_alone(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    bench.toggle(BUILD, cx);
    let before = drawn(&bench, cx);
    let mut next = fleet();
    next.runs
        .extend(["n1", "n2", "n3", "n4", "n5"].map(|id| another_run(id, MINI)));
    bench.give(next, cx);
    let after = drawn(&bench, cx);
    assert_nothing_overlaps(&after);
    for (subject, rect) in &before {
        assert_eq!(&after[subject], rect, "{subject:?}");
    }
}

#[gpui_kit::test]
fn an_open_machine_takes_its_queue_along(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(RUNNER, cx);
    bench.give(fleet_with([(RUNNER, known(many("r", 4)))]), cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| {
            let canvas = host.active_canvas_id(cx).unwrap();
            let card = host
                .placement_of(Subject::Machine(RUNNER.into()))
                .unwrap()
                .clone();
            host.move_placement(&canvas, &card, CanvasPoint::new(1400.0, 900.0), cx);
            host.finish_move(&canvas, &card, cx);
        });
    });
    bench.rest(cx);
    assert_eq!(bench.by_distance(RUNNER, cx), ["r0", "r1", "r2", "r3"]);
    let cards = drawn(&bench, cx);
    assert_nothing_overlaps(&cards);
    assert!(cards[&Subject::Build(RUNNER.into(), "r0".into())].x > 1700.0);
}

// Telling states apart

#[gpui_kit::test]
fn empty_unknown_and_old_queues_are_told_apart(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    for (machine, builds, said) in [
        (LAPTOP, 0, "No builds waiting"),
        (RUNNER, 0, "Build queue unavailable"),
        (RIG, 1, "Build queue may be out of date"),
    ] {
        bench.choose_build_queue(machine, cx);
        bench.with(cx, |app, window, cx| {
            let host = app.read(cx).host().read(cx);
            let note = host.open_queue(machine).expect("open").note();
            assert_eq!(note, Some(said));
            assert_eq!(host.fleet.builds_on(machine).builds().len(), builds);
            let name = &host.fleet.machine(machine).unwrap().name;
            window.find_by_label(&format!("{name}, {said}"));
        });
    }
}

/// Two builds short of disk space, and a later one for another volume that can go ahead.
#[gpui_kit::test]
fn a_replay_of_a_full_disk_reads_the_same_as_it_happened(cx: &mut TestAppContext) {
    let frames = replay::parse(include_str!("../fixtures/full-disk.json")).unwrap();
    let bench = Bench::open(WIDE, cx);
    let mut told = Vec::new();
    let mut chosen = None;
    for (ix, frame) in frames.iter().enumerate() {
        bench.give(frame.clone(), cx);
        if ix == 0 {
            for machine in ["mini", "ovh-1"] {
                bench.choose_build_queue(machine, cx);
            }
            let builds = frame.builds_on("mini").builds();
            chosen = Some(card_of("mini", &builds[1].id));
            bench.select(chosen.as_ref().unwrap(), cx);
        }
        let queue = frame.builds_on("mini");
        let ids: Vec<_> = queue.builds().iter().map(|b| b.id.clone()).collect();
        assert_eq!(bench.by_distance("mini", cx), ids, "frame {ix}");
        assert_eq!(bench.selected(cx), chosen, "frame {ix}");
        assert_nothing_overlaps(&drawn(&bench, cx));
        let mark = |b: &Build| match b.state {
            BuildState::Compiling => format!("{}*", b.name),
            DISK => format!("{} (disk)", b.name),
            _ => b.name.clone(),
        };
        told.push((
            queue.is_current(),
            queue
                .builds()
                .iter()
                .map(mark)
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    let told: Vec<_> = told
        .iter()
        .map(|(now, text)| (*now, text.as_str()))
        .collect();
    assert_eq!(
        told,
        [
            (true, "Search engine, Gateway, Handbook"),
            (true, "Handbook, Search engine (disk), Gateway (disk)"),
            (true, "Handbook*, Search engine (disk), Gateway (disk)"),
            // Away for a moment. What was known stays, and is not taken for the present.
            (false, "Handbook*, Search engine (disk), Gateway (disk)"),
            (true, "Search engine*, Gateway"),
            (true, "Gateway*"),
        ]
    );
}

#[gpui_kit::test]
fn zooming_moves_no_card_and_keeps_every_build_apart(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.give(fleet_with([(MINI, known(many("m", 50)))]), cx);
    bench.toggle(MINI, cx);
    let before = drawn(&bench, cx);
    for _ in 0..14 {
        bench.press("cmd--", cx);
        let now = drawn(&bench, cx);
        for (subject, rect) in &before {
            assert_eq!(corner(&now[subject]), corner(rect), "{subject:?}");
        }
        assert_nothing_overlaps(&now);
        bench.with(cx, |app, _, cx| assert_wires_clear_of_cards(app, cx));
    }
    assert_eq!(bench.camera(cx).zoom, gpui_graph::MIN_ZOOM);
}

// What an independent review found

/// Runs the part of the probe that asks the scheduler, against a scheduler made up for the test.
#[cfg(unix)]
fn scheduler_line(
    board: &serde_json::Value,
    folder: &std::path::Path,
) -> Option<serde_json::Value> {
    use std::os::unix::fs::PermissionsExt as _;
    let probe = include_str!("../../src/probe.sh");
    let from = probe.find("tool=$(command -v theorem-build").unwrap();
    let to = probe.rfind("say end ok").unwrap();
    let script = format!(
        "say() {{ printf '%s\\t%s\\n' \"$1\" \"$2\"; }}\n{}",
        &probe[from..to]
    );
    std::fs::write(folder.join("board.json"), board.to_string()).unwrap();
    let tool = folder.join("theorem-build");
    std::fs::write(
        &tool,
        "#!/bin/sh\ncase \"$*\" in\n  --help) echo 'usage: --local --json';;\n  \
         '--local --json status') cat \"${0%/*}/board.json\";;\n  *) exit 2;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap();
    let output = std::process::Command::new("sh")
        .args(["-c", &script])
        .env("PATH", format!("{}:{path}", folder.display()))
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("builds\t"))?;
    serde_json::from_str(line).ok()
}

#[cfg(unix)]
#[test]
fn the_probe_passes_on_nothing_it_was_not_meant_to() {
    let folder = tempfile::tempdir().unwrap();
    let project = |name: &str, url: &str| {
        let path = folder.path().join(name);
        for args in [
            vec!["init", "-q", path.to_str().unwrap()],
            vec![
                "-C",
                path.to_str().unwrap(),
                "config",
                "remote.origin.url",
                url,
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        path
    };
    let search = project(
        "private-folder",
        "git@git.example.com:team/search-engine.git",
    );
    let hostless = project("other", "https://secret-internal.example");
    let board = json!({
        "running": [
            {"slot": 0, "handle": "sched1", "check": "cargo", "cwd": search, "owner": "someone",
             "command": ["cargo", "--token", "hunter2"]},
            {"slot": 1, "handle": "sched2", "check": "secret-check", "cwd": hostless},
            {"slot": "/etc/secret", "handle": "sched3", "check": "cargo", "cwd": ["odd"]},
        ],
        "waiting": [
            {"sequence": 7, "handle": "sched999999999", "check": "cargo",
             "waiting_for": {"reason": "disk", "mount": "/Users/someone/secret"}},
            {"sequence": 8, "handle": "/Users/someone/ticket", "check": "cargo", "waiting_for": "disk"},
        ],
    });
    let sent = scheduler_line(&board, folder.path()).expect("the scheduler answered");
    let expected = json!({
        "running": [
            {"slot": 0, "handle": "sched1", "check": "cargo", "name": "search-engine"},
            {"slot": 1, "handle": "sched2"},
            {"handle": "sched3", "check": "cargo"},
        ],
        "waiting": [
            {"sequence": 7, "handle": "sched999999999", "check": "cargo", "waiting_for": "other"},
            {"sequence": 8, "check": "cargo", "waiting_for": "disk"},
        ],
    });
    assert_eq!(sent, expected);
    let odd = json!({
        "running": [{"slot": 0, "handle": "sched1\n", "cwd": project("bare", "secret-internal.example")}],
        "waiting": [],
    });
    let sent = scheduler_line(&odd, folder.path());
    assert_eq!(sent, Some(json!({"running": [{"slot": 0}], "waiting": []})));
    for board in [
        json!({"running": 3}),
        json!({"running": [], "waiting": {}}),
        json!({"running": "", "waiting": []}),
    ] {
        assert!(scheduler_line(&board, folder.path()).is_none(), "{board}");
    }
}

#[test]
fn every_build_has_an_identity_of_its_own() {
    let same = json!({"handle": "h", "check": "c", "sequence": 1});
    let boards = [
        json!({"running": [], "waiting": [same.clone(), same.clone(), same]}),
        json!({"running": [], "waiting": [
            {"handle": "h", "check": "c", "sequence": 1}, {"handle": "h", "check": "c"}]}),
        json!({"running": [], "waiting": [
            {"handle": "h", "check": "c", "sequence": 1}, {"handle": "h", "check": "c", "sequence": 2},
            {"handle": "h", "check": "c/1"}]}),
        json!({"running": [], "waiting": [
            {"handle": "h", "check": "c#2"}, {"handle": "h", "check": "c"}, {"handle": "h", "check": "c"}]}),
    ];
    for board in boards {
        let builds = from_board(&board).unwrap();
        let ids: std::collections::BTreeSet<_> = builds.iter().map(|b| &b.id).collect();
        assert_eq!(
            ids.len(),
            board["waiting"].as_array().unwrap().len(),
            "{builds:?}"
        );
    }
}

#[gpui_kit::test]
fn a_machine_named_build_keeps_the_status_of_its_runs(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let hosts =
        collect::parse_hosts(r#"{"machines":[{"name":"build","ssh":"me@build"}]}"#).unwrap();
    let mut snapshot = live::Snapshot::of(&hosts);
    let report = collect::parse_report(PROBED).unwrap();
    snapshot.record(&hosts[0], Ok(report), 1020);
    refresh_bench(&bench, snapshot.fleet(1025), cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        assert!(
            host.fleet
                .runs
                .iter()
                .any(|run| run.id.starts_with("build/"))
        );
        for run in host
            .fleet
            .runs
            .iter()
            .filter(|r| r.state != telemetry::RunState::NoWord)
        {
            let target = gpui_graph::PlacementTarget::ActiveRun {
                run_id: run.id.clone(),
                thread_title: String::new(),
            };
            assert_ne!(
                host.external_status(&target, cx),
                gpui_graph_canvas::ExternalStatus::Unavailable
            );
        }
    });
}

#[gpui_kit::test]
fn a_reading_during_a_move_does_not_start_it_again(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let builds = many("m", 3);
    bench.toggle(MINI, cx);
    let refresh = |cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            let fleet = fleet_with([(MINI, known(builds.clone()))]);
            host.update(cx, |host, cx| host.refresh(fleet, cx));
        });
    };
    let shown = |cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            host.queue().opacity(&card_of(MINI, "m0"))
        })
    };
    refresh(cx);
    assert_eq!(shown(cx), 0.0, "new builds fade in");
    let mut last = 0.0;
    for _ in 0..4 {
        bench.with(cx, |app, _, cx| {
            app.update(cx, |app, cx| app.advance_camera(0.05, cx));
        });
        refresh(cx);
        assert!(shown(cx) > last, "{last}");
        last = shown(cx);
    }
    // Another change half way goes on from what can be seen by then.
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        let mut more = builds.clone();
        more.push(build("late", "Late", PLAIN));
        host.update(cx, |host, cx| {
            host.refresh(fleet_with([(MINI, known(more))]), cx)
        });
    });
    assert!((shown(cx) - last).abs() < 1e-3);
}

#[gpui_kit::test]
fn a_queue_opened_beside_the_pane_still_gives_the_whole_fleet_back(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let home = bench.camera(cx);
    bench.press("cmd-j", cx);
    assert_ne!(bench.camera(cx), home);
    bench.press("cmd-b", cx);
    bench.press("escape", cx);
    bench.press("escape", cx);
    assert_eq!(bench.camera(cx), home);
    bench.with(cx, |app, _, cx| {
        assert!(app.read(cx).host().read(cx).open_queues().is_empty());
        assert!(app.read(cx).canvas().read(cx).frames_whole_graph());
    });
}

#[gpui_kit::test]
fn what_a_build_card_says_matches_its_state(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let builds = vec![
        build("a", "Alpha", BuildState::Compiling),
        build("b", "Beta", PLAIN),
        build("c", "Gamma", DISK),
        build("d", "Delta", BuildState::Held(Hold::Other)),
    ];
    bench.give(fleet_with([(MINI, known(builds.clone()))]), cx);
    bench.toggle(MINI, cx);
    let told = |cx: &mut TestAppContext| {
        bench.with(cx, |_, window, _| {
            ["a", "b", "c", "d"].map(|id| {
                let card = SharedString::from(format!("build/{MINI}/{id}"));
                window.find(card).label().unwrap().to_string()
            })
        })
    };
    let fresh = told(cx);
    for (label, state) in fresh.iter().zip(&builds) {
        assert_eq!(*label, format!("{}, {}", state.name, state.state_label()));
    }
    let distinct: std::collections::BTreeSet<_> = builds.iter().map(Build::state_label).collect();
    assert_eq!(distinct.len(), 4);

    let old = BuildQueue::Known {
        builds,
        current: false,
    };
    bench.give(fleet_with([(MINI, old)]), cx);
    assert!(
        told(cx)
            .iter()
            .all(|label| label.ends_with("may be out of date"))
    );
}

#[gpui_kit::test]
fn a_huge_file_is_refused_and_huge_answers_do_not_break_the_canvas(cx: &mut TestAppContext) {
    let runs: Vec<_> = (0..3000)
        .map(|ix| json!({"id": format!("r{ix}"), "machine": "a", "title": "T", "model": "M"}))
        .collect();
    let file = json!({"source": "test", "runs": runs, "machines": [
        {"id": "a", "name": "A", "kind": "server", "system": "Linux", "cores": 8,
         "memory_total_gb": 24, "readings": []}]});
    let refused = live::Snapshot::parse(&file.to_string()).err().unwrap();
    assert!(refused.contains("fit on one canvas"), "{refused}");

    let bench = Bench::open(WIDE, cx);
    let mut fleet = fleet();
    fleet.runs = (0..3000)
        .map(|ix| another_run(&format!("r{ix}"), MINI))
        .collect();
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| host.refresh(fleet, cx));
        assert_eq!(host.read(cx).fleet.runs.len(), host::MOST_RUNS);
    });
}
