//! Moving around the canvas as in React Flow, the highlight of a build queue, and the settings.

use super::*;
use gpui_graph::PlacementId;
use gpui_graph_canvas::ScrollGesture;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{Hsla, Modifiers, MouseButton, Pixels, Point, ScrollDelta, point};
use settings::Preferences;

const ADD: Modifiers = Modifiers {
    control: !cfg!(target_os = "macos"),
    platform: cfg!(target_os = "macos"),
    alt: false,
    shift: false,
    function: false,
};
const SHIFT: Modifiers = Modifiers {
    shift: true,
    control: false,
    platform: false,
    alt: false,
    function: false,
};

fn machine(id: &str) -> Subject {
    Subject::Machine(id.into())
}

fn run(id: &str) -> Subject {
    Subject::Run(id.into())
}

impl Bench {
    pub(super) fn card(&self, subject: &Subject, cx: &mut TestAppContext) -> PlacementId {
        self.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            let build =
                |machine: &String, id: &String| PlacementId::new(format!("build/{machine}/{id}"));
            match subject {
                Subject::Build(machine, id) => build(machine, id),
                _ => host.placement_of(subject.clone()).unwrap().clone(),
            }
        })
    }

    /// Just inside the upper left corner of a card, clear of its buttons.
    fn grip(&self, subject: &Subject, cx: &mut TestAppContext) -> Point<Pixels> {
        let card = self.card(subject, cx);
        self.with(cx, |app, _, cx| {
            let rect = app.read(cx).canvas().read(cx).node_bounds()[&card];
            point(px(rect.x + 8.0), px(rect.y + 8.0))
        })
    }

    /// A place on the plane with no card near it.
    fn empty(&self, cx: &mut TestAppContext) -> Point<Pixels> {
        self.with(cx, |app, _, cx| {
            let canvas = app.read(cx).canvas().read(cx);
            let view = canvas.viewport_bounds().unwrap();
            let nodes = canvas.node_bounds();
            for y in (60..800).step_by(20) {
                for x in (60..1300).step_by(20) {
                    let spot = CanvasRect::new(x as f32 - 20.0, y as f32 - 20.0, 40.0, 40.0);
                    let at = point(px(x as f32), px(y as f32));
                    if view.contains(&at)
                        && nodes.values().all(|n| !n.intersects_with_gap(&spot, 0.0))
                    {
                        return at;
                    }
                }
            }
            panic!("the canvas is full");
        })
    }

    fn click_at(&self, at: Point<Pixels>, held: Modifiers, cx: &mut TestAppContext) {
        self.with(cx, |_, window, cx| {
            window.change_modifiers(held, cx);
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
        self.rest(cx);
    }

    fn drag(&self, from: Point<Pixels>, by: (f32, f32), held: Modifiers, cx: &mut TestAppContext) {
        self.with(cx, |_, window, cx| {
            window.change_modifiers(held, cx);
            window.drag(from, from + point(px(by.0), px(by.1)), cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
        self.rest(cx);
    }

    pub(crate) fn chosen(&self, cx: &mut TestAppContext) -> Vec<Subject> {
        self.with(cx, |app, _, cx| {
            let app = app.read(cx);
            let host = app.host().read(cx);
            let mut chosen: Vec<_> = app
                .canvas()
                .read(cx)
                .selected_placements(cx)
                .iter()
                .filter_map(|id| host.subject(id))
                .collect();
            chosen.sort();
            chosen
        })
    }
}

fn moved(before: &CanvasRect, after: &CanvasRect) -> (f32, f32) {
    (after.x - before.x, after.y - before.y)
}

fn near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() < 0.6 && (a.1 - b.1).abs() < 0.6
}

// Gestures

#[gpui_kit::test]
fn a_card_is_dragged_from_anywhere_and_a_click_never_nudges_it(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let mini = machine(MINI);
    let before = drawn(&bench, cx);
    let zoom = bench.camera(cx).zoom;
    // The foot of the card, far from its header.
    let foot = {
        let card = bench.card(&mini, cx);
        bench.with(cx, |app, _, cx| {
            let rect = app.read(cx).canvas().read(cx).node_bounds()[&card];
            point(px(rect.x + 40.0), px(rect.bottom() - 6.0))
        })
    };
    bench.drag(foot, (1.0, 1.0), Modifiers::default(), cx);
    assert_eq!(drawn(&bench, cx), before, "a hand is never quite still");
    assert_eq!(bench.chosen(cx), std::slice::from_ref(&mini));

    bench.drag(foot, (-30.0, 6.0), Modifiers::default(), cx);
    let after = drawn(&bench, cx);
    let went = moved(&before[&mini], &after[&mini]);
    assert!(near(went, (-30.0 / zoom, 6.0 / zoom)), "{went:?} {zoom}");
}

#[gpui_kit::test]
fn cards_can_be_taken_beyond_where_the_graph_began(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.press("cmd--", cx);
    bench.press("cmd--", cx);
    let queue = Subject::Queue;
    let before = drawn(&bench, cx);
    let zoom = bench.camera(cx).zoom;
    let at = bench.grip(&queue, cx);
    let by = (60.0 - f32::from(at.x), 0.0);
    assert!(before[&queue].x + by.0 / zoom < 0.0, "far enough to matter");
    bench.drag(at, by, Modifiers::default(), cx);
    let after = drawn(&bench, cx);
    let went = moved(&before[&queue], &after[&queue]);
    assert!(near(went, (by.0 / zoom, 0.0)), "{went:?} {by:?} {zoom}");
}

#[gpui_kit::test]
fn a_dragged_card_passes_over_others_without_moving_them(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let before = drawn(&bench, cx);
    let (mini, build) = (machine(MINI), machine(BUILD));
    let (from, over) = (bench.grip(&mini, cx), bench.grip(&build, cx));
    bench.with(cx, |app, window, cx| {
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + point(px(10.0), px(10.0)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(over, Some(MouseButton::Left), cx);
        let app = app.read(cx);
        let (host, canvas) = (app.host().read(cx), app.canvas().read(cx));
        let layout = canvas.last_resolved_layout().unwrap();
        for (subject, was) in &before {
            let card = host.placement_of(subject.clone()).unwrap();
            let is = layout.node_rects[card];
            if *subject == mini {
                assert!(near((is.x, is.y), (before[&build].x, before[&build].y)));
            } else {
                assert_eq!((is.x, is.y), (was.x, was.y), "{subject:?} stays");
            }
        }
        window.pointer_up(over, MouseButton::Left, cx);
    });
    bench.rest(cx);
    let after = drawn(&bench, cx);
    assert_nothing_overlaps(&after);
    for (subject, was) in &before {
        if *subject != mini {
            assert_eq!(&after[subject], was, "{subject:?}");
        }
    }
}

#[gpui_kit::test]
fn a_click_on_the_plane_clears_the_selection_and_a_drag_pans(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let at = bench.grip(&machine(MINI), cx);
    bench.click_at(at, Modifiers::default(), cx);
    assert_eq!(bench.chosen(cx), [machine(MINI)]);
    let (empty, before) = (bench.empty(cx), bench.camera(cx));
    bench.drag(empty, (40.0, 25.0), Modifiers::default(), cx);
    let after = bench.camera(cx);
    assert!(near(
        (after.pan_x - before.pan_x, after.pan_y - before.pan_y),
        (40.0, 25.0)
    ));
    assert_eq!(bench.chosen(cx), [machine(MINI)], "panning is not choosing");
    let empty = bench.empty(cx);
    bench.click_at(empty, Modifiers::default(), cx);
    assert!(bench.chosen(cx).is_empty());

    // With a machine open, the pane is still about it.
    bench.press("cmd-j", cx);
    let open = bench.chosen(cx);
    let empty = bench.empty(cx);
    bench.click_at(empty, Modifiers::default(), cx);
    assert_eq!(bench.chosen(cx), open);
}

#[gpui_kit::test]
fn several_cards_are_chosen_and_moved_together(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let (mini, build, laptop) = (machine(MINI), machine(BUILD), machine(LAPTOP));
    let at = bench.grip(&mini, cx);
    bench.click_at(at, Modifiers::default(), cx);
    for other in [&build, &laptop, &laptop] {
        let at = bench.grip(other, cx);
        bench.click_at(at, ADD, cx);
    }
    let mut both = vec![mini.clone(), build.clone()];
    both.sort();
    assert_eq!(bench.chosen(cx), both, "a second click lets go again");

    let before = drawn(&bench, cx);
    let zoom = bench.camera(cx).zoom;
    let at = bench.grip(&build, cx);
    bench.drag(at, (-30.0, 0.0), Modifiers::default(), cx);
    bench.press("left", cx);
    bench.press("shift-left", cx);
    let after = drawn(&bench, cx);
    for card in &both {
        let by = moved(&before[card], &after[card]);
        assert!(near(by, (-30.0 / zoom - 25.0, 0.0)), "{card:?} {by:?}");
    }
    assert_eq!(after[&laptop], before[&laptop]);
    assert_eq!(bench.chosen(cx), both);

    bench.press("escape", cx);
    assert_eq!(bench.chosen(cx).len(), 1, "Escape leaves one of them");
    let at = bench.grip(&laptop, cx);
    bench.click_at(at, Modifiers::default(), cx);
    assert_eq!(bench.chosen(cx), [laptop]);
}

#[gpui_kit::test]
fn modifier_clicks_inside_a_card_keep_keyboard_focus(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let mini = machine(MINI);
    let mini_card = bench.card(&mini, cx);
    let focused_card = |cx: &mut TestAppContext| {
        bench.with(cx, |app, window, cx| {
            app.read(cx).canvas().read(cx).focused_placement(window)
        })
    };
    let mut both = vec![mini.clone(), Subject::Queue];
    both.sort();
    for held in [SHIFT, ADD] {
        let grip = bench.grip(&mini, cx);
        bench.click_at(grip, Modifiers::default(), cx);
        assert_eq!(focused_card(cx).as_ref(), Some(&mini_card));

        let job = bench.with(cx, |_, window, _| {
            window.find("fleet-job-docs").bounds().center()
        });
        bench.click_at(job, held, cx);
        assert_eq!(bench.chosen(cx), both, "{held:?}");
        assert_eq!(focused_card(cx), None, "the job keeps focus with {held:?}");

        bench.click_at(job, held, cx);
        assert_eq!(bench.chosen(cx), std::slice::from_ref(&mini), "{held:?}");
        assert_eq!(focused_card(cx), None, "the job keeps focus with {held:?}");
    }
}

#[gpui_kit::test]
fn a_box_chooses_what_is_completely_inside(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let card = bench.card(&machine(MINI), cx);
    let (from, to) = bench.with(cx, |app, _, cx| {
        let nodes = app.read(cx).canvas().read(cx).node_bounds();
        let mini = nodes[&card];
        // Around the machine, and through the middle of its runs.
        let from = point(px(mini.x - 6.0), px(mini.y - 6.0));
        let to = point(px(mini.right() + 120.0), px(mini.bottom() + 6.0));
        (from, to)
    });
    let before = bench.camera(cx);
    bench.with(cx, |_, window, cx| {
        window.change_modifiers(SHIFT, cx);
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + point(px(40.0), px(20.0)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(to, Some(MouseButton::Left), cx);
        let drawn = window.find("gwb-selection-box").bounds();
        assert!((f32::from(drawn.size.width) - f32::from(to.x - from.x)).abs() < 1.0);
        window.pointer_up(to, MouseButton::Left, cx);
        assert!(window.find_all("gwb-selection-box").is_empty());
        window.change_modifiers(Modifiers::default(), cx);
    });
    bench.rest(cx);
    assert_eq!(bench.chosen(cx), [machine(MINI)]);
    assert_eq!(bench.camera(cx), before, "the box does not pan");
}

#[gpui_kit::test]
fn scrolling_does_what_was_chosen_and_pinching_always_zooms(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let wheel = ScrollDelta::Lines(point(0.0, 1.0));
    let fingers = ScrollDelta::Pixels(point(px(0.0), px(20.0)));
    let scroll = |delta, held, cx: &mut TestAppContext| {
        let before = bench.camera(cx);
        bench.with(cx, |_, window, cx| {
            window.change_modifiers(held, cx);
            window.scroll("gwb-spatial-viewport", delta, cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
        bench.rest(cx);
        let after = bench.camera(cx);
        after.zoom != before.zoom
    };
    let still = Modifiers::default();
    for (choice, wheel_zooms, fingers_zoom) in [
        (ScrollGesture::ByDevice, true, false),
        (ScrollGesture::Pan, false, false),
        (ScrollGesture::Zoom, true, true),
    ] {
        bench.with(cx, |_, _, cx| {
            settings::change(cx, |p| p.scroll = choice);
        });
        assert_eq!(scroll(wheel, still, cx), wheel_zooms, "{choice:?}");
        assert_eq!(scroll(fingers, still, cx), fingers_zoom, "{choice:?}");
        assert!(scroll(fingers, ADD, cx), "{choice:?} with the zoom key");
    }
    let before = bench.camera(cx).zoom;
    bench.with(cx, |app, window, cx| {
        let position = app
            .read(cx)
            .canvas()
            .read(cx)
            .viewport_bounds()
            .unwrap()
            .center();
        let pinch = gpui_kit::PinchEvent {
            position,
            delta: 0.1,
            modifiers: Modifiers::default(),
            phase: gpui_kit::TouchPhase::Moved,
        };
        window.dispatch_event(gpui_kit::PlatformInput::Pinch(pinch), cx);
    });
    assert!((bench.camera(cx).zoom - before * 1.1).abs() < 1e-3);
    // As far back as forth.
    bench.press("cmd-0", cx);
    let before = bench.camera(cx).zoom;
    for lines in [1.0, 1.0, -2.0] {
        scroll(ScrollDelta::Lines(point(0.0, lines)), still, cx);
    }
    assert!((bench.camera(cx).zoom - before).abs() < 1e-3);
}

#[gpui_kit::test]
fn a_double_click_zooms_in_on_that_place(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.press("cmd--", cx);
    let before = bench.camera(cx);
    let at = bench.empty(cx);
    let top = bench.with(cx, |app, _, cx| {
        app.read(cx)
            .canvas()
            .read(cx)
            .viewport_bounds()
            .unwrap()
            .origin
    });
    let local = (f32::from(at.x - top.x), f32::from(at.y - top.y));
    let under = |camera: ViewportTransform| {
        (
            (local.0 - camera.pan_x) / camera.zoom,
            (local.1 - camera.pan_y) / camera.zoom,
        )
    };
    bench.with(cx, |_, window, cx| {
        let offset = point(px(local.0), px(local.1));
        window.click_with_options(
            "gwb-spatial-viewport",
            gpui_kit::test::ClickOptions::new()
                .with_offset(offset)
                .with_count(2),
            cx,
        );
    });
    let started = std::time::Instant::now();
    while started.elapsed().as_millis() < 260 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        bench.with(cx, |_, window, cx| window.render_frame(cx));
    }
    // The last frame may have begun before the time was up.
    bench.with(cx, |_, window, cx| window.render_frame(cx));
    let after = bench.camera(cx);
    assert!((after.zoom - before.zoom * 2.0).abs() < 1e-3, "{after:?}");
    assert!(near(under(before), under(after)));
}

#[gpui_kit::test]
fn the_camera_follows_a_card_held_at_the_edge(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let mini = machine(MINI);
    let from = bench.grip(&mini, cx);
    let before = bench.camera(cx);
    let edge = bench.with(cx, |app, _, cx| {
        let view = app.read(cx).canvas().read(cx).viewport_bounds().unwrap();
        point(from.x, view.bottom() - px(4.0))
    });
    let card = bench.card(&mini, cx);
    bench.with(cx, |app, window, cx| {
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(edge, Some(MouseButton::Left), cx);
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(12));
            window.render_frame(cx);
        }
        let canvas = app.read(cx).canvas().read(cx);
        assert!(canvas.transform().pan_y < before.pan_y - 20.0);
        let held = canvas.node_bounds()[&card];
        assert!(near(
            (held.x + 8.0, held.y + 8.0),
            (edge.x.into(), edge.y.into())
        ));
        window.pointer_up(edge, MouseButton::Left, cx);
    });
    let let_go = bench.camera(cx);
    bench.rest(cx);
    assert_eq!(bench.camera(cx), let_go, "and stops with it");
}

#[gpui_kit::test]
fn a_build_keeps_its_place_and_dragging_it_pans(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let build = Subject::Build(MINI.into(), "m2".into());
    let (cards, before) = (drawn(&bench, cx), bench.camera(cx));
    let at = bench.grip(&build, cx);
    bench.drag(at, (-40.0, 30.0), Modifiers::default(), cx);
    assert_eq!(drawn(&bench, cx), cards);
    let after = bench.camera(cx);
    assert!(near(
        (after.pan_x - before.pan_x, after.pan_y - before.pan_y),
        (-40.0, 30.0)
    ));
    assert_eq!(bench.chosen(cx), [build]);
}

#[gpui_kit::test]
fn a_right_click_or_a_card_that_leaves_ends_a_drag(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let link_check = run("link-check");
    let at = bench.grip(&link_check, cx);
    let by = |x: f32, y: f32| at + point(px(x), px(y));
    let held = Some(MouseButton::Left);
    bench.with(cx, |_, window, cx| {
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_move(by(20.0, 10.0), held, cx);
        window.pointer_down(by(20.0, 10.0), MouseButton::Right, cx);
        window.pointer_up(by(20.0, 10.0), MouseButton::Right, cx);
    });
    let left = drawn(&bench, cx);
    bench.with(cx, |_, window, cx| {
        window.pointer_move(by(90.0, 60.0), held, cx);
        window.pointer_up(by(90.0, 60.0), MouseButton::Left, cx);
    });
    assert_eq!(drawn(&bench, cx)[&link_check], left[&link_check]);

    let at = bench.grip(&link_check, cx);
    bench.with(cx, |_, window, cx| {
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_move(at + point(px(20.0), px(0.0)), held, cx);
    });
    let mut next = fleet();
    next.runs.retain(|run| run.id != "link-check");
    refresh_bench(&bench, next, cx);
    let (before, camera) = (drawn(&bench, cx), bench.camera(cx));
    bench.with(cx, |_, window, cx| {
        window.pointer_move(at + point(px(200.0), px(90.0)), held, cx);
        window.pointer_up(at + point(px(200.0), px(90.0)), MouseButton::Left, cx);
    });
    assert_eq!(drawn(&bench, cx), before);
    assert_eq!(bench.camera(cx), camera);
}

#[gpui_kit::test]
fn escape_works_again_after_a_chosen_build_has_left(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let at = bench.grip(&Subject::Build(MINI.into(), "m1".into()), cx);
    bench.click_at(at, Modifiers::default(), cx);
    let at = bench.grip(&machine(MINI), cx);
    bench.click_at(at, SHIFT, cx);
    assert_eq!(bench.chosen(cx).len(), 2);
    let mut next = fleet();
    next.builds.remove(MINI);
    refresh_bench(&bench, next, cx);
    assert_eq!(bench.chosen(cx), [machine(MINI)]);
    bench.press("escape", cx);
    let open = bench.with(cx, |app, _, cx| app.read(cx).host().read(cx).open_queues());
    assert!(open.is_empty(), "one press is enough");
}

// What a frame leaves out

fn work(bench: &Bench, cx: &mut TestAppContext) -> gpui_graph_canvas::FrameWork {
    bench.with(cx, |app, window, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);
        canvas.read(cx).last_frame_work()
    })
}

#[gpui_kit::test]
fn a_frame_draws_what_can_be_seen_and_finds_only_changed_routes(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let everything = drawn(&bench, cx).len();
    assert_eq!(
        work(&bench, cx).nodes_drawn,
        everything,
        "all of it is in view"
    );
    let pan = |x: f32, y: f32, cx: &mut TestAppContext| {
        bench.with(cx, |app, window, cx| {
            let canvas = app.read(cx).canvas().clone();
            canvas.update(cx, |canvas, cx| canvas.pan_by(x, y, cx));
            window.render_frame(cx);
        });
    };
    for _ in 0..5 {
        pan(-3.3, 1.7, cx);
        assert_eq!(
            work(&bench, cx).routes_found,
            0,
            "a wire moves along with the camera"
        );
    }
    for key in ["cmd--", "cmd--", "cmd-="] {
        bench.with(cx, |_, window, cx| window.press(key, cx));
        let found = work(&bench, cx).routes_found;
        assert!(found < 3, "and grows with it: {found}");
    }
    bench.press("cmd-0", cx);
    let wires = bench.with(cx, |app, _, cx| {
        app.read(cx).canvas().read(cx).resolved_wires().len()
    });
    pan(-900.0, 0.0, cx);
    let some = work(&bench, cx);
    assert!(
        0 < some.nodes_drawn && some.nodes_drawn < everything,
        "{some:?}"
    );
    pan(-5000.0, 0.0, cx);
    assert_eq!(work(&bench, cx).nodes_drawn, 0);
    bench.with(cx, |app, _, cx| {
        let canvas = app.read(cx).canvas().read(cx);
        assert_eq!(
            canvas.resolved_wires().len(),
            wires,
            "every wire is still there"
        );
        assert!(
            canvas
                .resolved_wires()
                .iter()
                .all(|wire| wire.ports_measured)
        );
        assert_eq!(canvas.node_bounds().len(), everything);
    });

    // One card moved: its own wire, and any that passes there.
    bench.press("cmd-0", cx);
    work(&bench, cx);
    let at = bench.grip(&run("link-check"), cx);
    bench.with(cx, |app, window, cx| {
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_move(at + point(px(12.0), px(30.0)), Some(MouseButton::Left), cx);
        let moved = app
            .read(cx)
            .canvas()
            .read(cx)
            .last_frame_work()
            .routes_found;
        assert!(0 < moved && moved < wires, "{moved} of {wires}");
        window.pointer_up(at + point(px(12.0), px(30.0)), MouseButton::Left, cx);
    });
}

/// Every wire as drawn now, and again after finding all routes anew. Then every node and port, and
/// again after drawing all nodes anew.
fn assert_nothing_kept_is_wrong(bench: &Bench, step: usize, cx: &mut TestAppContext) {
    type Look = (
        Vec<(String, gpui_graph::WireRoute)>,
        Vec<CanvasRect>,
        Vec<CanvasRect>,
    );
    let look = |cx: &mut TestAppContext| -> Look {
        bench.with(cx, |app, window, cx| {
            window.render_frame(cx);
            let canvas = app.read(cx).canvas().read(cx);
            let wires = canvas.resolved_wires();
            let ports = wires.iter().flat_map(|wire| [&wire.from, &wire.to]);
            (
                wires
                    .iter()
                    .map(|wire| (wire.connection_id.as_str().into(), wire.route.clone()))
                    .collect(),
                ports
                    .map(|port| canvas.port_bounds(port).unwrap())
                    .collect(),
                canvas.node_bounds().into_values().collect(),
            )
        })
    };
    let kept = look(cx);
    bench.with(cx, |app, _, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| canvas.forget_routes(cx));
    });
    let found = look(cx);
    for ((id, was), (_, is)) in kept.0.iter().zip(&found.0) {
        assert_eq!(was, is, "{step}: {id}");
    }

    bench.with(cx, |app, window, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| canvas.projection_changed(window, cx));
        for _ in 0..3 {
            window.render_frame(cx);
        }
    });
    let fresh = look(cx);
    assert_eq!(kept.0.len(), fresh.0.len());
    for ((id, was), (_, is)) in kept.0.iter().zip(&fresh.0) {
        assert_eq!(was.segments.len(), is.segments.len(), "{step}: {id}");
    }
    let kept = kept.1.iter().chain(&kept.2);
    for (was, is) in kept.zip(fresh.1.iter().chain(&fresh.2)) {
        let apart = (was.x - is.x).abs().max((was.y - is.y).abs());
        // Lines of text are whole pixels high and the queue's button never gets smaller, so a card's
        // height follows the zoom only roughly.
        let taller = (was.height - is.height).abs();
        assert!(taller < 1.5 + is.height * 0.05, "{step}: {was:?} {is:?}");
        assert!((was.width - is.width).abs() < 1.5, "{step}: {was:?} {is:?}");
        assert!(apart < 1.5, "{step}: {was:?} {is:?}");
    }
}

