//! Thorough tests for `gpui_graph_history::layout`:
//! Commits projection, topological order with skewed clocks, interval lane reuse,
//! multi-parent merges, range folding/expansion, filtered gaps, boundary kinds,
//! Decisions projection (caps, cycles, empty evidence, horizontal anchor stability),
//! History row ordering, and 41,356-commit viewport culling.

use std::collections::{BTreeSet, HashMap};

use gpui_graph_history::example;
use gpui_graph_history::layout::{
    self, BoundaryKind, DEFAULT_MAX_VISIBLE_NODES, EdgeKind, IndexedLayout, LayoutEdge,
    LayoutOptions, NodeKind, Rect,
};
use gpui_graph_history::model::{
    Commit, Comparison, Evidence, Link, NO_LINKED_DECISIONS_MESSAGE, Ref, Snapshot, commit_key,
};
use gpui_graph_history::navigation::{Lens, Location};

fn make_oid(n: u32) -> String {
    format!("{n:040x}")
}

fn make_commit(oid: &str, parents: &[&str], at: &str, subject: &str) -> Commit {
    Commit {
        oid: oid.to_string(),
        tree: make_oid(999999),
        git_subject: subject.to_string(),
        label: subject.to_string(),
        author_display: "tester".to_string(),
        committed_at: at.to_string(),
        authored_at: at.to_string(),
        message: subject.to_string(),
        parents: parents.iter().map(|p| (*p).to_string()).collect(),
        ..Commit::default()
    }
}

#[test]
fn commits_topological_order_beats_skewed_clocks() {
    let parent_oid = make_oid(1);
    let child_oid = make_oid(2);
    // Skewed clock: child's timestamp is EARLIER than parent's!
    let snapshot = Snapshot {
        id: "test:skew".into(),
        repository: "test/skew".into(),
        title: "Skewed clocks".into(),
        tip: child_oid.clone(),
        selected_ref: "refs/heads/main".into(),
        commits: vec![
            make_commit(&child_oid, &[&parent_oid], "2026-01-01T00:00:00Z", "Child"),
            make_commit(&parent_oid, &[], "2026-12-31T23:59:59Z", "Parent"),
        ],
        ..Snapshot::default()
    };
    let loc = Location::history(&snapshot.id, commit_key(&child_oid));
    let laid = layout::project(&snapshot, &loc);

    let p_node = laid.node(&commit_key(&parent_oid)).expect("parent node");
    let c_node = laid.node(&commit_key(&child_oid)).expect("child node");
    assert!(
        p_node.column < c_node.column && p_node.rect.x < c_node.rect.x,
        "parent must strictly precede child even when child clock is earlier"
    );
    assert_eq!(
        laid.rows,
        vec![commit_key(&parent_oid), commit_key(&child_oid)],
        "History rows must be oldest-first in topological order"
    );
}

#[test]
fn commits_first_parent_spine_and_interval_lane_reuse() {
    // Mainline: 1 -> 2 -> 3 -> 4 -> 5 -> 6
    // Disjoint side branch A: 1 -> 10 -> 2 (merges at 2, interval ends at col 1)
    // Disjoint side branch B: 4 -> 20 -> 5 (starts after A ended -> must reuse A's lane!)
    // Overlapping side branch C: 1 -> 30 -> 3 (overlaps A -> must take a DIFFERENT lane!)
    let o = |n| make_oid(n);
    let mut commits = vec![
        make_commit(&o(1), &[], "2026-01-01T01:00:00Z", "m1"),
        make_commit(&o(10), &[&o(1)], "2026-01-01T02:00:00Z", "sideA"),
        make_commit(&o(30), &[&o(1)], "2026-01-01T02:30:00Z", "sideC"),
        make_commit(
            &o(2),
            &[&o(1), &o(10)],
            "2026-01-01T03:00:00Z",
            "m2 merge A",
        ),
        make_commit(
            &o(3),
            &[&o(2), &o(30)],
            "2026-01-01T04:00:00Z",
            "m3 merge C",
        ),
        make_commit(&o(4), &[&o(3)], "2026-01-01T05:00:00Z", "m4"),
        make_commit(&o(20), &[&o(4)], "2026-01-01T06:00:00Z", "sideB"),
        make_commit(
            &o(5),
            &[&o(4), &o(20)],
            "2026-01-01T07:00:00Z",
            "m5 merge B",
        ),
        make_commit(&o(6), &[&o(5)], "2026-01-01T08:00:00Z", "m6"),
    ];
    commits.reverse();
    let snapshot = Snapshot {
        id: "test:lanes".into(),
        tip: o(6),
        commits,
        ..Snapshot::default()
    };
    let loc = Location::history(&snapshot.id, commit_key(&o(6)));
    let laid = layout::project(&snapshot, &loc);

    for m in [1, 2, 3, 4, 5, 6] {
        assert_eq!(
            laid.node(&commit_key(&o(m))).unwrap().lane,
            0,
            "first-parent mainline commit m{m} must sit on lane 0"
        );
    }
    let lane_a = laid.node(&commit_key(&o(10))).unwrap().lane;
    let lane_c = laid.node(&commit_key(&o(30))).unwrap().lane;
    let lane_b = laid.node(&commit_key(&o(20))).unwrap().lane;
    assert_ne!(lane_a, 0);
    assert_ne!(lane_c, 0);
    assert_ne!(
        lane_a, lane_c,
        "overlapping side branches need distinct lanes"
    );
    assert_eq!(
        lane_b, lane_a,
        "side branch starting after previous lane's interval ended must reuse nearest lane"
    );
}

