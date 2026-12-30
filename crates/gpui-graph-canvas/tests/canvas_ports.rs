//! Port identity and external links on the reusable canvas, drawn by its built-in node sheets.
//!
//! The host here is as small as the trait allows, so these hold for any host: a wire ends on the
//! row of the port it names, that stays true while the node or camera moves, and a link to a
//! machine or run is drawn when both ends are placed and explained when one is not.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_graph::{
    CanvasId, CanvasPoint, CanvasRect, ConnectionEndpoint, ConnectionId, ConnectionTarget,
    DependencyAvailability, ExecutionPolicy, ExecutionRefusal, GraphOwner, OperationDescriptor,
    OperationExecutor, OperationKindId, OperationRegistry, PlacementId, PlacementTarget, PortId,
    PortKey, PortRef, PortSpec, RelationshipKind, StepId, TypedValue, ValueType,
};
use gpui_graph_canvas::{ActiveWorkSummary, GraphCanvasHost, GraphCanvasView, ResolvedWire};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, ParentElement as _, PlatformInput, Render, SharedString,
    Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, div, point, px, size,
};

struct Compare;

impl OperationExecutor for Compare {
    fn descriptor(&self) -> OperationDescriptor {
        let port = |id: &str| PortSpec {
            port_id: PortId::new(id),
            label: id.to_string(),
            value_type: ValueType::TextDocument,
            required: true,
            relationship: RelationshipKind::UsesResult,
        };
        OperationDescriptor {
            kind_id: OperationKindId::new("test.compare"),
            title: "Compare".into(),
            search_aliases: Vec::new(),
            purpose: "Compare two texts.".into(),
            action_label: "Compare".into(),
            inputs: vec![port("before"), port("after")],
            outputs: vec![port("added"), port("removed")],
            policy: ExecutionPolicy::DeterministicLocal {
                target_label: "Local".into(),
            },
            required_dependencies: Vec::new(),
        }
    }

    fn execute(&self, _: &BTreeMap<PortId, TypedValue>) -> Result<TypedValue, ExecutionRefusal> {
        Ok(text("same"))
    }
}

fn text(body: &str) -> TypedValue {
    TypedValue::TextDocument {
        title: "Text".into(),
        body: body.into(),
    }
}

struct SmallHost {
    owner: GraphOwner,
    canvas_id: CanvasId,
    work: Vec<ActiveWorkSummary>,
    opened: Vec<PlacementId>,
}

impl SmallHost {
    fn new() -> Self {
        let mut registry = OperationRegistry::new();
        registry.register(Arc::new(Compare));
        let mut owner = GraphOwner::new_in_memory(registry, DependencyAvailability::new());
        let canvas_id = owner.create_canvas("Ports", None).unwrap().canvas_id;
        Self {
            owner,
            canvas_id,
            work: Vec::new(),
            opened: Vec::new(),
        }
    }

    fn object(&mut self, title: &str, x: f32, y: f32) -> ConnectionEndpoint {
        let (object, _) = self
            .owner
            .add_object_to_canvas(&self.canvas_id, title, text(title), CanvasPoint::new(x, y))
            .unwrap();
        ConnectionEndpoint::ObjectOutput {
            object_id: object.object_id,
        }
    }

    fn step(&mut self, x: f32, y: f32) -> (StepId, PlacementId) {
        let (step, placement) = self
            .owner
            .add_step_to_canvas(
                &self.canvas_id,
                &OperationKindId::new("test.compare"),
                None,
                CanvasPoint::new(x, y),
            )
            .unwrap();
        (step.step_id, placement)
    }

    fn place(&mut self, target: PlacementTarget, x: f32, y: f32) -> PlacementId {
        self.owner
            .place_external_reference(&self.canvas_id, target, CanvasPoint::new(x, y))
            .unwrap()
    }

    fn link(
        &mut self,
        relationship: RelationshipKind,
        from: ConnectionEndpoint,
        to: ConnectionTarget,
    ) -> ConnectionId {
        self.owner
            .connect(&self.canvas_id, relationship, from, to)
            .unwrap()
            .connection_id
    }
}

impl GraphCanvasHost for SmallHost {
    fn owner<'a>(&'a self, _: &'a App) -> &'a GraphOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas_id.clone())
    }

    fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    ) {
        self.owner
            .move_placement(canvas_id, placement_id, position)
            .unwrap();
        cx.notify();
    }

    fn activate_placement(&mut self, id: &PlacementId, _: &mut Window, _: &mut Context<Self>) {
        self.opened.push(id.clone());
    }

    fn active_work_summaries(&self, _: &App) -> Vec<ActiveWorkSummary> {
        self.work.clone()
    }
}

