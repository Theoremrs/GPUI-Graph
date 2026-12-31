//! Commits lens projection (§3 Commits): strict topological ordering, first-parent mainline,
//! interval-reusing side lanes, multi-parent merge preservation, range folding, path-filtered gaps,
//! boundary markers, and oldest-first History rows.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque};

use crate::model::{
    Commit, RefKind, Snapshot, commit_key, parse_timestamp_epoch, strip_commit_key,
};
use crate::navigation::{Lens, Location};

use super::{
    BOUNDARY_NODE_HEIGHT, BOUNDARY_NODE_WIDTH, BoundaryKind, CANVAS_ORIGIN_X, CANVAS_ORIGIN_Y,
    COMMIT_NODE_HEIGHT, COMMIT_NODE_WIDTH, COMMIT_PITCH_X, COMMIT_PITCH_Y, COMMIT_PORT_Y, EdgeKind,
    FoldedRange, GAP_NODE_HEIGHT, GAP_NODE_WIDTH, Layout, LayoutEdge, LayoutNode, LayoutOptions,
    NodeKind, Point, RANGE_NODE_HEIGHT, RANGE_NODE_WIDTH, RangeCaption, Rect, RefBadge, RowMeta,
    compute_bounds,
};

pub(super) fn project_commits(
    snapshot: &Snapshot,
    loc: &Location,
    options: &LayoutOptions,
) -> Layout {
    if snapshot.commits.is_empty() {
        return Layout {
            lens: Lens::Commits,
            ..Layout::default()
        };
    }

    // 1. Index commits by raw OID (works even if caller skipped `snapshot.with_index()`).
    let commit_map: HashMap<&str, &Commit> = snapshot
        .commits
        .iter()
        .map(|c| (c.oid.as_str(), c))
        .collect();

    // 2. Build deterministic oldest-first topological order (parent strictly before child,
    //    immune to skewed clocks).
    let topo = topo_sort_commits(&snapshot.commits, &commit_map);
    let topo_pos: HashMap<&str, usize> = topo
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.as_str(), i))
        .collect();

    // 3. Determine effective tip and first-parent mainline spine.
    let tip_oid = resolve_tip(snapshot, &topo, &commit_map);
    let mainline_set = collect_first_parent_spine(&tip_oid, &commit_map);

    // 4. Build in-window child adjacency lists (deterministic order: mainline first, then topo pos).
    let mut children_map: HashMap<&str, Vec<&str>> = HashMap::with_capacity(topo.len());
    for c in &topo {
        for p in &c.parents {
            if commit_map.contains_key(p.as_str()) {
                children_map
                    .entry(p.as_str())
                    .or_default()
                    .push(c.oid.as_str());
            }
        }
    }
    for kids in children_map.values_mut() {
        kids.sort_by_key(|oid| {
            let on_main = usize::from(!mainline_set.contains(*oid));
            (
                on_main,
                topo_pos.get(*oid).copied().unwrap_or(usize::MAX),
                *oid,
            )
        });
        kids.dedup();
    }

    // 5. Apply traversal scopes (`first_parent` and `path`).
    let scope_oids =
        compute_scope_oids(&topo, &mainline_set, loc.first_parent, loc.path.as_deref());

    // 6. Compute longest-path columns across all commits in the snapshot so parent < child strictly.
    let full_columns = compute_columns(&topo, &commit_map);

    // 7. Assign lanes: mainline on lane 0, side chains in nearest available non-overlapping lane.
    let full_lanes = assign_lanes(
        &topo,
        &commit_map,
        &children_map,
        &mainline_set,
        &full_columns,
    );

    // 8. Build History rows (oldest-first in topological order, filtered matching scope,
    //    including folded members).
    let filtered_topo: Vec<&Commit> = topo
        .iter()
        .copied()
        .filter(|c| scope_oids.contains(c.oid.as_str()))
        .collect();

    // 9. Collect refs per commit and evidence-linked commits (structural anchors).
    let refs_by_oid = collect_refs_by_oid(snapshot);
    let evidence_oids = collect_evidence_oids(snapshot);

    // Build keyboard lineage maps for in-scope commits (preserving exact parent order).
    let mut commit_parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut commit_children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in &filtered_topo {
        let key = commit_key(&c.oid);
        let ps: Vec<String> = c
            .parents
            .iter()
            .filter(|p| scope_oids.contains(p.as_str()))
            .map(|p| commit_key(p))
            .collect();
        if !ps.is_empty() {
            commit_parents.insert(key.clone(), ps);
        }
        if let Some(kids) = children_map.get(c.oid.as_str()) {
            let cs: Vec<String> = kids
                .iter()
                .filter(|k| scope_oids.contains(**k))
                .map(|k| commit_key(k))
                .collect();
            if !cs.is_empty() {
                commit_children.insert(key, cs);
            }
        }
    }

    // 10. If a path filter is active, project with explicit FilteredGap nodes so nonadjacent
    //     commits NEVER become parent and child (§3.4).
    if loc.path.as_deref().is_some_and(|p| !p.trim().is_empty()) {
        return build_path_filtered_layout(
            snapshot,
            loc,
            &filtered_topo,
            &topo,
            &commit_map,
            &full_lanes,
            &refs_by_oid,
            &tip_oid,
            &children_map,
            commit_parents,
            commit_children,
            options,
        );
    }

    // 11. Detect natural foldable ranges (linear stretches of non-anchor commits >= fold_threshold).
    let selected_oid = strip_commit_key(&loc.key).or_else(|| {
        snapshot
            .evidence
            .iter()
            .find(|e| e.id == loc.key)
            .and_then(|e| e.commit.as_deref())
    });

    let anchors = collect_structural_anchors(
        &filtered_topo,
        &scope_oids,
        &children_map,
        &refs_by_oid,
        &evidence_oids,
        &tip_oid,
    );

    let natural_stretches = find_foldable_stretches(
        &filtered_topo,
        &scope_oids,
        &children_map,
        &anchors,
        &full_lanes,
        options.fold_threshold,
    );

    // Determine which stretches are expanded vs collapsed (and for massive stretches > max_inline_expand,
    // window around selected_oid so 41k-commit repos never explode).
    let mut folded_ranges: Vec<FoldedRange> = Vec::new();
    let mut hidden_by_range: HashMap<&str, &str> = HashMap::new();
    let mut visible_range_nodes: Vec<RangeSpec> = Vec::new();

    for stretch in &natural_stretches {
        let range_id = format!(
            "range:{}..{}",
            stretch.oids.first().expect("non-empty stretch"),
            stretch.oids.last().expect("non-empty stretch")
        );
        let explicitly_expanded = loc.expanded_ranges.contains(&range_id);
        let selected_pos = selected_oid.and_then(|sel| stretch.oids.iter().position(|o| *o == sel));
        let members: Vec<String> = stretch.oids.iter().map(|o| commit_key(o)).collect();

        if explicitly_expanded {
            folded_ranges.push(FoldedRange {
                id: range_id,
                members,
                before: stretch.before.map(commit_key),
                after: stretch.after.map(commit_key),
                lane: stretch.lane,
                expanded: true,
            });
            continue;
        }

        if let Some(pos) = selected_pos {
            if stretch.oids.len() <= options.max_inline_expand {
                // Expand the entire range so the selected commit and its full stretch are visible.
                folded_ranges.push(FoldedRange {
                    id: range_id,
                    members,
                    before: stretch.before.map(commit_key),
                    after: stretch.after.map(commit_key),
                    lane: stretch.lane,
                    expanded: true,
                });
                continue;
            }
            // Huge stretch: show a local window around `pos` and fold far left/right sub-stretches,
            // tracking each emitted sub-range in `folded_ranges` so metadata matches canvas nodes 1:1.
            let half = (options.max_inline_expand / 2).max(4);
            let win_start = pos.saturating_sub(half);
            let win_end = (pos + half + 1).min(stretch.oids.len());
            if win_start >= options.fold_threshold {
                let sub = &stretch.oids[..win_start];
                let sub_id = format!("range:{}..{}", sub[0], sub[sub.len() - 1]);
                let sub_members: Vec<String> = sub.iter().map(|o| commit_key(o)).collect();
                let sub_expanded = loc.expanded_ranges.contains(&sub_id);
                folded_ranges.push(FoldedRange {
                    id: sub_id.clone(),
                    members: sub_members,
                    before: stretch.before.map(commit_key),
                    after: Some(commit_key(stretch.oids[win_start])),
                    lane: stretch.lane,
                    expanded: sub_expanded,
                });
                if !sub_expanded {
                    visible_range_nodes.push(RangeSpec {
                        id: sub_id,
                        oids: sub.to_vec(),
                        before: stretch.before,
                        lane: stretch.lane,
                    });
                }
            }
            if stretch.oids.len().saturating_sub(win_end) >= options.fold_threshold {
                let sub = &stretch.oids[win_end..];
                let sub_id = format!("range:{}..{}", sub[0], sub[sub.len() - 1]);
                let sub_members: Vec<String> = sub.iter().map(|o| commit_key(o)).collect();
                let sub_expanded = loc.expanded_ranges.contains(&sub_id);
                folded_ranges.push(FoldedRange {
                    id: sub_id.clone(),
                    members: sub_members,
                    before: Some(commit_key(stretch.oids[win_end - 1])),
                    after: stretch.after.map(commit_key),
                    lane: stretch.lane,
                    expanded: sub_expanded,
                });
                if !sub_expanded {
                    visible_range_nodes.push(RangeSpec {
                        id: sub_id,
                        oids: sub.to_vec(),
                        before: Some(stretch.oids[win_end - 1]),
                        lane: stretch.lane,
                    });
                }
            }
            continue;
        }

        // Range stays collapsed.
        folded_ranges.push(FoldedRange {
            id: range_id.clone(),
            members,
            before: stretch.before.map(commit_key),
            after: stretch.after.map(commit_key),
            lane: stretch.lane,
            expanded: false,
        });
        visible_range_nodes.push(RangeSpec {
            id: range_id,
            oids: stretch.oids.clone(),
            before: stretch.before,
            lane: stretch.lane,
        });
    }

    for vr in &visible_range_nodes {
        for oid in &vr.oids {
            hidden_by_range.insert(oid, vr.id.as_str());
        }
    }

    // 12. Re-compress horizontal columns over the visible entities (visible commits + collapsed ranges)
    //     so collapsed 37-commit or 20,000-commit stretches occupy 1 compact column instead of huge blank space!
    let mut visible_entities: Vec<VisibleEntity<'_>> = Vec::new();
    let mut entity_index: HashMap<String, usize> = HashMap::new();

    for c in &filtered_topo {
        if hidden_by_range.contains_key(c.oid.as_str()) {
            continue;
        }
        let id = commit_key(&c.oid);
        let idx = visible_entities.len();
        entity_index.insert(id.clone(), idx);
        visible_entities.push(VisibleEntity::Commit {
            commit: c,
            id,
            lane: full_lanes.get(c.oid.as_str()).copied().unwrap_or(0),
            orig_col: full_columns.get(c.oid.as_str()).copied().unwrap_or(0),
        });
    }
    for vr in &visible_range_nodes {
        let idx = visible_entities.len();
        let orig_col = vr
            .oids
            .first()
            .and_then(|o| full_columns.get(o).copied())
            .unwrap_or(0);
        entity_index.insert(vr.id.clone(), idx);
        visible_entities.push(VisibleEntity::Range { spec: vr, orig_col });
    }

    // Build visible edges (solid GitParent for direct commits, RangeConnector around collapsed ranges).
    let mut raw_edges: Vec<(usize, usize, EdgeKind, String)> = Vec::new();
    let mut seen_edges: HashSet<String> = HashSet::new();

    for (to_idx, entity) in visible_entities.iter().enumerate() {
        match entity {
            VisibleEntity::Commit { commit, id, .. } => {
                for (p_idx, parent_oid) in commit.parents.iter().enumerate() {
                    if !scope_oids.contains(parent_oid.as_str()) {
                        continue;
                    }
                    if let Some(&range_id) = hidden_by_range.get(parent_oid.as_str()) {
                        // Incoming from a collapsed range.
                        if let Some(&from_idx) = entity_index.get(range_id) {
                            let edge_id = format!("range-out:{range_id}->{id}");
                            if seen_edges.insert(edge_id.clone()) {
                                raw_edges.push((
                                    from_idx,
                                    to_idx,
                                    EdgeKind::RangeConnector,
                                    edge_id,
                                ));
                            }
                        }
                    } else {
                        let parent_key = commit_key(parent_oid);
                        if let Some(&from_idx) = entity_index.get(&parent_key) {
                            let edge_id = format!("parent:{parent_oid}->{}#{p_idx}", commit.oid);
                            if seen_edges.insert(edge_id.clone()) {
                                raw_edges.push((
                                    from_idx,
                                    to_idx,
                                    EdgeKind::GitParent {
                                        parent_index: p_idx,
                                        is_first_parent: p_idx == 0,
                                    },
                                    edge_id,
                                ));
                            }
                        }
                    }
                }
            }
            VisibleEntity::Range { spec, .. } => {
                if let Some(before_oid) = spec.before {
                    let from_key = hidden_by_range
                        .get(before_oid)
                        .map(|r| (*r).to_string())
                        .unwrap_or_else(|| commit_key(before_oid));
                    if let Some(&from_idx) = entity_index.get(&from_key) {
                        let edge_id = format!("range-in:{from_key}->{}", spec.id);
                        if seen_edges.insert(edge_id.clone()) {
                            raw_edges.push((from_idx, to_idx, EdgeKind::RangeConnector, edge_id));
                        }
                    }
                }
            }
        }
    }

    // Topological longest-path columns over visible entities (strictly parent < child!).
    let vis_cols = compute_visible_columns(&visible_entities, &raw_edges);

    // Collect out-of-window boundary parents for visible commits.
    let mut boundary_nodes: Vec<LayoutNode> = Vec::new();
    let mut boundary_edges: Vec<LayoutEdge> = Vec::new();
    let mut placed_boundaries: HashMap<String, usize> = HashMap::new();
    let mut has_boundary = false;

    // If any visible root has an out-of-window parent, shift columns right by 1 to give column 0 to boundaries.
    for entity in &visible_entities {
        if let VisibleEntity::Commit { commit, .. } = entity
            && commit
                .parents
                .iter()
                .any(|p| !commit_map.contains_key(p.as_str()))
        {
            has_boundary = true;
            break;
        }
    }
    let col_offset = usize::from(has_boundary);

    // Normalize lanes so minimum lane sits cleanly below CANVAS_ORIGIN_Y.
    let min_lane = visible_entities
        .iter()
        .map(VisibleEntity::lane)
        .min()
        .unwrap_or(0);
    let lane_y = |lane: i32| -> f32 { CANVAS_ORIGIN_Y + (lane - min_lane) as f32 * COMMIT_PITCH_Y };

    let mut nodes: Vec<LayoutNode> = Vec::with_capacity(visible_entities.len() + 4);
    let mut edges: Vec<LayoutEdge> = Vec::with_capacity(raw_edges.len() + 4);
    let mut captions: Vec<RangeCaption> = Vec::new();

    // Emit visible commit & folded-range nodes.
    for (idx, entity) in visible_entities.iter().enumerate() {
        let col = vis_cols[idx] + col_offset;
        let x = CANVAS_ORIGIN_X + col as f32 * COMMIT_PITCH_X;
        let base_y = lane_y(entity.lane());
        match entity {
            VisibleEntity::Commit {
                commit, id, lane, ..
            } => {
                let short_oid: String = commit.oid.chars().take(7).collect();
                let refs = refs_by_oid
                    .get(commit.oid.as_str())
                    .cloned()
                    .unwrap_or_default();
                let has_in_window_children = children_map
                    .get(commit.oid.as_str())
                    .is_some_and(|kids| !kids.is_empty());
                let is_tip = commit.oid == tip_oid;
                let is_proposal_head = !is_tip && !has_in_window_children && *lane != 0;
                let label = if commit.label.is_empty() {
                    commit.git_subject.clone()
                } else {
                    commit.label.clone()
                };
                nodes.push(LayoutNode {
                    id: id.clone(),
                    kind: NodeKind::Commit {
                        oid: commit.oid.clone(),
                        short_oid: short_oid.clone(),
                        parent_count: commit.parents.len(),
                        is_merge: commit.parents.len() > 1,
                        is_tip,
                        is_proposal_head,
                        refs,
                    },
                    label,
                    sublabel: short_oid,
                    column: col,
                    lane: *lane,
                    rect: Rect::new(x, base_y, COMMIT_NODE_WIDTH, COMMIT_NODE_HEIGHT),
                    port_y: COMMIT_PORT_Y,
                    selected: loc.key == *id,
                });

                // Emit boundary markers for out-of-window parents.
                for (p_idx, parent_oid) in commit.parents.iter().enumerate() {
                    if commit_map.contains_key(parent_oid.as_str()) {
                        continue;
                    }
                    let b_kind = classify_boundary(parent_oid, snapshot, options);
                    let b_id = format!("boundary:{parent_oid}");
                    if !placed_boundaries.contains_key(&b_id) {
                        let b_col = col.saturating_sub(1);
                        let bx = CANVAS_ORIGIN_X
                            + b_col as f32 * COMMIT_PITCH_X
                            + (COMMIT_NODE_WIDTH - BOUNDARY_NODE_WIDTH) * 0.5;
                        let by = base_y + COMMIT_PORT_Y - BOUNDARY_NODE_HEIGHT * 0.5;
                        let short: String = parent_oid.chars().take(7).collect();
                        let label = match b_kind {
                            BoundaryKind::Shallow => "Shallow".to_string(),
                            BoundaryKind::Unavailable => "Unavailable".to_string(),
                            BoundaryKind::OffscreenContinuation => format!("…{short}"),
                        };
                        placed_boundaries.insert(b_id.clone(), boundary_nodes.len());
                        boundary_nodes.push(LayoutNode {
                            id: b_id.clone(),
                            kind: NodeKind::Boundary {
                                oid: parent_oid.clone(),
                                kind: b_kind,
                            },
                            label,
                            sublabel: short,
                            column: b_col,
                            lane: *lane,
                            rect: Rect::new(bx, by, BOUNDARY_NODE_WIDTH, BOUNDARY_NODE_HEIGHT),
                            port_y: BOUNDARY_NODE_HEIGHT * 0.5,
                            selected: false,
                        });
                    }
                    boundary_edges.push(LayoutEdge {
                        id: format!("boundary:{parent_oid}->{}#{p_idx}", commit.oid),
                        from: b_id,
                        to: id.clone(),
                        kind: EdgeKind::BoundaryStub { kind: b_kind },
                    });
                }
            }
            VisibleEntity::Range { spec, .. } => {
                let rx = x + (COMMIT_NODE_WIDTH - RANGE_NODE_WIDTH) * 0.5;
                let ry = base_y + COMMIT_PORT_Y - RANGE_NODE_HEIGHT * 0.5;
                let count = spec.oids.len();
                let first_oid = spec.oids.first().copied().unwrap_or_default().to_string();
                let last_oid = spec.oids.last().copied().unwrap_or_default().to_string();
                let label = format!("{count} commits");
                let sublabel = format!(
                    "{}..{}",
                    &first_oid[..first_oid.len().min(7)],
                    &last_oid[..last_oid.len().min(7)]
                );
                nodes.push(LayoutNode {
                    id: spec.id.clone(),
                    kind: NodeKind::FoldedRange {
                        range_id: spec.id.clone(),
                        count,
                        first_oid,
                        last_oid,
                    },
                    label,
                    sublabel,
                    column: col,
                    lane: spec.lane,
                    rect: Rect::new(rx, ry, RANGE_NODE_WIDTH, RANGE_NODE_HEIGHT),
                    port_y: RANGE_NODE_HEIGHT * 0.5,
                    selected: loc.key == spec.id,
                });
                captions.push(RangeCaption {
                    text: format!("{count} folded commits"),
                    position: Point::new(rx + RANGE_NODE_WIDTH * 0.5, ry - 20.0),
                    centred: true,
                });
            }
        }
    }

    // Emit visible edges.
    for (from_idx, to_idx, kind, id) in raw_edges {
        edges.push(LayoutEdge {
            id,
            from: visible_entities[from_idx].id().to_string(),
            to: visible_entities[to_idx].id().to_string(),
            kind,
        });
    }

    nodes.extend(boundary_nodes);
    edges.extend(boundary_edges);

    // Optional contextual caption for side proposal branch if present.
    if let Some(topic) = &snapshot.topic
        && let Some(topic_node) = nodes.iter().find(|n| n.id == commit_key(&topic.tip))
    {
        captions.push(RangeCaption {
            text: topic.label.clone(),
            position: Point::new(
                topic_node.rect.x + topic_node.rect.width * 0.5,
                topic_node.rect.y - 22.0,
            ),
            centred: true,
        });
    }

    // Shift horizontally if anchor_x requested (preserves horizontal anchor position across lenses).
    if let Some(target_x) = options.anchor_x
        && let Some(anchor_node) = nodes.iter().find(|n| n.id == loc.key)
    {
        let dx = target_x - anchor_node.rect.x;
        if dx.abs() > 0.5 {
            for node in &mut nodes {
                node.rect.x += dx;
            }
            for caption in &mut captions {
                caption.position.x += dx;
            }
        }
    }

    // Build History rows & RowMeta (oldest first, including folded members!).
    let mut rows = Vec::with_capacity(filtered_topo.len());
    let mut row_meta = Vec::with_capacity(filtered_topo.len());
    for c in &filtered_topo {
        let key = commit_key(&c.oid);
        let lane = full_lanes.get(c.oid.as_str()).copied().unwrap_or(0);
        let range_id = hidden_by_range
            .get(c.oid.as_str())
            .map(|r| (*r).to_string());
        rows.push(key.clone());
        row_meta.push(RowMeta {
            key,
            lane,
            is_side_lane: lane != 0,
            is_merge: c.parents.len() > 1,
            is_folded: range_id.is_some(),
            range_id,
        });
    }

    let bounds = compute_bounds(&nodes);
    Layout {
        lens: Lens::Commits,
        nodes,
        edges,
        ranges: folded_ranges,
        captions,
        rows,
        row_meta,
        empty_notice: None,
        commit_parents,
        commit_children,
        bounds,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_path_filtered_layout(
    snapshot: &Snapshot,
    loc: &Location,
    filtered_topo: &[&Commit],
    full_topo: &[&Commit],
    commit_map: &HashMap<&str, &Commit>,
    full_lanes: &HashMap<&str, i32>,
    refs_by_oid: &HashMap<&str, Vec<RefBadge>>,
    tip_oid: &str,
    children_map: &HashMap<&str, Vec<&str>>,
    commit_parents: BTreeMap<String, Vec<String>>,
    commit_children: BTreeMap<String, Vec<String>>,
    options: &LayoutOptions,
) -> Layout {
    let filter_set: HashSet<&str> = filtered_topo.iter().map(|c| c.oid.as_str()).collect();
    let min_lane = filtered_topo
        .iter()
        .map(|c| full_lanes.get(c.oid.as_str()).copied().unwrap_or(0))
        .min()
        .unwrap_or(0);
    let lane_y = |lane: i32| CANVAS_ORIGIN_Y + (lane - min_lane) as f32 * COMMIT_PITCH_Y;

    let mut nodes: Vec<LayoutNode> = Vec::new();
    let mut edges: Vec<LayoutEdge> = Vec::new();
    let mut captions: Vec<RangeCaption> = Vec::new();
    let mut col_of_oid: HashMap<&str, usize> = HashMap::new();

    if let Some(path) = loc.path.as_deref() {
        captions.push(RangeCaption {
            text: format!("Path scope · {path}"),
            position: Point::new(CANVAS_ORIGIN_X, CANVAS_ORIGIN_Y - 34.0),
            centred: false,
        });
    }

    // For each filtered commit, find nearest filtered ancestor(s) and count skipped commits.
    // Direct in-window parents get solid GitParent edges; skipped stretches get FilteredGap nodes!
    let mut col_cursor: usize = 0;
    let mut seen_gaps: HashSet<String> = HashSet::new();

    for c in filtered_topo {
        let lane = full_lanes.get(c.oid.as_str()).copied().unwrap_or(0);
        let id = commit_key(&c.oid);

        // Find nearest filtered ancestors along parent links.
        let mut needed_col = col_cursor;
        let mut pending_direct: Vec<(String, usize)> = Vec::new();
        let mut pending_gaps: Vec<(&str, usize)> = Vec::new();

        for (p_idx, p_oid) in c.parents.iter().enumerate() {
            if filter_set.contains(p_oid.as_str()) {
                if let Some(&p_col) = col_of_oid.get(p_oid.as_str()) {
                    needed_col = needed_col.max(p_col + 1);
                }
                pending_direct.push((p_oid.clone(), p_idx));
            } else if commit_map.contains_key(p_oid.as_str()) {
                // BFS upstream for nearest kept ancestor(s) and minimum skipped count.
                if let Some((anc, skipped)) =
                    nearest_filtered_ancestor(p_oid, commit_map, &filter_set, full_topo.len())
                {
                    if let Some(&a_col) = col_of_oid.get(anc) {
                        needed_col = needed_col.max(a_col + 2);
                    }
                    pending_gaps.push((anc, skipped));
                }
            }
        }

        // Emit FilteredGap nodes for nonadjacent ancestors (never fabricating direct parentage!).
        for (anc_oid, skipped) in pending_gaps {
            let gap_id = format!("gap:{anc_oid}..{}", c.oid);
            if seen_gaps.insert(gap_id.clone()) {
                let anc_col = col_of_oid.get(anc_oid).copied().unwrap_or(0);
                let gap_col = anc_col + 1;
                needed_col = needed_col.max(gap_col + 1);
                let gx = CANVAS_ORIGIN_X
                    + gap_col as f32 * COMMIT_PITCH_X
                    + (COMMIT_NODE_WIDTH - GAP_NODE_WIDTH) * 0.5;
                let gy = lane_y(lane) + COMMIT_PORT_Y - GAP_NODE_HEIGHT * 0.5;
                nodes.push(LayoutNode {
                    id: gap_id.clone(),
                    kind: NodeKind::FilteredGap {
                        from_oid: anc_oid.to_string(),
                        to_oid: c.oid.clone(),
                        skipped,
                    },
                    label: format!("{skipped} filtered"),
                    sublabel: format!(
                        "{}..{}",
                        &anc_oid[..anc_oid.len().min(7)],
                        &c.oid[..c.oid.len().min(7)]
                    ),
                    column: gap_col,
                    lane,
                    rect: Rect::new(gx, gy, GAP_NODE_WIDTH, GAP_NODE_HEIGHT),
                    port_y: GAP_NODE_HEIGHT * 0.5,
                    selected: false,
                });
                edges.push(LayoutEdge {
                    id: format!("gap-in:{anc_oid}->{gap_id}"),
                    from: commit_key(anc_oid),
                    to: gap_id.clone(),
                    kind: EdgeKind::FilteredContinuation,
                });
                edges.push(LayoutEdge {
                    id: format!("gap-out:{gap_id}->{}", c.oid),
                    from: gap_id,
                    to: id.clone(),
                    kind: EdgeKind::FilteredContinuation,
                });
            }
        }

        let col = needed_col;
        col_of_oid.insert(c.oid.as_str(), col);
        col_cursor = col_cursor.max(col + 1);

        let x = CANVAS_ORIGIN_X + col as f32 * COMMIT_PITCH_X;
        let base_y = lane_y(lane);
        let short_oid: String = c.oid.chars().take(7).collect();
        let refs = refs_by_oid.get(c.oid.as_str()).cloned().unwrap_or_default();
        let has_kids = children_map
            .get(c.oid.as_str())
            .is_some_and(|k| !k.is_empty());
        let label = if c.label.is_empty() {
            c.git_subject.clone()
        } else {
            c.label.clone()
        };
        nodes.push(LayoutNode {
            id: id.clone(),
            kind: NodeKind::Commit {
                oid: c.oid.clone(),
                short_oid: short_oid.clone(),
                parent_count: c.parents.len(),
                is_merge: c.parents.len() > 1,
                is_tip: c.oid == tip_oid,
                is_proposal_head: c.oid != tip_oid && !has_kids && lane != 0,
                refs,
            },
            label,
            sublabel: short_oid,
            column: col,
            lane,
            rect: Rect::new(x, base_y, COMMIT_NODE_WIDTH, COMMIT_NODE_HEIGHT),
            port_y: COMMIT_PORT_Y,
            selected: loc.key == id,
        });

        for (p_oid, p_idx) in pending_direct {
            edges.push(LayoutEdge {
                id: format!("parent:{p_oid}->{}#{p_idx}", c.oid),
                from: commit_key(&p_oid),
                to: id.clone(),
                kind: EdgeKind::GitParent {
                    parent_index: p_idx,
                    is_first_parent: p_idx == 0,
                },
            });
        }
    }

    if let Some(target_x) = options.anchor_x
        && let Some(anchor_node) = nodes.iter().find(|n| n.id == loc.key)
    {
        let dx = target_x - anchor_node.rect.x;
        if dx.abs() > 0.5 {
            for node in &mut nodes {
                node.rect.x += dx;
            }
            for caption in &mut captions {
                caption.position.x += dx;
            }
        }
    }

    let rows: Vec<String> = filtered_topo.iter().map(|c| commit_key(&c.oid)).collect();
    let row_meta: Vec<RowMeta> = filtered_topo
        .iter()
        .map(|c| {
            let lane = full_lanes.get(c.oid.as_str()).copied().unwrap_or(0);
            RowMeta {
                key: commit_key(&c.oid),
                lane,
                is_side_lane: lane != 0,
                is_merge: c.parents.len() > 1,
                is_folded: false,
                range_id: None,
            }
        })
        .collect();

    let bounds = compute_bounds(&nodes);
    let _ = snapshot;
    Layout {
        lens: Lens::Commits,
        nodes,
        edges,
        ranges: Vec::new(),
        captions,
        rows,
        row_meta,
        empty_notice: None,
        commit_parents,
        commit_children,
        bounds,
    }
}

fn nearest_filtered_ancestor<'a>(
    start_parent: &'a str,
    commit_map: &HashMap<&'a str, &'a Commit>,
    filter_set: &HashSet<&str>,
    max_visit: usize,
) -> Option<(&'a str, usize)> {
    let mut visited: HashSet<&str> = HashSet::new();
    let mut queue: VecDeque<(&str, usize)> = VecDeque::new();
    queue.push_back((start_parent, 1));
    visited.insert(start_parent);

    let mut visited_count = 0usize;
    while let Some((oid, skipped)) = queue.pop_front() {
        visited_count += 1;
        if visited_count > max_visit {
            break;
        }
        let Some(commit) = commit_map.get(oid) else {
            continue;
        };
        for p in &commit.parents {
            if filter_set.contains(p.as_str()) {
                return Some((commit_map[p.as_str()].oid.as_str(), skipped));
            }
            if commit_map.contains_key(p.as_str()) && visited.insert(p.as_str()) {
                queue.push_back((commit_map[p.as_str()].oid.as_str(), skipped + 1));
            }
        }
    }
    None
}

