//! Offscreen Metal capture and uninterrupted keyboard-first H.264 walkthrough recording.
//!
//! Mirrors `src/film.rs` so stills and video use the exact native Metal framebuffer with no
//! screen-recording permission required.

use std::io::Write as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme as _, StyledExt as _, ThemeMode, h_flex, v_flex};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, HeadlessAppContext,
    IntoElement, ParentElement as _, PathBuilder, Pixels, Point, Render, Styled as _, Window,
    WindowBounds, WindowOptions, canvas, div, point, px, size,
};

use crate::app::{FleetApp, bind_keys};
use crate::fixture;
use crate::look::{ThinIcons, set_theme, typeface_is_installed};
use crate::settings;

use super::journey::{Act, Beat, GitJourney};
use super::script::script;

const FRAMES_PER_SECOND: usize = 30;
const FRAME_S: f32 = 1.0 / FRAMES_PER_SECOND as f32;
const CAPTION_HEIGHT: f32 = 56.0;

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
                    .child(div().text_size(px(18.0)).font_semibold().child(line))
                    .child(div().w(px(1.0)).h(px(18.0)).bg(cx.theme().title_bar_border))
                    .child(
                        div()
                            .text_size(px(15.0))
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

struct Studio {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    stage: Entity<Stage>,
    journey: GitJourney,
}

impl Studio {
    fn open((w, h): (f32, f32), theme: ThemeMode, recording: bool) -> Self {
        let h = if recording { h + CAPTION_HEIGHT } else { h };
        let mut cx = offscreen(theme);
        let fleet = fixture::fleet();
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
            .expect("open offscreen Metal window");
        let journey = cx.update(|cx| GitJourney::new(stage.read(cx).app.clone(), cx));
        Self {
            cx,
            window,
            stage,
            journey,
        }
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut GitJourney, &mut Window, &mut App) -> R) -> R {
        let journey = &mut self.journey;
        self.cx
            .update_window(self.window, |_, window, cx| f(journey, window, cx))
            .expect("offscreen window stays open")
    }

    /// Pump queued GPUI tasks and background search/load completions outside a window update.
    fn pump_async(&mut self) {
        self.cx.run_until_parked();
        for _ in 0..200 {
            let busy = self.cx.update(|cx| self.journey.is_busy(cx));
            if !busy {
                break;
            }
            self.cx.advance_clock(Duration::from_millis(5));
            std::thread::yield_now();
            self.cx.run_until_parked();
        }
        self.with(|_, window, cx| window.render_frame(cx));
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
            .expect("read Metal framebuffer");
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
            .expect("read Metal framebuffer")
            .save(path)
            .expect("write PNG still");
        println!("  still {}", path.display());
    }
}

struct Film {
    studio: Studio,
    encoder: Option<Child>,
    frames: usize,
}

impl Film {
    fn animate_pointer_to(&mut self, to: Point<Pixels>, out_file: &Path) {
        let from = self.studio.with(|journey, _, _| journey.pointer);
        for step in 1..=16 {
            let t = step as f32 / 16.0;
            let eased = t * t * (3.0 - 2.0 * t);
            let at = from + (to - from) * eased;
            self.studio.with(|journey, window, cx| {
                journey.pointer = at;
                window.pointer_move(at, None, cx);
            });
            self.studio.dress(|stage| stage.pointer = Some(at));
            self.shoot(out_file, 1);
        }
    }

