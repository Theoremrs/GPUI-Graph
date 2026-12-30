//! Fleet shows where coding agents are running, what is straining a machine,
//! and where the next job would fit. Run `cargo run --locked` for the sample.
//! See the repository README for live data, verification, and recording.

mod app;
mod builds;
mod cards;
mod collect;
mod delta;
mod film;
mod fixture;
mod hardware;
mod history;
mod host;
mod live;
mod look;
mod machine;
mod pane;
mod queues;
mod replay;
mod settings;
mod shelf;
mod story;
mod telemetry;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use app::{FleetApp, TOOLBAR_HEIGHT, bind_keys};
use collect::Host;
use delta::Saved;
use film::{COMPACT, WIDE};
use gpui_kit::component::{ThemeMode, TitleBar};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, WindowAppearance, WindowBounds,
    WindowOptions, point, px, size,
};
use live::Snapshot;
use look::{ThinIcons, set_theme, typeface_is_installed};
use story::{Journey, script};
use telemetry::Fleet;

const USAGE: &str = "\
Usage: fleet [options]
  --compact                open at 940x640 instead of 1360x860
  --theme <light|dark>     override the system appearance
  --connect <machines.json> read these machines over SSH, with nothing installed on them
  --discover               print a machines file for this Tailscale network, then exit
  --live <file.json>       show real readings from a file and follow it as it changes
  --replay <file.json>     play recorded snapshots in a loop, such as a changing build queue
  --delta-status <file>    match saved Delta thread status metadata with --live runs
  --verify                 play and check the walkthrough in a real window, then exit
  --stills <dir>           write window-only stills at both sizes, light and dark; with
                           --live or --connect, three stills of the fleet as it is now
  --record <file.mp4>      record the walkthrough (needs ffmpeg)";

#[derive(Default)]
struct Options {
    compact: bool,
    theme: Option<ThemeMode>,
    live: Option<PathBuf>,
    replay: Option<PathBuf>,
    delta_status: Option<PathBuf>,
    connect: Option<PathBuf>,
    discover: bool,
    verify: bool,
    stills: Option<PathBuf>,
    record: Option<PathBuf>,
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--compact" => options.compact = true,
            "--theme" => {
                options.theme = Some(match value()?.as_str() {
                    "light" => ThemeMode::Light,
                    "dark" => ThemeMode::Dark,
                    other => return Err(format!("unknown theme `{other}`")),
                });
            }
            "--delta-status" => options.delta_status = Some(value()?.into()),
            "--live" => options.live = Some(value()?.into()),
            "--replay" => options.replay = Some(value()?.into()),
            "--connect" => options.connect = Some(value()?.into()),
            "--discover" => options.discover = true,
            "--verify" => options.verify = true,
            "--stills" => options.stills = Some(value()?.into()),
            "--record" => options.record = Some(value()?.into()),
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown option `{other}`\n{USAGE}")),
        }
    }
    let real = [&options.live, &options.connect, &options.replay]
        .into_iter()
        .flatten()
        .count();
    if options.delta_status.is_some() && (options.live.is_none() || options.discover) {
        return Err("--delta-status requires --live".into());
    }
    if real > 1 {
        return Err("choose one of --live, --connect and --replay".into());
    }
    if real > 0 && (options.verify || options.record.is_some()) {
        return Err("the walkthrough only knows the synthetic fleet".into());
    }
    Ok(options)
}

fn main() {
    let options = parse_options().unwrap_or_else(|message| {
        eprintln!("fleet: {message}");
        std::process::exit(2);
    });
    if options.discover {
        let found = collect::discover().unwrap_or_else(|error| fail(&error));
        println!("{found}");
        return;
    }
    let cannot_use = |path: &Path, error: &str| -> ! {
        fail(&format!("cannot use {}: {error}", path.display()))
    };
    let hosts = options
        .connect
        .as_deref()
        .map(|path| collect::read_hosts(path).unwrap_or_else(|error| cannot_use(path, &error)));
    let frames = options.replay.as_deref().map(|path| {
        std::fs::read_to_string(path)
            .map_err(|error| error.to_string())
            .and_then(|text| replay::parse(&text))
            .unwrap_or_else(|error| cannot_use(path, &error))
    });
    let live = match (&options.live, &hosts) {
        (Some(path), _) => Some(
            read_live(path, options.delta_status.as_deref())
                .unwrap_or_else(|error| cannot_use(path, &error)),
        ),
        (_, Some(hosts)) if options.stills.is_some() => Some(ask_all(hosts)),
        (_, Some(hosts)) => Some(Snapshot::of(hosts)),
        _ => None,
    };
    if let (Some(dir), Some(snapshot)) = (&options.stills, &live) {
        let theme = options.theme.unwrap_or(ThemeMode::Dark);
        film::photograph(&snapshot.fleet(now()), dir, theme);
    } else if let Some(dir) = &options.stills {
        for (folder, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            if options.theme.is_none_or(|only| only == theme) {
                film::capture_stills(&dir.join(folder), WIDE, theme);
                film::capture_stills(&dir.join(folder).join("compact"), COMPACT, theme);
                film::capture_queues(&dir.join(folder).join("queues"), WIDE, theme);
                film::capture_settings(&dir.join(folder), theme);
                film::capture_queues(&dir.join(folder).join("queues-compact"), COMPACT, theme);
            }
        }
    }
    if let Some(file) = &options.record {
        film::record(file, options.theme.unwrap_or(ThemeMode::Dark));
    }
    if options.stills.is_none() && options.record.is_none() {
        open_window(options, live, hosts, frames);
    }
}