/// Strict Kahn's topological sort (oldest first): every in-window parent precedes its child,
/// independent of timestamps. Deterministic tie-break: `(committed_at, authored_at, oid)`.
fn topo_sort_commits<'a>(
    commits: &'a [Commit],
    commit_map: &HashMap<&'a str, &'a Commit>,
) -> Vec<&'a Commit> {
    let mut in_degree: HashMap<&'a str, usize> = HashMap::with_capacity(commits.len());
    let mut children: HashMap<&'a str, Vec<&'a str>> = HashMap::with_capacity(commits.len());

    for c in commits {
        let mut deg = 0usize;
        let mut seen_parents = HashSet::new();
        for p in &c.parents {
            if let Some(&parent) = commit_map.get(p.as_str())
                && seen_parents.insert(parent.oid.as_str())
            {
                deg += 1;
                children
                    .entry(parent.oid.as_str())
                    .or_default()
                    .push(c.oid.as_str());
            }
        }
        in_degree.insert(c.oid.as_str(), deg);
    }

    type TopoKey<'k> = (i64, &'k str, i64, &'k str, &'k str);
    let ready_key = |c: &'a Commit| -> TopoKey<'a> {
        (
            parse_timestamp_epoch(&c.committed_at).unwrap_or(i64::MAX),
            c.committed_at.as_str(),
            parse_timestamp_epoch(&c.authored_at).unwrap_or(i64::MAX),
            c.authored_at.as_str(),
            c.oid.as_str(),
        )
    };

    let mut ready: BinaryHeap<Reverse<TopoKey<'a>>> = BinaryHeap::new();
    for c in commits {
        if in_degree.get(c.oid.as_str()).copied().unwrap_or(0) == 0 {
            ready.push(Reverse(ready_key(c)));
        }
    }

    let mut ordered = Vec::with_capacity(commits.len());
    while let Some(Reverse((_, _, _, _, oid))) = ready.pop() {
        let c = commit_map[oid];
        ordered.push(c);
        if let Some(kids) = children.get(oid) {
            for &kid_oid in kids {
                if let Some(deg) = in_degree.get_mut(kid_oid) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        let kid = commit_map[kid_oid];
                        ready.push(Reverse(ready_key(kid)));
                    }
                }
            }
        }
    }

    // Defensive fallback if malformed input contained a cycle: append remaining deterministically.
    if ordered.len() < commits.len() {
        let placed: HashSet<&str> = ordered.iter().map(|c| c.oid.as_str()).collect();
        let mut rest: Vec<&Commit> = commits
            .iter()
            .filter(|c| !placed.contains(c.oid.as_str()))
            .collect();
        rest.sort_by_key(|c| ready_key(c));
        ordered.extend(rest);
    }

    ordered
}