#[test]
fn commits_three_parent_merge_preserves_exact_parent_order() {
    let o = |n| make_oid(n);
    let snapshot = Snapshot {
        id: "test:octopus".into(),
        tip: o(10),
        commits: vec![
            make_commit(&o(1), &[], "2026-01-01T01:00:00Z", "root"),
            make_commit(&o(2), &[&o(1)], "2026-01-01T02:00:00Z", "p1"),
            make_commit(&o(3), &[&o(1)], "2026-01-01T03:00:00Z", "p2"),
            make_commit(&o(4), &[&o(1)], "2026-01-01T04:00:00Z", "p3"),
            make_commit(
                &o(10),
                &[&o(2), &o(3), &o(4)],
                "2026-01-01T05:00:00Z",
                "octopus",
            ),
        ],
        ..Snapshot::default()
    };
    let loc = Location::history(&snapshot.id, commit_key(&o(10)));
    let laid = layout::project(&snapshot, &loc);

    let merge_key = commit_key(&o(10));
    let mut parent_edges: Vec<(usize, &str)> = laid
        .edges
        .iter()
        .filter(|e| e.to == merge_key)
        .filter_map(|e| match e.kind {
            EdgeKind::GitParent { parent_index, .. } => Some((parent_index, e.from.as_str())),
            _ => None,
        })
        .collect();
    parent_edges.sort_by_key(|(idx, _)| *idx);
    assert_eq!(
        parent_edges,
        vec![
            (0, commit_key(&o(2)).as_str()),
            (1, commit_key(&o(3)).as_str()),
            (2, commit_key(&o(4)).as_str()),
        ]
    );
    assert_eq!(
        laid.parent_keys(&merge_key),
        vec![commit_key(&o(2)), commit_key(&o(3)), commit_key(&o(4))]
    );
}

#[test]
fn zed_selection_and_clipboard_cases_honor_parents_and_merges() {
    let before = example::selection(false);
    assert_eq!(before.commits.len(), 13, "pre-replay has 13 commits");
    let focus_key = commit_key("9bf75d543485f1778362fedf27faf245146da531");
    let proposal_tip = commit_key("bf8152b92378b69f35d541309de7635dbde65661");
    let loc = Location::history(&before.id, focus_key.clone());
    let laid = layout::project(&before, &loc);

    // 9bf75d5 has ONLY one parent (d551a5f); bf8152b is NOT a parent!
    let parents_of_focus = laid.parent_keys(&focus_key);
    assert_eq!(
        parents_of_focus,
        vec![commit_key("d551a5fd50ebb12188b2b168423a0832b4d56ac6")]
    );
    assert!(
        !laid
            .edges
            .iter()
            .any(|e| e.from == proposal_tip && e.to == focus_key),
        "proposal tip must never get a solid parent edge to landed commit"
    );
    assert_eq!(laid.rows.len(), 13);
    assert!(laid.ranges.is_empty(), "selection case stays unfolded");

    // Clipboard case preserves all 5 merges including fb3a190 with ordered parents.
    let clip = example::clipboard();
    let clip_loc = Location::history(
        &clip.id,
        commit_key("fb3a190a038404b56829b32a6cdcf40f2703f8ae"),
    );
    let clip_laid = layout::project(&clip, &clip_loc);
    let merge_nodes = clip_laid
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, NodeKind::Commit { is_merge: true, .. }))
        .count();
    assert_eq!(merge_nodes, 5, "all 5 merges preserved in clipboard case");
    assert_eq!(
        clip_laid.parent_keys(&commit_key("fb3a190a038404b56829b32a6cdcf40f2703f8ae")),
        vec![
            commit_key("0a2d2aa6845e5866e9e4304417b670c378f62485"),
            commit_key("40980edffe5f32e8b1e655df7afa03f696169864"),
        ]
    );
}

