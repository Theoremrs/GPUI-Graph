//! Window root: one 36-unit toolbar, Git and Compute peer canvases, universal search,
//! and full-height inspector split layout. Owns cameras, navigation history, focus, and keyboard.

#[path = "app/git_graph.rs"]
mod git_graph;
#[path = "app/inspector.rs"]
mod inspector;
#[path = "app/palette.rs"]
mod palette;
#[path = "app/workspace.rs"]
mod workspace;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui_graph::{
    CameraFit, CanvasLayoutResolver, CanvasRect, DesignExpression, DesignProfile,
    MeasuredCanvasMetrics, PlacementId, ViewportTransform,
};
use gpui_graph_canvas::{
    CanvasChrome, CanvasPalette, DragBy, GraphCanvasHost as _, GraphCanvasView, MinimapPresence,
    MinimapStyle,
};
use gpui_graph_history::navigation::{EscapeAction, Feature, Lens, Tab, resolve_escape};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityInputHandler as _, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, Keystroke, Menu, MenuItem,
    MouseButton, MouseMoveEvent, ParentElement as _, Render, Role, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, actions, div, prelude::FluentBuilder as _, px,
    rems,
};

use crate::host::{FleetHost, RUN_ROW_GAP, Subject, View};
use crate::look::strained;
use crate::machine;
use crate::settings::{self, OpenSettings};
use crate::telemetry::{Fleet, Origin};

use self::git_graph::GitGraph;
use self::inspector::Inspector;
use self::palette::Palette;
use self::workspace::{
    ActivePopover, DRAWER_DEFAULT_COMPACT, DRAWER_DEFAULT_WIDE, DRAWER_MAX_WIDTH, DRAWER_MIN_WIDTH,
    GitState, MIN_CLEAR_CANVAS_SPLIT, MIN_CLEAR_CANVAS_WITH_DOCK, SEARCH_DOCK_WIDTH,
};