fn resolve_tip<'a>(
    snapshot: &'a Snapshot,
    topo: &[&'a Commit],
    commit_map: &HashMap<&'a str, &'a Commit>,
) -> String {
    if !snapshot.tip.is_empty() && commit_map.contains_key(snapshot.tip.as_str()) {
        return snapshot.tip.clone();
    }
    topo.last().map(|c| c.oid.clone()).unwrap_or_default()
}

fn collect_first_parent_spine<'a>(
    tip_oid: &str,
    commit_map: &HashMap<&'a str, &'a Commit>,
) -> HashSet<&'a str> {
    let mut spine = HashSet::new();
    let mut cur = commit_map.get(tip_oid).copied();
    while let Some(commit) = cur {
        if !spine.insert(commit.oid.as_str()) {
            break;
        }
        cur = commit
            .parents
            .first()
            .and_then(|p| commit_map.get(p.as_str()).copied());
    }
    spine
}

fn compute_scope_oids<'a>(
    topo: &[&'a Commit],
    mainline: &HashSet<&'a str>,
    first_parent: bool,
    path_filter: Option<&str>,
) -> HashSet<&'a str> {
    let normalized_path = path_filter
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.trim_start_matches("./").trim_end_matches('/'));

    topo.iter()
        .copied()
        .filter(|c| !first_parent || mainline.contains(c.oid.as_str()))
        .filter(|c| match normalized_path {
            None => true,
            Some(filter) => commit_matches_path(c, filter),
        })
        .map(|c| c.oid.as_str())
        .collect()
}

