//! Public consumer node and edge presentation contracts (`NodePresenter`, `EdgePresenter`)
//! and standalone default GPUI renderers.

use std::sync::Arc;

use gpui_graph::{
    CanvasPlacement, CanvasPoint, CanvasRecord, GraphConnection, GraphOwner, MeasuredNodeSize,
    PlacementTarget, PortKey, RelationshipKind, ResolvedCanvasLayout, ResultFreshness,
    SemanticDetailLevel, StepReadiness,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Hsla, IntoElement as _, ParentElement as _, SharedString, Styled as _, Window,
    div, prelude::FluentBuilder as _,
};

use crate::host::ExternalStatus;
use crate::ports::NodeHandle;
use crate::sheet::{NodeSheet, NodeTone, SheetHeader, SheetRow};
use crate::wires::EdgeDecoration;

/// Read-only context supplied to a [`NodePresenter`] when rendering a placed node on a canvas.
pub struct NodePresentationContext<'a> {
    pub canvas: &'a CanvasRecord,
    pub placement: &'a CanvasPlacement,
    pub owner: &'a GraphOwner,
    pub layout: &'a ResolvedCanvasLayout,
    pub detail_level: SemanticDetailLevel,
    pub is_selected: bool,
    pub is_active: bool,
    /// Port anchors and drag area for this node.
    pub node: &'a NodeHandle,
    /// Host-reported status of a machine or run; `None` for every other target.
    pub external_status: Option<&'a ExternalStatus>,
}

/// Public extension trait allowing external GPUI consumers to supply native node card views
/// for custom value types, custom operation kinds, or domain entities without editing core.
pub trait NodePresenter: Send + Sync {
    fn id(&self) -> &str;

    fn matches(&self, target: &PlacementTarget, owner: &GraphOwner) -> bool;

    fn render(&self, ctx: &NodePresentationContext<'_>, window: &Window, cx: &App) -> AnyElement;

    /// Width this node wants, and its height until it has been measured.
    fn size_hint(
        &self,
        _target: &PlacementTarget,
        _owner: &GraphOwner,
    ) -> Option<MeasuredNodeSize> {
        None
    }
}

/// Ordered registry of consumer-supplied [`NodePresenter`]s.
#[derive(Clone, Default)]
pub struct NodePresenterRegistry {
    presenters: Vec<Arc<dyn NodePresenter>>,
}

impl NodePresenterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a consumer [`NodePresenter`]. Later registrations take precedence over earlier ones.
    pub fn register(&mut self, presenter: Arc<dyn NodePresenter>) {
        self.presenters.retain(|p| p.id() != presenter.id());
        self.presenters.push(presenter);
    }

    pub fn len(&self) -> usize {
        self.presenters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.presenters.is_empty()
    }

    pub fn find_matching(
        &self,
        target: &PlacementTarget,
        owner: &GraphOwner,
    ) -> Option<&Arc<dyn NodePresenter>> {
        self.presenters
            .iter()
            .rev()
            .find(|p| p.matches(target, owner))
    }
}

/// Visual wire and relationship-pill styling returned by an [`EdgePresenter`].
#[derive(Debug, Clone)]
pub struct EdgePresentationStyle {
    pub stroke_color: Hsla,
    pub stroke_width_px: f32,
    pub curvature: f32,
    pub dashed: bool,
    pub badge_label: String,
}

/// Public extension trait allowing external GPUI consumers to customize wire geometry,
/// dash patterns, colors, and semantic relationship badges.
pub trait EdgePresenter: Send + Sync {
    fn id(&self) -> &str;

    fn style(
        &self,
        connection: &GraphConnection,
        owner: &GraphOwner,
        cx: &App,
    ) -> Option<EdgePresentationStyle>;

    /// Routing, emphasis, and label policy for a connection this presenter styled.
    fn decoration(
        &self,
        connection: &GraphConnection,
        _owner: &GraphOwner,
        _cx: &App,
    ) -> EdgeDecoration {
        default_edge_decoration(connection)
    }

    /// Corners the wire has to pass, in canvas units, in place of a route of its own. Wires that
    /// leave one port through such corners are drawn as one trunk with a branch each.
    fn corners(&self, _connection: &GraphConnection) -> Vec<CanvasPoint> {
        Vec::new()
    }
}

/// Ordered registry of consumer-supplied [`EdgePresenter`]s with built-in semantic defaults.
#[derive(Clone, Default)]
pub struct EdgePresenterRegistry {
    presenters: Vec<Arc<dyn EdgePresenter>>,
}

