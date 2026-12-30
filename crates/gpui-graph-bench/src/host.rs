//! Realistic [`GraphCanvasHost`] and custom [`EdgePresenter`] for canvas benchmarks.
//!
//! Renders three card tiers matching production fleet card proportions:
//! - Hub cards (~304x114): dense header with icon, title, metadata, and three text rows.
//! - Medium cards (~232x40): icon plate, two text rows, and right-aligned metric/status.
//! - Small cards (~140x30): icon, truncated title, and status badge.
//!
//! Cards preserve their footprint and connected sockets across `FullDetail` and `CompactSummary`
//! so crossing the semantic zoom threshold does not trigger spurious height re-measurement churn.

use std::collections::{BTreeMap, VecDeque};

use gpui_graph::{
    CanvasId, CanvasPlacement, CanvasPoint, ConnectionEndpoint, ConnectionId, ConnectionTarget,
    EdgeRouting, GraphConnection, GraphOwner, MeasuredNodeSize, PlacementId, PlacementTarget,
    PortKey, RelationshipKind, SemanticDetailLevel,
};
use gpui_graph_canvas::{
    CanvasPalette, EdgeDecoration, EdgeEmphasis, EdgeLabelPolicy, EdgePresentationStyle,
    EdgePresenter, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs, NodeHandle, NodeSheet,
    NodeTone, SheetHeader, socket,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, Hsla, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, Window, div, prelude::FluentBuilder as _, rems,
};

pub const HUB_WIDTH: f32 = 304.0;
pub const HUB_HEIGHT: f32 = 114.0;
pub const MEDIUM_WIDTH: f32 = 232.0;
pub const MEDIUM_HEIGHT: f32 = 40.0;
pub const SMALL_WIDTH: f32 = 140.0;
pub const SMALL_HEIGHT: f32 = 30.0;

const CARD_RADIUS_REMS: f32 = 0.375;
const SMALL_TEXT_REMS: f32 = 0.6875;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Hub,
    Medium,
    Small,
}

