//! The machines as solid objects, seen from one corner, with one part of each that moves.
//!
//! A drawing is a list of filled outlines, painted back to front, so that whatever is nearer covers
//! what is behind it. Lengths are canvas units and the origin is the middle of the case at rest,
//! which is also the height at which wires arrive.
//!
//! The projection and the rounded solids follow Lucas Marques' Hairline:
//! <https://github.com/lucasmarkes/hairline>, MIT License, see `LICENSE-Hairline.txt`. The five
//! machines are Fleet's own.

use std::f64::consts::PI;
use std::fmt::Write as _;

use crate::telemetry::Kind;

pub type Point = [f64; 2];
type Colour = &'static str;

/// How far a part has come before the machine turns to graphite.
const TURNS: f64 = 0.18;

pub struct Size {
    pub width: f64,
    pub height: f64,
    /// Where the case meets the height of the wires, on either side.
    pub entry: f64,
    pub exit: f64,
}

/// The machine at rest. A moving part never changes this.
pub const fn size(kind: Kind) -> Size {
    let (width, height, entry, exit) = match kind {
        Kind::Laptop => (142.5, 130.6, -12.82, 71.25),
        Kind::Desktop => (130.55, 81.76, -65.27, 65.27),
        Kind::Server => (80.22, 133.45, -40.11, 40.11),
        Kind::Runner => (158.49, 89.58, -76.5, 67.78),
        Kind::Rig => (138.3, 127.92, -45.96, 69.15),
    };
    Size {
        width,
        height,
        entry,
        exit,
    }
}

/// Room around a machine for its lines and its moving part.
const MARGIN: (f64, f64) = (8.0, 16.0);

/// The sheet a machine is drawn on, with the origin in its middle.
pub const fn sheet(kind: Kind) -> (f64, f64) {
    let size = size(kind);
    (size.width + MARGIN.0 * 2.0, size.height + MARGIN.1 * 2.0)
}

/// Orthographic, turned 39 degrees and seen from 30 degrees up.
#[derive(Clone, Copy)]
struct Camera {
    sin: f64,
    cos: f64,
    scale: f64,
    offset: Point,
}

impl Camera {
    fn new(scale: f64, about: &[[f64; 3]]) -> Self {
        let (sin, cos) = (39.0 * PI / 180.0).sin_cos();
        let mut camera = Self {
            sin,
            cos,
            scale,
            offset: [0.0; 2],
        };
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for [x, y, z] in about {
            let at = camera.see(*x, *y, *z);
            for axis in 0..2 {
                lo[axis] = lo[axis].min(at[axis]);
                hi[axis] = hi[axis].max(at[axis]);
            }
        }
        camera.offset = [(lo[0] + hi[0]) * -0.5, (lo[1] + hi[1]) * -0.5];
        camera
    }

    fn see(&self, x: f64, y: f64, z: f64) -> Point {
        let across = x * self.cos - y * self.sin;
        let ahead = x * self.sin + y * self.cos;
        [
            self.offset[0] + self.scale * across,
            self.offset[1] + self.scale * (ahead * 0.5 - z * 0.75_f64.sqrt()),
        ]
    }
}

/// A sample on a rounded outline, with the direction it faces.
#[derive(Clone, Copy)]
struct Sample {
    at: Point,
    facing: Point,
}

fn rounded(x: f64, y: f64, width: f64, depth: f64, radius: f64, steps: usize) -> Vec<Sample> {
    let radius = radius.min(width * 0.5).min(depth * 0.5).max(0.0);
    let (far_x, far_y) = (x + width - radius, y + depth - radius);
    let (near_x, near_y) = (x + radius, y + radius);
    [
        (far_x, far_y, 0.0),
        (near_x, far_y, 90.0),
        (near_x, near_y, 180.0),
        (far_x, near_y, 270.0),
    ]
    .into_iter()
    .flat_map(|(cx, cy, from)| {
        (0..=steps).map(move |step| {
            let turn: f64 = (from + 90.0 * step as f64 / steps as f64) * PI / 180.0;
            let (sin, cos) = turn.sin_cos();
            Sample {
                at: [cx + radius * cos, cy + radius * sin],
                facing: [cos, sin],
            }
        })
    })
    .collect()
}

fn hull(mut points: Vec<Point>) -> Vec<Point> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let turn = |o: Point, a: Point, b: Point| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let chain = |points: &mut dyn Iterator<Item = Point>| {
        let mut chain: Vec<Point> = Vec::new();
        for point in points {
            while let [.., before, last] = chain[..]
                && turn(before, last, point) <= 0.0
            {
                chain.pop();
            }
            chain.push(point);
        }
        chain.pop();
        chain
    };
    let mut outline = chain(&mut points.iter().copied());
    outline.extend(chain(&mut points.iter().rev().copied()));
    outline
}