struct Root {
    canvas: Entity<GraphCanvasView<SmallHost>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.canvas.clone())
    }
}

fn open(
    host: SmallHost,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<GraphCanvasView<SmallHost>>) {
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Default::default(),
                size(px(1200.0), px(760.0)),
            ))),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            let host = cx.new(|_| host);
            let canvas = cx.new(|cx| GraphCanvasView::new(host, window, cx));
            cx.new(|_| Root { canvas })
        })
    });
    let (window, root) = cx
        .foreground_executor()
        .block_test(opening)
        .expect("open the canvas host");
    (window, cx.update(|cx| root.read(cx).canvas.clone()))
}

/// Run one step of input and let measured sizes settle.
fn act<R>(
    window: AnyWindowHandle,
    cx: &mut TestAppContext,
    step: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    cx.update_window(window, |_, window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
        let out = step(window, cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        out
    })
    .unwrap()
}

fn assert_wires_on_ports(canvas: &GraphCanvasView<SmallHost>) -> Vec<ResolvedWire> {
    let wires = canvas.resolved_wires();
    for wire in &wires {
        assert!(wire.ports_measured, "{:?} is estimated", wire.connection_id);
        for (port, end) in [(&wire.from, wire.route.start), (&wire.to, wire.route.end())] {
            let row = canvas.port_bounds(port).expect("drawn port");
            let edge = if port.key.is_incoming() {
                row.x
            } else {
                row.right()
            };
            assert!(
                (end.x - edge).abs() < 1.0 && (end.y - row.center().y).abs() < 1.0,
                "{port:?}: wire ends at {end:?}, port is {row:?}"
            );
        }
    }
    wires
}