#[gpui_kit::test]
fn a_long_restless_session_draws_the_same_as_starting_over(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let mut seed = 5_u64;
    let mut next = |below: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963);
        (seed >> 33) % below
    };
    let mut runs = fleet().runs;
    for step in 0..60 {
        let (x, y) = (next(500) as f32 - 250.0, next(400) as f32 - 200.0);
        match next(6) {
            0 | 1 => bench.with(cx, |app, _, cx| {
                let canvas = app.read(cx).canvas().clone();
                canvas.update(cx, |canvas, cx| canvas.pan_by(x * 1.7, y * 1.7, cx));
            }),
            2 => {
                let factor = [0.8, 1.25, 1.07][next(3) as usize];
                bench.with(cx, |app, _, cx| {
                    let canvas = app.read(cx).canvas().clone();
                    canvas.update(cx, |canvas, cx| canvas.zoom_by(factor, cx));
                });
            }
            3 => {
                let subject = run(&runs[next(runs.len() as u64) as usize].id);
                let card = bench.card(&subject, cx);
                bench.with(cx, |app, _, cx| {
                    let host = app.read(cx).host().clone();
                    host.update(cx, |host, cx| {
                        let canvas = host.active_canvas_id(cx).unwrap();
                        let at = CanvasPoint::new(700.0 + x * 1.5, 400.0 + y * 1.8);
                        host.move_placement(&canvas, &card, at, cx);
                        host.finish_move(&canvas, &card, cx);
                    });
                });
            }
            4 => bench.toggle([MINI, BUILD, LAPTOP][next(3) as usize], cx),
            _ => {
                if next(2) == 0 && runs.len() > 4 {
                    runs.remove(next(runs.len() as u64) as usize);
                } else {
                    runs.push(another_run(
                        &format!("extra{step}"),
                        [MINI, BUILD][next(2) as usize],
                    ));
                }
                let mut fleet = fleet();
                fleet.runs.clone_from(&runs);
                bench.with(cx, |app, _, cx| {
                    let host = app.read(cx).host().clone();
                    host.update(cx, |host, cx| host.refresh(fleet, cx));
                });
            }
        }
        bench.rest(cx);
        assert_nothing_kept_is_wrong(&bench, step, cx);
        bench.rest(cx);
    }
}

