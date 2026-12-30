//! Wire geometry, painting, and labels for one canvas frame.
//!
//! [`WireLabelLayer`] is the last child of the viewport: its prepaint runs after every node has
//! recorded its ports, so it routes all wires from final geometry and places their labels. The
//! painting layer sits below the nodes and draws the routes that prepaint produced.

use gpui_graph::{
    CanvasPoint, CanvasRect, ConnectionId, EdgeRouting, PortRef, PortSide, RelationshipKind,
    RoutingMetrics, WireEnd, WireRoute, WireSegment, assign_trunks, free_width_at, place_label,
    route_through, route_wire,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, ParentElement as _,
    PathBuilder, Pixels, Point, SharedString, StatefulInteractiveElement as _, Style, Styled as _,
    Window, div, point, prelude::FluentBuilder as _, px, relative, rems, size,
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
    pub route: WireRoute,
    /// Where the label was placed, if it is showing.
    pub label: Option<CanvasRect>,
    /// Both ends landed on ports their presenters marked, rather than estimated rows.
    pub ports_measured: bool,
    /// What is drawn, when another wire already draws the trunk they share.
    branch: Option<WireRoute>,
    style: EdgePresentationStyle,
    decoration: EdgeDecoration,
}

impl ResolvedWire {
    /// Whether the resolved connection draws an arrowhead at the receiving port.
    pub fn has_arrow(&self) -> bool {
        self.decoration.arrow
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
}

pub(crate) struct UnresolvedSpec {
    pub link: UnresolvedLink,
    pub fallback_y: f32,
}

const ARROW_LENGTH: f32 = 6.0;
const STUB_LENGTH: f32 = 34.0;

/// Routes wires from this frame's measured ports and lays out their labels.
pub(crate) struct WireLabelLayer {
    pub frame: SharedFrame,
    pub wires: Vec<WireSpec>,
    pub unresolved: Vec<UnresolvedSpec>,
    pub scale: f32,
}

impl WireLabelLayer {
    fn route_all(&mut self) {
        let mut frame = self.frame.borrow_mut();
        let metrics = RoutingMetrics::default().scaled(self.scale);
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
        let elbows: Vec<_> = attached
            .iter()
            .filter(|(spec, ..)| spec.decoration.routing == EdgeRouting::Elbow)
            .map(|(_, from, to, _)| (*from, *to))
            .collect();
        let mut trunks = assign_trunks(&elbows, metrics).into_iter();
        let mut resolved = Vec::with_capacity(attached.len());
        for &(spec, from, to, ports_measured) in &attached {
            if !spec.corners.is_empty() {
                resolved.push(ResolvedWire {
                    connection_id: spec.connection_id.clone(),
                    from: spec.from.clone(),
                    to: spec.to.clone(),
                    route: route_through(from.point, &spec.corners, to.point, metrics),
                    label: None,
                    ports_measured,
                    branch: branch_of(spec, to.point, &attached, metrics),
                    style: spec.style.clone(),
                    decoration: spec.decoration,
                });
                continue;
            }
            let mut own = Vec::with_capacity(2);
            let mut others = Vec::with_capacity(frame.nodes.len());
            for (placement_id, rect) in &frame.nodes {
                if *placement_id == spec.from.placement_id || *placement_id == spec.to.placement_id
                {
                    own.push(*rect);
                } else {
                    others.push(*rect);
                }
            }
            let mut metrics = metrics;
            metrics.curvature = spec.style.curvature;
            if spec.decoration.routing == EdgeRouting::Elbow {
                metrics.trunk = trunks.next().unwrap_or(metrics.trunk);
            }
            resolved.push(ResolvedWire {
                connection_id: spec.connection_id.clone(),
                from: spec.from.clone(),
                to: spec.to.clone(),
                route: route_wire(from, to, &own, &others, spec.decoration.routing, metrics),
                label: None,
                ports_measured,
                branch: None,
                style: spec.style.clone(),
                decoration: spec.decoration,
            });
        }
        frame.wires = resolved;

        let stub = STUB_LENGTH * self.scale;
        for spec in &mut self.unresolved {
            spec.link.stub = spec
                .link
                .placed
                .as_ref()
                .and_then(|port| frame.attach(port, spec.fallback_y))
                .map(|(WireEnd { point, side }, _)| {
                    let outward = match side {
                        PortSide::Left => -stub,
                        PortSide::Right => stub,
                    };
                    WireRoute {
                        start: point,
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

        for spec in self.wires.iter().rev() {
            if spec.decoration.label == EdgeLabelPolicy::Hidden || spec.style.badge_label.is_empty()
            {
                continue;
            }
            let Some(route) = self
                .frame
                .borrow()
                .wires
                .iter()
                .find(|wire| wire.connection_id == spec.connection_id)
                .map(|wire| wire.route.clone())
            else {
                continue;
            };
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
            if let Some(wire) = self
                .frame
                .borrow_mut()
                .wires
                .iter_mut()
                .find(|wire| wire.connection_id == spec.connection_id)
            {
                wire.label = Some(spot);
            }
        }

        for spec in &self.unresolved {
            let Some(stub) = &spec.link.stub else {
                continue;
            };
            let mut label = unresolved_label(&spec.link, &palette);
            let (width, height) = measure(&mut label, window, cx);
            let (start, end) = (stub.start, stub.end());
            // Above the stub and clear of the node it hangs from.
            let x = if end.x < start.x {
                start.x - gap * 2.0 - width
            } else {
                start.x + gap * 2.0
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

/// The last part of a wire whose trunk a longer one from the same port draws.
fn branch_of(
    spec: &WireSpec,
    end: CanvasPoint,
    all: &[(&WireSpec, WireEnd, WireEnd, bool)],
    metrics: RoutingMetrics,
) -> Option<WireRoute> {
    let last = spec.corners.last()?;
    // The first of the furthest reaching wires draws the trunk.
    let trunk = all
        .iter()
        .filter(|(other, ..)| other.from == spec.from)
        .filter_map(|(other, ..)| Some((*other, other.corners.last()?.x)))
        .reduce(|a, b| if b.1 > a.1 { b } else { a })?;
    if trunk.0.connection_id == spec.connection_id {
        return None;
    }
    // Long enough for a full bend, and drawn from where that begins, so nothing is drawn twice.
    let start = CanvasPoint::new(last.x - metrics.corner_radius * 2.0, last.y);
    let mut branch = route_through(start, &[*last], end, metrics);
    if branch.segments.len() > 1 {
        branch.start = branch.segments.remove(0).end();
    }
    Some(branch)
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
        self.route_all();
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
    window: &mut Window,
) {
    let frame = frame.borrow();
    let trunks = frame.wires.iter().filter(|wire| wire.branch.is_none());
    let branches = frame.wires.iter().filter(|wire| wire.branch.is_some());
    for wire in trunks.chain(branches) {
        let route = wire.branch.as_ref().unwrap_or(&wire.route);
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
                wire.route.end(),
                approach,
                length,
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
                builder.line_to(at(trim(to, from_x)));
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

pub(crate) fn record_node(frame: &SharedFrame, id: gpui_graph::PlacementId, b: Bounds<Pixels>) {
    frame.borrow_mut().nodes.insert(id, canvas_rect(b));
}
