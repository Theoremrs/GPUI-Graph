//! Regression suite for Fleet.
//!
//! The first half checks what may be concluded from machine readings; it needs no window. The
//! second half drives the real views with pointer and keyboard events: the recorded walkthrough at
//! both supported sizes, and what one walkthrough cannot cover.

#[path = "../src/app.rs"]
mod app;
#[path = "../src/builds.rs"]
mod builds;
#[path = "../src/cards.rs"]
mod cards;
#[allow(dead_code)]
#[path = "../src/collect.rs"]
mod collect;
#[path = "../src/delta.rs"]
mod delta;
#[path = "../src/fixture.rs"]
mod fixture;
#[path = "fleet/git_accessibility.rs"]
mod git_accessibility;
#[path = "../src/git_art.rs"]
mod git_art;
#[path = "../src/hardware.rs"]
mod hardware;
#[path = "../src/history.rs"]
mod history;
#[path = "../src/host.rs"]
mod host;
#[path = "../src/live.rs"]
mod live;
#[path = "fleet/local_workspace.rs"]
mod local_workspace;
#[allow(dead_code)]
#[path = "../src/look.rs"]
mod look;
#[path = "../src/machine.rs"]
mod machine;
#[path = "../src/pane.rs"]
mod pane;
#[path = "../src/queues.rs"]
mod queues;
#[path = "../src/replay.rs"]
mod replay;
#[allow(dead_code)]
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/shelf.rs"]
mod shelf;
#[allow(dead_code)]
#[path = "../src/story.rs"]
mod story;
#[path = "../src/telemetry.rs"]
mod telemetry;

use app::{FleetApp, bind_keys};
use fixture::{BUILD, INDEX_RUN, LAPTOP, MINI, RIG, RUNNER, fleet};
use gpui_graph::{CanvasPoint, CanvasRect, ViewportTransform};
use gpui_graph_canvas::GraphCanvasHost as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, TestAppContext, Window, WindowBounds,
    WindowOptions, px, size,
};
use host::{Subject, View};
use look::Trace;
use story::{Journey, assert_geometry, script};
use telemetry::{
    CPU, FRESH_FOR_S, Fit, Job, Level, Link, MEMORY, Machine, Reading, best_place, fit,
};

const WIDE: (f32, f32) = (1360.0, 860.0);
const COMPACT: (f32, f32) = (940.0, 640.0);

// Readings and verdicts

/// A machine with room for anything, all of it freshly measured.
fn roomy() -> Machine {
    let mut machine = fleet().machine(MINI).expect("in the sample").clone();
    machine.cpu = Some(Reading::reported(5.0, 1));
    machine.memory.total = 64.0;
    machine.memory.available = Some(Reading::reported(60.0, 1));
    machine.disk_free = Some(Reading::reported(500.0, 1));
    machine
}

fn build_job() -> Job {
    fleet().queue[0].clone()
}

#[test]
fn an_estimate_never_sets_health() {
    let fleet = fleet();
    let runner = fleet.machine(RUNNER).expect("in the sample");
    assert!(
        runner
            .cpu
            .is_some_and(|cpu| cpu.is_estimate() && cpu.value >= 100.0)
    );
    let health = runner.health();
    assert_eq!(health.level, Some(Level::Ok), "judged on measured memory");
    assert!(
        health
            .not_judged
            .iter()
            .any(|why| why.contains("estimated"))
    );

    let mut measured = runner.clone();
    measured.cpu = Some(Reading::reported(100.0, 1));
    assert_eq!(measured.health().level, Some(Level::Critical));

    let mut only_estimates = runner.clone();
    only_estimates.memory.available = Some(Reading::estimated(1.0, 1));
    assert_eq!(
        only_estimates.health().level,
        None,
        "estimates alone say nothing"
    );
}

#[test]
fn free_memory_never_stands_in_for_available_memory() {
    let mut machine = roomy();
    machine.cpu = None;
    machine.memory.available = None;
    machine.memory.free = Some(Reading::reported(0.4, 1));
    let health = machine.health();
    assert_eq!(health.level, None);
    assert!(health.not_judged[0].contains("not available memory"));
    assert!(matches!(fit(&machine, &build_job()), Fit::CannotTell(_)));
}

#[test]
fn old_and_missing_readings_and_offline_machines_get_no_verdict() {
    let mut machine = roomy();
    machine.memory.available = Some(Reading::reported(1.0, FRESH_FOR_S + 1));
    machine.cpu = Some(Reading::reported(99.0, FRESH_FOR_S + 1));
    assert_eq!(machine.health().level, None);
    machine.memory.available = Some(Reading::reported(1.0, FRESH_FOR_S));
    assert_eq!(machine.health().level, Some(Level::Critical), "still fresh");

    let mut offline = roomy();
    offline.link = Link::Offline { last_seen_s: 90 };
    assert_eq!(offline.health().level, None);
    assert_eq!(fit(&offline, &build_job()), Fit::No("Offline".into()));

    let fleet = fleet();
    let rig = fleet.machine(RIG).expect("in the sample");
    assert_eq!(rig.health().label(), "Unknown");
}

#[test]
fn strain_is_measured_and_leads_to_the_run_that_holds_the_memory() {
    let fleet = fleet();
    let build = fleet.machine(BUILD).expect("in the sample");
    assert_eq!(build.health().level, Some(Level::Strained));
    let (run, strain) = fleet.run_behind_strain(build).expect("one run stands out");
    assert_eq!(
        (run.id.as_str(), strain),
        (INDEX_RUN, telemetry::Strain::Memory)
    );
    let mini = fleet.machine(MINI).expect("in the sample");
    assert!(fleet.run_behind_strain(mini).is_none(), "nothing to blame");
}

#[test]
fn a_full_disk_refuses_a_job_that_memory_and_cpu_would_allow() {
    let job = build_job();
    assert!(matches!(fit(&roomy(), &job), Fit::Fits { .. }));

    let mut full = roomy();
    full.disk_free = Some(Reading::reported(0.15, 1));
    let Fit::No(why) = fit(&full, &job) else {
        panic!("a full disk is a refusal");
    };
    assert!(why.contains("disk"), "{why}");
    assert!(best_place([&full], &job).is_none());

    for unsettled in [
        None,
        Some(Reading::reported(500.0, FRESH_FOR_S + 1)),
        Some(Reading::estimated(500.0, 1)),
    ] {
        let mut machine = roomy();
        machine.disk_free = unsettled;
        let Fit::CannotTell(why) = fit(&machine, &job) else {
            panic!("{unsettled:?} does not show there is room");
        };
        assert!(why.contains("disk"), "{why}");
        assert!(best_place([&machine], &job).is_none());
    }
}

