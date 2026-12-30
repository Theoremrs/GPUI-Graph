//! Machines as drawings: what sets one off, and that nothing about it moves the graph.

use super::*;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{MouseButton, Pixels, Point, SharedString, point};
use telemetry::Kind;

fn machine_of(id: &str) -> Subject {
    Subject::Machine(id.into())
}

impl Bench {
    fn lift(&self, id: &str, cx: &mut TestAppContext) -> f32 {
        self.with(cx, |app, _, cx| app.read(cx).host().read(cx).lift_of(id).at)
    }

    fn middle_of(&self, id: &str, cx: &mut TestAppContext) -> Point<Pixels> {
        let card = self.card(&machine_of(id), cx);
        self.with(cx, |app, _, cx| {
            let rect = app.read(cx).canvas().read(cx).node_bounds()[&card];
            point(px(rect.center().x), px(rect.y + 12.0))
        })
    }

    fn point_at(&self, at: Point<Pixels>, cx: &mut TestAppContext) {
        self.with(cx, |_, window, cx| {
            window.pointer_move(at, None, cx);
            window.render_frame(cx);
        });
    }

    /// Both ends of every wire, from left to right.
    fn wire_ends(&self, cx: &mut TestAppContext) -> Vec<(CanvasPoint, CanvasPoint)> {
        self.with(cx, |app, _, cx| {
            let wires = app.read(cx).canvas().read(cx).resolved_wires();
            wires
                .iter()
                .map(|wire| (wire.route.start, wire.route.end()))
                .collect()
        })
    }
}

#[gpui_kit::test]
fn pointing_at_a_machine_lifts_its_part_and_moves_nothing_else(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let (cards, wires) = (drawn(&bench, cx), bench.wire_ends(cx));
    let (mini, server) = (bench.middle_of(MINI, cx), bench.middle_of(BUILD, cx));

    bench.point_at(mini, cx);
    assert!(bench.lift(MINI, cx) < 1.0, "it takes a moment");
    bench.rest(cx);
    assert_eq!(bench.lift(MINI, cx), 1.0);
    bench.point_at(server, cx);
    bench.rest(cx);
    assert_eq!((bench.lift(MINI, cx), bench.lift(BUILD, cx)), (0.0, 1.0));
    assert_eq!(drawn(&bench, cx), cards);
    assert_eq!(bench.wire_ends(cx), wires);
    let chosen = bench.with(cx, |app, _, cx| {
        app.read(cx).host().read(cx).selected_placement_id(cx)
    });
    assert_eq!(chosen, None, "pointing chooses nothing");

    // Gone from under the pointer.
    let mut next = fleet();
    next.machines.retain(|machine| machine.id != BUILD);
    next.runs.retain(|run| run.machine != BUILD);
    refresh_bench(&bench, next, cx);
    assert_eq!(bench.lift(BUILD, cx), 0.0);
}

