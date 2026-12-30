//! What the pointer and keyboard do on the canvas, after React Flow.
//!
//! - Drag a node to move it, by the part [`DragBy`] names, or the plane to pan. Near an edge the camera follows a dragged node.
//! - Click the plane to clear the selection, double-click it to zoom in. Double-click a node to open it.
//! - Shift-drag draws a selection box. Shift- or ⌘-click adds and removes nodes, and dragging or
//!   nudging one of them moves them all.
//! - A press becomes a drag only once it has moved, so a click never nudges anything.
//!
//! The host keeps one selected node, the one last chosen. The others exist only in this view.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use gpui_graph::{
    CanvasId, CanvasPoint, CanvasRect, LayoutConstraint, MAX_ZOOM, MIN_ZOOM, PlacementId,
};
use gpui_kit::{
    Context, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent,
    ScrollDelta, ScrollEvent, Window,
};

use crate::canvas_view::GraphCanvasView;
use crate::host::GraphCanvasHost;

/// What scrolling does. Pinching, and scrolling with ⌘ or Ctrl held, always zooms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScrollGesture {
    /// A mouse wheel zooms, as it has one axis. Two fingers on a trackpad pan.
    #[default]
    ByDevice,
    Pan,
    Zoom,
}

/// Where a node can be picked up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DragBy {
    /// A grip drawn above each node.
    #[default]
    Grip,
    /// The part its presenter wraps in [`crate::NodeHandle::drag_area`].
    Header,
    /// Anywhere on the node. Controls inside it keep the presses they stop from propagating.
    Node,
}

/// How far a press moves before it is a drag, in pixels.
const DRAG_DISTANCE: f32 = 2.0;
/// Distance from the viewport's edge at which the camera starts to follow, and its top speed.
const EDGE_PX: f32 = 40.0;
const EDGE_PX_PER_S: f32 = 900.0;
const LONGEST_FRAME: Duration = Duration::from_millis(33);
const ZOOM_S: f32 = 0.2;

#[derive(Debug, Clone)]
enum Gesture {
    Pan {
        /// Pressed on the plane, so letting go without moving clears the selection.
        on_plane: bool,
    },
    Move {
        canvas_id: CanvasId,
        /// Each node's position relative to the pointer, in canvas units.
        nodes: Vec<(PlacementId, CanvasPoint)>,
    },
    Select {
        from: CanvasPoint,
    },
}

/// The left button held down, from press to release.
#[derive(Debug, Clone)]
pub(crate) struct Press {
    gesture: Gesture,
    start: (f32, f32),
    at: (f32, f32),
    moving: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ZoomMotion {
    anchor: (f32, f32),
    from: f32,
    to: f32,
    started: Instant,
}

/// Speed of the camera along one axis for a pointer at `at`, in pixels per second.
fn edge_speed(at: f32, length: f32) -> f32 {
    let into = |distance: f32| distance.clamp(1.0, EDGE_PX) / EDGE_PX * EDGE_PX_PER_S;
    if at < EDGE_PX {
        into(EDGE_PX - at)
    } else if at > length - EDGE_PX {
        -into(at - (length - EDGE_PX))
    } else {
        0.0
    }
}

impl<H: GraphCanvasHost> GraphCanvasView<H> {
    /// Every selected node: the host's own, and those chosen along with it.
    pub fn selected_placements(&self, cx: &gpui_kit::App) -> Vec<PlacementId> {
        if self.selection.is_empty() {
            self.host
                .read(cx)
                .selected_placement_id(cx)
                .into_iter()
                .collect()
        } else {
            self.selection.iter().cloned().collect()
        }
    }

    /// Keep only the host's selected node. `false` when there was nothing else to let go.
    pub fn clear_multi_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let some = !self.selection.is_empty();
        self.selection.clear();
        if some {
            cx.notify();
        }
        some
    }