#[test]
fn a_measured_shortage_outweighs_an_unknown() {
    let mut machine = roomy();
    machine.cpu = Some(Reading::estimated(10.0, 1));
    machine.disk_free = Some(Reading::reported(1.0, 1));
    assert!(matches!(fit(&machine, &build_job()), Fit::No(_)));
}

#[test]
fn placement_keeps_the_machine_below_strained_and_prefers_the_most_room() {
    let mut tight = roomy();
    tight.memory.total = 32.0;
    tight.memory.available = Some(Reading::reported(10.0, 1));
    let Fit::No(why) = fit(&tight, &build_job()) else {
        panic!("2 of 32 GB left would be strained");
    };
    assert!(why.contains("leave only 2 GB"), "{why}");

    let fleet = fleet();
    let job = &fleet.queue[0];
    let verdicts: Vec<Fit> = fleet.machines.iter().map(|m| fit(m, job)).collect();
    assert!(matches!(&verdicts[0], Fit::No(why) if why.contains("disk")));
    assert!(matches!(verdicts[1], Fit::Fits { .. }));
    assert!(matches!(&verdicts[2], Fit::No(why) if why.contains("memory")));
    assert!(matches!(verdicts[3], Fit::CannotTell(_)));
    assert!(matches!(verdicts[4], Fit::No(_)));
    let best = best_place(&fleet.machines, job).expect("the Mac mini has room");
    assert_eq!(best.id, MINI);
}

#[test]
fn histories_end_on_the_current_reading_and_move_with_the_figure_above_them() {
    let fleet = fleet();
    for machine in fleet.machines.iter().filter(|m| m.is_online()) {
        let last = |history: &[Option<f32>]| history.last().copied().flatten().expect("recent");
        let cpu = machine.cpu.expect("reported").value;
        assert!(
            (last(&machine.cpu_history) - cpu).abs() < 0.1,
            "{}",
            machine.id
        );
        let in_use = machine.memory.in_use().expect("fresh");
        assert!(
            (last(&machine.memory_history) - in_use).abs() < 0.5,
            "{}",
            machine.id
        );
    }
    let available = Trace {
        height: 1.0,
        thresholds: MEMORY,
        estimated: false,
        limit: false,
        remaining: true,
    };
    let used = |id: &str| {
        let machine = fleet.machine(id).expect("in the sample");
        machine.memory.in_use().expect("fresh")
    };
    assert!(
        available.plotted(used(BUILD)) < 10.0 && available.plotted(used(MINI)) > 70.0,
        "little available memory ends low, plenty ends high"
    );
    assert_eq!(
        MEMORY.level(used(BUILD)),
        Level::Strained,
        "and low is strained"
    );
    let cpu = Trace {
        thresholds: CPU,
        remaining: false,
        ..available
    };
    assert_eq!(cpu.plotted(88.0), 88.0);
}

// The views

struct Bench {
    window: AnyWindowHandle,
    app: Entity<FleetApp>,
}

impl Bench {
    fn open((width, height): (f32, f32), cx: &mut TestAppContext) -> Self {
        let opening = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(width), px(height)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fleet(), window, cx);
                    app.real_time = false;
                    app
                })
            })
        });
        let (window, app) = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open the fleet window");
        let bench = Self { window, app };
        bench.rest(cx);
        bench
    }

    fn with<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&Entity<FleetApp>, &mut Window, &mut App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| f(&self.app, window, cx))
            .expect("the window is open")
    }

    /// Let the camera arrive and the frame settle.
    fn rest(&self, cx: &mut TestAppContext) {
        self.with(cx, |app, window, cx| {
            Journey::new(app.clone(), cx).rest(window, cx);
        });
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        self.with(cx, |_, window, cx| window.press(key, cx));
        self.rest(cx);
    }

    fn view(&self, cx: &mut TestAppContext) -> View {
        self.with(cx, |app, _, cx| app.read(cx).host().read(cx).view())
    }

    fn camera(&self, cx: &mut TestAppContext) -> ViewportTransform {
        self.with(cx, |app, _, cx| app.read(cx).canvas().read(cx).transform())
    }
}

fn play_walkthrough(viewport: (f32, f32), cx: &mut TestAppContext) {
    let bench = Bench::open(viewport, cx);
    let mut journey = bench.with(cx, |app, _, cx| Journey::new(app.clone(), cx));
    for beat in script() {
        for act in beat.acts {
            bench.with(cx, |_, window, cx| journey.act(*act, window, cx));
        }
        bench.with(cx, |_, window, cx| journey.check(&beat, window, cx));
    }
    assert_eq!(journey.receipt.len(), script().len());
}

#[gpui_kit::test]
fn the_walkthrough_holds_at_1360x860(cx: &mut TestAppContext) {
    play_walkthrough(WIDE, cx);
}

#[gpui_kit::test]
fn the_walkthrough_holds_at_940x640(cx: &mut TestAppContext) {
    play_walkthrough(COMPACT, cx);
}

#[gpui_kit::test]
fn the_keyboard_alone_goes_in_and_back_out(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.press("cmd-j", cx);
    assert_eq!(bench.view(cx), View::Machine(BUILD.into()));
    bench.press("escape", cx);
    assert_eq!(bench.view(cx), View::Fleet);
    // The card that was open has the focus, so Return opens it again.
    bench.press("enter", cx);
    assert_eq!(bench.view(cx), View::Machine(BUILD.into()));
    bench.press("escape", cx);
    bench.press("cmd-p", cx);
    let previewing =
        |app: &Entity<FleetApp>, cx: &App| app.read(cx).host().read(cx).preview().is_some();
    assert!(bench.with(cx, |app, _, cx| previewing(app, cx)));
    bench.press("escape", cx);
    assert!(!bench.with(cx, |app, _, cx| previewing(app, cx)));
    assert_eq!(bench.view(cx), View::Fleet);
}

#[gpui_kit::test]
fn a_camera_someone_moved_is_given_back_untouched(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let moved = ViewportTransform::new(-40.0, 25.0, 0.9);
    bench.with(cx, |app, _, cx| {
        let canvas = app.read(cx).canvas().clone();
        canvas.update(cx, |canvas, cx| canvas.set_transform(moved, cx));
    });
    bench.rest(cx);
    bench.press("cmd-j", cx);
    assert_ne!(bench.camera(cx), moved, "the camera went to the machine");
    bench.press("escape", cx);
    assert_eq!(bench.camera(cx), moved);
    let framed = bench.with(cx, |app, _, cx| {
        app.read(cx).canvas().read(cx).frames_whole_graph()
    });
    assert!(!framed, "going back does not start moving the camera again");
}

