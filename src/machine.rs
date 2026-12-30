//! A machine on the canvas: a drawing of the device, with its name below.
//!
//! Drawings are line work until a machine is pointed at or chosen, when a graphite finish fades in.
//! Both finishes share one outline, so neither changes a size, a port or a wire. The screens show
//! the machine's own CPU history. Nothing else in a drawing is a reading.
//!
//! Lengths are canvas units, measured from the middle of the line between the two jacks.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_graph::{CanvasPoint, CanvasRect, MeasuredNodeSize, PortKey, SemanticDetailLevel};
use gpui_graph_canvas::{CanvasPalette, HostNodeRenderArgs, NodeHandle};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Div, Global, Hsla, ImageSource, InteractiveElement as _, IntoElement,
    ParentElement as _, PathBuilder, RenderImage, SharedString, StatefulInteractiveElement as _,
    Styled as _, canvas, div, img, point, prelude::FluentBuilder as _, rems, rgb,
};

use crate::host::FleetHost;
use crate::look::strained;
use crate::telemetry::{self, Fit, Kind, Machine, Strain, ago, gb};

/// The column machines stand in. Narrower devices are centred in it.
pub const COLUMN_WIDTH: f32 = 188.0;
/// Every drawing is on a sheet of this size, with its jacks level with [`SHEET_PORT`].
const SHEET: (f32, f32) = (244.0, 164.0);
const SHEET_PORT: f32 = 80.0;
const JACK: (f32, f32) = (11.0, 8.0);
/// The name, and a line for what is wrong.
const CAPTION: f32 = 42.0;
/// Names are longer than some devices are wide.
const CAPTION_WIDTH: f32 = 208.0;

const FADE_IN_S: f32 = 0.11;
const FADE_OUT_S: f32 = 0.15;

struct Device {
    line: &'static str,
    graphite: &'static str,
    /// From the middle to the side a jack is on.
    half: f32,
    above: f32,
    below: f32,
    /// Where the CPU history goes, on devices with a screen: left, top, width and height.
    screen: Option<(f32, f32, f32, f32)>,
}

macro_rules! drawing {
    ($name:literal) => {
        include_str!(concat!("../assets/machines/", $name, ".svg"))
    };
}

const fn device(kind: Kind) -> Device {
    match kind {
        Kind::Laptop => Device {
            line: drawing!("laptop-line"),
            graphite: drawing!("laptop-graphite"),
            half: 81.0,
            above: 54.0,
            below: 61.0,
            screen: Some((-27.0, -32.0, 95.0, 39.0)),
        },
        Kind::Desktop => Device {
            line: drawing!("desktop-line"),
            graphite: drawing!("desktop-graphite"),
            half: 80.0,
            above: 19.0,
            below: 23.0,
            screen: None,
        },
        Kind::Server => Device {
            line: drawing!("server-line"),
            graphite: drawing!("server-graphite"),
            half: 42.12,
            above: 78.0,
            below: 77.0,
            screen: None,
        },
        Kind::Runner => Device {
            line: drawing!("runner-line"),
            graphite: drawing!("runner-graphite"),
            half: 82.0,
            above: 63.0,
            below: 64.0,
            screen: None,
        },
        Kind::Rig => Device {
            line: drawing!("rig-line"),
            graphite: drawing!("rig-graphite"),
            half: 83.0,
            above: 50.0,
            below: 78.0,
            screen: Some((-62.0, -24.0, 65.0, 37.0)),
        },
    }
}

/// From the tip of one jack to the tip of the other, and from the top of the device to below its
/// caption. The same online and offline, so a machine that drops out moves nothing.
pub const fn size(kind: Kind) -> MeasuredNodeSize {
    let device = device(kind);
    MeasuredNodeSize {
        width: (device.half + JACK.0) * 2.0,
        height: device.above + device.below + CAPTION,
    }
}

/// How far below the top of the card its wires arrive.
pub const fn port(kind: Kind) -> f32 {
    device(kind).above
}

/// The top left corner that puts the jacks on either side of `middle`.
pub const fn around(kind: Kind, middle: CanvasPoint) -> CanvasPoint {
    CanvasPoint::new(middle.x - size(kind).width * 0.5, middle.y - port(kind))
}

pub const fn middle(kind: Kind, at: CanvasPoint) -> CanvasPoint {
    CanvasPoint::new(at.x + size(kind).width * 0.5, at.y + port(kind))
}

