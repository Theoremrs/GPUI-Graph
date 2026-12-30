//! Persistent corner minimap: scaled live geometry, expansion, and optional active-work controls.

use std::collections::BTreeMap;

use gpui_graph::{
    CanvasPoint, CanvasRecord, CanvasRect, PlacementId, PortSide, ResolvedCanvasLayout,
    RoutingMetrics, WireEnd, WireSegment, route_through, route_wire,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Bounds, ContentMask, Context, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, PathBuilder, SharedString, StatefulInteractiveElement as _,
    Styled as _, canvas, div, point, prelude::FluentBuilder as _, px, quad, size,
};

use crate::canvas_view::{GraphCanvasView, MinimapStyle};
use crate::host::{ActiveWorkSummary, GraphCanvasHost};
use crate::sheet::{CanvasPalette, NodeTone};
use crate::wires::EdgeEmphasis;

struct MiniNode {
    rect: CanvasRect,
    fill: Hsla,
    border: Hsla,
}

struct MiniWire {
    segments: Vec<WireSegment>,
    start: CanvasPoint,
    color: Hsla,
    width: f32,
    dashed: bool,
}

impl<H: GraphCanvasHost> GraphCanvasView<H> {
    fn minimap_nodes(&self, layout: &ResolvedCanvasLayout, cx: &Context<Self>) -> Vec<MiniNode> {
        let palette = CanvasPalette::of(cx);
        let host = self.host.read(cx);
        layout
            .minimap_nodes
            .iter()
            .map(|node| {
                let tone = match host.placement_tone(&node.placement_id, cx) {
                    NodeTone::Neutral if node.is_active => NodeTone::Active,
                    tone => tone,
                };
                let accent = host
                    .placement_accent(&node.placement_id, cx)
                    .unwrap_or_else(|| tone.accent(&palette));
                let (fill, border) = match tone {
                    NodeTone::Neutral => (palette.sheet, accent.opacity(accent.a * 0.8)),
                    NodeTone::Unavailable => (palette.surface, accent.opacity(0.4)),
                    NodeTone::Active | NodeTone::Stale => (
                        palette.sheet.blend(accent.opacity(0.18)),
                        accent.opacity(0.9),
                    ),
                };
                MiniNode {
                    rect: node.rect,
                    fill,
                    border,
                }
            })
            .collect()
    }

    fn minimap_wires(
        &self,
        canvas: &CanvasRecord,
        layout: &ResolvedCanvasLayout,
        cx: &Context<Self>,
    ) -> Vec<MiniWire> {
        let rects: BTreeMap<&PlacementId, CanvasRect> = layout
            .minimap_nodes
            .iter()
            .map(|node| (&node.placement_id, node.rect))
            .collect();
        let owner = self.host.read(cx).owner(cx);
        let mut drawn: Vec<(EdgeEmphasis, MiniWire)> = self
            .resolve_connections(canvas, cx)
            .into_iter()
            .filter_map(|(connection, ends)| {
                let (from, to) = ends.ok()?;
                let a = rects.get(&from.placement_id)?;
                let b = rects.get(&to.placement_id)?;
                let (style, decoration) = self.edge_presenters.resolve(connection, owner, cx);
                let corners = self.edge_presenters.corners(connection, owner, cx);
                let route = if corners.is_empty() {
                    route_wire(
                        WireEnd {
                            point: CanvasPoint::new(a.right(), a.center().y),
                            side: PortSide::Right,
                        },
                        WireEnd {
                            point: CanvasPoint::new(b.x, b.center().y),
                            side: PortSide::Left,
                        },
                        &[],
                        &[],
                        decoration.routing,
                        RoutingMetrics {
                            clearance: 3.0,
                            ..RoutingMetrics::default()
                        },
                    )
                } else {
                    let through: Vec<_> = corners
                        .into_iter()
                        .map(|corner| layout.minimap_transform.canvas_to_screen(corner))
                        .collect();
                    route_through(
                        CanvasPoint::new(a.right(), a.center().y),
                        &through,
                        CanvasPoint::new(b.x, b.center().y),
                        RoutingMetrics::default().scaled(layout.minimap_transform.zoom),
                    )
                };
                let strong = decoration.emphasis == EdgeEmphasis::Active;
                Some((
                    decoration.emphasis,
                    MiniWire {
                        start: route.start,
                        segments: route.segments,
                        color: style.stroke_color,
                        width: if strong { 1.75 } else { 1.0 },
                        dashed: style.dashed,
                    },
                ))
            })
            .collect();
        drawn.sort_by_key(|(emphasis, _)| *emphasis);
        drawn.into_iter().map(|(_, wire)| wire).collect()
    }

