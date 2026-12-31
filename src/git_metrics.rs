//! Native GPUI Metal benchmark driver (`--bench-git <path>`) for §8, §10, and §11.
//!
//! Inspired by `src/film.rs`: opens an offscreen Metal-backed GPUI window hosting the real
//! integrated `FleetApp`, opens the local Git repository at `path`, drives real GPUI keyboard,
//! pointer, scroll, and camera inputs, and prints a machine-readable JSON summary to `stdout`
//! (with concise progress lines on `stderr`).
//!
//! Measures every §10 group and budget without fabricating observations:
//! - Cold first neighborhood (`<= 2000 ms` target) and full background history indexing
//! - Warm universal search: 100 queries after warm-up (`p95 <= 100 ms` target)
//! - Warm History stepping: 100 steps after warm-up (`p95 <= 50 ms` target)
//! - Steady pan at reading zoom: 600 frames after warm-up (`p95 <= 16.7 ms` 60 Hz target)
//! - Separate §10 groups: `background_dots`, `overview_markers`, `wires`, `text`,
//!   `illustrated_nodes`, `drawer_scrolling`, and `range_expansion`
//! - Mounted node counts, main-thread CPU time, process CPU time, wall time, and RSS / peak RSS.

mod layers;
mod stats;
mod sys;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use gpui_graph::ViewportTransform;
use gpui_graph_history::layout::project;
use gpui_graph_history::model::Snapshot;
use gpui_graph_history::navigation::Tab;
use gpui_graph_history::search::SearchOverallStatus;
use gpui_kit::component::ThemeMode;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, HeadlessAppContext, InputEvent as _,
    KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Point, ScrollDelta, ScrollEvent, Window,
    WindowBounds, WindowOptions, point, px, size,
};
use serde_json::{Map, Value, json};

use crate::app::{FleetApp, bind_keys};
use crate::fixture;
use crate::look::{ThinIcons, set_theme, typeface_is_installed};
use crate::settings;

use layers::{LayerKind, measure_layer};
use stats::{BudgetAssessment, GroupTiming, MetricsReport, MountStats, PhaseMemory};
use sys::{CpuInstant, EnvironmentInfo, MemorySample, memory_sample};

const SCHEMA_VERSION: &str = "gpui-graph.git-metrics.v1";

const BUDGET_COLD_NEIGHBORHOOD_MS: f64 = 2000.0;
const BUDGET_WARM_SEARCH_P95_MS: f64 = 100.0;
const BUDGET_WARM_HISTORY_P95_MS: f64 = 50.0;
const BUDGET_STEADY_PAN_FRAME_MS: f64 = 16.7;

const WARM_SEARCH_WARMUP: usize = 10;
const WARM_SEARCH_SAMPLES: usize = 100;
const WARM_HISTORY_WARMUP: usize = 10;
const WARM_HISTORY_SAMPLES: usize = 100;
const STEADY_PAN_WARMUP: usize = 30;
const STEADY_PAN_FRAMES: usize = 600;
const OVERVIEW_WARMUP: usize = 15;
const OVERVIEW_FRAMES: usize = 120;
const DRAWER_SCROLL_WARMUP: usize = 15;
const DRAWER_SCROLL_FRAMES: usize = 60;
const RANGE_EXPAND_WARMUP: usize = 3;
const RANGE_EXPAND_CYCLES: usize = 15;

/// Run the native GPUI Git benchmark suite against the real local repository at `path`,
/// printing a machine-readable JSON report to `stdout`.
pub fn run(path: &Path, viewport: (f32, f32), theme: ThemeMode) {
    let report = measure(path, viewport, theme).unwrap_or_else(|err| {
        eprintln!("bench-git: {err}");
        std::process::exit(1);
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report.to_json()).expect("metrics JSON serializes cleanly")
    );
}

struct ColdObservation {
    open_to_data_ms: f64,
    first_frame_render_ms: f64,
    wall_ms: f64,
    thread_cpu_ms: f64,
    process_cpu_ms: f64,
    commits_loaded: usize,
    mounted_nodes: usize,
    ticks: usize,
    first_frame_rendered: bool,
    memory: MemorySample,
}

fn require_complete_index(
    coverage: Option<&gpui_graph_history::local::IndexCoverage>,
    commits: usize,
) -> Result<(), String> {
    let Some(coverage) = coverage else {
        return Err("the background path index never started".into());
    };
    if commits == 0
        || !coverage.complete
        || coverage.canceled
        || coverage.indexed_commits != commits
        || coverage.total_commits != Some(commits)
    {
        return Err(format!(
            "incomplete benchmark snapshot ({commits} commits, path index {coverage:?})"
        ));
    }
    Ok(())
}

struct BenchStudio {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    app: Entity<FleetApp>,
    scale_factor: f32,
    ibm_plex_sans: bool,
}

impl BenchStudio {
    fn open(viewport: (f32, f32), theme: ThemeMode) -> Self {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(ThinIcons),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.allow_parking();
        let ibm_plex_sans = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            settings::init(None, cx);
            set_theme(theme, None, cx);
            typeface_is_installed(cx)
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Point::default(),
                size(px(viewport.0), px(viewport.1)),
            ))),
            focus: true,
            show: false,
            ..Default::default()
        };
        let fleet = fixture::fleet();
        let opening = cx.update(move |cx| {
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fleet, window, cx);
                    app.real_time = false;
                    app
                })
            })
        });
        let (window, app) = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open offscreen Metal benchmark window");

        let scale_factor = cx
            .update_window(window, |_, window, cx| {
                for _ in 0..2 {
                    window.render_frame(cx);
                }
                window.scale_factor()
            })
            .expect("render initial benchmark window");

        Self {
            cx,
            window,
            app,
            scale_factor,
            ibm_plex_sans,
        }
    }

    fn with_window<R>(
        &mut self,
        f: impl FnOnce(&Entity<FleetApp>, &mut Window, &mut App) -> R,
    ) -> R {
        let app = self.app.clone();
        self.cx
            .update_window(self.window, |_, window, cx| f(&app, window, cx))
            .expect("benchmark window stays open")
    }

    fn render(&mut self) {
        self.with_window(|_, window, cx| window.render_frame(cx));
    }

    fn pump_and_render(&mut self) {
        self.cx.run_until_parked();
        self.render();
    }
}

