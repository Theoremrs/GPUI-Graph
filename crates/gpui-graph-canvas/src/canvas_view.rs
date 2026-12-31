//! Reusable native GPUI spatial graph canvas (`GraphCanvasView<H>`).
//!
//! - **One camera**: node positions, node contents, wires, labels, the dot grid, and pointer input
//!   all use [`ViewportTransform`]. Node contents scale through the rem size, not by reflowing.
//! - **Named ports**: wires attach to the row or socket a presenter marked for each [`PortKey`],
//!   measured in the same frame. A link whose endpoint is absent is reported, not dropped.
//! - **Unified surface**: top chrome, viewport, and an optional bottom overlay share one plane, and
//!   the overlay never covers the viewport.
//! - **Direct manipulation**: see [`crate::gestures`].
//! - **Corner minimap**: live geometry and double-click expansion.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui_graph::{
    CameraFit, CanvasLayoutResolver, CanvasPlacement, CanvasPoint, CanvasRecord, CanvasRect,
    ConnectionTarget, DesignProfile, EndpointIndex, GraphConnection, GraphOwner, MAX_ZOOM,
    MIN_ZOOM, MeasuredCanvasMetrics, MeasuredNodeSize, PlacementId, PlacementTarget, PortKey,
    PortRef, ResolutionExplanation, ResolvedCanvasLayout, SemanticDetailLevel, ViewportTransform,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Bounds, BoxShadow, ContentMask, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    Point, Render, Role, SharedString, Size, StatefulInteractiveElement as _, Styled, Subscription,
    Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, rems, size,
};

use crate::gestures::{DragBy, Press, ScrollGesture, ZoomMotion};
use crate::host::{ActiveWorkSummary, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs};
use crate::ports::{CanvasFrame, NodeHandle, RestingPort, SharedFrame, canvas_rect, drag_id};
use crate::presenters::{
    EdgePresenter, EdgePresenterRegistry, NodePresentationContext, NodePresenter,
    NodePresenterRegistry, render_standalone_default_node,
};
use crate::scaled::scaled;
use crate::sheet::CanvasPalette;
use crate::wires::{
    EdgeEmphasis, ResolvedWire, RouteMemory, UnresolvedLink, UnresolvedSpec, WireLabelLayer,
    WireSpec, paint_wires, record_node, rounding,
};

/// When the expanded workspace shows its corner minimap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MinimapPresence {
    #[default]
    Always,
    /// Only while part of the graph is outside the viewport.
    WhenClipped,
    Never,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MinimapStyle {
    /// Follow, expand, steer, and stop controls around the map.
    #[default]
    Controls,
    /// The map alone, floating over the collapsed overview with one way in.
    Quiet,
}

/// Which canvas furniture the host wants. The default keeps every built-in control.
#[derive(Debug, Clone)]
pub struct CanvasChrome {
    /// Floating zoom and design-profile controls. Hosts that hide them can place
    /// [`GraphCanvasView::zoom_controls`] in their own toolbar.
    pub floating_controls: bool,
    pub minimap: MinimapPresence,
    pub minimap_style: MinimapStyle,
    /// Shown beside the quiet minimap's action.
    pub expand_shortcut: Option<SharedString>,
    pub drag_by: DragBy,
    pub scroll: ScrollGesture,
    /// Make every node a Tab stop that selects on focus and activates on Enter.
    pub focusable_nodes: bool,
    /// Set the plane one step behind node surfaces.
    pub recessed_surface: bool,
}

impl Default for CanvasChrome {
    fn default() -> Self {
        Self {
            floating_controls: true,
            minimap: MinimapPresence::Always,
            minimap_style: MinimapStyle::Controls,
            expand_shortcut: None,
            drag_by: DragBy::Grip,
            scroll: ScrollGesture::ByDevice,
            focusable_nodes: false,
            recessed_surface: false,
        }
    }
}

/// Both ends of a connection, or the one that is present plus why the other is missing.
pub(crate) type ConnectionEnds = Result<(PortRef, PortRef), (Option<PortRef>, String)>;

/// Row spacing assumed for ports a presenter did not mark, in canvas units.
const FALLBACK_PORT_PITCH: f32 = 20.0;

/// Reusable, native GPUI spatial graph canvas widget.
pub struct GraphCanvasView<H: GraphCanvasHost> {
    pub(crate) host: Entity<H>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) profile: DesignProfile,
    pub(crate) chrome: CanvasChrome,
    pub(crate) transform: ViewportTransform,
    camera_fit: Option<CameraFit>,
    camera_moved: bool,
    fitted_viewport: Option<(f32, f32)>,
    pub(crate) follow_active_node: bool,
    show_corner_minimap: bool,
    node_presenters: NodePresenterRegistry,
    pub(crate) edge_presenters: EdgePresenterRegistry,
    measured_nodes: BTreeMap<PlacementId, MeasuredNodeSize>,
    node_focus: BTreeMap<PlacementId, (FocusHandle, Subscription)>,
    node_focus_radius_rems: Option<f32>,
    frame: SharedFrame,
    routes: Rc<RefCell<RouteMemory>>,
    /// Nodes drawn in full since anything about them could have changed.
    drawn: BTreeMap<PlacementId, Drawn>,
    /// Where the ports of nodes outside the view are, relative to their node.
    resting: BTreeMap<PlacementId, Vec<RestingPort>>,
    /// What every node in `drawn` was drawn under.
    looks: Option<Looks>,
    host_changes: u64,
    nodes_drawn: usize,
    shown: Vec<PlacementId>,
    /// The node [`Self::focus_placement`] is about to focus.
    expected_focus: Option<PlacementId>,
    surface_bounds: Option<Bounds<Pixels>>,
    pub(crate) viewport_bounds: Option<Bounds<Pixels>>,
    /// The window's size when the viewport was measured.
    window_size: Size<Pixels>,
    bottom_overlay_bounds: Option<Bounds<Pixels>>,
    pub(crate) last_layout: Option<ResolvedCanvasLayout>,
    /// Every selected node while there are several, the host's own among them.
    pub(crate) selection: BTreeSet<PlacementId>,
    pub(crate) press: Option<Press>,
    pub(crate) at_edge_since: Option<Instant>,
    pub(crate) zoom_motion: Option<ZoomMotion>,
    _subscriptions: [Subscription; 2],
}

