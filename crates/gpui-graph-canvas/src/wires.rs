//! Wire geometry, painting, and labels for one canvas frame.
//!
//! `WireLabelLayer` is the last child of the viewport: its prepaint runs after every node has
//! recorded its ports, so it routes all wires from final geometry and places their labels. The
//! painting layer sits below the nodes and draws the routes that prepaint produced.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_graph::{
    CanvasPoint, CanvasRect, ConnectionId, EdgeRouting, PlacementId, PortRef, PortSide,
    RelationshipKind, RoutingMetrics, WireEnd, WireRoute, WireSegment, assign_trunks,
    free_width_at, place_label, route_through, route_wire_within,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, ParentElement as _,
    PathBuilder, Pixels, Point, Role, SharedString, StatefulInteractiveElement as _, Style,
    Styled as _, Window, div, point, prelude::FluentBuilder as _, px, relative, rems, size,
};

use crate::ports::{SharedFrame, canvas_rect};
use crate::presenters::EdgePresentationStyle;
use crate::sheet::CanvasPalette;

/// How strongly a wire reads against the rest of the graph.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeEmphasis {
    /// Context that should recede. Drawn first.
    Quiet,
    #[default]
    Normal,
    /// The route under inspection: drawn last, over any wire it crosses.
    Active,
}

/// When a wire shows its label.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EdgeLabelPolicy {
    /// Always present; shortened to the space between nodes when that is narrow.
    #[default]
    Always,
    /// Shown only where the whole label fits on the wire without touching a node.
    WhenRoom,
    Hidden,
}

/// Shape and emphasis of a wire, separate from its [`EdgePresentationStyle`] stroke.
#[derive(Debug, Clone, Copy)]
pub struct EdgeDecoration {
    pub routing: EdgeRouting,
    pub emphasis: EdgeEmphasis,
    pub label: EdgeLabelPolicy,
    /// Repeats the state in the label for readers who cannot rely on color.
    pub icon: Option<IconName>,
    /// Point at the receiving port. Relations without a direction of flow leave this off.
    pub arrow: bool,
}

impl Default for EdgeDecoration {
    fn default() -> Self {
        Self {
            routing: EdgeRouting::default(),
            emphasis: EdgeEmphasis::default(),
            label: EdgeLabelPolicy::default(),
            icon: None,
            arrow: true,
        }
    }
}

/// One connection drawn in the last frame, in window pixels.
#[derive(Debug, Clone)]
pub struct ResolvedWire {
    pub connection_id: ConnectionId,
    pub from: PortRef,
    pub to: PortRef,
    /// From the edge of one node to the edge of the other.
    pub route: WireRoute,
    /// Where the label was placed, if it is showing.
    pub label: Option<CanvasRect>,
    /// Both ends landed on ports their presenters marked, rather than estimated rows.
    pub ports_measured: bool,
    /// What is drawn, when another wire already draws the trunk they share.
    branch: Option<WireRoute>,
    /// How much further it goes on inside its nodes, to sockets that are not on the edge.
    depths: (f32, f32),
    style: EdgePresentationStyle,
    decoration: EdgeDecoration,
    capped: bool,
}

impl ResolvedWire {
    /// Whether the resolved connection draws an arrowhead at the receiving port.
    pub fn has_arrow(&self) -> bool {
        self.decoration.arrow
    }

    /// Whether the resolved connection draws a perpendicular end-cap at the receiving port.
    pub fn is_capped(&self) -> bool {
        self.capped
    }

    /// The whole line from socket to socket, also where it runs underneath its own nodes.
    pub fn from_socket_to_socket(&self) -> WireRoute {
        self.extended(&self.route)
    }

    fn extended(&self, route: &WireRoute) -> WireRoute {
        let inwards = |port: &PortRef, depth: f32| match port.key.is_incoming() {
            true => depth,
            false => -depth,
        };
        let (from, to) = self.depths;
        // A branch begins on its trunk instead of at a socket.
        let from = if route.start == self.route.start {
            from
        } else {
            0.0
        };
        extended(route, inwards(&self.from, from), inwards(&self.to, to))
    }
}