#[gpui_kit::test]
fn two_named_ports_keep_distinct_rows_while_the_node_and_camera_move(cx: &mut TestAppContext) {
    let mut host = SmallHost::new();
    let before = host.object("before", 40.0, 60.0);
    let after = host.object("after", 40.0, 260.0);
    let (first, first_pl) = host.step(400.0, 90.0);
    let (second, _) = host.step(780.0, 90.0);
    let input = |step_id: &StepId, port: &str| ConnectionTarget::StepInput {
        step_id: step_id.clone(),
        port_id: PortId::new(port),
    };
    let output = |step_id: &StepId, port: &str| ConnectionEndpoint::StepOutput {
        step_id: step_id.clone(),
        port_id: PortId::new(port),
    };
    let reads = RelationshipKind::UsesResult;
    host.link(reads, before, input(&first, "before"));
    host.link(reads, after, input(&first, "after"));
    host.link(reads, output(&first, "added"), input(&second, "before"));
    host.link(reads, output(&first, "removed"), input(&second, "after"));
    let (window, canvas) = open(host, cx);

    let port = |placement: &PlacementId, key| PortRef::new(placement.clone(), key);
    let ports = [
        port(&first_pl, PortKey::input("before")),
        port(&first_pl, PortKey::input("after")),
        port(&first_pl, PortKey::output("added")),
        port(&first_pl, PortKey::output("removed")),
    ];
    let rows = |cx: &App| -> Vec<CanvasRect> {
        let canvas = canvas.read(cx);
        assert_eq!(assert_wires_on_ports(canvas).len(), 4);
        ports
            .iter()
            .map(|port| canvas.port_bounds(port).unwrap())
            .collect()
    };
    let gaps = |rows: &[CanvasRect]| -> Vec<f32> {
        rows.windows(2)
            .map(|pair| pair[1].center().y - pair[0].center().y)
            .collect()
    };

    let at_rest = act(window, cx, |_, cx| rows(cx));
    let at_rest_gaps = gaps(&at_rest);
    assert!(
        at_rest_gaps.iter().all(|gap| *gap > 16.0),
        "each named port has a row of its own: {at_rest_gaps:?}"
    );

    // Drag the node by its grip: every row moves by the pointer's distance, no more and no less.
    let moved = act(window, cx, |window, cx| {
        let grip = window
            .find(SharedString::from(format!(
                "gwb-node-drag-{}",
                first_pl.as_str()
            )))
            .bounds()
            .center();
        window.drag(grip, grip + point(px(30.0), px(140.0)), cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        rows(cx)
    });
    for (was, now) in at_rest.iter().zip(&moved) {
        assert!((now.x - was.x - 30.0).abs() < 1.0, "{was:?} -> {now:?}");
        assert!((now.y - was.y - 140.0).abs() < 1.0, "{was:?} -> {now:?}");
    }

    // Pan the plane: rows and wires travel together.
    let panned = act(window, cx, |window, cx| {
        let empty = point(px(700.0), px(640.0));
        window.drag(empty, empty - point(px(60.0), px(25.0)), cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        rows(cx)
    });
    for (was, now) in moved.iter().zip(&panned) {
        assert!((now.x - was.x + 60.0).abs() < 1.0, "{was:?} -> {now:?}");
        assert!((now.y - was.y + 25.0).abs() < 1.0, "{was:?} -> {now:?}");
    }

    // Zoom: row spacing scales with the same transform that places the nodes.
    for _ in 0..2 {
        act(window, cx, |window, cx| window.click("gwb-zoom-in", cx));
    }
    let (zoom, zoomed) = act(window, cx, |_, cx| {
        (canvas.read(cx).transform().zoom, rows(cx))
    });
    assert!(zoom > 1.2, "two zoom steps, got {zoom}");
    for (was, now) in at_rest_gaps.iter().zip(gaps(&zoomed)) {
        assert!(
            (now - was * zoom).abs() < 1.5,
            "a {was} px gap at {zoom}x became {now} px"
        );
    }

    // Pointer input uses that transform too: the same grip still moves the node one to one.
    let dropped = act(window, cx, |window, cx| {
        let grip = window
            .find(SharedString::from(format!(
                "gwb-node-drag-{}",
                first_pl.as_str()
            )))
            .bounds()
            .center();
        window.drag(grip, grip + point(px(-20.0), px(-50.0)), cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        rows(cx)
    });
    for (was, now) in zoomed.iter().zip(&dropped) {
        assert!((now.x - was.x + 20.0).abs() < 1.0, "{was:?} -> {now:?}");
        assert!((now.y - was.y + 50.0).abs() < 1.0, "{was:?} -> {now:?}");
    }
}

#[gpui_kit::test]
fn machine_and_run_links_are_drawn_when_placed_and_explained_when_not(cx: &mut TestAppContext) {
    let mut host = SmallHost::new();
    let machine = host.place(
        PlacementTarget::Machine {
            resource_id: "builder".into(),
            label: "Builder".into(),
        },
        40.0,
        60.0,
    );
    let quiet_run = host.place(
        PlacementTarget::ActiveRun {
            run_id: "run-quiet".into(),
            thread_title: "Nightly build".into(),
        },
        420.0,
        60.0,
    );
    let live_run = host.place(
        PlacementTarget::ActiveRun {
            run_id: "run-live".into(),
            thread_title: "Release build".into(),
        },
        420.0,
        260.0,
    );
    let (_, step_pl) = host.step(420.0, 460.0);
    host.work = vec![
        ActiveWorkSummary {
            work_id: "run-live".into(),
            title: "Release build".into(),
            status_label: "Compiling".into(),
            linked_placement: None,
            is_selected_target: false,
            latest_stage_badge: None,
            output_preview: None,
        },
        // Work the host shows as a step instead of a run card.
        ActiveWorkSummary {
            work_id: "work-step".into(),
            title: "Compare".into(),
            status_label: "Running".into(),
            linked_placement: Some(step_pl.clone()),
            is_selected_target: false,
            latest_stage_badge: None,
            output_preview: None,
        },
    ];
    let on_builder = || ConnectionEndpoint::MachineNode {
        resource_id: "builder".into(),
    };
    let work = |work_id: &str| ConnectionTarget::WorkAssignment {
        work_id: work_id.into(),
    };
    let assigned = RelationshipKind::AssignedTo;
    let to_quiet = host.link(assigned, on_builder(), work("run-quiet"));
    let to_live = host.link(assigned, on_builder(), work("run-live"));
    let to_step = host.link(assigned, on_builder(), work("work-step"));
    let away = host.link(
        assigned,
        ConnectionEndpoint::MachineNode {
            resource_id: "spare".into(),
        },
        work("run-live"),
    );
    let (window, canvas) = open(host, cx);

    act(window, cx, |window, cx| {
        let canvas = canvas.read(cx);
        let wires = assert_wires_on_ports(canvas);
        let ends: BTreeMap<_, _> = wires
            .iter()
            .map(|wire| {
                (
                    wire.connection_id.clone(),
                    (wire.from.clone(), wire.to.clone()),
                )
            })
            .collect();
        let provider = PortRef::new(machine.clone(), PortKey::Provider);
        for (link, placement) in [
            (&to_quiet, &quiet_run),
            (&to_live, &live_run),
            (&to_step, &step_pl),
        ] {
            let target = PortRef::new(placement.clone(), PortKey::Assignment);
            assert_eq!(ends[link], (provider.clone(), target), "{link}");
        }

        // The link whose machine is not placed is reported and labelled, not dropped.
        let missing = canvas.unresolved_links();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].connection_id, away);
        assert_eq!(
            missing[0].placed,
            Some(PortRef::new(live_run.clone(), PortKey::Assignment))
        );
        assert!(missing[0].reason.contains("spare"), "{}", missing[0].reason);
        let stub = window.find(SharedString::from(format!(
            "gwb-wire-unavailable-{}",
            away.as_str()
        )));
        assert_eq!(stub.label(), Some(missing[0].reason.as_str()));

        // Only what the host reports is shown as known.
        let label = |id: &'static str| window.find(id).label().unwrap_or_default().to_string();
        assert_eq!(
            label("gwb-standalone-machine-builder"),
            "Builder: Status unavailable"
        );
        assert_eq!(
            label("gwb-standalone-run-run-quiet"),
            "Nightly build: Status unavailable"
        );
        assert_eq!(
            label("gwb-standalone-run-run-live"),
            "Release build: Compiling"
        );
    });
}

#[gpui_kit::test]
fn removing_an_endpoint_leaves_a_labelled_stub_on_the_port_that_remains(cx: &mut TestAppContext) {
    let mut host = SmallHost::new();
    let source = host.object("source", 40.0, 60.0);
    let (step, step_pl) = host.step(420.0, 60.0);
    let link = host.link(
        RelationshipKind::UsesResult,
        source,
        ConnectionTarget::StepInput {
            step_id: step,
            port_id: PortId::new("after"),
        },
    );
    let (window, canvas) = open(host, cx);
    act(window, cx, |_, cx| {
        let canvas = canvas.read(cx);
        assert_eq!(assert_wires_on_ports(canvas).len(), 1);
        assert!(canvas.unresolved_links().is_empty());
    });

    let host = cx.update(|cx| canvas.read(cx).host().clone());
    cx.update(|cx| {
        host.update(cx, |host, cx| {
            let canvas_id = host.canvas_id.clone();
            let source_pl = host.owner.canvas(&canvas_id).unwrap().placements[0]
                .placement_id
                .clone();
            assert!(host.owner.remove_placement(&canvas_id, &source_pl).unwrap());
            cx.notify();
        });
    });
    act(window, cx, |window, cx| {
        let canvas = canvas.read(cx);
        assert!(canvas.resolved_wires().is_empty());
        assert_eq!(
            canvas.current_metrics().measured_nodes.len(),
            1,
            "state for a removed node goes with it"
        );
        let missing = canvas.unresolved_links();
        assert_eq!(missing[0].connection_id, link);
        let port = PortRef::new(step_pl.clone(), PortKey::input("after"));
        assert_eq!(missing[0].placed, Some(port.clone()));

        let stub = window.find(SharedString::from(format!(
            "gwb-wire-unavailable-{}",
            link.as_str()
        )));
        let row = canvas.port_bounds(&port).unwrap();
        let label = stub.bounds();
        assert!(
            f32::from(label.right()) <= row.x
                && (f32::from(label.bottom()) - row.center().y).abs() < 14.0,
            "the stub sits beside its port: {label:?} vs {row:?}"
        );
    });
}

#[gpui_kit::test]
fn a_double_click_anywhere_on_a_node_opens_it_once(cx: &mut TestAppContext) {
    let mut host = SmallHost::new();
    let (_, node) = host.step(200.0, 120.0);
    let (window, canvas) = open(host, cx);
    let mut click = |count: usize, modifiers: Modifiers| {
        act(window, cx, |window, cx| {
            let view = canvas.read(cx);
            let (rect, origin) = (
                view.node_bounds()[&node],
                view.viewport_bounds().unwrap().origin,
            );
            // Below the grip that nodes are dragged by here.
            let position = origin + point(px(rect.center().x), px(rect.bottom() - 6.0));
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    modifiers,
                    click_count: count,
                    ..Default::default()
                }),
                cx,
            );
            window.pointer_up(position, MouseButton::Left, cx);
        });
        act(window, cx, |_, cx| {
            canvas.read(cx).host().read(cx).opened.len()
        })
    };
    assert_eq!(click(1, Modifiers::default()), 0);
    assert_eq!(click(2, Modifiers::alt()), 0);
    assert_eq!(click(2, Modifiers::default()), 1);
}