#[test]
fn zed_receipts_folds_37_commits_and_expands_on_toggle_or_selection() {
    let receipts = example::receipts();
    assert_eq!(receipts.commits.len(), 40);
    let tip_key = commit_key(&receipts.tip);
    let interior_key = commit_key("0943bcb76cd57b06f35bb8ef7885368e24205527");

    // 1. Default view at tip folds the 37 intervening commits between c66312b and d67bbfd.
    let loc = Location::history(&receipts.id, tip_key);
    let folded = layout::project(&receipts, &loc);
    assert_eq!(
        folded.rows.len(),
        40,
        "History rows still include all 40 folded members"
    );
    assert_eq!(folded.collapsed_ranges().len(), 1);
    let range = &folded.ranges[0];
    assert_eq!(range.members.len(), 37);
    assert!(!range.expanded);
    assert!(folded.is_folded(&interior_key));
    assert!(folded.node(&range.id).is_some(), "range pill node mounted");
    assert!(
        folded.node(&interior_key).is_none(),
        "folded member not mounted while collapsed"
    );

    // 2. Selecting the interior commit (e.g. via search `type:commit 0943bcb`) automatically unfolds it.
    let loc_hit = Location::history(&receipts.id, interior_key.clone());
    let unfolded_by_hit = layout::project(&receipts, &loc_hit);
    assert!(!unfolded_by_hit.is_folded(&interior_key));
    assert!(
        unfolded_by_hit.node(&interior_key).is_some(),
        "selected commit must never be hidden inside a collapsed range"
    );

    // 3. Expanding the range by ID restores all 37 members and exact parent edges.
    let mut loc_exp = loc;
    loc_exp.expanded_ranges.insert(range.id.clone());
    let expanded = layout::project(&receipts, &loc_exp);
    assert!(expanded.collapsed_ranges().is_empty());
    for member in &range.members {
        assert!(expanded.node(member).is_some(), "member {member} restored");
    }
}

#[test]
fn path_filter_retains_gap_and_never_fabricates_parent_child() {
    let o = |n| make_oid(n);
    let mut c1 = make_commit(&o(1), &[], "2026-01-01T01:00:00Z", "touch a");
    c1.comparisons = vec![Comparison {
        parent: String::new(),
        paths: vec!["src/target.rs".into()],
        added: 5,
        deleted: 0,
        ..Comparison::default()
    }];
    let mut c2 = make_commit(&o(2), &[&o(1)], "2026-01-01T02:00:00Z", "other 1");
    c2.comparisons = vec![Comparison {
        parent: o(1),
        paths: vec!["src/other.rs".into()],
        ..Comparison::default()
    }];
    let mut c3 = make_commit(&o(3), &[&o(2)], "2026-01-01T03:00:00Z", "other 2");
    c3.comparisons = vec![Comparison {
        parent: o(2),
        paths: vec!["src/other.rs".into()],
        ..Comparison::default()
    }];
    let mut c4 = make_commit(&o(4), &[&o(3)], "2026-01-01T04:00:00Z", "touch a again");
    c4.comparisons = vec![Comparison {
        parent: o(3),
        paths: vec!["src/target.rs".into()],
        added: 2,
        deleted: 1,
        ..Comparison::default()
    }];

    let snapshot = Snapshot {
        id: "test:path".into(),
        tip: o(4),
        commits: vec![c1, c2, c3, c4],
        ..Snapshot::default()
    };
    let mut loc = Location::history(&snapshot.id, commit_key(&o(4)));
    loc.path = Some("src/target.rs".into());
    let laid = layout::project(&snapshot, &loc);

    assert_eq!(laid.rows, vec![commit_key(&o(1)), commit_key(&o(4))]);
    assert!(
        !laid.edges.iter().any(|e| {
            e.from == commit_key(&o(1))
                && e.to == commit_key(&o(4))
                && matches!(e.kind, EdgeKind::GitParent { .. })
        }),
        "filtering must NEVER fabricate a direct GitParent edge between nonadjacent commits"
    );
    let gap = laid
        .nodes
        .iter()
        .find(|n| matches!(n.kind, NodeKind::FilteredGap { skipped: 2, .. }))
        .expect("FilteredGap node with exact skipped count");
    assert!(laid.edges.iter().any(|e| {
        e.from == commit_key(&o(1))
            && e.to == gap.id
            && matches!(e.kind, EdgeKind::FilteredContinuation)
    }));
    assert!(laid.edges.iter().any(|e| {
        e.from == gap.id
            && e.to == commit_key(&o(4))
            && matches!(e.kind, EdgeKind::FilteredContinuation)
    }));
}