/// A connection with at least one end that is not on this canvas.
#[derive(Debug, Clone)]
pub struct UnresolvedLink {
    pub connection_id: ConnectionId,
    pub relationship: RelationshipKind,
    /// The end that is present, from which a broken stub is drawn.
    pub placed: Option<PortRef>,
    pub reason: String,
    pub(crate) stub: Option<WireRoute>,
}

#[derive(Clone)]
pub(crate) struct WireSpec {
    pub connection_id: ConnectionId,
    pub from: PortRef,
    pub to: PortRef,
    pub from_fallback_y: f32,
    pub to_fallback_y: f32,
    /// Corners the host chose, in window pixels.
    pub corners: Vec<CanvasPoint>,
    pub style: EdgePresentationStyle,
    pub decoration: EdgeDecoration,
    pub capped: bool,
}

pub(crate) struct UnresolvedSpec {
    pub link: UnresolvedLink,
    pub fallback_y: f32,
}

const ARROW_LENGTH: f32 = 6.0;
const STUB_LENGTH: f32 = 34.0;

/// Measurements that differ by less than this many canvas units may be the same length, rounded to
/// whole device pixels at another place.
pub(crate) fn rounding(zoom: f32, window: &Window) -> f32 {
    1.5 / (window.scale_factor() * zoom)
}

/// A route, with everything it depends on.
struct KeptRoute {
    from: WireEnd,
    to: WireEnd,
    routing: EdgeRouting,
    metrics: RoutingMetrics,
    /// Nodes elsewhere had no say in it.
    area: CanvasRect,
    route: WireRoute,
}

/// What routes are found from, and the routes, both in canvas units. Neither depends on the camera,
/// so panning and zooming never change a wire's way, and never cost a search.
///
/// Where a node is comes from the layout and is exact. Its height and ports are measured, in whole
/// device pixels, which would let the camera decide whether there is just enough room to pass. So
/// these are kept until they are off by more than that.
#[derive(Default)]
pub(crate) struct RouteMemory {
    nodes: BTreeMap<PlacementId, CanvasRect>,
    ends: BTreeMap<PortRef, WireEnd>,
    routes: BTreeMap<ConnectionId, KeptRoute>,
    /// How many routes the last frame had to find.
    pub found: usize,
}

impl RouteMemory {
    pub fn forget_routes(&mut self) {
        self.routes.clear();
    }

    /// Take notice of where nodes are now, and drop the routes that have to do with a change.
    fn update_nodes(&mut self, nodes: &BTreeMap<PlacementId, CanvasRect>, rounding: f32) {
        let mut touched = Vec::new();
        let mut changed = BTreeSet::new();
        self.nodes.retain(|id, rect| {
            let there = nodes.contains_key(id);
            if !there {
                touched.push(*rect);
            }
            there
        });
        for (id, rect) in nodes {
            let same = |known: &CanvasRect| {
                (known.x, known.y, known.width) == (rect.x, rect.y, rect.width)
                    && (known.height - rect.height).abs() < rounding
            };
            if self.nodes.get(id).is_some_and(same) {
                continue;
            }
            touched.push(*rect);
            touched.extend(self.nodes.insert(id.clone(), *rect));
            changed.insert(id);
        }
        if touched.is_empty() {
            return;
        }
        self.ends.retain(|port, _| {
            let node = &port.placement_id;
            nodes.contains_key(node) && !changed.contains(node)
        });
        self.routes.retain(|_, kept| {
            !touched
                .iter()
                .any(|rect| kept.area.intersects_with_gap(rect, 1.0))
        });
    }

    fn end(&mut self, port: &PortRef, measured: WireEnd, rounding: f32) -> WireEnd {
        let known = self.ends.entry(port.clone()).or_insert(measured);
        let same = known.side == measured.side
            && (known.point.x - measured.point.x).abs() < rounding
            && (known.point.y - measured.point.y).abs() < rounding;
        if !same {
            *known = measured;
        }
        *known
    }