    pub(crate) fn render_corner_minimap(
        &self,
        canvas_rec: Option<&CanvasRecord>,
        layout: Option<&ResolvedCanvasLayout>,
        active_works: &[ActiveWorkSummary],
        collapsed_mode: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let quiet = self.chrome.minimap_style == MinimapStyle::Quiet;
        let width = self.profile.minimap_width_px;
        let height = self.profile.minimap_height_px;
        let nodes = layout
            .map(|l| self.minimap_nodes(l, cx))
            .unwrap_or_default();
        let wires = canvas_rec
            .zip(layout)
            .map(|(canvas, layout)| self.minimap_wires(canvas, layout, cx))
            .unwrap_or_default();
        // While collapsed there is no visible region to outline.
        let view_box = layout
            .filter(|_| !(collapsed_mode && quiet))
            .map(|l| l.minimap_viewport_rect);
        let view_color = palette.ink.opacity(0.45);
        let host_expand = self.host.clone();

        let radar = div()
            .id("gwb-corner-minimap-radar")
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .rounded(cx.theme().radius)
            .bg(palette.surface)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            paint_radar(bounds, &wires, &nodes, view_box, view_color, window);
                        });
                    },
                )
                .size_full(),
            )
            .test_support();

        v_flex()
            .id("gwb-corner-minimap")
            .p_1p5()
            .gap_1()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(palette.hairline)
            .bg(palette.sheet)
            .shadow_md()
            .occlude()
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                cx.stop_propagation();
                if collapsed_mode && event.click_count >= 2 {
                    host_expand.update(cx, |host, cx| host.set_minimap_collapsed(false, cx));
                }
            })
            .when(!quiet, |map| {
                map.child(self.minimap_controls(collapsed_mode, cx))
            })
            .child(radar)
            .when(quiet && collapsed_mode, |map| {
                map.child(self.minimap_open_row(cx))
            })
            .when(!quiet, |map| {
                map.children(
                    active_works
                        .iter()
                        .take(2)
                        .map(|work| self.minimap_work_row(work, width, cx)),
                )
            })
            .test_support()
            .into_any_element()
    }

    /// The whole action a quiet collapsed minimap offers, with its keyboard equivalent.
    fn minimap_open_row(&self, cx: &Context<Self>) -> impl IntoElement + use<H> {
        let host = self.host.clone();
        let palette = CanvasPalette::of(cx);
        h_flex()
            .id("gwb-minimap-toggle-expand")
            .aria_label("Open graph")
            .w_full()
            .px_1()
            .gap_1p5()
            .text_xs()
            .rounded(cx.theme().radius)
            .hover(|row| row.bg(palette.surface))
            .on_click(move |_, _, cx| {
                host.update(cx, |host, cx| host.set_minimap_collapsed(false, cx));
            })
            .child(Icon::new(IconName::Maximize).xsmall())
            .child(div().flex_1().font_medium().child("Open graph"))
            .when_some(self.chrome.expand_shortcut.clone(), |row, keys| {
                row.child(div().text_color(palette.ink_muted).child(keys))
            })
            .test_support()
    }

    fn minimap_controls(
        &self,
        collapsed_mode: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<H> {
        let follow = self.follow_active_node;
        let view = cx.entity();
        let host = self.host.clone();
        h_flex()
            .w_full()
            .justify_between()
            .gap_1()
            .child(
                Button::new("gwb-minimap-follow-active")
                    .xsmall()
                    .ghost()
                    .toggled(follow)
                    .label(if follow { "Following" } else { "Follow" })
                    .on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.set_follow_active_node(!follow, cx));
                    }),
            )
            .child(
                Button::new("gwb-minimap-toggle-expand")
                    .xsmall()
                    .outline()
                    .label(if collapsed_mode { "Expand" } else { "Compact" })
                    .on_click(move |_, _, cx| {
                        host.update(cx, |host, cx| {
                            host.set_minimap_collapsed(!collapsed_mode, cx);
                        });
                    }),
            )
    }

    fn minimap_work_row(
        &self,
        work: &ActiveWorkSummary,
        width: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<H> {
        let (steer_id, stop_id) = (work.work_id.clone(), work.work_id.clone());
        let (host_steer, host_stop) = (self.host.clone(), self.host.clone());
        h_flex()
            .id(SharedString::from(format!(
                "gwb-minimap-work-{}",
                work.work_id
            )))
            .w(px(width))
            .px_1()
            .gap_0p5()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .truncate()
                    .child(format!("{} · {}", work.title, work.status_label)),
            )
            .child(
                Button::new(SharedString::from(format!(
                    "gwb-minimap-steer-{}",
                    work.work_id
                )))
                .xsmall()
                .ghost()
                .toggled(work.is_selected_target)
                .label(if work.is_selected_target {
                    "Target"
                } else {
                    "Steer"
                })
                .on_click(move |_, _, cx| {
                    host_steer.update(cx, |host, cx| host.select_active_work_target(&steer_id, cx));
                }),
            )
            .child(
                Button::new(SharedString::from(format!(
                    "gwb-minimap-stop-{}",
                    work.work_id
                )))
                .xsmall()
                .ghost()
                .label("Stop")
                .on_click(move |_, _, cx| {
                    host_stop.update(cx, |host, cx| host.stop_active_work(&stop_id, cx));
                }),
            )
            .test_support()
    }
}

