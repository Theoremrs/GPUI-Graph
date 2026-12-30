//! Machines as drawings: what sets one off, and that nothing about it moves the graph.

use super::*;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{MouseButton, MouseDownEvent, Pixels, PlatformInput, Point, SharedString, point};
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

    fn choose(&self, subject: Subject, cx: &mut TestAppContext) {
        let card = self.card(&subject, cx);
        self.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.select_placement(Some(card), cx));
        });
        self.rest(cx);
    }

    fn press_down(&self, at: Point<Pixels>, count: usize, cx: &mut TestAppContext) {
        self.with(cx, |_, window, cx| {
            window.pointer_move(at, None, cx);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: at,
                    click_count: count,
                    ..Default::default()
                }),
                cx,
            );
        });
    }

    fn click(&self, at: Point<Pixels>, count: usize, cx: &mut TestAppContext) {
        self.press_down(at, count, cx);
        self.with(cx, |_, window, cx| {
            window.pointer_up(at, MouseButton::Left, cx);
        });
        self.rest(cx);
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
        bench.click(at, 1, cx);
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

/// Change what some machines are, in an arrangement someone may have got used to.
fn swap(bench: &Bench, kinds: &[(&str, Kind)], cx: &mut TestAppContext) {
    let mut next = fleet();
    for (id, kind) in kinds {
        let machine = next.machines.iter_mut().find(|m| m.id == *id).unwrap();
        machine.kind = *kind;
    }
    refresh_bench(bench, next, cx);
    assert_nothing_overlaps(&drawn(bench, cx));
}

#[gpui_kit::test]
fn another_device_takes_its_place_around_the_same_middle(cx: &mut TestAppContext) {
    let notes = Subject::Run("release-notes".into());
    for kind in Kind::ALL {
        let bench = Bench::open(WIDE, cx);
        bench.choose(Subject::Run("link-check".into()), cx);
        let mut before = drawn(&bench, cx);
        swap(&bench, &[(MINI, kind)], cx);
        let mut after = drawn(&bench, cx);
        let was = before.remove(&machine_of(MINI)).unwrap();
        let mini = after.remove(&machine_of(MINI)).unwrap();
        assert!((mini.x - was.x).abs() < 1.0, "{kind:?} stays in its column");
        if kind != Kind::Desktop {
            // Every other device is too big for the gap. Its run goes with it.
            let run = after.insert(notes.clone(), before[&notes]).unwrap();
            let zoom = mini.width / crate::machine::WIDTH;
            let port = mini.y + crate::machine::port(kind) * zoom;
            assert!((run.center().y - port).abs() < 1.5, "{kind:?}");
        }
        assert_eq!(after, before, "{kind:?}");
    }
}

#[gpui_kit::test]
fn a_device_that_shrinks_makes_room_for_one_that_grows(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.choose(Subject::Run("link-check".into()), cx);
    let port = port_height(&bench, MINI, cx);
    let smaller = Kind::Runner;
    let kinds = [(LAPTOP, smaller), (MINI, Kind::Laptop), (BUILD, smaller)];
    swap(&bench, &kinds, cx);
    let now = port_height(&bench, MINI, cx);
    assert!((now - port).abs() < 1.0, "{port} to {now}");
}

#[gpui_kit::test]
fn a_machine_that_goes_elsewhere_takes_its_queue_along(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let gap = |bench: &Bench, cx: &mut TestAppContext| {
        let cards = drawn(bench, cx);
        let build = cards[&Subject::Build(MINI.into(), "m1".into())];
        (build.y - cards[&machine_of(MINI)].center().y).abs()
    };
    let before = gap(&bench, cx);
    swap(&bench, &[(MINI, Kind::Server)], cx);
    let after = gap(&bench, cx);
    assert!(after < before + 60.0, "{before} to {after}");
}

#[gpui_kit::test]
fn nothing_is_kept_of_a_move_nobody_saw_the_end_of(cx: &mut TestAppContext) {
    let kept = |bench: &Bench, cx: &mut TestAppContext| {
        bench.with(cx, |_, _, cx| crate::machine::images_in_motion(cx))
    };
    let bench = Bench::open(WIDE, cx);
    let start = |bench: &Bench, cx: &mut TestAppContext| {
        let at = bench.middle_of(MINI, cx);
        bench.point_at(at, cx);
        bench.with(cx, |app, window, cx| {
            app.update(cx, |app, cx| app.advance_camera(0.03, cx));
            window.render_frame(cx);
        });
        assert_eq!(kept(bench, cx), 1);
    };
    start(&bench, cx);
    // Out of view.
    bench.with(cx, |app, _, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| {
            let mut away = canvas.transform();
            away.pan_x -= 5000.0;
            canvas.set_transform(away, cx);
        });
    });
    bench.rest(cx);
    assert_eq!(kept(&bench, cx), 0);

    let bench = Bench::open(WIDE, cx);
    start(&bench, cx);
    let mut next = fleet();
    next.machines.retain(|machine| machine.id != MINI);
    next.runs.retain(|run| run.machine != MINI);
    let host = bench.with(cx, |app, _, cx| app.read(cx).host().clone());
    bench.with(cx, |_, _, cx| {
        host.update(cx, |host, cx| host.refresh(next, cx));
        assert!(!host.read(cx).is_moving(), "nobody is left to wait for");
    });
    bench.rest(cx);
    assert_eq!(kept(&bench, cx), 0);
}

