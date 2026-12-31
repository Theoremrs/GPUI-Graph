//! Read-only Git history & Decisions spatial canvas built on [`GraphCanvasView`] and
//! [`HostRelation`] (§2, §3, §4, §6, §8, §9).
//!
//! Projects commits, folded ranges, filtered gaps, boundary markers, and decision evidence
//! without creating any execution steps, saved results, or execution/containment edges.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gpui_graph::{
    CameraFit, CanvasId, CanvasMode, CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionId,
    DependencyAvailability, DesignProfile, EdgeRouting, GraphOwner, MeasuredNodeSize, ObjectId,
    OperationRegistry, PlacementId, PlacementTarget, PortKey, PortRef, Revision, ViewportTransform,
};
use gpui_graph_canvas::{
    CanvasCaption, CanvasChrome, CanvasPalette, DragBy, EdgeDecoration, EdgeEmphasis,
    EdgeLabelPolicy, EdgePresentationStyle, GraphCanvasHost, GraphCanvasView, HostNodeRenderArgs,
    HostRelation, MinimapPresence, MinimapStyle, NodeTone,
};
use gpui_graph_history::icons;
use gpui_graph_history::layout::{
    self, BoundaryKind, DEFAULT_MAX_VISIBLE_NODES, EdgeKind, IndexedLayout, LayoutNode,
    LayoutOptions, NodeKind, Rect, VisibleSubgraph,
};
use gpui_graph_history::model::Snapshot;
use gpui_graph_history::navigation::{DOUBLE_CLICK_COALESCE_MS, Lens, Location};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};

use super::FleetApp;
use crate::git_art;
use crate::settings;

/// Zoom below which nodes simplify into crisp 9-unit overview marks without colliding captions (§2).
const OVERVIEW_ZOOM_THRESHOLD: f32 = 0.45;
/// Overscan margin in canvas units for viewport culling at repository scale (§8.6).
const CULL_OVERSCAN: f32 = 320.0;
/// Padding used when auto-fitting a freshly opened graph.
const GIT_FRAME: CameraFit = CameraFit {
    padding_px: 28.0,
    max_zoom: 1.05,
};

/// Events emitted by the Git canvas host to [`FleetApp::graph_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GraphEvent {
    Activate(String),
    Preview(Option<String>),
    Expand(String),
}

/// Stable cache signature so `sync()` avoids unnecessary full relayouts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncStamp {
    source_id: String,
    generation: u64,
    lens: Lens,
    first_parent: bool,
    path: Option<String>,
    expanded_ranges: BTreeSet<String>,
    selected_key: String,
    replayed: bool,
}

/// Owns the Git canvas entity, its read-only host, projected layout, and History row list.
pub(crate) struct GitGraph {
    host: Entity<GitGraphHost>,
    canvas: Entity<GraphCanvasView<GitGraphHost>>,
    layout: IndexedLayout,
    rows: Arc<Vec<String>>,
    mounted: Arc<AtomicUsize>,
    stamp: Option<SyncStamp>,
    pending_reveal: Option<(PlacementId, bool)>,
    _subscriptions: Vec<Subscription>,
}

