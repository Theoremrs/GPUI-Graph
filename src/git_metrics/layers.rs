//! Isolated GPUI Metal rendering layer benchmarks for §10 attribution:
//! - `background_dots`: exact `CanvasPalette` 1.5×1.5 rounded dot grid (small-quad path)
//! - `overview_markers`: §2 overview-density 9×9 markers at 18-unit lane pitch
//! - `wires`: reading-zoom 1.25-unit orthogonal & turn commit ancestry wires
//! - `text`: IBM Plex Sans commit subjects, SHAs, authors and diff stats
//! - `illustrated_nodes`: reading-zoom 56×56 nodes with real `crate::git_art::glyph` vectors
//!
//! Each layer runs on the real offscreen Metal renderer (`HeadlessAppContext`) with warmup
//! followed by measured frames that advance a camera offset each frame to force real redraws.

use std::sync::Arc;
use std::time::Instant;

use gpui_graph_canvas::CanvasPalette;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, ThemeMode, h_flex, v_flex};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, HeadlessAppContext, Hsla, IntoElement, ParentElement as _,
    PathBuilder, Pixels, Point, Render, Styled as _, Window, WindowBounds, WindowOptions, canvas,
    div, fill, point, px, size,
};
use serde_json::{Value, json};

use crate::app::bind_keys;
use crate::git_art;
use crate::look::{ThinIcons, set_theme};
use crate::settings;

use super::stats::GroupTiming;
use super::sys::CpuInstant;

const LAYER_WARMUP_FRAMES: usize = 20;
const LAYER_MEASURED_FRAMES: usize = 120;

const DOT_SPACING: f32 = 24.0;
const OVERVIEW_MARK: f32 = 9.0;
const OVERVIEW_PITCH: f32 = 18.0;
const WIRE_COUNT: usize = 96;
const TEXT_ROW_COUNT: usize = 42;
const ILLUSTRATED_NODE_COUNT: usize = 32;

const SAMPLE_GLYPHS: &[&str] = &[
    "terminal",
    "merge",
    "revert",
    "branch",
    "tag",
    "decision",
    "proposal",
    "review",
    "issue",
    "rust",
    "python",
    "selection",
    "clipboard",
    "reference",
    "configuration",
    "agent",
];

/// Which isolated §10 rendering layer a headless stage draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    BackgroundDots,
    OverviewMarkers,
    Wires,
    Text,
    IllustratedNodes,
}

impl LayerKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::BackgroundDots => "background_dots",
            Self::OverviewMarkers => "overview_markers",
            Self::Wires => "wires",
            Self::Text => "text",
            Self::IllustratedNodes => "illustrated_nodes",
        }
    }
}

struct LayerStage {
    kind: LayerKind,
    frame: usize,
}

