//! Production-shaped headless GPUI benchmark fixtures for [`gpui_graph_canvas::GraphCanvasView`].
//!
//! Uses only public APIs from `gpui-graph` and `gpui-graph-canvas`, without enabling any crate's
//! `test-support` feature.

pub mod harness;
pub mod host;
pub mod topologies;