impl CardKind {
    pub const fn size(self) -> MeasuredNodeSize {
        match self {
            Self::Hub => MeasuredNodeSize {
                width: HUB_WIDTH,
                height: HUB_HEIGHT,
            },
            Self::Medium => MeasuredNodeSize {
                width: MEDIUM_WIDTH,
                height: MEDIUM_HEIGHT,
            },
            Self::Small => MeasuredNodeSize {
                width: SMALL_WIDTH,
                height: SMALL_HEIGHT,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct CardSpec {
    pub kind: CardKind,
    pub id: SharedString,
    pub title: SharedString,
    pub meta: SharedString,
    pub row_primary: SharedString,
    pub row_secondary: SharedString,
    pub footer: SharedString,
    pub metric: SharedString,
    pub status: SharedString,
}

#[derive(Debug, Clone)]
pub struct ChurnEntry {
    pub placement_id: PlacementId,
    pub connection_id: ConnectionId,
    pub position: CanvasPoint,
}

pub struct BenchHost {
    pub owner: GraphOwner,
    pub canvas_id: CanvasId,
    cards: BTreeMap<PlacementId, CardSpec>,
    selected: Option<PlacementId>,
    churn_hub_resource_id: String,
    churn_queue: VecDeque<ChurnEntry>,
    next_churn_seq: u64,
    churn_steps: u64,
}

impl BenchHost {
    pub fn new(
        owner: GraphOwner,
        canvas_id: CanvasId,
        cards: BTreeMap<PlacementId, CardSpec>,
        churn_hub_resource_id: String,
        churn_queue: VecDeque<ChurnEntry>,
    ) -> Self {
        Self {
            owner,
            canvas_id,
            cards,
            selected: None,
            churn_hub_resource_id,
            churn_queue,
            next_churn_seq: 0,
            churn_steps: 0,
        }
    }

    pub fn canvas_id(&self) -> &CanvasId {
        &self.canvas_id
    }

    pub fn placement_count(&self) -> usize {
        self.owner
            .canvas(&self.canvas_id)
            .map_or(0, |c| c.placements.len())
    }

    pub fn connection_count(&self) -> usize {
        self.owner
            .canvas(&self.canvas_id)
            .map_or(0, |c| c.connections.len())
    }

    pub fn churn_steps(&self) -> u64 {
        self.churn_steps
    }

    /// Removes the oldest small node wired to the churn hub and appends a fresh small node
    /// with a fresh connection in its slot, notifying the view.
    pub fn churn_one(&mut self, cx: &mut Context<Self>) {
        self.churn_one_model();
        cx.notify();
    }

    /// Pure model step for [`Self::churn_one`], also usable in unit tests without GPUI context.
    pub fn churn_one_model(&mut self) {
        let old = self
            .churn_queue
            .pop_front()
            .expect("churn topology must have at least one churnable small node");
        let disconnected = self
            .owner
            .disconnect(&self.canvas_id, &old.connection_id)
            .expect("disconnect churned small node");
        assert!(disconnected, "churned connection must exist");
        let removed = self
            .owner
            .remove_placement(&self.canvas_id, &old.placement_id)
            .expect("remove churned small node");
        assert!(removed, "churned placement must exist");
        self.cards.remove(&old.placement_id);
        if self.selected.as_ref() == Some(&old.placement_id) {
            self.selected = None;
        }

        let seq = self.next_churn_seq;
        self.next_churn_seq += 1;
        let run_id = format!("churn-task-{seq}");
        let title = format!("Task #{seq}");
        let placement_id = self
            .owner
            .place_external_reference(
                &self.canvas_id,
                PlacementTarget::ActiveRun {
                    run_id: run_id.clone(),
                    thread_title: title.clone(),
                },
                old.position,
            )
            .expect("place replacement small node");
        let connection = self
            .owner
            .connect(
                &self.canvas_id,
                RelationshipKind::AssignedTo,
                ConnectionEndpoint::MachineNode {
                    resource_id: self.churn_hub_resource_id.clone(),
                },
                ConnectionTarget::WorkAssignment { work_id: run_id },
            )
            .expect("connect replacement small node");

        self.cards.insert(
            placement_id.clone(),
            CardSpec {
                kind: CardKind::Small,
                id: SharedString::from(format!("bench-churn-{seq}")),
                title: SharedString::from(title),
                meta: SharedString::from("queue"),
                row_primary: SharedString::from("worker"),
                row_secondary: SharedString::from("running"),
                footer: SharedString::from("1s ago"),
                metric: SharedString::from("1.2 GB"),
                status: SharedString::from("Running"),
            },
        );
        self.churn_queue.push_back(ChurnEntry {
            placement_id,
            connection_id: connection.connection_id,
            position: old.position,
        });
        self.churn_steps += 1;
    }

    fn render_card(&self, args: &HostNodeRenderArgs<'_>, cx: &App) -> Option<AnyElement> {
        let spec = self.cards.get(&args.placement.placement_id)?;
        let palette = CanvasPalette::of(cx);
        let compact = args.detail_level == SemanticDetailLevel::CompactSummary;
        let card = match spec.kind {
            CardKind::Hub => {
                render_hub_card(spec, args.node, args.is_selected, compact, &palette, cx)
            }
            CardKind::Medium => {
                render_medium_card(spec, args.node, args.is_selected, compact, &palette, cx)
            }
            CardKind::Small => {
                render_small_card(spec, args.node, args.is_selected, compact, &palette, cx)
            }
        };
        Some(card)
    }
}

impl GraphCanvasHost for BenchHost {
    fn owner<'a>(&'a self, _: &'a App) -> &'a GraphOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas_id.clone())
    }

    fn selected_placement_id(&self, _: &App) -> Option<PlacementId> {
        self.selected.clone()
    }

    fn select_placement(&mut self, placement_id: Option<PlacementId>, cx: &mut Context<Self>) {
        self.selected = placement_id;
        cx.notify();
    }

    fn node_size_hint(&self, placement: &CanvasPlacement, _: &App) -> Option<MeasuredNodeSize> {
        self.cards
            .get(&placement.placement_id)
            .map(|spec| spec.kind.size())
    }

    /// These cards never change once they are there.
    fn looks(&self, _: &App) -> Option<u64> {
        Some(0)
    }

    fn external_status(&self, target: &PlacementTarget, _: &App) -> ExternalStatus {
        let label = match target {
            PlacementTarget::Machine { .. } => "Online",
            PlacementTarget::ActiveRun { .. } => "Running",
            _ => return ExternalStatus::Unavailable,
        };
        ExternalStatus::Reported {
            label: label.into(),
        }
    }

    fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    ) {
        if self
            .owner
            .move_placement(canvas_id, placement_id, position)
            .is_ok()
        {
            cx.notify();
        }
    }

    fn render_host_node(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_card(args, cx)
    }
}

/// Custom [`EdgePresenter`] with elbow routing and no arrows or labels.
pub struct BenchEdgePresenter;

impl EdgePresenter for BenchEdgePresenter {
    fn id(&self) -> &str {
        "bench.elbow_plain"
    }

