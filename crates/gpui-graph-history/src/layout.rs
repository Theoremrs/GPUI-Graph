//! Pure, GPUI-independent horizontal Git graph and Decisions layout engine (§2, §3, §8).
//!
//! Produces deterministic coordinates, interval-based lane assignments, foldable commit ranges,
//! filtered-gap markers, evidence/decision graphs, History row lists, and viewport-culled subgraphs
//! using stable object keys (`"commit:<full_oid>"`, `"range:<first>..<last>"`, evidence IDs).

mod commits;
mod cull;
mod decisions;

pub use cull::IndexedLayout;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::model::Snapshot;
use crate::navigation::{Lens, Location};

/// Default horizontal spacing between commit columns at 100% zoom (§2).
pub const COMMIT_PITCH_X: f32 = 112.0;
/// Default vertical spacing between commit lanes at 100% zoom (§2).
pub const COMMIT_PITCH_Y: f32 = 152.0;
/// Commit node footprint at 100% zoom (holds centered 56×56 illustration + direct caption).
pub const COMMIT_NODE_WIDTH: f32 = 96.0;
pub const COMMIT_NODE_HEIGHT: f32 = 96.0;
/// Vertical offset from node top to the silhouette midpoint where wires attach.
pub const COMMIT_PORT_Y: f32 = 32.0;

/// Default horizontal spacing between decision columns at 100% zoom (§2).
pub const DECISION_PITCH_X: f32 = 184.0;
/// Default vertical spacing between decision lanes at 100% zoom (§2).
pub const DECISION_PITCH_Y: f32 = 176.0;
/// Decision node footprint at 100% zoom (holds centered 72×72 illustration + title/status).
pub const DECISION_NODE_WIDTH: f32 = 152.0;
pub const DECISION_NODE_HEIGHT: f32 = 116.0;
/// Vertical offset from decision node top to the silhouette midpoint where wires attach.
pub const DECISION_PORT_Y: f32 = 40.0;

/// Compact folded-range node dimensions.
pub const RANGE_NODE_WIDTH: f32 = 112.0;
pub const RANGE_NODE_HEIGHT: f32 = 44.0;
/// Compact filtered-gap node dimensions.
pub const GAP_NODE_WIDTH: f32 = 108.0;
pub const GAP_NODE_HEIGHT: f32 = 36.0;
/// Boundary connector stub dimensions.
pub const BOUNDARY_NODE_WIDTH: f32 = 76.0;
pub const BOUNDARY_NODE_HEIGHT: f32 = 32.0;

/// Canvas origin padding so nothing clips at `(0, 0)`.
pub const CANVAS_ORIGIN_X: f32 = 64.0;
pub const CANVAS_ORIGIN_Y: f32 = 80.0;

/// Minimum length of a consecutive non-anchor linear commit stretch before folding.
/// Matches `zed.json` naturally: `selection` (max 5) & `clipboard` (max 7) stay open,
/// while `receipts` (37) and `highlights` (14, 11) fold cleanly.
pub const DEFAULT_FOLD_THRESHOLD: usize = 8;

/// Maximum members expanded inline when unfolding a single range around a selected commit
/// at repository scale (prevents mounting tens of thousands of nodes at once).
pub const DEFAULT_MAX_INLINE_EXPAND: usize = 64;

/// Default cap on simultaneously materialized canvas nodes during viewport culling.
pub const DEFAULT_MAX_VISIBLE_NODES: usize = 160;

/// 2D point in logical canvas units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Axis-aligned rectangle in logical canvas units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> f32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub const fn center(self) -> Point {
        Point::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub const fn expanded(self, margin: f32) -> Self {
        Self {
            x: self.x - margin,
            y: self.y - margin,
            width: self.width + margin * 2.0,
            height: self.height + margin * 2.0,
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x <= other.right()
            && self.right() >= other.x
            && self.y <= other.bottom()
            && self.bottom() >= other.y
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let r = self.right().max(other.right());
        let b = self.bottom().max(other.bottom());
        Self::new(x, y, r - x, b - y)
    }
}

/// Kind of boundary when a commit parent lies outside the active snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BoundaryKind {
    /// Parent exists beyond the loaded history window.
    OffscreenContinuation,
    /// Repository is a shallow clone and history stops here.
    Shallow,
    /// Object could not be read or is unavailable.
    Unavailable,
}