/// Execute all §10 measurement groups on the real integrated app and Metal headless renderer.
pub fn measure(
    path: &Path,
    viewport: (f32, f32),
    theme: ThemeMode,
) -> Result<MetricsReport, String> {
    if !path.exists() {
        return Err(format!(
            "repository path does not exist: {}",
            path.display()
        ));
    }

    let env = EnvironmentInfo::capture();
    let theme_name = match theme {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    }
    .to_string();

    let mut memory_phases: Vec<PhaseMemory> = Vec::new();
    let record_mem = |phases: &mut Vec<PhaseMemory>, phase: &str| -> MemorySample {
        let sample = memory_sample();
        phases.push(PhaseMemory {
            phase: phase.to_string(),
            sample,
        });
        sample
    };

    record_mem(&mut memory_phases, "startup");
    eprintln!(
        "bench-git: opening {} ({:.0}x{:.0}, {}, backend={}, profile={})",
        path.display(),
        viewport.0,
        viewport.1,
        theme_name,
        env.backend_feature,
        env.build_profile
    );

    let mut studio = BenchStudio::open(viewport, theme);
    record_mem(&mut memory_phases, "window_ready");

    let mut groups: Map<String, Value> = Map::new();
    let mut notes: Vec<String> = Vec::new();

    // 1. Cold open: step executor ticks so we stop and actually render the FIRST visible
    // neighborhood frame as soon as stage-1 data arrives, BEFORE background full-commit
    // loading or changed-path indexing runs (§8, §10).
    let t_open = Instant::now();
    let c_open = CpuInstant::now();

    let repo_buf = path.to_path_buf();
    studio.with_window(|app, window, cx| {
        app.update(cx, |app, cx| app.open_repository(repo_buf, window, cx));
    });

    let mut stage1_ticks = 0usize;
    let mut cold_obs: Option<ColdObservation> = None;
    loop {
        let ticked = studio.cx.background_executor().tick();
        stage1_ticks += 1;
        let ready = studio.cx.update(|cx| {
            let app = studio.app.read(cx);
            !app.git.loading && (app.git.source().is_some() || app.git.error.is_some())
        });
        if ready {
            let open_to_data_ms = t_open.elapsed().as_secs_f64() * 1000.0;
            let t_frame = Instant::now();
            studio.render();
            let first_frame_render_ms = t_frame.elapsed().as_secs_f64() * 1000.0;
            let c_now = CpuInstant::now();
            let (commits_loaded, mounted_nodes) = studio.cx.update(|cx| {
                let app = studio.app.read(cx);
                let count = app.git.source().map_or(0, |s| s.commits.len());
                (count, app.graph.mounted())
            });
            cold_obs = Some(ColdObservation {
                open_to_data_ms,
                first_frame_render_ms,
                wall_ms: t_open.elapsed().as_secs_f64() * 1000.0,
                thread_cpu_ms: c_now.thread_elapsed_since(c_open).as_secs_f64() * 1000.0,
                process_cpu_ms: c_now.process_elapsed_since(c_open).as_secs_f64() * 1000.0,
                commits_loaded,
                mounted_nodes,
                ticks: stage1_ticks,
                first_frame_rendered: true,
                memory: memory_sample(),
            });
            break;
        }
        if !ticked {
            studio.cx.run_until_parked();
            break;
        }
    }

    // Check immediately if opening failed before continuing background indexing.
    let initial_error = studio.cx.update(|cx| studio.app.read(cx).git.error.clone());
    if let Some(err) = initial_error {
        return Err(format!("failed to open {}: {err}", path.display()));
    }

    // Stage 2: continue stepping background tasks to observe full commit ancestry completion
    // separately from full background indexing (changed-path index) completion.
    // Headless Metal draws the window but has no OS frame callback. Deliver it
    // after recording the first frame so deferred repository work actually runs.
    studio.with_window(|_, window, cx| window.simulate_next_frame(cx));
    let initial_commits = cold_obs.as_ref().map_or(0, |c| c.commits_loaded);
    let mut full_commits_obs: Option<(f64, f64, f64, usize, usize, MemorySample)> = None;

    while studio.cx.background_executor().tick() {
        if full_commits_obs.is_none() {
            let expanded = studio.cx.update(|cx| {
                let app = studio.app.read(cx);
                app.git
                    .source()
                    .filter(|s| s.commits.len() > initial_commits)
                    .map(|s| (s.commits.len(), app.graph.mounted()))
            });
            if let Some((count, _)) = expanded {
                studio.render();
                let c_now = CpuInstant::now();
                let mounted = studio.cx.update(|cx| studio.app.read(cx).graph.mounted());
                full_commits_obs = Some((
                    t_open.elapsed().as_secs_f64() * 1000.0,
                    c_now.thread_elapsed_since(c_open).as_secs_f64() * 1000.0,
                    c_now.process_elapsed_since(c_open).as_secs_f64() * 1000.0,
                    count,
                    mounted,
                    memory_sample(),
                ));
            }
        }
    }
    studio.render();

    let c_full = CpuInstant::now();
    let full_wall_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    let full_thread_cpu_ms = c_full.thread_elapsed_since(c_open).as_secs_f64() * 1000.0;
    let full_process_cpu_ms = c_full.process_elapsed_since(c_open).as_secs_f64() * 1000.0;

    let (load_error, snapshot_arc, mounted_after_full, coverage, truncated) =
        studio.cx.update(|cx| {
            let app = studio.app.read(cx);
            let source_id = app.git.location.source.clone();
            (
                app.git.error.clone(),
                app.git.source_arc(&source_id),
                app.graph.mounted(),
                app.git.path_coverage(&source_id).cloned(),
                app.git.has_more_commits(&source_id),
            )
        });
    if let Some(err) = load_error {
        return Err(format!("failed to open {}: {err}", path.display()));
    }
    let snapshot = snapshot_arc.ok_or_else(|| {
        format!(
            "repository {} did not produce an active Git snapshot",
            path.display()
        )
    })?;

    require_complete_index(coverage.as_ref(), snapshot.commits.len())?;
    if truncated {
        return Err("the benchmark ended before the entire commit history loaded".into());
    }
    let cold_obs = cold_obs.ok_or("the first neighborhood was never rendered")?;

    memory_phases.push(PhaseMemory {
        phase: "cold_neighborhood".into(),
        sample: cold_obs.memory,
    });
    if let Some((fc_wall, fc_cpu, fc_proc, fc_commits, fc_mounted, fc_mem)) = full_commits_obs {
        memory_phases.push(PhaseMemory {
            phase: "cold_full_commits".into(),
            sample: fc_mem,
        });
        groups.insert(
            "cold_full_commits".into(),
            json!({
                "mode": "integrated_app",
                "wall_ms": round3(fc_wall),
                "cpu_ms": round3(fc_cpu),
                "process_cpu_ms": round3(fc_proc),
                "commits_indexed": fc_commits,
                "mounted_nodes": fc_mounted,
            }),
        );
    }
    record_mem(&mut memory_phases, "cold_full_index");

    eprintln!(
        "  cold_neighborhood: {:.1} ms (data={:.1} ms + render={:.1} ms, {} commits, {} mounted); full_index: {:.1} ms ({} commits)",
        cold_obs.wall_ms,
        cold_obs.open_to_data_ms,
        cold_obs.first_frame_render_ms,
        cold_obs.commits_loaded,
        cold_obs.mounted_nodes,
        full_wall_ms,
        snapshot.commits.len(),
    );

    groups.insert(
        "cold_neighborhood".into(),
        json!({
            "mode": "integrated_app",
            "first_frame_rendered": cold_obs.first_frame_rendered,
            "open_to_data_ms": round3(cold_obs.open_to_data_ms),
            "first_frame_render_ms": round3(cold_obs.first_frame_render_ms),
            "wall_ms": round3(cold_obs.wall_ms),
            "cpu_ms": round3(cold_obs.thread_cpu_ms),
            "process_cpu_ms": round3(cold_obs.process_cpu_ms),
            "commits_loaded": cold_obs.commits_loaded,
            "mounted_nodes": cold_obs.mounted_nodes,
            "executor_ticks": cold_obs.ticks,
            "rss_bytes": cold_obs.memory.rss_bytes,
            "peak_rss_bytes": cold_obs.memory.peak_rss_bytes,
        }),
    );
    groups.insert(
        "cold_full_index".into(),
        json!({
            "mode": "integrated_app",
            "wall_ms": round3(full_wall_ms),
            "cpu_ms": round3(full_thread_cpu_ms),
            "process_cpu_ms": round3(full_process_cpu_ms),
            "commits_indexed": snapshot.commits.len(),
            "mounted_nodes": mounted_after_full,
        }),
    );

    // 2. Warm universal search (100 queries after warm-up via real GPUI Cmd-K + text input).
    let queries = build_real_queries(&snapshot, WARM_SEARCH_WARMUP + WARM_SEARCH_SAMPLES);
    let (search_timing, search_json) = measure_warm_search(&mut studio, &queries);
    record_mem(&mut memory_phases, "warm_search");
    eprintln!(
        "  warm_search ({WARM_SEARCH_SAMPLES}): wall p50={:.2} ms p95={:.2} ms | cpu p50={:.2} ms p95={:.2} ms",
        search_timing.wall.p50_ms,
        search_timing.wall.p95_ms,
        search_timing.cpu.p50_ms,
        search_timing.cpu.p95_ms
    );
    groups.insert("warm_search".into(), search_json);

    // 3. Warm History stepping (100 steps after warm-up via real GPUI up/down keys).
    let (history_timing, history_json) = measure_warm_history(&mut studio);
    record_mem(&mut memory_phases, "warm_history");
    eprintln!(
        "  warm_history ({WARM_HISTORY_SAMPLES}): wall p50={:.2} ms p95={:.2} ms | cpu p50={:.2} ms p95={:.2} ms",
        history_timing.wall.p50_ms,
        history_timing.wall.p95_ms,
        history_timing.cpu.p50_ms,
        history_timing.cpu.p95_ms
    );
    groups.insert("warm_history".into(), history_json);

    // 4. Steady pan (600 frames after warm-up at reading zoom on the real integrated graph).
    let (pan_timing, pan_json) = measure_steady_pan(&mut studio)?;
    record_mem(&mut memory_phases, "steady_pan");
    eprintln!(
        "  steady_pan ({STEADY_PAN_FRAMES}): wall p50={:.2} ms p95={:.2} ms | cpu p50={:.2} ms p95={:.2} ms",
        pan_timing.wall.p50_ms,
        pan_timing.wall.p95_ms,
        pan_timing.cpu.p50_ms,
        pan_timing.cpu.p95_ms
    );
    groups.insert("steady_pan".into(), pan_json);

    // 5. Integrated overview zoom frames + isolated overview marker layer (§10).
    let (_, overview_integrated_json) = measure_integrated_overview(&mut studio)?;
    let (_, overview_layer_json) = measure_layer(LayerKind::OverviewMarkers, viewport, theme);
    groups.insert(
        "overview_markers".into(),
        json!({
            "integrated_app": overview_integrated_json,
            "isolated_layer": overview_layer_json,
        }),
    );

    // 6. Integrated drawer scrolling (History & Details via real GPUI wheel events).
    let drawer_json = measure_drawer_scrolling(&mut studio);
    groups.insert("drawer_scrolling".into(), drawer_json);

    // 7. Integrated folded range expansion & collapse.
    let range_json = measure_range_expansion(&mut studio, &snapshot, &mut notes);
    groups.insert("range_expansion".into(), range_json);
    record_mem(&mut memory_phases, "integrated_complete");

    // 8. Isolated §10 Metal rendering layers for attribution (background_dots, wires, text, illustrated_nodes).
    for kind in [
        LayerKind::BackgroundDots,
        LayerKind::Wires,
        LayerKind::Text,
        LayerKind::IllustratedNodes,
    ] {
        let (layer_timing, layer_json) = measure_layer(kind, viewport, theme);
        eprintln!(
            "  layer {:<18}: wall p50={:.2} ms p95={:.2} ms | cpu p50={:.2} ms p95={:.2} ms",
            kind.name(),
            layer_timing.wall.p50_ms,
            layer_timing.wall.p95_ms,
            layer_timing.cpu.p50_ms,
            layer_timing.cpu.p95_ms
        );
        groups.insert(kind.name().into(), layer_json);
    }

    let final_mem = record_mem(&mut memory_phases, "complete");

    let budgets = vec![
        BudgetAssessment::new(
            "cold_neighborhood_ms",
            BUDGET_COLD_NEIGHBORHOOD_MS,
            cold_obs.wall_ms,
        ),
        BudgetAssessment::new(
            "warm_search_p95_ms",
            BUDGET_WARM_SEARCH_P95_MS,
            search_timing.wall.p95_ms,
        ),
        BudgetAssessment::new(
            "warm_history_p95_ms",
            BUDGET_WARM_HISTORY_P95_MS,
            history_timing.wall.p95_ms,
        ),
        BudgetAssessment::new(
            "steady_pan_p95_ms",
            BUDGET_STEADY_PAN_FRAME_MS,
            pan_timing.wall.p95_ms,
        ),
    ];

    Ok(MetricsReport {
        schema: SCHEMA_VERSION,
        env,
        repo_path: path.display().to_string(),
        repo_tip_oid: snapshot.tip.clone(),
        total_commits_loaded: cold_obs.commits_loaded,
        total_commits_indexed: snapshot.commits.len(),
        window_size: [viewport.0, viewport.1],
        scale_factor: studio.scale_factor,
        theme: theme_name,
        ibm_plex_sans: studio.ibm_plex_sans,
        groups,
        budgets,
        memory_phases,
        peak_rss_bytes: final_mem.peak_rss_bytes,
        notes,
    })
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Build deterministic, realistic search queries directly from the loaded repository's commits & refs.
fn build_real_queries(snapshot: &Snapshot, total: usize) -> Vec<String> {
    let mut pool: Vec<String> = Vec::new();
    let commit_count = snapshot.commits.len();
    if commit_count > 0 {
        let stride = (commit_count / 60).max(1);
        for idx in (0..commit_count).step_by(stride).take(60) {
            let commit = &snapshot.commits[idx];
            if commit.oid.len() >= 7 {
                pool.push(commit.oid[..7].to_string());
            }
            if let Some(word) = commit
                .git_subject
                .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                .find(|w| w.len() >= 5)
            {
                pool.push(word.to_string());
            }
            if !commit.author_display.is_empty()
                && let Some(first) = commit.author_display.split_whitespace().next()
                && first.len() >= 3
            {
                pool.push(first.to_string());
            }
        }
    }
    for r in snapshot.refs.iter().take(12) {
        let short = r.short_name();
        if !short.is_empty() {
            pool.push(short.to_string());
        }
    }
    if commit_count > 0 && snapshot.tip.len() >= 7 {
        pool.push(format!("type:commit {}", &snapshot.tip[..7]));
    }
    if pool.is_empty() {
        pool.push("main".to_string());
    }
    (0..total).map(|i| pool[i % pool.len()].clone()).collect()
}

fn dispatch_single_key(window: &mut Window, key_name: &str, cx: &mut App) {
    let key = Keystroke::parse_with_os(key_name, cx.platform_info().os)
        .unwrap_or_else(|e| panic!("invalid keystroke {key_name}: {e}"));
    window.dispatch_event(
        KeyDownEvent {
            keystroke: key.clone(),
            is_held: false,
            prefer_character_input: false,
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(KeyUpEvent { keystroke: key }.to_platform_input(), cx);
}

fn dispatch_single_char(window: &mut Window, ch: char, cx: &mut App) {
    let text = ch.to_string();
    let mut key = Keystroke::parse_with_os(&text, cx.platform_info().os)
        .unwrap_or_else(|e| panic!("invalid character keystroke {ch:?}: {e}"));
    key.key_char = Some(text);
    window.dispatch_keystroke(key, cx);
}

fn measure_warm_search(studio: &mut BenchStudio, queries: &[String]) -> (GroupTiming, Value) {
    // Open universal search via real Cmd-K shortcut.
    studio.with_window(|_, window, cx| {
        window.press("cmd-k", cx);
    });
    studio.pump_and_render();

    let run_keystroke = |studio: &mut BenchStudio, query: &str| -> (f64, f64, f64, usize) {
        // Clear existing query and type the prefix (all but the final character) outside timing
        // using real keystrokes without per-character Metal re-renders, then settle the prefix.
        let mut chars = query.chars();
        let last_char = chars.next_back().unwrap_or('a');
        let prefix: String = chars.collect();

        studio.with_window(|_, window, cx| {
            dispatch_single_key(window, "cmd-a", cx);
            dispatch_single_key(window, "backspace", cx);
            for ch in prefix.chars() {
                dispatch_single_char(window, ch, cx);
            }
            window.render_frame(cx);
        });
        while studio.cx.background_executor().tick() {
            let indexing = studio.cx.update(|cx| {
                matches!(
                    studio.app.read(cx).palette.status(),
                    SearchOverallStatus::Indexing { .. }
                )
            });
            if !indexing {
                break;
            }
        }
        studio.cx.run_until_parked();

        // Time ONE real warm search keystroke -> first relevant row rendered on Metal (§10).
        let t0 = Instant::now();
        let c0 = CpuInstant::now();
        studio.with_window(|_, window, cx| {
            dispatch_single_char(window, last_char, cx);
        });
        let mut saw_search_tick = false;
        while studio.cx.background_executor().tick() {
            let done = studio.cx.update(|cx| {
                let p = &studio.app.read(cx).palette;
                let status = p.status();
                if matches!(status, SearchOverallStatus::Indexing { .. }) {
                    saw_search_tick = true;
                    false
                } else {
                    saw_search_tick && p.query(cx) == query
                }
            });
            if done {
                break;
            }
        }
        studio.render();
        let c1 = CpuInstant::now();
        let dt = t0.elapsed();

        let hits = studio
            .cx
            .update(|cx| studio.app.read(cx).palette.hit_keys().len());
        (
            dt.as_secs_f64() * 1000.0,
            c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0,
            c1.process_elapsed_since(c0).as_secs_f64() * 1000.0,
            hits,
        )
    };

    for q in queries.iter().take(WARM_SEARCH_WARMUP) {
        let _ = run_keystroke(studio, q);
    }

    let mut wall_ms = Vec::with_capacity(WARM_SEARCH_SAMPLES);
    let mut thread_cpu_ms = Vec::with_capacity(WARM_SEARCH_SAMPLES);
    let mut process_cpu_ms = Vec::with_capacity(WARM_SEARCH_SAMPLES);
    let mut non_empty = 0usize;

    for q in queries
        .iter()
        .skip(WARM_SEARCH_WARMUP)
        .take(WARM_SEARCH_SAMPLES)
    {
        let (w, tc, pc, hits) = run_keystroke(studio, q);
        wall_ms.push(w);
        thread_cpu_ms.push(tc);
        process_cpu_ms.push(pc);
        if hits > 0 {
            non_empty += 1;
        }
    }

    // Dismiss search cleanly via real Escape.
    studio.with_window(|_, window, cx| {
        window.press("escape", cx);
    });
    studio.cx.run_until_parked();

    let timing = GroupTiming::from_samples(&wall_ms, &thread_cpu_ms, &process_cpu_ms);
    let summary = json!({
        "mode": "integrated_app",
        "measurement": "single_keystroke_to_first_row",
        "warmup_queries": WARM_SEARCH_WARMUP,
        "measured_queries": wall_ms.len(),
        "non_empty_results": non_empty,
        "budget_p95_ms": BUDGET_WARM_SEARCH_P95_MS,
        "budget_met": timing.wall.p95_ms <= BUDGET_WARM_SEARCH_P95_MS,
        "timing": timing.to_json(),
    });
    (timing, summary)
}

fn measure_warm_history(studio: &mut BenchStudio) -> (GroupTiming, Value) {
    // Ensure History tab is active and settled.
    studio.with_window(|app, window, cx| {
        app.update(cx, |app, cx| app.git_tab(Tab::History, window, cx));
        window.render_frame(cx);
    });
    studio.cx.run_until_parked();
    let row_count = studio
        .cx
        .update(|cx| studio.app.read(cx).graph.rows().len());
    let span = row_count.saturating_sub(1).clamp(1, 25);

    let step_key = |idx: usize| -> &'static str {
        if (idx / span).is_multiple_of(2) {
            "up"
        } else {
            "down"
        }
    };

    for i in 0..WARM_HISTORY_WARMUP {
        let key = step_key(i);
        studio.with_window(|_, window, cx| {
            dispatch_single_key(window, key, cx);
            window.render_frame(cx);
        });
    }

    let mut wall_ms = Vec::with_capacity(WARM_HISTORY_SAMPLES);
    let mut thread_cpu_ms = Vec::with_capacity(WARM_HISTORY_SAMPLES);
    let mut process_cpu_ms = Vec::with_capacity(WARM_HISTORY_SAMPLES);
    let mut mounts = Vec::with_capacity(WARM_HISTORY_SAMPLES);
    let mut selection_changes = 0usize;

    for i in 0..WARM_HISTORY_SAMPLES {
        let key = step_key(WARM_HISTORY_WARMUP + i);
        let before_key = studio
            .cx
            .update(|cx| studio.app.read(cx).git.location.key.clone());

        // Time ONE real History step keystroke -> matching highlight rendered on Metal (§10).
        // Asynchronous background diff loads are drained outside this timed highlight window.
        let t0 = Instant::now();
        let c0 = CpuInstant::now();
        studio.with_window(|_, window, cx| {
            dispatch_single_key(window, key, cx);
            window.render_frame(cx);
        });
        let c1 = CpuInstant::now();
        let dt = t0.elapsed();

        let (after_key, mounted) = studio.cx.update(|cx| {
            let app = studio.app.read(cx);
            (app.git.location.key.clone(), app.graph.mounted())
        });
        if after_key != before_key {
            selection_changes += 1;
        }
        wall_ms.push(dt.as_secs_f64() * 1000.0);
        thread_cpu_ms.push(c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0);
        process_cpu_ms.push(c1.process_elapsed_since(c0).as_secs_f64() * 1000.0);
        mounts.push(mounted);
    }
    studio.cx.run_until_parked();

    let timing = GroupTiming::from_samples(&wall_ms, &thread_cpu_ms, &process_cpu_ms);
    let mount_stats = MountStats::from_counts(&mounts);
    let summary = json!({
        "mode": "integrated_app",
        "measurement": "keystroke_to_matching_highlight",
        "warmup_steps": WARM_HISTORY_WARMUP,
        "measured_steps": wall_ms.len(),
        "total_rows": row_count,
        "selection_changes": selection_changes,
        "mounted_nodes": mount_stats.to_json(),
        "budget_p95_ms": BUDGET_WARM_HISTORY_P95_MS,
        "budget_met": timing.wall.p95_ms <= BUDGET_WARM_HISTORY_P95_MS,
        "timing": timing.to_json(),
    });
    (timing, summary)
}

/// Zoom around the canvas center, just like the toolbar. Reusing a pan offset
/// at a new scale can put a long history thousands of pixels outside the frame.
fn zoom_for_measurement(studio: &mut BenchStudio, zoom: f32) {
    studio.with_window(|app, window, cx| {
        app.update(cx, |app, cx| {
            let current = app.graph.camera(cx);
            app.graph.zoom(zoom / current.zoom, cx);
        });
        window.render_frame(cx);
    });
}

fn pan_frame(studio: &mut BenchStudio, dx: f32) {
    studio.with_window(|app, window, cx| {
        let canvas = app.read(cx).graph.canvas_view().clone();
        canvas.update(cx, |view, cx| view.pan_by(dx, 0.0, cx));
        window.render_frame(cx);
    });
}

fn require_drawn_nodes(group: &str, counts: &[usize]) -> Result<(), String> {
    if counts.is_empty() || counts.iter().all(|&n| n == 0) {
        return Err(format!(
            "{group} drew no Git nodes, refusing to time an empty viewport"
        ));
    }
    Ok(())
}

fn measure_steady_pan(studio: &mut BenchStudio) -> Result<(GroupTiming, Value), String> {
    zoom_for_measurement(studio, 1.0);

    for i in 0..STEADY_PAN_WARMUP {
        let dir = if (i / 15).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };
        pan_frame(studio, 18.0 * dir);
    }

    let mut wall_ms = Vec::with_capacity(STEADY_PAN_FRAMES);
    let mut thread_cpu_ms = Vec::with_capacity(STEADY_PAN_FRAMES);
    let mut process_cpu_ms = Vec::with_capacity(STEADY_PAN_FRAMES);
    let mut mounts = Vec::with_capacity(STEADY_PAN_FRAMES);
    let mut nodes_drawn = Vec::with_capacity(STEADY_PAN_FRAMES);
    let mut routes_found = Vec::with_capacity(STEADY_PAN_FRAMES);
    let mut over_budget = 0usize;

    for i in 0..STEADY_PAN_FRAMES {
        let dir = if (i / 60).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };

        let t0 = Instant::now();
        let c0 = CpuInstant::now();
        pan_frame(studio, 14.0 * dir);
        let c1 = CpuInstant::now();
        let w = t0.elapsed().as_secs_f64() * 1000.0;

        if w > BUDGET_STEADY_PAN_FRAME_MS {
            over_budget += 1;
        }
        wall_ms.push(w);
        thread_cpu_ms.push(c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0);
        process_cpu_ms.push(c1.process_elapsed_since(c0).as_secs_f64() * 1000.0);
        let (mounted, work) = studio.cx.update(|cx| {
            let app = studio.app.read(cx);
            (
                app.graph.mounted(),
                app.graph.canvas_view().read(cx).last_frame_work(),
            )
        });
        mounts.push(mounted);
        nodes_drawn.push(work.nodes_drawn);
        routes_found.push(work.routes_found);
    }

    let timing = GroupTiming::from_samples(&wall_ms, &thread_cpu_ms, &process_cpu_ms);
    require_drawn_nodes("steady pan", &nodes_drawn)?;
    let mount_stats = MountStats::from_counts(&mounts);
    let summary = json!({
        "mode": "integrated_app",
        "zoom": 1.0,
        "warmup_frames": STEADY_PAN_WARMUP,
        "measured_frames": wall_ms.len(),
        "frames_over_budget": over_budget,
        "budget_p95_ms": BUDGET_STEADY_PAN_FRAME_MS,
        "budget_met": timing.wall.p95_ms <= BUDGET_STEADY_PAN_FRAME_MS,
        "mounted_nodes": mount_stats.to_json(),
        "nodes_drawn": MountStats::from_counts(&nodes_drawn).to_json(),
        "routes_found": MountStats::from_counts(&routes_found).to_json(),
        "timing": timing.to_json(),
    });
    Ok((timing, summary))
}