    /// A node chosen by other means than a press here ends a selection of several.
    pub(crate) fn follow_host_selection(&mut self, selected: Option<&PlacementId>) {
        if selected.is_none_or(|id| !self.selection.contains(id)) {
            self.selection.clear();
        }
    }

    pub(crate) fn is_dragged(&self, placement_id: &PlacementId) -> bool {
        matches!(
            &self.press,
            Some(Press { gesture: Gesture::Move { nodes, .. }, moving: true, .. })
                if nodes.iter().any(|(id, _)| id == placement_id)
        )
    }

    /// The selection box being drawn, in pixels from the viewport's corner.
    pub(crate) fn selection_box(&self) -> Option<CanvasRect> {
        let Some(Press {
            gesture: Gesture::Select { from },
            at,
            moving: true,
            ..
        }) = &self.press
        else {
            return None;
        };
        let from = self.transform.canvas_to_screen(*from);
        Some(spanned((from.x, from.y), *at))
    }

    pub(crate) fn press_plane(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let at = self.local_viewport_point(event.position);
        if event.click_count == 2 {
            self.press = None;
            self.zoom_to(at, self.transform.zoom * 2.0, cx);
            return;
        }
        let gesture = if event.modifiers.shift {
            Gesture::Select {
                from: self.screen_to_canvas(at),
            }
        } else {
            Gesture::Pan { on_plane: true }
        };
        self.hold(gesture, at);
    }

    fn hold(&mut self, gesture: Gesture, at: (f32, f32)) {
        self.press = Some(Press {
            gesture,
            start: at,
            at,
            moving: false,
        });
    }

    /// A press on a node chooses it, and the second of two opens it. With `drag` it also picks it up.
    /// What prevents the default of a press, such as a button, keeps a double-click to itself.
    pub(crate) fn press_node(
        &mut self,
        event: &MouseDownEvent,
        canvas_id: CanvasId,
        placement_id: &PlacementId,
        drag: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What was pressed inside the node keeps the focus it took.
        let is_ours = !window.default_prevented();
        let add = if cfg!(target_os = "macos") {
            event.modifiers.platform
        } else {
            event.modifiers.control
        };
        if add || event.modifiers.shift {
            if is_ours {
                window.prevent_default();
            }
            self.toggle_selected(placement_id, is_ours, window, cx);
            return;
        }
        if !self.selection.contains(placement_id) {
            self.selection.clear();
        }
        self.select(placement_id, cx);
        if is_ours {
            self.focus_placement(placement_id, window, cx);
            window.prevent_default();
        }
        if event.click_count == 2 && is_ours && !event.modifiers.modified() {
            self.press = None;
            let host = self.host.clone();
            host.update(cx, |host, cx| {
                host.activate_placement(placement_id, window, cx);
            });
            return;
        }
        if !drag {
            return;
        }
        let at = self.local_viewport_point(event.position);
        if !self.host.read(cx).is_draggable(placement_id, cx) {
            self.hold(Gesture::Pan { on_plane: false }, at);
            return;
        }
        let pointer = self.screen_to_canvas(at);
        let host = self.host.read(cx);
        let held = if self.selection.is_empty() {
            // A host need not remember what is selected.
            vec![placement_id.clone()]
        } else {
            self.selection.iter().cloned().collect()
        };
        let nodes = held
            .into_iter()
            .filter(|id| host.is_draggable(id, cx))
            .filter_map(|id| {
                let rect = self.last_layout.as_ref()?.node_rects.get(&id)?;
                let grabbed = CanvasPoint::new(rect.x - pointer.x, rect.y - pointer.y);
                Some((id, grabbed))
            })
            .collect();
        self.hold(Gesture::Move { canvas_id, nodes }, at);
    }