/// Semantic kind of a laid-out canvas node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Commit {
        oid: String,
        short_oid: String,
        parent_count: usize,
        is_merge: bool,
        is_tip: bool,
        is_proposal_head: bool,
        refs: Vec<RefBadge>,
    },
    FoldedRange {
        range_id: String,
        count: usize,
        first_oid: String,
        last_oid: String,
    },
    FilteredGap {
        from_oid: String,
        to_oid: String,
        skipped: usize,
    },
    Boundary {
        oid: String,
        kind: BoundaryKind,
    },
    Evidence {
        evidence_id: String,
        kind: String,
        status: String,
        is_closed: bool,
        is_link_only: bool,
        at_kind: String,
        at: String,
        commit_oid: Option<String>,
    },
}

/// Movable ref label attached to a commit node (multiple refs may share one commit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefBadge {
    pub name: String,
    pub short_name: String,
    pub is_tag: bool,
    pub is_head: bool,
}

/// One positioned node in the projected graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutNode {
    /// Stable object key (`"commit:<full_oid>"`, `"range:<first>..<last>"`, evidence ID, etc.).
    pub id: String,
    pub kind: NodeKind,
    /// Display title/caption (direct label, never used as join key).
    pub label: String,
    /// Optional concise secondary caption (e.g., short OID, status, count).
    pub sublabel: String,
    /// Logical horizontal column (older < newer).
    pub column: usize,
    /// Logical vertical lane (`0` = primary/mainline, negative = above, positive = below).
    pub lane: i32,
    /// Bounding box in logical canvas coordinates.
    pub rect: Rect,
    /// Y offset from `rect.y` to the wire port midpoint (left/right silhouette midpoint).
    pub port_y: f32,
    /// Whether this node is currently selected.
    pub selected: bool,
}

/// Semantic kind of a read-only graph edge (never an execution dependency).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeKind {
    /// Solid Git ancestry edge from parent (`from`) to child (`to`), preserving exact parent order.
    GitParent {
        parent_index: usize,
        is_first_parent: bool,
    },
    /// Solid edge entering or leaving a folded commit range.
    RangeConnector,
    /// Dashed continuation across a path-filtered gap (never implies direct parentage).
    FilteredContinuation,
    /// Dashed stub from an out-of-window / shallow / unavailable boundary parent.
    BoundaryStub { kind: BoundaryKind },
    /// Dashed, named evidence/decision relationship (§3 Decisions).
    Evidence {
        relation: String,
        label: String,
        /// Closed alternative receives a perpendicular end-cap.
        capped: bool,
        /// Back-edge closing a reference cycle.
        is_cycle_back_edge: bool,
    },
}

/// One read-only directed edge between two laid-out nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutEdge {
    /// Deterministic stable edge ID.
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

/// A consecutive linear stretch of commits collapsed into a single range node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldedRange {
    /// Stable range ID (`"range:<first_oid>..<last_oid>"`).
    pub id: String,
    /// All member commit keys (`"commit:<full_oid>"`) in oldest-first order.
    pub members: Vec<String>,
    /// Parent commit key immediately before the stretch (if in window).
    pub before: Option<String>,
    /// Child commit key immediately after the stretch (if in window).
    pub after: Option<String>,
    pub lane: i32,
    pub expanded: bool,
}

/// Contextual range or lane heading rendered on the canvas plane itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RangeCaption {
    pub text: String,
    pub position: Point,
    pub centred: bool,
}

/// Per-row metadata matching `Layout::rows` (for History side-lane indicators and badges).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowMeta {
    pub key: String,
    pub lane: i32,
    pub is_side_lane: bool,
    pub is_merge: bool,
    pub is_folded: bool,
    pub range_id: Option<String>,
}

/// Tuning knobs for projection (defaults match §2 measurements and `zed.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutOptions {
    /// Minimum linear non-anchor stretch length before folding.
    pub fold_threshold: usize,
    /// Max commits to expand inline around a selected commit in a huge stretch.
    pub max_inline_expand: usize,
    /// Optional X coordinate to keep the selected anchor horizontally aligned when switching lenses.
    pub anchor_x: Option<f32>,
    /// Known shallow root OIDs for the active local repository (distinguishes shallow boundaries).
    pub shallow_roots: BTreeSet<String>,
    /// Explicitly unavailable parent OIDs (distinguishes missing objects from offscreen continuations).
    pub unavailable_parents: BTreeSet<String>,
    /// Maximum depth of the focused decision neighborhood.
    pub decision_depth: usize,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            fold_threshold: DEFAULT_FOLD_THRESHOLD,
            max_inline_expand: DEFAULT_MAX_INLINE_EXPAND,
            anchor_x: None,
            shallow_roots: BTreeSet::new(),
            unavailable_parents: BTreeSet::new(),
            decision_depth: 4,
        }
    }
}

