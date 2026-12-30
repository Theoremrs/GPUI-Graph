//! Window-only stills and a silent recording, rendered offscreen by GPUI's Metal renderer.
//!
//! Drives the live app with real input and reads its framebuffer once per video frame. Nothing
//! outside this window is captured, and no screen-recording permission is needed. The pointer, key
//! hint and story line belong to the recorder. Captions have a separate strip beneath the app.

use std::io::Write as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, StyledExt as _, ThemeMode, h_flex, v_flex};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, HeadlessAppContext,
    IntoElement, ParentElement as _, PathBuilder, Pixels, Point, Render, SharedString, Styled as _,
    Window, WindowBounds, WindowOptions, canvas, div, point, px, size,
};

use crate::app::{FleetApp, bind_keys};
use crate::builds::{Build, BuildQueue, BuildState, Hold};
use crate::fixture;
use crate::host::Subject;
use crate::look::{ThinIcons, set_theme, typeface_is_installed};
use crate::settings::{self, SettingsView};
use crate::story::{Act, Beat, Journey, script};
use crate::telemetry::Fleet;

const FRAMES_PER_SECOND: usize = 30;
const FRAME_S: f32 = 1.0 / FRAMES_PER_SECOND as f32;

pub const WIDE: (f32, f32) = (1360.0, 860.0);
pub const COMPACT: (f32, f32) = (940.0, 640.0);

const CAPTION_HEIGHT: f32 = 56.0;

/// The app with the recorder's pointer and optional caption strip.
struct Stage {
    app: Entity<FleetApp>,
    pointer: Option<Point<Pixels>>,
    pressed: bool,
    key: Option<&'static str>,
    caption: Option<(&'static str, &'static str)>,
}

impl Render for Stage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (pointer, pressed) = (self.pointer, self.pressed);
        let (ink, paper) = (cx.theme().foreground, cx.theme().background);
        v_flex()
            .relative()
            .size_full()
            .child(div().flex_1().min_h_0().w_full().child(self.app.clone()))
            .children(self.caption.map(|(line, detail)| {
                h_flex()
                    .relative()
                    .w_full()
                    .h(px(CAPTION_HEIGHT))
                    .flex_shrink_0()
                    .justify_center()
                    .gap(px(16.0))
                    .border_t_1()
                    .border_color(cx.theme().title_bar_border)
                    .bg(paper)
                    .text_color(ink)
                    .child(div().text_size(px(19.0)).font_semibold().child(line))
                    .child(div().w(px(1.0)).h(px(18.0)).bg(cx.theme().title_bar_border))
                    .child(
                        div()
                            .text_size(px(17.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(detail),
                    )
                    .children(self.key.map(|key| {
                        div()
                            .absolute()
                            .right(px(20.0))
                            .px_2()
                            .py_1()
                            .rounded(cx.theme().radius)
                            .bg(ink.opacity(0.1))
                            .text_sm()
                            .child(key)
                    }))
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, (), window, _| {
                        if let Some(at) = pointer {
                            paint_pointer(at, pressed, window);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }
}

fn paint_pointer(at: Point<Pixels>, pressed: bool, window: &mut Window) {
    // A standard arrow, with its tip at the pointer position.
    const ARROW: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 16.0),
        (3.8, 12.6),
        (6.3, 18.2),
        (8.8, 17.1),
        (6.3, 11.6),
        (11.4, 11.3),
    ];
    let scale = if pressed { 1.05 } else { 1.25 };
    let outline: Vec<Point<Pixels>> = ARROW
        .iter()
        .map(|(x, y)| point(at.x + px(x * scale), at.y + px(y * scale)))
        .collect();
    let mut edge = PathBuilder::stroke(px(2.6));
    edge.add_polygon(&outline, true);
    if let Ok(path) = edge.build() {
        window.paint_path(path, gpui_kit::white());
    }
    let mut body = PathBuilder::fill();
    body.add_polygon(&outline, true);
    if let Ok(path) = body.build() {
        window.paint_path(path, gpui_kit::black());
    }
}

struct Shot {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// An app that draws without showing anything. It keeps no choices from an earlier run.
fn offscreen(theme: ThemeMode) -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(ThinIcons),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        settings::init(None, cx);
        set_theme(theme, None, cx);
        assert!(typeface_is_installed(cx), "IBM Plex Sans must be installed");
    });
    cx
}

fn offscreen_window((w, h): (f32, f32)) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Point::default(),
            size(px(w), px(h)),
        ))),
        focus: true,
        show: false,
        ..Default::default()
    }
}