    fn beat(&mut self, beat: &Beat, out_file: &Path) {
        for act in beat.acts {
            let badge = act.key_badge();
            self.studio.dress(|stage| stage.key = badge);
            match *act {
                Act::PointAt(id) => {
                    let to = self.studio.with(|_, window, cx| {
                        window.render_frame(cx);
                        window.find(id).bounds().center()
                    });
                    self.animate_pointer_to(to, out_file);
                }
                Act::Click => {
                    self.studio.dress(|stage| stage.pressed = true);
                    self.shoot(out_file, 3);
                    self.studio
                        .with(|journey, window, cx| journey.act(*act, window, cx));
                    self.studio.dress(|stage| stage.pressed = false);
                    self.shoot(out_file, 3);
                }
                Act::ClickOrMenu {
                    button,
                    menu,
                    menu_button,
                } => {
                    let visible_direct = self.studio.with(|_, window, cx| {
                        window.render_frame(cx);
                        window.try_find(button).is_some_and(|el| el.visible())
                    });
                    if visible_direct {
                        let to = self
                            .studio
                            .with(|_, window, _| window.find(button).bounds().center());
                        self.animate_pointer_to(to, out_file);
                        self.studio.dress(|stage| stage.pressed = true);
                        self.shoot(out_file, 3);
                        self.studio
                            .with(|journey, window, cx| journey.act(Act::Click, window, cx));
                        self.studio.dress(|stage| stage.pressed = false);
                    } else {
                        let menu_to = self
                            .studio
                            .with(|_, window, _| window.find(menu).bounds().center());
                        self.animate_pointer_to(menu_to, out_file);
                        self.studio.dress(|stage| stage.pressed = true);
                        self.shoot(out_file, 3);
                        self.studio
                            .with(|journey, window, cx| journey.act(Act::Click, window, cx));
                        self.studio.dress(|stage| stage.pressed = false);
                        self.shoot(out_file, 4);
                        let btn_to = self.studio.with(|_, window, cx| {
                            window.render_frame(cx);
                            window.find(menu_button).bounds().center()
                        });
                        self.animate_pointer_to(btn_to, out_file);
                        self.studio.dress(|stage| stage.pressed = true);
                        self.shoot(out_file, 3);
                        self.studio
                            .with(|journey, window, cx| journey.act(Act::Click, window, cx));
                        self.studio.dress(|stage| stage.pressed = false);
                    }
                    self.shoot(out_file, 4);
                }
                Act::RevealIn { container, .. } => {
                    let to = self.studio.with(|_, window, cx| {
                        window.render_frame(cx);
                        window.find(container).bounds().center()
                    });
                    self.animate_pointer_to(to, out_file);
                    self.studio
                        .with(|journey, window, cx| journey.act(*act, window, cx));
                    self.shoot(out_file, 6);
                }
                Act::Type(text) => {
                    self.studio.dress(|stage| stage.pointer = None);
                    for ch in text.chars() {
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        self.studio.with(|_, window, cx| window.input(s, cx));
                        self.shoot(out_file, 2);
                    }
                }
                Act::Scroll { id, .. } => {
                    let to = self.studio.with(|_, window, cx| {
                        window.render_frame(cx);
                        window.find(id).bounds().center()
                    });
                    self.animate_pointer_to(to, out_file);
                    self.studio
                        .with(|journey, window, cx| journey.act(*act, window, cx));
                    self.shoot(out_file, 8);
                }
                Act::Press(_) | Act::ClearInput => {
                    self.studio.dress(|stage| stage.pointer = None);
                    self.studio
                        .with(|journey, window, cx| journey.act(*act, window, cx));
                    self.shoot(out_file, 7);
                }
            }
            self.studio.pump_async();
            self.follow_camera(out_file);
        }

        self.studio.pump_async();
        self.studio
            .with(|journey, window, cx| journey.check(beat, window, cx));

        if beat.hold > 0.0 {
            self.studio.dress(|stage| {
                stage.key = None;
                stage.caption = Some((beat.line, beat.detail));
            });
            let hold = (beat.hold * FRAMES_PER_SECOND as f32) as usize;
            let glance = hold.min(10);
            self.shoot(out_file, glance);
            self.studio.dress(|stage| stage.pointer = None);
            self.shoot(out_file, hold.saturating_sub(glance));
            println!(
                "  {} ({:.1} s)",
                beat.name,
                self.frames as f32 / FRAMES_PER_SECOND as f32
            );
        }
    }

