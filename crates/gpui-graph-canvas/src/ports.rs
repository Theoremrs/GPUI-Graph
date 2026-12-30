//! Measured port anchors shared between node presenters and the wire layer.
//!
//! A presenter attaches [`NodeHandle::anchor`] (or a [`crate::sheet`] row) to the row that shows a
//! port. The anchor records where that row landed during prepaint, and the wire layer reads it in
//! the same frame, so a wire cannot lag behind or drift from the row it names.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_graph::{CanvasPoint, CanvasRect, PlacementId, PortKey, PortRef, PortSide, WireEnd};
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    AnyElement, App, Bounds, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, SharedString, Styled as _, Window, canvas, div,
};

use crate::wires::{ResolvedWire, UnresolvedLink};

/// Geometry recorded while the current frame is laid out, in window pixels.
#[derive(Default)]
pub(crate) struct CanvasFrame {
    pub nodes: BTreeMap<PlacementId, CanvasRect>,
    pub anchors: BTreeMap<PortRef, PortAnchor>,
    pub wires: Vec<ResolvedWire>,
    pub unresolved: Vec<UnresolvedLink>,
    pub scale: f32,
}

/// A port of a node that is not drawn, relative to the node and in canvas units.
pub(crate) struct RestingPort {
    key: PortKey,
    rect: CanvasRect,
    socket: bool,
}

pub(crate) type SharedFrame = Rc<RefCell<CanvasFrame>>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PortAnchor {
    pub rect: CanvasRect,
    /// A drawn socket, where the wire meets the dot, rather than a plain row.
    pub socket: bool,
}

impl CanvasFrame {
    /// The ports of every node drawn in this frame, for the ones that go out of view next.
    pub fn ports_by_node(&self) -> BTreeMap<PlacementId, Vec<RestingPort>> {
        let mut ports: BTreeMap<PlacementId, Vec<RestingPort>> = BTreeMap::new();
        let scale = self.scale.max(f32::EPSILON);
        for (port, anchor) in &self.anchors {
            let Some(node) = self.nodes.get(&port.placement_id) else {
                continue;
            };
            ports
                .entry(port.placement_id.clone())
                .or_default()
                .push(RestingPort {
                    key: port.key.clone(),
                    rect: CanvasRect::new(
                        (anchor.rect.x - node.x) / scale,
                        (anchor.rect.y - node.y) / scale,
                        anchor.rect.width / scale,
                        anchor.rect.height / scale,
                    ),
                    socket: anchor.socket,
                });
        }
        ports
    }

    /// Put a node that is not drawn where its wires expect it.
    pub fn rest_node(&mut self, id: &PlacementId, node: CanvasRect, ports: &[RestingPort]) {
        for port in ports {
            let rect = CanvasRect::new(
                node.x + port.rect.x * self.scale,
                node.y + port.rect.y * self.scale,
                port.rect.width * self.scale,
                port.rect.height * self.scale,
            );
            self.anchors.insert(
                PortRef::new(id.clone(), port.key.clone()),
                PortAnchor {
                    rect,
                    socket: port.socket,
                },
            );
        }
        self.nodes.insert(id.clone(), node);
    }

    /// Where a wire attaches to `port`: its measured row or socket, on the edge that faces the
    /// wire. Falls back to an evenly spaced row when the presenter did not mark the port.
    pub fn attach(&self, port: &PortRef, fallback_y: f32) -> Option<(WireEnd, bool)> {
        let node = self.nodes.get(&port.placement_id)?;
        let side = if port.key.is_incoming() {
            PortSide::Left
        } else {
            PortSide::Right
        };
        let anchor = self.anchors.get(port);
        let edge_of = |rect: &CanvasRect| match side {
            PortSide::Left => rect.x,
            PortSide::Right => rect.right(),
        };
        let point = match anchor {
            Some(anchor) if anchor.socket => {
                // Routes begin at the edge of the node at the latest. See `depth`.
                let (socket, node) = (edge_of(&anchor.rect), edge_of(node));
                let x = match side {
                    PortSide::Left => socket.min(node),
                    PortSide::Right => socket.max(node),
                };
                CanvasPoint::new(x, anchor.rect.center().y)
            }
            Some(anchor) => CanvasPoint::new(edge_of(node), anchor.rect.center().y),
            None => CanvasPoint::new(
                edge_of(node),
                (node.y + fallback_y).min(node.bottom() - 6.0).max(node.y),
            ),
        };
        Some((WireEnd { point, side }, anchor.is_some()))
    }