impl<H: GraphCanvasHost> GraphCanvasView<H> {
    pub fn new(host: Entity<H>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&host, |view, _, cx| {
            view.host_changes += 1;
            cx.notify();
        });
        let away = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.release(false, cx);
            }
        });
        Self {
            host,
            focus_handle: cx.focus_handle(),
            profile: DesignProfile::compact_task(),
            chrome: CanvasChrome::default(),
            transform: ViewportTransform::default(),
            camera_fit: None,
            camera_moved: false,
            fitted_viewport: None,
            follow_active_node: false,
            show_corner_minimap: true,
            node_presenters: NodePresenterRegistry::new(),
            edge_presenters: EdgePresenterRegistry::new(),
            measured_nodes: BTreeMap::new(),
            node_focus: BTreeMap::new(),
            node_focus_radius_rems: None,
            frame: SharedFrame::default(),
            routes: Rc::default(),
            drawn: BTreeMap::new(),
            resting: BTreeMap::new(),
            looks: None,
            host_changes: 0,
            nodes_drawn: 0,
            shown: Vec::new(),
            expected_focus: None,
            surface_bounds: None,
            viewport_bounds: None,
            window_size: Size::default(),
            bottom_overlay_bounds: None,
            last_layout: None,
            selection: BTreeSet::new(),
            press: None,
            at_edge_since: None,
            zoom_motion: None,
            _subscriptions: [sub, away],
        }
    }

    pub fn host(&self) -> &Entity<H> {
        &self.host
    }

    pub fn design_profile(&self) -> &DesignProfile {
        &self.profile
    }

    pub fn set_design_profile(&mut self, profile: DesignProfile, cx: &mut Context<Self>) {
        self.profile = profile;
        self.drawn.clear();
        cx.notify();
    }

    pub fn set_chrome(&mut self, chrome: CanvasChrome, cx: &mut Context<Self>) {
        self.chrome = chrome;
        self.drawn.clear();
        cx.notify();
    }

    pub fn set_scroll_gesture(&mut self, scroll: ScrollGesture, cx: &mut Context<Self>) {
        self.chrome.scroll = scroll;
        cx.notify();
    }

    pub fn cycle_design_profile(&mut self, cx: &mut Context<Self>) {
        let next = match self.profile.profile_id.as_str() {
            "compact_task" => DesignProfile::spacious_editorial(),
            "spacious_editorial" => DesignProfile::dense_topology(),
            _ => DesignProfile::compact_task(),
        };
        self.profile = next;
        self.drawn.clear();
        cx.notify();
    }

    pub fn register_node_presenter(
        &mut self,
        presenter: Arc<dyn NodePresenter>,
        cx: &mut Context<Self>,
    ) {
        self.node_presenters.register(presenter);
        self.drawn.clear();
        cx.notify();
    }

    pub fn register_edge_presenter(
        &mut self,
        presenter: Arc<dyn EdgePresenter>,
        cx: &mut Context<Self>,
    ) {
        self.edge_presenters.register(presenter);
        cx.notify();
    }

    pub fn transform(&self) -> ViewportTransform {
        self.transform
    }

    pub fn set_transform(&mut self, transform: ViewportTransform, cx: &mut Context<Self>) {
        self.transform = ViewportTransform::new(transform.pan_x, transform.pan_y, transform.zoom);
        self.camera_moved_by_hand(cx);
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        self.transform.pan_by(dx, dy);
        self.camera_moved_by_hand(cx);
    }

    pub fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        let next_zoom = (self.transform.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let (cx_px, cy_px) = self
            .viewport_bounds
            .map(|b| {
                (
                    f32::from(b.size.width) * 0.5,
                    f32::from(b.size.height) * 0.5,
                )
            })
            .unwrap_or((480.0, 280.0));
        self.zoom_around_local_point((cx_px, cy_px), next_zoom);
        self.camera_moved_by_hand(cx);
    }

    /// Call after switching the host's display canvas. Re-measure its cards and
    /// prepare focus before the first frame, even for a previously hidden card.
    pub fn projection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.measured_nodes.clear();
        self.drawn.clear();
        self.resting.clear();
        *self.routes.borrow_mut() = RouteMemory::default();
        self.selection.clear();
        self.press = None;
        self.zoom_motion = None;
        self.fitted_viewport = None;
        if self.chrome.focusable_nodes
            && let Some(selected) = self.host.read(cx).selected_placement_id(cx)
        {
            self.node_focus_handle(&selected, window, cx);
        }
        cx.notify();
    }

    /// Frame the whole graph when a [`CameraFit`] is set, otherwise return to 100% at the origin.
    pub fn reset_transform(&mut self, cx: &mut Context<Self>) {
        if self.camera_fit.is_some() {
            self.camera_moved = false;
            self.fitted_viewport = None;
        } else {
            self.transform = ViewportTransform::default();
        }
        cx.notify();
    }

    /// Go back to a camera that framed the whole graph in `viewport`, exactly as it was, and keep
    /// framing the graph from there. A viewport that has changed since is framed anew.
    pub fn resume_framing(
        &mut self,
        at: ViewportTransform,
        viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        self.transform = at;
        self.camera_moved = false;
        self.fitted_viewport = Some(viewport);
        cx.notify();
    }

    /// Keep the whole graph framed until someone pans or zooms.
    pub fn set_camera_fit(&mut self, fit: Option<CameraFit>, cx: &mut Context<Self>) {
        self.camera_fit = fit;
        self.fitted_viewport = None;
        cx.notify();
    }

    /// Find every wire's route again in the next frame. There is no need to, since routes are kept
    /// only for as long as nothing they depend on changes.
    pub fn forget_routes(&mut self, cx: &mut Context<Self>) {
        self.routes.borrow_mut().forget_routes();
        cx.notify();
    }

    /// Whether the camera still frames the whole graph, because nothing has moved it.
    pub fn frames_whole_graph(&self) -> bool {
        self.camera_fit.is_some() && !self.camera_moved
    }

    pub(crate) fn camera_moved_by_hand(&mut self, cx: &mut Context<Self>) {
        self.zoom_motion = None;
        self.camera_moved = true;
        self.follow_active_node = false;
        cx.notify();
    }

    pub fn follow_active_node(&self) -> bool {
        self.follow_active_node
    }

    pub fn set_follow_active_node(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow_active_node = follow;
        cx.notify();
    }

    /// Match the keyboard focus ring to the host's node sheets at every zoom.
    pub fn set_node_focus_radius(&mut self, radius_rems: f32, cx: &mut Context<Self>) {
        self.node_focus_radius_rems = Some(radius_rems);
        cx.notify();
    }

    pub fn set_show_corner_minimap(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_corner_minimap = show;
        cx.notify();
    }

    /// Move keyboard focus to a placed node, or to the canvas while nodes are not focusable.
    pub fn focus_placement(
        &mut self,
        placement_id: &PlacementId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = match self.node_focus.get(placement_id) {
            Some((handle, _)) => {
                if !handle.is_focused(window) {
                    self.expected_focus = Some(placement_id.clone());
                }
                handle.clone()
            }
            None => self.focus_handle.clone(),
        };
        window.focus(&handle, cx);
    }

    /// The node that has keyboard focus itself, rather than a control inside it.
    pub fn focused_placement(&self, window: &Window) -> Option<PlacementId> {
        self.node_focus
            .iter()
            .find(|(_, (handle, _))| handle.is_focused(window))
            .map(|(placement_id, _)| placement_id.clone())
    }

    pub fn surface_bounds(&self) -> Option<Bounds<Pixels>> {
        self.surface_bounds
    }

    pub fn viewport_bounds(&self) -> Option<Bounds<Pixels>> {
        self.viewport_bounds
    }

    pub fn bottom_overlay_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bottom_overlay_bounds
    }

    pub fn last_resolved_layout(&self) -> Option<&ResolvedCanvasLayout> {
        self.last_layout.as_ref()
    }

    pub fn last_resolution_explanation(&self) -> Option<&ResolutionExplanation> {
        self.last_layout.as_ref().map(|l| &l.explanation)
    }

    /// Every connection drawn in the last frame, with its measured ends.
    pub fn resolved_wires(&self) -> Vec<ResolvedWire> {
        self.frame.borrow().wires.clone()
    }

    /// Where each node was laid out in the last frame, in window pixels.
    pub fn node_bounds(&self) -> BTreeMap<PlacementId, CanvasRect> {
        self.frame.borrow().nodes.clone()
    }

    pub fn last_frame_work(&self) -> FrameWork {
        FrameWork {
            nodes_drawn: self.nodes_drawn,
            routes_found: self.routes.borrow().found,
        }
    }

    /// Connections that could not be drawn in full, and why.
    pub fn unresolved_links(&self) -> Vec<UnresolvedLink> {
        self.frame.borrow().unresolved.clone()
    }

    /// Where the row or socket for `port` was laid out in the last frame, in window pixels.
    pub fn port_bounds(&self, port: &PortRef) -> Option<CanvasRect> {
        self.frame
            .borrow()
            .anchors
            .get(port)
            .map(|anchor| anchor.rect)
    }

    pub fn current_metrics(&self) -> MeasuredCanvasMetrics {
        let (vw, vh) = self
            .viewport_bounds
            .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
            .unwrap_or((1280.0, 720.0));
        let overlay_h = self
            .bottom_overlay_bounds
            .map(|b| f32::from(b.size.height))
            .unwrap_or(0.0);
        MeasuredCanvasMetrics {
            viewport_width: vw,
            viewport_height: vh,
            bottom_overlay_height: overlay_h,
            transform: self.transform,
            measured_nodes: self.measured_nodes.clone(),
            size_hints: BTreeMap::new(),
        }
    }

    fn metrics_for(&self, canvas_rec: &CanvasRecord, cx: &Context<Self>) -> MeasuredCanvasMetrics {
        let mut metrics = self.current_metrics();
        let host = self.host.read(cx);
        let owner = host.owner(cx);
        for placement in &canvas_rec.placements {
            let hint = match self.node_presenters.find_matching(&placement.target, owner) {
                Some(presenter) => presenter.size_hint(&placement.target, owner),
                None => host.node_size_hint(placement, cx),
            };
            if let Some(hint) = hint {
                metrics
                    .size_hints
                    .insert(placement.placement_id.clone(), hint);
            }
        }
        metrics
    }

    pub(crate) fn zoom_around_local_point(&mut self, local_pt: (f32, f32), next_zoom: f32) {
        let old_zoom = self.transform.zoom.max(MIN_ZOOM);
        let clamped = next_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let world_x = (local_pt.0 - self.transform.pan_x) / old_zoom;
        let world_y = (local_pt.1 - self.transform.pan_y) / old_zoom;
        self.transform.zoom = clamped;
        self.transform.pan_x = local_pt.0 - world_x * clamped;
        self.transform.pan_y = local_pt.1 - world_y * clamped;
    }

    pub(crate) fn local_viewport_point(&self, window_pos: Point<Pixels>) -> (f32, f32) {
        if let Some(b) = self.viewport_bounds {
            (
                f32::from(window_pos.x - b.origin.x),
                f32::from(window_pos.y - b.origin.y),
            )
        } else {
            (f32::from(window_pos.x), f32::from(window_pos.y))
        }
    }

    pub(crate) fn screen_to_canvas(&self, local_pt: (f32, f32)) -> CanvasPoint {
        let z = self.transform.zoom.max(MIN_ZOOM);
        CanvasPoint::new(
            (local_pt.0 - self.transform.pan_x) / z,
            (local_pt.1 - self.transform.pan_y) / z,
        )
    }

    /// Resolve both ends of every connection to named ports on this canvas.
    pub(crate) fn resolve_connections<'c>(
        &self,
        canvas_rec: &'c CanvasRecord,
        cx: &Context<Self>,
    ) -> Vec<(&'c GraphConnection, ConnectionEnds)> {
        let host = self.host.read(cx);
        let owner = host.owner(cx);
        let mut index = EndpointIndex::new(canvas_rec);
        if canvas_rec
            .connections
            .iter()
            .any(|c| matches!(c.to, ConnectionTarget::WorkAssignment { .. }))
        {
            for work in host.active_work_summaries(cx) {
                if let Some(placement_id) = work.linked_placement {
                    index.link_work(work.work_id, placement_id);
                }
            }
        }
        canvas_rec
            .connections
            .iter()
            .map(|connection| {
                let ends = match (
                    index.source(&connection.from, owner),
                    index.target(&connection.to),
                ) {
                    (Ok(from), Ok(to)) => Ok((from, to)),
                    (Ok(from), Err(gap)) => Err((Some(from), gap.reason)),
                    (Err(gap), Ok(to)) => Err((Some(to), gap.reason)),
                    (Err(from), Err(to)) => Err((None, format!("{}; {}", from.reason, to.reason))),
                };
                (connection, ends)
            })
            .collect()
    }

    /// Placed machines and runs the host has no live data for.
    fn unavailable_placements(
        &self,
        canvas_rec: &CanvasRecord,
        cx: &Context<Self>,
    ) -> BTreeSet<PlacementId> {
        let host = self.host.read(cx);
        canvas_rec
            .placements
            .iter()
            .filter(|placement| is_external(&placement.target))
            .filter(|placement| {
                host.external_status(&placement.target, cx) == ExternalStatus::Unavailable
            })
            .map(|placement| placement.placement_id.clone())
            .collect()
    }

    /// Every node as it is drawn now, which may be on its way to its place.
    fn places(
        &self,
        layout: &ResolvedCanvasLayout,
        cx: &Context<Self>,
    ) -> BTreeMap<PlacementId, CanvasRect> {
        let host = self.host.read(cx);
        let place = |(id, rect): (&PlacementId, &CanvasRect)| {
            let offset = host.drawn_offset(id, cx);
            let (x, y) = (rect.x + offset.x, rect.y + offset.y);
            (id.clone(), CanvasRect::new(x, y, rect.width, rect.height))
        };
        layout.node_rects.iter().map(place).collect()
    }

    fn wire_layer(
        &self,
        canvas_rec: &CanvasRecord,
        layout: &ResolvedCanvasLayout,
        cx: &Context<Self>,
    ) -> (WireLabelLayer, BTreeMap<PlacementId, BTreeSet<PortKey>>) {
        let palette = CanvasPalette::of(cx);
        let unavailable = self.unavailable_placements(canvas_rec, cx);
        let owner = self.host.read(cx).owner(cx);
        let zoom = self.transform.zoom;
        let on_screen = |corner: CanvasPoint| {
            let at = self.transform.canvas_to_screen(corner);
            let origin = self.viewport_bounds.map_or(Point::default(), |b| b.origin);
            CanvasPoint::new(at.x + f32::from(origin.x), at.y + f32::from(origin.y))
        };
        let mut wires = Vec::new();
        let mut unresolved = Vec::new();
        let mut connected: BTreeMap<PlacementId, BTreeSet<PortKey>> = BTreeMap::new();
        for (connection, ends) in self.resolve_connections(canvas_rec, cx) {
            for port in match &ends {
                Ok((from, to)) => vec![from, to],
                Err((placed, _)) => placed.iter().collect(),
            } {
                connected
                    .entry(port.placement_id.clone())
                    .or_default()
                    .insert(port.key.clone());
            }
            let fallback = |port: &PortRef| {
                fallback_port_y(port, canvas_rec, owner, layout.port_anchor_y_px) * zoom
            };
            match ends {
                Ok((from, to)) => {
                    let (mut style, mut decoration) =
                        self.edge_presenters.resolve(connection, owner, cx);
                    if unavailable.contains(&from.placement_id)
                        || unavailable.contains(&to.placement_id)
                    {
                        style.dashed = true;
                        match decoration.emphasis {
                            // Still what someone is looking at. The dashes say the rest.
                            EdgeEmphasis::Active => {}
                            EdgeEmphasis::Normal => style.stroke_color = palette.ink_muted,
                            EdgeEmphasis::Quiet => {
                                style.stroke_color =
                                    palette.ink_muted.opacity(style.stroke_color.a);
                            }
                        }
                        style.badge_label = format!("{} (status unavailable)", style.badge_label);
                        decoration.icon = Some(IconName::Unlink);
                    }
                    wires.push(WireSpec {
                        connection_id: connection.connection_id.clone(),
                        from_fallback_y: fallback(&from),
                        to_fallback_y: fallback(&to),
                        from,
                        to,
                        corners: self
                            .edge_presenters
                            .corners(connection, owner, cx)
                            .into_iter()
                            .map(on_screen)
                            .collect(),
                        style,
                        decoration,
                        capped: false,
                    });
                }
                Err((placed, reason)) => unresolved.push(UnresolvedSpec {
                    fallback_y: placed.as_ref().map_or(0.0, fallback),
                    link: UnresolvedLink {
                        connection_id: connection.connection_id.clone(),
                        relationship: connection.relationship,
                        placed,
                        reason,
                        stub: None,
                    },
                }),
            }
        }
        let host_relations = self.host.read(cx).host_relations(&canvas_rec.canvas_id, cx);
        let fallback_y = layout.port_anchor_y_px * zoom;
        for rel in host_relations {
            connected
                .entry(rel.from.placement_id.clone())
                .or_default()
                .insert(rel.from.key.clone());
            connected
                .entry(rel.to.placement_id.clone())
                .or_default()
                .insert(rel.to.key.clone());
            wires.push(WireSpec {
                connection_id: rel.id,
                from_fallback_y: fallback_y,
                to_fallback_y: fallback_y,
                from: rel.from,
                to: rel.to,
                corners: rel.corners.into_iter().map(on_screen).collect(),
                style: rel.style,
                decoration: rel.decoration,
                capped: rel.capped,
            });
        }
        (
            WireLabelLayer {
                frame: Rc::clone(&self.frame),
                memory: Rc::clone(&self.routes),
                nodes: self.places(layout, cx),
                camera: {
                    let origin = on_screen(CanvasPoint::new(0.0, 0.0));
                    (origin.x, origin.y)
                },
                view: self.viewport_bounds.map(canvas_rect),
                wires,
                unresolved,
                scale: zoom,
            },
            connected,
        )
    }

    /// Refit an untouched camera when the viewport changes size or nodes are first measured.
    fn refit_camera(
        &mut self,
        canvas_rec: &CanvasRecord,
        metrics: &MeasuredCanvasMetrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(fit) = self.camera_fit.filter(|_| !self.camera_moved) else {
            return;
        };
        let viewport = (metrics.viewport_width, metrics.viewport_height);
        if self.fitted_viewport == Some(viewport) {
            return;
        }
        let layout = CanvasLayoutResolver::resolve(canvas_rec, &self.profile, metrics, None);
        if let Some(nodes) = layout.content_bounds() {
            let content = self
                .host
                .read(cx)
                .captions(cx)
                .iter()
                .map(|caption| CanvasRect::new(caption.position.x, caption.position.y, 1.0, 1.0))
                .fold(nodes, |all, caption| all.union(&caption));
            self.transform = CanvasLayoutResolver::fit_transform(content, metrics, fit);
        }
        let settled = self.viewport_bounds.is_some()
            && canvas_rec
                .placements
                .iter()
                .all(|p| self.measured_nodes.contains_key(&p.placement_id));
        if settled {
            self.fitted_viewport = Some(viewport);
        } else {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    /// Pan just far enough to bring a node into view.
    pub fn reveal(&mut self, placement_id: &PlacementId, cx: &mut Context<Self>) {
        const MARGIN: f32 = 24.0;
        let (Some(view), Some(rect)) = (
            self.viewport_bounds,
            self.last_layout
                .as_ref()
                .and_then(|layout| layout.node_rects.get(placement_id)),
        ) else {
            return;
        };
        let at = self
            .transform
            .canvas_to_screen(CanvasPoint::new(rect.x, rect.y));
        let zoom = self.transform.zoom;
        let step = |start: f32, length: f32, room: f32| {
            if start >= 0.0 && start + length <= room {
                return 0.0;
            }
            // When it does not fit, its start matters more.
            (room - MARGIN - length - start).min(0.0) + (MARGIN - start).max(0.0)
        };
        let dx = step(at.x, rect.width * zoom, view.size.width.into());
        let dy = step(at.y, rect.height * zoom, view.size.height.into());
        if dx != 0.0 || dy != 0.0 {
            self.pan_by(dx, dy, cx);
        }
    }

    /// One view can show many canvases over its life, so keep per-node state only for this one.
    fn forget_absent_nodes(&mut self, canvas_rec: &CanvasRecord) {
        let placements = canvas_rec.placements.iter();
        if placements.map(|p| &p.placement_id).eq(&self.shown) {
            return;
        }
        self.shown = canvas_rec
            .placements
            .iter()
            .map(|placement| placement.placement_id.clone())
            .collect();
        let present: BTreeSet<&PlacementId> = canvas_rec
            .placements
            .iter()
            .map(|placement| &placement.placement_id)
            .collect();
        self.measured_nodes.retain(|id, _| present.contains(id));
        self.node_focus.retain(|id, _| present.contains(id));
        self.drawn.retain(|id, _| present.contains(id));
        self.resting.retain(|id, _| present.contains(id));
        self.selection.retain(|id| present.contains(id));
        self.keep_only_several();
        self.let_go_of_absent(&present);
    }

    fn node_focus_handle(
        &mut self,
        placement_id: &PlacementId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        if let Some((handle, _)) = self.node_focus.get(placement_id) {
            return handle.clone();
        }
        let handle = cx.focus_handle().tab_index(0).tab_stop(true);
        let selected = placement_id.clone();
        let subscription = cx.on_focus(&handle, window, move |view, window, cx| {
            view.select(&selected, cx);
            let expected = view.expected_focus.take();
            if expected.as_ref() != Some(&selected) && window.last_input_was_keyboard() {
                view.reveal(&selected, cx);
            }
        });
        self.node_focus
            .insert(placement_id.clone(), (handle.clone(), subscription));
        handle
    }

    pub(crate) fn select(&mut self, placement_id: &PlacementId, cx: &mut Context<Self>) {
        self.host.update(cx, |host, cx| {
            if host.selected_placement_id(cx).as_ref() != Some(placement_id) {
                host.select_placement(Some(placement_id.clone()), cx);
            }
        });
    }

    fn render_node_body(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = &args.placement.target;
        let presenter = {
            let host_ref = self.host.read(cx);
            self.node_presenters
                .find_matching(target, host_ref.owner(cx))
                .cloned()
        };
        if presenter.is_none()
            && let Some(body) = self
                .host
                .update(cx, |h, cx| h.render_host_node(args, window, cx))
        {
            return body;
        }
        let host_ref = self.host.read(cx);
        let external_status = is_external(target).then(|| host_ref.external_status(target, cx));
        let ctx = NodePresentationContext {
            canvas: args.canvas,
            placement: args.placement,
            owner: host_ref.owner(cx),
            layout: args.layout,
            detail_level: args.detail_level,
            is_selected: args.is_selected,
            is_active: args.is_active,
            node: args.node,
            external_status: external_status.as_ref(),
        };
        match presenter {
            Some(presenter) => presenter.render(&ctx, window, cx),
            None => render_standalone_default_node(&ctx, cx),
        }
    }

    /// Whether a node can go undrawn because it is outside the view.
    fn may_rest(
        &self,
        placement_id: &PlacementId,
        rect: &CanvasRect,
        connected: &BTreeSet<PortKey>,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        /// Shadows and sockets reach beyond a node, and the next frame of a pan should be ready.
        const MARGIN: f32 = 64.0;
        /// How far the camera can close in before measurements in device pixels are too coarse.
        const CLOSER: f32 = 1.5;
        let Some(view) = self.viewport_bounds else {
            return false;
        };
        // Until it has been drawn as it is now, there is no telling its size and ports.
        let known = self.measured_nodes.contains_key(placement_id)
            && self.drawn.get(placement_id).is_some_and(|drawn| {
                drawn.connected == *connected && self.transform.zoom <= drawn.zoom * CLOSER
            });
        if !known || self.is_dragged(placement_id) {
            return false;
        }
        let on_screen = self.on_screen(placement_id, rect, cx);
        // The viewport was measured in the last frame, and the window may be larger by now.
        let grown = |now: Pixels, then: Pixels| f32::from(now - then).max(0.0);
        let window_size = window.viewport_size();
        let view = CanvasRect::new(
            0.0,
            0.0,
            f32::from(view.size.width) + grown(window_size.width, self.window_size.width),
            f32::from(view.size.height) + grown(window_size.height, self.window_size.height),
        );
        if on_screen.intersects_with_gap(&view, MARGIN * 2.0) {
            return false;
        }
        // A control inside it may be in use.
        self.node_focus
            .get(placement_id)
            .is_none_or(|(handle, _)| !handle.contains_focused(window, cx))
    }

    /// A node's rectangle in pixels from the viewport's corner.
    fn on_screen(
        &self,
        placement_id: &PlacementId,
        rect: &CanvasRect,
        cx: &Context<Self>,
    ) -> CanvasRect {
        let offset = self.host.read(cx).drawn_offset(placement_id, cx);
        let at = self
            .transform
            .canvas_to_screen(CanvasPoint::new(rect.x + offset.x, rect.y + offset.y));
        let zoom = self.transform.zoom;
        CanvasRect::new(at.x, at.y, rect.width * zoom, rect.height * zoom)
    }

    /// Stand in for a node outside the view: its wires still need its ports, and Tab its place.
    fn rest(
        &mut self,
        placement_id: &PlacementId,
        rect: &CanvasRect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let place = self.on_screen(placement_id, rect, cx);
        let origin = self.viewport_bounds.map_or(Point::default(), |b| b.origin);
        let node = CanvasRect::new(
            place.x + f32::from(origin.x),
            place.y + f32::from(origin.y),
            place.width,
            place.height,
        );
        let ports = self.resting.get(placement_id);
        self.frame
            .borrow_mut()
            .rest_node(placement_id, node, ports.map_or(&[], Vec::as_slice));
        if !self.chrome.focusable_nodes {
            return None;
        }
        let handle = self.node_focus_handle(placement_id, window, cx);
        let placeholder = div()
            .id(node_frame_id(placement_id))
            .role(Role::Group)
            .track_focus(&handle)
            .absolute()
            .left(px(place.x))
            .top(px(place.y))
            .w(px(place.width))
            .h(px(place.height))
            .test_support();
        Some(placeholder.into_any_element())
    }

    fn render_node_frame(
        &mut self,
        canvas_rec: &CanvasRecord,
        layout: &ResolvedCanvasLayout,
        node: PlacedNode<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PlacedNode {
            placement,
            connected,
            is_selected,
            is_active,
        } = node;
        let pid = placement.placement_id.clone();
        let rect = layout.node_rects.get(&pid).copied().unwrap_or_default();
        let zoom = self.transform.zoom;
        let offset = self.host.read(cx).drawn_offset(&pid, cx);
        let screen = self
            .transform
            .canvas_to_screen(CanvasPoint::new(rect.x + offset.x, rect.y + offset.y));
        let menu = self.host.read(cx).node_menu(&pid, cx);
        let view = cx.entity();

        let node = {
            let (view, cid, pid) = (view.clone(), canvas_rec.canvas_id.clone(), pid.clone());
            NodeHandle::new(
                pid.clone(),
                Rc::clone(&self.frame),
                connected,
                self.chrome.drag_by == DragBy::Header,
                move |event, window, cx| {
                    cx.stop_propagation();
                    view.update(cx, |view, cx| {
                        view.press_node(event, cid.clone(), &pid, true, window, cx);
                    });
                },
            )
        };
        let args = HostNodeRenderArgs {
            canvas: canvas_rec,
            placement,
            layout,
            detail_level: layout.detail_level,
            zoom,
            is_selected,
            is_active,
            node: &node,
        };
        let body = self.render_node_body(&args, window, cx);
        let focus = self
            .chrome
            .focusable_nodes
            .then(|| self.node_focus_handle(&pid, window, cx));
        let ringed = !self.host.read(cx).shows_own_focus(&pid, cx);
        let (ring, surface) = (cx.theme().blue, self.surface_color(cx));
        let band = |color, spread| BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(spread),
            inset: false,
        };
        let grip_color = cx.theme().muted_foreground.opacity(0.45);
        let grip = (self.chrome.drag_by == DragBy::Grip).then(|| {
            let node = node.clone();
            div()
                .id(drag_id(&pid))
                .w_full()
                .h(px(10.0 * zoom))
                .flex()
                .items_center()
                .justify_center()
                .cursor_grab()
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    node.begin_drag(event, window, cx);
                })
                .child(
                    div()
                        .w(px(28.0 * zoom))
                        .h(px(3.0 * zoom))
                        .rounded_full()
                        .bg(grip_color),
                )
                .test_support()
        });
        let frame = Rc::clone(&self.frame);
        let measured_id = pid.clone();

        let chosen = (view.clone(), pid.clone());
        let (pressed, pressed_canvas) = (chosen.clone(), canvas_rec.canvas_id.clone());
        let by_node = self.chrome.drag_by == DragBy::Node;
        let grabbable = by_node && self.host.read(cx).is_draggable(&pid, cx);
        let node = div()
            .id(node_frame_id(&pid))
            .role(Role::Group)
            .aria_selected(is_selected)
            .test_support()
            .when_some(focus, |node, handle| {
                node.track_focus(&handle)
                    .rounded(
                        self.node_focus_radius_rems
                            .map_or(px(12.0), |r| window.rem_size() * r)
                            * zoom,
                    )
                    .when(ringed, |node| {
                        node.focus_visible(move |style| {
                            // A thin ring set off from the outline, which already shows selection.
                            style.shadow(vec![band(ring, 5.0), band(surface, 3.0)])
                        })
                    })
            })
            .absolute()
            .left(px(screen.x))
            .top(px(screen.y))
            .w(px(rect.width * zoom))
            .on_prepaint(move |bounds, window, cx| {
                record_node(&frame, measured_id.clone(), bounds);
                let measured = MeasuredNodeSize {
                    width: f32::from(bounds.size.width) / zoom,
                    height: f32::from(bounds.size.height) / zoom,
                };
                let rounding = rounding(zoom, window);
                view.update(cx, |view, cx| {
                    let known = view.measured_nodes.insert(measured_id, measured);
                    let settled = known.is_some_and(|known| {
                        (known.width - measured.width).abs() < rounding
                            && (known.height - measured.height).abs() < rounding
                    });
                    if !settled {
                        // Neighbours are placed from this height, so lay them out again.
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                });
            })
            .when(grabbable, |node| node.cursor_grab())
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                // Prevent node clicks from starting a background viewport pan.
                cx.stop_propagation();
                let (view, placement_id) = &pressed;
                view.update(cx, |view, cx| {
                    let canvas_id = pressed_canvas.clone();
                    view.press_node(event, canvas_id, placement_id, by_node, window, cx);
                });
            })
            .when(menu.is_none(), |node| {
                // The plane's menu is not about this node.
                node.on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            })
            .when(menu.is_some(), |node| {
                node.on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    let (view, placement_id) = &chosen;
                    view.update(cx, |view, cx| {
                        view.focus_placement(placement_id, window, cx);
                        view.select(placement_id, cx);
                    });
                })
            })
            .children(grip)
            .child(scaled(zoom, body));
        // Outside the scaled body, so the menu keeps the size of every other menu.
        match menu {
            Some(fill) => node
                .context_menu(move |menu, window, cx| fill(menu, window, cx))
                .into_any_element(),
            None => node.into_any_element(),
        }
    }

    /// Zoom out, current zoom, zoom in, and fit. For a host toolbar or the floating controls.
    pub fn zoom_controls(&self, cx: &Context<Self>) -> AnyElement {
        let zoom_pct = (self.transform.zoom * 100.0).round() as i32;
        let (out, reset, zoom_in) = (cx.entity(), cx.entity(), cx.entity());
        let (reset_label, reset_tip) = if self.camera_fit.is_some() {
            ("Fit the whole graph", "Fit the whole graph")
        } else {
            ("Reset zoom", "Reset zoom to 100%")
        };
        h_flex()
            .gap_0p5()
            .child(
                Button::new("gwb-zoom-out")
                    .small()
                    .ghost()
                    .icon(IconName::Minus)
                    .accessibility_label("Zoom out")
                    .tooltip("Zoom out")
                    .on_click(move |_, _, cx| out.update(cx, |v, cx| v.zoom_by(0.85, cx))),
            )
            .child(
                Button::new("gwb-zoom-reset")
                    .small()
                    .ghost()
                    .label(format!("{zoom_pct}%"))
                    .accessibility_label(reset_label)
                    .tooltip(reset_tip)
                    .on_click(move |_, _, cx| reset.update(cx, |v, cx| v.reset_transform(cx))),
            )
            .child(
                Button::new("gwb-zoom-in")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .accessibility_label("Zoom in")
                    .tooltip("Zoom in")
                    .on_click(move |_, _, cx| zoom_in.update(cx, |v, cx| v.zoom_by(1.18, cx))),
            )
            .into_any_element()
    }

    fn render_captions(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let zoom = self.transform.zoom;
        let ink = CanvasPalette::of(cx).ink_muted;
        self.host
            .read(cx)
            .captions(cx)
            .into_iter()
            .map(|caption| {
                let at = self.transform.canvas_to_screen(caption.position);
                h_flex()
                    .absolute()
                    .left(px(at.x))
                    .top(px(at.y))
                    // Text that is wider than nothing sticks out equally on both sides.
                    .when(caption.centred, |line| line.w(px(0.0)).justify_center())
                    .child(scaled(
                        zoom,
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(rems(0.75))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink)
                            .child(caption.text),
                    ))
                    .into_any_element()
            })
            .collect()
    }

    fn render_floating_controls(&self, cx: &Context<Self>) -> impl IntoElement + use<H> {
        let palette = CanvasPalette::of(cx);
        let view = cx.entity();
        h_flex()
            .id("gwb-canvas-hud")
            .absolute()
            .top_3()
            .right_4()
            .px_1()
            .py_0p5()
            .gap_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(palette.hairline)
            .bg(palette.sheet)
            .shadow_sm()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.zoom_controls(cx))
            .child(
                Button::new("gwb-cycle-design-profile")
                    .small()
                    .ghost()
                    .label(self.profile.label.clone())
                    .tooltip("Switch design profile")
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.cycle_design_profile(cx));
                    }),
            )
            .test_support()
    }

    fn render_spatial_body(
        &mut self,
        canvas_rec: &CanvasRecord,
        active_works: &[ActiveWorkSummary],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(alt) = self
            .host
            .update(cx, |h, cx| h.render_alternate_mode(canvas_rec, window, cx))
        {
            return alt;
        }

        if canvas_rec.placements.is_empty() {
            if let Some(empty) = self
                .host
                .update(cx, |h, cx| h.render_empty_canvas(canvas_rec, window, cx))
            {
                return empty;
            }
            return v_flex()
                .id("gwb-empty-canvas")
                .flex_1()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Empty canvas. Add an input or step to begin.")
                .test_support()
                .into_any_element();
        }

        let active_pid = self.host.read(cx).active_placement_id(cx);
        let selected_pid = self.host.read(cx).selected_placement_id(cx);
        self.follow_host_selection(selected_pid.as_ref());
        let mut metrics = self.metrics_for(canvas_rec, cx);
        self.refit_camera(canvas_rec, &metrics, window, cx);
        metrics.transform = self.transform;
        let mut resolved =
            CanvasLayoutResolver::resolve(canvas_rec, &self.profile, &metrics, active_pid.as_ref());
        if self.follow_active_node
            && let Some(ref apid) = active_pid
            && let Some(followed) =
                CanvasLayoutResolver::follow_active_node_transform(&resolved, apid, &metrics)
        {
            self.transform = followed;
            metrics.transform = followed;
            resolved = CanvasLayoutResolver::resolve(
                canvas_rec,
                &self.profile,
                &metrics,
                active_pid.as_ref(),
            );
        }
        self.last_layout = Some(resolved.clone());
        let before = std::mem::replace(
            &mut *self.frame.borrow_mut(),
            CanvasFrame {
                scale: self.transform.zoom,
                ..CanvasFrame::default()
            },
        );
        self.forget_absent_nodes(canvas_rec);
        let looks = Looks {
            detail: resolved.detail_level,
            host: self.host.read(cx).looks(cx).unwrap_or(self.host_changes),
            rem_size: window.rem_size(),
            font: cx.theme().font_family.clone(),
        };
        if self.looks.as_ref() != Some(&looks) {
            // Nodes may have another height now, which only drawing them tells.
            self.looks = Some(looks);
            self.drawn.clear();
        }
        self.nodes_drawn = 0;
        let mut ports_before = None;

        let (label_layer, mut connected) = self.wire_layer(canvas_rec, &resolved, cx);
        // What is being dragged passes over everything else.
        let (dragged, still): (Vec<_>, Vec<_>) = canvas_rec
            .placements
            .iter()
            .partition(|placement| self.is_dragged(&placement.placement_id));
        let nodes: Vec<AnyElement> = still
            .into_iter()
            .chain(dragged)
            .filter_map(|placement| {
                let pid = &placement.placement_id;
                let connected = connected.remove(pid).unwrap_or_default();
                let rect = resolved.node_rects.get(pid).copied().unwrap_or_default();
                if self.may_rest(pid, &rect, &connected, window, cx) {
                    if !self.resting.contains_key(pid) {
                        let ports = ports_before
                            .get_or_insert_with(|| before.ports_by_node())
                            .remove(pid);
                        self.resting.insert(pid.clone(), ports.unwrap_or_default());
                    }
                    return self.rest(pid, &rect, window, cx);
                }
                self.resting.remove(pid);
                let drawn = Drawn {
                    connected: connected.clone(),
                    zoom: self.transform.zoom,
                };
                self.drawn.insert(pid.clone(), drawn);
                self.nodes_drawn += 1;
                let node = PlacedNode {
                    placement,
                    connected,
                    is_selected: selected_pid.as_ref() == Some(pid) || self.selection.contains(pid),
                    is_active: active_pid.as_ref() == Some(pid),
                };
                Some(self.render_node_frame(canvas_rec, &resolved, node, window, cx))
            })
            .collect();

        let show_minimap = self.show_corner_minimap
            && match self.chrome.minimap {
                MinimapPresence::Always => true,
                MinimapPresence::WhenClipped => resolved.is_clipped(&metrics),
                MinimapPresence::Never => false,
            };
        let minimap = show_minimap.then(|| {
            self.render_corner_minimap(Some(canvas_rec), Some(&resolved), active_works, false, cx)
        });
        let controls = self
            .chrome
            .floating_controls
            .then(|| self.render_floating_controls(cx));

        let mut palette = CanvasPalette::of(cx);
        palette.surface = self.surface_color(cx);
        let frame = Rc::clone(&self.frame);
        let zoom = self.transform.zoom;
        let accent = cx.theme().blue;
        let selection_box = self.selection_box().map(|drawn| {
            div()
                .id("gwb-selection-box")
                .absolute()
                .left(px(drawn.x))
                .top(px(drawn.y))
                .w(px(drawn.width))
                .h(px(drawn.height))
                .border_1()
                .border_color(accent.opacity(0.7))
                .bg(accent.opacity(0.08))
                .test_support()
        });
        // Below the nodes, whose own menus come first.
        let plane = div().id("gwb-plane").absolute().inset_0();
        let plane = match self.host.read(cx).plane_menu(cx) {
            Some(fill) => plane
                .context_menu(move |menu, window, cx| fill(menu, window, cx))
                .into_any_element(),
            None => plane.into_any_element(),
        };
        div()
            .id("gwb-plan-canvas-scroll")
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_plane))
            .on_mouse_move(cx.listener(Self::on_pointer_move))
            .capture_any_mouse_up(cx.listener(Self::on_pointer_up))
            .capture_any_mouse_down(cx.listener(|view, event: &MouseDownEvent, _, cx| {
                // A menu may open now, which would keep the release to itself.
                if event.button != MouseButton::Left {
                    view.release(false, cx);
                }
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_pointer_up))
            .on_scroll(cx.listener(Self::on_viewport_scroll))
            .on_pinch(cx.listener(Self::on_viewport_pinch))
            // Painted below the nodes, from the routes the label layer resolves in prepaint.
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            paint_wires(&frame, &palette, zoom, canvas_rect(bounds), window);
                        });
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .child(plane)
            .children(self.render_captions(cx))
            .children(nodes)
            .child(label_layer)
            .children(selection_box)
            .children(controls)
            .when_some(minimap, |el, mini| {
                el.child(div().absolute().bottom_2().right_2().child(mini))
            })
            .test_support()
            .into_any_element()
    }

    fn surface_color(&self, cx: &Context<Self>) -> Hsla {
        if self.chrome.recessed_surface {
            CanvasPalette::of(cx).surface
        } else {
            cx.theme().background
        }
    }

    fn render_collapsed(
        &mut self,
        canvas_rec: Option<&CanvasRecord>,
        active_works: &[ActiveWorkSummary],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let layout = canvas_rec.map(|rec| {
            let active = self.host.read(cx).active_placement_id(cx);
            let metrics = self.metrics_for(rec, cx);
            CanvasLayoutResolver::resolve(rec, &self.profile, &metrics, active.as_ref())
        });
        self.last_layout.clone_from(&layout);
        let minimap =
            self.render_corner_minimap(canvas_rec, layout.as_ref(), active_works, true, cx);
        let overview = self
            .host
            .update(cx, |h, cx| h.render_collapsed_overview(window, cx));
        if self.chrome.minimap_style == MinimapStyle::Quiet {
            return div()
                .id("gwb-compact-scroll")
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .children(overview)
                .child(div().absolute().bottom_4().right_4().child(minimap))
                .test_support()
                .into_any_element();
        }
        h_flex()
            .id("gwb-compact-scroll")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_4()
            .items_start()
            .when_some(overview, |row, ov| {
                row.child(div().flex_1().min_w_0().child(ov))
            })
            .child(div().flex_shrink_0().child(minimap))
            .test_support()
            .into_any_element()
    }
}