/// Look at the canvas from somewhere else.
fn camera_to(bench: &Bench, x: f32, y: f32, zoom: f32, cx: &mut TestAppContext) {
    bench.with(cx, |app, window, cx| {
        let canvas = app.read(cx).canvas().clone();
        let there = ViewportTransform::new(x, y, zoom);
        canvas.update(cx, |canvas, cx| canvas.set_transform(there, cx));
        window.render_frame(cx);
        window.render_frame(cx);
    });
}

fn put(bench: &Bench, subject: &Subject, at: CanvasPoint, cx: &mut TestAppContext) {
    let card = bench.card(subject, cx);
    bench.with(cx, |app, window, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| {
            let canvas = host.active_canvas_id(cx).unwrap();
            host.move_placement(&canvas, &card, at, cx);
        });
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn a_small_move_counts_from_far_away(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    camera_to(&bench, 100.0, 100.0, gpui_graph::MIN_ZOOM, cx);
    // Ports known from close by are more exact than any measured here, so start with these.
    bench.with(cx, |app, window, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| canvas.projection_changed(window, cx));
        for _ in 0..3 {
            window.render_frame(cx);
        }
    });
    let home = drawn(&bench, cx);
    for (step, subject) in ["link-check", "release-notes"].map(run).iter().enumerate() {
        let at = home[subject];
        // Half a pixel on the screen, and enough for a straight wire to need a step.
        for by in [5.0, -4.0] {
            put(&bench, subject, CanvasPoint::new(at.x, at.y + by), cx);
            assert_nothing_kept_is_wrong(&bench, step, cx);
        }
    }

    // One card moves just far enough to stand in the way of another's wire.
    let (mini, notes) = (home[&machine(MINI)], run("release-notes"));
    let y = mini.y + mini.height / 2.0;
    let far = CanvasPoint::new(mini.right() + 500.0, y - home[&notes].height / 2.0);
    put(&bench, &notes, far, cx);
    for by in [2.0, -4.0] {
        let at = CanvasPoint::new(mini.right() + 140.0, y + by);
        put(&bench, &run("link-check"), at, cx);
        assert_nothing_kept_is_wrong(&bench, 9, cx);
    }
}

