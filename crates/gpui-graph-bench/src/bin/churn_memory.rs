//! Reports live heap bytes across sustained node/wire churn on the real headless `GraphCanvasView`.
//!
//! Default checkpoints: 0, 1000, and 5000 churn steps on `fan_out`.
//!
//! Examples:
//!   cargo run --release -p gpui-graph-bench --bin churn-memory
//!   cargo run --release -p gpui-graph-bench --bin churn-memory -- --topology four_queues
//!   cargo run --release -p gpui-graph-bench --bin churn-memory -- --smoke

use std::io::Write as _;
use std::time::Duration;

use gpui::private::criterion::{Criterion, measurement::WallTime};
use gpui::{BenchAppContext, BenchMeasurement, CountingAllocator, bench_platform};
use gpui_graph::ViewportTransform;
use gpui_graph_bench::harness::{assert_canvas_invariants, mount_canvas};
use gpui_graph_bench::topologies::TopologyKind;

#[global_allocator]
static ALLOC: CountingAllocator<std::alloc::System> = CountingAllocator::new(std::alloc::System);

fn parse_args() -> (TopologyKind, Vec<usize>) {
    let mut topology = TopologyKind::FanOut;
    let mut checkpoints = vec![0usize, 1000, 5000];

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--smoke" => {
                checkpoints = vec![0, 10, 20];
            }
            "--topology" => {
                let value = args.next().expect("--topology requires a value");
                topology = TopologyKind::from_slug(&value).unwrap_or_else(|| {
                    panic!(
                        "unknown topology `{value}`; expected one of: fan_out, four_queues, dense, thousand"
                    )
                });
            }
            "--steps" => {
                let value = args
                    .next()
                    .expect("--steps requires comma-separated integers");
                checkpoints = value
                    .split(',')
                    .map(|part| {
                        part.trim()
                            .parse::<usize>()
                            .unwrap_or_else(|e| panic!("invalid step `{part}`: {e}"))
                    })
                    .collect();
                checkpoints.sort_unstable();
                checkpoints.dedup();
                if checkpoints.first().copied() != Some(0) {
                    checkpoints.insert(0, 0);
                }
            }
            "--help" | "-h" => {
                println!(
                    "Usage: churn-memory [--topology fan_out|four_queues|dense|thousand] [--steps 0,1000,5000] [--smoke]"
                );
                std::process::exit(0);
            }
            other => {
                panic!("unknown argument `{other}` (use --help)");
            }
        }
    }

    (topology, checkpoints)
}

fn main() {
    let (topology, checkpoints) = parse_args();
    let max_step = *checkpoints.last().unwrap_or(&0);

    let mut criterion = Criterion::default()
        .with_measurement(BenchMeasurement::new(WallTime))
        .without_plots()
        .warm_up_time(Duration::from_millis(1))
        .measurement_time(Duration::from_millis(1))
        .sample_size(10);

    criterion.bench_function("churn_memory_driver", |bencher| {
        let mut cx = BenchAppContext::new(
            bench_platform(
                Some(Box::new(gpui_platform::current_headless_renderer)),
                gpui_platform::bench_text_system(),
            ),
            Some("churn_memory"),
            bencher,
        );

        let mounted = mount_canvas(topology, ViewportTransform::new(0.0, 0.0, 1.0), &mut cx);
        cx.settle();
        assert_canvas_invariants(&mounted, &cx);

        let baseline =
            bench_metrics::allocation_stats().expect("CountingAllocator must be installed");
        let baseline_live = baseline.live_bytes();

        println!(
            "churn-memory topology={topology} placements={} connections={} checkpoints={checkpoints:?}",
            mounted.meta.expected_placements, mounted.meta.expected_connections
        );
        println!(
            "{:>8} | {:>14} | {:>14} | {:>14} | {:>14}",
            "steps", "live_bytes", "delta_live", "allocations", "alloc_bytes"
        );

        let report = |step: usize, stats: bench_metrics::AllocationStats| {
            let live = stats.live_bytes();
            let delta = live - baseline_live;
            println!(
                "{:>8} | {:>14} | {:>+14} | {:>14} | {:>14}",
                step, live, delta, stats.allocations, stats.allocated_bytes
            );
        };

        let mut next_checkpoint_idx = 0usize;
        if checkpoints.get(next_checkpoint_idx) == Some(&0) {
            report(0, baseline);
            next_checkpoint_idx += 1;
        }

        for step in 1..=max_step {
            cx.update(|app| {
                mounted.host.update(app, |host, cx| {
                    host.churn_one(cx);
                });
            });
            cx.settle();

            if checkpoints.get(next_checkpoint_idx) == Some(&step) {
                assert_canvas_invariants(&mounted, &cx);
                let stats = bench_metrics::allocation_stats()
                    .expect("CountingAllocator must be installed");
                report(step, stats);
                next_checkpoint_idx += 1;
            }
        }

        assert_canvas_invariants(&mounted, &cx);
        let completed = cx.read(|app| mounted.host.read(app).churn_steps());
        assert_eq!(completed, max_step as u64);

        cx.teardown();
        let _ = std::io::stdout().flush();
        std::process::exit(0);
    });
}