    fn route(
        &mut self,
        spec: &WireSpec,
        from: WireEnd,
        to: WireEnd,
        metrics: RoutingMetrics,
        kept: Option<KeptRoute>,
    ) -> &WireRoute {
        let routing = spec.decoration.routing;
        let kept = kept.filter(|kept| {
            (kept.from, kept.to, kept.routing, kept.metrics) == (from, to, routing, metrics)
        });
        let kept = kept.unwrap_or_else(|| {
            let mut own = Vec::with_capacity(2);
            let mut others = Vec::with_capacity(self.nodes.len());
            for (id, rect) in &self.nodes {
                if *id == spec.from.placement_id || *id == spec.to.placement_id {
                    own.push(*rect);
                } else {
                    others.push(*rect);
                }
            }
            self.found += 1;
            let (route, area) = route_wire_within(from, to, &own, &others, routing, metrics);
            KeptRoute {
                from,
                to,
                routing,
                metrics,
                // The wire's own nodes matter wherever they are.
                area: own.iter().fold(area, |area, node| area.union(node)),
                route,
            }
        });
        let slot = self.routes.entry(spec.connection_id.clone());
        &slot.insert_entry(kept).into_mut().route
    }
}

/// `route` as the camera shows it, between `from` and `to`.
///
/// Those are measured in whole pixels, while the route remembers its ends more exactly. The line at
/// either end takes its height from the route, so that it stays level, and so that wires from one
/// port lie on top of each other. A straight line can so miss the middle of the port at its far end
/// by as much as the router allows for one, which is less than half a port dot.
fn on_screen(
    route: &WireRoute,
    scale: f32,
    camera: (f32, f32),
    from: WireEnd,
    to: WireEnd,
) -> WireRoute {
    let place = |p: CanvasPoint| CanvasPoint::new(p.x * scale + camera.0, p.y * scale + camera.1);
    let mut on_screen = WireRoute {
        start: from.point,
        segments: Vec::with_capacity(route.segments.len()),
    };
    if let Some(WireSegment::Line(_)) = route.segments.first() {
        on_screen.start.y = place(route.start).y;
    }
    let last = route.segments.len().saturating_sub(1);
    let mut before = route.start;
    for (ix, segment) in route.segments.iter().enumerate() {
        let reach = |end: CanvasPoint| if ix == last { to.point } else { place(end) };
        on_screen.segments.push(match *segment {
            WireSegment::Line(_) if ix == last => {
                WireSegment::Line(CanvasPoint::new(to.point.x, place(before).y))
            }
            WireSegment::Line(end) => WireSegment::Line(place(end)),
            WireSegment::Cubic {
                first,
                second,
                to: end,
            } => WireSegment::Cubic {
                first: place(first),
                second: place(second),
                to: reach(end),
            },
        });
        before = segment.end();
    }
    on_screen
}

/// `route` with its start and its end moved sideways into its nodes, by level lines.
fn extended(route: &WireRoute, from: f32, to: f32) -> WireRoute {
    let mut route = route.clone();
    let is_level = |a: CanvasPoint, b: CanvasPoint| (a.y - b.y).abs() < 0.01;
    if from != 0.0 {
        let edge = route.start;
        route.start.x += from;
        if !matches!(route.segments.first(), Some(WireSegment::Line(next)) if is_level(edge, *next))
        {
            route.segments.insert(0, WireSegment::Line(edge));
        }
    }
    if to != 0.0 {
        let edge = route.end();
        let socket = CanvasPoint::new(edge.x + to, edge.y);
        let before = match route.segments[..] {
            [.., before, _] => before.end(),
            _ => route.start,
        };
        match route.segments.last_mut() {
            Some(WireSegment::Line(last)) if is_level(before, edge) => *last = socket,
            _ => route.segments.push(WireSegment::Line(socket)),
        }
    }
    route
}

/// A rectangle that holds the whole route.
fn hull(route: &WireRoute) -> CanvasRect {
    let (mut lo, mut hi) = (route.start, route.start);
    let mut hold = |p: CanvasPoint| {
        lo = CanvasPoint::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = CanvasPoint::new(hi.x.max(p.x), hi.y.max(p.y));
    };
    for segment in &route.segments {
        match *segment {
            WireSegment::Line(to) => hold(to),
            WireSegment::Cubic { first, second, to } => {
                hold(first);
                hold(second);
                hold(to);
            }
        }
    }
    CanvasRect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y)
}

