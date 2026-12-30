//! Mathematically composable design profiles, algebraic layout expressions, spatial
//! constraints, measured-bounds feedback, and explainable layout resolution.
//!
//! Pure and GPUI-independent so any host renderer (including `gpui-graph-canvas` and external
//! consumers) can evaluate profiles, feed back measured GPUI element dimensions, avoid card
//! collisions (eliminating the `count % 4` fifth-card overlap), reserve bottom exclusion clearance
//! for floating overlays/composers on a unified surface, and inspect an exact [`ResolutionExplanation`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::PlacementId;
use crate::model::{CanvasPoint, CanvasRecord};

/// Minimum supported semantic zoom factor.
pub const MIN_ZOOM: f32 = 0.10;
/// Maximum supported semantic zoom factor.
pub const MAX_ZOOM: f32 = 2.25;

/// Semantic zoom detail tier derived from viewport zoom against a [`DesignProfile`]'s threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticDetailLevel {
    /// Compact card header + status badge summary when zoomed out below profile threshold.
    CompactSummary,
    /// Full interactive ports, inline editors, readiness remedies, and result basis.
    FullDetail,
}

/// Interactive pan and zoom transform of a spatial canvas viewport.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewportTransform {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
}

impl Default for ViewportTransform {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
        }
    }
}

impl ViewportTransform {
    pub fn new(pan_x: f32, pan_y: f32, zoom: f32) -> Self {
        Self {
            pan_x,
            pan_y,
            zoom: zoom.clamp(MIN_ZOOM, MAX_ZOOM),
        }
    }

    pub fn with_zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan_x += dx;
        self.pan_y += dy;
    }

    /// Convert a logical canvas coordinate into viewport-local screen pixels.
    pub fn canvas_to_screen(&self, pt: CanvasPoint) -> CanvasPoint {
        CanvasPoint::new(pt.x * self.zoom + self.pan_x, pt.y * self.zoom + self.pan_y)
    }

    /// Convert a viewport-local screen delta into logical canvas coordinate delta.
    pub fn screen_delta_to_canvas(&self, dx_screen: f32, dy_screen: f32) -> (f32, f32) {
        // Not limited to what a camera can do, since a minimap is further away than that.
        let z = self.zoom.max(f32::EPSILON);
        (dx_screen / z, dy_screen / z)
    }
}

/// Axis-aligned logical rectangle on the canvas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl CanvasRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Smallest rectangle holding both.
    pub fn union(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }

    pub fn center(&self) -> CanvasPoint {
        CanvasPoint::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    /// True if two rectangles overlap when expanded by `gap_px` padding.
    pub fn intersects_with_gap(&self, other: &Self, gap_px: f32) -> bool {
        let half = gap_px * 0.5;
        let a_left = self.x - half;
        let a_right = self.right() + half;
        let a_top = self.y - half;
        let a_bottom = self.bottom() + half;

        let b_left = other.x - half;
        let b_right = other.right() + half;
        let b_top = other.y - half;
        let b_bottom = other.bottom() + half;

        a_left < b_right && a_right > b_left && a_top < b_bottom && a_bottom > b_top
    }
}

/// Named variable in a [`DesignExpression`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "var_kind", content = "name", rename_all = "snake_case")]
pub enum LayoutVar {
    BaseUnit,
    CardWidth,
    DefaultCardHeight,
    ViewportWidth,
    ViewportHeight,
    BottomOverlayHeight,
    ZoomScale,
    Token(String),
}

impl LayoutVar {
    pub fn symbol(&self) -> &str {
        match self {
            Self::BaseUnit => "u",
            Self::CardWidth => "card_w",
            Self::DefaultCardHeight => "card_h",
            Self::ViewportWidth => "vp_w",
            Self::ViewportHeight => "vp_h",
            Self::BottomOverlayHeight => "overlay_h",
            Self::ZoomScale => "zoom",
            Self::Token(name) => name.as_str(),
        }
    }
}

/// Composable algebraic layout expression supporting exact evaluation and human-readable derivation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DesignExpression {
    Const {
        value: f32,
    },
    Var {
        var: LayoutVar,
    },
    Add {
        lhs: Box<Self>,
        rhs: Box<Self>,
    },
    Sub {
        lhs: Box<Self>,
        rhs: Box<Self>,
    },
    Mul {
        lhs: Box<Self>,
        rhs: Box<Self>,
    },
    Max {
        lhs: Box<Self>,
        rhs: Box<Self>,
    },
    Clamp {
        value: Box<Self>,
        min: Box<Self>,
        max: Box<Self>,
    },
}

