//! Pure wire geometry: right-angled or curved routes between two measured ports that stay out of
//! node interiors, and placement of short labels where a wire has room for them.
//!
//! Works in whatever coordinate space the caller measured, so a renderer can route in final screen
//! pixels and let the camera transform apply exactly once.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::design::CanvasRect;
use crate::model::CanvasPoint;

/// Maximum cards in a single detour search, or distinct fans for separate lanes.
/// Distant cards still participate in collision checks without enlarging the search grid.
pub const MAX_ROUTED_OBSTACLES: usize = 96;

/// Which edge of its node a wire leaves or enters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSide {
    Left,
    Right,
}

impl PortSide {
    const fn outward(self) -> f32 {
        match self {
            Self::Left => -1.0,
            Self::Right => 1.0,
        }
    }
}

/// How a wire travels between its two ports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EdgeRouting {
    /// Right-angled line with rounded corners, straight between aligned ports.
    #[default]
    Elbow,
    /// Smooth cable that leaves and enters horizontally.
    Curve,
}

/// One attached end of a wire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WireEnd {
    pub point: CanvasPoint,
    pub side: PortSide,
}

/// Distances used while routing, in the caller's coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoutingMetrics {
    /// Gap kept between a detouring wire and any node.
    pub clearance: f32,
    pub corner_radius: f32,
    /// Bend strength of a direct curve, as a share of the horizontal distance.
    pub curvature: f32,
    /// Where a direct elbow turns, as a share of the gap between its ports. See [`assign_trunks`].
    pub trunk: f32,
}

impl Default for RoutingMetrics {
    fn default() -> Self {
        Self {
            clearance: 14.0,
            corner_radius: 10.0,
            curvature: 0.45,
            trunk: 0.5,
        }
    }
}

impl RoutingMetrics {
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            clearance: self.clearance * scale,
            corner_radius: self.corner_radius * scale,
            ..self
        }
    }
}

/// One drawable piece of a [`WireRoute`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WireSegment {
    Line(CanvasPoint),
    Cubic {
        first: CanvasPoint,
        second: CanvasPoint,
        to: CanvasPoint,
    },
}

impl WireSegment {
    pub const fn end(&self) -> CanvasPoint {
        match self {
            Self::Line(to) | Self::Cubic { to, .. } => *to,
        }
    }
}

/// A resolved path between two ports.
#[derive(Debug, Clone, PartialEq)]
pub struct WireRoute {
    pub start: CanvasPoint,
    pub segments: Vec<WireSegment>,
}

const SAMPLES_PER_CURVE: usize = 24;

impl WireRoute {
    pub fn end(&self) -> CanvasPoint {
        self.segments.last().map_or(self.start, WireSegment::end)
    }

    /// The route as a dense polyline, for hit tests, label placement, and verification.
    pub fn sample(&self) -> Vec<CanvasPoint> {
        let mut points = vec![self.start];
        let mut from = self.start;
        for segment in &self.segments {
            match *segment {
                WireSegment::Line(to) => {
                    let steps = (distance(from, to) / 8.0).ceil().clamp(1.0, 256.0) as usize;
                    points.extend((1..=steps).map(|ix| lerp(from, to, ix as f32 / steps as f32)));
                }
                WireSegment::Cubic { first, second, to } => {
                    points.extend((1..=SAMPLES_PER_CURVE).map(|ix| {
                        cubic_point(
                            from,
                            first,
                            second,
                            to,
                            ix as f32 / SAMPLES_PER_CURVE as f32,
                        )
                    }));
                }
            }
            from = segment.end();
        }
        points
    }

    /// Whether any part of the route enters the interior of `rect`.
    pub fn enters(&self, rect: &CanvasRect) -> bool {
        Trace::new(self).enters(rect)
    }

    /// The point `share` (0..=1) of the way along the route, by length.
    pub fn point_at(&self, share: f32) -> CanvasPoint {
        point_along(&self.sample(), share)
    }
}

/// Route a wire from `start` to `end`.
///
/// `own` holds the two endpoint nodes and `others` every unrelated node. The preferred shape is
/// used when clear. Otherwise try up to four local detours, subject to
/// [`MAX_ROUTED_OBSTACLES`]. If no clear route is found, return the direct wire.
pub fn route_wire(
    start: WireEnd,
    end: WireEnd,
    own: &[CanvasRect],
    others: &[CanvasRect],
    routing: EdgeRouting,
    metrics: RoutingMetrics,
) -> WireRoute {
    route_wire_within(start, end, own, others, routing, metrics).0
}

