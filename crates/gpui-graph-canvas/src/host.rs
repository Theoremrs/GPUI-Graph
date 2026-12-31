//! Host integration boundary for [`crate::GraphCanvasView`].
//!
//! A GPUI application can mount the spatial canvas, attach its own
//! [`GraphOwner`], supply optional floating chrome/composer overlays on the unified surface,
//! and bridge active-work controls.

use gpui_graph::{
    CanvasId, CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionId, GraphOwner,
    MeasuredNodeSize, PlacementId, PlacementTarget, PortRef, ResolvedCanvasLayout,
    SemanticDetailLevel,
};
use std::rc::Rc;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{AnyElement, App, Context, Hsla, Window};

use crate::ports::NodeHandle;
use crate::presenters::EdgePresentationStyle;
use crate::sheet::NodeTone;
use crate::wires::EdgeDecoration;

/// Read-only relation supplied directly by a host without encoding it as an
/// execution dependency, containment link, or work assignment.
#[derive(Debug, Clone)]
pub struct HostRelation {
    pub id: ConnectionId,
    pub from: PortRef,
    pub to: PortRef,
    /// Optional intermediate corners in canvas units (bypasses automatic obstacle search).
    pub corners: Vec<CanvasPoint>,
    pub style: EdgePresentationStyle,
    pub decoration: EdgeDecoration,
    /// Paint a perpendicular cap at the target end (e.g. a closed alternative).
    pub capped: bool,
}

/// Host-agnostic summary of one active running work item surfaced in the corner minimap
/// and active-work compact controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWorkSummary {
    pub work_id: String,
    pub title: String,
    pub status_label: String,
    pub linked_placement: Option<PlacementId>,
    pub is_selected_target: bool,
    pub latest_stage_badge: Option<String>,
    pub output_preview: Option<String>,
}

/// What the host knows about a machine or run that lives outside the canvas owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalStatus {
    Reported {
        label: String,
    },
    /// The host has no data for it. Shown as unavailable, never as idle or healthy.
    Unavailable,
}

/// A quiet heading written on the plane itself, such as the name of a column of nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasCaption {
    pub text: String,
    /// Top-left corner in canvas units; moves and scales with the camera.
    pub position: CanvasPoint,
    /// The position is the middle of the top edge instead.
    pub centred: bool,
}

impl CanvasCaption {
    pub fn new(text: impl Into<String>, position: CanvasPoint) -> Self {
        Self {
            text: text.into(),
            position,
            centred: false,
        }
    }

    pub fn centred(text: impl Into<String>, position: CanvasPoint) -> Self {
        Self {
            centred: true,
            ..Self::new(text, position)
        }
    }
}

/// Fills a node's context menu each time it opens.
pub type NodeMenu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// Parameters passed to [`GraphCanvasHost::render_host_node`] when a host supplies custom
/// interactive chrome for standard placements.
pub struct HostNodeRenderArgs<'a> {
    pub canvas: &'a CanvasRecord,
    pub placement: &'a CanvasPlacement,
    pub layout: &'a ResolvedCanvasLayout,
    pub detail_level: SemanticDetailLevel,
    /// Camera zoom, for a node that simplifies further than [`Self::detail_level`] says.
    pub zoom: f32,
    pub is_selected: bool,
    pub is_active: bool,
    /// Port anchors and drag area for this node.
    pub node: &'a NodeHandle,
}