#[test]
fn first_parent_and_boundary_kinds() {
    let outside_shallow = make_oid(99);
    let o1 = make_oid(1);
    let o2 = make_oid(2);
    let side = make_oid(3);
    let snapshot = Snapshot {
        id: "test:fp".into(),
        tip: o2.clone(),
        commits: vec![
            make_commit(&o1, &[&outside_shallow], "2026-01-01T01:00:00Z", "base"),
            make_commit(&side, &[&o1], "2026-01-01T02:00:00Z", "side"),
            make_commit(&o2, &[&o1, &side], "2026-01-01T03:00:00Z", "merge"),
        ],
        refs: vec![Ref::new("refs/heads/main", &o2)],
        ..Snapshot::default()
    };
    let mut loc = Location::history(&snapshot.id, commit_key(&o2));
    loc.first_parent = true;
    let mut opts = LayoutOptions::default();
    opts.shallow_roots.insert(outside_shallow.clone());

    let laid = layout::project_with_options(&snapshot, &loc, &opts);
    assert_eq!(laid.rows, vec![commit_key(&o1), commit_key(&o2)]);
    assert!(laid.node(&commit_key(&side)).is_none());
    let boundary = laid
        .nodes
        .iter()
        .find(|n| {
            matches!(
                n.kind,
                NodeKind::Boundary {
                    kind: BoundaryKind::Shallow,
                    ..
                }
            )
        })
        .expect("shallow boundary marker");
    assert_eq!(boundary.id, format!("boundary:{outside_shallow}"));
}

#[test]
fn decisions_selection_case_caps_closed_alternatives_and_excludes_replayed_head() {
    let after = example::selection(true);
    let focus_key = commit_key("9bf75d543485f1778362fedf27faf245146da531");
    let commits_layout = layout::project(&after, &Location::history(&after.id, focus_key.clone()));
    let anchor_x = commits_layout.node_x(&focus_key).expect("anchor x");

    let mut dec_loc = Location::history(&after.id, focus_key);
    dec_loc.lens = Lens::Decisions;
    let opts = LayoutOptions {
        anchor_x: Some(anchor_x),
        ..LayoutOptions::default()
    };
    let dec = layout::project_with_options(&after, &dec_loc, &opts);

    assert!(dec.empty_notice.is_none());
    assert!(dec.node("issue:61299").is_some());
    assert!(dec.node("pr:63322").is_some());
    assert!(dec.node("pr:61666").is_some());
    assert!(dec.node("pr:67263").is_some());
    assert!(dec.node("review:6020488479").is_some());
    assert!(dec.node("result:63322").is_some());

    // Issue is to the left of proposals; closed alternatives have capped dashed edges.
    assert!(dec.node("issue:61299").unwrap().column < dec.node("pr:63322").unwrap().column);
    assert!(
        dec.edges
            .iter()
            .all(|e| matches!(e.kind, EdgeKind::Evidence { .. })),
        "no solid GitParent edges from evidence links"
    );
    let closed_capped = dec.edges.iter().any(|e| {
        (e.to == "pr:61666" || e.from == "pr:61666")
            && matches!(e.kind, EdgeKind::Evidence { capped: true, .. })
    });
    assert!(
        closed_capped,
        "closed alternative #61666 must have a capped edge"
    );

    // Replayed tip d5b6a7f (PR #67320) MUST stay out of the decision chain!
    let replayed_tip = commit_key("d5b6a7f1ec4610dd58ee71a199581eed3ac5ada0");
    assert!(dec.node(&replayed_tip).is_none());
    let mut tip_dec_loc = Location::history(&after.id, replayed_tip.clone());
    tip_dec_loc.lens = Lens::Decisions;
    let tip_dec = layout::project(&after, &tip_dec_loc);
    assert_eq!(
        tip_dec.empty_notice.as_deref(),
        Some(NO_LINKED_DECISIONS_MESSAGE)
    );
    assert!(
        tip_dec.node(&replayed_tip).is_some(),
        "anchor commit preserved"
    );
}

