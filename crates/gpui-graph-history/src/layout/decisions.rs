//! Decisions lens projection (§3 Decisions): evidence neighborhoods, dashed named links,
//! capped closed alternatives, cycle handling, timestamp-ordered rows, horizontal anchor
//! stability across lenses, and explicit empty-evidence notices.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use crate::model::{
    DecisionStatus, Evidence, EvidenceKind, Link, NO_LINKED_DECISIONS_MESSAGE, RelationKind,
    Snapshot, commit_key, parse_timestamp_epoch, strip_commit_key,
};
use crate::navigation::{Lens, Location};

use super::{
    CANVAS_ORIGIN_X, CANVAS_ORIGIN_Y, DECISION_NODE_HEIGHT, DECISION_NODE_WIDTH, DECISION_PITCH_X,
    DECISION_PITCH_Y, DECISION_PORT_Y, EdgeKind, Layout, LayoutEdge, LayoutNode, LayoutOptions,
    NodeKind, Point, RangeCaption, Rect, RowMeta, compute_bounds,
};

pub(super) fn project_decisions(
    snapshot: &Snapshot,
    loc: &Location,
    options: &LayoutOptions,
) -> Layout {
    // Respect source visibility scope (§7).
    let accessible_evidence: Vec<&Evidence> = if snapshot.source.visibility.is_accessible() {
        snapshot
            .evidence
            .iter()
            .filter(|e| e.visibility.is_accessible())
            .collect()
    } else {
        Vec::new()
    };

    let accessible_links: Vec<&Link> = if snapshot.source.visibility.is_accessible() {
        snapshot
            .links
            .iter()
            .filter(|l| l.visibility.is_accessible())
            .collect()
    } else {
        Vec::new()
    };

    // Order History rows for Decisions by recorded event time (`at`), keeping unknown times
    // labeled separately at the end, tie-broken deterministically by ID (§3).
    let ordered_evidence = order_evidence_oldest_first(&accessible_evidence);
    let rows: Vec<String> = ordered_evidence.iter().map(|e| e.id.clone()).collect();
    let row_meta: Vec<RowMeta> = ordered_evidence
        .iter()
        .map(|e| RowMeta {
            key: e.id.clone(),
            lane: 0,
            is_side_lane: false,
            is_merge: false,
            is_folded: false,
            range_id: None,
        })
        .collect();

    let ev_map: HashMap<&str, &Evidence> = accessible_evidence
        .iter()
        .map(|e| (e.id.as_str(), *e))
        .collect();

    // Determine anchor key and whether it connects to any evidence in this source.
    let anchor_key = if !loc.key.is_empty() {
        loc.key.clone()
    } else if let Some(first) = ordered_evidence.last() {
        first.id.clone()
    } else if !snapshot.tip.is_empty() {
        commit_key(&snapshot.tip)
    } else {
        String::new()
    };

    // Collect seed evidence IDs linked to `anchor_key` (directly or via `evidence.commit` / `links`).
    let seeds = collect_anchor_evidence(&anchor_key, &accessible_evidence, &accessible_links);

    if seeds.is_empty() {
        // Local commit (or unlinked commit like replayed `d5b6a7f`) with no linked evidence:
        // keep its anchor and state "No linked decisions in this source" without silently
        // choosing another commit (§3).
        return build_unlinked_anchor_layout(snapshot, loc, &anchor_key, rows, row_meta, options);
    }

    // BFS over explicit evidence links (cycle-safe!) up to `options.decision_depth`
    // to build the focused decision neighborhood around the anchor.
    let (reached_ev, component_links) =
        collect_evidence_neighborhood(&seeds, &ev_map, &accessible_links, options.decision_depth);

    // Build directed display edges (left -> right causal/chronological reading flow)
    // and detect cycles without duplicating any node!
    let mut adj: BTreeMap<String, Vec<(String, &Link)>> = BTreeMap::new();
    let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
    for id in &reached_ev {
        adj.entry(id.clone()).or_default();
        in_deg.entry(id.clone()).or_insert(0);
    }

    let mut display_links: Vec<(String, String, bool, &Link)> = Vec::new();
    let mut seen_pair: HashSet<(String, String, String)> = HashSet::new();

    for link in &component_links {
        let Some((left, right, reversed)) = orient_evidence_link(link, &ev_map) else {
            continue;
        };
        if !reached_ev.contains(&left) || !reached_ev.contains(&right) || left == right {
            continue;
        }
        let dedup = (left.clone(), right.clone(), link.relation.clone());
        if !seen_pair.insert(dedup) {
            continue;
        }
        display_links.push((left.clone(), right.clone(), reversed, link));
        adj.entry(left).or_default().push((right.clone(), link));
        *in_deg.entry(right).or_insert(0) += 1;
    }

    // Cycle-safe column assignment (Kahn's topo pass + fallback break on cyclic nodes).
    let (cols, back_edges) = assign_decision_columns(&reached_ev, &display_links, &ev_map);

    // Assign lanes: primary/merged/approved/reported chain on lane 0,
    // closed/withdrawn/duplicate/superseded/reverted alternatives above & below (-1, 1, -2, 2, ...).
    let lanes = assign_decision_lanes(&reached_ev, &cols, &ev_map, &seeds);

    let min_lane = lanes.values().copied().min().unwrap_or(0);
    let lane_y = |lane: i32| CANVAS_ORIGIN_Y + (lane - min_lane) as f32 * DECISION_PITCH_Y;

    let mut nodes: Vec<LayoutNode> = Vec::with_capacity(reached_ev.len());
    let mut sorted_ids: Vec<&String> = reached_ev.iter().collect();
    sorted_ids.sort_by_key(|id| {
        (
            cols.get(id.as_str()).copied().unwrap_or(0),
            lanes.get(id.as_str()).copied().unwrap_or(0),
            id.as_str(),
        )
    });

    // If anchor is a commit linked to one of these evidence nodes, mark that primary evidence node
    // or align its x with `anchor_x`.
    let anchor_primary = if ev_map.contains_key(anchor_key.as_str()) {
        Some(anchor_key.clone())
    } else {
        seeds.iter().next().cloned()
    };

    for id in sorted_ids {
        let Some(&ev) = ev_map.get(id.as_str()) else {
            continue;
        };
        let col = cols.get(id.as_str()).copied().unwrap_or(0);
        let lane = lanes.get(id.as_str()).copied().unwrap_or(0);
        let x = CANVAS_ORIGIN_X + col as f32 * DECISION_PITCH_X;
        let y = lane_y(lane);
        let status_enum = ev.decision_status();
        let is_closed = status_enum.is_closed_alternative();
        let sublabel = format_evidence_sublabel(ev);
        let selected = loc.key == ev.id
            || (anchor_primary.as_deref() == Some(ev.id.as_str()) && loc.key == anchor_key);
        nodes.push(LayoutNode {
            id: ev.id.clone(),
            kind: NodeKind::Evidence {
                evidence_id: ev.id.clone(),
                kind: ev.kind.clone(),
                status: ev.status.clone(),
                is_closed,
                is_link_only: ev.is_link_only(),
                at_kind: ev.at_kind.clone(),
                at: ev.at.clone(),
                commit_oid: ev.commit.clone(),
            },
            label: if ev.label.is_empty() {
                ev.id.clone()
            } else {
                ev.label.clone()
            },
            sublabel,
            column: col,
            lane,
            rect: Rect::new(x, y, DECISION_NODE_WIDTH, DECISION_NODE_HEIGHT),
            port_y: DECISION_PORT_Y,
            selected,
        });
    }

    // Emit ALL evidence links as dashed EdgeKind::Evidence (NEVER solid GitParent!).
    let mut edges: Vec<LayoutEdge> = Vec::with_capacity(display_links.len());
    for (idx, (from, to, reversed, link)) in display_links.iter().enumerate() {
        let from_closed = ev_map
            .get(from.as_str())
            .is_some_and(|e| e.decision_status().is_closed_alternative());
        let to_closed = ev_map
            .get(to.as_str())
            .is_some_and(|e| e.decision_status().is_closed_alternative());
        let is_cycle_back_edge = back_edges.contains(&(from.clone(), to.clone()));
        let capped = from_closed
            || to_closed
            || matches!(
                link.relation_kind(),
                RelationKind::ClosedInFavorOf | RelationKind::Supersedes
            );
        edges.push(LayoutEdge {
            id: format!("ev:{from}->{to}:{}#{idx}", link.relation),
            from: from.clone(),
            to: to.clone(),
            kind: EdgeKind::Evidence {
                relation: link.relation.clone(),
                label: directed_relation_label(&link.relation, link.relation_kind(), *reversed),
                capped,
                is_cycle_back_edge,
            },
        });
    }

    // Align horizontal anchor position when switching lenses (§3).
    if let Some(target_x) = options.anchor_x
        && let Some(align_id) = anchor_primary.as_deref()
        && let Some(anchor_node) = nodes.iter().find(|n| n.id == align_id)
    {
        let dx = target_x - anchor_node.rect.x;
        if dx.abs() > 0.5 {
            for node in &mut nodes {
                node.rect.x += dx;
            }
        }
    }

    let bounds = compute_bounds(&nodes);
    let captions = vec![RangeCaption {
        text: format!("Decisions · {}", snapshot.title),
        position: Point::new(
            bounds.map_or(CANVAS_ORIGIN_X, |b| b.x),
            CANVAS_ORIGIN_Y - 34.0,
        ),
        centred: false,
    }];

    Layout {
        lens: Lens::Decisions,
        nodes,
        edges,
        ranges: Vec::new(),
        captions,
        rows,
        row_meta,
        empty_notice: None,
        commit_parents: BTreeMap::new(),
        commit_children: BTreeMap::new(),
        bounds,
    }
}