impl DesignExpression {
    pub fn constant(value: f32) -> Self {
        Self::Const { value }
    }

    pub fn var(var: LayoutVar) -> Self {
        Self::Var { var }
    }

    pub fn max(self, rhs: Self) -> Self {
        Self::Max {
            lhs: Box::new(self),
            rhs: Box::new(rhs),
        }
    }

    pub fn clamp(self, min: Self, max: Self) -> Self {
        Self::Clamp {
            value: Box::new(self),
            min: Box::new(min),
            max: Box::new(max),
        }
    }

    /// Evaluate the expression against `env` and return `(value, algebraic_formula_trace)`.
    pub fn evaluate(&self, env: &EvaluationEnv) -> (f32, String) {
        match self {
            Self::Const { value } => (*value, format!("{value:.1}")),
            Self::Var { var } => {
                let v = env.lookup(var);
                (v, format!("{}({v:.1})", var.symbol()))
            }
            Self::Add { lhs, rhs } => {
                let (lv, lt) = lhs.evaluate(env);
                let (rv, rt) = rhs.evaluate(env);
                (lv + rv, format!("({lt} + {rt})"))
            }
            Self::Sub { lhs, rhs } => {
                let (lv, lt) = lhs.evaluate(env);
                let (rv, rt) = rhs.evaluate(env);
                (lv - rv, format!("({lt} - {rt})"))
            }
            Self::Mul { lhs, rhs } => {
                let (lv, lt) = lhs.evaluate(env);
                let (rv, rt) = rhs.evaluate(env);
                (lv * rv, format!("({lt} * {rt})"))
            }
            Self::Max { lhs, rhs } => {
                let (lv, lt) = lhs.evaluate(env);
                let (rv, rt) = rhs.evaluate(env);
                (lv.max(rv), format!("max({lt}, {rt})"))
            }
            Self::Clamp { value, min, max } => {
                let (vv, vt) = value.evaluate(env);
                let (min_v, min_t) = min.evaluate(env);
                let (max_v, max_t) = max.evaluate(env);
                let lo = min_v.min(max_v);
                let hi = min_v.max(max_v);
                (vv.clamp(lo, hi), format!("clamp({vt}, {min_t}, {max_t})"))
            }
        }
    }
}

impl std::ops::Add for DesignExpression {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        Self::Add {
            lhs: Box::new(self),
            rhs: Box::new(rhs),
        }
    }
}

impl std::ops::Sub for DesignExpression {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self::Output {
        Self::Sub {
            lhs: Box::new(self),
            rhs: Box::new(rhs),
        }
    }
}

impl std::ops::Mul for DesignExpression {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self::Output {
        Self::Mul {
            lhs: Box::new(self),
            rhs: Box::new(rhs),
        }
    }
}

/// Variable environment bound during profile resolution.
#[derive(Debug, Clone, Default)]
pub struct EvaluationEnv {
    pub base_unit: f32,
    pub card_width: f32,
    pub default_card_height: f32,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub bottom_overlay_height: f32,
    pub zoom_scale: f32,
    pub tokens: BTreeMap<String, f32>,
}

impl EvaluationEnv {
    pub fn lookup(&self, var: &LayoutVar) -> f32 {
        match var {
            LayoutVar::BaseUnit => self.base_unit,
            LayoutVar::CardWidth => self.card_width,
            LayoutVar::DefaultCardHeight => self.default_card_height,
            LayoutVar::ViewportWidth => self.viewport_width,
            LayoutVar::ViewportHeight => self.viewport_height,
            LayoutVar::BottomOverlayHeight => self.bottom_overlay_height,
            LayoutVar::ZoomScale => self.zoom_scale,
            LayoutVar::Token(name) => self.tokens.get(name).copied().unwrap_or(0.0),
        }
    }
}

