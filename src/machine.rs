//! A machine on the canvas: the device itself, with its name below.
//!
//! It is line work until it is pointed at or chosen. Then one part of it moves on a spring, and it
//! turns to graphite. Neither changes its size, its ports or its wires. The screens show the
//! machine's own CPU history. Nothing else in a drawing is a reading.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_graph::{CanvasPoint, CanvasRect, MeasuredNodeSize, PortKey, SemanticDetailLevel};
use gpui_graph_canvas::{CanvasPalette, HostNodeRenderArgs, NodeHandle};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Div, Global, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathBuilder, Pixels, Point, RenderImage, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, img, point,
    prelude::FluentBuilder as _, px, rems, rgb,
};

use crate::hardware::{self, Part, Screen};
use crate::host::{FleetHost, Subject};
use crate::look::strained;
use crate::telemetry::{self, Fit, Kind, Machine, Reading, Strain, ago, gb};

/// What a machine has to itself: room for its caption. The drawings are narrower, and centred.
pub const WIDTH: f32 = 190.0;
/// The name, and a line for what is wrong.
const CAPTION: f32 = 42.0;
/// Enough to point at, for the narrowest machine.
const LEAST_WIDTH: f32 = 126.0;
/// Wires go on for this much behind the case, so that no gap shows at its edge.
const UNDER_THE_CASE: f32 = 5.0;

/// The machine and the caption below it. The same online and offline, so a machine that drops out
/// moves nothing.
pub const fn size(kind: Kind) -> MeasuredNodeSize {
    MeasuredNodeSize {
        width: WIDTH,
        height: hardware::size(kind).height as f32 + headroom(kind) + CAPTION,
    }
}

/// How far the cover of the desktop and the display of the laptop rise above the case.
const fn headroom(kind: Kind) -> f32 {
    match kind {
        Kind::Desktop => 10.0,
        Kind::Laptop => 4.0,
        _ => 0.0,
    }
}

/// How far below the top of the card its wires arrive.
pub const fn port(kind: Kind) -> f32 {
    headroom(kind) + hardware::size(kind).height as f32 * 0.5
}

/// The top left corner that puts the middle of the machine at `middle`.
pub const fn around(kind: Kind, middle: CanvasPoint) -> CanvasPoint {
    CanvasPoint::new(middle.x - WIDTH * 0.5, middle.y - port(kind))
}

pub const fn middle(kind: Kind, at: CanvasPoint) -> CanvasPoint {
    CanvasPoint::new(at.x + WIDTH * 0.5, at.y + port(kind))
}

pub const fn space(kind: Kind, at: CanvasPoint) -> CanvasRect {
    let size = size(kind);
    CanvasRect::new(at.x, at.y, size.width, size.height)
}

/// How far the moving part of a machine is out, on a spring.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Lift {
    pub at: f32,
    speed: f32,
}

impl Lift {
    pub const DOWN: Self = Self {
        at: 0.0,
        speed: 0.0,
    };
    pub const UP: Self = Self {
        at: 1.0,
        speed: 0.0,
    };

    /// Where the spring has it `seconds` later, on its way to `to`.
    pub fn towards(self, to: Self, seconds: f32) -> Self {
        const STIFFNESS: f32 = 620.0;
        const DAMPING: f32 = 41.0;
        const STEP: f32 = 0.005;
        // Longer than it ever takes, or without motion.
        if seconds > 1.0 {
            return to;
        }
        let Self { mut at, mut speed } = self;
        let mut left = seconds;
        while left > 0.0 {
            let step = left.min(STEP);
            speed += (STIFFNESS * (to.at - at) - DAMPING * speed) * step;
            at += speed * step;
            left -= step;
        }
        if (to.at - at).abs() < 0.002 && speed.abs() < 0.085 {
            to
        } else {
            Self { at, speed }
        }
    }
}