/// [`route_wire`], with the area it looked at. The route stays the same for as long as the wire's own
/// nodes do and nothing in that area appears, disappears or changes shape, so it can be kept.
pub fn route_wire_within(
    start: WireEnd,
    end: WireEnd,
    own: &[CanvasRect],
    others: &[CanvasRect],
    routing: EdgeRouting,
    metrics: RoutingMetrics,
) -> (WireRoute, CanvasRect) {
    let direct = match routing {
        EdgeRouting::Curve => direct_curve(start, end, metrics),
        EdgeRouting::Elbow => direct_elbow(start, end, metrics),
    };
    let trace = Trace::new(&direct);
    let mut area = trace.bounds;
    if faces_forward(start, end, metrics)
        && !own.iter().chain(others).any(|rect| trace.enters(rect))
    {
        return (direct, area);
    }

    // Seed the visibility grid with actual blockers. A new turn may reach another
    // card, so check the rounded result against the entire scene before accepting it.
    let mut local = Vec::new();
    let mut blocked = trace;
    for _ in 0..4 {
        let previous = local.len();
        for rect in others {
            if blocked.enters(rect) && !local.contains(rect) {
                if own.len() + local.len() >= MAX_ROUTED_OBSTACLES {
                    return (direct, area);
                }
                local.push(*rect);
            }
        }
        if own.len() > MAX_ROUTED_OBSTACLES || (previous > 0 && previous == local.len()) {
            break;
        }
        let Some(points) = detour(start, end, own, &local, metrics) else {
            break;
        };
        let candidate = rounded(&points, metrics.corner_radius);
        blocked = Trace::new(&candidate);
        area = area.union(&blocked.bounds);
        if !own.iter().chain(others).any(|rect| blocked.enters(rect)) {
            return (candidate, area);
        }
    }
    // A dense or impassable neighbourhood still has a bounded, deterministic fallback.
    (direct, area)
}

/// A right-angled route through corners the caller chose, for wires that should share a path.
///
/// It leaves `start` and reaches `end` horizontally. Corners after the first are joined as given, so
/// consecutive ones should share a row or a column. Nothing is routed around: whoever chose the
/// corners answers for what lies between them.
pub fn route_through(
    start: CanvasPoint,
    corners: &[CanvasPoint],
    end: CanvasPoint,
    metrics: RoutingMetrics,
) -> WireRoute {
    let (Some(first), Some(last)) = (corners.first(), corners.last()) else {
        return rounded(&[start, end], metrics.corner_radius);
    };
    let mut points = vec![start, CanvasPoint::new(first.x, start.y)];
    points.extend(corners);
    points.extend([CanvasPoint::new(last.x, end.y), end]);
    rounded(&without_straight_joints(points), metrics.corner_radius)
}

/// Flatten each candidate once. Reject distant rectangles before testing individual
/// chords, including thin blockers that fit entirely between two sample points.
struct Trace {
    points: Vec<CanvasPoint>,
    bounds: CanvasRect,
}

impl Trace {
    fn new(route: &WireRoute) -> Self {
        let points = route.sample();
        let (mut lo, mut hi) = (route.start, route.start);
        for p in &points {
            lo.x = lo.x.min(p.x);
            lo.y = lo.y.min(p.y);
            hi.x = hi.x.max(p.x);
            hi.y = hi.y.max(p.y);
        }
        Self {
            points,
            bounds: CanvasRect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y),
        }
    }

    fn enters(&self, rect: &CanvasRect) -> bool {
        if !overlaps(&self.bounds, rect) {
            return false;
        }
        let inner = inset(rect, 1.5_f32.min(rect.width.min(rect.height) * 0.25));
        self.points.windows(2).any(|pair| {
            let (a, b) = (pair[0], pair[1]);
            if !crosses(&inner, a, b) {
                return false;
            }
            if a.x == b.x || a.y == b.y {
                return true;
            }
            // Clip the chord to the rectangle's open x and y intervals.
            let x1 = (inner.x - a.x) / (b.x - a.x);
            let x2 = (inner.right() - a.x) / (b.x - a.x);
            let y1 = (inner.y - a.y) / (b.y - a.y);
            let y2 = (inner.bottom() - a.y) / (b.y - a.y);
            x1.min(x2).max(y1.min(y2)).max(0.) < x1.max(x2).min(y1.max(y2)).min(1.)
        })
    }
}

/// Whether the two ports face each other with room for a wire to turn between them.
fn faces_forward(start: WireEnd, end: WireEnd, metrics: RoutingMetrics) -> bool {
    let gap = match (start.side, end.side) {
        (PortSide::Right, PortSide::Left) => end.point.x - start.point.x,
        (PortSide::Left, PortSide::Right) => start.point.x - end.point.x,
        _ => return false,
    };
    gap >= metrics.clearance * 1.5
}