/// Declarative spatial constraint solved during canvas resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "constraint", rename_all = "snake_case")]
pub enum LayoutConstraint {
    /// Prevent any two cards on the canvas from overlapping within `min_gap_px`.
    NonOverlappingPlacements { min_gap_px: f32 },
    /// Enforce a minimum horizontal wire gutter between columns so relationship labels stay legible.
    MinimumWireGutter { min_gutter_px: f32 },
    /// Reserve bottom safe-scroll space for a floating bottom overlay/composer on the unified surface.
    OverlayExclusionSafeZone { extra_padding_px: f32 },
    /// Keep cards at or beyond the canvas margin unless panned.
    MinimumOriginMargin { min_x: f32, min_y: f32 },
}

/// Composable design profile controlling card geometry, gutters, semantic zoom, minimap, and constraints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignProfile {
    pub profile_id: String,
    pub label: String,
    pub base_unit_px: f32,
    pub card_width_expr: DesignExpression,
    pub default_card_height_px: f32,
    pub column_pitch_expr: DesignExpression,
    pub row_gap_expr: DesignExpression,
    pub margin_px: f32,
    pub port_anchor_y_px: f32,
    pub grid_spacing_px: f32,
    pub semantic_zoom_compact_threshold: f32,
    pub minimap_width_px: f32,
    pub minimap_height_px: f32,
    #[serde(default)]
    pub tokens: BTreeMap<String, f32>,
    pub constraints: Vec<LayoutConstraint>,
}

impl Default for DesignProfile {
    fn default() -> Self {
        Self::compact_task()
    }
}

impl DesignProfile {
    /// Default balanced task profile (`232px` cards, `98px` wire gutters -> `330px` column pitch).
    pub fn compact_task() -> Self {
        let mut tokens = BTreeMap::new();
        tokens.insert("wire_gutter".into(), 98.0);
        Self {
            profile_id: "compact_task".to_string(),
            label: "Compact task".to_string(),
            base_unit_px: 8.0,
            card_width_expr: DesignExpression::var(LayoutVar::BaseUnit)
                * DesignExpression::constant(29.0),
            default_card_height_px: 134.0,
            column_pitch_expr: DesignExpression::var(LayoutVar::CardWidth)
                + DesignExpression::var(LayoutVar::Token("wire_gutter".into())),
            row_gap_expr: DesignExpression::var(LayoutVar::BaseUnit)
                * DesignExpression::constant(2.0),
            margin_px: 16.0,
            port_anchor_y_px: 46.0,
            grid_spacing_px: 22.0,
            semantic_zoom_compact_threshold: 0.68,
            minimap_width_px: 154.0,
            minimap_height_px: 82.0,
            tokens,
            constraints: vec![
                LayoutConstraint::MinimumOriginMargin {
                    min_x: 16.0,
                    min_y: 16.0,
                },
                LayoutConstraint::MinimumWireGutter {
                    min_gutter_px: 90.0,
                },
                LayoutConstraint::NonOverlappingPlacements { min_gap_px: 14.0 },
                LayoutConstraint::OverlayExclusionSafeZone {
                    extra_padding_px: 36.0,
                },
            ],
        }
    }

    /// Roomier editorial profile (`284px` cards, `128px` wire gutters -> `412px` column pitch).
    pub fn spacious_editorial() -> Self {
        let mut tokens = BTreeMap::new();
        tokens.insert("wire_gutter".into(), 128.0);
        Self {
            profile_id: "spacious_editorial".to_string(),
            label: "Spacious editorial".to_string(),
            base_unit_px: 10.0,
            card_width_expr: DesignExpression::var(LayoutVar::BaseUnit)
                * DesignExpression::constant(28.4),
            default_card_height_px: 172.0,
            column_pitch_expr: DesignExpression::var(LayoutVar::CardWidth)
                + DesignExpression::var(LayoutVar::Token("wire_gutter".into())),
            row_gap_expr: DesignExpression::var(LayoutVar::BaseUnit)
                * DesignExpression::constant(3.2),
            margin_px: 28.0,
            port_anchor_y_px: 52.0,
            grid_spacing_px: 28.0,
            semantic_zoom_compact_threshold: 0.72,
            minimap_width_px: 248.0,
            minimap_height_px: 158.0,
            tokens,
            constraints: vec![
                LayoutConstraint::MinimumOriginMargin {
                    min_x: 24.0,
                    min_y: 24.0,
                },
                LayoutConstraint::MinimumWireGutter {
                    min_gutter_px: 120.0,
                },
                LayoutConstraint::NonOverlappingPlacements { min_gap_px: 24.0 },
                LayoutConstraint::OverlayExclusionSafeZone {
                    extra_padding_px: 48.0,
                },
            ],
        }
    }

