//! Reusable, native GPUI spatial graph canvas.
//!
//! Pairs with [`gpui_graph`] to provide:
//! - [`GraphCanvasView`]: interactive canvas with one camera transform for nodes, wires, grid, and
//!   input; React Flow's [`gestures`]; and a corner minimap (`#gwb-corner-minimap`).
//! - [`GraphCanvasHost`]: adapter for the application that owns the graph.
//! - [`NodePresenterRegistry`] & [`EdgePresenterRegistry`]: consumer-supplied node and edge
//!   presentation.
//! - [`ports`] and [`sheet`]: named port anchors that wires are pinned to, and compact node parts
//!   ([`NodeSheet`], [`SheetRow`], [`SheetGroup`]) that place sockets on a node's outline.

pub mod canvas_view;
pub mod gestures;
pub mod host;
mod minimap;
pub mod ports;
pub mod presenters;
mod scaled;
pub mod sheet;
pub mod wires;

pub use canvas_view::{CanvasChrome, FrameWork, GraphCanvasView, MinimapPresence, MinimapStyle};
pub use gestures::{DragBy, ScrollGesture};
pub use host::{
    ActiveWorkSummary, CanvasCaption, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs, NodeMenu,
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