#[gpui_kit::test]
fn a_card_that_changes_outside_the_view_keeps_its_wires(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let everything = drawn(&bench, cx).len();
    camera_to(&bench, -5000.0, 0.0, 1.0, cx);
    assert_eq!(work(&bench, cx).nodes_drawn, 0);
    let mut gone = fleet();
    let mini = gone.machines.iter_mut().find(|m| m.id == MINI).unwrap();
    mini.link = Link::Offline { last_seen_s: 700 };
    refresh_bench(&bench, gone, cx);
    assert_eq!(work(&bench, cx).nodes_drawn, 0, "only once");
    assert_nothing_kept_is_wrong(&bench, 0, cx);

    // Moving a card is no such change.
    work(&bench, cx);
    put(
        &bench,
        &run("link-check"),
        CanvasPoint::new(900.0, 40.0),
        cx,
    );
    assert_eq!(work(&bench, cx).nodes_drawn, 0);
    bench.with(cx, |app, window, cx| {
        let canvas = app.read(cx).canvas().clone();
        let other = gpui_graph::DesignProfile::spacious_editorial();
        canvas.update(cx, |canvas, cx| canvas.set_design_profile(other, cx));
        window.render_frame(cx);
        let drawn = canvas.read(cx).last_frame_work().nodes_drawn;
        assert_eq!(drawn, everything, "a profile sizes every node");
    });
}