    /// Dense topology/operations profile (`216px` cards, `92px` wire gutters -> `308px` column pitch).
    pub fn dense_topology() -> Self {
        let mut tokens = BTreeMap::new();
        tokens.insert("wire_gutter".into(), 92.0);
        Self {
            profile_id: "dense_topology".to_string(),
            label: "Dense topology".to_string(),
            base_unit_px: 6.0,
            card_width_expr: DesignExpression::var(LayoutVar::BaseUnit)
                * DesignExpression::constant(36.0),
            default_card_height_px: 132.0,
            column_pitch_expr: DesignExpression::var(LayoutVar::CardWidth)
                + DesignExpression::var(LayoutVar::Token("wire_gutter".into())),
            row_gap_expr: DesignExpression::var(LayoutVar::BaseUnit)
                * DesignExpression::constant(2.5),
            margin_px: 14.0,
            port_anchor_y_px: 40.0,
            grid_spacing_px: 18.0,
            semantic_zoom_compact_threshold: 0.60,
            minimap_width_px: 204.0,
            minimap_height_px: 132.0,
            tokens,
            constraints: vec![
                LayoutConstraint::MinimumOriginMargin {
                    min_x: 12.0,
                    min_y: 12.0,
                },
                LayoutConstraint::MinimumWireGutter {
                    min_gutter_px: 88.0,
                },
                LayoutConstraint::NonOverlappingPlacements { min_gap_px: 14.0 },
                LayoutConstraint::OverlayExclusionSafeZone {
                    extra_padding_px: 28.0,
                },
            ],
        }
    }
}

/// Actual rendered dimensions of a placed node measured by GPUI `on_prepaint`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MeasuredNodeSize {
    pub width: f32,
    pub height: f32,
}

/// Live viewport & element measurements fed into [`CanvasLayoutResolver`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasuredCanvasMetrics {
    pub viewport_width: f32,
    pub viewport_height: f32,
    /// Height of the floating bottom overlay (e.g. `ComposerView` on the unified canvas surface).
    pub bottom_overlay_height: f32,
    pub transform: ViewportTransform,
    pub measured_nodes: BTreeMap<PlacementId, MeasuredNodeSize>,
    /// Sizes a presenter asks for. A hinted width replaces the profile card width; a hinted height
    /// stands in only until the node is measured.
    #[serde(default)]
    pub size_hints: BTreeMap<PlacementId, MeasuredNodeSize>,
}

impl Default for MeasuredCanvasMetrics {
    fn default() -> Self {
        Self {
            viewport_width: 1280.0,
            viewport_height: 760.0,
            bottom_overlay_height: 0.0,
            transform: ViewportTransform::default(),
            measured_nodes: BTreeMap::new(),
            size_hints: BTreeMap::new(),
        }
    }
}

/// How the camera frames the whole graph when nobody has moved it by hand.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraFit {
    /// Space kept between the graph and the viewport edges, in screen pixels.
    pub padding_px: f32,
    pub max_zoom: f32,
}

impl Default for CameraFit {
    fn default() -> Self {
        Self {
            padding_px: 32.0,
            max_zoom: 1.25,
        }
    }
}

/// One explainable trace entry emitted by the layout & constraint solver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstraintResolutionTrace {
    pub rule: String,
    pub outcome: String,
}

/// Complete human- and machine-inspectable explanation of how a canvas layout resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolutionExplanation {
    pub profile_id: String,
    pub card_width_px: f32,
    pub card_width_formula: String,
    pub column_pitch_px: f32,
    pub column_pitch_formula: String,
    pub row_gap_px: f32,
    pub safe_bottom_clearance_px: f32,
    pub detail_level: SemanticDetailLevel,
    pub collision_adjustments: usize,
    pub traces: Vec<ConstraintResolutionTrace>,
}

/// Minimap projection for one node inside the persistent corner minimap.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinimapNodeProjection {
    pub placement_id: PlacementId,
    pub rect: CanvasRect,
    pub is_active: bool,
}