impl GitGraph {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<FleetApp>) -> Self {
        let mounted = Arc::new(AtomicUsize::new(0));
        let host_mounted = Arc::clone(&mounted);
        let host = cx.new(|_| GitGraphHost::new(host_mounted));
        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(host.clone(), window, cx);
            view.set_design_profile(git_profile(window), cx);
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
            view.set_camera_fit(Some(GIT_FRAME), cx);
            view
        });

        let sub_events =
            cx.subscribe_in(&host, window, |app, _, event: &GraphEvent, window, cx| {
                app.graph_event(event, window, cx);
            });

        let canvas_for_settings = canvas.clone();
        let sub_settings = settings::on_change(cx, move |_app: &mut FleetApp, cx| {
            let scroll = settings::current(cx).scroll;
            canvas_for_settings.update(cx, |view, cx| view.set_scroll_gesture(scroll, cx));
        });

        // Re-cull large repositories when panning or zooming moves outside the materialized window.
        let host_for_cull = host.clone();
        let sub_camera = cx.observe(&canvas, move |app, canvas_entity, cx| {
            if let Some((pid, focus)) = app.graph.pending_reveal.take() {
                if canvas_entity.read(cx).viewport_bounds().is_some() {
                    app.graph.apply_reveal(&pid, focus, cx);
                } else {
                    app.graph.pending_reveal = Some((pid, focus));
                }
            }
            if app.graph.layout.layout().nodes.len() <= DEFAULT_MAX_VISIBLE_NODES {
                return;
            }
            let Some(view_rect) = viewport_canvas_rect(canvas_entity.read(cx)) else {
                return;
            };
            let needs_recull = host_for_cull.read(cx).needs_recull(view_rect);
            if needs_recull {
                let selected = host_for_cull.read(cx).selected_key.clone();
                let visible = app.graph.layout.visible_window(
                    Some(view_rect),
                    selected.as_deref(),
                    CULL_OVERSCAN,
                    DEFAULT_MAX_VISIBLE_NODES,
                );
                host_for_cull.update(cx, |h, cx| {
                    h.apply_visible_window(visible, Some(view_rect), cx);
                });
            }
        });

        Self {
            host,
            canvas,
            layout: IndexedLayout::default(),
            rows: Arc::new(Vec::new()),
            mounted,
            stamp: None,
            pending_reveal: None,
            _subscriptions: vec![sub_events, sub_settings, sub_camera],
        }
    }

    pub(crate) fn element(&self) -> AnyElement {
        div()
            .id("git-graph-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(self.canvas.clone())
            .test_support()
            .into_any_element()
    }

    pub(crate) fn zoom_controls(&self, cx: &mut Context<FleetApp>) -> AnyElement {
        self.canvas
            .update(cx, |canvas, cx| canvas.zoom_controls(cx))
    }

    pub(crate) fn zoom(&mut self, factor: f32, cx: &mut Context<FleetApp>) {
        self.pending_reveal = None;
        self.canvas.update(cx, |canvas, cx| {
            if factor <= 0.0 {
                canvas.reset_transform(cx);
            } else {
                canvas.zoom_by(factor, cx);
            }
        });
    }

    pub(crate) fn camera(&self, cx: &App) -> ViewportTransform {
        self.canvas.read(cx).transform()
    }

    pub(crate) fn restore(&mut self, transform: ViewportTransform, cx: &mut Context<FleetApp>) {
        self.pending_reveal = None;
        self.canvas.update(cx, |canvas, cx| {
            canvas.set_transform(transform, cx);
        });
        if self.layout.layout().nodes.len() > DEFAULT_MAX_VISIBLE_NODES
            && let Some(view_rect) = viewport_canvas_rect(self.canvas.read(cx))
        {
            let selected = self.host.read(cx).selected_key.clone();
            let visible = self.layout.visible_window(
                Some(view_rect),
                selected.as_deref(),
                CULL_OVERSCAN,
                DEFAULT_MAX_VISIBLE_NODES,
            );
            self.host.update(cx, |h, cx| {
                h.apply_visible_window(visible, Some(view_rect), cx);
            });
        }
    }

    /// Project `source` under `loc`, materialize the visible subgraph, and reveal/focus `loc.key`.
    pub(crate) fn sync(
        &mut self,
        source: Arc<Snapshot>,
        loc: &Location,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<FleetApp>,
    ) {
        let next_stamp = SyncStamp {
            source_id: source.id.clone(),
            generation: source.generation,
            lens: loc.lens,
            first_parent: loc.first_parent,
            path: loc.path.clone(),
            expanded_ranges: loc.expanded_ranges.clone(),
            selected_key: loc.key.clone(),
            replayed: source.replayed,
        };

        let same_topology = self.stamp.as_ref().is_some_and(|prev| {
            prev.source_id == next_stamp.source_id
                && prev.generation == next_stamp.generation
                && prev.lens == next_stamp.lens
                && prev.first_parent == next_stamp.first_parent
                && prev.path == next_stamp.path
                && prev.expanded_ranges == next_stamp.expanded_ranges
                && prev.replayed == next_stamp.replayed
        });
        let same_source = self
            .stamp
            .as_ref()
            .is_some_and(|prev| prev.source_id == next_stamp.source_id);
        let lens_switched = self.stamp.as_ref().is_some_and(|prev| {
            prev.source_id == next_stamp.source_id && prev.lens != next_stamp.lens
        });
        let key_changed = self
            .stamp
            .as_ref()
            .is_none_or(|prev| prev.selected_key != next_stamp.selected_key);

        // If the exact same source + topology + key is synced again, only focus if requested.
        if self.stamp.as_ref() == Some(&next_stamp) {
            if focus && let Some(pid) = self.placement_for_key(&loc.key) {
                self.focus_and_reveal(&pid, true, window, cx);
            }
            return;
        }

        // Preserve horizontal anchor position when switching lenses on the same source (§3).
        let anchor_x = if lens_switched {
            self.layout.node_x(&loc.key)
        } else {
            None
        };

        // Recompute layout whenever topology changed OR selected key was hidden inside a folded range.
        let need_relayout = !same_topology
            || self.layout.layout().is_folded(&loc.key)
            || (loc.lens == Lens::Decisions && key_changed);

        if need_relayout {
            let options = LayoutOptions {
                anchor_x,
                ..LayoutOptions::default()
            };
            let projected = layout::project_with_options(&source, loc, &options);
            self.rows = Arc::new(projected.rows.clone());
            self.layout = IndexedLayout::new(projected);
        } else {
            // Update selection marker in-place without relayout or index rebuild churn.
            self.layout.set_selected(&loc.key);
        }

        let selected_target = self.resolve_display_key(&loc.key);
        let view_rect = viewport_canvas_rect(self.canvas.read(cx));
        let visible = self.layout.visible_window(
            if same_source && !lens_switched {
                view_rect
            } else {
                None
            },
            selected_target.as_deref(),
            CULL_OVERSCAN,
            DEFAULT_MAX_VISIBLE_NODES,
        );

        let projection_reset = !same_source || lens_switched;
        self.host.update(cx, |host, cx| {
            host.set_state(
                Arc::clone(&source),
                loc.lens,
                selected_target.clone(),
                self.layout.layout().empty_notice.clone(),
                visible,
                view_rect,
                cx,
            );
        });

        if projection_reset {
            let preserve_horizontal = lens_switched && anchor_x.is_some();
            let prev_tf = self.canvas.read(cx).transform();
            self.canvas.update(cx, |canvas, cx| {
                canvas.projection_changed(window, cx);
                if preserve_horizontal {
                    canvas.set_transform(prev_tf, cx);
                } else {
                    canvas.reset_transform(cx);
                }
            });
        }

        self.stamp = Some(next_stamp);

        if let Some(target_key) = selected_target {
            let pid = PlacementId::new(target_key);
            if focus || key_changed || projection_reset {
                self.focus_and_reveal(&pid, focus, window, cx);
            }
        }
    }

    pub(crate) fn rows(&self) -> Arc<Vec<String>> {
        Arc::clone(&self.rows)
    }

    /// Drop all retained graph data, placements, caches, rows, stamp, and host snapshot
    /// (called e.g. when the last authorized source is revoked).
    pub(crate) fn clear(&mut self, cx: &mut Context<FleetApp>) {
        self.layout = IndexedLayout::default();
        self.rows = Arc::new(Vec::new());
        self.stamp = None;
        self.pending_reveal = None;
        self.mounted.store(0, Ordering::Relaxed);
        self.host.update(cx, |host, cx| host.clear(cx));
        self.canvas.update(cx, |canvas, cx| {
            canvas.clear_multi_selection(cx);
            canvas.forget_routes(cx);
            canvas.reset_transform(cx);
        });
    }

    /// Number of currently materialized nodes in the active read-only canvas.
    pub(crate) fn mounted(&self) -> usize {
        self.mounted.load(Ordering::Relaxed)
    }

    /// Whether `key` is currently materialized as a visible node on the canvas.
    pub(crate) fn has_visible_node(&self, key: &str, cx: &App) -> bool {
        let host = self.host.read(cx);
        host.nodes.contains_key(key)
    }

    /// Whether `key` is currently hidden inside a collapsed range.
    pub(crate) fn is_folded(&self, key: &str) -> bool {
        self.layout.layout().is_folded(key)
    }

    pub(crate) fn canvas_view(&self) -> &Entity<GraphCanvasView<GitGraphHost>> {
        &self.canvas
    }

    fn resolve_display_key(&self, key: &str) -> Option<String> {
        if key.is_empty() {
            return None;
        }
        if self.layout.node(key).is_some() {
            return Some(key.to_string());
        }
        // In Decisions lens, selecting a commit resolves to its selected evidence node if present.
        self.layout.selected_node().map(|n| n.id.clone())
    }

    fn placement_for_key(&self, key: &str) -> Option<PlacementId> {
        self.resolve_display_key(key).map(PlacementId::new)
    }

    fn focus_and_reveal(
        &mut self,
        pid: &PlacementId,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<FleetApp>,
    ) {
        if self.canvas.read(cx).viewport_bounds().is_some() {
            self.apply_reveal(pid, false, cx);
        } else {
            self.pending_reveal = Some((pid.clone(), focus));
        }
        if focus {
            self.canvas.update(cx, |canvas, cx| {
                canvas.focus_placement(pid, window, cx);
            });
        }
    }

    /// Pan minimally to bring `pid` into view without altering zoom, using exact layout geometry
    /// so freshly materialized nodes reveal on the very same frame without waiting for `last_layout`.
    fn apply_reveal(&mut self, pid: &PlacementId, _focus: bool, cx: &mut Context<FleetApp>) {
        const MARGIN: f32 = 32.0;
        let Some(node) = self.layout.node(pid.as_str()) else {
            return;
        };
        let rect = node.rect;
        self.canvas.update(cx, |canvas, cx| {
            let Some(view) = canvas.viewport_bounds() else {
                return;
            };
            let tf = canvas.transform();
            let at = tf.canvas_to_screen(CanvasPoint::new(rect.x, rect.y));
            let w = rect.width * tf.zoom;
            let h = rect.height * tf.zoom;
            let vw = f32::from(view.size.width);
            let vh = f32::from(view.size.height);
            let step = |start: f32, length: f32, room: f32| {
                if start >= MARGIN && start + length <= room - MARGIN {
                    return 0.0;
                }
                (room - MARGIN - length - start).min(0.0) + (MARGIN - start).max(0.0)
            };
            let dx = step(at.x, w, vw);
            let dy = step(at.y, h, vh);
            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                canvas.pan_by(dx, dy, cx);
            }
        });
    }
}