fn measure_integrated_overview(studio: &mut BenchStudio) -> Result<(GroupTiming, Value), String> {
    let base = studio.cx.update(|cx| studio.app.read(cx).graph.camera(cx));
    let overview_zoom = 0.28_f32;
    zoom_for_measurement(studio, overview_zoom);

    for i in 0..OVERVIEW_WARMUP {
        let dir = if (i / 8).is_multiple_of(2) { 1.0 } else { -1.0 };
        pan_frame(studio, 12.0 * dir);
    }

    let mut wall_ms = Vec::with_capacity(OVERVIEW_FRAMES);
    let mut thread_cpu_ms = Vec::with_capacity(OVERVIEW_FRAMES);
    let mut process_cpu_ms = Vec::with_capacity(OVERVIEW_FRAMES);
    let mut mounts = Vec::with_capacity(OVERVIEW_FRAMES);
    let mut nodes_drawn = Vec::with_capacity(OVERVIEW_FRAMES);

    for i in 0..OVERVIEW_FRAMES {
        let dir = if (i / 30).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };

        let t0 = Instant::now();
        let c0 = CpuInstant::now();
        pan_frame(studio, 10.0 * dir);
        let c1 = CpuInstant::now();
        wall_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        thread_cpu_ms.push(c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0);
        process_cpu_ms.push(c1.process_elapsed_since(c0).as_secs_f64() * 1000.0);
        studio.cx.update(|cx| {
            let graph = &studio.app.read(cx).graph;
            mounts.push(graph.mounted());
            nodes_drawn.push(graph.canvas_view().read(cx).last_frame_work().nodes_drawn);
        });
    }

    require_drawn_nodes("overview", &nodes_drawn)?;
    // Restore reading zoom for subsequent groups.
    studio.with_window(|app, window, cx| {
        app.update(cx, |app, cx| {
            app.graph.restore(base, cx);
        });
        window.render_frame(cx);
    });

    let timing = GroupTiming::from_samples(&wall_ms, &thread_cpu_ms, &process_cpu_ms);
    let summary = json!({
        "mode": "integrated_app",
        "zoom": overview_zoom,
        "warmup_frames": OVERVIEW_WARMUP,
        "measured_frames": wall_ms.len(),
        "mounted_nodes": MountStats::from_counts(&mounts).to_json(),
        "nodes_drawn": MountStats::from_counts(&nodes_drawn).to_json(),
        "timing": timing.to_json(),
    });
    Ok((timing, summary))
}