pub const TOOLBAR_HEIGHT: f32 = 36.0;
const GLIDE_S: f32 = 0.38;
const GIT_KEY_CONTEXT: &str = "GitWorkspace";
const GIT_CANVAS_KEY_CONTEXT: &str = "GitWorkspace GitCanvas";
const GIT_SHORTCUT_CONTEXT: &str = "GitWorkspace && !Input";
const GIT_CANVAS_SHORTCUT_CONTEXT: &str = "GitCanvas && !Input";
const NON_INPUT_CONTEXT: &str = "!Input";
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
        ShowGit,
        OpenSearch,
        NavigateBack,
        NavigateForward,
        OpenRepository,
        OpenZedExample,
        RefreshRepository,
        GitCommitsLens,
        GitDecisionsLens,
        GitHistoryTab,
        GitDetailsTab,
        GitStepUp,
        GitStepDown,
        GitStepOlder,
        GitStepNewer,
        GitActivateSelected,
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
        // Scoped to !Input so text fields and active IME compositions handle Escape before
        // shell-level Escape routing runs (§4).
        KeyBinding::new("escape", StepBack, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("cmd-k", OpenSearch, None),
        KeyBinding::new("cmd-[", NavigateBack, None),
        KeyBinding::new("cmd-]", NavigateForward, None),
        KeyBinding::new("cmd-o", OpenRepository, None),
        KeyBinding::new("cmd-r", RefreshRepository, None),
        KeyBinding::new("cmd-p", PreviewPlacement, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-p", PreviewPlacement, Some(NON_INPUT_CONTEXT)),
        // A menu shows the last one.
        KeyBinding::new("ctrl-b", ToggleBuildQueue, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("cmd-b", ToggleBuildQueue, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("cmd-1", ShowMachines, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("cmd-2", ShowHistory, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("cmd-j", NextAttention, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-j", NextAttention, Some(NON_INPUT_CONTEXT)),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", FitFleet, None),
        KeyBinding::new("cmd-q", Quit, None),
        // Scoped to GitWorkspace && !Input so text inputs (search, compare-base), composition,
        // and clipboard commands keep full priority over bare Git shortcuts (§4).
        KeyBinding::new("g", GitCommitsLens, Some(GIT_SHORTCUT_CONTEXT)),
        KeyBinding::new("d", GitDecisionsLens, Some(GIT_SHORTCUT_CONTEXT)),
        KeyBinding::new("h", GitHistoryTab, Some(GIT_SHORTCUT_CONTEXT)),
        KeyBinding::new("i", GitDetailsTab, Some(GIT_SHORTCUT_CONTEXT)),
        // Scoped to GitCanvas && !Input so focused buttons/disclosures in git-drawer keep native
        // Enter activation, git-history-scroll owns its own Up/Down/Enter, and Details keeps arrows.
        KeyBinding::new("up", GitStepUp, Some(GIT_CANVAS_SHORTCUT_CONTEXT)),
        KeyBinding::new("down", GitStepDown, Some(GIT_CANVAS_SHORTCUT_CONTEXT)),
        KeyBinding::new("left", GitStepOlder, Some(GIT_CANVAS_SHORTCUT_CONTEXT)),
        KeyBinding::new("right", GitStepNewer, Some(GIT_CANVAS_SHORTCUT_CONTEXT)),
        KeyBinding::new(
            "enter",
            GitActivateSelected,
            Some(GIT_CANVAS_SHORTCUT_CONTEXT),
        ),
    ]);
}

#[allow(dead_code, reason = "tests have no menu bar")]
/// The menu bar, where the system has one.
pub fn menus() -> [Menu; 3] {
    [
        Menu::new("GPUI Graph").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit GPUI Graph", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open Repository…", OpenRepository),
            MenuItem::action("Open Zed Example", OpenZedExample),
            MenuItem::separator(),
            MenuItem::action("Refresh Repository", RefreshRepository),
        ]),
        Menu::new("View").items([
            MenuItem::action("Search…", OpenSearch),
            MenuItem::separator(),
            MenuItem::action("Git", ShowGit),
            MenuItem::action("Machines", ShowMachines),
            MenuItem::action("Sample History", ShowHistory),
            MenuItem::separator(),
            MenuItem::action("Commits", GitCommitsLens),
            MenuItem::action("Decisions", GitDecisionsLens),
            MenuItem::action("History Tab", GitHistoryTab),
            MenuItem::action("Details Tab", GitDetailsTab),
            MenuItem::separator(),
            MenuItem::action("Back", NavigateBack),
            MenuItem::action("Forward", NavigateForward),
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

pub(super) struct Glide {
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

fn is_plain_escape(keystroke: &Keystroke) -> bool {
    keystroke.key == "escape"
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.platform
        && !keystroke.modifiers.function
        && !keystroke.modifiers.shift
}

fn is_input_focused(window: &Window) -> bool {
    window
        .context_stack()
        .iter()
        .any(|ctx| ctx.contains("Input"))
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

fn fleet_signature(fleet: &Fleet) -> (bool, usize, usize, Option<String>) {
    (
        fleet.origin == Origin::Synthetic,
        fleet.machines.len(),
        fleet.runs.len(),
        fleet.taken_at.clone(),
    )
}

pub struct FleetApp {
    compact: bool,
    pub(crate) git: GitState,
    pub(crate) graph: GitGraph,
    pub(crate) palette: Palette,
    pub(crate) inspector: Inspector,
    pub(super) host: Entity<FleetHost>,
    pub(super) canvas: Entity<GraphCanvasView<FleetHost>>,
    pub(super) root_focus: FocusHandle,
    pub(super) pane_focus: FocusHandle,
    pub(super) git_canvas_focus: FocusHandle,
    pub(super) git_drawer_focus: FocusHandle,
    pub(super) shown: View,
    home: Option<Home>,
    other_camera: Option<Home>,
    pub(super) glide: Option<Glide>,
    /// The open build queues this camera has followed.
    queues: Vec<String>,
    /// Where the camera was before the first queue was opened, and where that brought it.
    before_queues: Option<(Home, ViewportTransform)>,
    last_tick: Option<Instant>,
    last_fleet_sig: (bool, usize, usize, Option<String>),
    /// Off while a recorder or test steps the camera itself.
    pub real_time: bool,
    ime_escape_consumed: Rc<Cell<bool>>,
    _input_observer: Subscription,
    _ime_escape_interceptor: Subscription,
    _focus: Subscription,
}

impl FleetApp {
    pub fn new(fleet: Fleet, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tracked_inputs: Rc<RefCell<Vec<WeakEntity<InputState>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let tracked_for_observer = Rc::clone(&tracked_inputs);
        let input_observer = cx.observe_new::<InputState>(move |_, _, cx| {
            let mut inputs = tracked_for_observer.borrow_mut();
            inputs.retain(|weak| weak.upgrade().is_some());
            inputs.push(cx.entity().downgrade());
        });

        let ime_escape_consumed = Rc::new(Cell::new(false));
        let consumed_for_interceptor = Rc::clone(&ime_escape_consumed);
        let window_handle = window.window_handle();
        let ime_escape_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != window_handle {
                return;
            }
            consumed_for_interceptor.set(false);
            if !is_plain_escape(&event.keystroke) {
                return;
            }
            let focused_composing = {
                let mut inputs = tracked_inputs.borrow_mut();
                inputs.retain(|weak| weak.upgrade().is_some());
                inputs.iter().filter_map(WeakEntity::upgrade).find(|input| {
                    let state = input.read(cx);
                    state.focus_handle(cx).is_focused(window) && state.is_composing()
                })
            };
            if let Some(input) = focused_composing {
                input.update(cx, |state, cx| state.unmark_text(window, cx));
                consumed_for_interceptor.set(true);
                cx.stop_propagation();
            }
        });

        let compact = is_compact(window);
        let last_fleet_sig = fleet_signature(&fleet);
        let host = cx.new(|_| FleetHost::new(fleet));
        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(host.clone(), window, cx);
            let wires = host.read(cx).edge_presenter();
            view.register_edge_presenter(wires, cx);
            view.set_design_profile(profile(compact), cx);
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
        let git = GitState::new(compact);
        let graph = GitGraph::new(window, cx);
        let palette = Palette::new(window, cx);
        let inspector = Inspector::new(cx);
        let root_focus = cx.focus_handle();
        window.focus(&root_focus, cx);
        let focus = cx.on_focus_lost(window, Self::recover_focus);
        cx.observe(&host, |app, host, cx| {
            let sig = fleet_signature(&host.read(cx).fleet);
            if sig != app.last_fleet_sig {
                app.last_fleet_sig = sig;
                app.refresh_search(cx);
            }
            cx.notify();
        })
        .detach();
        settings::on_change(cx, |app: &mut Self, cx| {
            let scroll = settings::current(cx).scroll;
            app.canvas
                .update(cx, |canvas, cx| canvas.set_scroll_gesture(scroll, cx));
        })
        .detach();
        Self {
            compact,
            git,
            graph,
            palette,
            inspector,
            host,
            canvas,
            root_focus,
            pane_focus: cx.focus_handle(),
            git_canvas_focus: cx.focus_handle(),
            git_drawer_focus: cx.focus_handle(),
            shown: View::Fleet,
            home: None,
            other_camera: None,
            glide: None,
            queues: Vec::new(),
            before_queues: None,
            last_tick: None,
            last_fleet_sig,
            real_time: true,
            ime_escape_consumed,
            _input_observer: input_observer,
            _ime_escape_interceptor: ime_escape_interceptor,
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
        !self.git.active && (self.glide.is_some() || self.host.read(cx).is_moving())
    }

    fn pane_width(window: &Window) -> f32 {
        if is_compact(window) {
            DRAWER_DEFAULT_COMPACT
        } else {
            DRAWER_DEFAULT_WIDE
        }
    }

    fn effective_drawer_width(&self, window: &Window) -> f32 {
        let viewport_w = f32::from(window.viewport_size().width);
        let max_fit =
            (viewport_w - MIN_CLEAR_CANVAS_SPLIT).clamp(DRAWER_MIN_WIDTH, DRAWER_MAX_WIDTH);
        self.git
            .drawer_width
            .clamp(DRAWER_MIN_WIDTH, max_fit.min(DRAWER_MAX_WIDTH))
    }

    pub(super) fn recover_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.visible() && self.palette.focused(window, cx) {
            return;
        }
        if self.git.active {
            match self.git.location.tab {
                Tab::Details => window.focus(self.inspector.details_focus(), cx),
                Tab::History => window.focus(self.inspector.history_focus(), cx),
            }
            return;
        }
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

    pub(super) fn project(&mut self, history: bool, window: &mut Window, cx: &mut Context<Self>) {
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

    fn toolbar(
        &self,
        viewport_w: f32,
        drawer_overlay: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = CanvasPalette::of(cx);
        let git_active = self.git.active;
        let ultra_narrow = viewport_w < 900.0;
        let search_button = Button::new("universal-search")
            .small()
            .ghost()
            .selected(self.palette.visible())
            .aria_expanded(self.palette.visible())
            .accessibility_label("Search")
            .icon(IconName::Search)
            .when(!self.compact, |btn| btn.label("Search ⌘K"))
            .tooltip("Search commits, decisions, files, machines and runs (⌘K)")
            .on_click(cx.listener(|app, _, window, cx| app.open_search(window, cx)));

        let feature_switch = h_flex()
            .id("feature-switch")
            .role(Role::TabList)
            .aria_label("Workspace feature")
            .gap_1()
            .child(
                Button::new("git-mode")
                    .when(ultra_narrow, |b| b.xsmall())
                    .when(!ultra_narrow, |b| b.small())
                    .ghost()
                    .role(Role::Tab)
                    .label("Git")
                    .selected(git_active)
                    .aria_selected(git_active)
                    .tooltip("Git history and decisions")
                    .on_click(cx.listener(|app, _, window, cx| app.set_feature(true, window, cx))),
            )
            .child(
                Button::new("compute-mode")
                    .when(ultra_narrow, |b| b.xsmall())
                    .when(!ultra_narrow, |b| b.small())
                    .ghost()
                    .role(Role::Tab)
                    .label("Compute")
                    .selected(!git_active)
                    .aria_selected(!git_active)
                    .tooltip("Compute machines and runs (⌘1)")
                    .on_click(cx.listener(|app, _, window, cx| app.set_feature(false, window, cx))),
            );

        if git_active {
            let full_source_label = self.git_source_label();
            let source_label = if self.compact {
                self.git_source_label_compact()
            } else {
                full_source_label.clone()
            };
            let lens = self.git.location.lens;
            let zoom = self.graph.zoom_controls(cx);
            let show_replay = self.git.example_loaded && !self.git.example_replayed;
            let show_reset = self.git.example_loaded && self.git.example_replayed;
            let source_menu_open = self.git.active_popover == Some(ActivePopover::SourceMenu);
            let overflow_open = matches!(
                self.git.active_popover,
                Some(ActivePopover::OverflowMenu | ActivePopover::ComparePicker)
            );

            return h_flex()
                .id("fleet-toolbar")
                .role(Role::Toolbar)
                .aria_label("GPUI Graph toolbar")
                .size_full()
                .pr_2()
                .when(self.compact, |bar| bar.gap_1())
                .when(!self.compact, |bar| bar.gap_2())
                .text_xs()
                .text_color(palette.ink_muted)
                .child(
                    div()
                        .flex_shrink_0()
                        .when(ultra_narrow, |t| t.text_xs())
                        .when(!ultra_narrow, |t| t.text_sm())
                        .font_semibold()
                        .text_color(palette.ink)
                        .child("GPUI Graph"),
                )
                .child(feature_switch)
                .child(
                    Button::new("git-source-menu")
                        .when(ultra_narrow, |b| b.xsmall())
                        .when(!ultra_narrow, |b| b.small())
                        .ghost()
                        .selected(source_menu_open)
                        .aria_expanded(source_menu_open)
                        .accessibility_label(full_source_label)
                        .icon(IconName::GitBranch)
                        .label(source_label)
                        .tooltip("Switch repository, ref, or open Zed example")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.git.active_popover =
                                if app.git.active_popover == Some(ActivePopover::SourceMenu) {
                                    None
                                } else {
                                    Some(ActivePopover::SourceMenu)
                                };
                            cx.notify();
                        })),
                )
                .child(
                    h_flex()
                        .id("git-lens-switch")
                        .role(Role::TabList)
                        .aria_label("Git graph lens")
                        .gap_1()
                        .child(
                            Button::new("git-commits")
                                .when(ultra_narrow, |b| b.xsmall())
                                .when(!ultra_narrow, |b| b.small())
                                .ghost()
                                .role(Role::Tab)
                                .label("Commits")
                                .selected(lens == Lens::Commits)
                                .aria_selected(lens == Lens::Commits)
                                .tooltip("Commits lens (G)")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.git_lens(Lens::Commits, window, cx);
                                })),
                        )
                        .child(
                            Button::new("git-decisions")
                                .when(ultra_narrow, |b| b.xsmall())
                                .when(!ultra_narrow, |b| b.small())
                                .ghost()
                                .role(Role::Tab)
                                .label("Decisions")
                                .selected(lens == Lens::Decisions)
                                .aria_selected(lens == Lens::Decisions)
                                .tooltip("Decisions lens (D)")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.git_lens(Lens::Decisions, window, cx);
                                })),
                        ),
                )
                .when(show_replay, |bar| {
                    bar.child(
                        Button::new("git-replay")
                            .small()
                            .ghost()
                            .accessibility_label("Replay new HEAD")
                            .icon(IconName::Play)
                            .when(!self.compact, |btn| btn.label("Replay new HEAD"))
                            .tooltip("Advance Zed example tip from 78edf1d to d5b6a7f")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.replay_example(window, cx);
                            })),
                    )
                })
                .when(show_reset, |bar| {
                    bar.child(
                        Button::new("git-reset")
                            .small()
                            .ghost()
                            .accessibility_label("Reset example")
                            .icon(IconName::RotateCcw)
                            .when(!self.compact, |btn| btn.label("Reset example"))
                            .tooltip("Reset Zed example back to 78edf1d")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.reset_example(window, cx);
                            })),
                    )
                })
                .child(
                    Button::new("git-overflow")
                        .small()
                        .ghost()
                        .selected(overflow_open)
                        .aria_expanded(overflow_open)
                        .accessibility_label("More Git actions")
                        .icon(IconName::Ellipsis)
                        .tooltip("More repository, compare, and evidence actions")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.git.active_popover =
                                if app.git.active_popover == Some(ActivePopover::OverflowMenu) {
                                    None
                                } else {
                                    Some(ActivePopover::OverflowMenu)
                                };
                            cx.notify();
                        })),
                )
                .child(div().flex_1())
                .child(search_button)
                .when(drawer_overlay, |bar| {
                    bar.child(
                        Button::new("git-drawer-toggle")
                            .small()
                            .ghost()
                            .selected(self.git.drawer_overlay_open)
                            .aria_expanded(self.git.drawer_overlay_open)
                            .accessibility_label("Toggle inspector drawer")
                            .icon(IconName::PanelRight)
                            .tooltip("Toggle inspector drawer")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.git.drawer_overlay_open = !app.git.drawer_overlay_open;
                                cx.notify();
                            })),
                    )
                })
                .child(zoom)
                .into_any_element();
        }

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
            .id("fleet-toolbar")
            .role(Role::Toolbar)
            .aria_label("GPUI Graph toolbar")
            .size_full()
            .pr_2()
            .when(self.compact, |bar| bar.gap_1())
            .when(!self.compact, |bar| bar.gap_2())
            .text_xs()
            .text_color(palette.ink_muted)
            .child(
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .font_semibold()
                    .text_color(palette.ink)
                    .child("GPUI Graph"),
            )
            .child(feature_switch)
            .when(sample, |bar| {
                bar.child(
                    h_flex()
                        .id("fleet-view-switch")
                        .role(Role::TabList)
                        .aria_label("Compute view")
                        .gap_1()
                        .child(
                            Button::new("fleet-machines")
                                .small()
                                .ghost()
                                .role(Role::Tab)
                                .label("Machines")
                                .selected(!history)
                                .aria_selected(!history)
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
                                .role(Role::Tab)
                                .label("History")
                                .selected(history)
                                .aria_selected(history)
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
                    .role(Role::Status)
                    .aria_label(spoken)
                    .flex_shrink_0()
                    .gap_1()
                    .child(Icon::new(origin_icon).xsmall())
                    .child(origin)
                    .test_support(),
            )
            .child(search_button)
            .child(zoom)
            .into_any_element()
    }

    fn next_attention(&mut self, cx: &mut Context<Self>) {
        self.host.update(cx, |host, cx| host.next_attention(cx));
    }

    fn handle_git_drawer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_plain_escape(&event.keystroke) || !is_input_focused(window) {
            return;
        }
        // 1. Topmost transient surface still takes precedence over an underlying drawer input (§4).
        if self.dismiss_search(window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.git.active_popover.take().is_some() {
            self.recover_focus(window, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // 2. Exit the focused drawer text input (e.g. git-compare-base) and return focus to the
        // inspector tab without leaving Details; a second Escape outside Input then transitions
        // Details -> History (§4).
        self.recover_focus(window, cx);
        cx.notify();
        cx.stop_propagation();
    }

    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. Dismiss topmost transient search palette or focused dock first.
        if self.dismiss_search(window, cx) {
            return;
        }
        // 2. Dismiss active shell popover.
        if self.git.active_popover.take().is_some() {
            self.recover_focus(window, cx);
            cx.notify();
            return;
        }
        // 3. Dismiss compact overlay inspector drawer.
        if self.git.drawer_overlay_open {
            self.git.drawer_overlay_open = false;
            self.recover_focus(window, cx);
            cx.notify();
            return;
        }
        let feature = if self.git.active {
            Feature::Git
        } else {
            Feature::Compute
        };
        match resolve_escape(
            false,
            self.git.preview_state.is_active(),
            feature,
            self.git.location.tab,
        ) {
            EscapeAction::DismissTransient => {}
            EscapeAction::ClearPreview => {
                self.git.preview_task = None;
                self.git.preview_state.clear();
                self.git.preview = None;
                cx.notify();
            }
            EscapeAction::SwitchToHistory => {
                self.git_tab(Tab::History, window, cx);
            }
            EscapeAction::DelegateToCompute => {
                if self
                    .canvas
                    .update(cx, |canvas, cx| canvas.clear_multi_selection(cx))
                {
                    return;
                }
                if !self.host.update(cx, |host, cx| host.step_back(cx)) {
                    self.project(false, window, cx);
                }
            }
            EscapeAction::None => {}
        }
    }
}

impl Render for FleetApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = is_compact(window);
        if self.compact != compact {
            self.compact = compact;
            if self.git.drawer_resizing.is_none() {
                self.git.drawer_width = if compact {
                    DRAWER_DEFAULT_COMPACT
                } else {
                    DRAWER_DEFAULT_WIDE
                };
            }
            self.canvas.update(cx, |canvas, cx| {
                canvas.set_design_profile(profile(compact), cx);
            });
        }
        if !self.git.active {
            self.follow_view(window, cx);
            self.follow_queues(cx);
            self.tick(window, cx);
            let in_motion = self.host.read(cx).machines_in_motion();
            machine::forget_moved(|id| in_motion.contains(id), window, cx);
        }

        let viewport_w = f32::from(window.viewport_size().width);
        let drawer_w = self.effective_drawer_width(window);
        let drawer_overlay = self.git.active && (viewport_w - drawer_w < MIN_CLEAR_CANVAS_SPLIT);
        let right_reserved = if self.git.active {
            if drawer_overlay { 0.0 } else { drawer_w }
        } else if self.host.read(cx).open_machine().is_some() {
            Self::pane_width(window)
        } else {
            0.0
        };
        let dock_search = self.palette.visible()
            && self.palette.pinned()
            && (viewport_w - SEARCH_DOCK_WIDTH - right_reserved >= MIN_CLEAR_CANVAS_WITH_DOCK);

        let search_dock = dock_search.then(|| self.search_panel(true, window, cx));
        let search_overlay =
            (self.palette.visible() && !dock_search).then(|| self.search_panel(false, window, cx));

        let pane = (!self.git.active)
            .then(|| self.host.update(cx, |host, cx| host.pane(cx)))
            .flatten();
        let mut git_drawer_split =
            (self.git.active && !drawer_overlay && self.git.source().is_some())
                .then(|| self.git_drawer(window, cx));
        let git_drawer_overlay = (self.git.active
            && drawer_overlay
            && self.git.drawer_overlay_open
            && self.git.source().is_some())
        .then(|| self.git_drawer(window, cx));
        let git_banner = self
            .git
            .active
            .then(|| self.git_status_banner(cx))
            .flatten();
        let git_popover = self
            .git
            .active
            .then(|| self.git_popover_overlay(window, cx))
            .flatten();
        let git_center = self.git.active.then(|| {
            if self.git.source().is_some() {
                self.graph.element()
            } else {
                self.git_empty_state(cx)
            }
        });

        let toolbar = self.toolbar(viewport_w, drawer_overlay, cx);
        let theme = cx.theme();
        let (background, foreground, border) =
            (theme.background, theme.foreground, theme.title_bar_border);

        v_flex()
            .id("fleet-root")
            .track_focus(&self.root_focus)
            .size_full()
            .bg(background)
            .text_color(foreground)
            .capture_key_down(cx.listener(|app, _, _, cx| {
                if app.ime_escape_consumed.replace(false) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(|app, event: &MouseMoveEvent, window, cx| {
                if let Some((start_x, start_w)) = app.git.drawer_resizing {
                    let delta = start_x - f32::from(event.position.x);
                    let max_fit = (f32::from(window.viewport_size().width)
                        - MIN_CLEAR_CANVAS_SPLIT)
                        .clamp(DRAWER_MIN_WIDTH, DRAWER_MAX_WIDTH);
                    app.git.drawer_width =
                        (start_w + delta).clamp(DRAWER_MIN_WIDTH, max_fit.min(DRAWER_MAX_WIDTH));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, _, _, cx| {
                    if app.git.drawer_resizing.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_action(cx.listener(|app, _: &OpenSearch, window, cx| {
                app.open_search(window, cx);
            }))
            .on_action(cx.listener(|app, _: &NavigateBack, window, cx| {
                app.navigate_back(window, cx);
            }))
            .on_action(cx.listener(|app, _: &NavigateForward, window, cx| {
                app.navigate_forward(window, cx);
            }))
            .on_action(cx.listener(|app, _: &ShowGit, window, cx| {
                app.set_feature(true, window, cx);
            }))
            .on_action(cx.listener(|app, _: &OpenRepository, window, cx| {
                app.prompt_open_repository(window, cx);
            }))
            .on_action(cx.listener(|app, _: &OpenZedExample, window, cx| {
                app.open_example(window, cx);
            }))
            .on_action(cx.listener(|app, _: &RefreshRepository, window, cx| {
                if app.git.active {
                    app.git_refresh(window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &ShowHistory, window, cx| {
                if app.palette.focused(window, cx) {
                    return;
                }
                if app.git.active {
                    app.set_feature(false, window, cx);
                }
                app.project(true, window, cx);
            }))
            .on_action(cx.listener(|app, _: &ShowMachines, window, cx| {
                if app.palette.focused(window, cx) {
                    return;
                }
                if app.git.active {
                    app.set_feature(false, window, cx);
                }
                app.project(false, window, cx);
            }))
            .on_action(cx.listener(|app, _: &StepBack, window, cx| {
                app.handle_escape(window, cx);
            }))
            .on_action(cx.listener(|app, _: &GitCommitsLens, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    app.git_lens(Lens::Commits, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitDecisionsLens, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    app.git_lens(Lens::Decisions, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitHistoryTab, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    app.git_tab(Tab::History, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitDetailsTab, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    app.git_tab(Tab::Details, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitStepUp, window, cx| {
                if app.git.active
                    && app.git.location.tab == Tab::History
                    && !app.palette.focused(window, cx)
                {
                    app.git_step_history(-1, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitStepDown, window, cx| {
                if app.git.active
                    && app.git.location.tab == Tab::History
                    && !app.palette.focused(window, cx)
                {
                    app.git_step_history(1, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitStepOlder, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    app.git_step_lineage(true, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitStepNewer, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    app.git_step_lineage(false, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &GitActivateSelected, window, cx| {
                if app.git.active && !app.palette.focused(window, cx) {
                    let key = app.git.location.key.clone();
                    if !key.is_empty() {
                        app.select_git(&key, true, window, cx);
                    }
                }
            }))
            .on_action(cx.listener(|app, _: &PreviewPlacement, window, cx| {
                if app.git.active || app.palette.focused(window, cx) {
                    return;
                }
                app.project(false, window, cx);
                app.host.update(cx, |host, cx| host.toggle_preview(cx));
            }))
            .on_action(cx.listener(|app, _: &ToggleBuildQueue, window, cx| {
                if app.git.active || app.palette.focused(window, cx) {
                    return;
                }
                app.host.update(cx, |host, cx| {
                    if let Some(machine) = host.machine_in_hand() {
                        host.toggle_queue(&machine, cx);
                    }
                });
            }))
            .on_action(cx.listener(|app, _: &OpenMachine, window, cx| {
                if app.git.active || app.palette.focused(window, cx) {
                    return;
                }
                app.host.update(cx, |host, cx| {
                    if let Some(machine) = host.machine_in_hand() {
                        host.open(View::Machine(machine), cx);
                    }
                });
            }))
            .on_action(cx.listener(|app, _: &NextAttention, window, cx| {
                if !app.git.active && !app.palette.focused(window, cx) {
                    app.next_attention(cx);
                }
            }))
            .on_action(cx.listener(|app, _: &ZoomIn, _, cx| {
                if app.git.active {
                    app.graph.zoom(1.18, cx);
                } else {
                    app.canvas.update(cx, |canvas, cx| canvas.zoom_by(1.18, cx));
                }
            }))
            .on_action(cx.listener(|app, _: &ZoomOut, _, cx| {
                if app.git.active {
                    app.graph.zoom(0.85, cx);
                } else {
                    app.canvas.update(cx, |canvas, cx| canvas.zoom_by(0.85, cx));
                }
            }))
            .on_action(cx.listener(|app, _: &FitFleet, _, cx| {
                if app.git.active {
                    app.graph.zoom(0.0, cx);
                } else {
                    app.canvas
                        .update(cx, |canvas, cx| canvas.reset_transform(cx));
                }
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
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .children(search_dock.map(|panel| {
                        div()
                            .w(px(SEARCH_DOCK_WIDTH))
                            .h_full()
                            .flex_shrink_0()
                            .border_r_1()
                            .border_color(border)
                            .child(panel)
                    }))
                    .when(self.git.active, |body| {
                        let has_split_drawer = git_drawer_split.is_some();
                        body.child(
                            v_flex()
                                .id("git-canvas")
                                .role(Role::Region)
                                .aria_label("Git graph")
                                .key_context(GIT_CANVAS_KEY_CONTEXT)
                                .track_focus(&self.git_canvas_focus)
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .children(git_banner)
                                .children(
                                    git_center
                                        .map(|el| div().flex_1().min_h_0().w_full().child(el)),
                                )
                                .test_support(),
                        )
                        .when(has_split_drawer, |body| {
                            body.child(
                                div()
                                    .id("git-drawer-resize")
                                    .w(px(3.0))
                                    .h_full()
                                    .flex_shrink_0()
                                    .cursor_col_resize()
                                    .border_l_1()
                                    .border_color(border)
                                    .hover(|h| h.bg(theme.primary.opacity(0.18)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            |app, event: &gpui_kit::MouseDownEvent, window, cx| {
                                                let w = app.effective_drawer_width(window);
                                                app.git.drawer_resizing =
                                                    Some((f32::from(event.position.x), w));
                                                cx.notify();
                                            },
                                        ),
                                    )
                                    .test_support(),
                            )
                        })
                        .children(git_drawer_split.take().map(|drawer| {
                            div()
                                .id("git-drawer")
                                .role(Role::Region)
                                .aria_label("Git inspector")
                                .key_context(GIT_KEY_CONTEXT)
                                .track_focus(&self.git_drawer_focus)
                                .on_key_down(cx.listener(Self::handle_git_drawer_key_down))
                                .w(px(drawer_w))
                                .h_full()
                                .flex_shrink_0()
                                .child(drawer)
                                .test_support()
                        }))
                    })
                    .when(!self.git.active, |body| {
                        body.child(div().flex_1().min_w_0().h_full().child(self.canvas.clone()))
                            .children(pane.map(|pane| {
                                div()
                                    .id("fleet-pane")
                                    .role(Role::Region)
                                    .aria_label("Compute inspector")
                                    .track_focus(&self.pane_focus)
                                    .w(px(Self::pane_width(window)))
                                    .h_full()
                                    .flex_shrink_0()
                                    .border_l_1()
                                    .border_color(border)
                                    .pt(rems(0.125))
                                    .child(pane)
                                    .test_support()
                            }))
                    })
                    .children(git_drawer_overlay.map(|drawer| {
                        v_flex()
                            .id("git-drawer")
                            .role(Role::Region)
                            .aria_label("Git inspector")
                            .key_context(GIT_KEY_CONTEXT)
                            .track_focus(&self.git_drawer_focus)
                            .on_key_down(cx.listener(Self::handle_git_drawer_key_down))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(drawer_w))
                            .border_l_1()
                            .border_color(border)
                            .bg(background)
                            .shadow_md()
                            .child(
                                h_flex()
                                    .h(px(28.0))
                                    .px_2()
                                    .justify_end()
                                    .border_b_1()
                                    .border_color(border)
                                    .child(
                                        Button::new("git-drawer-close")
                                            .xsmall()
                                            .ghost()
                                            .icon(IconName::X)
                                            .label("Close")
                                            .on_click(cx.listener(|app, _, window, cx| {
                                                app.git.drawer_overlay_open = false;
                                                app.recover_focus(window, cx);
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(div().flex_1().min_h_0().w_full().child(drawer))
                            .test_support()
                    }))
                    .children(git_popover)
                    .children(search_overlay),
            )
    }
}