#[test]
fn decisions_receipts_highlights_cycles_and_empty_evidence() {
    // Receipts: #65502 and #65504 precede #65420 despite #65420 opening first.
    let receipts = example::receipts();
    let mut r_loc = Location::history(&receipts.id, "pr:65420");
    r_loc.lens = Lens::Decisions;
    let r_dec = layout::project(&receipts, &r_loc);
    assert!(r_dec.node("pr:65502").unwrap().column < r_dec.node("pr:65420").unwrap().column);
    assert!(r_dec.node("pr:65504").unwrap().column < r_dec.node("pr:65420").unwrap().column);
    assert_eq!(
        r_dec.rows.last().map(String::as_str),
        Some("reference:65420"),
        "unknown-time reference ordered separately after timed events"
    );

    // Highlights: #48321 -> #48416 (revert) & #48433 (reland) all preserved.
    let highlights = example::highlights();
    let mut h_loc = Location::history(&highlights.id, "pr:48416");
    h_loc.lens = Lens::Decisions;
    let h_dec = layout::project(&highlights, &h_loc);
    assert!(h_dec.node("pr:48321").is_some());
    assert!(h_dec.node("pr:48416").is_some());
    assert!(h_dec.node("pr:48433").is_some());
    assert!(h_dec.node("pr:48321").unwrap().column < h_dec.node("pr:48416").unwrap().column);

    // Reference cycle terminates with 3 unique nodes and a cycle back-edge.
    let cyclic = Snapshot {
        id: "test:cycle".into(),
        evidence: vec![
            Evidence {
                id: "ev:a".into(),
                kind: "decision".into(),
                label: "A".into(),
                status: "proposed".into(),
                at: "2026-01-01T00:00:00Z".into(),
                at_kind: "opened".into(),
                ..Evidence::default()
            },
            Evidence {
                id: "ev:b".into(),
                kind: "decision".into(),
                label: "B".into(),
                status: "proposed".into(),
                at: "2026-01-02T00:00:00Z".into(),
                at_kind: "opened".into(),
                ..Evidence::default()
            },
            Evidence {
                id: "ev:c".into(),
                kind: "decision".into(),
                label: "C".into(),
                status: "proposed".into(),
                at: "2026-01-03T00:00:00Z".into(),
                at_kind: "opened".into(),
                ..Evidence::default()
            },
        ],
        links: vec![
            Link {
                source_id: "ev:a".into(),
                target_id: "ev:b".into(),
                relation: "mentions".into(),
                ..Link::default()
            },
            Link {
                source_id: "ev:b".into(),
                target_id: "ev:c".into(),
                relation: "mentions".into(),
                ..Link::default()
            },
            Link {
                source_id: "ev:c".into(),
                target_id: "ev:a".into(),
                relation: "mentions".into(),
                ..Link::default()
            },
        ],
        ..Snapshot::default()
    };
    let mut c_loc = Location::history(&cyclic.id, "ev:a");
    c_loc.lens = Lens::Decisions;
    let c_dec = layout::project(&cyclic, &c_loc);
    assert_eq!(c_dec.nodes.len(), 3, "no duplicate nodes on cycle");
    assert!(
        c_dec.edges.iter().any(|e| matches!(
            e.kind,
            EdgeKind::Evidence {
                is_cycle_back_edge: true,
                ..
            }
        )),
        "cycle back-edge explicitly recorded"
    );
}

#[test]
fn viewport_culling_bounds_mounted_nodes_at_41356_scale() {
    // Construct a realistic 41,356-commit DAG with periodic merges and side branches.
    let total = 41_356u32;
    let mut commits = Vec::with_capacity(total as usize);
    let mut last_main = String::new();
    let mut side_tip: Option<String> = None;

    for i in 1..=total {
        let oid = make_oid(i);
        let parents = if i == 1 {
            Vec::new()
        } else if i % 40 == 15 {
            // Side branch off last_main.
            side_tip = Some(oid.clone());
            vec![last_main.clone()]
        } else if i % 40 == 20 {
            // Merge side branch back into mainline.
            let mut ps = vec![last_main.clone()];
            if let Some(st) = side_tip.take() {
                ps.push(st);
            }
            last_main = oid.clone();
            ps
        } else {
            let p = last_main.clone();
            last_main = oid.clone();
            vec![p]
        };
        commits.push(Commit {
            oid,
            parents,
            git_subject: format!("commit {i}"),
            label: format!("c{i}"),
            committed_at: format!(
                "2026-01-01T{:02}:{:02}:{:02}Z",
                (i / 3600) % 24,
                (i / 60) % 60,
                i % 60
            ),
            ..Commit::default()
        });
    }

    let selected_key = commit_key(&make_oid(20_000));
    let snapshot = Snapshot {
        id: "scale:41356".into(),
        tip: last_main,
        commits,
        ..Snapshot::default()
    };
    let loc = Location::history(&snapshot.id, selected_key.clone());
    let laid = layout::project(&snapshot, &loc);

    assert_eq!(laid.rows.len(), total as usize, "all 41,356 rows indexed");
    let sel_node = laid
        .node(&selected_key)
        .expect("selected commit materialized");

    // Cull with a 1200x800 viewport around the selected commit.
    let view = Rect::new(
        sel_node.rect.x - 500.0,
        sel_node.rect.y - 300.0,
        1200.0,
        800.0,
    );
    let visible = laid.visible_window(
        Some(view),
        Some(&selected_key),
        200.0,
        DEFAULT_MAX_VISIBLE_NODES,
    );
    assert!(
        visible.nodes.len() <= DEFAULT_MAX_VISIBLE_NODES + 16,
        "mounted window strictly bounded: {}",
        visible.nodes.len()
    );
    assert!(
        visible.nodes.iter().any(|n| n.id == selected_key),
        "selected commit always kept in culled window"
    );

    // Panning away and back preserves exact stable IDs.
    let far_view = Rect::new(0.0, 0.0, 1200.0, 800.0);
    let visible_far = laid.visible_window(
        Some(far_view),
        Some(&selected_key),
        200.0,
        DEFAULT_MAX_VISIBLE_NODES,
    );
    assert!(visible_far.nodes.iter().any(|n| n.id == selected_key));
    let visible_back = laid.visible_window(
        Some(view),
        Some(&selected_key),
        200.0,
        DEFAULT_MAX_VISIBLE_NODES,
    );
    let ids_before: BTreeSet<&str> = visible.nodes.iter().map(|n| n.id.as_str()).collect();
    let ids_after: BTreeSet<&str> = visible_back.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids_before, ids_after,
        "stable IDs preserved across cull and remount"
    );

    // Every visible GitParent edge respects strict left-to-right ordering.
    let x_map: HashMap<&str, f32> = visible
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.rect.x))
        .collect();
    for edge in &visible.edges {
        if matches!(edge.kind, EdgeKind::GitParent { .. }) {
            assert!(x_map[edge.from.as_str()] < x_map[edge.to.as_str()]);
        }
    }
}