/// Whether any of a route can be seen, with room for its stroke and arrowhead.
fn in_view(route: &WireRoute, view: Option<CanvasRect>) -> bool {
    view.is_none_or(|view| hull(route).intersects_with_gap(&view, 32.0))
}

/// Routes wires from this frame's measured ports and lays out their labels.
pub(crate) struct WireLabelLayer {
    pub frame: SharedFrame,
    pub memory: Rc<RefCell<RouteMemory>>,
    /// Where every node is, in canvas units.
    pub nodes: BTreeMap<PlacementId, CanvasRect>,
    /// Where the canvas has its origin, in window pixels.
    pub camera: (f32, f32),
    /// The viewport, in window pixels.
    pub view: Option<CanvasRect>,
    pub wires: Vec<WireSpec>,
    pub unresolved: Vec<UnresolvedSpec>,
    pub scale: f32,
}

impl WireLabelLayer {
    fn route_all(&mut self, rounding: f32) {
        let mut frame = self.frame.borrow_mut();
        // Stronger wires are drawn later and choose label space first.
        self.wires.sort_by_key(|wire| wire.decoration.emphasis);
        let attached: Vec<_> = self
            .wires
            .iter()
            .filter_map(|spec| {
                let (from, from_measured) = frame.attach(&spec.from, spec.from_fallback_y)?;
                let (to, to_measured) = frame.attach(&spec.to, spec.to_fallback_y)?;
                Some((spec, from, to, from_measured && to_measured))
            })
            .collect();

        let (scale, camera) = (self.scale, self.camera);
        let mut memory = self.memory.borrow_mut();
        memory.update_nodes(&self.nodes, rounding);
        memory.found = 0;
        let on_canvas = |end: WireEnd| WireEnd {
            point: CanvasPoint::new(
                (end.point.x - camera.0) / scale,
                (end.point.y - camera.1) / scale,
            ),
            ..end
        };
        // A wire through given corners needs no search.
        let ends: Vec<_> = attached
            .iter()
            .map(|(spec, from, to, _)| {
                spec.corners.is_empty().then(|| {
                    let from = memory.end(&spec.from, on_canvas(*from), rounding);
                    (from, memory.end(&spec.to, on_canvas(*to), rounding))
                })
            })
            .collect();
        let metrics = RoutingMetrics::default();
        let elbows: Vec<_> = attached
            .iter()
            .zip(&ends)
            .filter(|((spec, ..), _)| spec.decoration.routing == EdgeRouting::Elbow)
            .filter_map(|(_, ends)| *ends)
            .collect();
        let mut trunks = assign_trunks(&elbows, metrics).into_iter();
        let shared = shared_trunks(&attached);
        let mut kept = std::mem::take(&mut memory.routes);
        let mut resolved = Vec::with_capacity(attached.len());
        for (ix, &(spec, from, to, ports_measured)) in attached.iter().enumerate() {
            let (route, branch) = match ends[ix] {
                None => {
                    let metrics = metrics.scaled(scale);
                    // From where the other wires of this port leave it.
                    let port = memory.end(&spec.from, on_canvas(from), rounding);
                    let start = CanvasPoint::new(from.point.x, port.point.y * scale + camera.1);
                    let route = route_through(start, &spec.corners, to.point, metrics);
                    let way = shared[ix];
                    let branch = way.map(|way| branch(&spec.corners, way, to.point, metrics));
                    (route, branch)
                }
                Some(ends) => {
                    let mut metrics = metrics;
                    metrics.curvature = spec.style.curvature;
                    if spec.decoration.routing == EdgeRouting::Elbow {
                        metrics.trunk = trunks.next().unwrap_or(metrics.trunk);
                    }
                    let kept = kept.remove(&spec.connection_id);
                    let route = memory.route(spec, ends.0, ends.1, metrics, kept);
                    (on_screen(route, scale, camera, from, to), None)
                }
            };
            resolved.push(ResolvedWire {
                connection_id: spec.connection_id.clone(),
                from: spec.from.clone(),
                to: spec.to.clone(),
                route,
                label: None,
                ports_measured,
                branch,
                depths: (frame.depth(&spec.from), frame.depth(&spec.to)),
                style: spec.style.clone(),
                decoration: spec.decoration,
                capped: spec.capped,
            });
        }
        drop(memory);
        frame.wires = resolved;

        let stub = STUB_LENGTH * self.scale;
        for spec in &mut self.unresolved {
            spec.link.stub = spec
                .link
                .placed
                .as_ref()
                .and_then(|port| Some((frame.attach(port, spec.fallback_y)?.0, frame.depth(port))))
                .map(|(WireEnd { point, side }, depth)| {
                    let (outward, depth) = match side {
                        PortSide::Left => (-stub, -depth),
                        PortSide::Right => (stub, depth),
                    };
                    WireRoute {
                        start: CanvasPoint::new(point.x - depth, point.y),
                        segments: vec![WireSegment::Line(CanvasPoint::new(
                            point.x + outward,
                            point.y,
                        ))],
                    }
                });
        }
        frame.unresolved = self
            .unresolved
            .iter()
            .map(|spec| spec.link.clone())
            .collect();
    }