/// Read-only [`GraphCanvasHost`] for Git commits, ranges, and decisions.
///
/// Holds zero `Step`s, zero `ExecutionRecord`s, zero `ResultRecord`s, and zero `GraphConnection`s.
/// Every wire is supplied through [`GraphCanvasHost::host_relations`].
pub(crate) struct GitGraphHost {
    owner: GraphOwner,
    canvas_id: CanvasId,
    canvas: CanvasRecord,
    snapshot: Option<Arc<Snapshot>>,
    lens: Lens,
    nodes: HashMap<String, LayoutNode>,
    edges: Vec<layout::LayoutEdge>,
    captions: Vec<CanvasCaption>,
    selected_key: Option<String>,
    hovered_key: Option<String>,
    empty_notice: Option<String>,
    culled_viewport: Option<Rect>,
    last_activated: Option<(String, Instant)>,
    mounted: Arc<AtomicUsize>,
    looks: u64,
}

impl EventEmitter<GraphEvent> for GitGraphHost {}

impl GitGraphHost {
    fn new(mounted: Arc<AtomicUsize>) -> Self {
        let owner =
            GraphOwner::new_in_memory(OperationRegistry::new(), DependencyAvailability::new());
        let canvas_id = CanvasId::new("git-history-canvas");
        let canvas = CanvasRecord {
            canvas_id: canvas_id.clone(),
            title: "Git History".into(),
            space_id: None,
            placements: Vec::new(),
            connections: Vec::new(),
            context_mode: CanvasMode::History,
            revision: Revision(1),
            created_seq: 1,
            updated_seq: 1,
        };
        Self {
            owner,
            canvas_id,
            canvas,
            snapshot: None,
            lens: Lens::Commits,
            nodes: HashMap::new(),
            edges: Vec::new(),
            captions: Vec::new(),
            selected_key: None,
            hovered_key: None,
            empty_notice: None,
            culled_viewport: None,
            last_activated: None,
            mounted,
            looks: 0,
        }
    }

    fn needs_recull(&self, view: Rect) -> bool {
        let Some(prev) = self.culled_viewport else {
            return true;
        };
        let safe = prev.expanded(CULL_OVERSCAN * 0.45);
        view.x < safe.x
            || view.y < safe.y
            || view.right() > safe.right()
            || view.bottom() > safe.bottom()
    }