fn commit_matches_path(commit: &Commit, filter: &str) -> bool {
    commit.comparisons.iter().any(|cmp| {
        cmp.paths.iter().any(|p| {
            let norm = p.trim_start_matches("./");
            norm == filter
                || norm.starts_with(&format!("{filter}/"))
                || norm.ends_with(&format!("/{filter}"))
        })
    })
}

fn compute_columns<'a>(
    topo: &[&'a Commit],
    commit_map: &HashMap<&'a str, &'a Commit>,
) -> HashMap<&'a str, usize> {
    let mut cols: HashMap<&'a str, usize> = HashMap::with_capacity(topo.len());
    for c in topo {
        let mut col = 0usize;
        for p in &c.parents {
            if let Some(&p_col) = cols.get(p.as_str()) {
                col = col.max(p_col + 1);
            }
        }
        let _ = commit_map;
        cols.insert(c.oid.as_str(), col);
    }
    cols
}

/// Assigns lane 0 to the first-parent mainline and packs side chains into the nearest
/// available non-overlapping lane (`-1, 1, -2, 2, ...`), reusing a lane ONLY after its
/// occupied column interval strictly ends (§3.2).
fn assign_lanes<'a>(
    topo: &[&'a Commit],
    commit_map: &HashMap<&'a str, &'a Commit>,
    children_map: &HashMap<&'a str, Vec<&'a str>>,
    mainline: &HashSet<&'a str>,
    columns: &HashMap<&'a str, usize>,
) -> HashMap<&'a str, i32> {
    let mut lanes: HashMap<&'a str, i32> = HashMap::with_capacity(topo.len());
    for &oid in mainline {
        lanes.insert(oid, 0);
    }

    // Group non-mainline commits into maximal first-parent side chains.
    let mut assigned: HashSet<&'a str> = mainline.clone();
    let mut chains: Vec<(usize, usize, String, Vec<&'a str>)> = Vec::new();

    // Start from side heads (commits with no unassigned child that has them as first parent)
    // in reverse topo order (newest to oldest) so chains follow natural branch lines.
    for &c in topo.iter().rev() {
        if assigned.contains(c.oid.as_str()) {
            continue;
        }
        let mut members = Vec::new();
        let mut cur = Some(c);
        while let Some(node) = cur {
            if !assigned.insert(node.oid.as_str()) {
                break;
            }
            members.push(node.oid.as_str());
            cur = node
                .parents
                .first()
                .and_then(|p| commit_map.get(p.as_str()).copied())
                .filter(|p| !assigned.contains(p.oid.as_str()));
        }
        members.reverse();
        if members.is_empty() {
            continue;
        }
        let min_col = members
            .iter()
            .filter_map(|o| columns.get(o).copied())
            .min()
            .unwrap_or(0);
        let mut max_col = members
            .iter()
            .filter_map(|o| columns.get(o).copied())
            .max()
            .unwrap_or(min_col);
        // Reserve interval up to any merge child that consumes the chain tip.
        if let Some(last) = members.last()
            && let Some(kids) = children_map.get(last)
        {
            for k in kids {
                if let Some(&k_col) = columns.get(k) {
                    max_col = max_col.max(k_col.saturating_sub(1));
                }
            }
        }
        let tip = members.last().copied().unwrap_or_default().to_string();
        chains.push((min_col, max_col, tip, members));
    }

    // Deterministic order: earliest start column, then earliest end column, then tip OID.
    chains.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));

    // Lane interval table: lane -> sorted occupied (start_col, end_col) intervals.
    let mut occupied: BTreeMap<i32, Vec<(usize, usize)>> = BTreeMap::new();
    for (start, end, _, members) in chains {
        let chosen = pick_nearest_lane(&occupied, start, end);
        occupied.entry(chosen).or_default().push((start, end));
        for oid in members {
            lanes.insert(oid, chosen);
        }
    }

    lanes
}