pub enum Shape {
    Open(Vec<Point>),
    Closed(Vec<Point>),
    Dot(Point, f64),
}

pub struct Mark {
    pub shape: Shape,
    stroke: Option<(Colour, f64)>,
    fill: Option<Colour>,
    dashed: bool,
}

#[derive(Clone, Copy)]
struct Paints {
    plate: Colour,
    edge: Colour,
    mid: Colour,
    low: Colour,
    high: Colour,
    /// The outside of the case.
    case: Colour,
    /// What is set into it, and the lines on that.
    inset: Colour,
    ink: Colour,
}

const fn paints(dark: bool, graphite: bool) -> Paints {
    let (plate, edge, mid, low, high) = if dark {
        ("#1a1b1d", "#b2b6bb", "#73787d", "#4e5359", "#e2e6e9")
    } else {
        ("#ffffff", "#60666b", "#969b9f", "#c0c4c6", "#34393c")
    };
    let (case, inset, ink) = match (graphite, dark) {
        (true, true) => ("#45494d", "#d0d4d5", "#363b3f"),
        (true, false) => ("#e4e6e6", "#3d4246", "#ffffff"),
        (false, true) => (plate, "#202124", edge),
        (false, false) => (plate, "#fbfbfb", edge),
    };
    Paints {
        plate,
        edge,
        mid,
        low,
        high,
        case,
        inset,
        ink,
    }
}

/// The colours of a trace on a screen: the line, and the grid behind it.
pub const fn trace_colours(dark: bool, graphite: bool) -> (Colour, Colour) {
    let paints = paints(dark, graphite);
    if graphite {
        (paints.ink, paints.ink)
    } else {
        (paints.high, paints.low)
    }
}

pub fn is_graphite(lift: f64) -> bool {
    lift > TURNS
}

/// A flat surface of a machine: where a place on it is on the sheet.
type Surface<'a> = &'a dyn Fn(f64, f64) -> Point;

struct Sketch {
    camera: Camera,
    paints: Paints,
    marks: Vec<Mark>,
}

struct Slab {
    at: [f64; 3],
    size: [f64; 3],
    radius: f64,
    fill: Colour,
    line: f64,
}

impl Sketch {
    fn outline(&mut self, points: Vec<Point>, stroke: (Colour, f64), fill: Option<Colour>) {
        self.marks.push(Mark {
            shape: Shape::Closed(points),
            stroke: Some(stroke),
            fill,
            dashed: false,
        });
    }

    fn path(&mut self, points: Vec<Point>, stroke: (Colour, f64)) {
        if points.len() > 1 {
            self.marks.push(Mark {
                shape: Shape::Open(points),
                stroke: Some(stroke),
                fill: None,
                dashed: false,
            });
        }
    }

    fn dashes(&mut self, from: Point, to: Point, stroke: (Colour, f64)) {
        self.path(vec![from, to], stroke);
        if let Some(mark) = self.marks.last_mut() {
            mark.dashed = true;
        }
    }

    fn line(&mut self, on: Surface<'_>, from: Point, to: Point, stroke: (Colour, f64)) {
        self.path(vec![on(from[0], from[1]), on(to[0], to[1])], stroke);
    }

    fn trail(&mut self, on: Surface<'_>, points: &[Point], stroke: (Colour, f64)) {
        self.path(points.iter().map(|p| on(p[0], p[1])).collect(), stroke);
    }

    fn dot(&mut self, on: Surface<'_>, at: Point, radius: f64, fill: Colour) {
        self.marks.push(Mark {
            shape: Shape::Dot(on(at[0], at[1]), radius),
            stroke: None,
            fill: Some(fill),
            dashed: false,
        });
    }

    fn rect(
        &mut self,
        on: Surface<'_>,
        [x, y, width, height]: [f64; 4],
        radius: f64,
        stroke: (Colour, f64),
        fill: Option<Colour>,
    ) {
        let points = rounded(x, y, width, height, radius, 3)
            .iter()
            .map(|q| on(q.at[0], q.at[1]))
            .collect();
        self.outline(points, stroke, fill);
    }