/// One image of a machine, or of a part of it, that can be used again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Print {
    kind: Kind,
    part: Part,
    graphite: bool,
    dark: bool,
    /// Pixels to a canvas unit.
    detail: u8,
}

/// Rasterised drawings. A machine at rest is made once for each of three sizes, so a frame only
/// places images. A part on the move is made anew for every frame, and its last image let go.
#[derive(Default)]
struct Prints {
    kept: HashMap<Print, Arc<RenderImage>>,
    moving: HashMap<String, Arc<RenderImage>>,
}

impl Global for Prints {}

fn raster(kind: Kind, part: Part, dark: bool, lift: f64, detail: u8, cx: &App) -> Arc<RenderImage> {
    let drawing = hardware::svg(kind, &hardware::draw(kind, part, dark, lift));
    // The renderer doubles the size it is asked for.
    cx.svg_renderer()
        .render_single_frame(drawing.as_bytes(), f32::from(detail) * 0.5)
        .expect("a drawing is valid by construction")
}

/// A machine as one image while it is at rest, so that a faint one is faint all over. On the move,
/// what stands still and the part in front of it that does not.
fn images(
    machine: &Machine,
    lift: f32,
    detail: u8,
    window: &mut Window,
    cx: &mut App,
) -> Vec<Arc<RenderImage>> {
    let (kind, dark, lift) = (machine.kind, cx.theme().is_dark(), f64::from(lift));
    let kept = |part: Part, cx: &mut App| {
        let print = Print {
            kind,
            part,
            graphite: hardware::is_graphite(lift),
            dark,
            detail,
        };
        if let Some(image) = cx.default_global::<Prints>().kept.get(&print) {
            return image.clone();
        }
        let image = raster(kind, part, dark, lift, detail, cx);
        let prints = cx.default_global::<Prints>();
        prints.kept.insert(print, image.clone());
        image
    };
    let (images, last) = if lift == 0.0 || lift == 1.0 {
        let whole = kept(Part::Whole, cx);
        let last = cx.default_global::<Prints>().moving.remove(&machine.id);
        (vec![whole], last)
    } else {
        let still = kept(Part::Still, cx);
        let moving = raster(kind, Part::Moving, dark, lift, detail, cx);
        let prints = cx.default_global::<Prints>();
        let last = prints.moving.insert(machine.id.clone(), moving.clone());
        (vec![still, moving], last)
    };
    if let Some(last) = last {
        cx.drop_image(last, Some(window));
    }
    images
}

/// Let go of the images of machines that stopped moving where nobody saw it, or left.
pub fn forget_moved(is_moving: impl Fn(&str) -> bool, window: &mut Window, cx: &mut App) {
    let moving = &mut cx.default_global::<Prints>().moving;
    let done: Vec<_> = moving.extract_if(|id, _| !is_moving(id)).collect();
    for (_, image) in done {
        cx.drop_image(image, Some(window));
    }
}

/// Only the app's own tests look at this.
#[cfg(test)]
#[allow(dead_code)]
pub fn images_in_motion(cx: &App) -> usize {
    cx.try_global::<Prints>()
        .map_or(0, |prints| prints.moving.len())
}

