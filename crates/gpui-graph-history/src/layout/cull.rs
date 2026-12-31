//! Viewport culling and windowed materialization for repository-scale graphs (§8.6).
//!
//! Feeds `GraphCanvasView` only the visible range, selected anchor, boundary connectors,
//! and a bounded overscan while preserving identical stable node IDs across culling and remounting.

use std::collections::{HashMap, HashSet};

use super::{Layout, Rect, VisibleSubgraph};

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
