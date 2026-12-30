//! Window root: one toolbar, the fleet, and the detail pane. Owns the camera and the keyboard.
//!
//! Opening a machine moves the camera to it and remembers where the camera was. Going back to the
//! fleet returns it to exactly that place, with the same card selected and focused.

use std::time::Instant;

use gpui_graph::{
    CameraFit, CanvasLayoutResolver, CanvasRect, DesignExpression, DesignProfile,
    MeasuredCanvasMetrics, PlacementId, ViewportTransform,
};
use gpui_graph_canvas::{
    CanvasChrome, CanvasPalette, DragBy, GraphCanvasHost as _, GraphCanvasView, MinimapPresence,
    MinimapStyle,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    KeyBinding, Menu, MenuItem, ParentElement as _, Render, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, actions, div, prelude::FluentBuilder as _, px, rems,
};

use crate::host::{FleetHost, RUN_ROW_GAP, Subject, View};
use crate::look::strained;
use crate::machine;
use crate::settings::{self, OpenSettings};
use crate::telemetry::{Fleet, Origin};

pub const TOOLBAR_HEIGHT: f32 = 36.0;
const GLIDE_S: f32 = 0.38;
const FRAME: CameraFit = CameraFit {
    padding_px: 20.0,
    max_zoom: 1.3,
};