    fn follow_camera(&mut self, out_file: &Path) {
        self.studio.with(|_, window, cx| window.render_frame(cx));
        let mut steps = 0;
        while steps < 60
            && self
                .studio
                .with(|journey, _, cx| journey.app.read(cx).is_gliding(cx))
        {
            steps += 1;
            self.studio.with(|journey, _, cx| {
                journey
                    .app
                    .update(cx, |app, cx| app.advance_camera(FRAME_S, cx));
            });
            self.shoot(out_file, 1);
        }
    }

    fn shoot(&mut self, out_file: &Path, copies: usize) {
        if copies == 0 {
            return;
        }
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
        let mut encoder = self.encoder.expect("at least one video frame recorded");
        drop(encoder.stdin.take());
        let status = encoder.wait().expect("ffmpeg exits");
        assert!(status.success(), "ffmpeg failed: {status}");
    }
}

/// Run the full scripted Git journey offscreen via Metal:
/// - Writes clean window-only PNGs and `receipt.json` into `dir`.
/// - When `record == true`, also records one uninterrupted keyboard-first H.264 walkthrough
///   (`git-walkthrough.mp4`) into `dir`.
pub fn capture(dir: &Path, size: (f32, f32), theme: ThemeMode, record: bool) {
    std::fs::create_dir_all(dir).expect("create Git capture directory");

    // Pass 1: clean window-only PNGs + full assertion & honest isolated single-input receipt.
    let mut studio = Studio::open(size, theme, false);
    studio.pump_async();
    for beat in script() {
        for (ix, act) in beat.acts.iter().enumerate() {
            let timed_bucket = beat
                .timed_act
                .filter(|(idx, _)| *idx == ix)
                .map(|(_, bucket)| bucket);
            let t0 = timed_bucket.map(|_| Instant::now());
            studio.with(|journey, window, cx| journey.act(*act, window, cx));
            studio.pump_async();
            if let (Some(bucket), Some(start)) = (timed_bucket, t0) {
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                studio.with(|journey, _, _| journey.timings.record(bucket, elapsed_ms));
            }
        }
        studio.with(|journey, window, cx| journey.check(&beat, window, cx));
        if let Some(name) = beat.still {
            studio.save(&dir.join(name));
        }
    }
    let receipt_json = studio.with(|journey, window, cx| {
        let vp = window.viewport_size();
        journey.receipt.insert(
            "window".into(),
            format!("{:.0}x{:.0}", f32::from(vp.width), f32::from(vp.height)).into(),
        );
        journey.receipt.insert(
            "theme".into(),
            match theme {
                ThemeMode::Light => "light",
                ThemeMode::Dark => "dark",
            }
            .into(),
        );
        journey
            .receipt
            .insert("ibm_plex_sans".into(), typeface_is_installed(cx).into());
        journey.receipt.insert(
            "timing_methodology".into(),
            "Isolated single-act dispatch to settled offscreen frame (zero inter-act pacing pauses; see --bench-git for 100-iteration release benchmarks)".into(),
        );
        journey
            .receipt
            .insert("single_input_to_visible_ms".into(), journey.timings.to_json());
        serde_json::to_string_pretty(&journey.receipt).expect("receipt JSON")
    });
    let receipt_path = dir.join("receipt.json");
    std::fs::write(&receipt_path, &receipt_json).expect("write receipt.json");
    println!("  receipt {}", receipt_path.display());

    // Pass 2 (optional): one continuous, uninterrupted keyboard-first H.264 walkthrough.
    if record {
        let video_path = dir.join("git-walkthrough.mp4");
        let mut film = Film {
            studio: Studio::open(size, theme, true),
            encoder: None,
            frames: 0,
        };
        film.studio.pump_async();
        for beat in script() {
            film.beat(&beat, &video_path);
        }
        film.finish();
        println!("  recorded {}", video_path.display());
    }
}