#[gpui_kit::test]
fn a_window_resized_while_a_machine_is_open_shows_the_whole_fleet_again(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.press("cmd-j", cx);
    cx.simulate_window_resize(bench.window, size(px(COMPACT.0), px(COMPACT.1)));
    bench.rest(cx);
    bench.press("escape", cx);
    bench.rest(cx);
    bench.with(cx, |app, _, cx| {
        let canvas = app.read(cx).canvas().read(cx);
        let view = canvas.viewport_bounds().expect("drawn");
        for card in canvas.node_bounds().values() {
            assert!(card.x >= 0.0 && card.right() <= f32::from(view.right()));
            assert!(card.bottom() <= f32::from(view.bottom()));
        }
        assert_geometry(app, cx);
    });
}

#[gpui_kit::test]
fn wires_stay_right_angled_and_clear_of_cards_wherever_a_card_is_moved(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    // Behind its machine, between two others, and far below.
    for (x, y) in [(60.0, 420.0), (700.0, 531.0), (980.0, 900.0)] {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| {
                let canvas_id = host.active_canvas_id(cx).expect("one canvas");
                let run = host
                    .placement_of(Subject::Run(INDEX_RUN.into()))
                    .expect("placed")
                    .clone();
                host.move_placement(&canvas_id, &run, CanvasPoint::new(x, y), cx);
            });
        });
        bench.rest(cx);
        bench.with(cx, |app, _, cx| assert_geometry(app, cx));
    }
}

#[gpui_kit::test]
fn a_preview_changes_only_one_wire_and_takes_it_back(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let read = |app: &Entity<FleetApp>, cx: &App| {
        let host = app.read(cx).host().read(cx);
        (host.fleet.clone(), host.connections().to_vec())
    };
    let before = bench.with(cx, |app, _, cx| read(app, cx));
    bench.press("cmd-p", cx);
    let during = bench.with(cx, |app, _, cx| read(app, cx));
    assert_eq!(during.0, before.0, "no reading, run or job changed");
    assert_eq!(during.1.len(), before.1.len() + 1);
    bench.press("cmd-p", cx);
    assert_eq!(bench.with(cx, |app, _, cx| read(app, cx)), before);

    // Opening a machine drops the what-if rather than leaving it drawn behind the pane.
    bench.press("cmd-p", cx);
    bench.press("cmd-j", cx);
    let open = bench.with(cx, |app, _, cx| read(app, cx));
    assert_eq!(open, before);
    let laptop = bench.with(cx, |app, _, cx| {
        app.read(cx)
            .host()
            .read(cx)
            .recedes(Subject::Machine(LAPTOP.into()))
    });
    assert!(laptop, "other machines step back while one is open");
}

// Real readings from a file

const LIVE: &str = r#"{
  "source": "a test",
  "machines": [
    {"id": "one", "name": "One", "kind": "server", "system": "Linux", "cores": 8,
     "memory_total_gb": 24.0, "readings": [
       {"at": 1000, "cpu_percent": 40, "memory_available_gb": 14.0, "disk_free_gb": 5.0},
       {"at": 1015, "cpu_percent": 86, "memory_available_gb": 13.9, "disk_free_gb": 5.0}]},
    {"id": "two", "name": "Two", "kind": "laptop", "system": "macOS", "cores": 10,
     "memory_total_gb": 34.0, "readings": [{"at": 1015, "cpu_percent": 10}]}
  ],
  "runs": [
    {"id": "r1", "machine": "one", "title": "First", "model": "m", "status": "running",
     "started_at": 900, "active_at": 1010},
    {"id": "r2", "machine": "one", "title": "Second", "model": "m", "status": "waiting"}
  ]
}"#;

fn snapshot(text: &str) -> live::Snapshot {
    live::Snapshot::parse(text).expect("a valid file")
}

#[test]
fn live_readings_age_and_what_is_not_reported_stays_unknown() {
    let snapshot = snapshot(LIVE);
    let fresh = snapshot.fleet(1020);
    let one = fresh.machine("one").expect("listed");
    assert_eq!(one.cpu, Some(Reading::reported(86.0, 5)));
    assert_eq!(one.health().level, Some(Level::Strained));
    assert!(
        fresh.run_behind_strain(one).is_none(),
        "no run is blamed without a figure"
    );
    assert_eq!(fresh.other_memory(one), None);
    assert_eq!(fresh.run("r1").expect("listed").active_s, Some(10));
    assert_eq!(one.cpu_history.iter().flatten().count(), 2);
    let two = fresh.machine("two").expect("listed");
    assert!(two.memory.available.is_none() && two.disk_free.is_none());
    assert!(matches!(fit(two, &fresh.queue[0]), Fit::CannotTell(_)));

    let old = snapshot.fleet(1015 + 61);
    assert_eq!(old.machine("one").expect("listed").health().level, None);
    let gone = snapshot.fleet(1015 + 601);
    assert!(!gone.machine("one").expect("listed").is_online());
}

#[test]
fn readings_cannot_establish_a_fit_before_they_were_taken() {
    let snapshot = snapshot(LIVE);
    let early = snapshot.fleet(999);
    let machine = early.machine("one").unwrap();
    assert!(matches!(fit(machine, &early.queue[0]), Fit::CannotTell(_)));
    assert_eq!(early.taken_at, None);
    assert_eq!(early.run("r1").unwrap().state, telemetry::RunState::NoWord);
    assert_eq!(early.run("r1").unwrap().active_s, None);
    let between = snapshot.fleet(1010);
    assert_eq!(
        between.machine("one").unwrap().cpu,
        Some(Reading::reported(40.0, 10))
    );
}

#[test]
fn impossible_measurements_do_not_count_as_capacity() {
    let valid = LIVE.replace("86,", "12,").replace("5.0}", "50.0}");
    let data = snapshot(&valid).fleet(1020);
    assert!(matches!(
        fit(&data.machines[0], &data.queue[0]),
        Fit::Fits { .. }
    ));
    for (field, invalid) in [("12,", "-1,"), ("13.9", "27"), ("50.0}", "1e100}")] {
        let data = snapshot(&valid.replace(field, invalid)).fleet(1020);
        assert!(
            matches!(fit(&data.machines[0], &data.queue[0]), Fit::CannotTell(_)),
            "{invalid}"
        );
    }
}

