//! Compact node sheets: one surface with a header, closely spaced rows, and ports on its edges.
//!
//! These are presentation parts for node presenters. They hold no graph state: a row names a
//! [`PortKey`] and draws its socket on the sheet's edge, and the canvas pins wires to it.
//! All geometry is in rems so it follows the canvas camera.

use std::rc::Rc;

use gpui_graph::PortKey;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, BoxShadow, ElementId, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, point, prelude::FluentBuilder as _, px, rems,
};

use crate::ports::NodeHandle;

/// Corner radius of a [`NodeSheet`], in rems. A tinted band at the foot of a sheet needs it too.
pub const SHEET_RADIUS_REMS: f32 = 0.625;

/// Hairline that stops short of the sheet outline, so it never cuts through a state color.
fn rule(palette: &CanvasPalette) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(1.0))
        .right(px(1.0))
        .h(px(1.0))
        .bg(palette.hairline)
}

/// Canvas colors derived from the active GPUI Kit theme, for light and dark.
#[derive(Debug, Clone, Copy)]
pub struct CanvasPalette {
    /// The plane nodes sit on, one step back from [`Self::sheet`].
    pub surface: Hsla,
    pub sheet: Hsla,
    pub hairline: Hsla,
    pub dot: Hsla,
    pub ink: Hsla,
    pub ink_muted: Hsla,
    /// A wire that is only context.
    pub idle: Hsla,
    /// The route under inspection.
    pub active: Hsla,
    pub stale: Hsla,
    pub settled: Hsla,
    shadow: Hsla,
}

impl CanvasPalette {
    pub fn of(cx: &App) -> Self {
        let theme = cx.theme();
        let dark = theme.is_dark();
        // The dark theme gives page and popover the same value, so lift the sheet instead.
        let sheet = if dark {
            theme.background.blend(theme.muted.opacity(0.55))
        } else {
            theme.background
        };
        let surface = if dark {
            theme.background
        } else {
            theme.background.blend(theme.muted.opacity(0.7))
        };
        Self {
            surface,
            sheet,
            hairline: if dark {
                theme.border.blend(theme.muted_foreground.opacity(0.18))
            } else {
                theme.border.blend(theme.muted_foreground.opacity(0.12))
            },
            dot: theme
                .muted_foreground
                .opacity(if dark { 0.30 } else { 0.28 }),
            ink: theme.foreground,
            ink_muted: if dark {
                theme.muted_foreground
            } else {
                theme.muted_foreground.blend(theme.foreground.opacity(0.18))
            },
            idle: theme
                .muted_foreground
                .opacity(if dark { 0.55 } else { 0.6 }),
            active: theme.blue,
            stale: theme.yellow,
            settled: theme.green,
            shadow: gpui_kit::black().opacity(if dark { 0.5 } else { 0.10 }),
        }
    }
}

/// The state a node shows through its outline and sockets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NodeTone {
    #[default]
    Neutral,
    /// Part of the route under inspection.
    Active,
    /// Holds or depends on an out-of-date result.
    Stale,
    /// Present, but its live data is unavailable or only inferred.
    Unavailable,
}

impl NodeTone {
    pub fn accent(self, palette: &CanvasPalette) -> Hsla {
        match self {
            Self::Neutral => palette.idle,
            Self::Active => palette.active,
            Self::Stale => palette.stale,
            Self::Unavailable => palette.ink_muted,
        }
    }
}

/// One node surface. Rows are flush with its edges so their ports sit on the outline.
#[derive(IntoElement)]
pub struct NodeSheet {
    id: ElementId,
    label: SharedString,
    tone: NodeTone,
    outline: Option<Hsla>,
    glow: Option<Hsla>,
    selected: bool,
    radius_rems: f32,
    children: Vec<AnyElement>,
}

