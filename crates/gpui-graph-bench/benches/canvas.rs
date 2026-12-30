//! Production-shaped headless GPUI benchmarks for [`gpui_graph_canvas::GraphCanvasView`].
//!
//! Run smoke check (all 20 scenarios x topologies, 1 iteration each):
//!   cargo bench -p gpui-graph-bench --bench canvas -- --test
//!
//! Run a single group or topology:
//!   cargo bench -p gpui-graph-bench --bench canvas -- pan/topology/dense
//!   BENCH_MEASUREMENT=foreground-instructions cargo bench -p gpui-graph-bench --bench canvas -- pan

use gpui::BenchAppContext;
use gpui_graph::{CanvasPoint, ViewportTransform};
use gpui_graph_bench::harness::{assert_canvas_invariants, mount_canvas};
use gpui_graph_bench::topologies::TopologyKind;
use gpui_graph_canvas::GraphCanvasHost as _;

fn topologies() -> [TopologyKind; 4] {
    TopologyKind::ALL
}

/// 1. `pan`: each iteration pans the camera by a few pixels, oscillating back and forth.
#[gpui::bench(fps = 120, inputs = topologies(), input_name = "topology", group = "pan")]
fn pan(topology: &TopologyKind, cx: &mut BenchAppContext) {
    let mounted = mount_canvas(*topology, ViewportTransform::new(0.0, 0.0, 1.0), cx);
    let mut step = 0usize;
    cx.bench_renderer(mounted.view.clone(), |view, _window, cx| {
        let dir = if (step / 10).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };
        step = step.wrapping_add(1);
        view.pan_by(6.0 * dir, 3.0 * dir, cx);
    });
    cx.settle();
    assert_canvas_invariants(&mounted, cx);
}

/// 2. `zoom`: each iteration changes zoom slightly, oscillating across the 0.68 semantic
/// detail threshold (`FullDetail` <-> `CompactSummary`).
#[gpui::bench(fps = 120, inputs = topologies(), input_name = "topology", group = "zoom")]
fn zoom(topology: &TopologyKind, cx: &mut BenchAppContext) {
    // Starts at 0.74 (FullDetail), steps down 6x by 0.96 to ~0.58 (CompactSummary), then back up.
    let mounted = mount_canvas(*topology, ViewportTransform::new(0.0, 0.0, 0.74), cx);
    let mut step = 0usize;
    cx.bench_renderer(mounted.view.clone(), |view, _window, cx| {
        let factor = if (step / 6).is_multiple_of(2) {
            0.96_f32
        } else {
            1.0 / 0.96_f32
        };
        step = step.wrapping_add(1);
        view.zoom_by(factor, cx);
    });
    cx.settle();
    assert_canvas_invariants(&mounted, cx);
}

/// 3. `drag`: each iteration moves one connected card through a dense area via `move_placement`.
#[gpui::bench(fps = 120, inputs = topologies(), input_name = "topology", group = "drag")]
fn drag(topology: &TopologyKind, cx: &mut BenchAppContext) {
    let mounted = mount_canvas(*topology, ViewportTransform::new(0.0, 0.0, 1.0), cx);
    let canvas_id = cx.read(|app| mounted.host.read(app).canvas_id().clone());
    let drag_target = mounted.meta.drag_target.clone();
    let origin = mounted.meta.drag_origin;
    let (step_dx, step_dy) = mounted.meta.drag_step_delta;
    let mut step = 0usize;

    cx.bench_renderer(mounted.view.clone(), |view, _window, cx| {
        let phase = step % 20;
        let offset = if phase < 10 {
            (phase + 1) as f32
        } else {
            (20 - phase) as f32
        };
        step = step.wrapping_add(1);
        let next = CanvasPoint::new(
            (origin.x + step_dx * offset).max(8.0),
            (origin.y + step_dy * offset).max(8.0),
        );
        view.host().update(cx, |host, cx| {
            host.move_placement(&canvas_id, &drag_target, next, cx);
        });
    });
    cx.settle();
    assert_canvas_invariants(&mounted, cx);
}

/// 4. `idle`: each iteration notifies the view without changing any graph or camera state.
#[gpui::bench(fps = 120, inputs = topologies(), input_name = "topology", group = "idle")]
fn idle(topology: &TopologyKind, cx: &mut BenchAppContext) {
    let mounted = mount_canvas(*topology, ViewportTransform::new(0.0, 0.0, 1.0), cx);
    cx.bench_renderer(mounted.view.clone(), |_view, _window, cx| {
        cx.notify();
    });
    cx.settle();
    assert_canvas_invariants(&mounted, cx);
}

/// 5. `churn`: each iteration removes the first small node of a hub and appends a fresh one
/// with its connection, checking outside timing that counts stay exact and no links are unresolved.
#[gpui::bench(fps = 120, inputs = topologies(), input_name = "topology", group = "churn")]
fn churn(topology: &TopologyKind, cx: &mut BenchAppContext) {
    let mounted = mount_canvas(*topology, ViewportTransform::new(0.0, 0.0, 1.0), cx);
    cx.bench_renderer(mounted.view.clone(), |view, _window, cx| {
        view.host().update(cx, |host, cx| {
            host.churn_one(cx);
        });
    });
    cx.settle();
    assert_canvas_invariants(&mounted, cx);
    let steps = cx.read(|app| mounted.host.read(app).churn_steps());
    assert!(
        steps > 0,
        "{topology}: churn must execute at least one step"
    );
}

gpui::bench_group! {
    name = canvas_benches;
    config = gpui::private::criterion::Criterion::default().sample_size(20);
    targets = pan, zoom, drag, idle, churn
}
gpui::bench_main!(canvas_benches);