/// The settings window, each page of it.
pub fn capture_settings(out_dir: &Path, theme: ThemeMode) {
    std::fs::create_dir_all(out_dir).expect("create the stills folder");
    let mut cx = offscreen(theme);
    let opening = cx.update(|cx| {
        gpui_kit::open_window(offscreen_window(settings::WINDOW), cx, |window, cx| {
            cx.new(|cx| SettingsView::new(window, cx))
        })
    });
    let (window, _) = cx
        .foreground_executor()
        .block_test(opening)
        .expect("open offscreen window");
    let path = out_dir.join("settings.png");
    cx.update_window(window, |_, window, cx| {
        for _ in 0..4 {
            window.render_frame(cx);
        }
    })
    .expect("offscreen window is open");
    cx.capture_screenshot(window)
        .expect("read the window's Metal framebuffer")
        .save(&path)
        .expect("write still");
    println!("  still {}", path.display());
}

struct Studio {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    stage: Entity<Stage>,
    journey: Journey,
}

impl Studio {
    fn open(fleet: &Fleet, (w, h): (f32, f32), theme: ThemeMode, recording: bool) -> Self {
        let h = if recording { h + CAPTION_HEIGHT } else { h };
        let mut cx = offscreen(theme);
        let fleet = fleet.clone();
        let opening = cx.update(move |cx| {
            gpui_kit::open_window(offscreen_window((w, h)), cx, move |window, cx| {
                let view = cx.new(|cx| {
                    let mut app = FleetApp::new(fleet, window, cx);
                    app.real_time = false;
                    app
                });
                cx.new(|_| Stage {
                    app: view,
                    pointer: None,
                    pressed: false,
                    key: None,
                    caption: recording.then_some(("", "")),
                })
            })
        });
        let (window, stage) = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open offscreen window");
        let journey = cx.update(|cx| Journey::new(stage.read(cx).app.clone(), cx));
        Self {
            cx,
            window,
            stage,
            journey,
        }
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut Journey, &mut Window, &mut App) -> R) -> R {
        let journey = &mut self.journey;
        self.cx
            .update_window(self.window, |_, window, cx| f(journey, window, cx))
            .expect("offscreen window is open")
    }

    fn dress(&mut self, change: impl FnOnce(&mut Stage)) {
        let stage = self.stage.clone();
        self.with(|_, _, cx| {
            stage.update(cx, |stage, cx| {
                change(stage);
                cx.notify();
            });
        });
    }

    fn photograph(&mut self) -> Shot {
        self.with(|_, window, cx| window.render_frame(cx));
        let image = self
            .cx
            .capture_screenshot(self.window)
            .expect("read the window's Metal framebuffer");
        Shot {
            width: image.width(),
            height: image.height(),
            rgba: image.into_raw(),
        }
    }

    fn save(&mut self, path: &Path) {
        self.with(|_, window, cx| window.render_frame(cx));
        self.cx
            .capture_screenshot(self.window)
            .expect("read the window's Metal framebuffer")
            .save(path)
            .expect("write still");
        println!("  still {}", path.display());
    }
}

/// Save stills of `fleet` as it is now: the whole of it, the machine to look at first, and the
/// placement preview.
pub fn photograph(fleet: &Fleet, out_dir: &Path, theme: ThemeMode) {
    std::fs::create_dir_all(out_dir).expect("create capture directory");
    let mut studio = Studio::open(fleet, WIDE, theme, false);
    for (name, key) in [
        ("fleet.png", None),
        ("preview.png", Some("cmd-p")),
        ("strained.png", Some("cmd-j")),
    ] {
        studio.with(|journey, window, cx| {
            if let Some(key) = key {
                window.press(key, cx);
            }
            journey.rest(window, cx);
        });
        studio.save(&out_dir.join(name));
    }
}