#[gpui_kit::test]
fn a_card_with_a_grip_keeps_its_ports_at_every_zoom(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.with(cx, |app, _, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| {
            let chrome = gpui_graph_canvas::CanvasChrome {
                drag_by: gpui_graph_canvas::DragBy::Grip,
                focusable_nodes: true,
                ..Default::default()
            };
            canvas.set_chrome(chrome, cx);
        });
    });
    camera_to(&bench, 0.0, 0.0, 1.0, cx);
    for (step, zoom) in [1.0, 1.4, 2.0].into_iter().enumerate() {
        camera_to(&bench, -5000.0, 0.0, zoom, cx);
        assert_nothing_kept_is_wrong(&bench, step, cx);
        camera_to(&bench, -5000.0, 0.0, 1.0, cx);
    }
}

#[gpui_kit::test]
fn a_larger_window_is_filled_at_once(cx: &mut TestAppContext) {
    let bench = Bench::open((600.0, 600.0), cx);
    camera_to(&bench, 100.0, 0.0, 1.0, cx);
    let before = work(&bench, cx).nodes_drawn;
    let count = |app: &Entity<FleetApp>, cx: &App| {
        app.read(cx).canvas().read(cx).last_frame_work().nodes_drawn
    };
    cx.simulate_window_resize(bench.window, size(px(WIDE.0), px(WIDE.1)));
    bench.with(cx, |app, window, cx| {
        let at_once = count(app, cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        assert!(before < at_once, "{before} and {at_once}");
        assert_eq!(at_once, count(app, cx));
    });
}

#[gpui_kit::test]
fn tab_brings_a_card_outside_the_view_into_it(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let shows = |bench: &Bench, cx: &mut TestAppContext| {
        bench.with(cx, |app, window, cx| {
            let canvas = app.read(cx).canvas().read(cx);
            let focused = canvas.focused_placement(window)?;
            let view = canvas.viewport_bounds().unwrap();
            let node = canvas.node_bounds()[&focused];
            let inside = view.contains(&point(px(node.x), px(node.y)))
                && view.contains(&point(px(node.right()), px(node.bottom())));
            Some((focused, inside))
        })
    };
    bench.with(cx, |app, window, cx| {
        window.activate_window();
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| canvas.pan_by(-5000.0, 300.0, cx));
        window.render_frame(cx);
    });
    cx.run_until_parked();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        bench.press("tab", cx);
        if let Some((focused, inside)) = shows(&bench, cx) {
            assert!(inside, "{focused:?}");
            seen.insert(focused);
        }
    }
    assert!(
        seen.len() > 10,
        "Tab reaches cards wherever they are: {}",
        seen.len()
    );
}