fn measure_drawer_scrolling(studio: &mut BenchStudio) -> Value {
    let measure_tab = |studio: &mut BenchStudio, tab: Tab, target_id: &'static str| -> Value {
        studio.with_window(|app, window, cx| {
            app.update(cx, |app, cx| app.git_tab(tab, window, cx));
            window.render_frame(cx);
        });
        studio.pump_and_render();

        let resolved = studio.with_window(|_, window, _| {
            window
                .try_find(target_id)
                .map(|snap| (target_id, snap.bounds().center()))
                .or_else(|| {
                    window
                        .try_find("git-drawer")
                        .map(|snap| ("git-drawer", snap.bounds().center()))
                })
        });
        let Some((scroll_target, center)) = resolved else {
            return json!({
                "mode": "integrated_app",
                "target": target_id,
                "measured_frames": 0,
                "available": false,
            });
        };

        let dispatch_wheel = |window: &mut Window, dy: f32, cx: &mut App| {
            window.dispatch_event(
                ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        };

        for i in 0..DRAWER_SCROLL_WARMUP {
            let dy = if i % 2 == 0 { -48.0 } else { 48.0 };
            studio.with_window(|_, window, cx| {
                dispatch_wheel(window, dy, cx);
                window.render_frame(cx);
            });
        }

        let mut wall_ms = Vec::with_capacity(DRAWER_SCROLL_FRAMES);
        let mut thread_cpu_ms = Vec::with_capacity(DRAWER_SCROLL_FRAMES);
        let mut process_cpu_ms = Vec::with_capacity(DRAWER_SCROLL_FRAMES);
        for i in 0..DRAWER_SCROLL_FRAMES {
            let dy = if (i / 15).is_multiple_of(2) {
                -64.0
            } else {
                64.0
            };
            let t0 = Instant::now();
            let c0 = CpuInstant::now();
            studio.with_window(|_, window, cx| {
                dispatch_wheel(window, dy, cx);
                window.render_frame(cx);
            });
            let c1 = CpuInstant::now();
            wall_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            thread_cpu_ms.push(c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0);
            process_cpu_ms.push(c1.process_elapsed_since(c0).as_secs_f64() * 1000.0);
        }

        let timing = GroupTiming::from_samples(&wall_ms, &thread_cpu_ms, &process_cpu_ms);
        json!({
            "mode": "integrated_app",
            "target": scroll_target,
            "available": true,
            "warmup_frames": DRAWER_SCROLL_WARMUP,
            "measured_frames": wall_ms.len(),
            "timing": timing.to_json(),
        })
    };

    let history = measure_tab(studio, Tab::History, "git-history-scroll");
    let details = measure_tab(studio, Tab::Details, "git-details-scroll");
    json!({
        "history": history,
        "details": details,
    })
}