/// Play the walkthrough and save a still after each marked beat.
pub fn capture_stills(out_dir: &Path, viewport: (f32, f32), theme: ThemeMode) {
    std::fs::create_dir_all(out_dir).expect("create capture directory");
    let mut studio = Studio::open(&fixture::fleet(), viewport, theme, false);
    for beat in script() {
        for act in beat.acts {
            studio.with(|journey, window, cx| journey.act(*act, window, cx));
        }
        studio.with(|journey, window, cx| journey.check(&beat, window, cx));
        if let Some(name) = beat.still {
            studio.save(&out_dir.join(name));
        }
    }
}

/// Build queues as they are found: one, all of them, far too many, and one that changes.
pub fn capture_queues(out_dir: &Path, viewport: (f32, f32), theme: ThemeMode) {
    std::fs::create_dir_all(out_dir).expect("create the stills folder");
    let save = |studio: &mut Studio, name: &str| studio.save(&out_dir.join(name));
    let settle = |studio: &mut Studio| studio.with(|journey, window, cx| journey.rest(window, cx));
    let toggle = |studio: &mut Studio, machine: &str| {
        studio.with(|journey, _, cx| {
            let host = journey.app.read(cx).host().clone();
            host.update(cx, |host, cx| host.toggle_queue(machine, cx));
        });
        settle(studio);
    };

    let sample = fixture::fleet();
    let mut studio = Studio::open(&sample, viewport, theme, false);
    settle(&mut studio);
    studio.with(|journey, window, cx| {
        let host = journey.app.read(cx).host().read(cx);
        let mini = Subject::Machine(fixture::MINI.into());
        let card = host.placement_of(mini).expect("on the canvas");
        let frame = SharedString::from(format!("gwb-node-frame-{}", card.as_str()));
        window.right_click(frame, cx);
    });
    save(&mut studio, "01-menu.png");
    studio.with(|_, window, cx| window.press("escape", cx));
    toggle(&mut studio, fixture::MINI);
    save(&mut studio, "02-one-queue.png");
    for machine in sample.machines.iter().filter(|m| m.id != fixture::MINI) {
        toggle(&mut studio, &machine.id);
    }
    save(&mut studio, "03-every-queue.png");

    let mut messy = sample;
    for (machine, count) in messy.machines.iter().zip([50, 20, 5, 1, 0]) {
        let builds = (0..count)
            .map(|ix| Build {
                id: format!("{}-{ix}", machine.id),
                name: ["Search engine", "Gateway", "Handbook", "Site"][ix % 4].into(),
                state: match ix % 9 {
                    0 if ix == 0 => BuildState::Compiling,
                    5 => BuildState::Held(Hold::Disk),
                    _ => BuildState::Waiting,
                },
            })
            .collect();
        let queue = BuildQueue::Known {
            builds,
            current: machine.is_online(),
        };
        messy.builds.insert(machine.id.clone(), queue);
    }
    let mut studio = Studio::open(&messy, viewport, theme, false);
    settle(&mut studio);
    for machine in &messy.machines {
        toggle(&mut studio, &machine.id);
    }
    save(&mut studio, "04-uneven-queues.png");
    studio.with(|_, window, cx| window.press("cmd-0", cx));
    settle(&mut studio);
    save(&mut studio, "05-everything-at-once.png");

    let recorded = crate::replay::parse(include_str!("../tests/fixtures/full-disk.json"))
        .expect("the recorded example is readable");
    let mut studio = Studio::open(&recorded[0], viewport, theme, false);
    settle(&mut studio);
    toggle(&mut studio, "mini");
    toggle(&mut studio, "ovh-1");
    for (ix, fleet) in recorded.iter().enumerate() {
        let fleet = fleet.clone();
        studio.with(|journey, _, cx| {
            let host = journey.app.read(cx).host().clone();
            host.update(cx, |host, cx| host.refresh(fleet, cx));
        });
        settle(&mut studio);
        save(&mut studio, &format!("06-full-disk-{}.png", ix + 1));
    }
}

/// Record the walkthrough as one continuous H.264 video.
pub fn record(out_file: &Path, theme: ThemeMode) {
    let mut film = Film {
        studio: Studio::open(&fixture::fleet(), WIDE, theme, true),
        encoder: None,
        frames: 0,
    };
    for beat in script().iter().filter(|beat| beat.hold > 0.0) {
        film.beat(beat, out_file);
    }
    film.finish();
    println!("  recorded {}", out_file.display());
}