    #[allow(clippy::too_many_arguments)]
    fn set_state(
        &mut self,
        snapshot: Arc<Snapshot>,
        lens: Lens,
        selected_key: Option<String>,
        empty_notice: Option<String>,
        visible: VisibleSubgraph,
        culled_viewport: Option<Rect>,
        cx: &mut Context<Self>,
    ) {
        self.snapshot = Some(snapshot);
        self.lens = lens;
        self.selected_key = selected_key;
        self.empty_notice = empty_notice;
        self.apply_visible_window(visible, culled_viewport, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.snapshot = None;
        self.lens = Lens::Commits;
        self.canvas.placements.clear();
        self.canvas.connections.clear();
        self.canvas.revision = self.canvas.revision.next();
        self.nodes.clear();
        self.edges.clear();
        self.captions.clear();
        self.selected_key = None;
        self.hovered_key = None;
        self.empty_notice = None;
        self.culled_viewport = None;
        self.last_activated = None;
        self.mounted.store(0, Ordering::Relaxed);
        self.looks = self.looks.wrapping_add(1);
        cx.notify();
    }

    fn apply_visible_window(
        &mut self,
        visible: VisibleSubgraph,
        culled_viewport: Option<Rect>,
        cx: &mut Context<Self>,
    ) {
        self.culled_viewport = culled_viewport;
        self.nodes.clear();
        let mut placements = Vec::with_capacity(visible.nodes.len());
        for node in visible.nodes {
            let pid = PlacementId::new(node.id.clone());
            placements.push(CanvasPlacement {
                placement_id: pid,
                target: PlacementTarget::Object {
                    object_id: ObjectId::new(node.id.clone()),
                },
                position: CanvasPoint::new(node.rect.x, node.rect.y),
            });
            self.nodes.insert(node.id.clone(), node);
        }
        self.canvas.placements = placements;
        // Never emit execution/containment/assignment edges into `canvas.connections` (§9).
        self.canvas.connections.clear();
        self.canvas.revision = self.canvas.revision.next();
        self.edges = visible.edges;
        self.captions = visible
            .captions
            .into_iter()
            .map(|c| {
                let pt = CanvasPoint::new(c.position.x, c.position.y);
                if c.centred {
                    CanvasCaption::centred(c.text, pt)
                } else {
                    CanvasCaption::new(c.text, pt)
                }
            })
            .collect();
        self.mounted
            .store(self.canvas.placements.len(), Ordering::Relaxed);
        self.looks = self.looks.wrapping_add(1);
        cx.notify();
    }

    fn emit_activation(&mut self, key: String, cx: &mut Context<Self>) {
        let now = Instant::now();
        let coalesce = Duration::from_millis(DOUBLE_CLICK_COALESCE_MS);
        if let Some((prev_key, at)) = &self.last_activated
            && prev_key == &key
            && now.duration_since(*at) < coalesce
        {
            return;
        }
        self.last_activated = Some((key.clone(), now));
        match self.nodes.get(&key).map(|n| &n.kind) {
            Some(NodeKind::FoldedRange { range_id, .. }) => {
                cx.emit(GraphEvent::Expand(range_id.clone()));
            }
            Some(NodeKind::Commit { .. } | NodeKind::Evidence { .. }) => {
                self.selected_key = Some(key.clone());
                cx.emit(GraphEvent::Activate(key));
            }
            _ => {}
        }
    }

    fn set_hover(&mut self, key: &str, hovered: bool, cx: &mut Context<Self>) {
        let next = if hovered {
            Some(key.to_string())
        } else if self.hovered_key.as_deref() == Some(key) {
            None
        } else {
            return;
        };
        if next != self.hovered_key {
            self.hovered_key = next.clone();
            cx.emit(GraphEvent::Preview(next));
            cx.notify();
        }
    }

    fn glyph_key_for(&self, node: &LayoutNode) -> &'static str {
        match &node.kind {
            NodeKind::Commit { oid, is_merge, .. } => {
                if let Some(snap) = &self.snapshot
                    && let Some(commit) = snap.commits.iter().find(|c| c.oid == *oid)
                {
                    return icons::commit(snap, commit);
                }
                if *is_merge { "merge" } else { "terminal" }
            }
            NodeKind::Evidence { evidence_id, .. } => {
                if let Some(snap) = &self.snapshot
                    && let Some(ev) = snap.evidence.iter().find(|e| e.id == *evidence_id)
                {
                    return icons::evidence(ev);
                }
                "decision"
            }
            NodeKind::FoldedRange { .. } => "branch",
            NodeKind::FilteredGap { .. } => "diff",
            NodeKind::Boundary { .. } => "reference",
        }
    }
}