/// Candidate side lanes in nearest alternating order: `-1, 1, -2, 2, -3, 3, ...`.
fn pick_nearest_lane(
    occupied: &BTreeMap<i32, Vec<(usize, usize)>>,
    start: usize,
    end: usize,
) -> i32 {
    for dist in 1..=10_000_i32 {
        for candidate in [-dist, dist] {
            let intervals = occupied.get(&candidate);
            let free = intervals.is_none_or(|list| list.iter().all(|&(s, e)| end < s || start > e));
            if free {
                return candidate;
            }
        }
    }
    1
}

fn collect_refs_by_oid<'a>(snapshot: &'a Snapshot) -> HashMap<&'a str, Vec<RefBadge>> {
    let mut map: HashMap<&'a str, Vec<RefBadge>> = HashMap::new();
    for r in &snapshot.refs {
        map.entry(r.target.as_str()).or_default().push(RefBadge {
            name: r.name.clone(),
            short_name: r.short_name().to_string(),
            is_tag: matches!(r.kind, RefKind::Tag | RefKind::AnnotatedTag)
                || r.name.starts_with("refs/tags/"),
            is_head: r.is_head || r.name == "HEAD" || r.name == snapshot.selected_ref,
        });
    }
    for badges in map.values_mut() {
        badges.sort_by(|a, b| {
            (!a.is_head, &a.short_name, &a.name).cmp(&(!b.is_head, &b.short_name, &b.name))
        });
    }
    map
}