/// Pick [`RoutingMetrics::trunk`] for each direct elbow, so wires that share a source fan out from
/// one line and wires from different sources never run on top of each other.
///
/// Lanes are ordered to avoid crossings: of two wires heading down, the lower source turns first.
pub fn assign_trunks(wires: &[(WireEnd, WireEnd)], metrics: RoutingMetrics) -> Vec<f32> {
    struct Fan {
        start: CanvasPoint,
        reach: (f32, f32),
        gap: (f32, f32),
        members: Vec<usize>,
        lane: usize,
    }
    let mut fans: Vec<Fan> = Vec::new();
    for (ix, (start, end)) in wires.iter().enumerate() {
        if !faces_forward(*start, *end, metrics) || aligned(*start, *end, metrics) {
            continue;
        }
        let (s, e) = (start.point, end.point);
        let gap = (s.x.min(e.x), s.x.max(e.x));
        match fans.iter_mut().find(|fan| distance(fan.start, s) < 0.5) {
            Some(fan) => {
                fan.reach = (fan.reach.0.min(e.y), fan.reach.1.max(e.y));
                fan.gap = (fan.gap.0.max(gap.0), fan.gap.1.min(gap.1));
                fan.members.push(ix);
            }
            None => fans.push(Fan {
                start: s,
                reach: (s.y.min(e.y), s.y.max(e.y)),
                gap,
                members: vec![ix],
                lane: 0,
            }),
        }
    }
    if fans.len() > MAX_ROUTED_OBSTACLES {
        return vec![metrics.trunk; wires.len()];
    }
    fans.sort_by(|a, b| {
        let key = |fan: &Fan| {
            let heads_down = fan.reach.1 - fan.start.y >= fan.start.y - fan.reach.0;
            (heads_down, fan.start.y)
        };
        turning_order(key(a), key(b))
    });
    let meet = |a: &Fan, b: &Fan| {
        a.reach.0 < b.reach.1 + metrics.clearance
            && b.reach.0 < a.reach.1 + metrics.clearance
            && a.gap.0 < b.gap.1
            && b.gap.0 < a.gap.1
    };
    for ix in 1..fans.len() {
        let (earlier, rest) = fans.split_at_mut(ix);
        let fan = &mut rest[0];
        fan.lane = earlier
            .iter()
            .filter(|other| meet(other, fan))
            .map(|other| other.lane + 1)
            .max()
            .unwrap_or(0);
    }
    // Fans that touch, directly or through others, centre on the same number of lanes.
    let mut lane_counts: Vec<usize> = fans.iter().map(|fan| fan.lane + 1).collect();
    let mut settled = false;
    while !settled {
        settled = true;
        for ix in 0..fans.len() {
            for other in 0..fans.len() {
                if lane_counts[other] > lane_counts[ix] && meet(&fans[other], &fans[ix]) {
                    lane_counts[ix] = lane_counts[other];
                    settled = false;
                }
            }
        }
    }
    let mut trunks = vec![metrics.trunk; wires.len()];
    for (fan, lanes) in fans.iter().zip(lane_counts) {
        let width = fan.gap.1 - fan.gap.0;
        let step = metrics.clearance.min(width / (lanes + 1) as f32);
        let offset = (fan.lane as f32 - (lanes - 1) as f32 * 0.5) * step;
        for &ix in &fan.members {
            let (start, end) = wires[ix];
            let (from, to) = (start.point.x, end.point.x);
            // Lanes count away from the source, whichever way the wire runs.
            let turn = (fan.gap.0 + fan.gap.1) * 0.5 + offset * (to - from).signum();
            trunks[ix] = ((turn - from) / (to - from)).clamp(0.1, 0.9);
        }
    }
    trunks
}

/// Which of two fans, each `(heads_down, source_y)`, turns closer to its source: those heading up
/// from the top, then those heading down from the bottom.
fn turning_order(a: (bool, f32), b: (bool, f32)) -> Ordering {
    match (a.0, b.0) {
        (true, true) => b.1.total_cmp(&a.1),
        (false, false) => a.1.total_cmp(&b.1),
        (a, b) => a.cmp(&b),
    }
}

/// Find room for a label of `size` centred on the wire, clear of every node and earlier label.
pub fn place_label(
    route: &WireRoute,
    size: (f32, f32),
    nodes: &[CanvasRect],
    taken: &[CanvasRect],
    gap: f32,
) -> Option<CanvasRect> {
    let points = route.sample();
    [
        0.5_f32, 0.45, 0.55, 0.4, 0.6, 0.35, 0.65, 0.3, 0.7, 0.25, 0.75,
    ]
    .iter()
    .map(|share| {
        let centre = point_along(&points, *share);
        CanvasRect::new(
            centre.x - size.0 * 0.5,
            centre.y - size.1 * 0.5,
            size.0,
            size.1,
        )
    })
    .find(|candidate| {
        !nodes
            .iter()
            .chain(taken)
            .any(|rect| overlaps(&outset(rect, gap), candidate))
    })
}

/// Free horizontal span around `point` for a band of `height`, bounded by the nearest nodes.
pub fn free_width_at(point: CanvasPoint, height: f32, nodes: &[CanvasRect]) -> f32 {
    let (top, bottom) = (point.y - height * 0.5, point.y + height * 0.5);
    let mut left = f32::NEG_INFINITY;
    let mut right = f32::INFINITY;
    for rect in nodes {
        if rect.bottom() <= top || rect.y >= bottom {
            continue;
        }
        if rect.right() <= point.x {
            left = left.max(rect.right());
        } else if rect.x >= point.x {
            right = right.min(rect.x);
        } else {
            return 0.0;
        }
    }
    (point.x - left).min(right - point.x) * 2.0
}