fn build_unlinked_anchor_layout(
    snapshot: &Snapshot,
    loc: &Location,
    anchor_key: &str,
    rows: Vec<String>,
    row_meta: Vec<RowMeta>,
    options: &LayoutOptions,
) -> Layout {
    let mut nodes = Vec::new();
    let x = options.anchor_x.unwrap_or(CANVAS_ORIGIN_X);
    let y = CANVAS_ORIGIN_Y;

    if let Some(oid) = strip_commit_key(anchor_key)
        && let Some(commit) = snapshot.commits.iter().find(|c| c.oid == oid)
    {
        let short_oid: String = commit.oid.chars().take(7).collect();
        let label = if commit.label.is_empty() {
            commit.git_subject.clone()
        } else {
            commit.label.clone()
        };
        nodes.push(LayoutNode {
            id: commit_key(&commit.oid),
            kind: NodeKind::Commit {
                oid: commit.oid.clone(),
                short_oid: short_oid.clone(),
                parent_count: commit.parents.len(),
                is_merge: commit.parents.len() > 1,
                is_tip: commit.oid == snapshot.tip,
                is_proposal_head: false,
                refs: Vec::new(),
            },
            label,
            sublabel: short_oid,
            column: 0,
            lane: 0,
            rect: Rect::new(x, y, DECISION_NODE_WIDTH, DECISION_NODE_HEIGHT),
            port_y: DECISION_PORT_Y,
            selected: loc.key == commit_key(&commit.oid),
        });
    }

    let bounds = compute_bounds(&nodes);
    Layout {
        lens: Lens::Decisions,
        nodes,
        edges: Vec::new(),
        ranges: Vec::new(),
        captions: vec![RangeCaption {
            text: NO_LINKED_DECISIONS_MESSAGE.to_string(),
            position: Point::new(x, y - 34.0),
            centred: false,
        }],
        rows,
        row_meta,
        empty_notice: Some(NO_LINKED_DECISIONS_MESSAGE.to_string()),
        commit_parents: BTreeMap::new(),
        commit_children: BTreeMap::new(),
        bounds,
    }
}