#[test]
fn decisions_edge_labels_match_direction_and_preserve_chronology() {
    // Receipts: pr:65420 depends_on pr:65502 -> prereq sits left, label reads "prerequisite for".
    let receipts = example::receipts();
    let mut r_loc = Location::history(&receipts.id, "pr:65420");
    r_loc.lens = Lens::Decisions;
    let r_dec = layout::project(&receipts, &r_loc);
    assert!(r_dec.node("pr:65502").unwrap().column < r_dec.node("pr:65420").unwrap().column);
    let dep_edge = r_dec
        .edges
        .iter()
        .find(|e| e.from == "pr:65502" && e.to == "pr:65420")
        .expect("prerequisite edge from 65502 to 65420");
    match &dep_edge.kind {
        EdgeKind::Evidence { label, .. } => {
            assert_ne!(
                label, "depends on",
                "reversed edge must not use active label"
            );
            assert_eq!(label, "prerequisite for");
        }
        other => panic!("unexpected edge kind: {other:?}"),
    }

    // Highlights: pr:48416 reverts pr:48321 -> original sits left, label reads "reverted by".
    let highlights = example::highlights();
    let mut h_loc = Location::history(&highlights.id, "pr:48416");
    h_loc.lens = Lens::Decisions;
    let h_dec = layout::project(&highlights, &h_loc);
    assert!(h_dec.node("pr:48321").unwrap().column < h_dec.node("pr:48416").unwrap().column);
    let rev_edge = h_dec
        .edges
        .iter()
        .find(|e| e.from == "pr:48321" && e.to == "pr:48416")
        .expect("reverted edge from 48321 to 48416");
    match &rev_edge.kind {
        EdgeKind::Evidence { label, .. } => {
            assert_ne!(
                label, "reverts",
                "reversed edge must not say original reverts revert"
            );
            assert_eq!(label, "reverted by");
        }
        other => panic!("unexpected edge kind: {other:?}"),
    }
}

#[test]
fn decisions_and_commits_respect_timezone_offsets_via_epoch() {
    // 07:00-05:00 = 12:00Z (LATER) vs 11:00Z (EARLIER).
    let later = Evidence {
        id: "pr:100".into(),
        kind: "proposal".into(),
        label: "Later in UTC".into(),
        status: "merged".into(),
        at: "2026-10-12T07:00:00-05:00".into(),
        at_kind: "merged".into(),
        ..Evidence::default()
    };
    let earlier = Evidence {
        id: "pr:101".into(),
        kind: "proposal".into(),
        label: "Earlier in UTC".into(),
        status: "merged".into(),
        at: "2026-10-12T11:00:00Z".into(),
        at_kind: "merged".into(),
        ..Evidence::default()
    };
    let snap = Snapshot {
        id: "test:tz-ev".into(),
        evidence: vec![later, earlier],
        ..Snapshot::default()
    };
    let mut loc = Location::history(&snap.id, "pr:101");
    loc.lens = Lens::Decisions;
    let dec = layout::project(&snap, &loc);
    assert_eq!(dec.rows, vec!["pr:101", "pr:100"]);

    // Commits tie-break matches model::topological_sort_oldest_first with timezone offsets.
    let root = make_oid(1);
    let c_later = make_commit(&make_oid(2), &[&root], "2026-10-12T07:00:00-05:00", "12Z");
    let c_earlier = make_commit(&make_oid(3), &[&root], "2026-10-12T11:00:00Z", "11Z");
    let c_root = make_commit(&root, &[], "2026-10-12T01:00:00Z", "root");
    let snap_c = Snapshot::new(
        "test:tz-commits",
        "acme/tz",
        "TZ",
        make_oid(3),
        "refs/heads/main",
        vec![c_root, c_later, c_earlier],
    )
    .unwrap();
    let expected: Vec<String> = snap_c.commits.iter().map(|c| commit_key(&c.oid)).collect();
    let laid = layout::project(
        &snap_c,
        &Location::history(&snap_c.id, commit_key(&make_oid(3))),
    );
    assert_eq!(laid.rows, expected);
}

