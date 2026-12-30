//! A minimal host using only public APIs and the canvas's built-in presenters.
//! cargo run --locked -p gpui-graph-canvas --example two_nodes
use gpui_graph::{
    CameraFit, CanvasId, CanvasPoint, ConnectionEndpoint, ConnectionTarget, DependencyAvailability,
    GraphOwner, OperationRegistry, PlacementId, PlacementTarget, RelationshipKind,
};
use gpui_graph_canvas::{
    CanvasChrome, ExternalStatus, GraphCanvasHost, GraphCanvasView, MinimapPresence,
};
use gpui_kit::{App, AppContext as _, Context, WindowOptions};

struct Build {
    graph: GraphOwner,
    canvas: CanvasId,
    selected: Option<PlacementId>,
}

impl Build {
    fn sample() -> Self {
        let mut graph =
            GraphOwner::new_in_memory(OperationRegistry::new(), DependencyAvailability::new());
        let canvas = graph
            .create_canvas("Documentation build", None)
            .unwrap()
            .canvas_id;
        let resource_id = "worker-1".to_owned();
        let run_id = "docs-42".to_owned();
        graph
            .place_external_reference(
                &canvas,
                PlacementTarget::Machine {
                    resource_id: resource_id.clone(),
                    label: "Build runner".into(),
                },
                CanvasPoint::new(48., 80.),
            )
            .unwrap();
        graph
            .place_external_reference(
                &canvas,
                PlacementTarget::ActiveRun {
                    run_id: run_id.clone(),
                    thread_title: "Generate documentation".into(),
                },
                CanvasPoint::new(470., 80.),
            )
            .unwrap();
        graph
            .connect(
                &canvas,
                RelationshipKind::AssignedTo,
                ConnectionEndpoint::MachineNode { resource_id },
                ConnectionTarget::WorkAssignment { work_id: run_id },
            )
            .unwrap();
        Self {
            graph,
            canvas,
            selected: None,
        }
    }
}

impl GraphCanvasHost for Build {
    fn owner<'a>(&'a self, _: &'a App) -> &'a GraphOwner {
        &self.graph
    }
    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas.clone())
    }
    fn selected_placement_id(&self, _: &App) -> Option<PlacementId> {
        self.selected.clone()
    }
    fn select_placement(&mut self, id: Option<PlacementId>, cx: &mut Context<Self>) {
        self.selected = id;
        cx.notify();
    }
    fn external_status(&self, target: &PlacementTarget, _: &App) -> ExternalStatus {
        let label = match target {
            PlacementTarget::Machine { .. } => "Online · sample",
            PlacementTarget::ActiveRun { .. } => "Building · sample",
            _ => return ExternalStatus::Unavailable,
        };
        ExternalStatus::Reported {
            label: label.into(),
        }
    }
    fn move_placement(
        &mut self,
        canvas: &CanvasId,
        id: &PlacementId,
        at: CanvasPoint,
        cx: &mut Context<Self>,
    ) {
        self.graph.move_placement(canvas, id, at).unwrap();
        cx.notify();
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            let opening = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let build = cx.new(|_| Build::sample());
                cx.new(|cx| {
                    let mut view = GraphCanvasView::new(build, window, cx);
                    view.set_chrome(
                        CanvasChrome {
                            focusable_nodes: true,
                            minimap: MinimapPresence::WhenClipped,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_camera_fit(
                        Some(CameraFit {
                            padding_px: 56.,
                            max_zoom: 1.2,
                        }),
                        cx,
                    );
                    view
                })
            });
            cx.spawn(async move |cx| {
                let (window, view) = opening.await.expect("open graph");
                cx.update(|cx| cx.activate(true));
                if std::env::args().any(|arg| arg == "--verify") {
                    use gpui_kit::test::TestWindowExt as _;
                    cx.update_window(window, |_, window, cx| {
                        for _ in 0..5 {
                            window.render_frame(cx);
                        }
                        assert_eq!(view.read(cx).node_bounds().len(), 2);
                        assert_eq!(view.read(cx).resolved_wires().len(), 1);
                        assert!(view.read(cx).unresolved_links().is_empty());
                        println!(
                            "Two nodes and one wire. GPUI Fast enabled = {}",
                            gpui_kit::GPUI_FAST
                        );
                    })
                    .unwrap();
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