/// Pipes raw frames to `ffmpeg`, so no intermediate images are written.
struct Film {
    studio: Studio,
    encoder: Option<Child>,
    frames: usize,
}

impl Film {
    fn beat(&mut self, beat: &Beat, out_file: &Path) {
        for act in beat.acts {
            let key = matches!(act, Act::Press("escape")).then_some("Esc");
            self.studio.dress(|stage| stage.key = key);
            match act {
                Act::PointAt(_) => {
                    let (from, to) = self.studio.with(|journey, window, cx| {
                        window.render_frame(cx);
                        let to = act.aim(window).expect("a pointing act has a target");
                        (journey.pointer, to)
                    });
                    for step in 1..=22 {
                        let t = step as f32 / 22.0;
                        let at = from + (to - from) * (t * t * (3.0 - 2.0 * t));
                        self.studio.with(|journey, window, cx| {
                            journey.pointer = at;
                            window.pointer_move(at, None, cx);
                        });
                        self.studio.dress(|stage| stage.pointer = Some(at));
                        self.shoot(out_file, 1);
                    }
                }
                Act::Click => {
                    self.studio.dress(|stage| stage.pressed = true);
                    self.shoot(out_file, 4);
                    self.studio
                        .with(|journey, window, cx| journey.act(*act, window, cx));
                    self.studio.dress(|stage| stage.pressed = false);
                }
                Act::Press(_) => {
                    self.studio
                        .with(|journey, window, cx| journey.act(*act, window, cx));
                    self.studio.dress(|stage| stage.pointer = None);
                    self.shoot(out_file, 9);
                }
            }
            self.follow_camera(out_file);
        }
        self.studio
            .with(|journey, window, cx| journey.check(beat, window, cx));
        // Show each caption only after checking its claims against the scene.
        self.studio.dress(|stage| {
            stage.key = None;
            stage.caption = Some((beat.line, beat.detail));
        });
        // Nothing moves while a viewer reads, so the settled frame is held rather than redrawn.
        let hold = (beat.hold * FRAMES_PER_SECOND as f32) as usize;
        let glance = hold.min(12);
        self.shoot(out_file, glance);
        // Then the pointer leaves, so it does not cover what there is to read.
        self.studio.dress(|stage| stage.pointer = None);
        self.shoot(out_file, hold - glance);
        println!(
            "  {} ({:.1} s)",
            beat.name,
            self.frames as f32 / FRAMES_PER_SECOND as f32
        );
    }

    fn follow_camera(&mut self, out_file: &Path) {
        self.studio.with(|_, window, cx| window.render_frame(cx));
        while self
            .studio
            .with(|journey, _, cx| journey.app.read(cx).is_gliding(cx))
        {
            self.studio.with(|journey, _, cx| {
                journey
                    .app
                    .update(cx, |app, cx| app.advance_camera(FRAME_S, cx));
            });
            self.shoot(out_file, 1);
        }
    }

    fn shoot(&mut self, out_file: &Path, copies: usize) {
        let shot = self.studio.photograph();
        let encoder = self.encoder.get_or_insert_with(|| {
            let size = format!("{}x{}", shot.width, shot.height);
            let rate = FRAMES_PER_SECOND.to_string();
            Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-f", "rawvideo"])
                .args(["-pix_fmt", "rgba", "-s", &size, "-r", &rate, "-i", "-"])
                .args(["-an", "-vf", "scale=2040:-2:flags=lanczos,format=yuv420p"])
                .args(["-c:v", "libx264", "-preset", "medium", "-crf", "17"])
                .args(["-movflags", "+faststart"])
                .arg(out_file)
                .stdin(Stdio::piped())
                .spawn()
                .expect("recording needs ffmpeg on PATH")
        });
        let pipe = encoder.stdin.as_mut().expect("encoder accepts frames");
        for _ in 0..copies {
            pipe.write_all(&shot.rgba).expect("send frame to ffmpeg");
        }
        self.frames += copies;
    }

    fn finish(self) {
        let mut encoder = self.encoder.expect("at least one frame");
        drop(encoder.stdin.take());
        let status = encoder.wait().expect("ffmpeg exits");
        assert!(status.success(), "ffmpeg failed: {status}");
    }
}