    /// A rounded solid: its silhouette, and the crease along the front of its lid.
    fn slab(&mut self, slab: Slab) {
        const BEVEL: f64 = 0.45;
        let ([x, y, z], [width, depth, height]) = (slab.at, slab.size);
        let camera = self.camera;
        let outer = rounded(x, y, width, depth, slab.radius, 4);
        let ring = |z: f64| -> Vec<Point> {
            outer
                .iter()
                .map(|q| camera.see(q.at[0], q.at[1], z))
                .collect()
        };
        let mut points = ring(z + height);
        points.extend(ring(z));
        self.outline(hull(points), (self.paints.edge, slab.line), Some(slab.fill));

        let inner = rounded(
            x + BEVEL,
            y + BEVEL,
            width - BEVEL * 2.0,
            depth - BEVEL * 2.0,
            (slab.radius - BEVEL).max(0.3),
            4,
        );
        let in_front = |q: &Sample| q.facing[0] * camera.sin + q.facing[1] * camera.cos >= -1e-6;
        let count = inner.len();
        let first = (0..count)
            .find(|ix| in_front(&inner[*ix]) && !in_front(&inner[(ix + count - 1) % count]))
            .unwrap_or(0);
        let crease = (0..count)
            .map(|ix| inner[(first + ix) % count])
            .take_while(in_front)
            .map(|q| camera.see(q.at[0], q.at[1], z + height))
            .collect();
        self.path(crease, (self.paints.mid, 0.74));
        if height > 4.8 {
            let corner = |z| camera.see(x + width - 0.15, y + depth - 0.15, z);
            let edge = vec![corner(z + 0.35), corner(z + height - 0.5)];
            self.path(edge, (self.paints.mid, 0.7));
        }
    }

    fn keys(&mut self, on: Surface<'_>, [x, y, width, depth]: [f64; 4], count: usize) {
        const ROWS: usize = 4;
        let Paints { mid, low, .. } = self.paints;
        self.rect(on, [x, y, width, depth], 1.0, (mid, 0.72), None);
        let row = |ix: usize| y + ix as f64 * depth / ROWS as f64;
        for j in 0..ROWS {
            if j > 0 {
                self.line(on, [x, row(j)], [x + width, row(j)], (low, 0.6));
            }
            for k in 1..count {
                let share = k as f64 / count as f64;
                // The space bar.
                if j == ROWS - 1 && (0.27..=0.74).contains(&share) {
                    continue;
                }
                let at = x + (k as f64 + (j % 2) as f64 * 0.42) * width / count as f64;
                self.line(on, [at, row(j)], [at, row(j + 1)], (low, 0.57));
            }
        }
    }
}

fn corners(at: [f64; 3], size: [f64; 3]) -> Vec<[f64; 3]> {
    let ends = |axis: usize| [at[axis], at[axis] + size[axis]];
    ends(0)
        .into_iter()
        .flat_map(|x| ends(1).map(|y| (x, y)))
        .flat_map(|(x, y)| ends(2).map(|z| [x, y, z]))
        .collect()
}

/// What a machine is centred on. The board's parts and the rig's mouse stick out a little.
fn camera(kind: Kind) -> Camera {
    let (scale, mut points) = match kind {
        Kind::Laptop => (1.15, corners([0.0; 3], [106.0, 66.0, 4.0])),
        Kind::Desktop => (1.19, corners([0.0; 3], [78.0, 78.0, 16.0])),
        Kind::Server => (1.04, corners([0.0; 3], [62.0, 46.0, 105.0])),
        Kind::Runner => (1.22, corners([0.0; 3], [104.0, 78.0, 12.0])),
        Kind::Rig => (1.06, corners([0.0; 3], [96.0, 54.0, 63.0])),
    };
    match kind {
        Kind::Laptop => points.extend(corners([0.0, 0.0, 4.0], [106.0, 2.0, 59.0])),
        Kind::Rig => points.extend(corners([1.0, 55.0, 0.0], [98.0, 35.0, 5.0])),
        _ => {}
    }
    Camera::new(scale, &points)
}

/// The laptop's display, which leans back as it lifts.
fn lid(camera: Camera, lift: f64, back: f64) -> impl Fn(f64, f64) -> Point {
    let lean = 0.08 + 5.5 * lift / 59.0;
    move |u, v| camera.see(u, back - (v - 4.0) * lean, v)
}

/// The part of a screen that shows a trace: its lower left corner, its width and its height.
pub struct Screen {
    pub origin: Point,
    pub across: Point,
    pub up: Point,
}

pub fn screen(kind: Kind, lift: f64) -> Option<Screen> {
    let camera = camera(kind);
    let on = |at: &dyn Fn(f64, f64) -> Point, [x, y, width, height]: [f64; 4]| {
        let origin = at(x, y);
        let to = |p: Point| [p[0] - origin[0], p[1] - origin[1]];
        Screen {
            origin,
            across: to(at(x + width, y)),
            up: to(at(x, y + height)),
        }
    };
    match kind {
        Kind::Laptop => Some(on(&lid(camera, lift, 3.0), [34.0, 18.0, 61.0, 25.0])),
        Kind::Rig => Some(on(&|x, z| camera.see(x, 54.0, z), [12.0, 23.0, 38.0, 24.0])),
        _ => None,
    }
}