    fn lay_out_labels(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        let palette = CanvasPalette::of(cx);
        let nodes: Vec<CanvasRect> = self.frame.borrow().nodes.values().copied().collect();
        let mut taken: Vec<CanvasRect> = Vec::new();
        let mut placed = Vec::new();
        let gap = 3.0 * self.scale;
        let labelled = |spec: &&WireSpec| {
            spec.decoration.label != EdgeLabelPolicy::Hidden && !spec.style.badge_label.is_empty()
        };
        let drawn: BTreeMap<ConnectionId, usize> = if self.wires.iter().any(|s| labelled(&s)) {
            let frame = self.frame.borrow();
            let wires = frame.wires.iter().enumerate();
            wires.map(|(ix, w)| (w.connection_id.clone(), ix)).collect()
        } else {
            BTreeMap::new()
        };

        for spec in self.wires.iter().rev().filter(labelled) {
            let Some(&ix) = drawn.get(&spec.connection_id) else {
                continue;
            };
            let route = self.frame.borrow().wires[ix].route.clone();
            if !in_view(&route, self.view) {
                continue;
            }
            let mut label = wire_label(spec, None, &palette);
            let natural = measure(&mut label, window, cx);
            let mut spot = place_label(&route, natural, &nodes, &taken, gap);
            if spot.is_none() && spec.decoration.label == EdgeLabelPolicy::Always {
                let middle = route.point_at(0.5);
                let room = free_width_at(middle, natural.1, &nodes) - gap * 2.0;
                let width = natural.0.min(room.max(24.0 * self.scale));
                label = wire_label(spec, Some(px(width)), &palette);
                let (width, height) = measure(&mut label, window, cx);
                spot = Some(CanvasRect::new(
                    middle.x - width * 0.5,
                    middle.y - height * 0.5,
                    width,
                    height,
                ));
            }
            let Some(spot) = spot else {
                continue;
            };
            label.prepaint_at(point(px(spot.x), px(spot.y)), window, cx);
            taken.push(spot);
            placed.push(label);
            self.frame.borrow_mut().wires[ix].label = Some(spot);
        }

        for spec in &self.unresolved {
            let Some(stub) = &spec.link.stub else {
                continue;
            };
            let mut label = unresolved_label(&spec.link, &palette);
            let (width, height) = measure(&mut label, window, cx);
            let (start, end) = (stub.start, stub.end());
            // Above the stub and clear of the node it hangs from.
            let reach = STUB_LENGTH * self.scale;
            let x = if end.x < start.x {
                end.x + reach - gap * 2.0 - width
            } else {
                end.x - reach + gap * 2.0
            };
            let mut spot = CanvasRect::new(x, end.y - height - gap, width, height);
            while let Some(other) = taken.iter().find(|r| r.intersects_with_gap(&spot, 0.0)) {
                spot.y = other.y - height - gap;
            }
            label.prepaint_at(point(px(spot.x), px(spot.y)), window, cx);
            taken.push(spot);
            placed.push(label);
        }
        placed
    }
}

