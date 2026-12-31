//! Real GPUI pointer and keyboard driver for the scripted Git walkthrough (§1, §4, §5, §11).
//!
//! Dispatches only real `TestWindowExt` / `TestEventExt` inputs — zero hardcoded coordinates and
//! zero direct state mutations for user actions.

use gpui_graph::ViewportTransform;
use gpui_graph_history::navigation::Location;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{App, Entity, MouseButton, Pixels, Point, ScrollDelta, Window, point, px};
use serde_json::{Map, Value};

use crate::app::FleetApp;
use crate::fixture;

use super::timings::{RefreshStateSnapshot, TimingRecorder};

/// A single real user input act in the Git journey.
#[derive(Debug, Clone, Copy)]
pub enum Act {
    /// Move the pointer to the observed center of a `.test_support()` element.
    PointAt(&'static str),
    /// Left-click at the current pointer position.
    Click,
    /// Click `button` directly if currently visible; otherwise open `menu` first, then click `menu_button`.
    /// Lets one script operate identically in wide (toolbar button) and compact (overflow menu) layouts.
    ClickOrMenu {
        button: &'static str,
        menu: &'static str,
        menu_button: &'static str,
    },
    /// Scroll `container` using real wheel events until `target` is unobscured inside `container`.
    RevealIn {
        container: &'static str,
        target: &'static str,
    },
    /// Press a named GPUI keybinding (`cmd-k`, `enter`, `d`, `g`, `h`, `i`, `cmd-[`, `escape`, ...).
    Press(&'static str),
    /// Type literal text into the currently focused text input (`window.input`).
    Type(&'static str),
    /// Replace focused input contents via keyboard (`secondary-a`, `backspace`) before typing.
    ClearInput,
    /// Dispatch a real wheel scroll event (`ScrollDelta::Pixels`) over an observed scroll container.
    /// Negative `dy` scrolls downward in GPUI.
    Scroll { id: &'static str, dx: f32, dy: f32 },
}

impl Act {
    /// Short human-readable key badge for video recordings.
    pub fn key_badge(self) -> Option<&'static str> {
        match self {
            Self::Press("cmd-k") => Some("⌘K"),
            Self::Press("cmd-[") => Some("⌘["),
            Self::Press("cmd-]") => Some("⌘]"),
            Self::Press("cmd--") => Some("⌘-"),
            Self::Press("cmd-=") => Some("⌘="),
            Self::Press("cmd-0") => Some("⌘0"),
            Self::Press("enter") => Some("Return"),
            Self::Press("escape") => Some("Esc"),
            Self::Press("down") => Some("↓"),
            Self::Press("up") => Some("↑"),
            Self::Press("left") => Some("←"),
            Self::Press("right") => Some("→"),
            Self::Press("d") => Some("D"),
            Self::Press("g") => Some("G"),
            Self::Press("h") => Some("H"),
            Self::Press("i") => Some("I"),
            Self::ClearInput => Some("⌘A ⌫"),
            _ => None,
        }
    }
}

/// One verified step of the Git journey, shared by `--verify-git`, `--stills-git`, `--record-git`,
/// and headless integration tests.
pub struct Beat {
    pub name: &'static str,
    pub line: &'static str,
    pub detail: &'static str,
    pub acts: &'static [Act],
    pub still: Option<&'static str>,
    /// Seconds to hold in the video recording (`0.0` omits the caption hold while still executing
    /// every act seamlessly inside the continuous film).
    pub hold: f32,
    /// Optional `(act_index, bucket_name)` measuring ONLY that single isolated real input to
    /// settled visible frame (zero inter-act pacing pauses included).
    pub timed_act: Option<(usize, &'static str)>,
    pub check: fn(&mut GitJourney, &mut Window, &mut App),
}

/// Saved Git location, camera, and scroll metrics for Back/Forward comparisons.
#[derive(Debug, Clone)]
pub struct SavedCheckpoint {
    pub location: Location,
    pub camera: ViewportTransform,
    pub details_scroll_y: f32,
    pub history_scroll_y: f32,
    pub leading_path: Option<String>,
}

/// Live state carried across beats during a single Git journey run.
pub struct GitJourney {
    pub app: Entity<FleetApp>,
    pub pointer: Point<Pixels>,
    pub receipt: Map<String, Value>,
    pub timings: TimingRecorder,
    pub saved_refresh: Option<RefreshStateSnapshot>,
    pub saved_collapsed: Option<RefreshStateSnapshot>,
    pub saved_checkpoint: Option<SavedCheckpoint>,
}

impl GitJourney {
    pub fn new(app: Entity<FleetApp>, _cx: &App) -> Self {
        Self {
            app,
            pointer: point(px(600.0), px(420.0)),
            receipt: Map::new(),
            timings: TimingRecorder::default(),
            saved_refresh: None,
            saved_collapsed: None,
            saved_checkpoint: None,
        }
    }

    /// Dispatch one real GPUI pointer, keyboard, or scroll event.
    pub fn act(&mut self, act: Act, window: &mut Window, cx: &mut App) {
        window.render_frame(cx);
        match act {
            Act::PointAt(id) => {
                let target = window.find(id).bounds().center();
                self.pointer = target;
                window.pointer_move(target, None, cx);
            }
            Act::Click => {
                window.pointer_down(self.pointer, MouseButton::Left, cx);
                window.pointer_up(self.pointer, MouseButton::Left, cx);
            }
            Act::ClickOrMenu {
                button,
                menu,
                menu_button,
            } => {
                if let Some(el) = window.try_find(button).filter(|e| e.visible()) {
                    let pt = el.bounds().center();
                    self.pointer = pt;
                    window.pointer_move(pt, None, cx);
                    window.pointer_down(pt, MouseButton::Left, cx);
                    window.pointer_up(pt, MouseButton::Left, cx);
                } else {
                    let menu_pt = window.find(menu).bounds().center();
                    self.pointer = menu_pt;
                    window.pointer_move(menu_pt, None, cx);
                    window.pointer_down(menu_pt, MouseButton::Left, cx);
                    window.pointer_up(menu_pt, MouseButton::Left, cx);
                    window.render_frame(cx);
                    let btn_pt = window.find(menu_button).bounds().center();
                    self.pointer = btn_pt;
                    window.pointer_move(btn_pt, None, cx);
                    window.pointer_down(btn_pt, MouseButton::Left, cx);
                    window.pointer_up(btn_pt, MouseButton::Left, cx);
                }
            }
            Act::RevealIn { container, target } => {
                for _ in 0..14 {
                    window.render_frame(cx);
                    let cb = window.find(container).bounds();
                    if let Some(el) = window.try_find(target) {
                        let b = el.bounds();
                        let inside_y =
                            b.top() >= cb.top() + px(4.0) && b.bottom() <= cb.bottom() - px(4.0);
                        if el.visible() && inside_y {
                            break;
                        }
                        let dy = if b.top() < cb.top() + px(4.0) {
                            160.0
                        } else {
                            -160.0
                        };
                        self.pointer = cb.center();
                        window.scroll(container, ScrollDelta::Pixels(point(px(0.0), px(dy))), cx);
                    } else {
                        self.pointer = cb.center();
                        window.scroll(
                            container,
                            ScrollDelta::Pixels(point(px(0.0), px(-160.0))),
                            cx,
                        );
                    }
                }
            }
            Act::Press(key) => {
                window.press(key, cx);
            }
            Act::Type(text) => {
                window.input(text, cx);
            }
            Act::ClearInput => {
                window.press("secondary-a", cx);
                window.render_frame(cx);
                window.press("backspace", cx);
            }
            Act::Scroll { id, dx, dy } => {
                let center = window.find(id).bounds().center();
                self.pointer = center;
                window.scroll(id, ScrollDelta::Pixels(point(px(dx), px(dy))), cx);
            }
        }
    }

    /// Whether async background work (search indexing or local Git diff/load) is still in flight.
    pub fn is_busy(&self, cx: &App) -> bool {
        let app = self.app.read(cx);
        app.git.loading
            || matches!(
                app.palette.status(),
                gpui_graph_history::search::SearchOverallStatus::Indexing { .. }
            )
    }

    /// Let camera glides and deferred layout measurements settle.
    pub fn rest(&self, window: &mut Window, cx: &mut App) {
        window.render_frame(cx);
        for _ in 0..60 {
            if !self.app.read(cx).is_gliding(cx) {
                break;
            }
            self.app
                .update(cx, |app, cx| app.advance_camera(1.0 / 30.0, cx));
            window.render_frame(cx);
        }
        for _ in 0..3 {
            window.render_frame(cx);
        }
    }

    /// Run beat assertions and cross-cutting invariants, then record pass in the JSON receipt.
    pub fn check(&mut self, beat: &Beat, window: &mut Window, cx: &mut App) {
        self.rest(window, cx);
        (beat.check)(self, window, cx);
        self.assert_read_only_invariants(window, cx);
        self.receipt.insert(beat.name.into(), "passed".into());
    }

    /// Invariants that must hold after EVERY beat (§1, §2, §9, acceptance.json):
    /// - Zero builds/jobs dispatched or sample Compute mutations.
    /// - Window chrome stays inside viewport bounds without collapsing canvas/drawer to zero.
    fn assert_read_only_invariants(&self, window: &Window, cx: &App) {
        let app = self.app.read(cx);
        assert_eq!(
            app.host().read(cx).fleet,
            fixture::fleet(),
            "read-only Git and search interactions must never mutate Compute readings or start a build"
        );
        let vp = window.viewport_size();
        assert!(
            f32::from(vp.width) >= 860.0 && f32::from(vp.height) >= 560.0,
            "unexpected window viewport: {vp:?}"
        );
        let search_btn = window.find("universal-search").bounds();
        assert!(
            search_btn.size.width > px(16.0) && search_btn.right() <= vp.width + px(1.0),
            "universal-search clipped out of toolbar: {search_btn:?} in {vp:?}"
        );
        if app.git.active
            && let Some(canvas) = window.try_find("git-canvas")
        {
            assert!(
                canvas.bounds().size.width > px(120.0),
                "git-canvas collapsed: {:?}",
                canvas.bounds()
            );
        }
    }

    /// Capture the current Details-drawer refresh snapshot for §11 scroll-preservation proofs.
    pub fn capture_refresh_snapshot(&self, cx: &App) -> RefreshStateSnapshot {
        let app = self.app.read(cx);
        let source = app.git.source().expect("active Git source");
        let anchor = app.inspector.anchor();
        RefreshStateSnapshot {
            tip: source.tip.clone(),
            commit_count: source.commits.len(),
            key: app.git.location.key.clone(),
            is_details_tab: app.git.location.tab == gpui_graph_history::navigation::Tab::Details,
            files_open: app.git.location.files_open,
            expanded_files: app.git.location.expanded_files.clone(),
            details_scroll_y: anchor.details_scroll_y(),
            details_section: anchor.details_section().map(str::to_owned),
            leading_path: anchor.leading_path().map(str::to_owned),
            leading_path_offset_px: anchor.leading_path_offset_px(),
        }
    }

    /// Capture full Git location + camera + scroll anchor for Back/Forward proofs.
    pub fn capture_checkpoint(&self, cx: &App) -> SavedCheckpoint {
        let app = self.app.read(cx);
        let anchor = app.inspector.anchor();
        SavedCheckpoint {
            location: app.git.location.clone(),
            camera: app.graph.camera(cx),
            details_scroll_y: anchor.details_scroll_y(),
            history_scroll_y: anchor.history_scroll_y(),
            leading_path: anchor.leading_path().map(str::to_owned),
        }
    }

    /// Whether the current window is in compact layout (< 1100 px wide, per `src/app.rs`).
    pub fn is_compact(window: &Window) -> bool {
        f32::from(window.viewport_size().width) < 1100.0
    }
}
