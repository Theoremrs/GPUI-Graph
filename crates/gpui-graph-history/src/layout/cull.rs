//! Viewport culling and windowed materialization for repository-scale graphs (§8.6).
//!
//! Feeds `GraphCanvasView` only the visible range, selected anchor, boundary connectors,
//! and a bounded overscan while preserving identical stable node IDs across culling and remounting.

use std::collections::{HashMap, HashSet};

use super::{Layout, LayoutNode, Rect, VisibleSubgraph};

/// Precomputed value-only topology index derived once per projected [`Layout`].
///
/// Kept private inside [`IndexedLayout`] so callers cannot mutate `Layout::nodes` or
/// `Layout::edges` out from under the index.
#[derive(Debug, Clone, Default)]
struct CullingIndex {
    /// Stable node ID -> index into `Layout::nodes`.
    node_idx: HashMap<String, usize>,
    /// Per-edge resolved `(from_node_idx, to_node_idx)` matching `Layout::edges` order.
    edge_endpoints: Vec<Option<(usize, usize)>>,
    /// Per-node sorted ascending list of incident edge indices in `Layout::edges`.
    incident_edges: Vec<Vec<usize>>,
    /// Indices of nodes currently marked `selected == true`, in ascending order.
    selected_indices: Vec<usize>,
}

impl CullingIndex {
    fn build(layout: &Layout) -> Self {
        let mut node_idx = HashMap::with_capacity(layout.nodes.len());
        let mut selected_indices = Vec::new();
        for (i, node) in layout.nodes.iter().enumerate() {
            node_idx.insert(node.id.clone(), i);
            if node.selected {
                selected_indices.push(i);
            }
        }

        let mut incident_edges = vec![Vec::new(); layout.nodes.len()];
        let mut edge_endpoints = Vec::with_capacity(layout.edges.len());
        for (ei, edge) in layout.edges.iter().enumerate() {
            let endpoints = match (
                node_idx.get(edge.from.as_str()).copied(),
                node_idx.get(edge.to.as_str()).copied(),
            ) {
                (Some(fi), Some(ti)) => {
                    incident_edges[fi].push(ei);
                    if ti != fi {
                        incident_edges[ti].push(ei);
                    }
                    Some((fi, ti))
                }
                _ => None,
            };
            edge_endpoints.push(endpoints);
        }

        Self {
            node_idx,
            edge_endpoints,
            incident_edges,
            selected_indices,
        }
    }
}

/// Owned [`Layout`] paired with its projection-lifetime culling index.
///
/// Building this once per projection moves node-ID hashing and edge-adjacency indexing off the
/// interactive pan/zoom path while preventing stale index drift (since `layout` is private and
/// only exposed read-only or via [`Self::set_selected`]).
#[derive(Debug, Clone, Default)]
pub struct IndexedLayout {
    layout: Layout,
    index: CullingIndex,
}

impl IndexedLayout {
    /// Wrap a projected [`Layout`] and derive its culling topology index once.
    pub fn new(layout: Layout) -> Self {
        let index = CullingIndex::build(&layout);
        Self { layout, index }
    }

    /// Borrow the underlying [`Layout`] read-only.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Consume the wrapper and return the owned [`Layout`].
    pub fn into_layout(self) -> Layout {
        self.layout
    }

    /// O(1) lookup of a laid-out node by stable key.
    pub fn node(&self, key: &str) -> Option<&LayoutNode> {
        self.index.node_idx.get(key).map(|&i| &self.layout.nodes[i])
    }

    /// O(1) lookup of a node's horizontal x-coordinate by stable key.
    pub fn node_x(&self, key: &str) -> Option<f32> {
        self.node(key).map(|n| n.rect.x)
    }

    /// O(1) lookup of the first currently selected node.
    pub fn selected_node(&self) -> Option<&LayoutNode> {
        self.index
            .selected_indices
            .first()
            .map(|&i| &self.layout.nodes[i])
    }

    /// Update `node.selected` in place in O(1) without invalidating the topology index.
    pub fn set_selected(&mut self, key: &str) {
        for old_i in self.index.selected_indices.drain(..) {
            self.layout.nodes[old_i].selected = false;
        }
        if let Some(&new_i) = self.index.node_idx.get(key) {
            self.layout.nodes[new_i].selected = true;
            self.index.selected_indices.push(new_i);
        }
    }