/// All of a machine, the parts that never move, or the one that does. That one is in front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Whole,
    Still,
    Moving,
}

/// The moving part is `lift` of the way out.
pub fn draw(kind: Kind, part: Part, dark: bool, lift: f64) -> Vec<Mark> {
    if part == Part::Whole {
        let mut marks = draw(kind, Part::Still, dark, lift);
        marks.extend(draw(kind, Part::Moving, dark, lift));
        return marks;
    }
    let mut sketch = Sketch {
        camera: camera(kind),
        paints: paints(dark, is_graphite(lift)),
        marks: Vec::new(),
    };
    match kind {
        Kind::Laptop => laptop(&mut sketch, part, lift),
        Kind::Desktop => desktop(&mut sketch, part, dark, lift),
        Kind::Server => server(&mut sketch, part, dark, lift),
        Kind::Runner => runner(&mut sketch, part, lift),
        Kind::Rig => rig(&mut sketch, part, lift),
    }
    sketch.marks
}

fn laptop(sketch: &mut Sketch, part: Part, lift: f64) {
    let (camera, paints) = (sketch.camera, sketch.paints);
    let Paints {
        plate, edge, mid, ..
    } = paints;
    if part == Part::Still {
        sketch.slab(Slab {
            at: [0.0, 1.0, 0.0],
            size: [106.0, 65.0, 4.0],
            radius: 3.5,
            fill: paints.case,
            line: 1.0,
        });
        let deck = |x, y| camera.see(x, y, 4.0);
        sketch.keys(&deck, [7.0, 9.0, 92.0, 29.0], 13);
        sketch.rect(&deck, [35.0, 42.0, 36.0, 19.0], 1.6, (mid, 0.72), None);
        let front = |x, z| camera.see(x, 66.0, z);
        sketch.line(&front, [44.0, 3.0], [62.0, 3.0], (edge, 1.02));
        let side = |y, z| camera.see(106.0, y, z);
        for port in [12.0, 21.0] {
            sketch.rect(&side, [port, 1.0, 6.0, 1.6], 0.5, (edge, 0.72), None);
        }
        return;
    }
    let (front, back) = (lid(camera, lift, 3.0), lid(camera, lift, 1.1));
    let rim = rounded(0.0, 4.0, 106.0, 59.0, 2.4, 4)
        .iter()
        .flat_map(|q| [front(q.at[0], q.at[1]), back(q.at[0], q.at[1])])
        .collect();
    let graphite = is_graphite(lift);
    let on_glass = |line: Colour| if graphite { paints.ink } else { line };
    sketch.outline(hull(rim), (edge, 1.02), Some(plate));
    sketch.rect(
        &front,
        [0.0, 4.0, 106.0, 59.0],
        2.4,
        (mid, 0.75),
        Some(plate),
    );
    let glass = [3.6, 8.0, 98.8, 51.0];
    sketch.rect(&front, glass, 1.1, (edge, 0.83), Some(paints.inset));
    sketch.line(
        &front,
        [4.0, 53.0],
        [102.0, 53.0],
        (on_glass(paints.low), 0.55),
    );
    for ix in 0..3 {
        let at = [8.0 + f64::from(ix) * 3.6, 56.0];
        sketch.dot(&front, at, 0.7, on_glass(edge));
    }
    sketch.line(&front, [28.0, 8.0], [28.0, 53.0], (on_glass(mid), 0.52));
    for ix in 0..5 {
        let y = 46.0 - f64::from(ix) * 7.0;
        let end = 18.0 + f64::from(ix % 3) * 2.4;
        sketch.line(&front, [9.0, y], [end, y], (on_glass(mid), 0.67));
    }
}