impl GraphCanvasHost for GitGraphHost {
    fn owner<'a>(&'a self, _: &'a App) -> &'a GraphOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas_id.clone())
    }

    fn display_canvas<'a>(&'a self, id: &CanvasId, _: &'a App) -> Option<&'a CanvasRecord> {
        (*id == self.canvas_id).then_some(&self.canvas)
    }

    fn host_relations(&self, canvas_id: &CanvasId, cx: &App) -> Vec<HostRelation> {
        if *canvas_id != self.canvas_id {
            return Vec::new();
        }
        let palette = CanvasPalette::of(cx);
        let selected = self.selected_key.as_deref();
        let hovered = self.hovered_key.as_deref();
        let mut relations = Vec::with_capacity(self.edges.len());

        for edge in &self.edges {
            if !self.nodes.contains_key(&edge.from) || !self.nodes.contains_key(&edge.to) {
                continue;
            }
            let touches_focus = selected.is_some_and(|k| edge.from == k || edge.to == k)
                || hovered.is_some_and(|k| edge.from == k || edge.to == k);

            let (style, decoration, capped) = match &edge.kind {
                EdgeKind::GitParent {
                    is_first_parent, ..
                } => {
                    let stroke_color = if touches_focus {
                        palette.active
                    } else if *is_first_parent {
                        palette.ink_muted
                    } else {
                        palette.idle
                    };
                    (
                        EdgePresentationStyle {
                            stroke_color,
                            stroke_width_px: if touches_focus {
                                1.5
                            } else if *is_first_parent {
                                1.35
                            } else {
                                1.15
                            },
                            curvature: 0.42,
                            dashed: false,
                            badge_label: String::new(),
                        },
                        EdgeDecoration {
                            routing: EdgeRouting::Elbow,
                            emphasis: if touches_focus {
                                EdgeEmphasis::Active
                            } else {
                                EdgeEmphasis::Normal
                            },
                            label: EdgeLabelPolicy::Hidden,
                            icon: None,
                            arrow: false,
                        },
                        false,
                    )
                }
                EdgeKind::RangeConnector => (
                    EdgePresentationStyle {
                        stroke_color: if touches_focus {
                            palette.active
                        } else {
                            palette.idle
                        },
                        stroke_width_px: 1.25,
                        curvature: 0.4,
                        dashed: false,
                        badge_label: String::new(),
                    },
                    EdgeDecoration {
                        routing: EdgeRouting::Elbow,
                        emphasis: EdgeEmphasis::Normal,
                        label: EdgeLabelPolicy::Hidden,
                        icon: None,
                        arrow: false,
                    },
                    false,
                ),
                EdgeKind::FilteredContinuation | EdgeKind::BoundaryStub { .. } => (
                    EdgePresentationStyle {
                        stroke_color: palette.ink_muted.opacity(0.65),
                        stroke_width_px: 1.15,
                        curvature: 0.4,
                        dashed: true,
                        badge_label: String::new(),
                    },
                    EdgeDecoration {
                        routing: EdgeRouting::Elbow,
                        emphasis: EdgeEmphasis::Quiet,
                        label: EdgeLabelPolicy::Hidden,
                        icon: None,
                        arrow: false,
                    },
                    false,
                ),
                EdgeKind::Evidence {
                    label,
                    capped,
                    is_cycle_back_edge,
                    ..
                } => {
                    let stroke_color = if touches_focus && !*capped {
                        palette.active
                    } else if *capped {
                        palette.ink_muted.opacity(0.85)
                    } else {
                        palette.ink_muted
                    };
                    (
                        EdgePresentationStyle {
                            stroke_color,
                            stroke_width_px: if touches_focus { 1.5 } else { 1.25 },
                            curvature: if *is_cycle_back_edge { 0.65 } else { 0.45 },
                            dashed: true,
                            badge_label: label.clone(),
                        },
                        EdgeDecoration {
                            routing: if *is_cycle_back_edge {
                                EdgeRouting::Curve
                            } else {
                                EdgeRouting::Elbow
                            },
                            emphasis: if touches_focus {
                                EdgeEmphasis::Active
                            } else {
                                EdgeEmphasis::Normal
                            },
                            label: if touches_focus {
                                EdgeLabelPolicy::Always
                            } else {
                                EdgeLabelPolicy::WhenRoom
                            },
                            icon: None,
                            arrow: false,
                        },
                        *capped,
                    )
                }
            };

            relations.push(HostRelation {
                id: ConnectionId::new(edge.id.clone()),
                from: PortRef::new(PlacementId::new(edge.from.clone()), PortKey::output("out")),
                to: PortRef::new(PlacementId::new(edge.to.clone()), PortKey::input("in")),
                corners: Vec::new(),
                style,
                decoration,
                capped,
            });
        }

        relations
    }

    fn selected_placement_id(&self, _: &App) -> Option<PlacementId> {
        self.selected_key
            .as_ref()
            .filter(|k| self.nodes.contains_key(k.as_str()))
            .map(|k| PlacementId::new(k.clone()))
    }

    fn select_placement(&mut self, placement_id: Option<PlacementId>, cx: &mut Context<Self>) {
        // Keep committed selection stable when clicking empty plane; clicking a node activates via `on_click`.
        if let Some(pid) = placement_id {
            let key = pid.as_str().to_string();
            if self.nodes.contains_key(&key) {
                self.selected_key = Some(key);
                cx.notify();
            }
        }
    }

    fn activate_placement(
        &mut self,
        placement_id: &PlacementId,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_activation(placement_id.as_str().to_string(), cx);
    }

    fn placement_tone(&self, placement_id: &PlacementId, _: &App) -> NodeTone {
        match self.nodes.get(placement_id.as_str()).map(|n| &n.kind) {
            Some(NodeKind::Boundary {
                kind: BoundaryKind::Unavailable,
                ..
            }) => NodeTone::Unavailable,
            Some(NodeKind::Evidence {
                is_closed: true, ..
            }) => NodeTone::Unavailable,
            _ if self.selected_key.as_deref() == Some(placement_id.as_str()) => NodeTone::Active,
            _ => NodeTone::Neutral,
        }
    }

    fn placement_accent(&self, placement_id: &PlacementId, cx: &App) -> Option<Hsla> {
        if self.selected_key.as_deref() == Some(placement_id.as_str()) {
            Some(CanvasPalette::of(cx).active)
        } else {
            None
        }
    }

    fn node_size_hint(&self, placement: &CanvasPlacement, _: &App) -> Option<MeasuredNodeSize> {
        let node = self.nodes.get(placement.placement_id.as_str())?;
        Some(MeasuredNodeSize {
            width: node.rect.width,
            height: node.rect.height,
        })
    }

    fn looks(&self, _: &App) -> Option<u64> {
        Some(self.looks)
    }

    fn captions(&self, _: &App) -> Vec<CanvasCaption> {
        self.captions.clone()
    }

    fn move_placement(
        &mut self,
        _: &CanvasId,
        _: &PlacementId,
        _: CanvasPoint,
        _: &mut Context<Self>,
    ) {
        // Strictly read-only (§3.6): commits and refs cannot be dragged or rewritten.
    }

    fn is_draggable(&self, _: &PlacementId, _: &App) -> bool {
        false
    }

    fn shows_own_focus(&self, placement_id: &PlacementId, _: &App) -> bool {
        matches!(
            self.nodes.get(placement_id.as_str()).map(|n| &n.kind),
            Some(NodeKind::Commit { .. } | NodeKind::Evidence { .. })
        )
    }

    fn render_empty_canvas(
        &mut self,
        _: &CanvasRecord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = CanvasPalette::of(cx);
        let msg = self.empty_notice.clone().unwrap_or_else(|| {
            "Open a Git repository or the Zed example to inspect history.".into()
        });
        Some(
            v_flex()
                .id("git-graph-empty")
                .role(Role::Status)
                .aria_label(msg.clone())
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .text_xs()
                .text_color(palette.ink_muted)
                .child(msg)
                .test_support()
                .into_any_element(),
        )
    }

    fn render_host_node(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let key = args.placement.placement_id.as_str().to_string();
        let node = self.nodes.get(&key)?.clone();
        let palette = CanvasPalette::of(cx);
        let hovered = self.hovered_key.as_deref() == Some(key.as_str());
        let selected = args.is_selected || self.selected_key.as_deref() == Some(key.as_str());
        let overview = args.zoom < OVERVIEW_ZOOM_THRESHOLD;

        if overview {
            return Some(self.render_overview_mark(&node, args, selected, hovered, &palette, cx));
        }

        let element = match &node.kind {
            NodeKind::Commit {
                short_oid,
                parent_count,
                is_merge,
                refs,
                ..
            } => {
                let glyph_key = self.glyph_key_for(&node);
                let source_name = self
                    .snapshot
                    .as_ref()
                    .map(|s| {
                        if s.repository.is_empty() {
                            s.title.as_str()
                        } else {
                            s.repository.as_str()
                        }
                    })
                    .unwrap_or("repository");
                let accessible = if *is_merge {
                    format!(
                        "Merge commit {short_oid} ({parent_count} parents): {}, source {source_name}",
                        node.label
                    )
                } else {
                    format!("Commit {short_oid}: {}, source {source_name}", node.label)
                };
                self.render_illustrated_node(
                    &node,
                    args,
                    glyph_key,
                    56.0,
                    40.0,
                    accessible,
                    "Activate to open Details",
                    refs,
                    selected,
                    hovered,
                    false,
                    &palette,
                    cx,
                )
            }
            NodeKind::Evidence {
                evidence_id,
                kind,
                status,
                is_closed,
                ..
            } => {
                let glyph_key = self.glyph_key_for(&node);
                let ev_source = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.evidence.iter().find(|e| e.id == *evidence_id))
                    .map(|e| e.source.as_str())
                    .filter(|s| !s.is_empty());
                let accessible = match ev_source {
                    Some(src) => format!(
                        "{kind} {}: {}, outcome {status}, source {src}",
                        node.id, node.label
                    ),
                    None => format!("{kind} {}: {}, outcome {status}", node.id, node.label),
                };
                self.render_illustrated_node(
                    &node,
                    args,
                    glyph_key,
                    72.0,
                    48.0,
                    accessible,
                    "Activate to open Details",
                    &[],
                    selected,
                    hovered,
                    *is_closed,
                    &palette,
                    cx,
                )
            }
            NodeKind::FoldedRange {
                range_id, count, ..
            } => {
                let expand_key = range_id.clone();
                let rid = range_id.clone();
                h_flex()
                    .id(SharedString::from(format!("git-range-{range_id}")))
                    .role(Role::Button)
                    .aria_label(format!("Folded range: {count} commits"))
                    .aria_description("Expand folded commit range")
                    .aria_expanded(false)
                    .aria_selected(selected)
                    .relative()
                    .w(rems(node.rect.width / 16.0))
                    .h(rems(node.rect.height / 16.0))
                    .px(rems(0.625))
                    .items_center()
                    .justify_center()
                    .rounded(rems(0.5))
                    .border_1()
                    .border_color(if selected || hovered {
                        palette.active
                    } else {
                        palette.hairline
                    })
                    .bg(palette.sheet)
                    .text_color(if selected || hovered {
                        palette.active
                    } else {
                        palette.ink
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.prevent_default();
                    })
                    .on_click(
                        cx.listener(move |host, event: &gpui_kit::ClickEvent, _, cx| {
                            if event.click_count() <= 1 {
                                host.emit_activation(expand_key.clone(), cx);
                            }
                        }),
                    )
                    .on_hover(cx.listener(move |host, &is_in, _, cx| {
                        if is_in {
                            host.hovered_key = Some(rid.clone());
                        } else if host.hovered_key.as_deref() == Some(rid.as_str()) {
                            host.hovered_key = None;
                        }
                        cx.notify();
                    }))
                    .child(port_socket_left(args.node, node.port_y))
                    .child(port_socket_right(args.node, node.port_y))
                    .child(
                        v_flex()
                            .items_center()
                            .child(
                                div()
                                    .text_size(rems(0.75))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(node.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.625))
                                    .text_color(palette.ink_muted)
                                    .child("Expand"),
                            ),
                    )
                    .test_support()
                    .into_any_element()
            }
            NodeKind::FilteredGap { skipped, .. } => h_flex()
                .id(SharedString::from(format!("git-gap-{}", node.id)))
                .role(Role::Note)
                .aria_label(format!("{skipped} filtered commits omitted"))
                .relative()
                .w(rems(node.rect.width / 16.0))
                .h(rems(node.rect.height / 16.0))
                .px(rems(0.5))
                .items_center()
                .justify_center()
                .rounded(rems(0.4375))
                .border_1()
                .border_dashed()
                .border_color(palette.hairline)
                .bg(palette.surface)
                .text_size(rems(0.6875))
                .text_color(palette.ink_muted)
                .child(port_socket_left(args.node, node.port_y))
                .child(port_socket_right(args.node, node.port_y))
                .child(node.label.clone())
                .test_support()
                .into_any_element(),
            NodeKind::Boundary { kind, oid } => {
                let kind_label = match kind {
                    BoundaryKind::Shallow => "Shallow boundary",
                    BoundaryKind::Unavailable => "Unavailable object",
                    BoundaryKind::OffscreenContinuation => "Offscreen continuation",
                };
                h_flex()
                    .id(SharedString::from(format!("git-boundary-{oid}")))
                    .role(Role::Note)
                    .aria_label(format!("{kind_label} {oid}"))
                    .relative()
                    .w(rems(node.rect.width / 16.0))
                    .h(rems(node.rect.height / 16.0))
                    .px(rems(0.4375))
                    .items_center()
                    .justify_center()
                    .rounded(rems(0.375))
                    .border_1()
                    .border_dashed()
                    .border_color(palette.hairline)
                    .bg(palette.surface)
                    .text_size(rems(0.65))
                    .text_color(palette.ink_muted)
                    .child(port_socket_right(args.node, node.port_y))
                    .child(node.label.clone())
                    .test_support()
                    .into_any_element()
            }
        };

        Some(element)
    }
}