#[test]
fn containing_range_works_from_decisions_and_large_ranges_expand_and_track_subranges() {
    // 1. containing_range from Decisions lens finds the Commits folded range.
    let receipts = example::receipts();
    let interior = commit_key("0943bcb76cd57b06f35bb8ef7885368e24205527");
    let mut dec_loc = Location::history(&receipts.id, "pr:65420");
    dec_loc.lens = Lens::Decisions;
    assert!(
        layout::containing_range(&receipts, &dec_loc, &interior).is_some(),
        "containing_range must probe Commits lens even when arriving from Decisions"
    );

    // 2. Explicit expand on a 120-commit linear stretch (> 64) restores all members.
    let n = 120u32;
    let mut commits = Vec::with_capacity(n as usize);
    for i in 1..=n {
        let prev = make_oid(i - 1);
        let parents: Vec<&str> = if i == 1 { vec![] } else { vec![prev.as_str()] };
        commits.push(make_commit(
            &make_oid(i),
            &parents,
            &format!("2026-01-01T{:02}:{:02}:00Z", i / 60, i % 60),
            &format!("linear {i}"),
        ));
    }
    let big_snap = Snapshot::new(
        "test:big-range",
        "acme/big",
        "Big",
        make_oid(n),
        "refs/heads/main",
        commits,
    )
    .unwrap();
    let loc_tip = Location::history(&big_snap.id, commit_key(&make_oid(n)));
    let folded = layout::project(&big_snap, &loc_tip);
    assert_eq!(folded.collapsed_ranges().len(), 1);
    let range_id = folded.ranges[0].id.clone();

    let mut loc_exp = loc_tip;
    loc_exp.expanded_ranges.insert(range_id);
    let expanded = layout::project(&big_snap, &loc_exp);
    assert!(
        expanded.collapsed_ranges().is_empty(),
        "explicit expand must unfold full range even when > 64 commits"
    );
    assert_eq!(
        expanded
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::Commit { .. }))
            .count(),
        n as usize
    );

    // 3. Selecting middle commit c[60] splits into windowed left/right sub-ranges whose metadata matches canvas nodes 1:1.
    let mid_key = commit_key(&make_oid(60));
    let loc_mid = Location::history(&big_snap.id, &mid_key);
    let laid_mid = layout::project(&big_snap, &loc_mid);
    let canvas_folded_ids: BTreeSet<&str> = laid_mid
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            NodeKind::FoldedRange { range_id, .. } => Some(range_id.as_str()),
            _ => None,
        })
        .collect();
    let reported_collapsed: BTreeSet<&str> = laid_mid
        .ranges
        .iter()
        .filter(|r| !r.expanded)
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(
        canvas_folded_ids, reported_collapsed,
        "every visual FoldedRange node must match Layout::ranges collapsed metadata 1:1"
    );
    assert!(
        laid_mid.node(&mid_key).is_some(),
        "selected commit materialized"
    );
    let c5_key = commit_key(&make_oid(5));
    assert_eq!(
        laid_mid.node(&c5_key).is_none(),
        laid_mid.is_folded(&c5_key),
        "omitted commit must be reported as folded"
    );
}