fn collect_evidence_oids(snapshot: &Snapshot) -> HashSet<String> {
    let mut set = HashSet::new();
    for e in &snapshot.evidence {
        if let Some(oid) = &e.commit {
            set.insert(oid.clone());
        }
    }
    for l in &snapshot.links {
        if let Some(oid) = strip_commit_key(&l.source_id) {
            set.insert(oid.to_string());
        }
        if let Some(oid) = strip_commit_key(&l.target_id) {
            set.insert(oid.to_string());
        }
    }
    set
}

fn collect_structural_anchors<'a>(
    filtered_topo: &[&'a Commit],
    scope_oids: &HashSet<&'a str>,
    children_map: &HashMap<&'a str, Vec<&'a str>>,
    refs_by_oid: &HashMap<&'a str, Vec<RefBadge>>,
    evidence_oids: &HashSet<String>,
    tip_oid: &str,
) -> HashSet<&'a str> {
    let mut anchors = HashSet::new();
    for &c in filtered_topo {
        let oid = c.oid.as_str();
        let in_parents = c
            .parents
            .iter()
            .filter(|p| scope_oids.contains(p.as_str()))
            .count();
        let in_children = children_map.get(oid).map_or(0, |k| {
            k.iter().filter(|id| scope_oids.contains(**id)).count()
        });
        let is_anchor = oid == tip_oid
            || c.parents.len() > 1
            || in_parents != 1
            || in_children != 1
            || refs_by_oid.contains_key(oid)
            || evidence_oids.contains(oid);
        if is_anchor {
            anchors.insert(oid);
        }
    }
    anchors
}