fn order_evidence_oldest_first<'a>(records: &[&'a Evidence]) -> Vec<&'a Evidence> {
    let mut timed: Vec<(i64, &'a Evidence)> = Vec::new();
    let mut unknown: Vec<&'a Evidence> = Vec::new();
    for &ev in records {
        let is_unknown_kind = ev.at_kind.trim().eq_ignore_ascii_case("unknown");
        if let Some(epoch) = (!is_unknown_kind)
            .then(|| parse_timestamp_epoch(&ev.at))
            .flatten()
        {
            timed.push((epoch, ev));
        } else {
            unknown.push(ev);
        }
    }
    timed.sort_by(|(ea, a), (eb, b)| {
        (ea, a.at.as_str(), a.id.as_str()).cmp(&(eb, b.at.as_str(), b.id.as_str()))
    });
    unknown.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    let mut ordered: Vec<&'a Evidence> = timed.into_iter().map(|(_, ev)| ev).collect();
    ordered.extend(unknown);
    ordered
}

fn collect_anchor_evidence(
    anchor_key: &str,
    evidence: &[&Evidence],
    links: &[&Link],
) -> BTreeSet<String> {
    let ev_ids: HashSet<&str> = evidence.iter().map(|e| e.id.as_str()).collect();
    let mut seeds = BTreeSet::new();

    if ev_ids.contains(anchor_key) {
        seeds.insert(anchor_key.to_string());
    }

    if let Some(oid) = strip_commit_key(anchor_key) {
        for ev in evidence {
            if ev.commit.as_deref() == Some(oid) {
                seeds.insert(ev.id.clone());
            }
        }
        // Also check explicit links referencing `commit:<oid>` (e.g. proposal commit `13fc525`).
        for link in links {
            if link.source_id == anchor_key && ev_ids.contains(link.target_id.as_str()) {
                seeds.insert(link.target_id.clone());
            }
            if link.target_id == anchor_key && ev_ids.contains(link.source_id.as_str()) {
                seeds.insert(link.source_id.clone());
            }
        }
    } else if let Some(ev) = evidence.iter().find(|e| e.id == anchor_key) {
        // Also include sibling evidence sharing the same commit anchor.
        if let Some(oid) = &ev.commit {
            for other in evidence {
                if other.commit.as_deref() == Some(oid.as_str()) {
                    seeds.insert(other.id.clone());
                }
            }
        }
    }

    seeds
}