#[gpui_kit::test]
fn a_chosen_machine_stays_lifted_until_another_is(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let click = |id: &str, cx: &mut TestAppContext| {
        let at = bench.middle_of(id, cx);
        bench.with(cx, |_, window, cx| {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
        bench.rest(cx);
    };
    click(MINI, cx);
    bench.point_at(point(px(20.0), px(800.0)), cx);
    bench.rest(cx);
    assert_eq!(bench.lift(MINI, cx), 1.0, "also when the pointer has left");
    click(LAPTOP, cx);
    assert_eq!((bench.lift(MINI, cx), bench.lift(LAPTOP, cx)), (0.0, 1.0));
    bench.press("escape", cx);
    bench.point_at(point(px(20.0), px(800.0)), cx);
    bench.toggle(BUILD, cx);
    assert_eq!(bench.lift(BUILD, cx), 1.0, "its queue is in hand");
}

#[gpui_kit::test]
fn another_device_takes_its_place_around_the_same_middle(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let others = |bench: &Bench, cx: &mut TestAppContext| {
        let mut cards = drawn(bench, cx);
        cards.remove(&machine_of(MINI));
        cards
    };
    // Chosen, so this is an arrangement to keep.
    let link_check = bench.card(&Subject::Run("link-check".into()), cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| host.select_placement(Some(link_check), cx));
    });
    bench.rest(cx);
    let (before, port) = (others(&bench, cx), port_height(&bench, MINI, cx));
    for kind in Kind::ALL {
        let mut next = fleet();
        let mini = next.machines.iter_mut().find(|m| m.id == MINI).unwrap();
        mini.kind = kind;
        refresh_bench(&bench, next, cx);
        assert_eq!(others(&bench, cx), before, "{kind:?}");
        assert_nothing_overlaps(&drawn(&bench, cx));
        let now = port_height(&bench, MINI, cx);
        if crate::machine::size(kind).height <= crate::machine::size(Kind::Desktop).height + 10.0 {
            assert!((now - port).abs() < 1.0, "{kind:?}: {port} to {now}");
        }
        bench.with(cx, |app, _, cx| assert_geometry(app, cx));
    }
}

/// How high the wires of a machine leave it, in window pixels.
fn port_height(bench: &Bench, machine: &str, cx: &mut TestAppContext) -> f32 {
    let card = bench.card(&machine_of(machine), cx);
    bench.with(cx, |app, _, cx| {
        let app = app.read(cx);
        let canvas = app.canvas().read(cx);
        let wires = canvas.resolved_wires();
        let wire = wires.iter().find(|w| w.from.placement_id == card).unwrap();
        let node = canvas.node_bounds()[&card];
        let zoom = canvas.transform().zoom;
        let kind = app.host().read(cx).fleet.machine(machine).unwrap().kind;
        let exit = node.center().x + hardware::size(kind).exit as f32 * zoom;
        let under = exit - wire.route.start.x;
        assert!((under - 5.0 * zoom).abs() < 1.0, "{kind:?}: {under} in");
        wire.route.start.y
    })
}

#[gpui_kit::test]
fn the_menu_opens_a_machine(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let card = bench.card(&machine_of(LAPTOP), cx);
    bench.with(cx, |_, window, cx| {
        let frame = SharedString::from(format!("gwb-node-frame-{}", card.as_str()));
        window.right_click(frame, cx);
        window.render_frame(cx);
    });
    bench.with(cx, |_, window, cx| {
        let item = window.find_by_label("Open Machine").bounds().center();
        window.pointer_move(item, None, cx);
        window.pointer_down(item, MouseButton::Left, cx);
        window.pointer_up(item, MouseButton::Left, cx);
    });
    bench.rest(cx);
    assert_eq!(bench.view(cx), View::Machine(LAPTOP.into()));
}

#[gpui_kit::test]
fn a_chosen_machine_can_be_told_from_one_whose_queue_is_lit(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let choose = |subject: Subject, cx: &mut TestAppContext| {
        let card = bench.card(&subject, cx);
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.select_placement(Some(card), cx));
        });
        bench.rest(cx);
        let marked = bench.with(cx, |_, window, _| window.try_find("fleet-mark-mac-mini"));
        (bench.lift(MINI, cx), marked.is_some())
    };
    let build = Subject::Build(MINI.into(), "m1".into());
    assert_eq!(choose(build, cx), (1.0, false), "its queue is in hand");
    assert_eq!(choose(machine_of(MINI), cx), (1.0, true));
}

#[test]
fn every_kind_in_the_documentation_can_be_asked_for() {
    for (name, kind) in [
        ("laptop", Kind::Laptop),
        ("desktop", Kind::Desktop),
        ("server", Kind::Server),
        ("runner", Kind::Runner),
        ("rig", Kind::Rig),
    ] {
        assert_eq!(Kind::named(name), Some(kind));
    }
}