actions!(
    fleet,
    [
        StepBack,
        PreviewPlacement,
        NextAttention,
        ShowHistory,
        ShowMachines,
        ToggleBuildQueue,
        OpenMachine,
        ZoomIn,
        ZoomOut,
        FitFleet,
        Quit
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", StepBack, None),
        KeyBinding::new("cmd-p", PreviewPlacement, None),
        KeyBinding::new("ctrl-p", PreviewPlacement, None),
        // A menu shows the last one.
        KeyBinding::new("ctrl-b", ToggleBuildQueue, None),
        KeyBinding::new("cmd-b", ToggleBuildQueue, None),
        KeyBinding::new("cmd-1", ShowMachines, None),
        KeyBinding::new("cmd-2", ShowHistory, None),
        KeyBinding::new("cmd-j", NextAttention, None),
        KeyBinding::new("ctrl-j", NextAttention, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", FitFleet, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

#[allow(dead_code, reason = "tests have no menu bar")]
/// The menu bar, where the system has one.
pub fn menus() -> [Menu; 2] {
    [
        Menu::new("Fleet").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit Fleet", Quit),
        ]),
        Menu::new("View").items([
            MenuItem::action("Machines", ShowMachines),
            MenuItem::action("History", ShowHistory),
            MenuItem::separator(),
            MenuItem::action("Build Queue", ToggleBuildQueue),
            MenuItem::action("Needs Attention", NextAttention),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Fit to View", FitFleet),
        ]),
    ]
}

/// Where the camera was before a machine was opened.
#[derive(Debug, Clone, Copy)]
struct Home {
    transform: ViewportTransform,
    /// The viewport the whole fleet was framed in, unless someone had moved the camera.
    framed_in: Option<(f32, f32)>,
}

struct Glide {
    from: ViewportTransform,
    to: ViewportTransform,
    progress: f32,
    /// Return to framing the whole fleet once there.
    then_resume: Option<(f32, f32)>,
}

impl Glide {
    /// Zoom evenly to the eye, and pan in step with it so the picture never swings.
    fn now(&self) -> ViewportTransform {
        let t = self.progress.clamp(0.0, 1.0);
        if t >= 1.0 {
            return self.to;
        }
        let eased = t * t * (3.0 - 2.0 * t);
        let (from, to) = (self.from, self.to);
        let zoom = (from.zoom.ln() + (to.zoom.ln() - from.zoom.ln()) * eased).exp();
        let along = if (to.zoom - from.zoom).abs() < 1e-3 {
            eased
        } else {
            (zoom - from.zoom) / (to.zoom - from.zoom)
        };
        ViewportTransform::new(
            from.pan_x + (to.pan_x - from.pan_x) * along,
            from.pan_y + (to.pan_y - from.pan_y) * along,
            zoom,
        )
    }
}

fn is_compact(window: &Window) -> bool {
    f32::from(window.viewport_size().width) < 1100.0
}

fn profile(compact: bool) -> DesignProfile {
    let (minimap_width_px, minimap_height_px) = if compact {
        (128.0, 92.0)
    } else {
        (180.0, 128.0)
    };
    DesignProfile {
        profile_id: "fleet".into(),
        label: "Fleet".into(),
        minimap_width_px,
        minimap_height_px,
        semantic_zoom_compact_threshold: 0.87,
        row_gap_expr: DesignExpression::constant(RUN_ROW_GAP),
        // The host finds free places itself. Cards go wherever they are dragged, and pass over
        // each other on the way.
        constraints: Vec::new(),
        ..DesignProfile::compact_task()
    }
}

pub struct FleetApp {
    compact: bool,
    host: Entity<FleetHost>,
    canvas: Entity<GraphCanvasView<FleetHost>>,
    root_focus: FocusHandle,
    pane_focus: FocusHandle,
    shown: View,
    home: Option<Home>,
    other_camera: Option<Home>,
    glide: Option<Glide>,
    /// The open build queues this camera has followed.
    queues: Vec<String>,
    /// Where the camera was before the first queue was opened, and where that brought it.
    before_queues: Option<(Home, ViewportTransform)>,
    last_tick: Option<Instant>,
    /// Off while a recorder or test steps the camera itself.
    pub real_time: bool,
    _focus: Subscription,
}

impl FleetApp {
    pub fn new(fleet: Fleet, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let host = cx.new(|_| FleetHost::new(fleet));
        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(host.clone(), window, cx);
            let wires = host.read(cx).edge_presenter();
            view.register_edge_presenter(wires, cx);
            view.set_design_profile(profile(is_compact(window)), cx);
            view.set_chrome(
                CanvasChrome {
                    floating_controls: false,
                    minimap: MinimapPresence::WhenClipped,
                    minimap_style: MinimapStyle::Quiet,
                    expand_shortcut: None,
                    drag_by: DragBy::Node,
                    scroll: settings::current(cx).scroll,
                    focusable_nodes: true,
                    recessed_surface: true,
                },
                cx,
            );
            view.set_node_focus_radius(crate::cards::CARD_RADIUS, cx);
            view.set_camera_fit(Some(FRAME), cx);
            view
        });
        let root_focus = cx.focus_handle();
        window.focus(&root_focus, cx);
        let focus = cx.on_focus_lost(window, Self::recover_focus);
        cx.observe(&host, |_, _, cx| cx.notify()).detach();
        settings::on_change(cx, |app: &mut Self, cx| {
            let scroll = settings::current(cx).scroll;
            app.canvas
                .update(cx, |canvas, cx| canvas.set_scroll_gesture(scroll, cx));
        })
        .detach();
        Self {
            compact: is_compact(window),
            host,
            canvas,
            root_focus,
            pane_focus: cx.focus_handle(),
            shown: View::Fleet,
            home: None,
            other_camera: None,
            glide: None,
            queues: Vec::new(),
            before_queues: None,
            last_tick: None,
            real_time: true,
            _focus: focus,
        }
    }

    pub const fn host(&self) -> &Entity<FleetHost> {
        &self.host
    }

    pub const fn canvas(&self) -> &Entity<GraphCanvasView<FleetHost>> {
        &self.canvas
    }

    /// Whether the camera or a build is still on its way.
    pub fn is_gliding(&self, cx: &App) -> bool {
        self.glide.is_some() || self.host.read(cx).is_moving()
    }

    fn pane_width(window: &Window) -> f32 {
        if is_compact(window) { 308.0 } else { 348.0 }
    }

    fn recover_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.host.read(cx).selected_placement_id(cx);
        match selected {
            Some(placement_id) if self.shown == View::Fleet => {
                self.focus_card(&placement_id, window, cx);
            }
            _ if self.shown != View::Fleet => window.focus(&self.pane_focus, cx),
            _ => window.focus(&self.root_focus, cx),
        }
    }

    fn focus_card(&self, placement_id: &PlacementId, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| {
            canvas.focus_placement(placement_id, window, cx);
        });
    }

    /// Where the camera is, or will be once it has arrived.
    fn camera(&self, cx: &App) -> Home {
        if let Some(glide) = &self.glide {
            return Home {
                transform: glide.to,
                framed_in: glide.then_resume,
            };
        }
        let canvas = self.canvas.read(cx);
        Home {
            transform: canvas.transform(),
            framed_in: canvas
                .viewport_bounds()
                .filter(|_| canvas.frames_whole_graph())
                .map(|b| (b.size.width.into(), b.size.height.into())),
        }
    }

    fn project(&mut self, history: bool, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        if host.history().is_some() == history || host.fleet.origin != Origin::Synthetic {
            return;
        }
        let camera = self.home.take().unwrap_or_else(|| self.camera(cx));
        let other = self.other_camera.replace(camera);
        self.glide = None;
        self.shown = View::Fleet;
        self.host
            .update(cx, |host, cx| host.show_history(history, cx));
        self.canvas.update(cx, |canvas, cx| {
            canvas.projection_changed(window, cx);
            canvas.set_show_corner_minimap(true, cx);
            match other {
                Some(home) => match home.framed_in {
                    Some(size) => canvas.resume_framing(home.transform, size, cx),
                    None => canvas.set_transform(home.transform, cx),
                },
                None => canvas.reset_transform(cx),
            }
        });
        self.recover_focus(window, cx);
    }

    /// Follow a change of view with the camera and the focus, before this frame is laid out.
    fn follow_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.host.read(cx).view();
        if view == self.shown {
            return;
        }
        let was = std::mem::replace(&mut self.shown, view.clone());
        // In the narrowed view the minimap would cover the bottom runs.
        self.canvas.update(cx, |canvas, cx| {
            canvas.set_show_corner_minimap(view == View::Fleet, cx);
            // The pane is about one card.
            canvas.clear_multi_selection(cx);
        });
        if view == View::Fleet {
            if let Some(home) = self.home.take() {
                self.glide_to(home.transform, home.framed_in, cx);
            }
            if let Some(selected) = self.host.read(cx).selected_placement_id(cx) {
                self.focus_card(&selected, window, cx);
            }
            return;
        }
        if was == View::Fleet {
            self.home = Some(self.camera(cx));
        }
        if let Some(target) = self.machine_framing(window, cx) {
            self.glide_to(target, None, cx);
        }
        window.focus(&self.pane_focus, cx);
    }

    /// Bring a queue that was just opened into view, and go back once the last one is closed, unless
    /// someone has moved the camera since.
    fn follow_queues(&mut self, cx: &mut Context<Self>) {
        let open = self.host.read(cx).open_queues();
        if open == self.queues || self.shown != View::Fleet {
            return;
        }
        let was = std::mem::replace(&mut self.queues, open);
        let at = self
            .glide
            .as_ref()
            .map_or(self.canvas.read(cx).transform(), |glide| glide.to);
        if self.queues.is_empty() {
            if let Some((home, _)) = self.before_queues.take().filter(|(_, left)| *left == at) {
                self.glide_to(home.transform, home.framed_in, cx);
            }
            return;
        }
        let home = match self.before_queues.take() {
            // Someone moved the camera in the meantime, so that is where they want to be.
            Some((_, left)) if left != at => self.camera(cx),
            Some((home, _)) => home,
            None => self.camera(cx),
        };
        let to = if self.queues.len() > was.len() {
            self.queue_framing(at, cx)
        } else {
            None
        };
        self.before_queues = Some((home, to.unwrap_or(at)));
        if let Some(to) = to {
            self.glide_to(to, None, cx);
        }
    }

    /// The nearest camera that shows the open machines with their first builds. `None` when `at`
    /// already does.
    fn queue_framing(&self, at: ViewportTransform, cx: &App) -> Option<ViewportTransform> {
        /// Below this, cards are reduced to their summaries.
        const READABLE: f32 = 0.88;
        let view = self.canvas.read(cx).viewport_bounds()?;
        let (width, height) = (f32::from(view.size.width), f32::from(view.size.height));
        let room = |length: f32| length - FRAME.padding_px * 2.0;
        let host = self.host.read(cx);
        // As many builds as can be read at once, and never fewer than two.
        let span = (2..=6)
            .rev()
            .filter_map(|most| host.queues_span(most))
            .find(|span| room(width) / span.width >= READABLE)
            .or_else(|| host.queues_span(2))?;
        let zoom = at
            .zoom
            .min(room(width) / span.width)
            .min(room(height) / span.height)
            .max(gpui_graph::MIN_ZOOM);
        // Zoom about the middle of the view, then pan no further than it takes.
        let about = |pan: f32, middle: f32| middle - (middle - pan) * zoom / at.zoom;
        let settle = |pan: f32, start: f32, length: f32, view: f32| {
            let start_shows = FRAME.padding_px - start * zoom;
            let end_shows = view - FRAME.padding_px - (start + length) * zoom;
            pan.min(end_shows).max(start_shows)
        };
        let to = ViewportTransform::new(
            settle(about(at.pan_x, width * 0.5), span.x, span.width, width),
            settle(about(at.pan_y, height * 0.5), span.y, span.height, height),
            zoom,
        );
        let still = (to.pan_x - at.pan_x).abs() < 0.5
            && (to.pan_y - at.pan_y).abs() < 0.5
            && (to.zoom - at.zoom).abs() < 1e-3;
        (!still).then_some(to)
    }

    /// The camera that shows the open machine and its runs in the space beside the pane.
    fn machine_framing(&self, window: &Window, cx: &App) -> Option<ViewportTransform> {
        let host = self.host.read(cx);
        let open = host.open_machine()?.id.clone();
        let layout = self.canvas.read(cx).last_resolved_layout()?;
        let content = std::iter::once(Subject::Machine(open.clone()))
            .chain(
                host.fleet
                    .runs_on(&open)
                    .map(|run| Subject::Run(run.id.clone())),
            )
            .filter_map(|subject| layout.node_rects.get(host.placement_of(subject)?).copied())
            .reduce(|a, b| {
                let (x, y) = (a.x.min(b.x), a.y.min(b.y));
                CanvasRect::new(
                    x,
                    y,
                    a.right().max(b.right()) - x,
                    a.bottom().max(b.bottom()) - y,
                )
            })?;
        let room = window.viewport_size();
        let metrics = MeasuredCanvasMetrics {
            viewport_width: f32::from(room.width) - Self::pane_width(window),
            // A host can reserve space outside the app, e.g. a video caption.
            viewport_height: self
                .canvas
                .read(cx)
                .viewport_bounds()
                .map_or(f32::from(room.height) - TOOLBAR_HEIGHT, |b| {
                    f32::from(b.size.height)
                }),
            ..MeasuredCanvasMetrics::default()
        };
        Some(CanvasLayoutResolver::fit_transform(
            content, &metrics, FRAME,
        ))
    }

    fn glide_to(
        &mut self,
        to: ViewportTransform,
        then_resume: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        self.glide = Some(Glide {
            from: self.canvas.read(cx).transform(),
            to,
            progress: if cx.reduce_motion() { 1.0 } else { 0.0 },
            then_resume,
        });
        self.last_tick = None;
        self.advance_camera(0.0, cx);
    }

    /// Move a gliding camera on by `seconds`.
    pub fn advance_camera(&mut self, seconds: f32, cx: &mut Context<Self>) {
        let step = if cx.reduce_motion() {
            f32::MAX
        } else {
            seconds
        };
        self.host.update(cx, |host, cx| host.advance(step, cx));
        let Some(glide) = &mut self.glide else {
            return;
        };
        glide.progress += seconds / GLIDE_S;
        let (now, done, resume) = (glide.now(), glide.progress >= 1.0, glide.then_resume);
        if done {
            self.glide = None;
        }
        self.canvas.update(cx, |canvas, cx| {
            canvas.set_transform(now, cx);
            if let Some(viewport) = resume.filter(|_| done) {
                canvas.resume_framing(now, viewport, cx);
            }
        });
        cx.notify();
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_gliding(cx) || !self.real_time {
            self.last_tick = None;
            return;
        }
        let now = Instant::now();
        let elapsed = self
            .last_tick
            .replace(now)
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32());
        // A stalled frame should not make the camera jump.
        self.advance_camera(elapsed.min(0.05), cx);
        window.request_animation_frame();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = CanvasPalette::of(cx);
        let host = self.host.read(cx);
        let fleet = &host.fleet;
        let online = fleet.machines.iter().filter(|m| m.is_online()).count();
        let count = host.attention().len();
        let sample = fleet.origin == Origin::Synthetic;
        let history = host.history().is_some();
        let machines = fleet.machines.len();
        let runs = fleet.runs.len();
        let summary = format!(
            "{online} of {machines} {} {}, {runs} {}",
            if machines == 1 { "machine" } else { "machines" },
            if sample { "online" } else { "connected" },
            if runs == 1 { "run" } else { "runs" }
        );
        let (origin_icon, origin, spoken) = match &fleet.origin {
            Origin::Synthetic => {
                let time = fleet.taken_at.as_deref().expect("sample time");
                (
                    IconName::Clock,
                    format!("Sample data · {time}"),
                    format!("Sample at {time}. No real machine, account or agent is connected"),
                )
            }
            Origin::Live { from } => {
                let text = match &fleet.taken_at {
                    Some(time) => format!("From {from}, read at {time}"),
                    None => format!("{from} · No readings yet"),
                };
                (IconName::Radio, text.clone(), text)
            }
        };
        let zoom = self
            .canvas
            .update(cx, |canvas, cx| canvas.zoom_controls(cx));
        h_flex()
            .size_full()
            .pr_2()
            .gap_2()
            .text_xs()
            .text_color(palette.ink_muted)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(palette.ink)
                    .child("Fleet"),
            )
            .when(sample, |bar| {
                bar.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("fleet-machines")
                                .small()
                                .ghost()
                                .label("Machines")
                                .selected(!history)
                                .tooltip("Machines (⌘1)")
                                .on_click(
                                    cx.listener(|app, _, window, cx| {
                                        app.project(false, window, cx)
                                    }),
                                ),
                        )
                        .child(
                            Button::new("fleet-history")
                                .small()
                                .ghost()
                                .label("History")
                                .selected(history)
                                .tooltip("Sample conversations and checkouts (⌘2)")
                                .on_click(
                                    cx.listener(|app, _, window, cx| app.project(true, window, cx)),
                                ),
                        ),
                )
            })
            .when(!self.compact, |bar| {
                bar.child(div().truncate().child(summary))
            })
            .when(count > 0, |bar| {
                bar.child(
                    Button::new("fleet-open-strained")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::TriangleAlert).text_color(strained(cx)))
                        .label(format!("Needs attention · {count}"))
                        .tooltip(
                            "Next strained machine, waiting conversation or offline machine (⌘J)",
                        )
                        .on_click(cx.listener(|app, _, _, cx| app.next_attention(cx))),
                )
            })
            .child(div().flex_1())
            .child(
                h_flex()
                    .id("fleet-origin")
                    .aria_label(spoken)
                    .flex_shrink_0()
                    .gap_1()
                    .child(Icon::new(origin_icon).xsmall())
                    .child(origin)
                    .test_support(),
            )
            .child(zoom)
    }

    fn next_attention(&mut self, cx: &mut Context<Self>) {
        self.host.update(cx, |host, cx| host.next_attention(cx));
    }
}

