//! Verified fixture identities and pure invariants for the offline Zed example (§1, §5, §11).
//!
//! Every full object ID, evidence key, passage ID, and path here matches
//! `crates/gpui-graph-history/fixtures/zed.json`, `fixtures/acceptance.json`,
//! and `gpui_graph_history::example::windows`.

use gpui_graph_history::model::Snapshot;

pub const WINDOW_SELECTION: &str = "zed-example:selection";
pub const WINDOW_RECEIPTS: &str = "zed-example:receipts";
pub const WINDOW_HIGHLIGHTS: &str = "zed-example:highlights";
pub const WINDOW_CLIPBOARD: &str = "zed-example:clipboard";

// Case A · Refresh / Selection (14 commits total; 13 before replay)
pub const SELECTION_TIP_BEFORE: &str = "78edf1df9794e55b68aa1af98cd728102300859c";
pub const SELECTION_TIP_AFTER: &str = "d5b6a7f1ec4610dd58ee71a199581eed3ac5ada0";
pub const SELECTION_TIP_AFTER_SHORT: &str = "d5b6a7f";
pub const SELECTION_LANDED_OID: &str = "9bf75d543485f1778362fedf27faf245146da531";
pub const SELECTION_LANDED_SHORT: &str = "9bf75d5";
pub const SELECTION_LANDED_KEY: &str = "commit:9bf75d543485f1778362fedf27faf245146da531";
pub const SELECTION_LANDED_PARENT: &str = "d551a5fd50ebb12188b2b168423a0832b4d56ac6";
pub const SELECTION_PROPOSAL_1: &str = "ace29327fe73808b86254e4861af0f1df10d9b9e";
pub const SELECTION_PROPOSAL_2: &str = "13fc52572759aafc5a72c85d5e2a9a10371d26e8";
pub const SELECTION_PROPOSAL_2_KEY: &str = "commit:13fc52572759aafc5a72c85d5e2a9a10371d26e8";
pub const SELECTION_PROPOSAL_TIP: &str = "bf8152b92378b69f35d541309de7635dbde65661";

// 19-file commit in `selection` used for meaningful scroll preservation (§11)
pub const COMMIT_19_FILES_OID: &str = "d3bba51492c0d68d92de388204f6e257fd2b0740";
pub const COMMIT_19_FILES_SHORT: &str = "d3bba51";
pub const COMMIT_19_FILES_KEY: &str = "commit:d3bba51492c0d68d92de388204f6e257fd2b0740";
pub const COMMIT_19_FILES_COUNT: usize = 19;
pub const COMMIT_19_FILES_EXPAND_PATH: &str = "crates/acp_thread/src/acp_thread.rs";

// Commit in `selection` with no linked decisions (adverse Decisions check §3)
pub const COMMIT_NO_DECISIONS_SHORT: &str = "aee0381";
pub const COMMIT_NO_DECISIONS_KEY: &str = "commit:aee0381deea5ad12af534c8b57d80a55aec29437";

// Evidence & linked passage in `selection`
pub const ISSUE_61299: &str = "issue:61299";
pub const PR_61666: &str = "pr:61666";
pub const PR_63322: &str = "pr:63322";
pub const PR_67263: &str = "pr:67263";
pub const REVIEW_6020488479: &str = "review:6020488479";
pub const RESULT_63322: &str = "result:63322";
pub const PASSAGE_SELECTED_SHA: &str = "code:selected-sha";
pub const GIT_GRAPH_PATH_KEY: &str = "path:crates/git_ui/src/git_graph.rs";

// Case B · Prerequisites / Receipts (40 commits, 37-commit gap)
pub const RECEIPTS_GAP_OID: &str = "0943bcb76cd57b06f35bb8ef7885368e24205527";
pub const RECEIPTS_GAP_KEY: &str = "commit:0943bcb76cd57b06f35bb8ef7885368e24205527";
pub const PR_65502: &str = "pr:65502";
pub const PR_65504: &str = "pr:65504";
pub const PR_65420: &str = "pr:65420";
pub const REF_DELTA_65420: &str = "reference:65420";