fn desktop(sketch: &mut Sketch, part: Part, dark: bool, lift: f64) {
    let (camera, paints) = (sketch.camera, sketch.paints);
    let graphite = is_graphite(lift);
    let slab = |at: f64, z: f64, size: f64, height: f64, radius: f64, fill, line| Slab {
        at: [at, at, z],
        size: [size, size, height],
        radius,
        fill,
        line,
    };
    if part == Part::Still {
        let foot = if dark { "#383a3d" } else { "#f2f3f3" };
        sketch.slab(slab(6.0, 0.0, 66.0, 2.4, 7.4, foot, 0.84));
        sketch.slab(slab(0.0, 2.2, 78.0, 10.3, 6.0, paints.case, 1.0));
        let front = |x, z| camera.see(x, 78.0, z);
        let socket = if graphite { paints.high } else { paints.plate };
        for x in [13.0, 23.0] {
            let stroke = (paints.high, 0.93);
            sketch.rect(&front, [x, 6.0, 6.4, 2.1], 1.0, stroke, Some(socket));
        }
        sketch.dot(&front, [35.0, 7.1], 1.24, paints.edge);
        let lamp = if graphite { paints.high } else { paints.mid };
        sketch.dot(&front, [66.0, 7.1], 1.2, lamp);
        return;
    }
    let z = 12.6 + lift * 9.0;
    if lift > 0.05 {
        let chassis = if graphite { paints.inset } else { paints.plate };
        sketch.slab(slab(5.0, 12.5, 68.0, 0.7, 5.0, chassis, 0.78));
        for x in [7.0, 71.0] {
            let (from, to) = (camera.see(x, 71.0, 12.7), camera.see(x, 71.0, z));
            sketch.dashes(from, to, (paints.low, 0.78));
        }
    }
    sketch.slab(slab(0.0, z, 78.0, 3.4, 6.1, paints.case, 1.0));
    let cover = |x, y| camera.see(x, y, z + 3.4);
    let logo = if graphite { paints.high } else { paints.edge };
    for y in [35.0, 39.0, 43.0] {
        let layer = [[32.0, y], [39.0, y + 4.0], [46.0, y]];
        sketch.trail(&cover, &layer, (logo, 0.9));
    }
    let top = [[32.0, 35.0], [39.0, 31.0], [46.0, 35.0]];
    sketch.trail(&cover, &top, (logo, 0.88));
}

/// The tray that slides out: its cabinet, and its row from below.
const TRAY: (usize, usize) = (1, 3);

fn server(sketch: &mut Sketch, part: Part, dark: bool, lift: f64) {
    const DEPTH: f64 = 46.0;
    const HEIGHT: f64 = 105.0;
    const WIDTH: f64 = 30.65;
    let (camera, paints) = (sketch.camera, sketch.paints);
    let graphite = is_graphite(lift);
    let left = |cabinet: usize| cabinet as f64 * 31.35;
    let tray = |sketch: &mut Sketch, cabinet: usize, row: usize, out: f64| {
        let (x, z) = (left(cabinet), 16.5 + row as f64 * 12.45);
        if out > 0.1 {
            sketch.slab(Slab {
                at: [x + 2.6, DEPTH - 0.5, z],
                size: [25.4, out + 0.52, 10.95],
                radius: 0.48,
                fill: paints.case,
                line: 0.83,
            });
        }
        let front = |x, z| camera.see(x, DEPTH + out, z);
        let (fill, mark) = match (graphite && out < 0.1, dark) {
            (true, true) => ("#575d62", "#caced0"),
            (true, false) => ("#62696d", "#ebeeee"),
            (false, _) => (paints.plate, paints.mid),
        };
        let edge = (paints.edge, 0.71);
        sketch.rect(&front, [x + 2.85, z, 24.96, 11.1], 0.45, edge, Some(fill));
        for (up, line) in [(7.1, 0.92), (4.3, 0.72)] {
            sketch.line(&front, [x + 5.0, z + up], [x + 13.0, z + up], (mark, line));
        }
        for slot in [16.0, 18.5, 21.0] {
            let (from, to) = ([x + slot, z + 3.4], [x + slot, z + 7.7]);
            sketch.line(&front, from, to, (mark, 0.64));
        }
        let lamp = if out > 1.0 { paints.high } else { mark };
        sketch.dot(&front, [x + 25.4, z + 5.5], 0.86, lamp);
    };
    if part == Part::Moving {
        tray(sketch, TRAY.0, TRAY.1, lift * 13.0);
        return;
    }
    for cabinet in 0..2 {
        let x = left(cabinet);
        sketch.slab(Slab {
            at: [x, 0.0, 0.0],
            size: [WIDTH, DEPTH, HEIGHT],
            radius: 1.05,
            fill: paints.case,
            line: 1.0,
        });
        let front = |x, z| camera.see(x, DEPTH, z);
        let frame = if graphite { paints.inset } else { paints.plate };
        let edge = (paints.edge, 0.84);
        sketch.rect(&front, [x + 1.8, 3.5, 27.1, 98.0], 0.4, edge, Some(frame));
        for row in (0..6).filter(|row| (cabinet, *row) != TRAY) {
            tray(sketch, cabinet, row, 0.0);
        }
        let fan = if graphite { paints.ink } else { paints.mid };
        for z in [6.4, 94.0] {
            for ix in 0..7 {
                let at = [x + 3.7 + f64::from(ix) * 3.4, z, 2.2, 5.0];
                sketch.rect(&front, at, 0.33, (fan, 0.63), None);
            }
        }
        let side = |y, z| camera.see(x + WIDTH, y, z);
        sketch.rect(
            &side,
            [3.6, 5.0, 38.5, 94.0],
            0.75,
            (paints.mid, 0.64),
            None,
        );
        for ix in 0..6 {
            let z = 12.0 + f64::from(ix) * 2.15;
            sketch.line(&side, [10.0, z], [33.0, z], (paints.mid, 0.66));
        }
        let top = |x, y| camera.see(x, y, HEIGHT);
        for ix in 0..4 {
            let y = 9.0 + f64::from(ix) * 2.5;
            sketch.line(&top, [x + 8.0, y], [x + 23.0, y], (paints.low, 0.61));
        }
    }
}