/// The CPU history of the last 15 minutes, on the screen of the machine. Gaps stay gaps, and an
/// estimate is dashed.
fn trace(machine: &Machine, screen: Screen, line: Hsla, grid: Hsla) -> impl IntoElement + use<> {
    let history = machine.cpu_history.clone();
    let estimated = machine.cpu.is_some_and(|cpu| cpu.is_estimate());
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let unit = window.rem_size() / 16.0;
            let middle = bounds.center();
            let at = |across: f32, up: f32| -> Point<Pixels> {
                let along = |axis: usize| {
                    screen.origin[axis] as f32
                        + screen.across[axis] as f32 * across
                        + screen.up[axis] as f32 * up
                };
                point(middle.x + unit * along(0), middle.y + unit * along(1))
            };
            for up in [0.0, 0.5, 1.0] {
                let mut rule = PathBuilder::stroke(unit * 0.36);
                rule.move_to(at(0.0, up));
                rule.line_to(at(1.0, up));
                if let Ok(path) = rule.build() {
                    window.paint_path(path, grid);
                }
            }
            let step = 1.0 / (history.len().max(2) - 1) as f32;
            let mut path = PathBuilder::stroke(unit * 1.04);
            if estimated {
                path = path.dash_array(&[unit * 2.5, unit * 2.0]);
            }
            let mut joined = false;
            for (ix, value) in history.iter().enumerate() {
                if let Some(value) = value {
                    let to = at(step * ix as f32, value.clamp(0.0, 100.0) / 100.0);
                    if joined {
                        path.line_to(to);
                    } else {
                        path.move_to(to);
                    }
                }
                joined = value.is_some();
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, line);
            }
        },
    )
    .absolute()
    .size_full()
}

fn hex(colour: &str) -> Hsla {
    let value = u32::from_str_radix(colour.trim_start_matches('#'), 16);
    rgb(value.expect("the colours of machines are written as hex")).into()
}

/// What needs saying about a machine without opening it.
struct Note {
    text: String,
    icon: Option<IconName>,
    tint: Hsla,
    /// Whether the note is worth its colour, and not only its icon.
    urgent: bool,
}

impl FleetHost {
    fn note_on(&self, machine: &Machine, cx: &App) -> Option<Note> {
        let quiet = cx.theme().muted_foreground;
        let plain = |text: String| Note {
            text,
            icon: None,
            tint: quiet,
            urgent: false,
        };
        if let Some(preview) = self.preview() {
            let best = preview.machine.as_ref() == Some(&machine.id);
            let (text, icon, tint, urgent) = match telemetry::fit(machine, &preview.job) {
                Fit::Fits { left, .. } => (
                    if best {
                        format!("Best fit · {} GB left", gb(left))
                    } else {
                        format!("Fits · {} GB left", gb(left))
                    },
                    IconName::Check,
                    cx.theme().green,
                    best,
                ),
                Fit::No(why) if machine.is_online() => (why, IconName::X, strained(cx), true),
                Fit::No(why) => (why, IconName::X, quiet, false),
                Fit::CannotTell(why) => (
                    capitalized(&why),
                    IconName::CircleQuestionMark,
                    quiet,
                    false,
                ),
            };
            return Some(Note {
                text,
                icon: Some(icon),
                tint,
                urgent,
            });
        }
        if let Some(note) = self.open_queue(&machine.id).and_then(|queue| queue.note()) {
            return Some(plain(note.into()));
        }
        if let Some(why) = machine.absence() {
            return Some(plain(why));
        }
        let (text, icon) = match machine.strain()? {
            Strain::Memory => (
                format!("{} GB available", gb(machine.memory.available?.settled()?)),
                IconName::MemoryStick,
            ),
            Strain::Cpu => (
                format!("{:.0}% CPU", machine.cpu?.settled()?),
                IconName::Cpu,
            ),
        };
        Some(Note {
            text,
            icon: Some(icon),
            tint: strained(cx),
            urgent: true,
        })
    }