fn node_frame_id(placement_id: &PlacementId) -> SharedString {
    SharedString::from(format!("gwb-node-frame-{}", placement_id.as_str()))
}

/// What drawing the last frame took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameWork {
    /// Nodes that were drawn, because they were in or near the view.
    pub nodes_drawn: usize,
    /// Wires that needed a new route.
    pub routes_found: usize,
}

/// A node as it was last drawn.
struct Drawn {
    connected: BTreeSet<PortKey>,
    zoom: f32,
}

/// What the size and ports of every node depend on.
#[derive(PartialEq)]
struct Looks {
    detail: SemanticDetailLevel,
    host: u64,
    rem_size: Pixels,
    font: SharedString,
}

/// One placement about to be drawn, with the ports its connections use.
struct PlacedNode<'a> {
    placement: &'a CanvasPlacement,
    connected: BTreeSet<PortKey>,
    is_selected: bool,
    is_active: bool,
}

fn is_external(target: &PlacementTarget) -> bool {
    matches!(
        target,
        PlacementTarget::Machine { .. } | PlacementTarget::ActiveRun { .. }
    )
}

/// Height of an unmarked port below its node's top edge, in canvas units: inputs then outputs, in
/// the order the operation declares them, so two named ports never share a point.
fn fallback_port_y(
    port: &PortRef,
    canvas_rec: &CanvasRecord,
    owner: &GraphOwner,
    anchor_y: f32,
) -> f32 {
    let descriptor = canvas_rec
        .placements
        .iter()
        .find(|placement| placement.placement_id == port.placement_id)
        .and_then(|placement| match &placement.target {
            PlacementTarget::Step { step_id } => owner.step(step_id),
            _ => None,
        })
        .and_then(|step| owner.registry().descriptor(&step.kind_id));
    let row = descriptor.map_or(0, |descriptor| {
        let position = |ports: &[gpui_graph::PortSpec], wanted| {
            ports
                .iter()
                .position(|spec| &spec.port_id == wanted)
                .unwrap_or(0)
        };
        match &port.key {
            PortKey::Input(id) => position(&descriptor.inputs, id),
            PortKey::Output(id) => position(&descriptor.outputs, id),
            PortKey::Schedule | PortKey::Contents => descriptor.inputs.len(),
            PortKey::Assignment => descriptor.inputs.len() + 1,
            PortKey::Value | PortKey::Provider => 0,
        }
    });
    anchor_y + row as f32 * FALLBACK_PORT_PITCH
}