fn runner(sketch: &mut Sketch, part: Part, lift: f64) {
    let (camera, paints) = (sketch.camera, sketch.paints);
    let Paints {
        plate,
        edge,
        mid,
        case,
        ..
    } = paints;
    let graphite = is_graphite(lift);
    if part == Part::Moving {
        let z = 4.8 + lift * 13.0;
        if lift > 0.05 {
            for (x, y) in [(41.0, 28.0), (41.0, 50.0), (65.0, 28.0), (65.0, 50.0)] {
                sketch.dashes(camera.see(x, y, 4.9), camera.see(x, y, z), (edge, 0.63));
            }
        }
        sketch.slab(Slab {
            at: [40.0, 27.0, z],
            size: [26.0, 24.0, 4.0],
            radius: 1.1,
            fill: case,
            line: 0.95,
        });
        let chip = |x, y| camera.see(x, y, z + 4.0);
        sketch.rect(&chip, [42.0, 29.0, 22.0, 20.0], 1.4, (edge, 0.8), None);
        sketch.dot(&chip, [45.0, 32.0], 0.8, edge);
        return;
    }
    sketch.slab(Slab {
        at: [0.0; 3],
        size: [104.0, 78.0, 3.0],
        radius: 3.15,
        fill: case,
        line: 1.05,
    });
    let board = |x, y| camera.see(x, y, 3.0);
    for x in [5.4, 98.6] {
        for y in [5.5, 72.5] {
            let ring = [x - 2.3, y - 2.3, 4.6, 4.6];
            sketch.rect(&board, ring, 2.3, (edge, 0.87), Some(plate));
            let hole = [x - 1.22, y - 1.22, 2.44, 2.44];
            sketch.rect(&board, hole, 1.22, (mid, 0.65), None);
        }
    }
    for ix in 0..5 {
        let n = f64::from(ix);
        let (y, x) = (31.0 + n * 4.0, 44.0 + n * 4.0);
        let left = [[31.0, y], [34.0, y], [37.0, y + 3.0], [46.0, y + 3.0]];
        sketch.trail(&board, &left, (mid, 0.6));
        let top = [[x, 19.0], [x, 21.0], [x + 3.0, 24.0], [x + 3.0, 30.0]];
        sketch.trail(&board, &top, (mid, 0.62));
        let y = 34.0 + n * 3.0;
        let right = [[65.0, y], [71.0, y], [77.0, y - 6.0], [88.0, y - 6.0]];
        sketch.trail(&board, &right, (mid, 0.62));
        let x = 45.0 + n * 3.0;
        let bottom = [[x, 49.0], [x, 55.0], [x - 6.0, 61.0], [x - 6.0, 71.0]];
        sketch.trail(&board, &bottom, (mid, 0.62));
    }
    for ix in 0..12 {
        let pin = [12.0 + f64::from(ix) * 2.55, 3.8, 1.55, 2.5];
        sketch.rect(&board, pin, 0.16, (edge, 0.64), None);
    }
    // Small parts, by the corner of each field and how many it has across and down.
    const FIELDS: [(f64, f64, u8, u8); 9] = [
        (9.0, 14.0, 3, 3),
        (25.0, 15.0, 2, 3),
        (70.0, 13.0, 3, 3),
        (87.0, 9.0, 2, 2),
        (8.0, 34.0, 2, 3),
        (72.0, 48.0, 3, 2),
        (26.0, 55.0, 2, 3),
        (54.0, 57.0, 3, 2),
        (83.0, 58.0, 2, 2),
    ];
    let small = if graphite { edge } else { plate };
    for (x, y, across, down) in FIELDS {
        for col in 0..across {
            for row in 0..down {
                let at = [
                    x + 4.8 * f64::from(col),
                    y + 4.0 * f64::from(row),
                    3.05,
                    2.25,
                ];
                sketch.rect(&board, at, 0.21, (mid, 0.65), Some(small));
            }
        }
    }
    // Packages and connectors, from the back to the front. Memory is dark in graphite.
    const PACKAGES: [([f64; 5], bool); 10] = [
        ([48.0, 0.0, 26.0, 5.0, 4.0], false),
        ([38.0, 8.0, 24.0, 11.0, 3.1], true),
        ([84.0, 16.0, 10.0, 8.0, 4.0], false),
        ([18.0, 28.0, 13.0, 22.0, 3.5], true),
        ([92.0, 32.0, 12.0, 13.0, 5.5], false),
        ([0.0, 46.0, 14.0, 14.0, 3.3], false),
        ([14.0, 63.0, 10.0, 6.0, 3.0], false),
        ([72.0, 59.0, 9.0, 9.0, 3.0], false),
        ([32.0, 68.0, 10.0, 11.0, 5.0], false),
        ([48.0, 68.0, 10.0, 11.0, 5.0], false),
    ];
    let package = |[x, y, width, depth, height]: [f64; 5], fill| Slab {
        at: [x, y, 3.0],
        size: [width, depth, height],
        radius: 0.9,
        fill,
        line: 0.83,
    };
    for (at, memory) in PACKAGES {
        let fill = match (graphite, memory) {
            (true, true) => paints.inset,
            (true, false) => case,
            (false, _) => plate,
        };
        sketch.slab(package(at, fill));
    }
    let front = |x, z| camera.see(x, 79.0, z);
    let mouth = if graphite { paints.high } else { plate };
    for x in [33.5, 49.5] {
        sketch.rect(&front, [x, 4.1, 7.0, 2.2], 0.4, (edge, 0.78), Some(mouth));
    }
    let socket = if graphite { paints.inset } else { plate };
    sketch.slab(package([39.0, 26.0, 28.0, 26.0, 1.8], socket));
}