/// Complete resolved spatial layout for a [`CanvasRecord`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedCanvasLayout {
    pub card_width_px: f32,
    pub column_pitch_px: f32,
    pub row_gap_px: f32,
    pub port_anchor_y_px: f32,
    pub grid_spacing_px: f32,
    pub detail_level: SemanticDetailLevel,
    pub node_rects: BTreeMap<PlacementId, CanvasRect>,
    pub content_width_px: f32,
    pub content_height_px: f32,
    pub safe_bottom_clearance_px: f32,
    pub minimap_nodes: Vec<MinimapNodeProjection>,
    pub minimap_viewport_rect: CanvasRect,
    /// From the canvas to the minimap.
    pub minimap_transform: ViewportTransform,
    pub explanation: ResolutionExplanation,
}

impl ResolvedCanvasLayout {
    /// Smallest rectangle holding every node, or `None` for an empty canvas.
    pub fn content_bounds(&self) -> Option<CanvasRect> {
        union_of(self.node_rects.values())
    }

    /// Whether some node reaches outside the visible viewport.
    pub fn is_clipped(&self, metrics: &MeasuredCanvasMetrics) -> bool {
        self.content_bounds().is_some_and(|content| {
            let zoom = metrics.transform.zoom;
            let origin = metrics
                .transform
                .canvas_to_screen(CanvasPoint::new(content.x, content.y));
            origin.x < -1.0
                || origin.y < -1.0
                || origin.x + content.width * zoom > metrics.viewport_width + 1.0
                || origin.y + content.height * zoom > metrics.viewport_height + 1.0
        })
    }
}

fn union_of<'a>(rects: impl Iterator<Item = &'a CanvasRect>) -> Option<CanvasRect> {
    rects.copied().reduce(|a, b| a.union(&b))
}

/// Pure mathematical layout & constraint resolver.
pub struct CanvasLayoutResolver;

impl CanvasLayoutResolver {
    /// Suggest a collision-free logical canvas coordinate for a new card in `lane_column`
    /// (`0` = inputs/results, `1..` = steps), never wrapping modulo 4 onto existing cards.
    pub fn suggest_next_placement(
        canvas: &CanvasRecord,
        lane_column: usize,
        profile: &DesignProfile,
        metrics: &MeasuredCanvasMetrics,
    ) -> (CanvasPoint, ResolutionExplanation) {
        let resolved = Self::resolve(canvas, profile, metrics, None);
        let x = profile.margin_px + (lane_column as f32) * resolved.column_pitch_px;
        let card_w = resolved.card_width_px;
        let card_h = profile.default_card_height_px;
        let min_gap = profile
            .constraints
            .iter()
            .find_map(|c| match c {
                LayoutConstraint::NonOverlappingPlacements { min_gap_px } => Some(*min_gap_px),
                _ => None,
            })
            .unwrap_or(resolved.row_gap_px);

        let mut candidate_y = profile.margin_px;
        let existing: Vec<CanvasRect> = resolved.node_rects.values().copied().collect();
        let mut guard = 0usize;
        while guard < 2048 {
            let candidate = CanvasRect::new(x, candidate_y, card_w, card_h);
            if let Some(blocker) = existing
                .iter()
                .find(|r| candidate.intersects_with_gap(r, min_gap))
            {
                candidate_y = blocker.bottom() + resolved.row_gap_px.max(min_gap);
                guard += 1;
            } else {
                break;
            }
        }
        let mut explanation = resolved.explanation;
        explanation.traces.push(ConstraintResolutionTrace {
            rule: "suggest_next_placement".to_string(),
            outcome: format!(
                "lane={lane_column} resolved collision-free at ({x:.1}, {candidate_y:.1}) after {guard} step(s)"
            ),
        });
        (CanvasPoint::new(x, candidate_y), explanation)
    }

    /// Compute a viewport pan offset that centers `active_placement` inside the visible area
    /// above any bottom overlay exclusion zone.
    pub fn follow_active_node_transform(
        layout: &ResolvedCanvasLayout,
        active_placement: &PlacementId,
        metrics: &MeasuredCanvasMetrics,
    ) -> Option<ViewportTransform> {
        let rect = layout.node_rects.get(active_placement)?;
        let zoom = metrics.transform.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let usable_h = (metrics.viewport_height - metrics.bottom_overlay_height).max(160.0);
        let center = rect.center();
        let pan_x = metrics.viewport_width * 0.5 - center.x * zoom;
        let pan_y = usable_h * 0.5 - center.y * zoom;
        Some(ViewportTransform::new(pan_x, pan_y, zoom))
    }