#[test]
fn a_broken_live_file_is_refused() {
    assert!(live::Snapshot::parse("{").is_err());
    assert!(
        live::Snapshot::parse(&LIVE.replace(r#""machine": "one""#, r#""machine": "x""#)).is_err()
    );
    assert!(
        live::Snapshot::parse(&LIVE.replace("1000", "2000")).is_err(),
        "out of order"
    );
}

#[gpui_kit::test]
fn a_refresh_keeps_what_is_open_and_makes_room_for_new_runs(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let refresh = |bench: &Bench, text: &str, cx: &mut TestAppContext| {
        let fleet = snapshot(text).fleet(1020);
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.refresh(fleet, cx));
        });
        bench.rest(cx);
        bench.with(cx, |app, _, cx| assert_geometry(app, cx));
    };
    refresh(&bench, LIVE, cx);
    bench.press("cmd-j", cx);
    assert_eq!(bench.view(cx), View::Machine("one".into()));
    let camera = bench.camera(cx);
    refresh(&bench, &LIVE.replace("86", "91"), cx);
    assert_eq!(
        (bench.view(cx), bench.camera(cx)),
        (View::Machine("one".into()), camera)
    );

    // Ten runs need more height than their machine. The next machine moves clear of them.
    let runs: Vec<String> = (0..10)
        .map(|ix| {
            format!(
                r#"{{"id": "n{ix}", "machine": "{}", "title": "Run {ix}", "model": "m", "status": "running"}}"#,
                if ix < 8 { "one" } else { "two" }
            )
        })
        .collect();
    let start = LIVE.find(r#""runs": ["#).expect("the runs");
    let many = format!("{}\"runs\": [{}]}}", &LIVE[..start], runs.join(","));
    refresh(&bench, &many, cx);
    assert_eq!(bench.view(cx), View::Machine("one".into()), "still open");
    bench.press("escape", cx);
    bench.with(cx, |app, _, cx| {
        assert_eq!(app.read(cx).host().read(cx).connections().len(), 10);
        assert_geometry(app, cx);
    });
}

// Machines read directly

const PROBED: &str = "os\tLinux\ncores\t8\ncpu\t91.5\ndisk_kb\t5273437\ntotal_kb\t25165824\n\
available_kb\t14680064\nfree_kb\t524288\n\
agent\t410\tclaude\t2097152\t5.60\tbusy\t1015000\t/home/me/search\tindex-v2\trustc\tRebuild \\\"search\\\" index\n\
agent\t522\tcodex\t524288\t0.10\t\t\t/home/me\t\t\t\nend\tok\n";

fn hosts() -> Vec<collect::Host> {
    collect::parse_hosts(
        r#"{"machines": [{"name": "Build", "ssh": "me@build", "kind": "server"},
                         {"name": "Here", "local": true, "kind": "laptop"}]}"#,
    )
    .expect("a valid list")
}

