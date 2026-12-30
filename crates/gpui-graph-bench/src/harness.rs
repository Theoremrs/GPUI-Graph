//! Shared headless window setup and correctness assertions for canvas benchmarks.

use std::sync::Arc;

use gpui::BenchAppContext;
use gpui_graph::ViewportTransform;
use gpui_graph_canvas::{CanvasChrome, DragBy, GraphCanvasView, MinimapPresence};
use gpui_kit::assets::Assets;
use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, Entity, px, size};

use crate::host::{BenchEdgePresenter, BenchHost};
use crate::topologies::{TopologyKind, TopologyMeta, build_topology};

pub const WINDOW_WIDTH_PX: f32 = 1360.0;
pub const WINDOW_HEIGHT_PX: f32 = 860.0;

pub struct MountedCanvas {
    pub host: Entity<BenchHost>,
    pub view: Entity<GraphCanvasView<BenchHost>>,
    pub meta: TopologyMeta,
}

/// Initializes GPUI Kit, opens a 1360x860 headless Metal-backed window, mounts
/// [`GraphCanvasView`] inside [`gpui_kit::base::Root`], settles initial node measurement
/// frames (so glyph atlases and layout caches start warm), and validates wire resolution.
pub fn mount_canvas(
    kind: TopologyKind,
    initial_transform: ViewportTransform,
    cx: &mut BenchAppContext<'_, '_>,
) -> MountedCanvas {
    cx.set_asset_source(Assets);
    cx.update(gpui_kit::init);

    let (bench_host, meta) = build_topology(kind);
    let mut window = cx.add_empty_window();
    window.simulate_resize(size(px(WINDOW_WIDTH_PX), px(WINDOW_HEIGHT_PX)));

    let (host, view) = window.update(|window, cx| {
        let host = cx.new(|_| bench_host);
        let host_for_view = host.clone();
        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(host_for_view, window, cx);
            view.set_chrome(
                CanvasChrome {
                    floating_controls: true,
                    minimap: MinimapPresence::WhenClipped,
                    drag_by: DragBy::Header,
                    focusable_nodes: true,
                    recessed_surface: true,
                    ..Default::default()
                },
                cx,
            );
            view.register_edge_presenter(Arc::new(BenchEdgePresenter), cx);
            view.set_transform(initial_transform, cx);
            view
        });
        let root_canvas = canvas.clone();
        let _root = window.replace_root(cx, move |window, cx| Root::new(root_canvas, window, cx));
        (host, canvas)
    });

    // Settle initial viewport bounds and node measurements outside timing.
    for _ in 0..3 {
        cx.settle();
    }

    let mounted = MountedCanvas { host, view, meta };
    assert_canvas_invariants(&mounted, cx);
    mounted
}

/// Correctness assertions run outside timing before and after measurements.
///
/// Intentionally does NOT assert that every node is rendered or measured in every frame,
/// so the exact same benchmark source remains valid once viewport culling is added.
pub fn assert_canvas_invariants(mounted: &MountedCanvas, cx: &BenchAppContext<'_, '_>) {
    cx.read(|app| {
        let host = mounted.host.read(app);
        let view = mounted.view.read(app);

        assert_eq!(
            host.placement_count(),
            mounted.meta.expected_placements,
            "{}: placement count drifted",
            mounted.meta.kind
        );
        assert_eq!(
            host.connection_count(),
            mounted.meta.expected_connections,
            "{}: connection count drifted",
            mounted.meta.kind
        );

        let resolved = view.resolved_wires();
        let unresolved = view.unresolved_links();
        assert_eq!(
            resolved.len(),
            mounted.meta.expected_connections,
            "{}: resolved wire count must equal connection count",
            mounted.meta.kind
        );
        assert!(
            unresolved.is_empty(),
            "{}: unexpected unresolved links: {:?}",
            mounted.meta.kind,
            unresolved
        );

        if let Some(vp) = view.viewport_bounds() {
            let w = f32::from(vp.size.width);
            let h = f32::from(vp.size.height);
            assert!(
                (w - WINDOW_WIDTH_PX).abs() <= 2.0 && (h - WINDOW_HEIGHT_PX).abs() <= 2.0,
                "{}: unexpected viewport size {w}x{h}, expected {WINDOW_WIDTH_PX}x{WINDOW_HEIGHT_PX}",
                mounted.meta.kind
            );
        }
    });
}