struct NaturalStretch<'a> {
    oids: Vec<&'a str>,
    before: Option<&'a str>,
    after: Option<&'a str>,
    lane: i32,
}

fn find_foldable_stretches<'a>(
    filtered_topo: &[&'a Commit],
    scope_oids: &HashSet<&'a str>,
    children_map: &HashMap<&'a str, Vec<&'a str>>,
    anchors: &HashSet<&'a str>,
    lanes: &HashMap<&'a str, i32>,
    fold_threshold: usize,
) -> Vec<NaturalStretch<'a>> {
    let threshold = fold_threshold.max(2);
    let commit_map: HashMap<&'a str, &'a Commit> =
        filtered_topo.iter().map(|c| (c.oid.as_str(), *c)).collect();
    let mut visited: HashSet<&'a str> = HashSet::new();
    let mut stretches = Vec::new();

    for &c in filtered_topo {
        let oid = c.oid.as_str();
        if anchors.contains(oid) || visited.contains(oid) {
            continue;
        }
        let lane = lanes.get(oid).copied().unwrap_or(0);
        // Walk back to the start of this non-anchor stretch on the same lane.
        let mut start = c;
        while let Some(p_oid) = start.parents.first().map(String::as_str) {
            if !scope_oids.contains(p_oid)
                || anchors.contains(p_oid)
                || lanes.get(p_oid).copied().unwrap_or(0) != lane
            {
                break;
            }
            if let Some(&prev) = commit_map.get(p_oid) {
                start = prev;
            } else {
                break;
            }
        }

        let before = start
            .parents
            .first()
            .map(String::as_str)
            .filter(|p| scope_oids.contains(*p));
        let mut oids = Vec::new();
        let mut cur = Some(start);
        let mut after = None;
        while let Some(node) = cur {
            let cur_oid = node.oid.as_str();
            if anchors.contains(cur_oid)
                || lanes.get(cur_oid).copied().unwrap_or(0) != lane
                || !visited.insert(cur_oid)
            {
                after = Some(cur_oid);
                break;
            }
            oids.push(cur_oid);
            let next_oid = children_map
                .get(cur_oid)
                .and_then(|kids| kids.iter().find(|k| scope_oids.contains(**k)).copied());
            match next_oid {
                Some(next)
                    if !anchors.contains(next) && lanes.get(next).copied().unwrap_or(0) == lane =>
                {
                    cur = commit_map.get(next).copied();
                }
                Some(next) => {
                    after = Some(next);
                    break;
                }
                None => break,
            }
        }

        if oids.len() >= threshold {
            stretches.push(NaturalStretch {
                oids,
                before,
                after,
                lane,
            });
        }
    }

    stretches
}