fn paint_radar(
    bounds: Bounds<gpui_kit::Pixels>,
    wires: &[MiniWire],
    nodes: &[MiniNode],
    view_box: Option<CanvasRect>,
    view_color: Hsla,
    window: &mut gpui_kit::Window,
) {
    let at = |p: CanvasPoint| point(bounds.origin.x + px(p.x), bounds.origin.y + px(p.y));
    let outline = |rect: CanvasRect| {
        Bounds::new(
            at(CanvasPoint::new(rect.x, rect.y)),
            size(px(rect.width), px(rect.height)),
        )
    };
    for wire in wires {
        let mut path = PathBuilder::stroke(px(wire.width));
        if wire.dashed {
            path = path.dash_array(&[px(2.5), px(2.0)]);
        }
        path.move_to(at(wire.start));
        for segment in &wire.segments {
            match *segment {
                WireSegment::Line(to) => path.line_to(at(to)),
                WireSegment::Cubic { first, second, to } => {
                    path.cubic_bezier_to(at(to), at(first), at(second));
                }
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, wire.color);
        }
    }
    for node in nodes {
        window.paint_quad(quad(
            outline(node.rect),
            px(2.5),
            node.fill,
            px(1.0),
            node.border,
            gpui_kit::BorderStyle::Solid,
        ));
    }
    if let Some(rect) = view_box {
        window.paint_quad(quad(
            outline(rect),
            px(3.0),
            gpui_kit::transparent_black(),
            px(1.0),
            view_color,
            gpui_kit::BorderStyle::Solid,
        ));
    }
}