/// For each wire, whether another one draws the trunk they share, and which way that runs: 1 to the
/// right, -1 to the left.
///
/// Wires share a trunk when they leave the same port along the same corners and look the same, and
/// their last corners lie on one level line. The one that turns off last draws it.
fn shared_trunks(all: &[(&WireSpec, WireEnd, WireEnd, bool)]) -> Vec<Option<f32>> {
    let way = |spec: &WireSpec| match spec.corners[..] {
        [.., before, last] if before.y == last.y && before.x != last.x => {
            Some((last.x - before.x).signum())
        }
        _ => None,
    };
    let key = |spec: &WireSpec, way: f32| {
        let color = spec.style.stroke_color;
        let (last, before) = spec.corners.split_last()?;
        let path = before.iter().flat_map(|corner| [corner.x, corner.y]);
        let look = [
            color.h,
            color.s,
            color.l,
            color.a,
            spec.style.stroke_width_px,
        ];
        let same: Vec<u32> = path
            .chain(look)
            .chain([last.y, way])
            .map(f32::to_bits)
            .chain([
                u32::from(spec.style.dashed),
                spec.decoration.emphasis as u32,
            ])
            .collect();
        Some((spec.from.clone(), same))
    };
    let mut furthest = BTreeMap::new();
    let keys: Vec<_> = all
        .iter()
        .enumerate()
        .map(|(ix, (spec, ..))| {
            let way = way(spec)?;
            let key = key(spec, way)?;
            let reach = spec.corners.last()?.x * way;
            let best = furthest.entry(key.clone()).or_insert((reach, ix));
            if reach > best.0 {
                *best = (reach, ix);
            }
            Some((key, way))
        })
        .collect();
    keys.into_iter()
        .enumerate()
        .map(|(ix, key)| key.and_then(|(key, way)| (furthest[&key].1 != ix).then_some(way)))
        .collect()
}

/// The last part of a wire whose trunk another one draws.
fn branch(
    corners: &[CanvasPoint],
    way: f32,
    end: CanvasPoint,
    metrics: RoutingMetrics,
) -> WireRoute {
    let last = corners[corners.len() - 1];
    // Long enough for a full bend, and drawn from where that begins, so nothing is drawn twice.
    let start = CanvasPoint::new(last.x - way * metrics.corner_radius * 2.0, last.y);
    let mut branch = route_through(start, &[last], end, metrics);
    if branch.segments.len() > 1 {
        branch.start = branch.segments.remove(0).end();
    }
    branch
}

fn measure(label: &mut AnyElement, window: &mut Window, cx: &mut App) -> (f32, f32) {
    let measured = label.layout_as_root(
        size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
        window,
        cx,
    );
    (f32::from(measured.width), f32::from(measured.height))
}

fn wire_label(spec: &WireSpec, max_width: Option<Pixels>, palette: &CanvasPalette) -> AnyElement {
    let text = SharedString::from(spec.style.badge_label.clone());
    let strong = spec.decoration.emphasis == EdgeEmphasis::Active;
    h_flex()
        .id(SharedString::from(format!(
            "gwb-wire-label-{}",
            spec.connection_id.as_str()
        )))
        .role(Role::Label)
        .aria_label(text.clone())
        .gap(rems(0.25))
        .px(rems(0.4375))
        // The wire runs in one side of the pill and out of the other, so the outline continues it.
        .rounded_full()
        .border_1()
        .border_color(spec.style.stroke_color)
        .when(spec.style.dashed, |label| label.border_dashed())
        .bg(palette.surface)
        .text_size(rems(0.6875))
        .line_height(rems(1.125))
        .text_color(if strong {
            palette.ink
        } else {
            palette.ink_muted
        })
        .when(strong, |label| {
            label.font_weight(gpui_kit::FontWeight::MEDIUM)
        })
        .when_some(max_width, |label, width| label.max_w(width))
        .when_some(spec.decoration.icon, |label, icon| {
            label.child(
                Icon::new(icon)
                    .size(rems(0.6875))
                    .flex_shrink_0()
                    .text_color(spec.style.stroke_color),
            )
        })
        .child(div().min_w_0().truncate().child(text))
        .test_support()
        .into_any_element()
}