#[test]
fn a_probed_machine_shows_its_sessions_and_names_the_one_behind_the_strain() {
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    let report = collect::parse_report(PROBED).expect("a full answer");
    snapshot.record(&hosts[0], Ok(report), 1020);
    let fleet = snapshot.fleet(1025);
    let build = fleet.machine("Build").expect("listed");
    assert_eq!(build.health().level, Some(Level::Strained), "91.5% CPU");
    assert!((build.memory.total - 24.0).abs() < 0.01);
    assert!((build.disk_free.expect("reported").value - 5.4).abs() < 0.01);

    let (run, strain) = fleet.run_behind_strain(build).expect("one stands out");
    assert_eq!(
        (run.title.as_str(), strain),
        (r#"Rebuild "search" index"#, telemetry::Strain::Cpu)
    );
    assert_eq!(
        (run.workspace.as_str(), run.branch.as_str(), run.active_s),
        ("search", "index-v2", Some(10))
    );
    assert!(
        (run.cpu.expect("reported").value - 70.0).abs() < 0.1,
        "5.6 of 8 cores"
    );
    assert_eq!(run.place(), "Running rustc");
    let codex = fleet.runs_on("Build").nth(1).expect("two agents");
    assert_eq!(
        (codex.title.as_str(), codex.state.label()),
        ("Codex in home folder", "Open")
    );

    let waiting = fleet.machine("Here").expect("listed");
    assert_eq!(waiting.absence().as_deref(), Some("Connecting"));
}

#[test]
fn a_run_with_a_small_share_is_not_blamed() {
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    let quiet = PROBED.replace("\t5.60\t", "\t0.50\t");
    let report = collect::parse_report(&quiet).expect("a full answer");
    snapshot.record(&hosts[0], Ok(report), 1020);
    let fleet = snapshot.fleet(1025);
    let build = fleet.machine("Build").expect("listed");
    assert!(build.health().is_strained());
    assert!(
        fleet.run_behind_strain(build).is_none(),
        "something else is using the CPU"
    );
}

#[test]
fn a_clock_correction_does_not_bring_old_measurements_back() {
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    let mut report = collect::parse_report(PROBED).unwrap();
    for at in [1100, 1115] {
        snapshot.record(&hosts[0], Ok(report.clone()), at);
    }
    report.cpu = Some(4.0);
    snapshot.record(&hosts[0], Ok(report), 1000);
    for now in [1000, 1115] {
        let data = snapshot.fleet(now);
        let machine = data.machine("Build").unwrap();
        assert_eq!(
            machine.cpu,
            Some(Reading::reported(4.0, (now - 1000) as u32))
        );
        assert_eq!(machine.cpu_history.iter().flatten().count(), 1);
    }
}

#[test]
fn a_machine_that_stops_answering_says_why_once_its_reading_is_old() {
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    let report = collect::parse_report(PROBED).expect("a full answer");
    snapshot.record(&hosts[0], Ok(report), 1000);
    snapshot.record(&hosts[0], Err("Cannot be reached".into()), 1015);
    let build = |now: u64| {
        snapshot
            .fleet(now)
            .machine("Build")
            .expect("listed")
            .clone()
    };
    assert!(
        build(1015).is_online(),
        "one missed answer is not an outage"
    );
    let gone = build(1000 + 61);
    assert_eq!(gone.absence().as_deref(), Some("Cannot be reached"));
    assert_eq!(gone.health().level, None);
    assert!(matches!(build(1600).link, Link::NoAccess { .. }));
    assert_eq!(build(1601).link, Link::Offline { last_seen_s: 601 });
    assert_eq!(fit(&build(1601), &build_job()), Fit::No("Offline".into()));
    assert!(matches!(
        snapshot.fleet(1601).machine("Here").unwrap().link,
        Link::NoAccess { .. }
    ));
}

#[test]
fn a_reused_pid_does_not_inherit_the_old_run() {
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    let mut report = collect::parse_report(PROBED).unwrap();
    report.agents[0].started = Some("linux:100:10".into());
    snapshot.record(&hosts[0], Ok(report.clone()), 1000);
    let first = snapshot.fleet(1000).runs[0].id.clone();
    snapshot.record(&hosts[0], Ok(report.clone()), 1015);
    assert_eq!(first, snapshot.fleet(1015).runs[0].id);
    report.agents[0].started = Some("linux:100:20".into());
    snapshot.record(&hosts[0], Ok(report), 1030);
    assert!(snapshot.fleet(1030).run(&first).is_none());
}

#[test]
fn machine_lists_and_answers_that_cannot_be_trusted_are_refused() {
    let list = |machine: &str| collect::parse_hosts(&format!(r#"{{"machines": [{machine}]}}"#));
    assert!(
        list(r#"{"name": "a", "ssh": "-oProxyCommand=x"}"#).is_err(),
        "not an option"
    );
    assert!(list(r#"{"name": "a", "ssh": "a b"}"#).is_err());
    assert!(list(r#"{"name": "a"}"#).is_err());
    assert!(list("").is_err());
    assert!(list(r#"{"name":" ","local":true}"#).is_err());
    let too_many = (0..=host::MOST_MACHINES)
        .map(|i| format!(r#"{{"name":"machine-{i}","local":true}}"#))
        .collect::<Vec<_>>()
        .join(",");
    assert!(list(&too_many).is_err());
    let twice = r#"{"name": "a", "local": true}, {"name": "a", "ssh": "b"}"#;
    assert!(list(twice).is_err());
    assert!(collect::parse_report("os\tLinux\nend\tok\n").is_err());
    assert_eq!(
        collect::reason("me@a: Permission denied (publickey)."),
        "Sign-in refused"
    );
}

/// Runs the probe on the computer running the tests.
#[test]
#[ignore = "opt in to reading local machine and process information"]
fn the_probe_reads_this_computer() {
    let report = collect::ask(&hosts()[1]).expect("this computer answers");
    assert!(report.cores > 0 && report.total > 0.5);
    let available = report.available.expect("reported");
    assert!(available > 0.0 && available < report.total);
    assert!(report.cpu.is_some_and(|cpu| (0.0..=100.0).contains(&cpu)));
    assert!(report.disk.is_some_and(|disk| disk > 0.0));
}
fn refresh_bench(bench: &Bench, fleet: telemetry::Fleet, cx: &mut TestAppContext) {
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| host.refresh(fleet, cx));
    });
    bench.rest(cx);
    bench.with(cx, |app, _, cx| assert_geometry(app, cx));
}

#[gpui_kit::test]
fn shuffled_host_replies_preserve_drag_selection_and_camera(cx: &mut TestAppContext) {
    let bench = Bench::open(COMPACT, cx);
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    for host in &hosts {
        snapshot.record(host, Ok(collect::parse_report(PROBED).unwrap()), 1020);
    }
    refresh_bench(&bench, snapshot.fleet(1020), cx);
    let point = CanvasPoint::new(930., 390.);
    let (canvas, run) = bench.with(cx, |app, window, cx| {
        let host = app.read(cx).host().clone();
        let ids = host.update(cx, |host, cx| {
            let canvas = host.active_canvas_id(cx).unwrap();
            let run = host
                .placement_of(Subject::Run("Build/claude/410".into()))
                .unwrap()
                .clone();
            host.move_placement(&canvas, &run, point, cx);
            host.select_placement(Some(run.clone()), cx);
            (canvas, run)
        });
        let view = app.read(cx).canvas().clone();
        view.update(cx, |view, cx| view.focus_placement(&ids.1, window, cx));
        ids
    });
    bench.rest(cx);
    bench.press("cmd--", cx);
    let camera = bench.camera(cx);
    snapshot.record(&hosts[0], Ok(collect::parse_report(PROBED).unwrap()), 1035);
    refresh_bench(&bench, snapshot.fleet(1035), cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        assert_eq!(host.selected_placement_id(cx).as_ref(), Some(&run));
        let cards = &host.owner(cx).canvas(&canvas).unwrap().placements;
        assert_eq!(
            cards
                .iter()
                .find(|p| p.placement_id == run)
                .unwrap()
                .position,
            point
        );
    });
    assert_eq!(bench.camera(cx), camera);
    bench.press("enter", cx);
    assert_eq!(bench.view(cx), View::Run("Build/claude/410".into()));
}

#[gpui_kit::test]
fn unchanged_ids_can_move_between_machines(cx: &mut TestAppContext) {
    use gpui_graph::{ConnectionEndpoint, ConnectionTarget};
    let bench = Bench::open(WIDE, cx);
    refresh_bench(&bench, snapshot(LIVE).fleet(1020), cx);
    let changed = LIVE.replacen(r#""machine": "one""#, r#""machine": "two""#, 1);
    refresh_bench(&bench, snapshot(&changed).fleet(1025), cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        let assignments: Vec<_> = host
            .connections()
            .iter()
            .filter_map(|wire| match (&wire.from, &wire.to) {
                (
                    ConnectionEndpoint::MachineNode { resource_id },
                    ConnectionTarget::WorkAssignment { work_id },
                ) if work_id == "r1" => Some(resource_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(assignments, ["two"]);
    });
}

#[gpui_kit::test]
fn changing_jobs_moves_the_preview_port_and_refresh_rechecks_fit(cx: &mut TestAppContext) {
    let bench = Bench::open(COMPACT, cx);
    bench.press("cmd-p", cx);
    let port = |bench: &Bench, cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            let canvas = app.read(cx).canvas().read(cx);
            let queue = host.placement_of(Subject::Queue).unwrap();
            canvas
                .resolved_wires()
                .iter()
                .find(|wire| wire.from.placement_id == *queue)
                .unwrap()
                .route
                .start
        })
    };
    let first = port(&bench, cx);
    bench.with(cx, |_, window, cx| window.click("fleet-job-docs", cx));
    bench.rest(cx);
    assert!(port(&bench, cx).y > first.y + 15.);
    let mut changed = fleet();
    changed.machines.reverse();
    changed.runs.reverse();
    changed
        .machines
        .iter_mut()
        .find(|m| m.id == MINI)
        .unwrap()
        .link = Link::Offline { last_seen_s: 700 };
    refresh_bench(&bench, changed.clone(), cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        let preview = host.preview().unwrap();
        assert_eq!(preview.job.title, "Build the docs");
        assert_eq!(preview.machine.as_deref(), Some(LAPTOP));
        assert_eq!(host.connections().len(), 10);
    });
    for m in &mut changed.machines {
        m.cpu = None;
    }
    refresh_bench(&bench, changed, cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        assert!(host.preview().unwrap().machine.is_none());
        assert_eq!(host.connections().len(), 9);
    });
}

#[test]
fn duplicate_or_missing_identities_are_refused_and_old_activity_is_unknown() {
    for bad in [
        LIVE.replace("\"r2\"", "\"r1\""),
        LIVE.replace("\"r2\"", "\"\""),
        LIVE.replace("\"two\"", "\"one\""),
    ] {
        assert!(live::Snapshot::parse(&bad).is_err());
    }
    assert_eq!(
        snapshot(LIVE).fleet(1700).run("r1").unwrap().state,
        telemetry::RunState::NoWord
    );
}

#[gpui_kit::test]
fn removing_the_open_run_clears_only_its_selection_and_assignment(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.press("cmd-j", cx);
    bench.with(cx, |_, window, cx| {
        window.click("fleet-holder-index-rebuild", cx)
    });
    bench.rest(cx);
    let mut next = fleet();
    next.runs.retain(|r| r.id != INDEX_RUN);
    refresh_bench(&bench, next, cx);
    assert_eq!(bench.view(cx), View::Fleet);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().read(cx);
        assert!(host.selected_placement_id(cx).is_none());
        assert_eq!(host.connections().len(), 8);
    });
    bench.press("cmd-j", cx);
    assert_eq!(bench.view(cx), View::Machine(BUILD.into()));
}

#[gpui_kit::test]
fn attention_cycles_through_exceptions(cx: &mut TestAppContext) {
    let bench = Bench::open(COMPACT, cx);
    for view in [
        View::Machine(BUILD.into()),
        View::Run("onboarding-copy".into()),
        View::Machine(RIG.into()),
        View::Machine(BUILD.into()),
    ] {
        bench.press("cmd-j", cx);
        assert_eq!(bench.view(cx), view);
    }
}

#[gpui_kit::test]
fn history_follows_a_related_conversation_and_preserves_manual_zoom(cx: &mut TestAppContext) {
    let bench = Bench::open(COMPACT, cx);
    bench.press("cmd--", cx);
    let home = bench.camera(cx);
    bench.press("cmd-j", cx);
    bench.with(cx, |_, window, cx| {
        window.click("fleet-holder-index-rebuild", cx)
    });
    bench.rest(cx);
    bench.press("cmd-2", cx);
    bench.press("enter", cx);
    assert_eq!(bench.view(cx), View::Run(INDEX_RUN.into()));
    bench.with(cx, |_, window, cx| {
        window.click("fleet-related-benchmarks", cx)
    });
    bench.rest(cx);
    assert_eq!(bench.view(cx), View::Run(history::BENCHMARKS.into()));
    bench.press("escape", cx);
    bench.press("cmd-1", cx);
    assert_eq!(bench.camera(cx), home);
    bench.with(cx, |app, window, cx| {
        assert_geometry(app, cx);
        let app = app.read(cx);
        let host = app.host().read(cx);
        let run = host
            .placement_of(Subject::Run(history::BENCHMARKS.into()))
            .unwrap();
        assert_eq!(
            app.canvas().read(cx).focused_placement(window).as_ref(),
            Some(run)
        );
    });
    bench.press("enter", cx);
    assert_eq!(bench.view(cx), View::Run(history::BENCHMARKS.into()));
}

const READINGS: &str = include_str!("fixtures/readings.json");
const EXAMPLE_STATUS: &str = include_str!("fixtures/delta-status.json");

/// The shipped example as a real status would look: without the mark that says it is made up.
fn status() -> String {
    EXAMPLE_STATUS.replace("\"sample\": true,", "")
}

fn matched(text: &str, status: &str, age_s: Option<u32>) -> live::Snapshot {
    live::Snapshot::with_status(text, &delta::Saved::parse(status, age_s)).unwrap()
}

#[test]
fn only_a_unique_saved_status_can_link_a_delta_conversation() {
    let status = status();
    let status = status.as_str();
    let link = |text: &str, status: &str| {
        let fleet = matched(text, status, Some(5)).fleet(1020);
        fleet.runs[0].delta.as_ref().and_then(delta::Thread::url)
    };
    assert!(snapshot(READINGS).fleet(1020).runs[0].delta.is_none());
    assert_eq!(
        link(READINGS, status).as_deref(),
        Some("delta://thread/fixture-docs-42")
    );
    for invalid in [
        String::new(),
        "{".into(),
        format!("[{status},{status}]"),
        status.replace("sample-agent", "another"),
        status.replace("\"docs-42\"", "\"another\""),
        status.replace("fixture-docs-42", "other"),
        status.replace("granted", "local_only"),
        status.replace("status", "append"),
        status.replacen('{', r#"{"error":{"code":"unavailable"},"#, 1),
    ] {
        assert_eq!(link(READINGS, &invalid), None, "{invalid}");
    }
    for id in [
        "",
        "../escape",
        "id?open=1",
        "x#subthread",
        "https://example.org",
    ] {
        assert!(
            link(
                &READINGS.replace("fixture-docs-42", id),
                &status.replace("fixture-docs-42", id)
            )
            .is_none()
        );
    }
    let mut readings: serde_json::Value = serde_json::from_str(READINGS).unwrap();
    let mut second = readings["runs"][0].clone();
    second["id"] = "other".into();
    readings["runs"].as_array_mut().unwrap().push(second);
    assert!(link(&readings.to_string(), status).is_none());
    let mut last = matched(READINGS, status, Some(5));
    last.clear_links();
    assert!(last.fleet(1020).runs[0].delta.is_none());
}

#[gpui_kit::test]
fn saved_delta_link_disappears_on_refresh_without_status(cx: &mut TestAppContext) {
    for size in [COMPACT, WIDE] {
        let bench = Bench::open(size, cx);
        refresh_bench(
            &bench,
            matched(READINGS, &status(), Some(5)).fleet(1020),
            cx,
        );
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.open(View::Run("docs".into()), cx));
        });
        bench.rest(cx);
        bench.with(cx, |_, window, _| {
            assert!(window.find("fleet-delta").visible());
        });
        refresh_bench(&bench, snapshot(READINGS).fleet(1020), cx);
        assert_eq!(bench.view(cx), View::Run("docs".into()));
        bench.with(cx, |_, window, _| {
            assert!(window.try_find("fleet-delta").is_none())
        });
    }
}

#[gpui_kit::test]
fn the_cpu_holder_gets_the_cpu_icon_and_inspector(cx: &mut TestAppContext) {
    let bench = Bench::open(COMPACT, cx);
    let hosts = hosts();
    let mut snapshot = live::Snapshot::of(&hosts);
    snapshot.record(&hosts[0], collect::parse_report(PROBED), 1020);
    let fleet = snapshot.fleet(1025);
    let run = fleet
        .run_behind_strain(fleet.machine("Build").unwrap())
        .unwrap()
        .0
        .clone();
    refresh_bench(&bench, fleet, cx);
    bench.press("cmd-j", cx);
    assert_eq!(bench.view(cx), View::Machine("Build".into()));
    bench.with(cx, |app, window, cx| {
        let host = app.read(cx).host().clone();
        let strain = host.read(cx).strain_from(&run);
        assert!(matches!(
            cards::run_glyph(run.state, strain, cx).0,
            gpui_kit::assets::IconName::Cpu
        ));
        window.click(
            gpui_kit::SharedString::from(format!("fleet-holder-{}", run.id)),
            cx,
        );
    });
    bench.rest(cx);
    assert_eq!(bench.view(cx), View::Run(run.id));
    bench.with(cx, |_, window, _| {
        assert!(window.find("fleet-blame").visible())
    });
}

#[gpui_kit::test]
fn the_queue_is_focusable_only_in_machines(cx: &mut TestAppContext) {
    let bench = Bench::open(COMPACT, cx);
    let queue = bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        let queue = app
            .host()
            .read(cx)
            .placement_of(Subject::Queue)
            .unwrap()
            .clone();
        let view = app.canvas().clone();
        let host = app.host().clone();
        host.update(cx, |host, cx| {
            host.select_placement(Some(queue.clone()), cx)
        });
        view.update(cx, |view, cx| view.focus_placement(&queue, window, cx));
        queue
    });
    bench.rest(cx);
    bench.press("cmd-2", cx);
    bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        assert!(app.host().read(cx).selected_placement_id(cx).is_none());
        assert!(app.canvas().read(cx).focused_placement(window).is_none());
    });
    bench.press("enter", cx);
    bench.press("cmd-1", cx);
    bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        assert_eq!(
            app.host().read(cx).selected_placement_id(cx).as_ref(),
            Some(&queue)
        );
        assert_eq!(app.canvas().read(cx).focused_placement(window), Some(queue));
        assert!(app.host().read(cx).preview().is_none());
    });
}