fn direct_curve(start: WireEnd, end: WireEnd, metrics: RoutingMetrics) -> WireRoute {
    let reach = ((end.point.x - start.point.x).abs() * metrics.curvature.clamp(0.15, 0.85))
        .max(metrics.clearance * 1.6);
    WireRoute {
        start: start.point,
        segments: vec![WireSegment::Cubic {
            first: CanvasPoint::new(start.point.x + reach * start.side.outward(), start.point.y),
            second: CanvasPoint::new(end.point.x + reach * end.side.outward(), end.point.y),
            to: end.point,
        }],
    }
}

/// Whether two ports are level enough for one straight line.
fn aligned(start: WireEnd, end: WireEnd, metrics: RoutingMetrics) -> bool {
    (start.point.y - end.point.y).abs() < (metrics.corner_radius * 0.15).max(0.5)
}

fn direct_elbow(start: WireEnd, end: WireEnd, metrics: RoutingMetrics) -> WireRoute {
    if aligned(start, end, metrics) {
        return WireRoute {
            start: start.point,
            segments: vec![WireSegment::Line(end.point)],
        };
    }
    let mid = start.point.x + (end.point.x - start.point.x) * metrics.trunk.clamp(0.0, 1.0);
    rounded(
        &[
            start.point,
            CanvasPoint::new(mid, start.point.y),
            CanvasPoint::new(mid, end.point.y),
            end.point,
        ],
        metrics.corner_radius,
    )
}

/// Which steps between neighbouring crossings of the grid lead through a wall. Marked once per
/// search, because the search itself would ask about every wall at every step.
struct Blocked {
    width: usize,
    /// From a crossing to the next one right of it, and to the next one below it.
    right: Vec<bool>,
    down: Vec<bool>,
}

impl Blocked {
    fn new(walls: &[CanvasRect], xs: &[f32], ys: &[f32]) -> Self {
        // Lines strictly inside a wall, and steps that overlap it.
        let lines = |axis: &[f32], from: f32, to: f32| {
            axis.partition_point(|v| *v <= from)..axis.partition_point(|v| *v < to)
        };
        let steps = |axis: &[f32], from: f32, to: f32| {
            let first = axis.partition_point(|v| *v <= from).saturating_sub(1);
            first..axis.partition_point(|v| *v < to).min(axis.len() - 1)
        };
        let width = xs.len();
        let mut marked = Self {
            width,
            right: vec![false; width * ys.len()],
            down: vec![false; width * ys.len()],
        };
        for wall in walls {
            for row in lines(ys, wall.y, wall.bottom()) {
                for col in steps(xs, wall.x, wall.right()) {
                    marked.right[row * width + col] = true;
                }
            }
            for row in steps(ys, wall.y, wall.bottom()) {
                for col in lines(xs, wall.x, wall.right()) {
                    marked.down[row * width + col] = true;
                }
            }
        }
        marked
    }