    /// Centre `content` in the viewport at the largest zoom that shows all of it.
    pub fn fit_transform(
        content: CanvasRect,
        metrics: &MeasuredCanvasMetrics,
        fit: CameraFit,
    ) -> ViewportTransform {
        let room_w = (metrics.viewport_width - fit.padding_px * 2.0).max(1.0);
        let room_h = (metrics.viewport_height - fit.padding_px * 2.0).max(1.0);
        let zoom = (room_w / content.width.max(1.0))
            .min(room_h / content.height.max(1.0))
            .min(fit.max_zoom)
            .clamp(MIN_ZOOM, MAX_ZOOM);
        let center = content.center();
        ViewportTransform::new(
            metrics.viewport_width * 0.5 - center.x * zoom,
            metrics.viewport_height * 0.5 - center.y * zoom,
            zoom,
        )
    }

    /// Resolve all node rects, constraints, minimap projections, and explanations for `canvas`.
    pub fn resolve(
        canvas: &CanvasRecord,
        profile: &DesignProfile,
        metrics: &MeasuredCanvasMetrics,
        active_placement: Option<&PlacementId>,
    ) -> ResolvedCanvasLayout {
        let mut env = EvaluationEnv {
            base_unit: profile.base_unit_px,
            card_width: 246.0,
            default_card_height: profile.default_card_height_px,
            viewport_width: metrics.viewport_width,
            viewport_height: metrics.viewport_height,
            bottom_overlay_height: metrics.bottom_overlay_height,
            zoom_scale: metrics.transform.zoom,
            tokens: profile.tokens.clone(),
        };

        let (card_width_raw, card_width_formula) = profile.card_width_expr.evaluate(&env);
        let card_width_px = card_width_raw.max(160.0);
        env.card_width = card_width_px;

        let (mut column_pitch_px, column_pitch_formula) = profile.column_pitch_expr.evaluate(&env);
        let (row_gap_raw, _) = profile.row_gap_expr.evaluate(&env);
        let row_gap_px = row_gap_raw.max(12.0);

        let mut traces = Vec::new();
        let mut min_origin = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut non_overlap_gap: Option<f32> = None;
        let mut safe_bottom_clearance_px = metrics.bottom_overlay_height;

        for constraint in &profile.constraints {
            match *constraint {
                LayoutConstraint::MinimumOriginMargin { min_x, min_y } => {
                    min_origin = (min_x, min_y);
                    traces.push(ConstraintResolutionTrace {
                        rule: "minimum_origin_margin".to_string(),
                        outcome: format!("min_origin=({min_x:.1}, {min_y:.1})"),
                    });
                }
                LayoutConstraint::MinimumWireGutter { min_gutter_px } => {
                    let required_pitch = card_width_px + min_gutter_px;
                    if column_pitch_px < required_pitch {
                        column_pitch_px = required_pitch;
                        traces.push(ConstraintResolutionTrace {
                            rule: "minimum_wire_gutter".to_string(),
                            outcome: format!(
                                "widened column_pitch to {column_pitch_px:.1}px for {min_gutter_px:.1}px gutter"
                            ),
                        });
                    } else {
                        traces.push(ConstraintResolutionTrace {
                            rule: "minimum_wire_gutter".to_string(),
                            outcome: format!(
                                "satisfied ({:.1}px gutter >= {min_gutter_px:.1}px)",
                                column_pitch_px - card_width_px
                            ),
                        });
                    }
                }
                LayoutConstraint::NonOverlappingPlacements { min_gap_px } => {
                    non_overlap_gap = Some(min_gap_px);
                }
                LayoutConstraint::OverlayExclusionSafeZone { extra_padding_px } => {
                    safe_bottom_clearance_px = metrics.bottom_overlay_height + extra_padding_px;
                    traces.push(ConstraintResolutionTrace {
                        rule: "overlay_exclusion_safe_zone".to_string(),
                        outcome: format!(
                            "reserved {safe_bottom_clearance_px:.1}px bottom safe clearance (overlay={:.1}px + pad={extra_padding_px:.1}px)",
                            metrics.bottom_overlay_height
                        ),
                    });
                }
            }
        }

        let mut placed_list: Vec<(PlacementId, CanvasRect)> =
            Vec::with_capacity(canvas.placements.len());
        let mut collision_adjustments = 0usize;

        for pl in &canvas.placements {
            let measured = metrics.measured_nodes.get(&pl.placement_id);
            let hint = metrics.size_hints.get(&pl.placement_id);
            let (w, h) = match hint {
                Some(hint) => (hint.width, measured.map_or(hint.height, |m| m.height)),
                None => (
                    measured.map_or(card_width_px, |m| m.width.max(card_width_px)),
                    measured.map_or(profile.default_card_height_px, |m| m.height.max(64.0)),
                ),
            };
            let x = pl.position.x.max(min_origin.0);
            let mut y = pl.position.y.max(min_origin.1);

            if let Some(gap) = non_overlap_gap {
                // Measured sizes are whole device pixels, which are larger here the further the
                // camera is away. Without this allowance, zooming would nudge cards along.
                let enough = (gap - 1.0 / metrics.transform.zoom.max(MIN_ZOOM)).max(0.0);
                let mut guard = 0usize;
                while guard < 512 {
                    let candidate = CanvasRect::new(x, y, w, h);
                    if let Some((_, prior)) = placed_list
                        .iter()
                        .find(|(_, r)| candidate.intersects_with_gap(r, enough))
                    {
                        y = prior.bottom() + gap.max(row_gap_px);
                        collision_adjustments += 1;
                        guard += 1;
                    } else {
                        break;
                    }
                }
            }

            placed_list.push((pl.placement_id.clone(), CanvasRect::new(x, y, w, h)));
        }

        if let Some(gap) = non_overlap_gap {
            traces.push(ConstraintResolutionTrace {
                rule: "non_overlapping_placements".to_string(),
                outcome: format!(
                    "checked {} placement(s) with min_gap={gap:.1}px; adjustments={collision_adjustments}",
                    placed_list.len()
                ),
            });
        }

        let mut max_right = metrics.viewport_width.max(960.0);
        let mut max_bottom = (metrics.viewport_height - safe_bottom_clearance_px).max(480.0);
        let mut node_rects = BTreeMap::new();
        for (pid, rect) in &placed_list {
            max_right = max_right.max(rect.right() + profile.margin_px * 2.0);
            max_bottom = max_bottom.max(rect.bottom() + profile.margin_px * 2.0);
            node_rects.insert(pid.clone(), *rect);
        }

        let content_width_px = max_right;
        let content_height_px = max_bottom + safe_bottom_clearance_px;

        let detail_level = if metrics.transform.zoom < profile.semantic_zoom_compact_threshold {
            SemanticDetailLevel::CompactSummary
        } else {
            SemanticDetailLevel::FullDetail
        };

        // Project the graph's own bounds into the middle of the minimap.
        let world =
            union_of(node_rects.values()).unwrap_or(CanvasRect::new(0.0, 0.0, 800.0, 500.0));
        let pad = 8.0_f32;
        let inner_w = (profile.minimap_width_px - pad * 2.0).max(40.0);
        let inner_h = (profile.minimap_height_px - pad * 2.0).max(30.0);
        let scale = (inner_w / world.width.max(1.0)).min(inner_h / world.height.max(1.0));
        let shift_x = (profile.minimap_width_px - world.width * scale) * 0.5 - world.x * scale;
        let shift_y = (profile.minimap_height_px - world.height * scale) * 0.5 - world.y * scale;

        let minimap_nodes = placed_list
            .iter()
            .map(|(pid, r)| MinimapNodeProjection {
                placement_id: pid.clone(),
                rect: CanvasRect::new(
                    r.x * scale + shift_x,
                    r.y * scale + shift_y,
                    (r.width * scale).max(8.0),
                    (r.height * scale).max(5.0),
                ),
                is_active: active_placement == Some(pid),
            })
            .collect();

        // The visible region, clipped to the minimap so it never covers more than the map itself.
        let zoom = metrics.transform.zoom.max(MIN_ZOOM);
        let visible_h = (metrics.viewport_height - metrics.bottom_overlay_height).max(120.0);
        let left = -metrics.transform.pan_x / zoom * scale + shift_x;
        let top = -metrics.transform.pan_y / zoom * scale + shift_y;
        let edge = 2.0_f32;
        let clip = |start: f32, length: f32, limit: f32| {
            let from = start.clamp(edge, limit - edge - 8.0);
            let to = (start + length).clamp(from + 8.0, limit - edge);
            (from, to - from)
        };
        let (view_x, view_w) = clip(
            left,
            metrics.viewport_width / zoom * scale,
            profile.minimap_width_px,
        );
        let (view_y, view_h) = clip(top, visible_h / zoom * scale, profile.minimap_height_px);
        let minimap_viewport_rect = CanvasRect::new(view_x, view_y, view_w, view_h);

        let explanation = ResolutionExplanation {
            profile_id: profile.profile_id.clone(),
            card_width_px,
            card_width_formula,
            column_pitch_px,
            column_pitch_formula,
            row_gap_px,
            safe_bottom_clearance_px,
            detail_level,
            collision_adjustments,
            traces,
        };

        ResolvedCanvasLayout {
            card_width_px,
            column_pitch_px,
            row_gap_px,
            port_anchor_y_px: profile.port_anchor_y_px,
            grid_spacing_px: profile.grid_spacing_px,
            detail_level,
            node_rects,
            content_width_px,
            content_height_px,
            safe_bottom_clearance_px,
            minimap_nodes,
            minimap_viewport_rect,
            minimap_transform: ViewportTransform {
                pan_x: shift_x,
                pan_y: shift_y,
                zoom: scale,
            },
            explanation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{CanvasId, ObjectId, Revision};
    use crate::model::{CanvasMode, CanvasPlacement, PlacementTarget};

    fn empty_canvas() -> CanvasRecord {
        CanvasRecord {
            canvas_id: CanvasId::new("canvas-design-test"),
            title: "Design test".to_string(),
            space_id: None,
            placements: Vec::new(),
            connections: Vec::new(),
            context_mode: CanvasMode::Plan,
            revision: Revision(1),
            created_seq: 1,
            updated_seq: 1,
        }
    }

    #[test]
    fn fifth_and_sixth_cards_never_collide_with_first_card_and_profiles_change_geometry_explainably()
     {
        let mut canvas = empty_canvas();
        let compact = DesignProfile::compact_task();
        let metrics = MeasuredCanvasMetrics {
            bottom_overlay_height: 132.0,
            ..Default::default()
        };

        for ix in 0..6 {
            let (pos, _) =
                CanvasLayoutResolver::suggest_next_placement(&canvas, 0, &compact, &metrics);
            canvas.placements.push(CanvasPlacement {
                placement_id: PlacementId::new(format!("pl-{ix}")),
                target: PlacementTarget::Object {
                    object_id: ObjectId::new(format!("obj-{ix}")),
                },
                position: pos,
            });
        }

        let resolved_compact = CanvasLayoutResolver::resolve(&canvas, &compact, &metrics, None);
        assert_eq!(resolved_compact.explanation.collision_adjustments, 0);
        assert!(resolved_compact.safe_bottom_clearance_px >= 168.0);

        // Pairwise verify zero rectangle overlap among all 6 placed cards!
        let rects: Vec<CanvasRect> = resolved_compact.node_rects.values().copied().collect();
        assert_eq!(rects.len(), 6);
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(
                    !rects[i].intersects_with_gap(&rects[j], 1.0),
                    "card {i} ({:?}) must not overlap card {j} ({:?})",
                    rects[i],
                    rects[j]
                );
            }
        }

        // Switching to SpaciousEditorial widens card_width & column_pitch and resolves any induced overlap.
        let spacious = DesignProfile::spacious_editorial();
        let resolved_spacious = CanvasLayoutResolver::resolve(&canvas, &spacious, &metrics, None);
        assert!(resolved_spacious.card_width_px > resolved_compact.card_width_px);
        assert!(resolved_spacious.column_pitch_px > resolved_compact.column_pitch_px);
        let spacious_rects: Vec<CanvasRect> =
            resolved_spacious.node_rects.values().copied().collect();
        for i in 0..spacious_rects.len() {
            for j in (i + 1)..spacious_rects.len() {
                assert!(
                    !spacious_rects[i].intersects_with_gap(&spacious_rects[j], 1.0),
                    "spacious profile resolver must eliminate overlap between {i} and {j}"
                );
            }
        }

        // Zooming out below threshold switches semantic detail level to CompactSummary.
        let zoomed_out = MeasuredCanvasMetrics {
            transform: ViewportTransform::new(0.0, 0.0, 0.55),
            ..metrics
        };
        let resolved_zoomed = CanvasLayoutResolver::resolve(&canvas, &compact, &zoomed_out, None);
        assert_eq!(
            resolved_zoomed.detail_level,
            SemanticDetailLevel::CompactSummary
        );
    }
}