impl GitGraphHost {
    #[allow(clippy::too_many_arguments)]
    fn render_illustrated_node(
        &self,
        node: &LayoutNode,
        args: &HostNodeRenderArgs<'_>,
        glyph_key: &'static str,
        area_size: f32,
        drawing_size: f32,
        accessible: String,
        action_description: &'static str,
        refs: &[layout::RefBadge],
        selected: bool,
        hovered: bool,
        muted: bool,
        palette: &CanvasPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let click_key = node.id.clone();
        let hover_key = node.id.clone();
        let art =
            git_art::node_illustration(glyph_key, area_size, drawing_size, selected, hovered, cx);
        let top_pad = (node.port_y - area_size * 0.5).max(0.0);
        let ref_chip = refs.first().map(|r| {
            let short = r.short_name.clone();
            let accent = if r.is_head {
                palette.active
            } else {
                palette.ink_muted
            };
            div()
                .max_w(rems((node.rect.width - 8.0) / 16.0))
                .truncate()
                .px(rems(0.3125))
                .rounded(rems(0.25))
                .border_1()
                .border_color(accent.opacity(0.45))
                .bg(palette.sheet)
                .text_size(rems(0.625))
                .text_color(accent)
                .child(short)
        });

        v_flex()
            .id(SharedString::from(format!("git-node-{}", node.id)))
            .role(Role::Button)
            .aria_label(accessible)
            .aria_description(action_description)
            .aria_selected(selected)
            .relative()
            .w(rems(node.rect.width / 16.0))
            .h(rems(node.rect.height / 16.0))
            .pt(rems(top_pad / 16.0))
            .items_center()
            .when(muted && !selected, |el| el.opacity(0.75))
            .on_click(
                cx.listener(move |host, event: &gpui_kit::ClickEvent, _, cx| {
                    if event.click_count() <= 1 {
                        host.emit_activation(click_key.clone(), cx);
                    }
                }),
            )
            .on_hover(cx.listener(move |host, &is_in, _, cx| {
                host.set_hover(&hover_key, is_in, cx);
            }))
            .child(
                // Anchor wires directly to the left/right midpoints of the illustration silhouette (§2).
                div()
                    .relative()
                    .size(rems(area_size / 16.0))
                    .flex_shrink_0()
                    .child(port_socket_left(args.node, area_size * 0.5))
                    .child(port_socket_right(args.node, area_size * 0.5))
                    .child(art),
            )
            .child(
                v_flex()
                    .w_full()
                    .pt(rems(0.25))
                    .items_center()
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(rems(0.75))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if selected {
                                palette.active
                            } else {
                                palette.ink
                            })
                            .child(node.label.clone()),
                    )
                    .child(
                        h_flex()
                            .max_w_full()
                            .gap(rems(0.25))
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(rems(0.65625))
                                    .text_color(palette.ink_muted)
                                    .child(node.sublabel.clone()),
                            )
                            .children(ref_chip),
                    ),
            )
            .test_support()
            .into_any_element()
    }

    /// Overview mark (~9 screen units) with suppressed captions to avoid collisions while
    /// preserving a generous click/hover hit target (§2).
    fn render_overview_mark(
        &self,
        node: &LayoutNode,
        args: &HostNodeRenderArgs<'_>,
        selected: bool,
        hovered: bool,
        palette: &CanvasPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = args.zoom.max(0.1);
        let mark_canvas_units = (9.0 / zoom).min(node.rect.width * 0.75);
        let click_key = node.id.clone();
        let hover_key = node.id.clone();
        let is_range = matches!(node.kind, NodeKind::FoldedRange { .. });
        let fill = if selected {
            palette.active
        } else if hovered {
            palette.ink
        } else if is_range {
            palette.ink_muted.opacity(0.45)
        } else {
            palette.ink_muted
        };

        h_flex()
            .id(SharedString::from(format!("git-node-{}", node.id)))
            .role(Role::Button)
            .aria_label(format!("{}, {}", node.label, node.sublabel))
            .aria_description(if is_range {
                "Expand folded commit range"
            } else {
                "Activate to open Details"
            })
            .aria_selected(selected)
            .when(is_range, |el| el.aria_expanded(false))
            .relative()
            .w(rems(node.rect.width / 16.0))
            .h(rems(node.rect.height / 16.0))
            .items_center()
            .justify_center()
            .on_click(
                cx.listener(move |host, event: &gpui_kit::ClickEvent, _, cx| {
                    if event.click_count() <= 1 {
                        host.emit_activation(click_key.clone(), cx);
                    }
                }),
            )
            .on_hover(cx.listener(move |host, &is_in, _, cx| {
                host.set_hover(&hover_key, is_in, cx);
            }))
            .child(port_socket_left(args.node, node.rect.height * 0.5))
            .child(port_socket_right(args.node, node.rect.height * 0.5))
            .child(
                div()
                    .size(rems(mark_canvas_units / 16.0))
                    .rounded_full()
                    .bg(fill)
                    .when(selected, |d| d.border_1().border_color(palette.sheet)),
            )
            .test_support()
            .into_any_element()
    }
}