fn unresolved_label(link: &UnresolvedLink, palette: &CanvasPalette) -> AnyElement {
    h_flex()
        .id(SharedString::from(format!(
            "gwb-wire-unavailable-{}",
            link.connection_id.as_str()
        )))
        .role(Role::Status)
        .aria_label(link.reason.clone())
        .gap(rems(0.25))
        .px(rems(0.25))
        .bg(palette.surface)
        .text_size(rems(0.6875))
        .text_color(palette.ink_muted)
        .child(Icon::new(IconName::Unlink).size(rems(0.6875)))
        .child(link.reason.clone())
        .test_support()
        .into_any_element()
}

impl Element for WireLabelLayer {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style {
            position: gpui_kit::Position::Absolute,
            ..Style::default()
        };
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.route_all(rounding(self.scale, window));
        let rem = window.rem_size() * self.scale;
        window.with_rem_size(Some(rem), |window| self.lay_out_labels(window, cx))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        labels: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size() * self.scale;
        window.with_rem_size(Some(rem), |window| {
            for label in labels {
                label.paint(window, cx);
            }
        });
    }
}

/// Draw every wire routed in this frame's prepaint.
pub(crate) fn paint_wires(
    frame: &SharedFrame,
    palette: &CanvasPalette,
    scale: f32,
    view: CanvasRect,
    window: &mut Window,
) {
    let frame = frame.borrow();
    let mut wires: Vec<&ResolvedWire> = frame
        .wires
        .iter()
        .filter(|wire| in_view(&wire.from_socket_to_socket(), Some(view)))
        .collect();
    // Among wires that matter equally, a branch goes over the trunk it grows out of.
    wires.sort_by_key(|wire| (wire.decoration.emphasis, wire.branch.is_some()));
    for wire in wires {
        let route = &wire.extended(wire.branch.as_ref().unwrap_or(&wire.route));
        let strong = wire.decoration.emphasis == EdgeEmphasis::Active;
        let arrow = wire
            .has_arrow()
            .then_some(ARROW_LENGTH * scale * if strong { 1.4 } else { 1.0 });
        let width = wire.style.stroke_width_px * scale.clamp(0.75, 1.5);
        // A margin in the surface color keeps the upper wire legible where two cross.
        // A branch grows out of its trunk, so it needs none.
        if wire.branch.is_none() {
            stroke(route, width + 4.0, palette.surface, false, arrow, window);
        }
        stroke(
            route,
            width,
            wire.style.stroke_color,
            wire.style.dashed,
            arrow,
            window,
        );
        if let Some(length) = arrow {
            let approach = if wire.to.key.is_incoming() { 1.0 } else { -1.0 };
            paint_arrow(
                route.end(),
                approach,
                length,
                wire.style.stroke_color,
                window,
            );
        } else if wire.capped {
            paint_cap(
                route.end(),
                width,
                ARROW_LENGTH * scale * if strong { 1.25 } else { 1.0 },
                wire.style.stroke_color,
                window,
            );
        }
    }
    for link in &frame.unresolved {
        if let Some(stub) = &link.stub {
            stroke(stub, 1.25, palette.ink_muted, true, None, window);
        }
    }
}

fn at(p: CanvasPoint) -> Point<Pixels> {
    point(px(p.x), px(p.y))
}