impl NodeSheet {
    pub fn new(id: impl Into<ElementId>, accessible_label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: accessible_label.into(),
            tone: NodeTone::Neutral,
            outline: None,
            glow: None,
            selected: false,
            radius_rems: SHEET_RADIUS_REMS,
            children: Vec::new(),
        }
    }

    /// Match the sheet's corners to the host's card density and any tinted footer.
    pub fn corner_radius(mut self, rems: f32) -> Self {
        self.radius_rems = rems;
        self
    }

    /// Outline colour for a state the host defines itself. It stays when the node is selected.
    pub fn outline(mut self, color: Hsla) -> Self {
        self.outline = Some(color);
        self
    }

    /// Light the sheet up, to draw attention to the group it belongs to.
    pub fn glow(mut self, color: Option<Hsla>) -> Self {
        self.glow = color;
        self
    }

    pub fn tone(mut self, tone: NodeTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl ParentElement for NodeSheet {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for NodeSheet {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = CanvasPalette::of(cx);
        let inferred = self.tone == NodeTone::Unavailable;
        let outline = self.outline.unwrap_or(match self.tone {
            _ if self.selected && self.tone != NodeTone::Stale => palette.active,
            NodeTone::Stale => palette.stale,
            NodeTone::Active | NodeTone::Neutral | NodeTone::Unavailable => palette.hairline,
        });
        let outline = match self.glow {
            Some(glow) if self.outline.is_none() && self.selected => glow,
            Some(glow) if self.outline.is_none() => glow.opacity(0.75),
            _ => outline,
        };
        let mut shadows = Vec::with_capacity(4);
        if let Some(glow) = self.glow {
            shadows.push(BoxShadow {
                color: glow.opacity(0.38),
                offset: point(px(0.0), px(0.0)),
                // In step with the card, and still there from far away.
                blur_radius: (window.rem_size() * 0.625).max(px(3.0)),
                spread_radius: px(1.0),
                inset: false,
            });
        }
        if self.selected {
            shadows.push(BoxShadow {
                color: outline.opacity(0.22),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(0.0),
                spread_radius: px(3.0),
                inset: false,
            });
        }
        if !inferred {
            shadows.push(BoxShadow {
                color: palette.shadow.opacity(palette.shadow.a * 0.7),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: false,
            });
            shadows.push(BoxShadow {
                color: palette.shadow,
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(16.0),
                spread_radius: px(-4.0),
                inset: false,
            });
        }
        // GPUI paints an element's border over its children, so the outline is a layer of its own
        // underneath the rows; port dots then sit on top of it.
        let outline = div()
            .absolute()
            .inset_0()
            .rounded(rems(self.radius_rems))
            .border_1()
            .border_color(outline)
            .when(inferred, |sheet| sheet.border_dashed())
            .bg(if inferred {
                palette.surface
            } else {
                palette.sheet
            })
            .shadow(shadows);
        v_flex()
            .id(self.id)
            .aria_label(self.label)
            .relative()
            .w_full()
            .text_color(palette.ink)
            .text_size(rems(0.75))
            .line_height(rems(1.125))
            .child(outline)
            .children(self.children)
            .test_support()
    }
}

/// Type glyph, title, and quiet metadata, closed by a hairline. Drags the node.
#[derive(IntoElement)]
pub struct SheetHeader {
    node: NodeHandle,
    icon: IconName,
    tint: Option<Hsla>,
    title: SharedString,
    meta: Option<SharedString>,
    status: Option<Hsla>,
    trailing: Option<AnyElement>,
    ports: Vec<(PortKey, NodeTone)>,
    ruled: bool,
    dense: bool,
}

impl SheetHeader {
    pub fn new(node: &NodeHandle, icon: IconName, title: impl Into<SharedString>) -> Self {
        Self {
            node: node.clone(),
            icon,
            tint: None,
            title: title.into(),
            meta: None,
            status: None,
            trailing: None,
            ports: Vec::new(),
            ruled: true,
            dense: false,
        }
    }

    pub fn tint(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint);
        self
    }

    /// Quiet text that qualifies the title, set after a middle dot.
    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    /// State dot on the glyph's corner. Spell the state out elsewhere on the node too.
    pub fn status(mut self, color: Hsla) -> Self {
        self.status = Some(color);
        self
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    pub fn port(mut self, key: PortKey, tone: NodeTone) -> Self {
        self.ports.push((key, tone));
        self
    }

    /// Add `key` only while a connection uses it, for ports most nodes never need.
    pub fn port_if_connected(self, key: PortKey, tone: NodeTone) -> Self {
        if self.node.is_connected(&key) {
            self.port(key, tone)
        } else {
            self
        }
    }

    pub fn without_rule(mut self) -> Self {
        self.ruled = false;
        self
    }

    /// Slimmer header for graphs that show many nodes at once.
    pub fn dense(mut self) -> Self {
        self.dense = true;
        self
    }
}

impl RenderOnce for SheetHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = CanvasPalette::of(cx);
        let tint = self.tint.unwrap_or(palette.ink_muted);
        let (height, inset, gap, plate, glyph, title) = if self.dense {
            (1.75, 0.5, 0.375, 1.125, 0.75, 0.75)
        } else {
            (2.125, 0.625, 0.5, 1.25, 0.8125, 0.8125)
        };
        let header = h_flex()
            .relative()
            .w_full()
            .h(rems(height))
            .px(rems(inset))
            .gap(rems(gap))
            .when(self.ruled, |header| header.child(rule(&palette).bottom_0()))
            .child(
                h_flex()
                    .relative()
                    .size(rems(plate))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(rems(0.3125))
                    .bg(tint.opacity(0.13))
                    .child(Icon::new(self.icon).size(rems(glyph)).text_color(tint))
                    .when_some(self.status, |glyph, color| {
                        glyph.child(
                            div()
                                .absolute()
                                .right(rems(-0.1875))
                                .bottom(rems(-0.1875))
                                .size(rems(0.5))
                                .rounded_full()
                                .border(rems(0.09))
                                .border_color(palette.sheet)
                                .bg(color),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems(0.25))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(title))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.title),
                    )
                    .when_some(self.meta, |line, meta| {
                        line.child(
                            div()
                                .flex_shrink_0()
                                .text_color(palette.ink_muted)
                                .child(format!("· {meta}")),
                        )
                    }),
            )
            .when_some(self.trailing, |header, trailing| {
                header.child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(trailing),
                )
            })
            .children(
                self.ports
                    .into_iter()
                    .map(|(key, tone)| socket(&self.node, key, tone, &palette)),
            );
        self.node.drag_area(header)
    }
}

