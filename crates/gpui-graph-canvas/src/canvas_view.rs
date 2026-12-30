//! Reusable native GPUI spatial graph canvas (`GraphCanvasView<H>`).
//!
//! - **One camera**: node positions, node contents, wires, labels, the dot grid, and pointer input
//!   all use [`ViewportTransform`]. Node contents scale through the rem size, not by reflowing.
//! - **Named ports**: wires attach to the row or socket a presenter marked for each [`PortKey`],
//!   measured in the same frame. A link whose endpoint is absent is reported, not dropped.
//! - **Unified surface**: top chrome, viewport, and an optional bottom overlay share one plane, and
//!   the overlay never covers the viewport.
//! - **Direct manipulation**: drag a node (or nudge it with the arrow keys), drag or scroll the
//!   plane to pan, and pinch or ⌘-scroll to zoom around the pointer.
//! - **Corner minimap (`#gwb-corner-minimap`)**: live geometry and double-click expansion.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_graph::{
    CameraFit, CanvasLayoutResolver, CanvasPlacement, CanvasPoint, CanvasRecord, CanvasRect,
    ConnectionTarget, DesignProfile, EndpointIndex, GraphConnection, GraphOwner, MAX_ZOOM,
    MIN_ZOOM, MeasuredCanvasMetrics, MeasuredNodeSize, PlacementId, PlacementTarget, PortKey,
    PortRef, ResolutionExplanation, ResolvedCanvasLayout, ViewportTransform,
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
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, PinchEvent, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled, Subscription,
    Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, rems, size,
};

use crate::host::{ActiveWorkSummary, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs};
use crate::ports::{CanvasFrame, NodeHandle, SharedFrame, drag_id};
use crate::presenters::{
    EdgePresenter, EdgePresenterRegistry, NodePresentationContext, NodePresenter,
    NodePresenterRegistry, render_standalone_default_node,
};
use crate::scaled::scaled;
use crate::sheet::CanvasPalette;
use crate::wires::{
    EdgeEmphasis, ResolvedWire, UnresolvedLink, UnresolvedSpec, WireLabelLayer, WireSpec,
    paint_wires, record_node,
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
    /// Drag nodes by the header their presenter wraps in [`NodeHandle::drag_area`], instead of a
    /// grip drawn above each node.
    pub header_drag: bool,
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
            header_drag: false,
            focusable_nodes: false,
            recessed_surface: false,
        }
    }
}

#[derive(Debug, Clone)]
enum CanvasDragMode {
    Pan {
        last_screen: (f32, f32),
    },
    Node {
        canvas_id: gpui_graph::CanvasId,
        placement_id: PlacementId,
        grab_offset_canvas: (f32, f32),
        moved: bool,
    },
}

/// Both ends of a connection, or the one that is present plus why the other is missing.
pub(crate) type ConnectionEnds = Result<(PortRef, PortRef), (Option<PortRef>, String)>;

/// Row spacing assumed for ports a presenter did not mark, in canvas units.
const FALLBACK_PORT_PITCH: f32 = 20.0;

/// Reusable, native GPUI spatial graph canvas widget.
pub struct GraphCanvasView<H: GraphCanvasHost> {
    pub(crate) host: Entity<H>,
    focus_handle: FocusHandle,
    pub(crate) profile: DesignProfile,
    pub(crate) chrome: CanvasChrome,
    transform: ViewportTransform,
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
    surface_bounds: Option<Bounds<Pixels>>,
    viewport_bounds: Option<Bounds<Pixels>>,
    bottom_overlay_bounds: Option<Bounds<Pixels>>,
    last_layout: Option<ResolvedCanvasLayout>,
    drag: Option<CanvasDragMode>,
    _host_sub: Subscription,
}