    fn style(
        &self,
        _connection: &GraphConnection,
        _owner: &GraphOwner,
        cx: &App,
    ) -> Option<EdgePresentationStyle> {
        let palette = CanvasPalette::of(cx);
        Some(EdgePresentationStyle {
            stroke_color: palette.idle,
            stroke_width_px: 1.25,
            curvature: 0.45,
            dashed: false,
            badge_label: String::new(),
        })
    }

    fn decoration(
        &self,
        _connection: &GraphConnection,
        _owner: &GraphOwner,
        _cx: &App,
    ) -> EdgeDecoration {
        EdgeDecoration {
            routing: EdgeRouting::Elbow,
            emphasis: EdgeEmphasis::Normal,
            label: EdgeLabelPolicy::Hidden,
            icon: None,
            arrow: false,
        }
    }
}

fn icon_plate(icon: IconName, tint: Hsla, size_rems: f32) -> AnyElement {
    h_flex()
        .size(rems(size_rems))
        .flex_shrink_0()
        .justify_center()
        .rounded(rems(size_rems * 0.25))
        .bg(tint.opacity(0.13))
        .child(
            Icon::new(icon)
                .size(rems(size_rems * 0.66))
                .text_color(tint),
        )
        .into_any_element()
}

fn quiet_text(text: SharedString, palette: &CanvasPalette) -> gpui_kit::Div {
    div()
        .text_size(rems(SMALL_TEXT_REMS))
        .line_height(rems(0.9375))
        .text_color(palette.ink_muted)
        .child(text)
}

fn render_hub_card(
    spec: &CardSpec,
    node: &NodeHandle,
    selected: bool,
    compact: bool,
    palette: &CanvasPalette,
    cx: &App,
) -> AnyElement {
    let tint = cx.theme().blue;
    if compact {
        let summary = h_flex()
            .w_full()
            .h(rems(HUB_HEIGHT / 16.0))
            .px(rems(0.5))
            .gap(rems(0.5))
            .child(icon_plate(IconName::Server, tint, 1.375))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(rems(1.0))
                            .truncate()
                            .child(spec.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(rems(0.875))
                            .text_color(palette.ink_muted)
                            .truncate()
                            .child(spec.status.clone()),
                    ),
            );
        return NodeSheet::new(spec.id.clone(), spec.title.clone())
            .corner_radius(CARD_RADIUS_REMS)
            .selected(selected)
            .child(node.drag_area(summary))
            .when(node.is_connected(&PortKey::Contents), |sheet| {
                sheet.child(socket(node, PortKey::Contents, NodeTone::Active, palette))
            })
            .child(socket(node, PortKey::Provider, NodeTone::Neutral, palette))
            .into_any_element();
    }