pub const fn space(kind: Kind, at: CanvasPoint) -> CanvasRect {
    let size = size(kind);
    CanvasRect::new(at.x, at.y, size.width, size.height)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Finish {
    Line,
    Graphite,
}

/// Colours of the drawings on a dark canvas. The files hold the ones for a light canvas.
const LINE_AT_NIGHT: [(&str, &str); 16] = [
    ("#212728", "#c9cfcb"),
    ("#212729", "#c9cfcb"),
    ("#3b4141", "#a9b1ad"),
    ("#525b58", "#9aa39f"),
    ("#596161", "#7f8985"),
    ("#abb2af", "#59615e"),
    ("#9ca5a1", "#59645f"),
    ("#93a09a", "#66716c"),
    ("#c5cbc6", "#363c3a"),
    ("#e2e5e2", "#2a2f2d"),
    ("#e3e7e3", "#262b29"),
    ("#fdfdfb", "#141716"),
    ("#fdfefb", "#141716"),
    ("#f8faf7", "#101312"),
    ("#f7f8f6", "#101312"),
    (LAMP, "#7f8985"),
];
/// Graphite needs only its outermost edges lifted off a dark canvas.
const GRAPHITE_AT_NIGHT: [(&str, &str); 2] = [("#212729", "#7f8985"), (LAMP, "#7f8985")];
/// The status light, in every file.
const LAMP: &str = "#ff6600";
const LAMP_STRAINED: &str = "#dd6f29";

fn coloured(drawing: &str, finish: Finish, dark: bool, alert: bool) -> String {
    let mut drawing = drawing.to_owned();
    if alert {
        drawing = drawing.replace(LAMP, LAMP_STRAINED);
    }
    let colours: &[(&str, &str)] = match (finish, dark) {
        (_, false) => &[(LAMP, "#596161")],
        (Finish::Line, true) => &LINE_AT_NIGHT,
        (Finish::Graphite, true) => &GRAPHITE_AT_NIGHT,
    };
    for (from, to) in colours {
        drawing = drawing.replace(from, to);
    }
    drawing
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Picture {
    Device(Kind, Finish),
    Jack { left: bool, connected: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Print {
    picture: Picture,
    dark: bool,
    alert: bool,
    /// Pixels to a canvas unit.
    detail: u8,
}

/// Rasterised drawings. Each is made once for every power of two in size, so a frame only places
/// images, and shrinks them by less than half.
#[derive(Default)]
struct Prints(HashMap<Print, Arc<RenderImage>>);

impl Global for Prints {}

impl Print {
    fn new(picture: Picture, alert: bool, scale: f32, cx: &App) -> Self {
        Self {
            picture,
            dark: cx.theme().is_dark(),
            alert,
            detail: match scale {
                ..=1.0 => 1,
                ..=2.0 => 2,
                _ => 4,
            },
        }
    }

    fn drawing(self) -> String {
        match self.picture {
            Picture::Device(kind, finish) => {
                let device = device(kind);
                let drawing = match finish {
                    Finish::Line => device.line,
                    Finish::Graphite => device.graphite,
                };
                coloured(drawing, finish, self.dark, self.alert)
            }
            Picture::Jack { left, connected } => {
                let drawing = if connected {
                    drawing!("jack")
                } else {
                    drawing!("jack-free")
                };
                let drawing = coloured(drawing, Finish::Line, self.dark, false);
                if left {
                    drawing
                        .replace("translate(0 4)", "translate(11 4)")
                        .replace("scale(1 1)", "scale(-1 1)")
                } else {
                    drawing
                }
            }
        }
    }

    fn image(self, cx: &mut App) -> ImageSource {
        if let Some(image) = cx.default_global::<Prints>().0.get(&self) {
            return image.clone().into();
        }
        // The renderer doubles the size it is asked for.
        let image = cx
            .svg_renderer()
            .render_single_frame(self.drawing().as_bytes(), f32::from(self.detail) * 0.5)
            .expect("the drawings of machines are part of the program");
        cx.default_global::<Prints>().0.insert(self, image.clone());
        image.into()
    }
}

/// The CPU history of the last 15 minutes. Gaps stay gaps, and an estimate is dashed.
fn trace(history: &[Option<f32>], estimated: bool, ink: Hsla) -> impl IntoElement + use<> {
    let history = history.to_vec();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let unit = window.rem_size() / 16.0;
            let step = bounds.size.width / (history.len().max(2) - 1) as f32;
            let at = |ix: usize, value: f32| {
                let drop = 1.0 - value.clamp(0.0, 100.0) / 100.0;
                point(
                    bounds.left() + step * ix as f32,
                    bounds.top() + bounds.size.height * drop,
                )
            };
            let mut line = PathBuilder::stroke(unit * 1.42);
            if estimated {
                line = line.dash_array(&[unit * 3.0, unit * 2.5]);
            }
            let mut joined = false;
            for (ix, value) in history.iter().enumerate() {
                match value {
                    Some(value) if joined => line.line_to(at(ix, *value)),
                    Some(value) => line.move_to(at(ix, *value)),
                    None => {}
                }
                joined = value.is_some();
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, ink);
            }
        },
    )
    .size_full()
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
            let (text, icon, tint) = match telemetry::fit(machine, &preview.job) {
                Fit::Fits { left, .. } => (
                    if best {
                        format!("Best fit · {} GB left", gb(left))
                    } else {
                        format!("Fits · {} GB left", gb(left))
                    },
                    IconName::Check,
                    cx.theme().green,
                ),
                Fit::No(why) => (why, IconName::X, strained(cx)),
                Fit::CannotTell(why) => (capitalized(&why), IconName::CircleQuestionMark, quiet),
            };
            return Some(Note {
                text,
                icon: Some(icon),
                tint,
                urgent: false,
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
        pixels: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let kind = machine.kind;
        let device = device(kind);
        let size = size(kind);
        let online = machine.is_online();
        let alert = machine.health().is_strained();
        let scale = args.zoom * pixels;
        let fill = self.fill_of(&machine.id);
        let note = self.note_on(machine, cx);
        let label = match &note {
            Some(note) => format!("{}, {}", machine.name, note.text),
            None => format!("{}, {}", machine.name, machine.health().label()),
        };

        let finish = |finish: Finish, cx: &mut App| {
            let picture = Print::new(Picture::Device(kind, finish), alert, scale, cx);
            let ink = match finish {
                Finish::Graphite => rgb(0xf7f9f7),
                Finish::Line if picture.dark => rgb(0xc9cfcb),
                Finish::Line => rgb(0x212728),
            };
            div()
                .absolute()
                .left(rems((size.width - SHEET.0) * 0.5 / 16.0))
                .top(rems((device.above - SHEET_PORT) / 16.0))
                .w(rems(SHEET.0 / 16.0))
                .h(rems(SHEET.1 / 16.0))
                .child(img(picture.image(cx)).size_full())
                .children(
                    device
                        .screen
                        .filter(|_| online)
                        .map(|(left, top, width, height)| {
                            let estimated = machine.cpu.is_some_and(|cpu| cpu.is_estimate());
                            div()
                                .absolute()
                                .left(rems((SHEET.0 * 0.5 + left) / 16.0))
                                .top(rems((SHEET_PORT + top) / 16.0))
                                .w(rems(width / 16.0))
                                .h(rems(height / 16.0))
                                .child(trace(&machine.cpu_history, estimated, ink.into()))
                        }),
                )
        };
        let line = finish(Finish::Line, cx);
        let graphite = (fill > 0.0).then(|| finish(Finish::Graphite, cx).opacity(fill));
        let drawing = div()
            .absolute()
            .inset_0()
            // Its last readings are gone, and so is most of its ink.
            .when(!online, |drawing| drawing.opacity(0.45))
            .child(line)
            .children(graphite)
            .child(jack(args.node, PortKey::Contents, kind, scale, cx))
            .child(jack(args.node, PortKey::Provider, kind, scale, cx));

        let glow = self.glow_of(&machine.id, cx);
        let chosen = args.is_selected || glow.is_some();
        let accent = glow.unwrap_or(palette.active);
        let recedes = self.recedes(crate::host::Subject::Machine(machine.id.clone()));
        let compact = args.detail_level == SemanticDetailLevel::CompactSummary;
        let (id, over) = (machine.id.clone(), machine.id.clone());
        let readings = SharedString::from(readings(machine));
        let body = div()
            .id(SharedString::from(id))
            .aria_label(label)
            .relative()
            .w_full()
            .h(rems(size.height / 16.0))
            .when(recedes, |node| node.opacity(0.4))
            .on_hover(cx.listener(move |host, inside, _, cx| host.point_at(&over, *inside, cx)))
            .tooltip(move |window, cx| Tooltip::new(readings.clone()).build(window, cx))
            .child(drawing)
            .child(caption(
                machine,
                note,
                chosen.then_some(accent),
                compact,
                &palette,
            ))
            .test_support();
        args.node.drag_area(body)
    }
}

fn caption(
    machine: &Machine,
    note: Option<Note>,
    accent: Option<Hsla>,
    compact: bool,
    palette: &CanvasPalette,
) -> Div {
    let size = size(machine.kind);
    // Far away the caption uses all the room that is kept for it.
    let (name_size, name_line, note_size, note_line) = if compact {
        (1.3125, 1.5, 1.0, 1.125)
    } else {
        (0.90625, 1.25, 0.6875, 0.9375)
    };
    let mark = div()
        .w(rems(22.0 / 16.0))
        .h(rems(2.25 / 16.0))
        .flex_shrink_0()
        .when_some(accent, |mark, accent| mark.bg(accent));
    v_flex()
        .absolute()
        .left(rems((size.width - CAPTION_WIDTH) * 0.5 / 16.0))
        .bottom_0()
        .w(rems(CAPTION_WIDTH / 16.0))
        .h(rems(CAPTION / 16.0))
        .pt(rems(if compact { 0.0 } else { 4.0 / 16.0 }))
        .items_center()
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(rems(name_size))
                .line_height(rems(name_line))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(match accent {
                    Some(accent) => palette.ink.blend(accent.opacity(0.7)),
                    None if machine.is_online() => palette.ink,
                    None => palette.ink_muted,
                })
                .child(machine.name.clone()),
        )
        .when(!compact, |caption| caption.child(mark))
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

/// A connector on the side of the device. Its tip is where wires arrive.
fn jack(node: &NodeHandle, key: PortKey, kind: Kind, scale: f32, cx: &mut App) -> Div {
    let left = key.is_incoming();
    let picture = Picture::Jack {
        left,
        connected: node.is_connected(&key),
    };
    let image = Print::new(picture, false, scale, cx).image(cx);
    div()
        .absolute()
        .top(rems((port(kind) - JACK.1 * 0.5) / 16.0))
        .w(rems(JACK.0 / 16.0))
        .h(rems(JACK.1 / 16.0))
        .map(|jack| if left { jack.left_0() } else { jack.right_0() })
        .child(img(image).size_full())
        .child(node.socket_anchor(key))
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// What a card would say, for a pointer that rests on the drawing.
fn readings(machine: &Machine) -> String {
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
        Some(cpu) if cpu.is_estimate() => format!("CPU ~{:.0}%, estimated from load", cpu.value),
        Some(cpu) => format!("CPU {:.0}% of {} cores", cpu.value, machine.cores),
        None => "CPU not reported".into(),
    });
    parts.push(match machine.memory.available {
        Some(memory) => format!(
            "Memory {} of {} GB available",
            gb(memory.value),
            gb(machine.memory.total)
        ),
        None => "Memory not reported".into(),
    });
    parts.push(match machine.disk_free {
        Some(disk) if disk.is_fresh() => format!("Disk {} GB free", gb(disk.value)),
        Some(disk) => format!("Disk {} GB free, {}", gb(disk.value), ago(disk.age_s)),
        None => "Disk not reported".into(),
    });
    parts.join("\n")
}

/// How far the graphite of one machine has come in, on its way to `to`.
pub fn fade(now: f32, to: f32, seconds: f32) -> f32 {
    if to > now {
        (now + seconds / FADE_IN_S).min(to)
    } else {
        (now - seconds / FADE_OUT_S).max(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [Kind; 5] = [
        Kind::Laptop,
        Kind::Desktop,
        Kind::Server,
        Kind::Runner,
        Kind::Rig,
    ];

    #[test]
    fn drawings_have_a_colour_for_every_canvas_and_fit_their_sheet() {
        for kind in KINDS {
            let device = device(kind);
            // A laptop has no light to show it with.
            let lamp = kind != Kind::Laptop;
            assert!(device.above <= SHEET_PORT && device.below <= SHEET.1 - SHEET_PORT);
            assert!(size(kind).width <= COLUMN_WIDTH);
            for (drawing, finish) in [
                (device.line, Finish::Line),
                (device.graphite, Finish::Graphite),
            ] {
                // Labels are drawn by Fleet, which knows what is true of this machine.
                assert!(!drawing.contains("<text"));
                for (dark, alert) in [(false, false), (false, true), (true, false), (true, true)] {
                    let coloured = coloured(drawing, finish, dark, alert);
                    assert!(!coloured.contains(LAMP), "no placeholder is left");
                    assert_eq!(coloured.contains(LAMP_STRAINED), alert && lamp);
                }
            }
            // Line work turns over completely, or a light patch would show on a dark canvas.
            let night = coloured(device.line, Finish::Line, true, false);
            for (day, _) in LINE_AT_NIGHT {
                assert!(!night.contains(day), "{kind:?} still has {day}");
            }
        }
    }

    #[test]
    fn a_fade_arrives_and_stops() {
        let mut fill = 0.0;
        for _ in 0..4 {
            fill = fade(fill, 1.0, 1.0 / 30.0);
        }
        assert_eq!(fill, 1.0);
        assert_eq!(fade(fill, 0.0, 1.0), 0.0);
        assert_eq!(fade(0.0, 0.0, 1.0), 0.0);
    }
}