#[gpui_kit::test]
fn all_that_is_drawn_of_a_machine_can_be_used(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let bounds = |id: &'static str, cx: &mut TestAppContext| {
        bench.with(cx, |_, window, _| window.find(id).bounds())
    };
    // The far end of a long note.
    bench.press("cmd-p", cx);
    let note = bounds("fleet-note-build-server", cx);
    let end = point(note.right() - px(2.0), note.center().y);
    bench.click(end, 1, cx);
    assert_eq!(bench.chosen(cx), [machine_of(BUILD)]);
    // The preview lifts the machine that fits best, whoever points where.
    bench.press("cmd-p", cx);
    bench.press("escape", cx);
    // The ends of the moving parts once they are out: from the middle of the case, in canvas units.
    let zoom = bench.camera(cx).zoom;
    for (id, across, down) in [
        (MINI, 0.0, -49.0),
        (LAPTOP, 0.0, -68.0),
        (LAPTOP, 77.0, -30.0),
        (RIG, -72.0, 30.0),
    ] {
        let (card, port) = (bounds(id, cx), port_height(&bench, id, cx));
        let middle = point(card.center().x, px(port));
        assert_eq!(bench.lift(id, cx), 0.0, "{id} is at rest");
        bench.point_at(middle, cx);
        bench.rest(cx);
        bench.point_at(middle + point(px(across * zoom), px(down * zoom)), cx);
        bench.rest(cx);
        assert_eq!(bench.lift(id, cx), 1.0, "{id} at {across}, {down}");
        bench.point_at(point(px(20.0), px(800.0)), cx);
        bench.rest(cx);
    }
}

#[gpui_kit::test]
fn a_double_click_opens_a_machine(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let at = bench.middle_of(MINI, cx);
    bench.click(at, 1, cx);
    assert_eq!(bench.view(cx), View::Fleet);
    bench.click(at, 2, cx);
    assert_eq!(bench.view(cx), View::Machine(MINI.into()));
}

#[gpui_kit::test]
fn two_quick_clicks_inside_a_card_are_two_clicks_there(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let middle = |id: &'static str, cx: &mut TestAppContext| {
        bench.with(cx, |_, window, _| window.find(id).bounds().center())
    };
    let previewed = |cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            host.preview().map(|preview| preview.job.id.clone())
        })
    };
    let button = middle("fleet-preview", cx);
    bench.click(button, 1, cx);
    assert!(previewed(cx).is_some());
    bench.click(button, 2, cx);
    assert_eq!(previewed(cx), None, "on and off again");

    let job = middle("fleet-job-docs", cx);
    bench.click(job, 1, cx);
    assert_eq!(previewed(cx).as_deref(), Some("docs"));
    bench.press_down(job, 2, cx);
    assert_eq!(previewed(cx).as_deref(), Some("docs"));
}

#[gpui_kit::test]
fn the_mark_of_a_chosen_machine_shows_from_far_away(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.choose(machine_of(MINI), cx);
    let size = bench.with(cx, |app, window, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| {
            let mut far = canvas.transform();
            far.zoom = gpui_graph::MIN_ZOOM;
            canvas.set_transform(far, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);
        window.find("fleet-mark-mac-mini").bounds().size
    });
    assert!(size.height >= px(2.0) && size.width >= px(10.0), "{size:?}");
}

/// Captions are text on the canvas, which a wire must not strike through.
#[gpui_kit::test]
fn wires_leave_every_caption_alone(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let mut busy = fleet();
    busy.runs.push(another_run("extra", RUNNER));
    refresh_bench(&bench, busy, cx);
    for machine in [MINI, BUILD, RIG] {
        bench.toggle(machine, cx);
    }
    bench.press("cmd-p", cx);
    bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        let machines = &app.host().read(cx).fleet.machines;
        let wires = app.canvas().read(cx).resolved_wires();
        for machine in machines {
            let id = SharedString::from(format!("fleet-note-{}", machine.id));
            let note = window.find(id).bounds();
            // Canvas and window differ by where the canvas begins.
            let card = window.find(SharedString::from(machine.id.clone())).bounds();
            assert!(note.left() >= card.left() && note.right() <= card.right());
        }
        assert!(wires.len() > machines.len());
    });
    bench.with(cx, |app, _, cx| assert_geometry(app, cx));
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
        let under = exit - wire.from_socket_to_socket().start.x;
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
        bench.choose(subject, cx);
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

#[gpui_kit::test]
fn what_is_pressed_on_a_card_keeps_the_keyboard(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let previewed = |cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            host.preview().map(|preview| preview.job.id.clone())
        })
    };
    let job = bench.with(cx, |_, window, _| {
        window.find("fleet-job-docs").bounds().center()
    });
    bench.click(job, 1, cx);
    assert_eq!(previewed(cx).as_deref(), Some("docs"));
    bench.press("enter", cx);
    assert_eq!(
        previewed(cx).as_deref(),
        Some("docs"),
        "the job, not its card"
    );
}

#[gpui_kit::test]
fn runs_and_builds_leave_a_machine_on_one_line(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let mini = bench.card(&machine_of(MINI), cx);
    for (pan, zoom) in [(0.0, 1.0), (0.4, 1.0), (0.3, 0.5), (0.7, 2.0)] {
        let starts: Vec<f32> = bench.with(cx, |app, window, cx| {
            let canvas = app.read(cx).canvas().clone();
            canvas.update(cx, |canvas, cx| {
                let mut camera = canvas.transform();
                (camera.pan_y, camera.zoom) = (camera.pan_y + pan, zoom);
                canvas.set_transform(camera, cx);
            });
            window.render_frame(cx);
            window.render_frame(cx);
            let wires = canvas.read(cx).resolved_wires();
            let ours = wires.iter().filter(|wire| wire.from.placement_id == mini);
            ours.map(|wire| wire.route.start.y).collect()
        });
        assert!(starts.len() > 2, "a run and its builds");
        for start in &starts {
            assert!((start - starts[0]).abs() < 0.01, "{pan} {zoom}: {starts:?}");
        }
    }
}