struct RangeSpec<'a> {
    id: String,
    oids: Vec<&'a str>,
    before: Option<&'a str>,
    lane: i32,
}

enum VisibleEntity<'a> {
    Commit {
        commit: &'a Commit,
        id: String,
        lane: i32,
        orig_col: usize,
    },
    Range {
        spec: &'a RangeSpec<'a>,
        orig_col: usize,
    },
}

impl<'a> VisibleEntity<'a> {
    fn id(&self) -> &str {
        match self {
            Self::Commit { id, .. } => id,
            Self::Range { spec, .. } => &spec.id,
        }
    }

    fn lane(&self) -> i32 {
        match self {
            Self::Commit { lane, .. } => *lane,
            Self::Range { spec, .. } => spec.lane,
        }
    }

    fn orig_col(&self) -> usize {
        match self {
            Self::Commit { orig_col, .. } | Self::Range { orig_col, .. } => *orig_col,
        }
    }
}

fn compute_visible_columns(
    entities: &[VisibleEntity<'_>],
    edges: &[(usize, usize, EdgeKind, String)],
) -> Vec<usize> {
    let n = entities.len();
    let mut in_deg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(from, to, _, _) in edges {
        adj[from].push(to);
        in_deg[to] += 1;
    }

    let mut ready: BinaryHeap<Reverse<(usize, usize)>> = BinaryHeap::new();
    for (i, &deg) in in_deg.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse((entities[i].orig_col(), i)));
        }
    }

    let mut cols = vec![0usize; n];
    while let Some(Reverse((_, u))) = ready.pop() {
        for &v in &adj[u] {
            cols[v] = cols[v].max(cols[u] + 1);
            in_deg[v] = in_deg[v].saturating_sub(1);
            if in_deg[v] == 0 {
                ready.push(Reverse((entities[v].orig_col(), v)));
            }
        }
    }
    cols
}

fn classify_boundary(
    parent_oid: &str,
    snapshot: &Snapshot,
    options: &LayoutOptions,
) -> BoundaryKind {
    if options.unavailable_parents.contains(parent_oid) {
        BoundaryKind::Unavailable
    } else if options.shallow_roots.contains(parent_oid) || snapshot.source.is_shallow {
        BoundaryKind::Shallow
    } else {
        BoundaryKind::OffscreenContinuation
    }
}