fn rig(sketch: &mut Sketch, part: Part, lift: f64) {
    let (camera, paints) = (sketch.camera, sketch.paints);
    let Paints {
        plate,
        edge,
        mid,
        case,
        ..
    } = paints;
    let deck = |x, y| camera.see(x, y, 4.0);
    if part == Part::Moving {
        let out = lift * 6.0;
        sketch.slab(Slab {
            at: [0.0, 60.0 + out, 0.0],
            size: [83.0, 29.0, 4.0],
            radius: 1.8,
            fill: plate,
            line: 1.0,
        });
        sketch.keys(&deck, [3.0, 63.0 + out, 57.0, 21.0], 10);
        sketch.keys(&deck, [64.0, 63.0 + out, 15.0, 21.0], 3);
        return;
    }
    sketch.slab(Slab {
        at: [6.0, 0.0, 0.0],
        size: [84.0, 53.0, 8.0],
        radius: 1.45,
        fill: case,
        line: 1.0,
    });
    sketch.slab(Slab {
        at: [0.0, 0.0, 8.0],
        size: [96.0, 54.0, 55.0],
        radius: 2.6,
        fill: case,
        line: 1.0,
    });
    let graphite = is_graphite(lift);
    let front = |x, z| camera.see(x, 54.0, z);
    sketch.rect(&front, [2.6, 10.5, 90.8, 50.0], 0.9, (mid, 0.8), None);
    sketch.rect(
        &front,
        [6.0, 14.0, 51.0, 42.0],
        0.9,
        (edge, 0.84),
        Some(plate),
    );
    let glass = [8.0, 16.0, 47.0, 38.0];
    sketch.rect(&front, glass, 1.55, (edge, 0.98), Some(paints.inset));
    let slot = if graphite { paints.high } else { edge };
    for ix in 0..8 {
        let z = 57.0 - f64::from(ix) * 3.0;
        sketch.line(&front, [60.0, z], [90.0, z], (slot, 0.73));
    }
    let drive = if graphite { paints.high } else { plate };
    sketch.rect(
        &front,
        [71.0, 22.0, 17.0, 1.9],
        0.6,
        (edge, 0.94),
        Some(drive),
    );
    sketch.rect(&front, [84.2, 20.8, 3.7, 4.0], 0.36, (edge, 0.77), None);
    sketch.rect(&front, [85.0, 13.9, 3.2, 3.4], 0.24, (mid, 0.7), None);
    let top = |x, y| camera.see(x, y, 63.0);
    for ix in 0..5 {
        let y = 11.0 + f64::from(ix) * 2.4;
        sketch.line(&top, [10.0, y], [84.0, y], (paints.low, 0.64));
    }
    let side = |y, z| camera.see(96.0, y, z);
    for ix in 0..6 {
        let z = 19.0 + f64::from(ix) * 2.6;
        sketch.line(&side, [9.0, z], [39.0, z], (mid, 0.68));
    }
    // The mouse on its cable, beside the keyboard.
    let cable = [
        camera.see(96.0, 32.0, 13.0),
        camera.see(102.0, 32.0, 5.0),
        camera.see(102.0, 58.0, 2.0),
        camera.see(94.0, 65.0, 2.0),
    ];
    sketch.path(cable.into(), (mid, 0.82));
    sketch.slab(Slab {
        at: [88.0, 65.0, 0.0],
        size: [12.0, 18.0, 4.0],
        radius: 2.3,
        fill: case,
        line: 1.0,
    });
    sketch.rect(&deck, [89.6, 67.0, 8.8, 6.0], 0.8, (edge, 0.69), None);
}