// The highlight

/// The colours of the wires to each machine's builds, and of all others.
fn wire_colors(bench: &Bench, cx: &mut TestAppContext) -> (Vec<(String, Hsla)>, Vec<Hsla>) {
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        let presenter = host.edge_presenter();
        let (mut queued, mut others) = (Vec::new(), Vec::new());
        for wire in host.connections() {
            let style = presenter.style(wire, host.owner(cx), cx).unwrap();
            let id = wire.connection_id.as_str();
            match id.strip_prefix("queued/build/") {
                Some(rest) => {
                    let machine = rest.split('/').next().unwrap();
                    queued.push((machine.to_owned(), style.stroke_color));
                }
                None => others.push(style.stroke_color),
            }
        }
        (queued, others)
    })
}

#[gpui_kit::test]
fn the_queue_in_hand_is_lit_and_the_rest_steps_back(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let calm = wire_colors(&bench, cx).1;
    let green = bench.with(cx, |_, _, cx| cx.theme().green);
    let lit = |machine: &str, color: Hsla, cx: &mut TestAppContext| {
        let (queued, others) = wire_colors(&bench, cx);
        assert!(queued.iter().any(|(owner, _)| owner == machine));
        for (owner, is) in &queued {
            assert_eq!(*is == color, owner == machine, "{owner}");
        }
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            for other in [MINI, BUILD, LAPTOP] {
                let expected = (other == machine).then_some(color);
                assert_eq!(host.glow_of(other, cx), expected, "{other}");
            }
        });
        assert!(others.iter().zip(&calm).any(|(is, was)| is.a < was.a));
    };
    bench.toggle(MINI, cx);
    lit(MINI, green, cx);
    bench.toggle(BUILD, cx);
    lit(BUILD, green, cx);
    let at = bench.grip(&Subject::Build(MINI.into(), "m1".into()), cx);
    bench.click_at(at, Modifiers::default(), cx);
    lit(MINI, green, cx);
    // Looking at something else does not put the light out.
    let at = bench.grip(&run("link-check"), cx);
    bench.click_at(at, Modifiers::default(), cx);
    lit(MINI, green, cx);

    let pink = gpui_kit::hsla(0.9, 0.8, 0.6, 1.0);
    bench.with(cx, |_, _, cx| {
        settings::change(cx, |p| p.highlight_color = Some(pink));
    });
    lit(MINI, pink, cx);

    bench.with(cx, |_, _, cx| settings::change(cx, |p| p.highlight = false));
    let (queued, others) = wire_colors(&bench, cx);
    assert!(queued.iter().all(|(_, is)| *is != pink && *is != green));
    assert_eq!(others, calm);

    bench.with(cx, |_, _, cx| settings::change(cx, |p| p.highlight = true));
    bench.press("escape", cx);
    lit(BUILD, pink, cx);
    bench.press("escape", cx);
    assert_eq!(wire_colors(&bench, cx), (Vec::new(), calm));
}