impl Render for FleetApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = is_compact(window);
        if self.compact != compact {
            self.compact = compact;
            self.canvas.update(cx, |canvas, cx| {
                canvas.set_design_profile(profile(compact), cx);
            });
        }
        self.follow_view(window, cx);
        self.follow_queues(cx);
        self.tick(window, cx);
        let in_motion = self.host.read(cx).machines_in_motion();
        machine::forget_moved(|id| in_motion.contains(id), window, cx);
        let pane = self.host.update(cx, |host, cx| host.pane(cx));
        let toolbar = self.toolbar(cx);
        let theme = cx.theme();
        let (background, foreground, border) =
            (theme.background, theme.foreground, theme.title_bar_border);
        v_flex()
            .id("fleet-root")
            .track_focus(&self.root_focus)
            .size_full()
            .bg(background)
            .text_color(foreground)
            .on_action(
                cx.listener(|app, _: &ShowHistory, window, cx| app.project(true, window, cx)),
            )
            .on_action(
                cx.listener(|app, _: &ShowMachines, window, cx| app.project(false, window, cx)),
            )
            .on_action(cx.listener(|app, _: &StepBack, window, cx| {
                if app
                    .canvas
                    .update(cx, |canvas, cx| canvas.clear_multi_selection(cx))
                {
                    return;
                }
                if !app.host.update(cx, |host, cx| host.step_back(cx)) {
                    app.project(false, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &PreviewPlacement, window, cx| {
                app.project(false, window, cx);
                app.host.update(cx, |host, cx| host.toggle_preview(cx));
            }))
            .on_action(cx.listener(|app, _: &ToggleBuildQueue, _, cx| {
                app.host.update(cx, |host, cx| {
                    if let Some(machine) = host.machine_in_hand() {
                        host.toggle_queue(&machine, cx);
                    }
                });
            }))
            .on_action(cx.listener(|app, _: &OpenMachine, _, cx| {
                app.host.update(cx, |host, cx| {
                    if let Some(machine) = host.machine_in_hand() {
                        host.open(View::Machine(machine), cx);
                    }
                });
            }))
            .on_action(cx.listener(|app, _: &NextAttention, _, cx| app.next_attention(cx)))
            .on_action(cx.listener(|app, _: &ZoomIn, _, cx| {
                app.canvas.update(cx, |canvas, cx| canvas.zoom_by(1.18, cx));
            }))
            .on_action(cx.listener(|app, _: &ZoomOut, _, cx| {
                app.canvas.update(cx, |canvas, cx| canvas.zoom_by(0.85, cx));
            }))
            .on_action(cx.listener(|app, _: &FitFleet, _, cx| {
                app.canvas
                    .update(cx, |canvas, cx| canvas.reset_transform(cx));
            }))
            .on_action(|_: &Quit, _, cx| cx.quit())
            .child(
                TitleBar::new()
                    .h(px(TOOLBAR_HEIGHT))
                    .border_color(border)
                    .child(toolbar),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(div().flex_1().min_w_0().h_full().child(self.canvas.clone()))
                    .children(pane.map(|pane| {
                        div()
                            .id("fleet-pane")
                            .track_focus(&self.pane_focus)
                            .w(px(Self::pane_width(window)))
                            .h_full()
                            .flex_shrink_0()
                            .border_l_1()
                            .border_color(border)
                            .pt(rems(0.125))
                            .child(pane)
                            .test_support()
                    })),
            )
    }
}