/// Stroke `route`, stopping short of the end when an arrowhead will cover it.
fn stroke(
    route: &WireRoute,
    width: f32,
    color: Hsla,
    dashed: bool,
    arrow: Option<f32>,
    window: &mut Window,
) {
    let mut builder = PathBuilder::stroke(px(width));
    if dashed {
        builder = builder.dash_array(&[px(5.0), px(4.0)]);
    }
    builder.move_to(at(route.start));
    let last = route.segments.len().saturating_sub(1);
    let end = route.end();
    for (ix, segment) in route.segments.iter().enumerate() {
        // Every route reaches its port horizontally, so trimming only moves x.
        let trim = |to: CanvasPoint, control_x: f32| match arrow {
            Some(length) if ix == last => {
                let back = if control_x <= end.x { -length } else { length };
                CanvasPoint::new(to.x + back * 0.8, to.y)
            }
            _ => to,
        };
        match *segment {
            WireSegment::Line(to) => {
                let from_x = if ix == 0 {
                    route.start.x
                } else {
                    route.segments[ix - 1].end().x
                };
                let mut tip = trim(to, from_x);
                // An arrowhead can be longer than the line that leads to it.
                if (tip.x - from_x).signum() != (to.x - from_x).signum() {
                    tip.x = from_x;
                }
                builder.line_to(at(tip));
            }
            WireSegment::Cubic { first, second, to } => {
                builder.cubic_bezier_to(at(trim(to, second.x)), at(first), at(second));
            }
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_arrow(tip: CanvasPoint, approach: f32, length: f32, color: Hsla, window: &mut Window) {
    let back = tip.x - length * approach;
    let half = length * 0.52;
    let mut builder = PathBuilder::fill();
    builder.move_to(at(tip));
    builder.line_to(at(CanvasPoint::new(back, tip.y - half)));
    builder.line_to(at(CanvasPoint::new(back, tip.y + half)));
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_cap(tip: CanvasPoint, width: f32, length: f32, color: Hsla, window: &mut Window) {
    let half = length * 0.65;
    let mut builder = PathBuilder::stroke(px((width * 1.25).max(1.5)));
    builder.move_to(at(CanvasPoint::new(tip.x, tip.y - half)));
    builder.line_to(at(CanvasPoint::new(tip.x, tip.y + half)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(crate) fn record_node(frame: &SharedFrame, id: gpui_graph::PlacementId, b: Bounds<Pixels>) {
    frame.borrow_mut().nodes.insert(id, canvas_rect(b));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(points: &[(f32, f32)]) -> WireRoute {
        let at = |(x, y): (f32, f32)| CanvasPoint::new(x, y);
        WireRoute {
            start: at(points[0]),
            segments: points[1..]
                .iter()
                .map(|p| WireSegment::Line(at(*p)))
                .collect(),
        }
    }

    #[test]
    fn wires_from_one_port_leave_it_on_one_level_line() {
        let end = |x: f32, y: f32, side| WireEnd {
            point: CanvasPoint::new(x, y),
            side,
        };
        let straight = line(&[(10.0, 20.0), (90.0, 21.4)]);
        let elbow = line(&[(10.0, 20.0), (50.0, 20.0), (50.0, 60.0), (90.0, 60.0)]);
        for scale in [0.1, 1.0, 2.25] {
            // Measuring rounds, here by most of a pixel.
            let from = end(10.0 * scale, 20.0 * scale + 0.8, PortSide::Right);
            let show = |route: &WireRoute, y: f32| {
                let to = end(90.0 * scale, y * scale - 0.7, PortSide::Left);
                on_screen(route, scale, (0.0, 0.0), from, to)
            };
            let (straight, elbow) = (show(&straight, 21.4), show(&elbow, 60.0));
            assert_eq!(straight.start, elbow.start);
            assert_eq!(straight.end().y, straight.start.y);
            assert_eq!(elbow.segments[0].end().y, elbow.start.y);
            assert_eq!(elbow.end(), CanvasPoint::new(90.0 * scale, 60.0 * scale));
        }
    }

    #[test]
    fn a_wire_goes_on_level_inside_its_nodes() {
        let level = line(&[(100.0, 50.0), (300.0, 50.0)]);
        assert_eq!(extended(&level, 0.0, 0.0), level);
        assert_eq!(
            extended(&level, -30.0, 20.0),
            line(&[(70.0, 50.0), (320.0, 50.0)])
        );
        let steep = line(&[(100.0, 50.0), (100.0, 150.0), (300.0, 150.0), (300.0, 80.0)]);
        assert_eq!(
            extended(&steep, -30.0, 20.0),
            line(&[
                (70.0, 50.0),
                (100.0, 50.0),
                (100.0, 150.0),
                (300.0, 150.0),
                (300.0, 80.0),
                (320.0, 80.0),
            ]),
            "a line up or down stays one"
        );
        let mut curve = level;
        curve.segments = vec![WireSegment::Cubic {
            first: CanvasPoint::new(150.0, 50.0),
            second: CanvasPoint::new(250.0, 90.0),
            to: CanvasPoint::new(300.0, 90.0),
        }];
        let longer = extended(&curve, -30.0, 20.0);
        assert_eq!(longer.segments.len(), 3);
        assert_eq!(longer.segments[1], curve.segments[0]);
        assert_eq!(longer.end(), CanvasPoint::new(320.0, 90.0));
    }
}