// Settings

#[test]
fn choices_are_kept_and_a_damaged_one_falls_back_alone() {
    let chosen = Preferences {
        highlight: false,
        highlight_color: Some(gpui_kit::rgb(0xff8800).into()),
        scroll: ScrollGesture::Pan,
    };
    let text = chosen.to_json();
    assert!(text.contains("#ff8800"));
    let read = Preferences::parse(&text);
    assert_eq!(read.to_json(), text);
    assert_eq!((read.highlight, read.scroll), (false, ScrollGesture::Pan));

    assert_eq!(Preferences::parse("not json"), Preferences::default());
    let damaged = Preferences::parse(
        r#"{"highlight_build_queue": 7, "highlight_color": "teal-ish", "scrolling": "zoom"}"#,
    );
    let expected = Preferences {
        scroll: ScrollGesture::Zoom,
        ..Preferences::default()
    };
    assert_eq!(damaged, expected);
    let clear = Preferences::parse(r##"{"highlight_color": "#00ff0000"}"##);
    assert_eq!(clear.highlight_color.unwrap().a, 1.0, "never invisible");
}

#[gpui_kit::test]
fn settings_open_from_the_plane_and_apply_at_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("Fleet/settings.json");
    let bench = Bench::open(WIDE, cx);
    cx.update(|cx| settings::init(Some(file.clone()), cx));
    bench.toggle(MINI, cx);
    let at = bench.empty(cx);
    bench.with(cx, |_, window, cx| {
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Right, cx);
        window.pointer_up(at, MouseButton::Right, cx);
        window.render_frame(cx);
    });
    bench.with(cx, |_, window, cx| {
        let item = window.find_by_label("Settings…").bounds().center();
        window.pointer_move(item, None, cx);
        window.pointer_down(item, MouseButton::Left, cx);
        window.pointer_up(item, MouseButton::Left, cx);
    });
    cx.run_until_parked();
    let others = |cx: &mut TestAppContext| {
        let windows = cx.update(|cx| cx.windows());
        windows
            .into_iter()
            .filter(|window| window.window_id() != bench.window.window_id())
            .collect::<Vec<_>>()
    };
    let opened = others(cx);
    assert_eq!(opened.len(), 1);
    // Asking again brings the same window forward.
    bench.with(cx, |_, window, cx| window.press("cmd-,", cx));
    cx.run_until_parked();
    assert_eq!(others(cx).len(), 1);

    let settings = opened[0];
    cx.update_window(settings, |_, window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
        let switch = window.find_by_label("Highlight").bounds().center();
        window.pointer_move(switch, None, cx);
        window.pointer_down(switch, MouseButton::Left, cx);
        window.pointer_up(switch, MouseButton::Left, cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!settings::current(cx).highlight);
        assert!(settings::highlight(cx).is_none());
    });
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(!Preferences::parse(&saved).highlight);

    cx.update_window(settings, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(others(cx).is_empty(), "Escape closes the settings");
    let open = bench.with(cx, |app, _, cx| app.read(cx).host().read(cx).open_queues());
    assert_eq!(open, [MINI], "and nothing in the fleet's own window");
}