    fn between(&self, a: (usize, usize), b: (usize, usize)) -> bool {
        let at = a.1.min(b.1) * self.width + a.0.min(b.0);
        if a.1 == b.1 {
            self.right[at]
        } else {
            self.down[at]
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Visit {
    cost: f32,
    node: usize,
}

impl Eq for Visit {}

impl Ord for Visit {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for Visit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Cheapest rectilinear path over the lines that run beside node edges, preferring few bends.
fn detour(
    start: WireEnd,
    end: WireEnd,
    own: &[CanvasRect],
    others: &[CanvasRect],
    metrics: RoutingMetrics,
) -> Option<Vec<CanvasPoint>> {
    let clear = metrics.clearance.max(2.0);
    let leave = CanvasPoint::new(start.point.x + clear * start.side.outward(), start.point.y);
    let arrive = CanvasPoint::new(end.point.x + clear * end.side.outward(), end.point.y);
    let walls: Vec<CanvasRect> = own
        .iter()
        .chain(others)
        .map(|rect| outset(rect, clear - 0.5))
        .collect();

    let mut xs = vec![leave.x, arrive.x, (leave.x + arrive.x) * 0.5];
    let mut ys = vec![leave.y, arrive.y];
    for rect in own.iter().chain(others) {
        xs.extend([rect.x - clear, rect.right() + clear]);
        ys.extend([rect.y - clear, rect.bottom() + clear]);
    }
    for axis in [&mut xs, &mut ys] {
        axis.sort_by(f32::total_cmp);
        axis.dedup_by(|a, b| (*a - *b).abs() < 0.25);
    }
    let column = |x: f32| xs.iter().position(|v| (v - x).abs() < 0.25);
    let row = |y: f32| ys.iter().position(|v| (v - y).abs() < 0.25);
    let (from_col, from_row) = (column(leave.x)?, row(leave.y)?);
    let (to_col, to_row) = (column(arrive.x)?, row(arrive.y)?);

    let blocked = Blocked::new(&walls, &xs, &ys);

    // State is a grid crossing plus the axis the path arrived on, so bends can be charged.
    let width = xs.len();
    let cells = width * ys.len();
    let id =
        |col: usize, row: usize, vertical: bool| (row * width + col) * 2 + usize::from(vertical);
    let mut best = vec![f32::INFINITY; cells * 2];
    let mut previous = vec![usize::MAX; cells * 2];
    let origin = id(from_col, from_row, false);
    best[origin] = 0.0;
    let mut heap = BinaryHeap::from([Visit {
        cost: 0.0,
        node: origin,
    }]);
    let bend = clear * 4.0;
    let goal = loop {
        let Visit { cost, node } = heap.pop()?;
        if cost > best[node] {
            continue;
        }
        let vertical = node % 2 == 1;
        let (col, row) = ((node / 2) % width, (node / 2) / width);
        if (col, row) == (to_col, to_row) {
            break node;
        }
        let here = CanvasPoint::new(xs[col], ys[row]);
        let steps = [
            (col.checked_sub(1), Some(row), false),
            ((col + 1 < width).then_some(col + 1), Some(row), false),
            (Some(col), row.checked_sub(1), true),
            (Some(col), (row + 1 < ys.len()).then_some(row + 1), true),
        ];
        for (next_col, next_row, moves_vertically) in steps {
            let (Some(next_col), Some(next_row)) = (next_col, next_row) else {
                continue;
            };
            let there = CanvasPoint::new(xs[next_col], ys[next_row]);
            if blocked.between((col, row), (next_col, next_row)) {
                continue;
            }
            // The final approach is horizontal, so arriving vertically costs one more bend.
            let turns = usize::from(vertical != moves_vertically)
                + usize::from(moves_vertically && (next_col, next_row) == (to_col, to_row));
            let next = id(next_col, next_row, moves_vertically);
            let next_cost = cost + distance(here, there) + bend * turns as f32;
            if next_cost < best[next] {
                best[next] = next_cost;
                previous[next] = node;
                heap.push(Visit {
                    cost: next_cost,
                    node: next,
                });
            }
        }
    };

    let mut points = vec![end.point];
    let mut node = goal;
    while node != usize::MAX {
        points.push(CanvasPoint::new(
            xs[(node / 2) % width],
            ys[(node / 2) / width],
        ));
        node = previous[node];
    }
    points.push(start.point);
    points.reverse();
    Some(without_straight_joints(points))
}

fn without_straight_joints(points: Vec<CanvasPoint>) -> Vec<CanvasPoint> {
    let mut kept: Vec<CanvasPoint> = Vec::with_capacity(points.len());
    for point in points {
        if kept
            .last()
            .is_some_and(|last| distance(*last, point) < 0.25)
        {
            continue;
        }
        if let [.., before, last] = kept[..] {
            let same_row = (before.y - last.y).abs() < 0.25 && (last.y - point.y).abs() < 0.25;
            let same_column = (before.x - last.x).abs() < 0.25 && (last.x - point.x).abs() < 0.25;
            if same_row || same_column {
                kept.pop();
            }
        }
        kept.push(point);
    }
    kept
}

/// Turn a polyline into line segments joined by rounded corners.
fn rounded(points: &[CanvasPoint], radius: f32) -> WireRoute {
    // Control-point offset that makes a cubic follow a quarter circle.
    const QUARTER_ARC: f32 = 0.552_284_8;
    let mut segments = Vec::with_capacity(points.len() * 2);
    for (ix, corner) in points.iter().enumerate().skip(1) {
        let Some(next) = points.get(ix + 1) else {
            segments.push(WireSegment::Line(*corner));
            break;
        };
        let before = points[ix - 1];
        let turn = radius
            .min(distance(before, *corner) * 0.5)
            .min(distance(*corner, *next) * 0.5);
        if turn < 0.5 {
            segments.push(WireSegment::Line(*corner));
            continue;
        }
        let enter = towards(*corner, before, turn);
        let leave = towards(*corner, *next, turn);
        segments.push(WireSegment::Line(enter));
        segments.push(WireSegment::Cubic {
            first: lerp(enter, *corner, QUARTER_ARC),
            second: lerp(leave, *corner, QUARTER_ARC),
            to: leave,
        });
    }
    WireRoute {
        start: points[0],
        segments,
    }
}

fn cubic_point(
    p0: CanvasPoint,
    p1: CanvasPoint,
    p2: CanvasPoint,
    p3: CanvasPoint,
    t: f32,
) -> CanvasPoint {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    CanvasPoint::new(
        a * p0.x + b * p1.x + c * p2.x + d * p3.x,
        a * p0.y + b * p1.y + c * p2.y + d * p3.y,
    )
}

fn point_along(points: &[CanvasPoint], share: f32) -> CanvasPoint {
    let total: f32 = points.windows(2).map(|w| distance(w[0], w[1])).sum();
    let mut left = total * share.clamp(0.0, 1.0);
    for pair in points.windows(2) {
        let length = distance(pair[0], pair[1]);
        if left <= length && length > 0.0 {
            return lerp(pair[0], pair[1], left / length);
        }
        left -= length;
    }
    points.last().copied().unwrap_or_default()
}

fn distance(a: CanvasPoint, b: CanvasPoint) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn lerp(a: CanvasPoint, b: CanvasPoint, t: f32) -> CanvasPoint {
    CanvasPoint::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

fn towards(from: CanvasPoint, to: CanvasPoint, by: f32) -> CanvasPoint {
    let length = distance(from, to);
    if length <= f32::EPSILON {
        from
    } else {
        lerp(from, to, by / length)
    }
}

fn overlaps(a: &CanvasRect, b: &CanvasRect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

/// Whether the axis-aligned run `a`-`b` passes through the interior of `rect`.
fn crosses(rect: &CanvasRect, a: CanvasPoint, b: CanvasPoint) -> bool {
    a.x.min(b.x) < rect.right()
        && a.x.max(b.x) > rect.x
        && a.y.min(b.y) < rect.bottom()
        && a.y.max(b.y) > rect.y
}

fn outset(rect: &CanvasRect, by: f32) -> CanvasRect {
    CanvasRect::new(
        rect.x - by,
        rect.y - by,
        rect.width + by * 2.0,
        rect.height + by * 2.0,
    )
}

fn inset(rect: &CanvasRect, by: f32) -> CanvasRect {
    CanvasRect::new(
        rect.x + by,
        rect.y + by,
        (rect.width - by * 2.0).max(0.0),
        (rect.height - by * 2.0).max(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that look random and are the same every time.
    fn scattered(seed: &mut u64, below: f32) -> f32 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963);
        (*seed >> 40) as f32 / (1u64 << 24) as f32 * below
    }

    #[test]
    fn marking_walls_once_answers_as_asking_every_wall_does() {
        let mut seed = 7;
        for _ in 0..200 {
            let mut axis = |count: usize| {
                let mut lines: Vec<f32> = (0..count)
                    .map(|_| scattered(&mut seed, 60.0).round())
                    .collect();
                lines.sort_by(f32::total_cmp);
                lines.dedup();
                lines
            };
            let (xs, ys) = (axis(14), axis(9));
            let walls: Vec<CanvasRect> = (0..6)
                .map(|_| {
                    let mut next = |below| scattered(&mut seed, below).round();
                    CanvasRect::new(next(50.0), next(50.0), next(25.0), next(25.0))
                })
                .collect();
            let blocked = Blocked::new(&walls, &xs, &ys);
            let asked = |a: (usize, usize), b: (usize, usize)| {
                let at = |(col, row): (usize, usize)| CanvasPoint::new(xs[col], ys[row]);
                walls.iter().any(|wall| crosses(wall, at(a), at(b)))
            };
            for row in 0..ys.len() {
                for col in 0..xs.len() {
                    for next in [(col + 1, row), (col, row + 1)] {
                        if next.0 < xs.len() && next.1 < ys.len() {
                            assert_eq!(blocked.between((col, row), next), asked((col, row), next));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_change_outside_the_area_a_route_looked_at_never_changes_it() {
        let mut seed = 11;
        let mut kept = 0;
        for round in 0..400 {
            let mut card = || {
                let (x, y) = (scattered(&mut seed, 900.0), scattered(&mut seed, 600.0));
                CanvasRect::new(x, y, 60.0 + scattered(&mut seed, 90.0), 24.0)
            };
            let own = [card(), card()];
            let mut others: Vec<CanvasRect> = (0..12).map(|_| card()).collect();
            let end = |rect: &CanvasRect, side| WireEnd {
                point: CanvasPoint::new(
                    if side == PortSide::Left {
                        rect.x
                    } else {
                        rect.right()
                    },
                    rect.center().y,
                ),
                side,
            };
            let ends = (end(&own[0], PortSide::Right), end(&own[1], PortSide::Left));
            let routing = [EdgeRouting::Elbow, EdgeRouting::Curve][round % 2];
            let route = |others: &[CanvasRect]| {
                let metrics = RoutingMetrics::default();
                route_wire_within(ends.0, ends.1, &own, others, routing, metrics)
            };
            let (before, area) = route(&others);
            let moved = card();
            if overlaps(&area, &others[3]) || overlaps(&area, &moved) {
                continue;
            }
            others[3] = moved;
            assert_eq!(route(&others).0, before);
            kept += 1;
        }
        assert!(kept > 50, "enough of them were put to the test: {kept}");
    }

    fn right(x: f32, y: f32) -> WireEnd {
        WireEnd {
            point: CanvasPoint::new(x, y),
            side: PortSide::Right,
        }
    }

    fn left(x: f32, y: f32) -> WireEnd {
        WireEnd {
            point: CanvasPoint::new(x, y),
            side: PortSide::Left,
        }
    }

    #[test]
    fn distant_card_cannot_disable_local_detour() {
        let own = [
            CanvasRect::new(0., 0., 100., 80.),
            CanvasRect::new(400., 0., 100., 80.),
        ];
        let (start, end) = (right(100., 40.), left(400., 40.));
        let blocker = CanvasRect::new(200., -40., 100., 160.);
        for style in [EdgeRouting::Curve, EdgeRouting::Elbow] {
            let mut others = vec![blocker];
            others.extend((0..93).map(|i| CanvasRect::new(1200., i as f32 * 100., 80., 80.)));
            let route =
                |cards: &[_]| route_wire(start, end, &own, cards, style, RoutingMetrics::default());
            let before = route(&others);
            assert!(!before.enters(&blocker));
            others.push(CanvasRect::new(2200., 9200., 80., 80.));
            others.reverse();
            let after = route(&others);
            assert!(
                !after.enters(&blocker),
                "97th card disabled {style:?} detour"
            );
            assert_eq!(before, after);
            assert_eq!((after.start, after.end()), (start.point, end.point));
        }
    }

    #[test]
    fn a_route_through_corners_is_right_angled_and_keeps_its_ends() {
        let (start, end) = (CanvasPoint::new(0., 0.), CanvasPoint::new(300., 60.));
        let corners = [CanvasPoint::new(20., 90.), CanvasPoint::new(280., 90.)];
        let route = route_through(start, &corners, end, RoutingMetrics::default());
        assert_eq!((route.start, route.end()), (start, end));
        let mut from = route.start;
        for segment in &route.segments {
            let to = segment.end();
            if matches!(segment, WireSegment::Line(_)) {
                assert!(from.x == to.x || from.y == to.y, "{from:?} to {to:?}");
            }
            from = to;
        }
        // Level with its port, the rail is one line without a joint.
        let level = [CanvasPoint::new(20., 0.), CanvasPoint::new(280., 0.)];
        let route = route_through(start, &level, end, RoutingMetrics::default());
        assert_eq!(route.segments.len(), 5);
    }

    #[test]
    fn too_many_actual_blockers_keep_the_direct_fallback() {
        let (start, end) = (right(0., 40.), left(2000., 40.));
        let cards: Vec<_> = (0..=MAX_ROUTED_OBSTACLES)
            .map(|i| CanvasRect::new(50. + 18. * i as f32, 0., 12., 80.))
            .collect();
        let metrics = RoutingMetrics::default();
        assert_eq!(
            route_wire(start, end, &[], &cards, EdgeRouting::Elbow, metrics),
            direct_elbow(start, end, metrics)
        );
    }

    #[test]
    fn a_new_turn_can_recruit_a_second_blocker() {
        let (start, end) = (right(100., 40.), left(400., 40.));
        let first = CanvasRect::new(200., -40., 100., 160.);
        let route = |others: &[_]| {
            route_wire(
                start,
                end,
                &[],
                others,
                EdgeRouting::Elbow,
                RoutingMetrics::default(),
            )
        };
        let turn = route(&[first]).point_at(0.5);
        let second = CanvasRect::new(turn.x - 10., turn.y - 9., 20., 18.);
        assert!(route(&[first]).enters(&second));
        let result = route(&[first, second]);
        assert!(!result.enters(&first) && !result.enters(&second));
        assert_eq!(result, route(&[second, first]));
        assert!(route(&[]).enters(&CanvasRect::new(102., 30., 1., 20.)));
    }

    #[test]
    fn both_routings_keep_exact_endpoints_and_avoid_an_unrelated_node() {
        let source = CanvasRect::new(0.0, 0.0, 100.0, 80.0);
        let target = CanvasRect::new(400.0, 0.0, 100.0, 80.0);
        let bystander = CanvasRect::new(200.0, -40.0, 100.0, 160.0);
        for routing in [EdgeRouting::Curve, EdgeRouting::Elbow] {
            let (from, to) = (right(100.0, 40.0), left(400.0, 40.0));
            let clear = route_wire(
                from,
                to,
                &[source, target],
                &[],
                routing,
                RoutingMetrics::default(),
            );
            assert!(
                clear.enters(&bystander),
                "the direct {routing:?} is blocked"
            );

            let routed = route_wire(
                from,
                to,
                &[source, target],
                &[bystander],
                routing,
                RoutingMetrics::default(),
            );
            assert_eq!(routed.start, from.point);
            assert_eq!(routed.end(), to.point);
            for rect in [source, target, bystander] {
                assert!(!routed.enters(&rect), "{routing:?} must not enter {rect:?}");
            }
        }
    }

    fn runs_at_right_angles(route: &WireRoute) -> bool {
        let mut from = route.start;
        route.segments.iter().all(|segment| {
            let to = segment.end();
            let straight = (from.x - to.x).abs() < 0.01 || (from.y - to.y).abs() < 0.01;
            from = to;
            straight || matches!(segment, WireSegment::Cubic { .. })
        })
    }

    #[test]
    fn the_default_route_is_right_angled_and_straight_between_aligned_ports() {
        let route = |to_y: f32, others: &[CanvasRect]| {
            route_wire(
                right(100.0, 40.0),
                left(300.0, to_y),
                &[],
                others,
                EdgeRouting::default(),
                RoutingMetrics::default(),
            )
        };
        assert_eq!(
            route(40.6, &[]).segments,
            [WireSegment::Line(CanvasPoint::new(300.0, 40.6))],
            "level ports are joined by one line"
        );
        let stepped = route(120.0, &[]);
        assert!(runs_at_right_angles(&stepped));
        assert_eq!(stepped.end(), CanvasPoint::new(300.0, 120.0));

        let card = CanvasRect::new(160.0, 0.0, 80.0, 90.0);
        let around = route(40.0, &[card]);
        assert!(runs_at_right_angles(&around) && !around.enters(&card));
        assert_eq!(around.end(), CanvasPoint::new(300.0, 40.0));
    }

    #[test]
    fn wires_share_a_trunk_only_when_they_share_a_source() {
        let metrics = RoutingMetrics::default();
        let wires = [
            (right(100.0, 40.0), left(200.0, 10.0)),
            (right(100.0, 40.0), left(200.0, 160.0)),
            (right(100.0, 90.0), left(200.0, 200.0)),
            (right(100.0, 400.0), left(200.0, 440.0)),
        ];
        let trunks = assign_trunks(&wires, metrics);
        assert_eq!(trunks[0], trunks[1], "one source fans out from one line");
        assert!(
            trunks[2] < trunks[1],
            "of two wires heading down, the lower source turns first"
        );
        assert_eq!(trunks[3], 0.5, "a wire with no neighbour turns midway");

        let crowd: Vec<_> = (0..=MAX_ROUTED_OBSTACLES)
            .map(|ix| (right(100.0, ix as f32), left(200.0, 500.0 + ix as f32)))
            .collect();
        assert!(
            assign_trunks(&crowd, metrics).iter().all(|t| *t == 0.5),
            "past the limit every wire turns midway"
        );

        // With those trunks the two fans do not cross each other.
        let route = |ix: usize| {
            let (start, end) = wires[ix];
            let trunk = trunks[ix];
            let metrics = RoutingMetrics { trunk, ..metrics };
            route_wire(start, end, &[], &[], EdgeRouting::Elbow, metrics).sample()
        };
        let (upper, lower) = (route(1), route(2));
        assert!(
            upper
                .iter()
                .all(|a| lower.iter().all(|b| distance(*a, *b) > 4.0))
        );
    }

    #[test]
    fn turning_order_is_the_same_whichever_fan_is_compared_first() {
        let fans: Vec<(bool, f32)> = (0..48)
            .map(|ix| (ix % 3 == 0, ((ix * 37) % 48) as f32))
            .collect();
        for a in &fans {
            for b in &fans {
                assert_eq!(
                    turning_order(*a, *b),
                    turning_order(*b, *a).reverse(),
                    "{a:?} against {b:?}"
                );
            }
        }
        let sorted = |mut fans: Vec<(bool, f32)>| {
            fans.sort_by(|a, b| turning_order(*a, *b));
            fans
        };
        let backwards = fans.iter().rev().copied().collect();
        assert_eq!(sorted(fans), sorted(backwards));
    }

    #[test]
    fn lanes_do_not_depend_on_the_order_of_fans_heading_up_and_down() {
        let metrics = RoutingMetrics::default();
        // Two heading down and two heading up, all through the same gap.
        let wires = [
            (right(100.0, 40.0), left(260.0, 300.0)),
            (right(100.0, 90.0), left(260.0, 340.0)),
            (right(100.0, 200.0), left(260.0, 10.0)),
            (right(100.0, 260.0), left(260.0, 50.0)),
        ];
        let forward = assign_trunks(&wires, metrics);
        for order in [[3, 2, 1, 0], [2, 0, 3, 1], [0, 2, 1, 3], [1, 3, 0, 2]] {
            let shuffled = order.map(|ix: usize| wires[ix]);
            let trunks = assign_trunks(&shuffled, metrics);
            for (place, ix) in order.into_iter().enumerate() {
                assert_eq!(trunks[place], forward[ix], "wire {ix} in order {order:?}");
            }
        }
        for (ix, trunk) in forward.iter().enumerate() {
            assert!(
                forward[ix + 1..].iter().all(|other| other != trunk),
                "wires that overlap each get their own lane: {forward:?}"
            );
        }
    }

    #[test]
    fn a_target_dragged_behind_its_source_is_reached_without_crossing_either_node() {
        let source = CanvasRect::new(300.0, 100.0, 120.0, 90.0);
        let target = CanvasRect::new(40.0, 120.0, 120.0, 90.0);
        let route = route_wire(
            right(420.0, 140.0),
            left(40.0, 170.0),
            &[source, target],
            &[],
            EdgeRouting::Curve,
            RoutingMetrics::default(),
        );
        assert!(!route.enters(&source) && !route.enters(&target));
        assert_eq!(route.end(), CanvasPoint::new(40.0, 170.0));
    }

    #[test]
    fn labels_only_take_space_clear_of_nodes_and_other_labels() {
        let nodes = [
            CanvasRect::new(0.0, 0.0, 100.0, 80.0),
            CanvasRect::new(220.0, 0.0, 100.0, 80.0),
        ];
        let route = route_wire(
            right(100.0, 40.0),
            left(220.0, 40.0),
            &nodes,
            &[],
            EdgeRouting::Curve,
            RoutingMetrics::default(),
        );
        let placed = place_label(&route, (70.0, 18.0), &nodes, &[], 4.0).expect("label fits");
        assert!(nodes.iter().all(|node| !overlaps(node, &placed)));
        assert!(place_label(&route, (140.0, 18.0), &nodes, &[], 4.0).is_none());
        assert!(place_label(&route, (70.0, 18.0), &nodes, &[placed], 4.0).is_none());
        assert!((free_width_at(route.point_at(0.5), 18.0, &nodes) - 120.0).abs() < 1.0);
    }
}