/// Complete projected graph for the active snapshot, lens, and scope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub lens: Lens,
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
    pub ranges: Vec<FoldedRange>,
    pub captions: Vec<RangeCaption>,
    /// Ordered stable keys for the History drawer (oldest first, filtered matching lens,
    /// including folded members).
    pub rows: Vec<String>,
    /// Parallel metadata for `rows`.
    pub row_meta: Vec<RowMeta>,
    /// Explicit notice when Decisions has no linked evidence for the anchor/source.
    pub empty_notice: Option<String>,
    /// Ordered parent commit keys (for keyboard lineage navigation `←` / merge parent pickers).
    pub commit_parents: BTreeMap<String, Vec<String>>,
    /// Ordered child commit keys (for keyboard lineage navigation `→`).
    pub commit_children: BTreeMap<String, Vec<String>>,
    /// Total bounding box of all laid-out nodes.
    pub bounds: Option<Rect>,
}

/// Viewport-culled subset of a [`Layout`] ready to mount in `GraphCanvasView`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VisibleSubgraph {
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
    pub captions: Vec<RangeCaption>,
    pub total_nodes: usize,
    pub culled_count: usize,
}

/// Project a [`Snapshot`] for the given [`Location`] using default options.
pub fn project(snapshot: &Snapshot, loc: &Location) -> Layout {
    project_with_options(snapshot, loc, &LayoutOptions::default())
}

/// Project a [`Snapshot`] for the given [`Location`] and [`LayoutOptions`].
pub fn project_with_options(
    snapshot: &Snapshot,
    loc: &Location,
    options: &LayoutOptions,
) -> Layout {
    match loc.lens {
        Lens::Commits => commits::project_commits(snapshot, loc, options),
        Lens::Decisions => decisions::project_decisions(snapshot, loc, options),
    }
}

/// Returns the canonical folded range ID containing `key` (if `key` lies inside a foldable stretch
/// of `snapshot` under `loc`). Used by Shell/Jump to expand only the necessary range.
pub fn containing_range(snapshot: &Snapshot, loc: &Location, key: &str) -> Option<String> {
    let probe = Location {
        key: String::new(),
        lens: Lens::Commits,
        expanded_ranges: BTreeSet::new(),
        ..loc.clone()
    };
    let layout = project(snapshot, &probe);
    layout
        .ranges
        .into_iter()
        .find(|range| range.members.iter().any(|m| m == key))
        .map(|range| range.id)
}

impl Layout {
    /// Look up a laid-out node by stable key.
    pub fn node(&self, key: &str) -> Option<&LayoutNode> {
        self.nodes.iter().find(|n| n.id == key)
    }

    /// Returns the horizontal center or x-coordinate of a node by key (for cross-lens alignment).
    pub fn node_x(&self, key: &str) -> Option<f32> {
        self.node(key).map(|n| n.rect.x)
    }

    /// Returns the collapsed range containing `key`, if `key` is currently folded.
    pub fn folded_range_for(&self, key: &str) -> Option<&FoldedRange> {
        self.ranges
            .iter()
            .find(|r| !r.expanded && r.members.iter().any(|m| m == key))
    }

    /// Returns true if `key` is currently hidden inside a collapsed range.
    pub fn is_folded(&self, key: &str) -> bool {
        self.folded_range_for(key).is_some()
    }

    /// IDs of all currently collapsed ranges.
    pub fn collapsed_ranges(&self) -> Vec<String> {
        self.ranges
            .iter()
            .filter(|r| !r.expanded)
            .map(|r| r.id.clone())
            .collect()
    }

    /// First parent key in-window for keyboard `←` lineage navigation.
    pub fn first_parent_key(&self, key: &str) -> Option<String> {
        self.commit_parents.get(key)?.first().cloned()
    }

    /// Ordered parent keys in-window (supports multi-parent merges).
    pub fn parent_keys(&self, key: &str) -> Vec<String> {
        self.commit_parents.get(key).cloned().unwrap_or_default()
    }

    /// Preferred child key in-window for keyboard `→` lineage navigation.
    pub fn first_child_key(&self, key: &str) -> Option<String> {
        self.commit_children.get(key)?.first().cloned()
    }

    /// Cull the layout to a bounded visible subgraph around `viewport` and `selected_key` (§8.6).
    pub fn visible_window(
        &self,
        viewport: Option<Rect>,
        selected_key: Option<&str>,
        overscan: f32,
        max_nodes: usize,
    ) -> VisibleSubgraph {
        cull::cull_layout(self, viewport, selected_key, overscan, max_nodes)
    }
}

pub(crate) fn compute_bounds(nodes: &[LayoutNode]) -> Option<Rect> {
    nodes
        .iter()
        .map(|n| n.rect)
        .reduce(|acc, rect| acc.union(rect))
}