#[gpui_kit::test]
fn a_color_picked_in_the_settings_lights_the_queue(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.toggle(MINI, cx);
    let opening = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| settings::SettingsView::new(window, cx))
        })
    });
    let (window, view) = cx.foreground_executor().block_test(opening).unwrap();
    let orange: Hsla = gpui_kit::rgb(0xff8800).into();
    cx.update_window(window, |_, window, cx| {
        let color = view.read(cx).color.clone();
        color.update(cx, |color, cx| color.select_color(orange, window, cx));
    })
    .unwrap();
    let (queued, _) = wire_colors(&bench, cx);
    assert!(queued.iter().all(|(_, is)| *is == orange), "{queued:?}");
}

#[gpui_kit::test]
fn choices_from_the_last_time_are_there_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("settings.json");
    let chosen = Preferences {
        highlight: true,
        highlight_color: Some(gpui_kit::rgb(0xff8800).into()),
        scroll: ScrollGesture::Zoom,
    };
    std::fs::write(&file, chosen.to_json()).unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        settings::init(Some(file.clone()), cx);
        assert_eq!(settings::current(cx).to_json(), chosen.to_json());
        settings::change(cx, |p| p.highlight_color = None);
    });
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(Preferences::parse(&saved).highlight_color.is_none());
}

#[gpui_kit::test]
fn escape_leaves_the_pane_even_after_choosing_several(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let at = bench.grip(&machine(MINI), cx);
    bench.click_at(at, Modifiers::default(), cx);
    let at = bench.grip(&machine(BUILD), cx);
    bench.click_at(at, SHIFT, cx);
    assert_eq!(bench.chosen(cx).len(), 2);
    bench.press("cmd-j", cx);
    assert_ne!(bench.view(cx), View::Fleet);
    bench.press("escape", cx);
    assert_eq!(bench.view(cx), View::Fleet);
}