// Case C · Reversal / Highlights (28 commits)
pub const HIGHLIGHTS_RELAND_OID: &str = "0dd09b6097b8245e1d7f0a4ace99b831e813c8d8";
pub const HIGHLIGHTS_RELAND_KEY: &str = "commit:0dd09b6097b8245e1d7f0a4ace99b831e813c8d8";
pub const HIGHLIGHTS_REVERT_OID: &str = "dd6f327c999ba111e38f967ff10c2e8de9cafa1a";
pub const PR_48321: &str = "pr:48321";
pub const PR_48416: &str = "pr:48416";
pub const PR_48433: &str = "pr:48433";
pub const MULTI_BUFFER_PATH: &str = "crates/multi_buffer/src/multi_buffer.rs";

// Case D · Early branches / Clipboard (18 commits, 5 merges)
pub const CLIPBOARD_MERGE_OID: &str = "fb3a190a038404b56829b32a6cdcf40f2703f8ae";
pub const CLIPBOARD_MERGE_SHORT: &str = "fb3a190";
pub const CLIPBOARD_MERGE_KEY: &str = "commit:fb3a190a038404b56829b32a6cdcf40f2703f8ae";
pub const CLIPBOARD_PARENT_1: &str = "0a2d2aa";
pub const CLIPBOARD_PARENT_2: &str = "40980ed";
pub const CLIPBOARD_PARENT_1_PATHS: usize = 12;
pub const CLIPBOARD_PARENT_2_PATHS: usize = 0;

// Sample Compute keys (§5, acceptance.json)
pub const COMPUTE_BUILD_MINI_KEY: &str = "build:mac-mini/m1";
pub const COMPUTE_BUILD_SERVER_KEY: &str = "build:build-server/b1";

/// Match either `"zed-example:<case>"` or bare `"<case>"` for snapshot window identity.
pub fn is_window(source_id: &str, canonical: &str) -> bool {
    let bare = canonical.rsplit(':').next().unwrap_or(canonical);
    source_id == canonical || source_id == bare
}

/// Assert Case A (`selection`) snapshot invariants before or after replay (§1, §11).
pub fn assert_selection_snapshot(snapshot: &Snapshot, replayed: bool) {
    assert!(
        is_window(&snapshot.id, WINDOW_SELECTION),
        "expected selection window, got {}",
        snapshot.id
    );
    if replayed {
        assert_eq!(
            snapshot.commits.len(),
            14,
            "post-replay selection has 14 commits"
        );
        assert_eq!(snapshot.tip, SELECTION_TIP_AFTER);
        assert!(
            snapshot.commit(SELECTION_TIP_AFTER).is_some(),
            "post-replay tip d5b6a7f must be present"
        );
        // The later selection-colors fix must stay outside the #61299 / #63322 decision chain.
        let tip_key = format!("commit:{SELECTION_TIP_AFTER}");
        assert!(
            snapshot
                .links
                .iter()
                .all(|l| l.source_id != tip_key && l.target_id != tip_key),
            "later color fix d5b6a7f must not be linked into the decision chain"
        );
    } else {
        assert_eq!(
            snapshot.commits.len(),
            13,
            "pre-replay selection has 13 commits"
        );
        assert_eq!(snapshot.tip, SELECTION_TIP_BEFORE);
        assert!(
            snapshot.commit(SELECTION_TIP_AFTER).is_none(),
            "d5b6a7f must be withheld before replay"
        );
    }
    // Single parent on landed commit 9bf75d5; proposal tip bf8152b is NOT a second parent.
    let landed = snapshot
        .commit(SELECTION_LANDED_OID)
        .expect("9bf75d5 in selection");
    assert_eq!(
        landed.parents,
        vec![SELECTION_LANDED_PARENT.to_owned()],
        "9bf75d5 must have only one Git parent (d551a5f), never bf8152b"
    );
    // All three proposal commits exist on the proposal branch.
    for oid in [
        SELECTION_PROPOSAL_1,
        SELECTION_PROPOSAL_2,
        SELECTION_PROPOSAL_TIP,
    ] {
        assert!(
            snapshot.commit(oid).is_some(),
            "proposal commit {oid} must exist in selection"
        );
    }
    // 19-file commit d3bba51 exists with 19 paths.
    let big = snapshot
        .commit(COMMIT_19_FILES_OID)
        .expect("19-file commit d3bba51 in selection");
    let big_cmp = big
        .comparisons
        .first()
        .expect("d3bba51 has parent comparison");
    assert_eq!(
        big_cmp.paths.len(),
        COMMIT_19_FILES_COUNT,
        "d3bba51 must have 19 changed paths"
    );
    // Outcome record and distinct non-technical closure reasons on both closed alternatives.
    assert!(snapshot.record(RESULT_63322).is_some(), "result:63322");
    let pr61666 = snapshot.record(PR_61666).expect("pr:61666");
    let pr67263 = snapshot.record(PR_67263).expect("pr:67263");
    let pr63322 = snapshot.record(PR_63322).expect("pr:63322");
    assert_eq!(pr61666.status, "closed");
    assert_eq!(pr67263.status, "closed");
    assert_eq!(pr63322.status, "merged");
    assert!(
        pr61666.summary.to_lowercase().contains("inactivity"),
        "pr:61666 must preserve inactivity closure reason"
    );
    assert!(
        pr67263.summary.contains("#63322"),
        "pr:67263 must explain it closed because #63322 was ready"
    );
}