fn measure_range_expansion(
    studio: &mut BenchStudio,
    snapshot: &Arc<Snapshot>,
    notes: &mut Vec<String>,
) -> Value {
    let loc = studio
        .cx
        .update(|cx| studio.app.read(cx).git.location.clone());
    let projected = project(snapshot, &loc);
    let candidate = projected
        .ranges
        .iter()
        .find(|r| !r.expanded && r.members.len() <= 64)
        .or_else(|| projected.ranges.iter().find(|r| !r.expanded));

    let Some(range) = candidate else {
        notes.push(
            "range_expansion: active repository had no collapsed linear ranges (>= 8 consecutive non-anchor commits)".into(),
        );
        return json!({
            "mode": "integrated_app",
            "ranges_found": 0,
            "measured_cycles": 0,
        });
    };

    let range_id = range.id.clone();
    let member_count = range.members.len();
    // Center the folded node before counting expansion work. Otherwise the
    // selected commit can be thousands of columns from the materialized range.
    if let Some(range_node) = projected.node(&range_id) {
        let rect = range_node.rect;
        studio.with_window(|app, window, cx| {
            app.update(cx, |app, cx| {
                let view = app
                    .graph
                    .canvas_view()
                    .read(cx)
                    .viewport_bounds()
                    .expect("rendered Git canvas");
                let tx = (f32::from(view.size.width) - rect.width) / 2.0 - rect.x;
                let ty = (f32::from(view.size.height) - rect.height) / 2.0 - rect.y;
                app.graph.restore(ViewportTransform::new(tx, ty, 1.0), cx);
            });
            window.render_frame(cx);
        });
    }

    let toggle_range = |studio: &mut BenchStudio, expand: bool| -> (f64, f64, f64, usize) {
        let snap_arc = Arc::clone(snapshot);
        let id = range_id.clone();
        let t0 = Instant::now();
        let c0 = CpuInstant::now();
        studio.with_window(|app, window, cx| {
            app.update(cx, |app, cx| {
                if expand {
                    app.git.location.expanded_ranges.insert(id);
                } else {
                    app.git.location.expanded_ranges.remove(&id);
                }
                let next_loc = app.git.location.clone();
                app.graph.sync(snap_arc, &next_loc, false, window, cx);
                cx.notify();
            });
            window.render_frame(cx);
        });
        let c1 = CpuInstant::now();
        let mounted = studio.cx.update(|cx| studio.app.read(cx).graph.mounted());
        (
            t0.elapsed().as_secs_f64() * 1000.0,
            c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0,
            c1.process_elapsed_since(c0).as_secs_f64() * 1000.0,
            mounted,
        )
    };

    let visible = |studio: &mut BenchStudio, keys: &[String]| {
        studio.cx.update(|cx| {
            keys.iter()
                .any(|key| studio.app.read(cx).graph.has_visible_node(key, cx))
        })
    };
    if !visible(studio, std::slice::from_ref(&range_id)) {
        notes.push("range_expansion: could not materialize folded range".into());
        return json!({"measured_cycles": 0});
    }
    for _ in 0..RANGE_EXPAND_WARMUP {
        let _ = toggle_range(studio, true);
        let materialized = visible(studio, &range.members);
        let _ = toggle_range(studio, false);
        if !materialized {
            notes.push("range_expansion: no member was mounted after expansion".into());
            return json!({"measured_cycles": 0});
        }
    }

    let mut expand_wall = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut expand_cpu = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut expand_proc = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut collapse_wall = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut collapse_cpu = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut collapse_proc = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut mounted_collapsed = Vec::with_capacity(RANGE_EXPAND_CYCLES);
    let mut mounted_expanded = Vec::with_capacity(RANGE_EXPAND_CYCLES);

    for _ in 0..RANGE_EXPAND_CYCLES {
        let (ew, ec, ep, em) = toggle_range(studio, true);
        expand_wall.push(ew);
        expand_cpu.push(ec);
        expand_proc.push(ep);
        mounted_expanded.push(em);

        let (cw, cc, cp, cm) = toggle_range(studio, false);
        collapse_wall.push(cw);
        collapse_cpu.push(cc);
        collapse_proc.push(cp);
        mounted_collapsed.push(cm);
    }

    let expand_timing = GroupTiming::from_samples(&expand_wall, &expand_cpu, &expand_proc);
    let collapse_timing = GroupTiming::from_samples(&collapse_wall, &collapse_cpu, &collapse_proc);

    json!({
        "mode": "integrated_app",
        "ranges_found": projected.ranges.len(),
        "range_id": range_id,
        "range_members": member_count,
        "warmup_cycles": RANGE_EXPAND_WARMUP,
        "measured_cycles": RANGE_EXPAND_CYCLES,
        "mounted_collapsed": MountStats::from_counts(&mounted_collapsed).to_json(),
        "mounted_expanded": MountStats::from_counts(&mounted_expanded).to_json(),
        "expand": expand_timing.to_json(),
        "collapse": collapse_timing.to_json(),
    })
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use gpui_graph_history::local::IndexCoverage;

    #[test]
    fn mounted_but_offscreen_nodes_do_not_qualify_for_pan_measurements() {
        assert!(require_drawn_nodes("pan", &[]).is_err());
        assert!(require_drawn_nodes("pan", &[0; 600]).is_err());
        assert!(require_drawn_nodes("pan", &[3, 5, 4]).is_ok());
    }

    #[test]
    fn a_neighborhood_or_incomplete_path_index_is_not_a_full_run() {
        let mut coverage = IndexCoverage {
            indexed_commits: 251,
            total_commits: Some(251),
            complete: true,
            ..Default::default()
        };
        assert!(require_complete_index(None, 250).is_err());
        assert!(require_complete_index(Some(&coverage), 250).is_err());
        assert!(require_complete_index(Some(&coverage), 251).is_ok());
        coverage.complete = false;
        assert!(require_complete_index(Some(&coverage), 251).is_err());
        coverage.complete = true;
        coverage.canceled = true;
        assert!(require_complete_index(Some(&coverage), 251).is_err());
    }
}