    pub fn machine_node(
        &self,
        machine: &Machine,
        args: &HostNodeRenderArgs<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let kind = machine.kind;
        let size = size(kind);
        let online = machine.is_online();
        let note = self.note_on(machine, cx);
        let label = match &note {
            Some(note) => format!("{}, {}", machine.name, note.text),
            None => format!("{}, {}", machine.name, machine.health().label()),
        };

        // Past its place a spring only swings a little.
        let lift = self.lift_of(&machine.id).at.clamp(0.0, 1.015);
        let detail = match args.zoom * window.scale_factor() {
            ..=1.0 => 1,
            ..=2.0 => 2,
            _ => 4,
        };
        let (width, height) = hardware::sheet(kind);
        let screen = hardware::screen(kind, f64::from(lift)).filter(|_| online);
        let (line, grid) =
            hardware::trace_colours(cx.theme().is_dark(), hardware::is_graphite(f64::from(lift)));
        let drawing = div()
            .absolute()
            .left(rems((WIDTH - width as f32) * 0.5 / 16.0))
            .top(rems((port(kind) - height as f32 * 0.5) / 16.0))
            .w(rems(width as f32 / 16.0))
            .h(rems(height as f32 / 16.0))
            // Its last readings are gone, and so is some of its ink.
            .when(!online, |drawing| drawing.opacity(0.62))
            .children(
                images(machine, lift, detail, window, cx)
                    .into_iter()
                    .map(|image| img(image).absolute().size_full()),
            )
            .children(screen.map(|screen| trace(machine, screen, hex(line), hex(grid))));

        let glow = self.glow_of(&machine.id, cx);
        let recedes = self.recedes(Subject::Machine(machine.id.clone()));
        let compact = args.detail_level == SemanticDetailLevel::CompactSummary;
        let (id, over) = (machine.id.clone(), machine.id.clone());
        let readings = SharedString::from(readings(machine));
        // Only a chosen machine is marked, so the keyboard can be found among lit up ones.
        let mark = args.is_selected.then_some(palette.active);
        // Beside a narrow machine nothing is there to point at.
        let reach = (width as f32).max(LEAST_WIDTH);
        let body = div()
            .id(SharedString::from(id))
            .aria_label(label)
            .relative()
            .w_full()
            .h(rems(size.height / 16.0))
            .when(recedes, |node| node.opacity(0.4))
            .child(
                div()
                    .id("reach")
                    .absolute()
                    .left(rems((WIDTH - reach) * 0.5 / 16.0))
                    .w(rems(reach / 16.0))
                    .h_full()
                    .on_hover(
                        cx.listener(move |host, inside, _, cx| host.point_at(&over, *inside, cx)),
                    )
                    .tooltip(move |window, cx| Tooltip::new(readings.clone()).build(window, cx)),
            )
            .child(drawing)
            .child(end_of_wires(args.node, PortKey::Contents, kind))
            .child(end_of_wires(args.node, PortKey::Provider, kind))
            .child(caption(machine, note, glow, mark, compact, &palette))
            .test_support();
        args.node.drag_area(body)
    }
}

/// Where the wires of one side go in behind the case.
fn end_of_wires(node: &NodeHandle, key: PortKey, kind: Kind) -> Div {
    const REACH: f32 = 4.0;
    let middle = WIDTH * 0.5;
    let size = hardware::size(kind);
    let from = if key.is_incoming() {
        middle + size.entry as f32 + UNDER_THE_CASE
    } else {
        middle + size.exit as f32 - UNDER_THE_CASE - REACH
    };
    div()
        .absolute()
        .left(rems(from / 16.0))
        .top(rems((port(kind) - REACH * 0.5) / 16.0))
        .size(rems(REACH / 16.0))
        .child(node.socket_anchor(key))
}