    /// How far a socket is inside its node. A wire goes on for that much, underneath the node.
    pub fn depth(&self, port: &PortRef) -> f32 {
        let (Some(node), Some(anchor)) =
            (self.nodes.get(&port.placement_id), self.anchors.get(port))
        else {
            return 0.0;
        };
        let depth = if port.key.is_incoming() {
            anchor.rect.x - node.x
        } else {
            node.right() - anchor.rect.right()
        };
        if anchor.socket { depth.max(0.0) } else { 0.0 }
    }
}

pub(crate) fn canvas_rect(bounds: Bounds<Pixels>) -> CanvasRect {
    CanvasRect::new(
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    )
}

type BeginDrag = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// What a presenter needs to connect its own rows to the canvas: port anchors and dragging.
#[derive(Clone)]
pub struct NodeHandle {
    placement_id: PlacementId,
    frame: SharedFrame,
    connected: Rc<BTreeSet<PortKey>>,
    begin_drag: BeginDrag,
    header_drag: bool,
}

impl NodeHandle {
    pub(crate) fn new(
        placement_id: PlacementId,
        frame: SharedFrame,
        connected: BTreeSet<PortKey>,
        header_drag: bool,
        begin_drag: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            placement_id,
            frame,
            connected: Rc::new(connected),
            begin_drag: Rc::new(begin_drag),
            header_drag,
        }
    }

    pub fn placement_id(&self) -> &PlacementId {
        &self.placement_id
    }

    /// Whether a connection on this canvas uses `key`.
    pub fn is_connected(&self, key: &PortKey) -> bool {
        self.connected.contains(key)
    }

    /// Mark the element this is added to as the row for `key`. Draws nothing.
    pub fn anchor(&self, key: PortKey) -> impl IntoElement + use<> {
        self.record(key, false)
    }

    /// Mark the element this is added to as a socket for `key` that the presenter draws itself.
    /// Wires end at its outer side, and halfway down. A socket inside the node is reached in a
    /// straight line underneath it, for nodes that do not fill their own rectangle.
    /// [`crate::socket`] is the ready-made one.
    pub fn socket_anchor(&self, key: PortKey) -> impl IntoElement + use<> {
        self.record(key, true)
    }

    fn record(&self, key: PortKey, socket: bool) -> impl IntoElement + use<> {
        let frame = Rc::clone(&self.frame);
        let port = PortRef::new(self.placement_id.clone(), key);
        canvas(
            move |bounds, _, _| {
                frame.borrow_mut().anchors.insert(
                    port,
                    PortAnchor {
                        rect: canvas_rect(bounds),
                        socket,
                    },
                );
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Wrap a node's header so dragging it moves the node.
    ///
    /// Has an effect only with [`crate::DragBy::Header`].
    pub fn drag_area(&self, header: impl IntoElement) -> AnyElement {
        if !self.header_drag {
            return header.into_any_element();
        }
        let begin = Rc::clone(&self.begin_drag);
        div()
            .id(drag_id(&self.placement_id))
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                begin(event, window, cx);
            })
            .child(header)
            .test_support()
            .into_any_element()
    }

    pub(crate) fn begin_drag(&self, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
        (self.begin_drag)(event, window, cx);
    }
}

pub(crate) fn drag_id(placement_id: &PlacementId) -> SharedString {
    SharedString::from(format!("gwb-node-drag-{}", placement_id.as_str()))
}