impl<H: GraphCanvasHost> Render for GraphCanvasView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Before anything is read, so that camera and nodes move in the same frame.
        self.advance_zoom(window, cx);
        self.advance_edge_pan(window, cx);
        let (active_cid, collapsed, active_works) = {
            let h = self.host.read(cx);
            (
                h.active_canvas_id(cx),
                h.is_minimap_collapsed(cx),
                h.active_work_summaries(cx),
            )
        };
        let canvas_rec = active_cid
            .as_ref()
            .and_then(|cid| self.host.read(cx).display_canvas(cid, cx).cloned());

        let top_chrome = if collapsed {
            None
        } else {
            self.host
                .update(cx, |h, cx| h.render_top_chrome(window, cx))
        };

        let viewport_content: AnyElement = if collapsed {
            self.render_collapsed(canvas_rec.as_ref(), &active_works, window, cx)
        } else if let Some(ref rec) = canvas_rec {
            self.render_spatial_body(rec, &active_works, window, cx)
        } else if let Some(landing) = self.host.update(cx, |h, cx| h.render_landing(window, cx)) {
            landing
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(Tag::secondary().child("No canvas selected"))
                .into_any_element()
        };

        let bottom_overlay = self
            .host
            .update(cx, |h, cx| h.render_bottom_overlay(window, cx));
        if bottom_overlay.is_none() {
            self.bottom_overlay_bounds = None;
        }

        let surface = self.surface_color(cx);
        let foreground = cx.theme().foreground;
        let dot_color = CanvasPalette::of(cx).dot;
        let spacing = visible_grid_spacing(self.profile.grid_spacing_px * self.transform.zoom);
        let offset = (
            self.transform.pan_x.rem_euclid(spacing),
            self.transform.pan_y.rem_euclid(spacing),
        );
        let show_grid = !(collapsed && self.chrome.minimap_style == MinimapStyle::Quiet);

        let this_surface_b = cx.entity();
        let this_vp_b = cx.entity();
        let this_overlay_b = cx.entity();

        div()
            .id("gwb-unified-surface")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(if show_grid {
                surface
            } else {
                cx.theme().background
            })
            .text_color(foreground)
            .overflow_hidden()
            .on_prepaint(move |bounds, _, cx| {
                this_surface_b.update(cx, |v, _| {
                    v.surface_bounds = Some(bounds);
                });
            })
            // Layer 0: ONE continuous spatial dot-grid surface behind canvas AND floating overlay.
            .when(show_grid, |plane| {
                plane.child(
                    canvas(
                        move |bounds, _, _| bounds,
                        move |_, bounds, window, _| {
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                paint_dot_grid(bounds, spacing, offset, dot_color, window);
                            });
                        },
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
            })
            // Layer 1: Unified surface flex column (no divider wall, no separate overlay shelf).
            .child(
                v_flex()
                    .relative()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .when_some(top_chrome, |col, top| col.child(top))
                    .child(
                        div()
                            .id("gwb-spatial-viewport")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .on_prepaint(move |bounds, window, cx| {
                                this_vp_b.update(cx, |v, cx| {
                                    v.window_size = window.viewport_size();
                                    if v.viewport_bounds.replace(bounds) != Some(bounds) {
                                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                                    }
                                });
                            })
                            .child(viewport_content)
                            .test_support(),
                    )
                    .when_some(bottom_overlay, |col, overlay| {
                        col.child(
                            div()
                                .id("gwb-composer-slot")
                                .flex_shrink_0()
                                .w_full()
                                .on_prepaint(move |bounds, _, cx| {
                                    this_overlay_b.update(cx, |v, _| {
                                        v.bottom_overlay_bounds = Some(bounds);
                                    });
                                })
                                .child(overlay)
                                .test_support(),
                        )
                    }),
            )
            .test_support()
    }
}

/// Keep dots at a readable pitch by doubling or halving it, so they stay locked to the camera.
fn visible_grid_spacing(mut spacing: f32) -> f32 {
    spacing = spacing.max(1.0);
    while spacing < 14.0 {
        spacing *= 2.0;
    }
    while spacing > 44.0 {
        spacing *= 0.5;
    }
    spacing
}

fn paint_dot_grid(
    bounds: Bounds<Pixels>,
    spacing: f32,
    offset: (f32, f32),
    dot_color: Hsla,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let mut y = offset.1;
    while y < h {
        let mut x = offset.0;
        while x < w {
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                        size(px(1.5), px(1.5)),
                    ),
                    dot_color,
                )
                .corner_radii(px(0.75)),
            );
            x += spacing;
        }
        y += spacing;
    }
}