impl EdgePresenterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, presenter: Arc<dyn EdgePresenter>) {
        self.presenters.retain(|p| p.id() != presenter.id());
        self.presenters.push(presenter);
    }

    pub fn resolve_style(
        &self,
        connection: &GraphConnection,
        owner: &GraphOwner,
        cx: &App,
    ) -> EdgePresentationStyle {
        self.resolve(connection, owner, cx).0
    }

    /// The corners the presenter that claims the edge wants, if any.
    pub(crate) fn corners(
        &self,
        connection: &GraphConnection,
        owner: &GraphOwner,
        cx: &App,
    ) -> Vec<CanvasPoint> {
        self.presenters
            .iter()
            .rev()
            .find(|presenter| presenter.style(connection, owner, cx).is_some())
            .map_or(Vec::new(), |presenter| presenter.corners(connection))
    }

    /// Stroke and decoration from the most recently registered presenter that claims the edge.
    pub fn resolve(
        &self,
        connection: &GraphConnection,
        owner: &GraphOwner,
        cx: &App,
    ) -> (EdgePresentationStyle, EdgeDecoration) {
        self.presenters
            .iter()
            .rev()
            .find_map(|presenter| {
                let style = presenter.style(connection, owner, cx)?;
                Some((style, presenter.decoration(connection, owner, cx)))
            })
            .unwrap_or_else(|| {
                (
                    default_edge_style(connection, cx),
                    default_edge_decoration(connection),
                )
            })
    }
}

/// Everything runs at right angles; relations without a direction of flow have no arrowhead.
pub fn default_edge_decoration(connection: &GraphConnection) -> EdgeDecoration {
    EdgeDecoration {
        arrow: matches!(
            connection.relationship,
            RelationshipKind::UsesResult | RelationshipKind::MustFinishBefore
        ),
        ..EdgeDecoration::default()
    }
}

/// Semantic default edge style distinguishing data use, scheduling order, assignment, and containment.
pub fn default_edge_style(connection: &GraphConnection, cx: &App) -> EdgePresentationStyle {
    let theme = cx.theme();
    let (stroke_color, dashed) = match connection.relationship {
        RelationshipKind::UsesResult => (theme.primary, false),
        RelationshipKind::MustFinishBefore => (theme.info, true),
        RelationshipKind::AssignedTo => (theme.success, false),
        RelationshipKind::Contains => (theme.muted_foreground, true),
    };
    EdgePresentationStyle {
        stroke_color,
        stroke_width_px: 2.0,
        curvature: 0.45,
        dashed,
        badge_label: connection.relationship.human_label().to_string(),
    }
}

