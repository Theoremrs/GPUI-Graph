//! cargo bench --locked -p gpui-graph --bench routing
use gpui_graph::{
    CanvasPoint, CanvasRect, EdgeRouting, PortSide, RoutingMetrics, WireEnd, WireRoute, route_wire,
};
use std::hint::black_box;
use std::time::Instant;

// A column of independent lanes, each with a machine, an intervening card and a run.
// Alternate blocked and clear lanes. Extra cards sit beyond the lanes.
fn scene(count: usize) -> Vec<CanvasRect> {
    let mut cards = vec![];
    for i in 0..count / 3 {
        let y = i as f32 * 240.;
        cards.extend([
            CanvasRect::new(0., y, 240., 96.),
            CanvasRect::new(320., y + if i % 2 == 0 { 0. } else { 116. }, 160., 80.),
            CanvasRect::new(560., y, 184., 56.),
        ]);
    }
    while cards.len() < count {
        cards.push(CanvasRect::new(1200., cards.len() as f32 * 100., 160., 80.));
    }
    cards
}

fn reroute(cards: &[CanvasRect], lane: usize, drag: f32) -> WireRoute {
    let i = 3 * lane;
    let source = cards[i];
    let mut target = cards[i + 2];
    target.y += drag;
    let others: Vec<_> = cards
        .iter()
        .enumerate()
        .filter_map(|(j, c)| (j != i && j != i + 2).then_some(*c))
        .collect();
    route_wire(
        WireEnd {
            point: CanvasPoint::new(source.right(), source.y + 48.),
            side: PortSide::Right,
        },
        WireEnd {
            point: CanvasPoint::new(target.x, target.y + 28.),
            side: PortSide::Left,
        },
        &[source, target],
        &others,
        EdgeRouting::Elbow,
        RoutingMetrics::default(),
    )
}

fn measure(mut f: impl FnMut(usize)) -> [f64; 3] {
    for i in 0..20 {
        f(i);
    }
    let mut samples = [0.; 201];
    for (i, elapsed) in samples.iter_mut().enumerate() {
        let start = Instant::now();
        f(i);
        *elapsed = start.elapsed().as_secs_f64() * 1e6;
    }
    samples.sort_by(f64::total_cmp);
    [samples[100], samples[190], samples[198]]
}

fn main() {
    println!("cards | wires | full sweep (us p50/p95/p99) | dragged wire (us p50/p95/p99)");
    for n in [15, 96, 97, 300, 999] {
        let cards = scene(n);
        let wires = n / 3;
        let drag = |i: usize| (i % 41) as f32 - 20.;
        // Geometry checks outside timing, including every distinct drag position.
        for lane in 0..wires {
            let route = reroute(&cards, lane, 0.);
            assert!(cards.iter().all(|card| !route.enters(card)));
        }
        for i in 0..41 {
            let route = reroute(&cards, 0, drag(i));
            let mut moved = cards.clone();
            moved[2].y += drag(i);
            assert!(moved.iter().all(|card| !route.enters(card)));
            assert_eq!(route.end().y, moved[2].y + 28.);
        }
        let sweep = measure(|_| {
            for lane in 0..wires {
                black_box(reroute(black_box(&cards), lane, 0.));
            }
        });
        let one = measure(|i| {
            black_box(reroute(black_box(&cards), 0, drag(i)));
        });
        println!("{n:5} | {wires:5} | {sweep:.2?} | {one:.2?}");
    }
}