    // Header (1.75 rem = 28px) + 3 rows (1.75 + 1.75 + 1.875 = 5.375 rem = 86px) = 114px total.
    NodeSheet::new(spec.id.clone(), spec.title.clone())
        .corner_radius(CARD_RADIUS_REMS)
        .selected(selected)
        .child(
            SheetHeader::new(node, IconName::Server, spec.title.clone())
                .tint(tint)
                .meta(spec.meta.clone())
                .trailing(spec.status.clone())
                .dense(),
        )
        .child(
            h_flex()
                .w_full()
                .h(rems(1.75))
                .px(rems(0.5))
                .gap(rems(0.375))
                .child(
                    Icon::new(IconName::Cpu)
                        .size(rems(0.75))
                        .flex_shrink_0()
                        .text_color(palette.ink_muted),
                )
                .child(quiet_text(SharedString::from("CPU"), palette))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(0.75))
                        .font_weight(FontWeight::MEDIUM)
                        .child(spec.row_primary.clone()),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .h(rems(1.75))
                .px(rems(0.5))
                .gap(rems(0.375))
                .child(
                    Icon::new(IconName::HardDrive)
                        .size(rems(0.75))
                        .flex_shrink_0()
                        .text_color(palette.ink_muted),
                )
                .child(quiet_text(SharedString::from("Memory"), palette))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(0.75))
                        .font_weight(FontWeight::MEDIUM)
                        .child(spec.row_secondary.clone()),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .h(rems(1.875))
                .px(rems(0.5))
                .gap(rems(0.375))
                .border_t_1()
                .border_color(palette.hairline)
                .child(
                    Icon::new(IconName::Clock)
                        .size(rems(0.6875))
                        .flex_shrink_0()
                        .text_color(palette.ink_muted),
                )
                .child(
                    quiet_text(spec.footer.clone(), palette)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .child(quiet_text(spec.metric.clone(), palette)),
        )
        .when(node.is_connected(&PortKey::Contents), |sheet| {
            sheet.child(socket(node, PortKey::Contents, NodeTone::Active, palette))
        })
        .child(socket(node, PortKey::Provider, NodeTone::Neutral, palette))
        .into_any_element()
}

fn render_medium_card(
    spec: &CardSpec,
    node: &NodeHandle,
    selected: bool,
    compact: bool,
    palette: &CanvasPalette,
    cx: &App,
) -> AnyElement {
    let tint = cx.theme().blue;
    let body = h_flex()
        .relative()
        .w_full()
        .h(rems(MEDIUM_HEIGHT / 16.0))
        .px(rems(0.5))
        .gap(rems(0.4375))
        .child(icon_plate(
            IconName::Bot,
            tint,
            if compact { 1.25 } else { 1.125 },
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(rems(if compact { 0.875 } else { 0.75 }))
                        .line_height(rems(1.0625))
                        .child(spec.title.clone()),
                )
                .child(quiet_text(spec.row_primary.clone(), palette).truncate()),
        )
        .when(!compact, |row| {
            row.child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .child(div().line_height(rems(1.0625)).child(spec.metric.clone()))
                    .child(quiet_text(spec.status.clone(), palette)),
            )
        });

    NodeSheet::new(spec.id.clone(), spec.title.clone())
        .corner_radius(CARD_RADIUS_REMS)
        .selected(selected)
        .child(node.drag_area(body))
        .when(node.is_connected(&PortKey::Assignment), |sheet| {
            sheet.child(socket(
                node,
                PortKey::Assignment,
                NodeTone::Neutral,
                palette,
            ))
        })
        .when(node.is_connected(&PortKey::Provider), |sheet| {
            sheet.child(socket(node, PortKey::Provider, NodeTone::Neutral, palette))
        })
        .into_any_element()
}

fn render_small_card(
    spec: &CardSpec,
    node: &NodeHandle,
    selected: bool,
    compact: bool,
    palette: &CanvasPalette,
    cx: &App,
) -> AnyElement {
    let tint = cx.theme().green;
    let body = h_flex()
        .relative()
        .w_full()
        .h(rems(SMALL_HEIGHT / 16.0))
        .px(rems(0.375))
        .gap(rems(0.3125))
        .child(
            Icon::new(IconName::Activity)
                .size(rems(0.75))
                .flex_shrink_0()
                .text_color(tint),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_size(rems(if compact { 0.8125 } else { 0.6875 }))
                .child(spec.title.clone()),
        )
        .when(!compact, |row| {
            row.child(quiet_text(spec.metric.clone(), palette).flex_shrink_0())
        });

    NodeSheet::new(spec.id.clone(), spec.title.clone())
        .corner_radius(CARD_RADIUS_REMS)
        .selected(selected)
        .child(node.drag_area(body))
        .when(node.is_connected(&PortKey::Assignment), |sheet| {
            sheet.child(socket(
                node,
                PortKey::Assignment,
                NodeTone::Neutral,
                palette,
            ))
        })
        .when(node.is_connected(&PortKey::Provider), |sheet| {
            sheet.child(socket(node, PortKey::Provider, NodeTone::Neutral, palette))
        })
        .into_any_element()
}