/// Public integration contract implemented by any GPUI host entity mounting [`crate::GraphCanvasView`].
pub trait GraphCanvasHost: Sized + 'static {
    /// Read the authoritative [`GraphOwner`] (which may use custom [`gpui_graph::ObjectOwner`],
    /// [`gpui_graph::CanvasStore`], and [`gpui_graph::ExecutionOwner`] backends).
    fn owner<'a>(&'a self, cx: &'a App) -> &'a GraphOwner;

    /// Currently open [`CanvasId`], or `None` when displaying the graph home/landing state.
    fn active_canvas_id(&self, cx: &App) -> Option<CanvasId>;

    /// The drawing to display and navigate. A host can project another layout
    /// or subset of the same graph while retaining placement IDs and focus.
    /// Route moves to that projection in [`Self::move_placement`] as well.
    fn display_canvas<'a>(&'a self, id: &CanvasId, cx: &'a App) -> Option<&'a CanvasRecord> {
        self.owner(cx).canvas(id)
    }

    /// Read-only relations supplied directly by the host when domain links are not
    /// execution dependencies, containment links, or work assignments.
    fn host_relations(&self, _canvas_id: &CanvasId, _cx: &App) -> Vec<HostRelation> {
        Vec::new()
    }

    /// Currently active/running placement on the canvas (tracked when active-node following is on).
    fn active_placement_id(&self, _cx: &App) -> Option<PlacementId> {
        None
    }

    /// Currently selected placement on the canvas.
    fn selected_placement_id(&self, _cx: &App) -> Option<PlacementId> {
        None
    }

    /// Notify the host when the user selects or clears a placement on the canvas.
    fn select_placement(&mut self, _placement_id: Option<PlacementId>, _cx: &mut Context<Self>) {}

    /// Open a node's main detail or editor (Enter on a focused node, or a double-click).
    fn activate_placement(
        &mut self,
        _placement_id: &PlacementId,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    /// State shown for a placement in the minimap.
    fn placement_tone(&self, _placement_id: &PlacementId, _cx: &App) -> NodeTone {
        NodeTone::Neutral
    }

    /// Minimap colour for a state the host defines itself, in place of the tone's own.
    fn placement_accent(&self, _placement_id: &PlacementId, _cx: &App) -> Option<Hsla> {
        None
    }

    /// Width a host-drawn node wants, and its height until it has been measured.
    fn node_size_hint(&self, _placement: &CanvasPlacement, _cx: &App) -> Option<MeasuredNodeSize> {
        None
    }

    /// Counts the changes that could give a node another size or other ports. A node outside the view
    /// is not drawn, except once after each of these, so that its wires stay where they belong.
    ///
    /// Without a count, any notification from the host is taken for such a change. A host that
    /// leaves moves out of its count lets nodes outside the view rest while one is dragged.
    fn looks(&self, _cx: &App) -> Option<u64> {
        None
    }

    /// Headings drawn on the plane behind the nodes, and kept in view by the camera fit.
    fn captions(&self, _cx: &App) -> Vec<CanvasCaption> {
        Vec::new()
    }

    /// Live status of a placed machine or run.
    ///
    /// Runs default to a matching [`ActiveWorkSummary`]. Machines have no default source.
    fn external_status(&self, target: &PlacementTarget, cx: &App) -> ExternalStatus {
        let PlacementTarget::ActiveRun { run_id, .. } = target else {
            return ExternalStatus::Unavailable;
        };
        self.active_work_summaries(cx)
            .into_iter()
            .find(|work| &work.work_id == run_id)
            .map_or(ExternalStatus::Unavailable, |work| {
                ExternalStatus::Reported {
                    label: work.status_label,
                }
            })
    }

    /// Commit a layout-only node relocation (dragged via pointer or nudged via keyboard).
    fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    );

    /// A drag was let go, or a nudge applied, after [`Self::move_placement`] followed it. The place
    /// to rearrange what the node now covers, which would be restless while it still moves.
    fn finish_move(
        &mut self,
        _canvas_id: &CanvasId,
        _placement_id: &PlacementId,
        _cx: &mut Context<Self>,
    ) {
    }

    /// Where a node is drawn relative to its position, in canvas units. A host that animates a move
    /// sets the final position at once, so layout is settled, and lets this run out to zero.
    fn drawn_offset(&self, _placement_id: &PlacementId, _cx: &App) -> CanvasPoint {
        CanvasPoint::new(0.0, 0.0)
    }

    /// Whether a node already shows by itself that it is selected, which is where the keyboard is. It
    /// then gets no ring around it.
    fn shows_own_focus(&self, _: &PlacementId, _: &App) -> bool {
        false
    }

    /// The menu a secondary click or Shift-F10 opens on a node. The node is selected first.
    fn node_menu(&self, _placement_id: &PlacementId, _cx: &App) -> Option<NodeMenu> {
        None
    }

    /// The menu a secondary click opens beside the nodes, on the plane.
    fn plane_menu(&self, _cx: &App) -> Option<NodeMenu> {
        None
    }

    /// Whether a node can be moved by hand. Dragging one that cannot pans the canvas.
    fn is_draggable(&self, _placement_id: &PlacementId, _cx: &App) -> bool {
        true
    }

    /// Whether the workspace is currently collapsed into compact/minimap overview mode.
    fn is_minimap_collapsed(&self, _cx: &App) -> bool {
        false
    }

    /// Expand or collapse between the corner minimap / compact overview and the full workspace
    /// (invoked e.g. on double-clicking the corner minimap or clicking Expand/Collapse).
    fn set_minimap_collapsed(&mut self, _collapsed: bool, _cx: &mut Context<Self>) {}

    /// Active running work items for minimap following and compact steering/stop controls.
    fn active_work_summaries(&self, _cx: &App) -> Vec<ActiveWorkSummary> {
        Vec::new()
    }

    /// Select a named active work item as the explicit steering target.
    fn select_active_work_target(&mut self, _work_id: &str, _cx: &mut Context<Self>) {}

    /// Cooperatively stop one specifically named active work item without affecting siblings.
    fn stop_active_work(&mut self, _work_id: &str, _cx: &mut Context<Self>) {}

    /// Optional host-specific fallback renderer for standard nodes when no consumer
    /// [`crate::NodePresenter`] in [`crate::NodePresenterRegistry`] claimed the node.
    ///
    /// Returning `None` uses `gpui-graph-canvas`'s built-in standalone node renderer. A node outside
    /// the view is not drawn, so this is no place to keep something going. Its size may depend on
    /// [`HostNodeRenderArgs::detail_level`], but not on the zoom.
    fn render_host_node(
        &mut self,
        _args: &HostNodeRenderArgs<'_>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional quiet top context header rendered directly on the unified canvas surface.
    fn render_top_chrome(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional custom body when `active_canvas_id()` is `None` (e.g., saved-canvas launcher).
    fn render_landing(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional custom empty-canvas callout when an open canvas has zero placements.
    fn render_empty_canvas(
        &mut self,
        _canvas: &CanvasRecord,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional alternate body for non-spatial sub-modes (e.g., `Operate` or `History` ledger)
    /// while remaining on the exact same unified canvas surface above the bottom overlay.
    fn render_alternate_mode(
        &mut self,
        _canvas: &CanvasRecord,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional compact overview body shown beside the corner minimap when `is_minimap_collapsed()` is true.
    fn render_collapsed_overview(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional floating bottom overlay (such as a multiline steering/prompt composer) sitting
    /// directly on the unified canvas surface with automatic non-overlapping exclusion measurement.
    fn render_bottom_overlay(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }
}
