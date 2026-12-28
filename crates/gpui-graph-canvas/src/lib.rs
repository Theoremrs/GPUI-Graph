//! Reusable, Platinum-independent native GPUI spatial graph canvas (`EXT-010`, `PKG-003`, `GWB-MM-T08`).
//!
//! Pairs with [`gpui_graph_workbench`] to provide:
//! - [`GraphCanvasView`]: interactive canvas with one camera transform for nodes, wires, grid, and
//!   input; pointer and keyboard node movement; and a corner minimap (`#gwb-corner-minimap`).
//! - [`GraphCanvasHost`]: host adapter trait requiring zero Platinum application types.
//! - [`NodePresenterRegistry`] & [`EdgePresenterRegistry`]: consumer-supplied node and edge
//!   presentation.
//! - [`ports`] and [`sheet`]: named port anchors that wires are pinned to, and compact node parts
//!   ([`NodeSheet`], [`SheetRow`], [`SheetGroup`]) that place sockets on a node's outline.

pub mod canvas_view;
pub mod host;
mod minimap;
pub mod ports;
pub mod presenters;
mod scaled;
pub mod sheet;
pub mod wires;

pub use canvas_view::{CanvasChrome, GraphCanvasView, MinimapPresence, MinimapStyle};
pub use host::{
    ActiveWorkSummary, CanvasCaption, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs,
};
pub use ports::NodeHandle;
pub use presenters::{
    EdgePresentationStyle, EdgePresenter, EdgePresenterRegistry, NodePresentationContext,
    NodePresenter, NodePresenterRegistry, default_edge_decoration, default_edge_style,
    render_standalone_default_node,
};
pub use sheet::{
    CanvasPalette, NodeSheet, NodeTone, SHEET_RADIUS_REMS, SheetGroup, SheetHeader, SheetRow,
    socket,
};
pub use wires::{EdgeDecoration, EdgeEmphasis, EdgeLabelPolicy, ResolvedWire, UnresolvedLink};