/// Assert Case B (`receipts`) snapshot invariants (§11).
pub fn assert_receipts_snapshot(snapshot: &Snapshot) {
    assert!(
        is_window(&snapshot.id, WINDOW_RECEIPTS),
        "expected receipts window, got {}",
        snapshot.id
    );
    assert_eq!(snapshot.commits.len(), 40, "receipts has 40 commits");
    assert!(snapshot.commit(RECEIPTS_GAP_OID).is_some());
    assert!(snapshot.record(PR_65502).is_some());
    assert!(snapshot.record(PR_65504).is_some());
    assert!(snapshot.record(PR_65420).is_some());
    let delta_ref = snapshot
        .record(REF_DELTA_65420)
        .expect("link-only Delta reference");
    assert_eq!(delta_ref.status, "link_only");
    assert!(
        delta_ref.author.is_none(),
        "Delta reference must not fabricate an inferred speaker"
    );
}

/// Assert Case C (`highlights`) snapshot invariants (§11).
pub fn assert_highlights_snapshot(snapshot: &Snapshot) {
    assert!(
        is_window(&snapshot.id, WINDOW_HIGHLIGHTS),
        "expected highlights window, got {}",
        snapshot.id
    );
    assert_eq!(snapshot.commits.len(), 28, "highlights has 28 commits");
    assert!(snapshot.commit(HIGHLIGHTS_REVERT_OID).is_some());
    assert!(snapshot.record(PR_48321).is_some());
    assert!(snapshot.record(PR_48416).is_some());
    assert!(snapshot.record(PR_48433).is_some());
    let reland = snapshot
        .commit(HIGHLIGHTS_RELAND_OID)
        .expect("relanding commit 0dd09b6");
    let has_multi_buffer = reland
        .comparisons
        .iter()
        .any(|c| c.paths.iter().any(|p| p == MULTI_BUFFER_PATH));
    assert!(
        has_multi_buffer,
        "relanding commit 0dd09b6 must include {MULTI_BUFFER_PATH}"
    );
}

/// Assert Case D (`clipboard`) snapshot invariants (§11).
pub fn assert_clipboard_snapshot(snapshot: &Snapshot) {
    assert!(
        is_window(&snapshot.id, WINDOW_CLIPBOARD),
        "expected clipboard window, got {}",
        snapshot.id
    );
    assert_eq!(snapshot.commits.len(), 18, "clipboard has 18 commits");
    let merges = snapshot
        .commits
        .iter()
        .filter(|c| c.parents.len() > 1)
        .count();
    assert_eq!(merges, 5, "clipboard must preserve all 5 merges");
    let target = snapshot
        .commit(CLIPBOARD_MERGE_OID)
        .expect("merge fb3a190 in clipboard");
    assert_eq!(target.parents.len(), 2);
    assert!(target.parents[0].starts_with(CLIPBOARD_PARENT_1));
    assert!(target.parents[1].starts_with(CLIPBOARD_PARENT_2));
    assert_eq!(target.comparisons.len(), 2);
    assert_eq!(target.comparisons[0].paths.len(), CLIPBOARD_PARENT_1_PATHS);
    assert_eq!(target.comparisons[1].paths.len(), CLIPBOARD_PARENT_2_PATHS);
}