fn collect_evidence_neighborhood<'a>(
    seeds: &BTreeSet<String>,
    ev_map: &HashMap<&str, &'a Evidence>,
    links: &[&'a Link],
    max_depth: usize,
) -> (BTreeSet<String>, Vec<&'a Link>) {
    let mut visited: BTreeSet<String> = seeds.clone();
    let mut queue: VecDeque<(String, usize)> = seeds.iter().map(|s| (s.clone(), 0)).collect();

    // Build undirected adjacency across evidence IDs (bridging via shared commit/passage if needed).
    let mut neighbors: HashMap<&str, Vec<&str>> = HashMap::new();
    for link in links {
        if ev_map.contains_key(link.source_id.as_str())
            && ev_map.contains_key(link.target_id.as_str())
        {
            neighbors
                .entry(link.source_id.as_str())
                .or_default()
                .push(link.target_id.as_str());
            neighbors
                .entry(link.target_id.as_str())
                .or_default()
                .push(link.source_id.as_str());
        }
    }

    while let Some((cur, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        if let Some(adj) = neighbors.get(cur.as_str()) {
            let mut sorted_adj = adj.clone();
            sorted_adj.sort_unstable();
            sorted_adj.dedup();
            for next in sorted_adj {
                if visited.insert(next.to_string()) {
                    queue.push_back((next.to_string(), depth + 1));
                }
            }
        }
    }

    let component_links: Vec<&'a Link> = links
        .iter()
        .copied()
        .filter(|l| visited.contains(&l.source_id) && visited.contains(&l.target_id))
        .collect();

    (visited, component_links)
}

/// Orient a link into left-to-right reading order `(earlier_or_prereq, later_or_dependent, reversed)`.
/// When `reversed == true`, the display edge runs from `link.target_id` to `link.source_id`, so its
/// display label uses the converse/passive phrasing matching `from -> to`.
fn orient_evidence_link(
    link: &Link,
    ev_map: &HashMap<&str, &Evidence>,
) -> Option<(String, String, bool)> {
    if !ev_map.contains_key(link.source_id.as_str())
        || !ev_map.contains_key(link.target_id.as_str())
    {
        return None;
    }
    match link.relation_kind() {
        RelationKind::Addresses
        | RelationKind::Reviews
        | RelationKind::DependsOn
        | RelationKind::Reverts
        | RelationKind::Relands => Some((link.target_id.clone(), link.source_id.clone(), true)),
        _ => Some((link.source_id.clone(), link.target_id.clone(), false)),
    }
}

/// Cycle-safe topological column assignment; cyclic edges are recorded as back-edges.
fn assign_decision_columns(
    nodes: &BTreeSet<String>,
    edges: &[(String, String, bool, &Link)],
    ev_map: &HashMap<&str, &Evidence>,
) -> (HashMap<String, usize>, HashSet<(String, String)>) {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut in_deg: BTreeMap<&str, usize> = BTreeMap::new();
    for id in nodes {
        adj.entry(id.as_str()).or_default();
        in_deg.insert(id.as_str(), 0);
    }
    for (from, to, _, _) in edges {
        adj.entry(from.as_str()).or_default().push(to.as_str());
        *in_deg.entry(to.as_str()).or_insert(0) += 1;
    }

    let mut cols: HashMap<String, usize> = HashMap::with_capacity(nodes.len());
    let mut back_edges: HashSet<(String, String)> = HashSet::new();
    let mut remaining: BTreeSet<&str> = nodes.iter().map(String::as_str).collect();

    let order_key = |id: &str| -> (u8, i64, &str) {
        let ev = ev_map.get(id);
        let rank = ev.map_or(9, |e| kind_order(e.evidence_kind()));
        let epoch = ev
            .and_then(|e| parse_timestamp_epoch(&e.at))
            .unwrap_or(i64::MAX);
        let at = ev.map_or("", |e| e.at.as_str());
        (rank, epoch, at)
    };

    while !remaining.is_empty() {
        let mut ready: Vec<&str> = remaining
            .iter()
            .copied()
            .filter(|id| in_deg.get(id).copied().unwrap_or(0) == 0)
            .collect();

        if ready.is_empty() {
            // Cycle detected: break deterministically at earliest timestamp / kind / ID.
            let pick = remaining
                .iter()
                .copied()
                .min_by(|a, b| (order_key(a), *a).cmp(&(order_key(b), *b)))
                .expect("non-empty remaining");
            ready.push(pick);
        } else {
            ready.sort_by(|a, b| (order_key(a), *a).cmp(&(order_key(b), *b)));
        }

        for u in ready {
            if !remaining.remove(u) {
                continue;
            }
            let u_col = cols.entry(u.to_string()).or_insert(0);
            let cur_col = *u_col;
            if let Some(kids) = adj.get(u) {
                for &v in kids {
                    if !remaining.contains(v) {
                        // Points back to an already-placed node -> cycle back-edge!
                        back_edges.insert((u.to_string(), v.to_string()));
                        continue;
                    }
                    let next_col = cols.entry(v.to_string()).or_insert(0);
                    *next_col = (*next_col).max(cur_col + 1);
                    if let Some(deg) = in_deg.get_mut(v) {
                        *deg = deg.saturating_sub(1);
                    }
                }
            }
        }
    }

    (cols, back_edges)
}

fn kind_order(kind: EvidenceKind) -> u8 {
    match kind {
        EvidenceKind::Issue => 0,
        EvidenceKind::Proposal => 1,
        EvidenceKind::Comment => 2,
        EvidenceKind::Review => 3,
        EvidenceKind::Decision => 4,
        EvidenceKind::Outcome => 5,
        EvidenceKind::Reference => 6,
        EvidenceKind::Other(_) => 7,
    }
}

/// Place primary/active/landed items on lane 0 and alternatives above/below (`-1, 1, -2, 2, ...`).
fn assign_decision_lanes(
    nodes: &BTreeSet<String>,
    cols: &HashMap<String, usize>,
    ev_map: &HashMap<&str, &Evidence>,
    seeds: &BTreeSet<String>,
) -> HashMap<String, i32> {
    let mut by_col: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
    for id in nodes {
        let col = cols.get(id.as_str()).copied().unwrap_or(0);
        by_col.entry(col).or_default().push(id.as_str());
    }

    let mut lanes: HashMap<String, i32> = HashMap::with_capacity(nodes.len());
    for (_, mut group) in by_col {
        // Primary spine candidate first: non-closed, merged/landed/approved/reported, or anchor seed.
        group.sort_by_key(|id| {
            let ev = ev_map.get(id);
            let closed = ev.is_some_and(|e| e.decision_status().is_closed_alternative());
            let primary_status = ev.is_some_and(|e| {
                matches!(
                    e.decision_status(),
                    DecisionStatus::Merged
                        | DecisionStatus::Landed
                        | DecisionStatus::Approved
                        | DecisionStatus::Reported
                )
            });
            let is_seed = seeds.contains(*id);
            let epoch = ev
                .and_then(|e| parse_timestamp_epoch(&e.at))
                .unwrap_or(i64::MAX);
            let at = ev.map_or("", |e| e.at.as_str());
            (closed, !primary_status, !is_seed, epoch, at, *id)
        });

        let mut slots = vec![0i32];
        for dist in 1..=(group.len() as i32 + 1) {
            slots.push(-dist);
            slots.push(dist);
        }
        for (idx, id) in group.into_iter().enumerate() {
            lanes.insert(id.to_string(), slots[idx]);
        }
    }
    lanes
}

fn format_evidence_sublabel(ev: &Evidence) -> String {
    let status = ev.status.replace('_', " ");
    let at_part = if ev.at.trim().is_empty() || ev.at_kind.eq_ignore_ascii_case("unknown") {
        "time unknown".to_string()
    } else if !ev.at_kind.trim().is_empty() {
        ev.at_kind.clone()
    } else {
        String::new()
    };
    match (status.is_empty(), at_part.is_empty()) {
        (false, false) => format!("{status} · {at_part}"),
        (false, true) => status,
        (true, false) => at_part,
        (true, true) => ev.kind.clone(),
    }
}

fn directed_relation_label(raw: &str, kind: RelationKind, reversed: bool) -> String {
    if reversed {
        match kind {
            RelationKind::Addresses => return "addressed by".to_string(),
            RelationKind::Reviews => return "reviewed by".to_string(),
            RelationKind::DependsOn => return "prerequisite for".to_string(),
            RelationKind::Reverts => return "reverted by".to_string(),
            RelationKind::Relands => return "relanded by".to_string(),
            _ => {}
        }
    }
    raw.replace('_', " ")
}