/// Built-in node sheet used when neither a consumer [`NodePresenter`] nor
/// `GraphCanvasHost::render_host_node` claims a placement. Every declared port gets its own row.
pub fn render_standalone_default_node(ctx: &NodePresentationContext<'_>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let node = ctx.node;
    let full = ctx.detail_level == SemanticDetailLevel::FullDetail;
    let port_tone = if ctx.is_active {
        NodeTone::Active
    } else {
        NodeTone::Neutral
    };
    let text = |value: String| div().min_w_0().truncate().child(value);
    let sheet = |id: String, label: String| {
        NodeSheet::new(SharedString::from(id), label)
            .tone(port_tone)
            .selected(ctx.is_selected)
    };

    match &ctx.placement.target {
        PlacementTarget::Object { object_id } => {
            let (title, type_label, summary) = match ctx.owner.object(object_id) {
                Some(object) => (
                    object.title.clone(),
                    object.value.value_type().human_label().to_string(),
                    object.value.summary_text(),
                ),
                None => (
                    "Missing input".to_string(),
                    "Unavailable".to_string(),
                    object_id.as_str().to_string(),
                ),
            };
            let id = format!("gwb-standalone-obj-{}", object_id.as_str());
            let header = SheetHeader::new(node, IconName::Package, title.clone())
                .tint(theme.blue)
                .trailing(type_label)
                .port_if_connected(PortKey::Contents, port_tone);
            sheet(id, format!("{title}: {summary}"))
                .child(if full {
                    header
                } else {
                    header.port(PortKey::Value, port_tone)
                })
                .when(full, |sheet| {
                    sheet.child(
                        SheetRow::new(node, "Value")
                            .value(text(summary))
                            .port(PortKey::Value, port_tone),
                    )
                })
                .into_any_element()
        }
        PlacementTarget::Step { step_id } => {
            let step = ctx.owner.step(step_id);
            let title = step.map_or_else(|| step_id.as_str().to_string(), |s| s.title.clone());
            let readiness = match ctx.owner.step_readiness(&ctx.canvas.canvas_id, step_id) {
                StepReadiness::Ready { .. } => "Ready",
                StepReadiness::Blocked { .. } => "Blocked",
                StepReadiness::ManualOnly { .. } => "Manual",
                StepReadiness::Unsupported { .. } => "Unsupported",
            };
            let descriptor = step.and_then(|step| ctx.owner.registry().descriptor(&step.kind_id));
            let latest = ctx.owner.latest_result_for_step(step_id);
            let stale = latest.is_some_and(|result| {
                matches!(
                    ctx.owner
                        .result_freshness(&result.result_id, Some(&ctx.canvas.canvas_id)),
                    ResultFreshness::Stale { .. }
                )
            });
            // Rows most steps never need appear once something links to them.
            let mut rows: Vec<SheetRow> = [
                (PortKey::Schedule, "Runs after"),
                (PortKey::Assignment, "Runs on"),
            ]
            .into_iter()
            .filter(|(key, _)| node.is_connected(key))
            .map(|(key, label)| SheetRow::new(node, label).port(key, port_tone))
            .collect();
            if let Some(descriptor) = descriptor.filter(|_| full) {
                rows.extend(descriptor.inputs.iter().map(|port| {
                    SheetRow::new(node, port.label.clone())
                        .port(PortKey::Input(port.port_id.clone()), port_tone)
                }));
                rows.extend(descriptor.outputs.iter().map(|port| {
                    let value = latest
                        .and_then(|result| result.value_for_port(&port.port_id))
                        .map_or_else(|| "Not run".to_string(), |value| value.summary_text());
                    let label = if stale {
                        format!("{} (stale)", port.label)
                    } else {
                        port.label.clone()
                    };
                    let tone = if stale { NodeTone::Stale } else { port_tone };
                    SheetRow::new(node, label)
                        .value(text(value))
                        .port(PortKey::Output(port.port_id.clone()), tone)
                }));
            }
            let tone = if stale { NodeTone::Stale } else { port_tone };
            sheet(
                format!("gwb-standalone-step-{}", step_id.as_str()),
                format!("{title}: {readiness}"),
            )
            .tone(tone)
            .child(
                SheetHeader::new(node, IconName::Workflow, title)
                    .tint(theme.magenta)
                    .trailing(readiness)
                    .port_if_connected(PortKey::Contents, port_tone),
            )
            .children(rows)
            .into_any_element()
        }
        PlacementTarget::Result { result_id } => {
            let summary = ctx.owner.result(result_id).map_or_else(
                || result_id.as_str().to_string(),
                |result| result.value.summary_text(),
            );
            sheet(
                format!("gwb-standalone-res-{}", result_id.as_str()),
                format!("Saved result: {summary}"),
            )
            .child(
                SheetHeader::new(node, IconName::CircleCheck, "Saved result")
                    .tint(theme.green)
                    .port_if_connected(PortKey::Contents, port_tone),
            )
            .when(full, |sheet| {
                sheet.child(
                    SheetRow::new(node, "Value")
                        .value(text(summary))
                        .port(PortKey::Value, port_tone),
                )
            })
            .into_any_element()
        }
        PlacementTarget::Machine { resource_id, label } => external_node(
            ctx,
            format!("gwb-standalone-machine-{resource_id}"),
            IconName::Server,
            label,
            ("Machine", resource_id),
        ),
        PlacementTarget::ActiveRun {
            run_id,
            thread_title,
        } => external_node(
            ctx,
            format!("gwb-standalone-run-{run_id}"),
            IconName::Activity,
            thread_title,
            ("Run", run_id),
        ),
    }
}

/// A machine or run. Its status row states plainly when the host has nothing to report.
fn external_node(
    ctx: &NodePresentationContext<'_>,
    id: String,
    icon: IconName,
    title: &str,
    (kind, reference): (&'static str, &str),
) -> AnyElement {
    let (tone, status) = match ctx.external_status {
        Some(ExternalStatus::Reported { label }) => (NodeTone::Neutral, label.clone()),
        Some(ExternalStatus::Unavailable) | None => {
            (NodeTone::Unavailable, "Status unavailable".to_string())
        }
    };
    let node = ctx.node;
    NodeSheet::new(SharedString::from(id), format!("{title}: {status}"))
        .tone(tone)
        .selected(ctx.is_selected)
        .child(SheetHeader::new(node, icon, title.to_string()))
        .child(
            SheetRow::new(node, kind)
                .value(div().min_w_0().truncate().child(reference.to_string()))
                .port(PortKey::Provider, tone),
        )
        .child(
            SheetRow::new(node, "Status")
                .value(status)
                .port(PortKey::Assignment, tone),
        )
        .into_any_element()
}