#[test]
fn an_empty_sample_history_does_not_invent_a_last_seen_time() {
    let fleet = snapshot(READINGS).fleet(1020);
    let machine = &fleet.machines[0];
    assert!(fleet.taken_at.is_none());
    assert_eq!(machine.absence().as_deref(), Some("No readings yet"));
    assert_eq!(machine.seconds_since_heard(), None);
    assert!(matches!(fit(machine, &fleet.queue[0]), Fit::CannotTell(_)));
    assert!(best_place(&fleet.machines, &fleet.queue[0]).is_none());
}

// Review of the first implementation: identity, layout and history

/// Where every card is drawn, in canvas units.
fn drawn(
    bench: &Bench,
    cx: &mut TestAppContext,
) -> std::collections::BTreeMap<Subject, CanvasRect> {
    bench.with(cx, |app, _, cx| {
        let app = app.read(cx);
        let host = app.host().read(cx);
        let layout = app.canvas().read(cx).last_resolved_layout().unwrap();
        layout
            .node_rects
            .iter()
            .filter_map(|(id, rect)| Some((host.subject(id)?, *rect)))
            .collect()
    })
}

fn assert_nothing_overlaps(cards: &std::collections::BTreeMap<Subject, CanvasRect>) {
    for (a, first) in cards {
        for (b, second) in cards {
            assert!(
                a == b || !first.intersects_with_gap(second, 0.0),
                "{a:?} {first:?} overlaps {b:?} {second:?}"
            );
        }
    }
}