impl Render for LayerStage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = CanvasPalette::of(cx);
        let frame = self.frame;
        let offset_x = ((frame % 24) as f32) * 1.5;
        let offset_y = (((frame / 2) % 16) as f32) * 1.0;

        match self.kind {
            LayerKind::BackgroundDots => div()
                .size_full()
                .bg(palette.surface)
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            paint_dot_grid(
                                bounds,
                                DOT_SPACING,
                                (offset_x % DOT_SPACING, offset_y % DOT_SPACING),
                                palette.dot,
                                window,
                            );
                        },
                    )
                    .size_full(),
                )
                .into_any_element(),

            LayerKind::OverviewMarkers => {
                let accent = cx.theme().primary;
                let border = palette.hairline;
                let ink = palette.ink;
                div()
                    .size_full()
                    .bg(palette.surface)
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), window, _| {
                                paint_overview_markers(
                                    bounds,
                                    (offset_x, offset_y),
                                    ink,
                                    accent,
                                    border,
                                    window,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element()
            }

            LayerKind::Wires => {
                let wire_color = palette.hairline;
                let active_color = cx.theme().primary;
                div()
                    .size_full()
                    .bg(palette.surface)
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), window, _| {
                                paint_wires(
                                    bounds,
                                    (offset_x, offset_y),
                                    wire_color,
                                    active_color,
                                    window,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element()
            }

            LayerKind::Text => {
                let mut list = v_flex()
                    .size_full()
                    .bg(palette.sheet)
                    .text_color(palette.ink)
                    .px_3()
                    .py_2()
                    .gap_1()
                    .overflow_hidden();
                for row in 0..TEXT_ROW_COUNT {
                    let idx = row + (frame % 12);
                    let oid = format!("{:07x}", 0x9bf75d5u32.wrapping_add(idx as u32 * 7919));
                    list = list.child(
                        h_flex()
                            .w_full()
                            .h(px(20.0))
                            .items_center()
                            .gap_2()
                            .text_size(px(12.0))
                            .child(div().w(px(64.0)).text_color(palette.ink_muted).child(oid))
                            .child(div().flex_1().truncate().font_medium().child(format!(
                                "git_ui: preserve loaded details on HEAD refresh #{idx}"
                            )))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.ink_muted)
                                    .child(format!(
                                        "agent-{:04} · +{} -{}",
                                        idx % 1000,
                                        (idx * 3) % 90,
                                        idx % 24
                                    )),
                            ),
                    );
                }
                list.into_any_element()
            }

            LayerKind::IllustratedNodes => {
                let viewport = window.viewport_size();
                let vw = f32::from(viewport.width).max(320.0);
                let cols = ((vw - 48.0) / 112.0).floor().max(1.0) as usize;
                let mut root = div()
                    .relative()
                    .size_full()
                    .bg(palette.surface)
                    .overflow_hidden();
                for i in 0..ILLUSTRATED_NODE_COUNT {
                    let col = i % cols;
                    let lane = i / cols;
                    let x = 24.0 + col as f32 * 112.0 - offset_x;
                    let y = 24.0 + lane as f32 * 152.0 - offset_y;
                    let glyph_key = SAMPLE_GLYPHS[(i + frame) % SAMPLE_GLYPHS.len()];
                    let selected = i == (frame % ILLUSTRATED_NODE_COUNT);
                    let border_color = if selected {
                        cx.theme().primary
                    } else {
                        palette.hairline
                    };
                    let glyph_color = if selected {
                        cx.theme().primary
                    } else {
                        palette.ink
                    };
                    root = root.child(
                        v_flex()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .w(px(96.0))
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(56.0))
                                    .h(px(56.0))
                                    .rounded(px(12.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .bg(palette.sheet)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(git_art::glyph(glyph_key, 38.0, glyph_color)),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(11.0))
                                    .text_color(palette.ink)
                                    .truncate()
                                    .child(format!("{glyph_key} #{i}")),
                            ),
                    );
                }
                root.into_any_element()
            }
        }
    }
}

fn paint_dot_grid(
    bounds: Bounds<Pixels>,
    spacing: f32,
    offset: (f32, f32),
    dot_color: Hsla,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let mut y = offset.1;
    while y < h {
        let mut x = offset.0;
        while x < w {
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                        size(px(1.5), px(1.5)),
                    ),
                    dot_color,
                )
                .corner_radii(px(0.75)),
            );
            x += spacing;
        }
        y += spacing;
    }
}

fn paint_overview_markers(
    bounds: Bounds<Pixels>,
    offset: (f32, f32),
    ink: Hsla,
    accent: Hsla,
    muted: Hsla,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let cols = ((w / OVERVIEW_PITCH).ceil() as usize).min(72);
    let lanes = ((h / OVERVIEW_PITCH).ceil() as usize).min(14);
    let shift_x = offset.0 % OVERVIEW_PITCH;
    let shift_y = offset.1 % OVERVIEW_PITCH;
    for lane in 0..lanes {
        let y = bounds.origin.y + px(16.0 + lane as f32 * OVERVIEW_PITCH - shift_y);
        for col in 0..cols {
            let x = bounds.origin.x + px(16.0 + col as f32 * OVERVIEW_PITCH - shift_x);
            let color = if lane == 2 && col == 12 {
                accent
            } else if (col + lane).is_multiple_of(5) {
                ink
            } else {
                muted
            };
            window.paint_quad(
                fill(
                    Bounds::new(point(x, y), size(px(OVERVIEW_MARK), px(OVERVIEW_MARK))),
                    color,
                )
                .corner_radii(px(3.0)),
            );
        }
    }
}