    /// Cull using the precomputed topology index, preserving exact [`Layout::visible_window`]
    /// semantics (endpoint allowance order, edge ordering, selection, geometry, and captions).
    pub fn visible_window(
        &self,
        viewport: Option<Rect>,
        selected_key: Option<&str>,
        overscan: f32,
        max_nodes: usize,
    ) -> VisibleSubgraph {
        cull_with_index(
            &self.layout,
            &self.index,
            viewport,
            selected_key,
            overscan,
            max_nodes,
        )
    }
}

fn cull_with_index(
    layout: &Layout,
    index: &CullingIndex,
    viewport: Option<Rect>,
    selected_key: Option<&str>,
    overscan: f32,
    max_nodes: usize,
) -> VisibleSubgraph {
    let total_nodes = layout.nodes.len();
    let cap = max_nodes.max(1);

    if total_nodes <= cap && viewport.is_none() {
        return VisibleSubgraph {
            nodes: layout.nodes.clone(),
            edges: layout.edges.clone(),
            captions: layout.captions.clone(),
            total_nodes,
            culled_count: 0,
        };
    }

    // Determine focus center for priority ordering when capping extreme zoom-out or initial frame.
    let anchor_idx = selected_key
        .and_then(|k| index.node_idx.get(k).copied())
        .or_else(|| index.selected_indices.first().copied())
        .or_else(|| total_nodes.checked_sub(1));

    let focus_center = match viewport {
        Some(v) => v.center(),
        None => anchor_idx
            .map(|i| layout.nodes[i].rect.center())
            .unwrap_or_default(),
    };

    let expanded_view = viewport.map(|v| v.expanded(overscan.max(0.0)));

    let neighbor_cap = cap + 16;
    let mut kept_indices: HashSet<usize> = HashSet::with_capacity(neighbor_cap);

    // 1. Always preserve the selected anchor node (and its immediate boundary/neighbors).
    if let Some(a_idx) = anchor_idx {
        kept_indices.insert(a_idx);
    }

    // 2. Collect candidate indices inside the overscanned viewport (or all nodes if viewport is None).
    let mut candidates: Vec<(usize, f32)> = layout
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            if kept_indices.contains(i) {
                return false;
            }
            expanded_view.is_none_or(|view| n.rect.intersects(view))
        })
        .map(|(i, n)| {
            let c = n.rect.center();
            let dx = c.x - focus_center.x;
            let dy = c.y - focus_center.y;
            (i, dx * dx + dy * dy)
        })
        .collect();

    // Sort nearest to viewport center (or selected anchor) first; deterministic tie-break by index.
    candidates.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    for (idx, _) in candidates {
        if kept_indices.len() >= cap {
            break;
        }
        kept_indices.insert(idx);
    }

    // 3. Include immediate endpoint neighbors of kept edges (up to cap + small boundary allowance)
    //    in exact ascending `layout.edges` order, scanning only edges incident to `base_kept`.
    let base_kept = kept_indices.clone();
    let mut boundary_edges: Vec<usize> = Vec::new();
    for &ni in &base_kept {
        boundary_edges.extend_from_slice(&index.incident_edges[ni]);
    }
    boundary_edges.sort_unstable();
    boundary_edges.dedup();

    for ei in boundary_edges {
        if kept_indices.len() >= neighbor_cap {
            break;
        }
        if let Some((fi, ti)) = index.edge_endpoints[ei] {
            let f_in = base_kept.contains(&fi);
            let t_in = base_kept.contains(&ti);
            if f_in && !t_in {
                kept_indices.insert(ti);
            } else if t_in && !f_in {
                kept_indices.insert(fi);
            }
        }
    }

    // Preserve deterministic original layout order.
    let mut ordered_indices: Vec<usize> = kept_indices.iter().copied().collect();
    ordered_indices.sort_unstable();

    let nodes = ordered_indices
        .iter()
        .map(|&i| layout.nodes[i].clone())
        .collect::<Vec<_>>();

    // 4. Collect edges whose endpoints are both kept, scanning only edges incident to kept nodes
    //    and restoring exact ascending `layout.edges` order.
    let mut kept_edge_indices: Vec<usize> = Vec::new();
    for &ni in &ordered_indices {
        for &ei in &index.incident_edges[ni] {
            if let Some((fi, ti)) = index.edge_endpoints[ei]
                && kept_indices.contains(&fi)
                && kept_indices.contains(&ti)
            {
                kept_edge_indices.push(ei);
            }
        }
    }
    kept_edge_indices.sort_unstable();
    kept_edge_indices.dedup();

    let edges = kept_edge_indices
        .into_iter()
        .map(|ei| layout.edges[ei].clone())
        .collect();

    let captions = layout
        .captions
        .iter()
        .filter(|cap| {
            expanded_view.is_none_or(|view| {
                let r = Rect::new(cap.position.x - 80.0, cap.position.y - 16.0, 160.0, 32.0);
                r.intersects(view)
            })
        })
        .cloned()
        .collect();

    let culled_count = total_nodes.saturating_sub(nodes.len());
    VisibleSubgraph {
        nodes,
        edges,
        captions,
        total_nodes,
        culled_count,
    }
}