fn another_run(id: &str, machine: &str) -> telemetry::Run {
    let mut run = fleet().run("release-notes").unwrap().clone();
    run.id = id.into();
    run.title = format!("Another {id}");
    run.machine = machine.into();
    run
}

#[gpui_kit::test]
fn new_runs_go_around_a_card_someone_moved_and_leave_the_rest_alone(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let before = drawn(&bench, cx);
    // Right where the next run of the laptop would go.
    let laptop = before[&Subject::Run("filter-review".into())];
    let spot = CanvasPoint::new(laptop.x, laptop.bottom() + 14.0);
    let moved = Subject::Run("link-check".into());
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| {
            let canvas = host.active_canvas_id(cx).unwrap();
            let card = host.placement_of(moved.clone()).unwrap().clone();
            host.move_placement(&canvas, &card, spot, cx);
        });
    });
    bench.rest(cx);
    let before = drawn(&bench, cx);
    let mut next = fleet();
    next.runs
        .extend(["n1", "n2", "n3"].map(|id| another_run(id, LAPTOP)));
    refresh_bench(&bench, next, cx);
    let after = drawn(&bench, cx);
    assert_nothing_overlaps(&after);
    for (subject, rect) in &before {
        assert_eq!(&after[subject], rect, "{subject:?} was pushed aside");
    }
    assert_eq!(after.len(), before.len() + 3);
}

#[gpui_kit::test]
fn the_previewed_job_stays_the_same_job_when_the_queue_changes(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| host.select_job("docs", cx));
    });
    let previewed = |bench: &Bench, cx: &mut TestAppContext| {
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().read(cx);
            host.preview().map(|preview| preview.job.title.clone())
        })
    };
    assert_eq!(previewed(&bench, cx).as_deref(), Some("Build the docs"));
    let mut next = fleet();
    next.queue.reverse();
    refresh_bench(&bench, next, cx);
    assert_eq!(previewed(&bench, cx).as_deref(), Some("Build the docs"));
    let mut next = fleet();
    next.queue.truncate(1);
    refresh_bench(&bench, next, cx);
    assert_eq!(previewed(&bench, cx), None, "another job is not a stand-in");
}

