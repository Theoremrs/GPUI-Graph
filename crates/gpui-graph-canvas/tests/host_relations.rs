//! Host-owned read-only relations on `GraphCanvasView` without execution edges.

use gpui_graph::{
    CanvasId, CanvasMode, CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionId,
    DependencyAvailability, EdgeRouting, GraphOwner, MeasuredNodeSize, ObjectId, OperationRegistry,
    PlacementId, PlacementTarget, PortKey, PortRef, Revision,
};
use gpui_graph_canvas::{
    CanvasPalette, EdgeDecoration, EdgeEmphasis, EdgeLabelPolicy, EdgePresentationStyle,
    GraphCanvasHost, GraphCanvasView, HostNodeRenderArgs, HostRelation,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, Window, div, px,
};

struct ReadOnlyHost {
    owner: GraphOwner,
    canvas: CanvasRecord,
    relations: Vec<HostRelation>,
}

impl ReadOnlyHost {
    fn new() -> Self {
        let owner =
            GraphOwner::new_in_memory(OperationRegistry::new(), DependencyAvailability::new());
        let p1 = PlacementId::new("commit:1111111");
        let p2 = PlacementId::new("commit:2222222");
        let p3 = PlacementId::new("pr:closed");
        let canvas = CanvasRecord {
            canvas_id: CanvasId::new("git-history"),
            title: "Git".into(),
            space_id: None,
            placements: vec![
                CanvasPlacement {
                    placement_id: p1.clone(),
                    target: PlacementTarget::Object {
                        object_id: ObjectId::new("commit:1111111"),
                    },
                    position: CanvasPoint::new(40.0, 120.0),
                },
                CanvasPlacement {
                    placement_id: p2.clone(),
                    target: PlacementTarget::Object {
                        object_id: ObjectId::new("commit:2222222"),
                    },
                    position: CanvasPoint::new(220.0, 120.0),
                },
                CanvasPlacement {
                    placement_id: p3.clone(),
                    target: PlacementTarget::Object {
                        object_id: ObjectId::new("pr:closed"),
                    },
                    position: CanvasPoint::new(220.0, 260.0),
                },
            ],
            connections: Vec::new(),
            context_mode: CanvasMode::History,
            revision: Revision(1),
            created_seq: 1,
            updated_seq: 1,
        };
        let mut host = Self {
            owner,
            canvas,
            relations: Vec::new(),
        };
        host.relations = vec![
            HostRelation {
                id: ConnectionId::new("parent:1111111->2222222"),
                from: PortRef::new(p1.clone(), PortKey::output("out")),
                to: PortRef::new(p2, PortKey::input("in")),
                corners: Vec::new(),
                style: EdgePresentationStyle {
                    stroke_color: gpui_kit::black(),
                    stroke_width_px: 1.25,
                    curvature: 0.4,
                    dashed: false,
                    badge_label: String::new(),
                },
                decoration: EdgeDecoration {
                    routing: EdgeRouting::Elbow,
                    emphasis: EdgeEmphasis::Normal,
                    label: EdgeLabelPolicy::Hidden,
                    icon: None,
                    arrow: false,
                },
                capped: false,
            },
            HostRelation {
                id: ConnectionId::new("evidence:1111111->closed"),
                from: PortRef::new(p1, PortKey::output("out")),
                to: PortRef::new(p3, PortKey::input("in")),
                corners: Vec::new(),
                style: EdgePresentationStyle {
                    stroke_color: gpui_kit::black(),
                    stroke_width_px: 1.25,
                    curvature: 0.4,
                    dashed: true,
                    badge_label: "closed".into(),
                },
                decoration: EdgeDecoration {
                    routing: EdgeRouting::Elbow,
                    emphasis: EdgeEmphasis::Active,
                    label: EdgeLabelPolicy::WhenRoom,
                    icon: None,
                    arrow: false,
                },
                capped: true,
            },
        ];
        host
    }
}

impl GraphCanvasHost for ReadOnlyHost {
    fn owner<'a>(&'a self, _: &'a App) -> &'a GraphOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas.canvas_id.clone())
    }

    fn display_canvas<'a>(&'a self, id: &CanvasId, _: &'a App) -> Option<&'a CanvasRecord> {
        (*id == self.canvas.canvas_id).then_some(&self.canvas)
    }

    fn host_relations(&self, id: &CanvasId, _: &App) -> Vec<HostRelation> {
        if *id == self.canvas.canvas_id {
            self.relations.clone()
        } else {
            Vec::new()
        }
    }

    fn is_draggable(&self, _: &PlacementId, _: &App) -> bool {
        false
    }

    fn node_size_hint(&self, _: &CanvasPlacement, _: &App) -> Option<MeasuredNodeSize> {
        Some(MeasuredNodeSize {
            width: 80.0,
            height: 60.0,
        })
    }

    fn move_placement(
        &mut self,
        _: &CanvasId,
        _: &PlacementId,
        _: CanvasPoint,
        _: &mut Context<Self>,
    ) {
    }

    fn render_host_node(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = CanvasPalette::of(cx);
        Some(
            div()
                .relative()
                .w(px(80.0))
                .h(px(60.0))
                .bg(palette.sheet)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(28.0))
                        .size(px(4.0))
                        .child(args.node.socket_anchor(PortKey::input("in"))),
                )
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .top(px(28.0))
                        .size(px(4.0))
                        .child(args.node.socket_anchor(PortKey::output("out"))),
                )
                .into_any_element(),
        )
    }
}

struct Shell {
    view: Entity<GraphCanvasView<ReadOnlyHost>>,
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

#[gpui_kit::test]
fn host_relations_render_without_execution_connections(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (view, visual) = cx.add_window_view(|window, cx| {
        let host = cx.new(|_| ReadOnlyHost::new());
        let view = cx.new(|cx| GraphCanvasView::new(host, window, cx));
        Shell { view }
    });

    visual.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });

    visual.read(|cx| {
        let canvas = view.read(cx).view.read(cx);
        let host = canvas.host().read(cx);
        assert!(
            host.canvas.connections.is_empty(),
            "zero execution connections"
        );
        assert_eq!(host.owner.dispatch_count(), 0, "zero dispatches");
        let wires = canvas.resolved_wires();
        assert_eq!(wires.len(), 2, "both host relations resolved");
        assert!(wires.iter().all(|w| w.ports_measured && !w.has_arrow()));
        let capped = wires
            .iter()
            .find(|w| w.connection_id.as_str() == "evidence:1111111->closed")
            .expect("evidence wire");
        assert!(capped.is_capped());
        let parent = wires
            .iter()
            .find(|w| w.connection_id.as_str() == "parent:1111111->2222222")
            .expect("parent wire");
        assert!(!parent.is_capped());
    });
}