pub(super) fn cull_layout(
    layout: &Layout,
    viewport: Option<Rect>,
    selected_key: Option<&str>,
    overscan: f32,
    max_nodes: usize,
) -> VisibleSubgraph {
    let total_nodes = layout.nodes.len();
    let cap = max_nodes.max(1);

    if total_nodes <= cap && viewport.is_none() {
        return VisibleSubgraph {
            nodes: layout.nodes.clone(),
            edges: layout.edges.clone(),
            captions: layout.captions.clone(),
            total_nodes,
            culled_count: 0,
        };
    }

    let node_idx: HashMap<&str, usize> = layout
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();

    // Determine focus center for priority ordering when capping extreme zoom-out or initial frame.
    let anchor_idx = selected_key
        .and_then(|k| node_idx.get(k).copied())
        .or_else(|| layout.nodes.iter().position(|n| n.selected))
        .or_else(|| total_nodes.checked_sub(1));

    let focus_center = match viewport {
        Some(v) => v.center(),
        None => anchor_idx
            .map(|i| layout.nodes[i].rect.center())
            .unwrap_or_default(),
    };

    let expanded_view = viewport.map(|v| v.expanded(overscan.max(0.0)));

    let mut kept_indices: HashSet<usize> = HashSet::new();

    // 1. Always preserve the selected anchor node (and its immediate boundary/neighbors).
    if let Some(a_idx) = anchor_idx {
        kept_indices.insert(a_idx);
    }

    // 2. Collect candidate indices inside the overscanned viewport (or all nodes if viewport is None).
    let mut candidates: Vec<(usize, f32)> = layout
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            if kept_indices.contains(i) {
                return false;
            }
            expanded_view.is_none_or(|view| n.rect.intersects(view))
        })
        .map(|(i, n)| {
            let c = n.rect.center();
            let dx = c.x - focus_center.x;
            let dy = c.y - focus_center.y;
            (i, dx * dx + dy * dy)
        })
        .collect();

    // Sort nearest to viewport center (or selected anchor) first; deterministic tie-break by index.
    candidates.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    for (idx, _) in candidates {
        if kept_indices.len() >= cap {
            break;
        }
        kept_indices.insert(idx);
    }

    // 3. Include immediate endpoint neighbors of kept edges (up to cap + small boundary allowance)
    //    so wires crossing the viewport boundary remain properly anchored.
    let neighbor_cap = cap + 16;
    let base_kept = kept_indices.clone();
    for edge in &layout.edges {
        let from_i = node_idx.get(edge.from.as_str()).copied();
        let to_i = node_idx.get(edge.to.as_str()).copied();
        if let (Some(fi), Some(ti)) = (from_i, to_i) {
            let f_in = base_kept.contains(&fi);
            let t_in = base_kept.contains(&ti);
            if f_in && !t_in && kept_indices.len() < neighbor_cap {
                kept_indices.insert(ti);
            } else if t_in && !f_in && kept_indices.len() < neighbor_cap {
                kept_indices.insert(fi);
            }
        }
    }

    // Preserve deterministic original layout order.
    let mut ordered_indices: Vec<usize> = kept_indices.into_iter().collect();
    ordered_indices.sort_unstable();

    let kept_ids: HashSet<&str> = ordered_indices
        .iter()
        .map(|&i| layout.nodes[i].id.as_str())
        .collect();

    let nodes = ordered_indices
        .iter()
        .map(|&i| layout.nodes[i].clone())
        .collect::<Vec<_>>();

    let edges = layout
        .edges
        .iter()
        .filter(|e| kept_ids.contains(e.from.as_str()) && kept_ids.contains(e.to.as_str()))
        .cloned()
        .collect();

    let captions = layout
        .captions
        .iter()
        .filter(|cap| {
            expanded_view.is_none_or(|view| {
                let r = Rect::new(cap.position.x - 80.0, cap.position.y - 16.0, 160.0, 32.0);
                r.intersects(view)
            })
        })
        .cloned()
        .collect();

    let culled_count = total_nodes.saturating_sub(nodes.len());
    VisibleSubgraph {
        nodes,
        edges,
        captions,
        total_nodes,
        culled_count,
    }
}