    fn toggle_selected(
        &mut self,
        placement_id: &PlacementId,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let primary = self.host.read(cx).selected_placement_id(cx);
        self.selection.extend(primary.clone());
        let next = if self.selection.len() > 1 && self.selection.remove(placement_id) {
            primary
                .filter(|id| id != placement_id)
                .or_else(|| self.selection.first().cloned())
        } else {
            self.selection.insert(placement_id.clone());
            Some(placement_id.clone())
        };
        if let Some(next) = next {
            if focus {
                self.focus_placement(&next, window, cx);
            }
            self.select(&next, cx);
        }
        self.keep_only_several();
        cx.notify();
    }

    /// One selected node is the host's alone.
    pub(crate) fn keep_only_several(&mut self) {
        if self.selection.len() < 2 {
            self.selection.clear();
        }
    }

    pub(crate) fn on_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.press.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // Let go where this view could not see it.
            self.release(false, cx);
            return;
        }
        let at = self.local_viewport_point(event.position);
        let Some(press) = &mut self.press else {
            return;
        };
        let (dx, dy) = (at.0 - press.start.0, at.1 - press.start.1);
        if !press.moving && dx.hypot(dy) < DRAG_DISTANCE {
            return;
        }
        press.moving = true;
        let was = std::mem::replace(&mut press.at, at);
        self.follow_pointer(was, cx);
        // The camera may have to follow.
        cx.notify();
    }

    fn follow_pointer(&mut self, was: (f32, f32), cx: &mut Context<Self>) {
        let Some(press) = self.press.clone() else {
            return;
        };
        let pointer = self.screen_to_canvas(press.at);
        match press.gesture {
            Gesture::Pan { .. } => self.pan_by(press.at.0 - was.0, press.at.1 - was.1, cx),
            Gesture::Move { canvas_id, nodes } => {
                let places = nodes
                    .into_iter()
                    .map(|(id, from)| {
                        let to = CanvasPoint::new(pointer.x + from.x, pointer.y + from.y);
                        (id, to)
                    })
                    .collect();
                self.move_nodes(&canvas_id, places, cx);
            }
            Gesture::Select { from } => {
                let drawn = spanned((from.x, from.y), (pointer.x, pointer.y));
                self.select_inside(&drawn, cx);
            }
        }
    }

    /// Move nodes together. Where the profile keeps a margin, they stop there as one.
    fn move_nodes(
        &mut self,
        canvas_id: &CanvasId,
        places: Vec<(PlacementId, CanvasPoint)>,
        cx: &mut Context<Self>,
    ) {
        let margin = self
            .profile
            .constraints
            .iter()
            .find_map(|constraint| match constraint {
                LayoutConstraint::MinimumOriginMargin { min_x, min_y } => Some((*min_x, *min_y)),
                _ => None,
            });
        let (mut dx, mut dy) = (0.0_f32, 0.0_f32);
        if let Some((min_x, min_y)) = margin {
            for (_, to) in &places {
                dx = dx.max(min_x - to.x);
                dy = dy.max(min_y - to.y);
            }
        }
        self.follow_active_node = false;
        self.host.update(cx, |host, cx| {
            for (id, to) in places {
                let to = CanvasPoint::new(to.x + dx, to.y + dy);
                host.move_placement(canvas_id, &id, to, cx);
            }
        });
        cx.notify();
    }

    /// Select the nodes that lie completely inside `drawn`.
    fn select_inside(&mut self, drawn: &CanvasRect, cx: &mut Context<Self>) {
        let Some(layout) = &self.last_layout else {
            return;
        };
        self.selection = layout
            .node_rects
            .iter()
            .filter(|(_, rect)| {
                rect.x >= drawn.x
                    && rect.y >= drawn.y
                    && rect.right() <= drawn.right()
                    && rect.bottom() <= drawn.bottom()
            })
            .map(|(id, _)| id.clone())
            .collect();
        let selected = self.host.read(cx).selected_placement_id(cx);
        let next = selected
            .clone()
            .filter(|id| self.selection.contains(id))
            .or_else(|| self.selection.first().cloned());
        if next != selected {
            self.host
                .update(cx, |host, cx| host.select_placement(next, cx));
        }
        self.keep_only_several();
        cx.notify();
    }

    /// While something is held at the edge of the viewport, move the camera towards it.
    pub(crate) fn advance_edge_pan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((x, y)), Some(at)) = (self.edge_speed(), self.press.as_ref().map(|p| p.at))
        else {
            self.at_edge_since = None;
            return;
        };
        let last = self.at_edge_since.replace(Instant::now());
        // A stalled frame should not make the camera jump.
        let passed = last.map_or(Duration::ZERO, |last| last.elapsed().min(LONGEST_FRAME));
        self.pan_by(x * passed.as_secs_f32(), y * passed.as_secs_f32(), cx);
        self.follow_pointer(at, cx);
        cx.on_next_frame(window, |_, _, cx| cx.notify());
    }

    fn edge_speed(&self) -> Option<(f32, f32)> {
        let press = self.press.as_ref().filter(|press| press.moving)?;
        if matches!(press.gesture, Gesture::Pan { .. }) {
            return None;
        }
        let size = self.viewport_bounds?.size;
        let speed = (
            edge_speed(press.at.0, size.width.into()),
            edge_speed(press.at.1, size.height.into()),
        );
        (speed != (0.0, 0.0)).then_some(speed)
    }

    pub(crate) fn on_pointer_up(
        &mut self,
        event: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let dragged = self.press.as_ref().is_some_and(|press| press.moving);
        self.release(true, cx);
        if dragged {
            // What the drag began on should not take this for a click.
            cx.stop_propagation();
        }
    }

    /// Nodes that went away while they were dragged are not dragged any more.
    pub(crate) fn let_go_of_absent(&mut self, present: &BTreeSet<&PlacementId>) {
        if let Some(Press {
            gesture: Gesture::Move { nodes, .. },
            ..
        }) = &mut self.press
        {
            nodes.retain(|(id, _)| present.contains(id));
            if nodes.is_empty() {
                self.press = None;
            }
        }
    }

    /// Finish the press. `seen` is false when the button came up somewhere else, or when something
    /// else came in between.
    pub(crate) fn release(&mut self, seen: bool, cx: &mut Context<Self>) {
        let Some(Press {
            gesture, moving, ..
        }) = self.press.take()
        else {
            return;
        };
        match gesture {
            Gesture::Move { canvas_id, nodes } if moving => {
                self.host.update(cx, |host, cx| {
                    for (id, _) in &nodes {
                        host.finish_move(&canvas_id, id, cx);
                    }
                });
            }
            Gesture::Move { .. } | Gesture::Pan { on_plane: false } if seen && !moving => {
                self.selection.clear();
            }
            Gesture::Pan { on_plane: true } if seen && !moving => {
                self.selection.clear();
                self.host
                    .update(cx, |host, cx| host.select_placement(None, cx));
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn on_viewport_scroll(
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
        let zooms = match self.chrome.scroll {
            _ if event.modifiers.control || event.modifiers.platform => true,
            ScrollGesture::ByDevice => {
                matches!(event.delta, ScrollDelta::Lines(_)) && dx.abs() < dy.abs()
            }
            ScrollGesture::Pan => false,
            ScrollGesture::Zoom => true,
        };
        if zooms {
            /// Doublings per pixel, so that scrolling as far back returns to the same zoom.
            const RATE: f32 = 0.005;
            let anchor = self.local_viewport_point(event.position);
            let factor = (dy.clamp(-100.0, 100.0) * RATE).exp2();
            self.zoom_around_local_point(anchor, self.transform.zoom * factor);
        } else {
            self.transform.pan_by(dx, dy);
        }
        self.camera_moved_by_hand(cx);
    }

    pub(crate) fn on_viewport_pinch(
        &mut self,
        event: &PinchEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = self.local_viewport_point(event.position);
        self.zoom_around_local_point(anchor, self.transform.zoom * (1.0 + event.delta));
        self.camera_moved_by_hand(cx);
    }

    /// Zoom around a point over a few frames.
    fn zoom_to(&mut self, anchor: (f32, f32), zoom: f32, cx: &mut Context<Self>) {
        self.camera_moved_by_hand(cx);
        let to = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if cx.reduce_motion() {
            self.zoom_around_local_point(anchor, to);
            return;
        }
        self.zoom_motion = Some(ZoomMotion {
            anchor,
            from: self.transform.zoom,
            to,
            started: Instant::now(),
        });
    }

    pub(crate) fn advance_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(motion) = self.zoom_motion else {
            return;
        };
        let t = (motion.started.elapsed().as_secs_f32() / ZOOM_S).min(1.0);
        let eased = t * (2.0 - t);
        let zoom = (motion.from.ln() + (motion.to.ln() - motion.from.ln()) * eased).exp();
        self.zoom_around_local_point(motion.anchor, zoom);
        if t < 1.0 {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        } else {
            self.zoom_motion = None;
        }
    }

    pub(crate) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused_node = self.focused_placement(window);
        // Keys typed into a control inside a node or an overlay belong to that control, and
        // shortcuts to whoever bound them.
        let held = event.keystroke.modifiers;
        if focused_node.is_none() && !self.focus_handle.is_focused(window)
            || held.control
            || held.platform
            || held.alt
        {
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
        let step = if event.keystroke.modifiers.shift {
            20.0_f32
        } else {
            5.0_f32
        };
        let (dx, dy) = match event.keystroke.key.as_str() {
            "left" => (-step, 0.0),
            "right" => (step, 0.0),
            "up" => (0.0, -step),
            "down" => (0.0, step),
            _ => return,
        };
        let host = self.host.read(cx);
        let Some(canvas_id) = host.active_canvas_id(cx) else {
            return;
        };
        let moved = match focused_node {
            Some(id) if !self.selection.contains(&id) => vec![id],
            _ => self.selected_placements(cx),
        };
        let places: Vec<_> = host
            .display_canvas(&canvas_id, cx)
            .into_iter()
            .flat_map(|canvas| &canvas.placements)
            .filter(|p| moved.contains(&p.placement_id) && host.is_draggable(&p.placement_id, cx))
            .map(|p| {
                let to = CanvasPoint::new(p.position.x + dx, p.position.y + dy);
                (p.placement_id.clone(), to)
            })
            .collect();
        if places.is_empty() {
            return;
        }
        let ids: Vec<_> = places.iter().map(|(id, _)| id.clone()).collect();
        self.move_nodes(&canvas_id, places, cx);
        self.host.update(cx, |host, cx| {
            for id in &ids {
                host.finish_move(&canvas_id, id, cx);
            }
        });
        cx.stop_propagation();
    }
}

fn spanned(a: (f32, f32), b: (f32, f32)) -> CanvasRect {
    CanvasRect::new(
        a.0.min(b.0),
        a.1.min(b.1),
        (a.0 - b.0).abs(),
        (a.1 - b.1).abs(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_follows_only_near_an_edge_and_faster_further_out() {
        assert_eq!(edge_speed(300.0, 600.0), 0.0);
        assert_eq!(edge_speed(EDGE_PX, 600.0), 0.0);
        assert!(edge_speed(30.0, 600.0) > 0.0, "the content moves right");
        assert!(edge_speed(590.0, 600.0) < 0.0, "the content moves left");
        assert!(edge_speed(5.0, 600.0) > edge_speed(30.0, 600.0));
        assert_eq!(edge_speed(-500.0, 600.0), EDGE_PX_PER_S);
        assert_eq!(edge_speed(2000.0, 600.0), -EDGE_PX_PER_S);
    }
}