fn paint_wires(
    bounds: Bounds<Pixels>,
    offset: (f32, f32),
    wire_color: Hsla,
    active_color: Hsla,
    window: &mut Window,
) {
    let origin_x = f32::from(bounds.origin.x);
    let origin_y = f32::from(bounds.origin.y);
    for i in 0..WIRE_COUNT {
        let col = (i % 16) as f32;
        let lane = (i / 16) as f32;
        let x0 = origin_x + 28.0 + col * 84.0 - offset.0;
        let y0 = origin_y + 44.0 + lane * 118.0 - offset.1;
        let x1 = x0 + 84.0;
        let y1 = if i.is_multiple_of(3) { y0 + 118.0 } else { y0 };
        let mid_x = (x0 + x1) * 0.5;
        let mut builder = PathBuilder::stroke(px(1.25));
        builder.move_to(point(px(x0), px(y0)));
        if (y1 - y0).abs() > 0.5 {
            builder.line_to(point(px(mid_x), px(y0)));
            builder.line_to(point(px(mid_x), px(y1)));
        }
        builder.line_to(point(px(x1), px(y1)));
        if let Ok(path) = builder.build() {
            let color = if i % 19 == 0 {
                active_color
            } else {
                wire_color
            };
            window.paint_path(path, color);
        }
    }
}

/// Open an isolated headless Metal window for one layer and measure warmup + steady frames.
pub fn measure_layer(
    kind: LayerKind,
    viewport: (f32, f32),
    theme: ThemeMode,
) -> (GroupTiming, Value) {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(ThinIcons),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        settings::init(None, cx);
        set_theme(theme, None, cx);
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Point::default(),
            size(px(viewport.0), px(viewport.1)),
        ))),
        focus: true,
        show: false,
        ..Default::default()
    };
    let opening = cx.update(|cx| {
        gpui_kit::open_window(options, cx, move |_, cx| {
            cx.new(|_| LayerStage { kind, frame: 0 })
        })
    });
    let (window, stage) = cx
        .foreground_executor()
        .block_test(opening)
        .expect("open offscreen layer window");

    for step in 0..LAYER_WARMUP_FRAMES {
        cx.update_window(window, |_, window, cx| {
            stage.update(cx, |s, cx| {
                s.frame = step;
                cx.notify();
            });
            window.render_frame(cx);
        })
        .expect("layer warmup frame");
    }

    let mut wall_ms = Vec::with_capacity(LAYER_MEASURED_FRAMES);
    let mut thread_cpu_ms = Vec::with_capacity(LAYER_MEASURED_FRAMES);
    let mut process_cpu_ms = Vec::with_capacity(LAYER_MEASURED_FRAMES);

    for step in 0..LAYER_MEASURED_FRAMES {
        let frame_idx = LAYER_WARMUP_FRAMES + step;
        let t0 = Instant::now();
        let c0 = CpuInstant::now();
        cx.update_window(window, |_, window, cx| {
            stage.update(cx, |s, cx| {
                s.frame = frame_idx;
                cx.notify();
            });
            window.render_frame(cx);
        })
        .expect("layer measured frame");
        let c1 = CpuInstant::now();
        let dt = t0.elapsed();
        wall_ms.push(dt.as_secs_f64() * 1000.0);
        thread_cpu_ms.push(c1.thread_elapsed_since(c0).as_secs_f64() * 1000.0);
        process_cpu_ms.push(c1.process_elapsed_since(c0).as_secs_f64() * 1000.0);
    }

    let timing = GroupTiming::from_samples(&wall_ms, &thread_cpu_ms, &process_cpu_ms);
    let primitives = match kind {
        LayerKind::BackgroundDots => {
            let cols = (viewport.0 / DOT_SPACING).ceil() as usize;
            let rows = (viewport.1 / DOT_SPACING).ceil() as usize;
            json!({ "dot_spacing_px": DOT_SPACING, "estimated_dots": cols * rows })
        }
        LayerKind::OverviewMarkers => {
            let cols = ((viewport.0 / OVERVIEW_PITCH).ceil() as usize).min(72);
            let lanes = ((viewport.1 / OVERVIEW_PITCH).ceil() as usize).min(14);
            json!({ "marker_px": OVERVIEW_MARK, "pitch_px": OVERVIEW_PITCH, "markers": cols * lanes })
        }
        LayerKind::Wires => json!({ "wires": WIRE_COUNT, "stroke_px": 1.25 }),
        LayerKind::Text => json!({ "rows": TEXT_ROW_COUNT }),
        LayerKind::IllustratedNodes => {
            json!({ "nodes": ILLUSTRATED_NODE_COUNT, "node_px": 56.0, "glyph_px": 38.0 })
        }
    };
    let summary = json!({
        "mode": "isolated_layer",
        "warmup_frames": LAYER_WARMUP_FRAMES,
        "measured_frames": LAYER_MEASURED_FRAMES,
        "primitives": primitives,
        "timing": timing.to_json(),
    });
    (timing, summary)
}