fn caption(
    machine: &Machine,
    note: Option<Note>,
    glow: Option<Hsla>,
    mark: Option<Hsla>,
    compact: bool,
    palette: &CanvasPalette,
) -> Div {
    // Far away the caption uses all the room that is kept for it.
    let (name_size, name_line, note_size, note_line) = if compact {
        (1.3125, 1.4375, 0.875, 1.0625)
    } else {
        (0.9375, 1.25, 0.75, 0.9375)
    };
    let line = div().h(rems(2.25 / 16.0)).flex_shrink_0();
    let line = match mark {
        Some(colour) => line
            .id(SharedString::from(format!("fleet-mark-{}", machine.id)))
            .w(rems(22.0 / 16.0))
            // It shows where the keyboard is, also from far away.
            .min_w(px(10.0))
            .min_h(px(2.0))
            .bg(colour)
            .test_support()
            .into_any_element(),
        None => line.into_any_element(),
    };
    v_flex()
        .absolute()
        .left_0()
        .bottom_0()
        .w_full()
        .h(rems(CAPTION / 16.0))
        .pt(rems(if compact { 0.0 } else { 4.0 / 16.0 }))
        .items_center()
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(rems(name_size))
                .line_height(rems(name_line))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(match glow {
                    Some(glow) => palette.ink.blend(glow.opacity(0.7)),
                    None if machine.is_online() => palette.ink,
                    None => palette.ink_muted,
                })
                .child(machine.name.clone()),
        )
        .child(line)
        .children(note.map(|note| {
            h_flex()
                .id(SharedString::from(format!("fleet-note-{}", machine.id)))
                .max_w_full()
                .gap(rems(0.25))
                .text_size(rems(note_size))
                .line_height(rems(note_line))
                .text_color(if note.urgent {
                    palette.ink.blend(note.tint.opacity(0.7))
                } else {
                    palette.ink_muted
                })
                .children(note.icon.map(|icon| {
                    Icon::new(icon)
                        .size(rems(note_size))
                        .flex_shrink_0()
                        .text_color(note.tint)
                }))
                .child(div().min_w_0().truncate().child(note.text))
                .test_support()
        }))
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// What a card would say, for a pointer that rests on the drawing.
fn readings(machine: &Machine) -> String {
    let age = |reading: Reading<f32>| {
        if reading.is_fresh() {
            String::new()
        } else {
            format!(", {}", ago(reading.age_s))
        }
    };
    let mut parts = vec![if machine.system.is_empty() {
        machine.name.clone()
    } else {
        format!("{} · {}", machine.name, machine.system)
    }];
    if let Some(why) = machine.absence() {
        parts.push(why);
        return parts.join("\n");
    }
    parts.push(match machine.cpu {
        Some(cpu) if cpu.is_estimate() => {
            let share = format!("CPU ~{:.0}%, estimated from load", cpu.value);
            share + &age(cpu)
        }
        Some(cpu) => format!(
            "CPU {:.0}% of {} cores{}",
            cpu.value,
            machine.cores,
            age(cpu)
        ),
        None => "CPU not reported".into(),
    });
    parts.push(match machine.memory.available {
        Some(memory) => format!(
            "Memory {}{} of {} GB available{}",
            if memory.is_estimate() { "~" } else { "" },
            gb(memory.value),
            gb(machine.memory.total),
            age(memory)
        ),
        None => "Memory not reported".into(),
    });
    parts.push(match machine.disk_free {
        Some(disk) => format!("Disk {} GB free{}", gb(disk.value), age(disk)),
        None => "Disk not reported".into(),
    });
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spring_arrives_and_stops() {
        let mut lift = Lift::DOWN;
        let mut furthest = 0.0_f32;
        for _ in 0..30 {
            lift = lift.towards(Lift::UP, 1.0 / 60.0);
            furthest = furthest.max(lift.at);
        }
        assert_eq!(lift, Lift::UP, "within half a second");
        assert!(furthest < 1.05, "{furthest}");
        assert_eq!(lift.towards(Lift::DOWN, f32::MAX), Lift::DOWN, "at once");
        assert_eq!(Lift::DOWN.towards(Lift::DOWN, 0.1), Lift::DOWN);
    }

    #[test]
    fn every_machine_fits_its_column_and_its_wires_go_in_behind_it() {
        for kind in Kind::ALL {
            let size = hardware::size(kind);
            assert!(size.width as f32 <= WIDTH);
            assert!(size.entry >= size.width * -0.5 - 0.01 && size.exit <= size.width * 0.5 + 0.01);
            assert!(size.exit - size.entry > f64::from(UNDER_THE_CASE) * 2.0);
        }
    }
}