impl<H: GraphCanvasHost> GraphCanvasView<H> {
    pub fn new(host: Entity<H>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&host, |_, _, cx| cx.notify());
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
            surface_bounds: None,
            viewport_bounds: None,
            bottom_overlay_bounds: None,
            last_layout: None,
            drag: None,
            _host_sub: sub,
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
        cx.notify();
    }

    pub fn set_chrome(&mut self, chrome: CanvasChrome, cx: &mut Context<Self>) {
        self.chrome = chrome;
        cx.notify();
    }

    pub fn cycle_design_profile(&mut self, cx: &mut Context<Self>) {
        let next = match self.profile.profile_id.as_str() {
            "compact_task" => DesignProfile::spacious_editorial(),
            "spacious_editorial" => DesignProfile::dense_topology(),
            _ => DesignProfile::compact_task(),
        };
        self.profile = next;
        cx.notify();
    }

    pub fn register_node_presenter(
        &mut self,
        presenter: Arc<dyn NodePresenter>,
        cx: &mut Context<Self>,
    ) {
        self.node_presenters.register(presenter);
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

    /// Whether the camera still frames the whole graph, because nothing has moved it.
    pub fn frames_whole_graph(&self) -> bool {
        self.camera_fit.is_some() && !self.camera_moved
    }

    fn camera_moved_by_hand(&mut self, cx: &mut Context<Self>) {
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
        &self,
        placement_id: &PlacementId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self
            .node_focus
            .get(placement_id)
            .map_or(&self.focus_handle, |(handle, _)| handle);
        window.focus(handle, cx);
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

    fn zoom_around_local_point(&mut self, local_pt: (f32, f32), next_zoom: f32) {
        let old_zoom = self.transform.zoom.max(MIN_ZOOM);
        let clamped = next_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let world_x = (local_pt.0 - self.transform.pan_x) / old_zoom;
        let world_y = (local_pt.1 - self.transform.pan_y) / old_zoom;
        self.transform.zoom = clamped;
        self.transform.pan_x = local_pt.0 - world_x * clamped;
        self.transform.pan_y = local_pt.1 - world_y * clamped;
    }

    fn local_viewport_point(&self, window_pos: Point<Pixels>) -> (f32, f32) {
        if let Some(b) = self.viewport_bounds {
            (
                f32::from(window_pos.x - b.origin.x),
                f32::from(window_pos.y - b.origin.y),
            )
        } else {
            (f32::from(window_pos.x), f32::from(window_pos.y))
        }
    }

    fn screen_to_canvas(&self, local_pt: (f32, f32)) -> CanvasPoint {
        let z = self.transform.zoom.max(MIN_ZOOM);
        CanvasPoint::new(
            (local_pt.0 - self.transform.pan_x) / z,
            (local_pt.1 - self.transform.pan_y) / z,
        )
    }

    fn on_viewport_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let local = self.local_viewport_point(event.position);
        self.drag = Some(CanvasDragMode::Pan { last_screen: local });
    }

    fn on_viewport_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            // Let go outside the window.
            self.end_drag(cx);
            return;
        }
        let local = self.local_viewport_point(event.position);
        match self.drag.clone() {
            Some(CanvasDragMode::Pan { last_screen }) => {
                let dx = local.0 - last_screen.0;
                let dy = local.1 - last_screen.1;
                self.drag = Some(CanvasDragMode::Pan { last_screen: local });
                self.pan_by(dx, dy, cx);
            }
            Some(CanvasDragMode::Node {
                canvas_id,
                placement_id,
                grab_offset_canvas,
                ..
            }) => {
                if let Some(CanvasDragMode::Node { moved, .. }) = &mut self.drag {
                    *moved = true;
                }
                let world = self.screen_to_canvas(local);
                let next = CanvasPoint::new(
                    (world.x - grab_offset_canvas.0).max(8.0),
                    (world.y - grab_offset_canvas.1).max(8.0),
                );
                self.follow_active_node = false;
                self.host.update(cx, |host, cx| {
                    host.move_placement(&canvas_id, &placement_id, next, cx);
                });
                cx.notify();
            }
            None => {}
        }
    }

    fn on_viewport_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_drag(cx);
    }

    /// Tell the host once that a node it followed has been let go.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(CanvasDragMode::Node {
            canvas_id,
            placement_id,
            moved: true,
            ..
        }) = self.drag.take()
        {
            self.host.update(cx, |host, cx| {
                host.finish_move(&canvas_id, &placement_id, cx);
            });
        }
    }

    fn on_viewport_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(l) => (l.x * 20.0, l.y * 20.0),
            #[cfg(feature = "fast")]
            ScrollDelta::Pages(p) => {
                // A page covers the graph viewport, excluding the host sidebar and chrome.
                let Some(bounds) = self.viewport_bounds else {
                    return;
                };
                (
                    p.x * f32::from(bounds.size.width),
                    p.y * f32::from(bounds.size.height),
                )
            }
        };
        if dx.abs() < 0.01 && dy.abs() < 0.01 {
            return;
        }
        if event.modifiers.control || event.modifiers.platform {
            let anchor = self.local_viewport_point(event.position);
            let factor = if dy > 0.0 { 1.08 } else { 0.925 };
            let next_zoom = (self.transform.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
            self.zoom_around_local_point(anchor, next_zoom);
        } else {
            self.transform.pan_by(dx, dy);
        }
        self.camera_moved_by_hand(cx);
    }

    fn on_viewport_pinch(
        &mut self,
        event: &PinchEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = self.local_viewport_point(event.position);
        self.zoom_around_local_point(anchor, self.transform.zoom * (1.0 + event.delta));
        self.camera_moved_by_hand(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mut focused_node = None;
        if self.chrome.focusable_nodes {
            focused_node = self.focused_placement(window);
            // Keys typed into a control inside a node belong to that control.
            if focused_node.is_none() && !self.focus_handle.is_focused(window) {
                return;
            }
            if let Some(placement_id) = &focused_node
                && event.keystroke.key == "enter"
            {
                self.host.update(cx, |host, cx| {
                    host.activate_placement(placement_id, window, cx);
                });
                cx.stop_propagation();
                return;
            }
        }
        let step = if event.keystroke.modifiers.shift {
            48.0_f32
        } else {
            16.0_f32
        };
        let delta = match event.keystroke.key.as_str() {
            "left" => Some((-step, 0.0)),
            "right" => Some((step, 0.0)),
            "up" => Some((0.0, -step)),
            "down" => Some((0.0, step)),
            _ => None,
        };
        let Some((dx, dy)) = delta else {
            return;
        };
        let (Some(cid), Some(pid), current_pos) = ({
            let h = self.host.read(cx);
            let cid = h.active_canvas_id(cx);
            let pid = focused_node.or_else(|| h.selected_placement_id(cx));
            let pos = cid
                .as_ref()
                .and_then(|c| h.display_canvas(c, cx))
                .and_then(|rec| {
                    pid.as_ref().and_then(|target| {
                        rec.placements
                            .iter()
                            .find(|p| &p.placement_id == target)
                            .map(|p| p.position)
                    })
                });
            (cid, pid, pos)
        }) else {
            return;
        };
        if let Some(pos) = current_pos {
            let next = CanvasPoint::new((pos.x + dx).max(8.0), (pos.y + dy).max(8.0));
            self.follow_active_node = false;
            self.host.update(cx, |host, cx| {
                host.move_placement(&cid, &pid, next, cx);
                host.finish_move(&cid, &pid, cx);
            });
            cx.stop_propagation();
            cx.notify();
        }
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

    fn wire_layer(
        &self,
        canvas_rec: &CanvasRecord,
        anchor_y: f32,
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
            let fallback =
                |port: &PortRef| fallback_port_y(port, canvas_rec, owner, anchor_y) * zoom;
            match ends {
                Ok((from, to)) => {
                    let (mut style, mut decoration) =
                        self.edge_presenters.resolve(connection, owner, cx);
                    if unavailable.contains(&from.placement_id)
                        || unavailable.contains(&to.placement_id)
                    {
                        style.dashed = true;
                        style.stroke_color = if decoration.emphasis == EdgeEmphasis::Quiet {
                            palette.ink_muted.opacity(style.stroke_color.a)
                        } else {
                            palette.ink_muted
                        };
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
                            .corners(connection)
                            .into_iter()
                            .map(on_screen)
                            .collect(),
                        style,
                        decoration,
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
        (
            WireLabelLayer {
                frame: Rc::clone(&self.frame),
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

    /// One view can show many canvases over its life, so keep per-node state only for this one.
    fn forget_absent_nodes(&mut self, canvas_rec: &CanvasRecord) {
        let shown = canvas_rec.placements.len();
        if self.measured_nodes.len() <= shown && self.node_focus.len() <= shown {
            return;
        }
        let present: BTreeSet<&PlacementId> = canvas_rec
            .placements
            .iter()
            .map(|placement| &placement.placement_id)
            .collect();
        self.measured_nodes.retain(|id, _| present.contains(id));
        self.node_focus.retain(|id, _| present.contains(id));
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
        let subscription = cx.on_focus(&handle, window, move |view, _, cx| {
            view.select(&selected, cx);
        });
        self.node_focus
            .insert(placement_id.clone(), (handle.clone(), subscription));
        handle
    }

    fn select(&mut self, placement_id: &PlacementId, cx: &mut Context<Self>) {
        self.host.update(cx, |host, cx| {
            if host.selected_placement_id(cx).as_ref() != Some(placement_id) {
                host.select_placement(Some(placement_id.clone()), cx);
            }
        });
    }

    fn begin_node_drag(
        &mut self,
        event: &MouseDownEvent,
        canvas_id: gpui_graph::CanvasId,
        placement_id: PlacementId,
        origin: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_placement(&placement_id, window, cx);
        window.prevent_default();
        self.select(&placement_id, cx);
        let world = self.screen_to_canvas(self.local_viewport_point(event.position));
        self.drag = Some(CanvasDragMode::Node {
            canvas_id,
            placement_id,
            grab_offset_canvas: (world.x - origin.0, world.y - origin.1),
            moved: false,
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
                self.chrome.header_drag,
                move |event, window, cx| {
                    cx.stop_propagation();
                    view.update(cx, |view, cx| {
                        view.begin_node_drag(
                            event,
                            cid.clone(),
                            pid.clone(),
                            (rect.x, rect.y),
                            window,
                            cx,
                        );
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
        let (ring, surface) = (cx.theme().blue, self.surface_color(cx));
        let band = |color, spread| BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(spread),
            inset: false,
        };
        let grip_color = cx.theme().muted_foreground.opacity(0.45);
        let grip = (!self.chrome.header_drag).then(|| {
            let node = node.clone();
            div()
                .id(drag_id(&pid))
                .w_full()
                .h(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_grab()
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    node.begin_drag(event, window, cx);
                })
                .child(div().w(px(28.0)).h(px(3.0)).rounded_full().bg(grip_color))
                .test_support()
        });
        let frame = Rc::clone(&self.frame);
        let measured_id = pid.clone();

        let chosen = (view.clone(), pid.clone());
        let pressed = chosen.clone();
        let node = div()
            .id(SharedString::from(format!(
                "gwb-node-frame-{}",
                pid.as_str()
            )))
            .test_support()
            .when_some(focus, |node, handle| {
                node.track_focus(&handle)
                    .rounded(
                        self.node_focus_radius_rems
                            .map_or(px(12.0), |r| window.rem_size() * r)
                            * zoom,
                    )
                    .focus_visible(move |style| {
                        // A thin ring set off from the outline, which already shows selection.
                        style.shadow(vec![band(ring, 5.0), band(surface, 3.0)])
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
                view.update(cx, |view, cx| {
                    let previous = view.measured_nodes.insert(measured_id, measured);
                    let settled = previous.is_some_and(|p| {
                        (p.width - measured.width).abs() < 1.0
                            && (p.height - measured.height).abs() < 1.0
                    });
                    if !settled {
                        // Neighbours are placed from this height, so lay them out again.
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                });
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                // Prevent node clicks from starting a background viewport pan.
                cx.stop_propagation();
                pressed.0.update(cx, |view, cx| view.select(&pressed.1, cx));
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
                div()
                    .absolute()
                    .left(px(at.x))
                    .top(px(at.y))
                    .child(scaled(
                        zoom,
                        div()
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
        *self.frame.borrow_mut() = CanvasFrame::default();
        self.forget_absent_nodes(canvas_rec);

        let (label_layer, mut connected) =
            self.wire_layer(canvas_rec, resolved.port_anchor_y_px, cx);
        let nodes: Vec<AnyElement> = canvas_rec
            .placements
            .iter()
            .map(|placement| {
                let pid = &placement.placement_id;
                let node = PlacedNode {
                    placement,
                    connected: connected.remove(pid).unwrap_or_default(),
                    is_selected: selected_pid.as_ref() == Some(pid),
                    is_active: active_pid.as_ref() == Some(pid),
                };
                self.render_node_frame(canvas_rec, &resolved, node, window, cx)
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
        div()
            .id("gwb-plan-canvas-scroll")
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_viewport_mouse_down))
            .on_mouse_move(cx.listener(Self::on_viewport_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_viewport_mouse_up))
            .on_scroll(cx.listener(Self::on_viewport_scroll))
            .on_pinch(cx.listener(Self::on_viewport_pinch))
            // Painted below the nodes, from the routes the label layer resolves in prepaint.
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            paint_wires(&frame, &palette, zoom, window);
                        });
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .children(self.render_captions(cx))
            .children(nodes)
            .child(label_layer)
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
                                    let resized =
                                        v.viewport_bounds.is_none_or(|b| b.size != bounds.size);
                                    v.viewport_bounds = Some(bounds);
                                    if resized {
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