/// A drawing as a file, for the renderer that turns it into an image.
pub fn svg(kind: Kind, marks: &[Mark]) -> String {
    let (width, height) = sheet(kind);
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{} {} {width} {height}"><g stroke-linecap="round" stroke-linejoin="round">"#,
        width * -0.5,
        height * -0.5,
    );
    for mark in marks {
        // Writing to a string cannot fail.
        let _ = match &mark.shape {
            Shape::Open(points) | Shape::Closed(points) => {
                svg.push_str(r#"<path d=""#);
                for (ix, [x, y]) in points.iter().enumerate() {
                    let step = if ix == 0 { 'M' } else { 'L' };
                    let _ = write!(svg, "{step}{x:.2} {y:.2}");
                }
                if matches!(mark.shape, Shape::Closed(_)) {
                    svg.push('Z');
                }
                svg.write_char('"')
            }
            Shape::Dot([x, y], radius) => {
                write!(svg, r#"<circle cx="{x:.2}" cy="{y:.2}" r="{radius}""#)
            }
        };
        let _ = write!(svg, r#" fill="{}""#, mark.fill.unwrap_or("none"));
        if let Some((colour, width)) = mark.stroke {
            let _ = write!(svg, r#" stroke="{colour}" stroke-width="{width}""#);
        }
        if mark.dashed {
            svg.push_str(r#" stroke-dasharray="1 2""#);
        }
        svg.push_str("/>");
    }
    svg.push_str("</g></svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(marks: &[Mark]) -> Vec<Point> {
        marks
            .iter()
            .flat_map(|mark| match &mark.shape {
                Shape::Open(points) | Shape::Closed(points) => points.clone(),
                Shape::Dot(at, _) => vec![*at],
            })
            .collect()
    }

    #[test]
    fn every_part_stays_on_its_sheet_wherever_it_has_moved_to() {
        for kind in Kind::ALL {
            let (width, height) = sheet(kind);
            // A spring goes a little further than where it comes to rest.
            for lift in [0.0, 0.1, 0.5, 1.0, 1.015] {
                for part in [Part::Still, Part::Moving] {
                    for [x, y] in points(&draw(kind, part, false, lift)) {
                        assert!(
                            x.abs() < width * 0.5 - 1.0 && y.abs() < height * 0.5 - 1.0,
                            "{kind:?} {part:?} at {lift}: {x} {y}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn what_stands_still_is_the_same_all_the_way() {
        for kind in Kind::ALL {
            for (from, to) in [(0.0, 0.17), (0.19, 1.0)] {
                let at = |lift| svg(kind, &draw(kind, Part::Still, true, lift));
                assert_eq!(at(from), at(to), "{kind:?}");
                let at = |lift| svg(kind, &draw(kind, Part::Moving, true, lift));
                assert_ne!(at(from), at(to), "{kind:?} moves");
            }
        }
    }

    #[test]
    fn a_screen_leans_with_the_lid_and_the_rig_keeps_still() {
        let up = |kind, lift| screen(kind, lift).unwrap().up;
        assert_ne!(up(Kind::Laptop, 0.0), up(Kind::Laptop, 1.0));
        assert_eq!(up(Kind::Rig, 0.0), up(Kind::Rig, 1.0));
        assert!(screen(Kind::Server, 0.0).is_none());
    }

    /// Writes every drawing, to compare with the study they were ported from.
    #[test]
    #[ignore = "writes files to $DRAWINGS"]
    fn write_drawings() {
        let folder = std::path::PathBuf::from(std::env::var_os("DRAWINGS").expect("a folder"));
        for kind in Kind::ALL {
            for dark in [false, true] {
                for lift in [0.0, 0.1, 0.5, 1.0] {
                    let marks = draw(kind, Part::Whole, dark, lift);
                    let name = format!("{kind:?}-{dark}-{lift}.svg");
                    std::fs::write(folder.join(name), svg(kind, &marks)).expect("written");
                }
            }
        }
    }
}