fn port_socket_left(node: &gpui_graph_canvas::NodeHandle, center_y: f32) -> AnyElement {
    div()
        .absolute()
        .left_0()
        .top(rems((center_y - 2.0).max(0.0) / 16.0))
        .size(rems(4.0 / 16.0))
        .child(node.socket_anchor(PortKey::input("in")))
        .into_any_element()
}

fn port_socket_right(node: &gpui_graph_canvas::NodeHandle, center_y: f32) -> AnyElement {
    div()
        .absolute()
        .right_0()
        .top(rems((center_y - 2.0).max(0.0) / 16.0))
        .size(rems(4.0 / 16.0))
        .child(node.socket_anchor(PortKey::output("out")))
        .into_any_element()
}

fn git_profile(window: &Window) -> DesignProfile {
    let compact = f32::from(window.viewport_size().width) < 1100.0;
    let (minimap_width_px, minimap_height_px) = if compact {
        (128.0, 92.0)
    } else {
        (180.0, 128.0)
    };
    DesignProfile {
        profile_id: "git-history".into(),
        label: "Git".into(),
        minimap_width_px,
        minimap_height_px,
        semantic_zoom_compact_threshold: OVERVIEW_ZOOM_THRESHOLD,
        // Pure layout owns exact coordinates; disable auto-shifting constraints.
        constraints: Vec::new(),
        ..DesignProfile::compact_task()
    }
}