#[test]
fn indexed_layout_visible_window_matches_layout_visible_window_exactly() {
    // 1. Multi-branch, multi-merge, high-fanout graph with >16 boundary crossings,
    //    parallel edges, captions, and a dangling edge to stress exact edge/neighbor ordering.
    let mut commits = Vec::new();
    let root = make_oid(1);
    commits.push(make_commit(&root, &[], "2026-01-01T00:00:00Z", "root"));
    let mut main_tip = root;
    // Create 30 side branches off early commits that merge later so a small viewport crosses >16 edges.
    for b in 0..30u32 {
        let side = make_oid(100 + b);
        commits.push(make_commit(
            &side,
            &[&main_tip],
            &format!("2026-01-01T01:{:02}:00Z", b),
            &format!("side {b}"),
        ));
        let next_main = make_oid(200 + b);
        commits.push(make_commit(
            &next_main,
            &[&main_tip, &side],
            &format!("2026-01-01T02:{:02}:00Z", b),
            &format!("merge {b}"),
        ));
        main_tip = next_main;
    }
    // Add a long foldable stretch plus tail commits.
    for i in 0..25u32 {
        let next = make_oid(500 + i);
        commits.push(make_commit(
            &next,
            &[&main_tip],
            &format!("2026-01-01T03:{:02}:00Z", i),
            &format!("tail {i}"),
        ));
        main_tip = next;
    }

    let snap = Snapshot::new(
        "test:cull-eq",
        "acme/cull",
        "CullEq",
        main_tip,
        "refs/heads/main",
        commits,
    )
    .unwrap();
    let loc = Location::history(&snap.id, commit_key(&make_oid(210)));
    let mut base_layout = layout::project(&snap, &loc);
    // Add a high-fanout hub (>20 incident edges) and a dangling edge to verify exact cap/dangling semantics.
    for target_idx in 0..24 {
        let from = base_layout.nodes[0].id.clone();
        let to = base_layout.nodes[(target_idx + 1).min(base_layout.nodes.len() - 1)]
            .id
            .clone();
        base_layout.edges.push(LayoutEdge {
            id: format!("fanout:{target_idx}"),
            from,
            to,
            kind: EdgeKind::RangeConnector,
        });
    }
    base_layout.edges.push(LayoutEdge {
        id: "dangling:missing".into(),
        from: base_layout.nodes[0].id.clone(),
        to: "commit:does-not-exist".into(),
        kind: EdgeKind::RangeConnector,
    });

    let mut indexed = IndexedLayout::new(base_layout.clone());
    assert_eq!(indexed.layout(), &base_layout);

    let bounds = base_layout.bounds.expect("non-empty layout bounds");
    let viewports = [
        None,
        Some(Rect::new(bounds.x - 100.0, bounds.y - 50.0, 420.0, 320.0)),
        Some(Rect::new(bounds.x + 250.0, bounds.y, 500.0, 400.0)),
        Some(Rect::new(bounds.x + 900.0, bounds.y + 80.0, 600.0, 360.0)),
        Some(Rect::new(bounds.right() - 350.0, bounds.y, 450.0, 500.0)),
        Some(Rect::new(
            bounds.right() + 5000.0,
            bounds.bottom() + 5000.0,
            300.0,
            300.0,
        )),
    ];
    let first_id = base_layout.nodes[0].id.clone();
    let mid_id = base_layout.nodes[base_layout.nodes.len() / 2].id.clone();
    let last_id = base_layout.nodes.last().unwrap().id.clone();
    let anchors = [
        None,
        Some(first_id.as_str()),
        Some(mid_id.as_str()),
        Some(last_id.as_str()),
        Some("commit:missing"),
    ];

    for vp in viewports {
        for anchor in anchors {
            for overscan in [0.0, 120.0, 320.0] {
                for cap in [1usize, 5, 12, 32, DEFAULT_MAX_VISIBLE_NODES] {
                    let expected = base_layout.visible_window(vp, anchor, overscan, cap);
                    let actual = indexed.visible_window(vp, anchor, overscan, cap);
                    assert_eq!(
                        actual, expected,
                        "mismatch for vp={vp:?}, anchor={anchor:?}, overscan={overscan}, cap={cap}"
                    );
                }
            }
        }
    }

    // 2. In-place selection mutation via IndexedLayout::set_selected matches mutating Layout directly.
    for new_sel in [
        first_id.as_str(),
        last_id.as_str(),
        "commit:missing",
        mid_id.as_str(),
    ] {
        for node in &mut base_layout.nodes {
            node.selected = node.id == new_sel;
        }
        indexed.set_selected(new_sel);
        assert_eq!(indexed.layout(), &base_layout);
        for vp in [viewports[0], viewports[2], viewports[5]] {
            assert_eq!(
                indexed.visible_window(vp, None, 200.0, 16),
                base_layout.visible_window(vp, None, 200.0, 16)
            );
            assert_eq!(
                indexed.visible_window(vp, Some(new_sel), 200.0, 16),
                base_layout.visible_window(vp, Some(new_sel), 200.0, 16)
            );
        }
    }

    // 3. Zed cases in both Commits and Decisions lenses.
    for snap in example::windows(true) {
        for lens in [Lens::Commits, Lens::Decisions] {
            let mut l = Location::history(&snap.id, commit_key(&snap.tip));
            l.lens = lens;
            let raw = layout::project(&snap, &l);
            let idx = IndexedLayout::new(raw.clone());
            let b = raw.bounds.unwrap_or_default();
            let vp = Some(Rect::new(b.x, b.y, 450.0, 320.0));
            assert_eq!(
                idx.visible_window(vp, Some(&l.key), 100.0, 8),
                raw.visible_window(vp, Some(&l.key), 100.0, 8)
            );
            assert_eq!(
                idx.visible_window(None, Some(&l.key), 100.0, 8),
                raw.visible_window(None, Some(&l.key), 100.0, 8)
            );
        }
    }
}