/// One icon + label + value line, optionally carrying a port on either edge.
#[derive(IntoElement)]
pub struct SheetRow {
    node: NodeHandle,
    icon: Option<IconName>,
    label: SharedString,
    value: Option<AnyElement>,
    ports: Vec<(PortKey, NodeTone)>,
    tint: Option<Hsla>,
}

impl SheetRow {
    pub fn new(node: &NodeHandle, label: impl Into<SharedString>) -> Self {
        Self {
            node: node.clone(),
            icon: None,
            label: label.into(),
            value: None,
            ports: Vec::new(),
            tint: None,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn value(mut self, value: impl IntoElement) -> Self {
        self.value = Some(value.into_any_element());
        self
    }

    /// Put `key`'s socket on this row: incoming ports on the left edge, outgoing on the right.
    pub fn port(mut self, key: PortKey, tone: NodeTone) -> Self {
        self.ports.push((key, tone));
        self
    }

    /// Tint the row to mark a state its value or label also spells out.
    pub fn highlight(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint.opacity(0.13));
        self
    }
}

impl RenderOnce for SheetRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = CanvasPalette::of(cx);
        h_flex()
            .relative()
            .w_full()
            .min_h(rems(1.5))
            .px(rems(0.75))
            .gap(rems(0.375))
            .when_some(self.tint, |row, tint| row.bg(tint))
            .when_some(self.icon, |row, icon| {
                // Tint the icon only where a wire attaches, so the eye finds the related field.
                let attached = self
                    .ports
                    .iter()
                    .find(|(key, _)| self.node.is_connected(key))
                    .map(|(_, tone)| *tone)
                    .filter(|tone| *tone != NodeTone::Neutral);
                row.child(
                    Icon::new(icon)
                        .size(rems(0.8125))
                        .flex_shrink_0()
                        .text_color(attached.map_or(palette.ink_muted, |t| t.accent(&palette))),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(palette.ink_muted)
                    .child(self.label),
            )
            .when_some(self.value, |row, value| {
                row.child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .justify_end()
                        .gap(rems(0.375))
                        .child(value),
                )
            })
            .children(
                self.ports
                    .into_iter()
                    .map(|(key, tone)| socket(&self.node, key, tone, &palette)),
            )
    }
}

type ToggleHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A field group that folds to its heading. Its ports move to the heading while it is closed.
#[derive(IntoElement)]
pub struct SheetGroup {
    node: NodeHandle,
    id: ElementId,
    label: SharedString,
    open: bool,
    summary: Option<AnyElement>,
    folded_ports: Vec<(PortKey, NodeTone)>,
    on_toggle: Option<ToggleHandler>,
    children: Vec<AnyElement>,
}

impl SheetGroup {
    pub fn new(
        node: &NodeHandle,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            node: node.clone(),
            id: id.into(),
            label: label.into(),
            open: true,
            summary: None,
            folded_ports: Vec::new(),
            on_toggle: None,
            children: Vec::new(),
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn summary(mut self, summary: impl IntoElement) -> Self {
        self.summary = Some(summary.into_any_element());
        self
    }

    /// A port shown by one of the children, kept attached to the heading while folded.
    pub fn folded_port(mut self, key: PortKey, tone: NodeTone) -> Self {
        self.folded_ports.push((key, tone));
        self
    }

    pub fn on_toggle(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl ParentElement for SheetGroup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for SheetGroup {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = CanvasPalette::of(cx);
        let open = self.open;
        let heading = h_flex()
            .id(self.id)
            .aria_label(format!(
                "{}, {}",
                self.label,
                if open { "expanded" } else { "collapsed" }
            ))
            .relative()
            .w_full()
            .h(rems(1.625))
            .px(rems(0.75))
            .gap(rems(0.25))
            .text_size(rems(0.6875))
            .text_color(palette.ink_muted)
            .hover(|heading| heading.text_color(palette.ink))
            .when_some(self.on_toggle, |heading, toggle| {
                heading
                    // Two quick clicks are for the group, not for the node it is in.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |_, window, cx| toggle(window, cx))
            })
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(rems(0.75))
                .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.label),
            )
            .when_some(self.summary, |heading, summary| heading.child(summary))
            .when(!open, |heading| {
                heading.children(
                    self.folded_ports
                        .into_iter()
                        .map(|(key, tone)| socket(&self.node, key, tone, &palette)),
                )
            })
            .test_support();
        v_flex()
            .relative()
            .w_full()
            .child(heading)
            .child(rule(&palette).top_0())
            .when(open, |group| group.children(self.children))
    }
}

/// Port dot centred on the sheet outline. Filled while a wire uses it, hollow otherwise; relations
/// without live data get a smaller plain dot.
pub fn socket(
    node: &NodeHandle,
    key: PortKey,
    tone: NodeTone,
    palette: &CanvasPalette,
) -> AnyElement {
    let color = tone.accent(palette);
    let filled = node.is_connected(&key);
    let incoming = key.is_incoming();
    let diameter = if tone == NodeTone::Unavailable {
        0.4375
    } else {
        0.5625
    };
    h_flex()
        .absolute()
        .top_0()
        .bottom_0()
        .map(|slot| {
            if incoming {
                slot.left(rems(-diameter * 0.5))
            } else {
                slot.right(rems(-diameter * 0.5))
            }
        })
        .child(
            div()
                .relative()
                .size(rems(diameter))
                .rounded_full()
                .border(rems(0.09))
                .border_color(if filled { palette.sheet } else { color })
                .bg(if filled { color } else { palette.sheet })
                .child(node.socket_anchor(key)),
        )
        .into_any_element()
}