fn viewport_canvas_rect(view: &GraphCanvasView<GitGraphHost>) -> Option<Rect> {
    let bounds = view.viewport_bounds()?;
    let tf = view.transform();
    let zoom = tf.zoom.max(gpui_graph::MIN_ZOOM);
    let x = -tf.pan_x / zoom;
    let y = -tf.pan_y / zoom;
    let w = f32::from(bounds.size.width) / zoom;
    let h = f32::from(bounds.size.height) / zoom;
    Some(Rect::new(x, y, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_graph_history::example;
    use gpui_graph_history::model::{Commit, commit_key};
    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Render, TestAppContext};

    struct HostHarness {
        host: Entity<GitGraphHost>,
        canvas: Entity<GraphCanvasView<GitGraphHost>>,
        events: Vec<GraphEvent>,
        _sub: Subscription,
    }

    impl Render for HostHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.canvas.clone())
        }
    }

    #[gpui_kit::test]
    fn git_graph_host_is_read_only_projects_relations_and_deduplicates_double_click(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mounted = Arc::new(AtomicUsize::new(0));
        let host_mounted = Arc::clone(&mounted);

        let (harness, visual) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| GitGraphHost::new(host_mounted));
            let canvas = cx.new(|cx| {
                let mut view = GraphCanvasView::new(host.clone(), window, cx);
                view.set_design_profile(git_profile(window), cx);
                view
            });
            let sub = cx.subscribe(&host, |this: &mut HostHarness, _, ev: &GraphEvent, _| {
                this.events.push(ev.clone());
            });
            HostHarness {
                host,
                canvas,
                events: Vec::new(),
                _sub: sub,
            }
        });

        let snap = Arc::new(example::selection(true));
        let focus_key = commit_key("9bf75d543485f1778362fedf27faf245146da531");
        let loc = Location::history(&snap.id, focus_key.clone());
        let laid = layout::project(&snap, &loc);
        let visible = laid.visible_window(
            None,
            Some(&focus_key),
            CULL_OVERSCAN,
            DEFAULT_MAX_VISIBLE_NODES,
        );

        visual.update(|window, cx| {
            let host = harness.read(cx).host.clone();
            host.update(cx, |host, cx| {
                host.set_state(
                    Arc::clone(&snap),
                    Lens::Commits,
                    Some(focus_key.clone()),
                    None,
                    visible,
                    None,
                    cx,
                );
            });
            window.render_frame(cx);
            window.render_frame(cx);
        });

        visual.read(|cx| {
            let h = harness.read(cx);
            let host = h.host.read(cx);
            let canvas = h.canvas.read(cx);
            assert!(host.canvas.connections.is_empty(), "zero execution edges");
            assert_eq!(host.owner.dispatch_count(), 0, "zero execution dispatches");
            assert!(mounted.load(Ordering::Relaxed) >= 14);
            for placement in &host.canvas.placements {
                assert!(!host.is_draggable(&placement.placement_id, cx));
            }
            let wires = canvas.resolved_wires();
            assert!(!wires.is_empty(), "HostRelation wires rendered");
            assert!(wires.iter().all(|w| w.ports_measured && !w.has_arrow()));
        });

        // Deduplicate rapid double-click activations on the same commit.
        visual.update(|_, cx| {
            let host = harness.read(cx).host.clone();
            host.update(cx, |host, cx| {
                host.emit_activation(focus_key.clone(), cx);
                host.emit_activation(focus_key.clone(), cx);
            });
        });
        visual.read(|cx| {
            assert_eq!(
                harness.read(cx).events,
                vec![GraphEvent::Activate(focus_key.clone())],
                "double activation coalesced to one event"
            );
        });

        // Decisions lens produces capped dashed wires for closed alternatives and survives theme/overview switches.
        let mut dec_loc = Location::history(&snap.id, focus_key.clone());
        dec_loc.lens = Lens::Decisions;
        let dec_layout = layout::project(&snap, &dec_loc);
        let dec_visible = dec_layout.visible_window(
            None,
            Some("pr:63322"),
            CULL_OVERSCAN,
            DEFAULT_MAX_VISIBLE_NODES,
        );
        visual.update(|window, cx| {
            let host = harness.read(cx).host.clone();
            host.update(cx, |host, cx| {
                host.set_state(
                    Arc::clone(&snap),
                    Lens::Decisions,
                    Some("pr:63322".into()),
                    None,
                    dec_visible,
                    None,
                    cx,
                );
            });
            Theme::change(ThemeMode::Dark, Some(window), cx);
            window.render_frame(cx);
            window.render_frame(cx);
        });
        visual.read(|cx| {
            let wires = harness.read(cx).canvas.read(cx).resolved_wires();
            assert!(
                wires.iter().any(|w| w.is_capped()),
                "closed alternatives render capped ends"
            );
        });

        // Overview zoom renders cleanly without panics.
        visual.update(|window, cx| {
            let canvas = harness.read(cx).canvas.clone();
            canvas.update(cx, |canvas, cx| {
                canvas.set_transform(ViewportTransform::new(0.0, 0.0, 0.30), cx);
            });
            Theme::change(ThemeMode::Light, Some(window), cx);
            window.render_frame(cx);
        });

        // Scale bounding: 500 commits with merges stay bounded in mounted count.
        let mut commits = Vec::with_capacity(500);
        let mut last = String::new();
        for i in 1..=500u32 {
            let oid = format!("{i:040x}");
            let parents = if i == 1 {
                Vec::new()
            } else {
                vec![last.clone()]
            };
            last = oid.clone();
            commits.push(Commit {
                oid,
                parents,
                git_subject: format!("c{i}"),
                label: format!("c{i}"),
                ..Commit::default()
            });
        }
        let big = Arc::new(Snapshot {
            id: "test:big".into(),
            tip: last.clone(),
            commits,
            ..Snapshot::default()
        });
        let big_loc = Location::history(&big.id, commit_key(&last));
        let big_laid = layout::project(&big, &big_loc);
        let big_vis = big_laid.visible_window(
            None,
            Some(&big_loc.key),
            CULL_OVERSCAN,
            DEFAULT_MAX_VISIBLE_NODES,
        );
        visual.update(|window, cx| {
            let host = harness.read(cx).host.clone();
            host.update(cx, |host, cx| {
                host.set_state(
                    big,
                    Lens::Commits,
                    Some(big_loc.key.clone()),
                    None,
                    big_vis,
                    None,
                    cx,
                );
            });
            window.render_frame(cx);
        });
        assert!(mounted.load(Ordering::Relaxed) <= DEFAULT_MAX_VISIBLE_NODES + 16);

        // Clearing drops snapshot, placements, nodes, edges, captions, and mounted count immediately.
        visual.update(|window, cx| {
            let host = harness.read(cx).host.clone();
            host.update(cx, |host, cx| host.clear(cx));
            window.render_frame(cx);
        });
        visual.read(|cx| {
            let host = harness.read(cx).host.read(cx);
            assert!(host.snapshot.is_none());
            assert!(host.canvas.placements.is_empty());
            assert!(host.nodes.is_empty());
            assert!(host.edges.is_empty());
            assert!(host.captions.is_empty());
            assert_eq!(mounted.load(Ordering::Relaxed), 0);
        });
    }
}