#[gpui_kit::test]
fn a_shared_branch_leads_back_to_the_run_it_was_reached_from(cx: &mut TestAppContext) {
    for origin in [INDEX_RUN, history::BENCHMARKS] {
        let bench = Bench::open(WIDE, cx);
        bench.with(cx, |app, _, cx| {
            let host = app.read(cx).host().clone();
            host.update(cx, |host, cx| host.open(View::Run(origin.into()), cx));
        });
        bench.rest(cx);
        bench.press("escape", cx);
        bench.press("escape", cx);
        // Stepping out went through the machine, so choose the run again.
        bench.with(cx, |app, window, cx| {
            let app = app.read(cx);
            let run = app
                .host()
                .read(cx)
                .placement_of(Subject::Run(origin.into()));
            let run = run.unwrap().clone();
            let canvas = app.canvas().clone();
            canvas.update(cx, |canvas, cx| canvas.focus_placement(&run, window, cx));
        });
        bench.press("cmd-2", cx);
        bench.with(cx, |app, window, cx| {
            let app = app.read(cx);
            let history = app.host().read(cx).history().unwrap();
            let shared = history
                .groups
                .iter()
                .find(|(_, branch)| branch.name == "search/index-v2")
                .unwrap()
                .0
                .clone();
            let canvas = app.canvas().clone();
            canvas.update(cx, |canvas, cx| canvas.focus_placement(&shared, window, cx));
        });
        bench.press("enter", cx);
        assert_eq!(bench.view(cx), View::Run(origin.into()));
    }
}

#[test]
fn a_shipped_example_never_offers_a_conversation_to_open() {
    let thread = matched(READINGS, EXAMPLE_STATUS, Some(0)).fleet(1020).runs[0]
        .delta
        .clone()
        .expect("the example does match");
    assert_eq!(thread.url(), None, "there is no such conversation");
    assert!(thread.evidence().contains("no conversation to open"));
    let example_run = READINGS.replace(r#""delta": {"#, r#""delta": {"sample": true, "#);
    let fleet = matched(&example_run, &status(), Some(0)).fleet(1020);
    assert_eq!(fleet.runs[0].delta.as_ref().unwrap().url(), None);
}

#[test]
fn an_old_or_undated_delta_status_is_shown_but_not_offered_as_a_link() {
    let thread = |age| {
        matched(READINGS, &status(), age).fleet(1020).runs[0]
            .delta
            .clone()
            .unwrap()
    };
    assert!(thread(Some(600)).url().is_some());
    assert!(thread(Some(601)).url().is_none());
    assert!(thread(Some(601)).evidence().contains("10 min ago"));
    assert!(thread(None).url().is_none());
}

/// Recorded in every order, and with the known commit in every place.
#[gpui_kit::test]
fn the_order_of_checkouts_never_decides_what_a_branch_says_or_opens(cx: &mut TestAppContext) {
    use history::{BENCHMARKS, Branch, Checkout};
    const fn at(run: &'static str, commit: Option<&'static str>) -> Checkout {
        Checkout {
            run,
            summary: "",
            commit,
        }
    }
    const THIRD: &str = "type-check";
    const FORWARD: &[Checkout] = &[
        at(INDEX_RUN, Some("a1")),
        at(BENCHMARKS, None),
        at(THIRD, None),
    ];
    const BACKWARD: &[Checkout] = &[
        at(THIRD, None),
        at(BENCHMARKS, None),
        at(INDEX_RUN, Some("a1")),
    ];
    const ELSEWHERE: &[Checkout] = &[
        at(INDEX_RUN, None),
        at(BENCHMARKS, Some("a1")),
        at(THIRD, None),
    ];
    let bench = Bench::open(WIDE, cx);
    bench.with(cx, |app, _, cx| {
        let host = app.read(cx).host().clone();
        host.update(cx, |host, cx| {
            let branch = |checkouts| Branch {
                name: "b",
                checkouts,
            };
            assert_eq!(branch(FORWARD).revision(), "a1 · 2 unverified");
            assert_eq!(branch(BACKWARD).revision(), "a1 · 2 unverified");
            assert_eq!(host.run_behind(&branch(FORWARD)), Some(INDEX_RUN));
            assert_eq!(host.run_behind(&branch(BACKWARD)), Some(INDEX_RUN));
            assert_eq!(host.run_behind(&branch(ELSEWHERE)), Some(BENCHMARKS));
            host.open(View::Run(THIRD.into()), cx);
            for checkouts in [FORWARD, BACKWARD, ELSEWHERE] {
                assert_eq!(host.run_behind(&branch(checkouts)), Some(THIRD));
            }
            const APART: &[Checkout] = &[at(INDEX_RUN, Some("a1")), at(BENCHMARKS, Some("b2"))];
            assert_eq!(branch(APART).revision(), "Checkouts at different commits");
            host.open(View::Fleet, cx);
            host.branches = vec![branch(BACKWARD)];
        });
    });
    // Three wires meet in one branch, the other runs have no checkout, and nothing is lost.
    bench.press("cmd-2", cx);
    bench.with(cx, |app, _, cx| {
        assert_geometry(app, cx);
        let host = app.read(cx).host().read(cx);
        let to_branches = host
            .connections()
            .iter()
            .filter(|wire| wire.relationship == gpui_graph::RelationshipKind::Contains);
        assert_eq!(to_branches.count(), 3);
    });
}

#[gpui_kit::test]
fn a_machine_that_drops_out_and_returns_moves_nothing(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let before = drawn(&bench, cx);
    let mut gone = fleet();
    let mini = gone.machines.iter_mut().find(|m| m.id == MINI).unwrap();
    mini.link = Link::Offline { last_seen_s: 700 };
    refresh_bench(&bench, gone, cx);
    for (subject, rect) in drawn(&bench, cx) {
        let was = before[&subject];
        assert_eq!((rect.x, rect.y), (was.x, was.y), "{subject:?}");
    }
    refresh_bench(&bench, fleet(), cx);
    assert_eq!(drawn(&bench, cx), before);
}

#[gpui_kit::test]
fn a_run_that_changes_machine_goes_to_stand_beside_it(cx: &mut TestAppContext) {
    let bench = Bench::open(WIDE, cx);
    let before = drawn(&bench, cx);
    let mut next = fleet();
    let run = next.runs.iter_mut().find(|r| r.id == "api-tests").unwrap();
    run.machine = MINI.into();
    refresh_bench(&bench, next, cx);
    let after = drawn(&bench, cx);
    assert_nothing_overlaps(&after);
    let moved = Subject::Run("api-tests".into());
    for (subject, rect) in before.iter().filter(|(subject, _)| **subject != moved) {
        assert_eq!(&after[subject], rect, "{subject:?}");
    }
    let mini = after[&Subject::Machine(MINI.into())];
    assert!((after[&moved].center().y - mini.center().y).abs() < 120.0);
}

#[path = "cases/build_queue.rs"]
mod build_queue;
#[path = "cases/canvas.rs"]
mod canvas;
#[path = "cases/machines.rs"]
mod machines;
#[path = "cases/probe.rs"]
mod probe;