fn mode_of(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn fail(message: &str) -> ! {
    eprintln!("fleet: {message}");
    std::process::exit(1);
}

/// Ask every machine once, side by side.
fn ask_all(hosts: &[Host]) -> Snapshot {
    let mut snapshot = Snapshot::of(hosts);
    let answers: Vec<_> = std::thread::scope(|scope| {
        let asked: Vec<_> = hosts
            .iter()
            .map(|host| scope.spawn(|| (collect::ask(host), now())))
            .collect();
        asked
            .into_iter()
            .map(|asked| asked.join().unwrap_or((Err("No usable answer".into()), 0)))
            .collect()
    });
    for (host, (answer, at)) in hosts.iter().zip(answers) {
        snapshot.record(host, answer, at);
    }
    snapshot
}

/// Keep asking every machine, each at its own pace, so a slow one never holds up the others.
fn watch(hosts: Vec<Host>, snapshot: Snapshot, app: &Entity<FleetApp>, cx: &mut App) {
    const ROUND: Duration = Duration::from_secs(15);
    let snapshot = Rc::new(RefCell::new(snapshot));
    let view = app.read(cx).host().downgrade();
    for host in hosts {
        let (snapshot, view) = (Rc::clone(&snapshot), view.clone());
        cx.spawn(async move |cx| {
            loop {
                let asked = host.clone();
                let (answer, at) = cx
                    .background_spawn(async move { (collect::ask(&asked), now()) })
                    .await;
                snapshot.borrow_mut().record(&host, answer, at);
                let fleet = snapshot.borrow().fleet(now());
                if view.update(cx, |view, cx| view.refresh(fleet, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(ROUND).await;
            }
        })
        .detach();
    }
    // Ages keep counting between answers.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let fleet = snapshot.borrow().fleet(now());
            if view.update(cx, |view, cx| view.refresh(fleet, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

fn read_live(path: &Path, status: Option<&Path>) -> Result<Snapshot, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    match status {
        None => Snapshot::parse(&text),
        Some(path) => {
            // A collector may replace the file while we read it. Take the modification time
            // from the same open file so old evidence never inherits a newer file's age.
            let Ok(file) = std::fs::File::open(path) else {
                return Snapshot::parse(&text);
            };
            let age = file
                .metadata()
                .and_then(|file| file.modified())
                .ok()
                .and_then(|at| SystemTime::now().duration_since(at).ok())
                .and_then(|age| u32::try_from(age.as_secs()).ok());
            let saved = std::io::read_to_string(file).unwrap_or_default();
            Snapshot::with_status(&text, &Saved::parse(&saved, age))
        }
    }
}

/// Read the file again every few seconds. While it cannot be read, the last good readings stay and
/// keep getting older, so the window never shows them as current.
fn follow(
    path: PathBuf,
    status: Option<PathBuf>,
    mut last: Snapshot,
    app: &Entity<FleetApp>,
    cx: &mut App,
) {
    let host = app.read(cx).host().downgrade();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let source = path.clone();
            let status = status.clone();
            let read = cx
                .background_spawn(async move { read_live(&source, status.as_deref()) })
                .await;
            if let Ok(mut snapshot) = read {
                snapshot.remember_queues(&last);
                last = snapshot;
            } else {
                last.clear_links();
            }
            let fleet = last.fleet(now());
            if host.update(cx, |host, cx| host.refresh(fleet, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Show one recorded snapshot after another, and start again after the last.
fn play(frames: Vec<Fleet>, app: &Entity<FleetApp>, cx: &mut App) {
    let host = app.read(cx).host().downgrade();
    cx.spawn(async move |cx| {
        for fleet in frames.iter().cycle().skip(1) {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let fleet = fleet.clone();
            if host.update(cx, |host, cx| host.refresh(fleet, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

fn open_window(
    options: Options,
    live: Option<Snapshot>,
    hosts: Option<Vec<Host>>,
    frames: Option<Vec<Fleet>>,
) {
    let (width, height) = if options.compact { COMPACT } else { WIDE };
    gpui_kit::application()
        .with_assets(ThinIcons)
        .run(move |cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            settings::init(settings::file().filter(|_| !options.verify), cx);
            cx.set_menus(app::menus());
            if !typeface_is_installed(cx) {
                eprintln!("fleet: IBM Plex Sans is not installed, so the system font is used");
            }
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some("Fleet".into());
            titlebar.traffic_light_position =
                Some(point(px(12.0), px((TOOLBAR_HEIGHT - 14.0) * 0.5)));
            let window_options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(860.0), px(560.0))),
                titlebar: Some(titlebar),
                ..TitleBar::window_options()
            };
            let theme = options.theme;
            let fleet = match (&live, &frames) {
                (Some(snapshot), _) => snapshot.fleet(now()),
                (_, Some(frames)) => frames[0].clone(),
                _ => fixture::fleet(),
            };
            let opening = gpui_kit::open_window(window_options, cx, move |window, cx| {
                let mode = theme.unwrap_or_else(|| mode_of(window.appearance()));
                set_theme(mode, Some(window), cx);
                if theme.is_none() {
                    window
                        .observe_window_appearance(|window, cx| {
                            set_theme(mode_of(window.appearance()), Some(window), cx);
                        })
                        .detach();
                }
                cx.new(|cx| FleetApp::new(fleet, window, cx))
            });
            cx.spawn(async move |cx| {
                let (window, app) = opening.await.expect("open the fleet window");
                cx.update(move |cx| {
                    cx.activate(true);
                    match (options.live, hosts, live) {
                        (Some(path), _, Some(snapshot)) => {
                            follow(path, options.delta_status, snapshot, &app, cx)
                        }
                        (_, Some(hosts), Some(snapshot)) => watch(hosts, snapshot, &app, cx),
                        _ => {}
                    }
                    if let Some(frames) = frames {
                        play(frames, &app, cx);
                    }
                    if options.verify {
                        verify(window, app, cx);
                    }
                });
            })
            .detach();
        });
}

/// Play the walkthrough in the real window. The camera runs on the real clock here.
fn verify(window: AnyWindowHandle, app: Entity<FleetApp>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let pause = Duration::from_millis(120);
        cx.background_executor().timer(pause * 3).await;
        let mut journey = cx.update(|cx| Journey::new(app.clone(), cx));
        let mut display_frames = true;
        for beat in script() {
            for act in beat.acts {
                cx.update_window(window, |_, window, cx| journey.act(*act, window, cx))
                    .expect("the window stays open while it is verified");
                cx.background_executor().timer(pause).await;
            }
            let mut waited = 0;
            while cx.update(|cx| app.read(cx).is_gliding(cx)) {
                waited += 1;
                assert!(waited < 80, "the camera arrives by itself");
                if waited > 30 {
                    // A hidden window, for example behind a locked screen, gets no display frames.
                    display_frames = false;
                    cx.update_window(window, |_, window, cx| window.render_frame(cx))
                        .expect("the window stays open while it is verified");
                }
                cx.background_executor().timer(pause / 4).await;
            }
            cx.update_window(window, |_, window, cx| journey.check(&beat, window, cx))
                .expect("the window stays open while it is verified");
            eprintln!("  ok  {}", beat.name);
            cx.background_executor().timer(pause).await;
        }
        let (typeface, size) = cx
            .update_window(window, |_, window, cx| {
                (typeface_is_installed(cx), window.viewport_size())
            })
            .expect("the window stays open while it is verified");
        journey
            .receipt
            .insert("ibm_plex_sans".into(), typeface.into());
        journey.receipt.insert(
            "camera_driven_by".into(),
            if display_frames {
                "the display"
            } else {
                "requested frames, because the window was not visible"
            }
            .into(),
        );
        journey.receipt.insert(
            "window".into(),
            format!("{:.0}x{:.0}", f32::from(size.width), f32::from(size.height)).into(),
        );
        println!(
            "{}",
            serde_json::to_string_pretty(&journey.receipt).expect("receipt is plain JSON")
        );
        cx.update(|cx| cx.quit());
    })
    .detach();
}
