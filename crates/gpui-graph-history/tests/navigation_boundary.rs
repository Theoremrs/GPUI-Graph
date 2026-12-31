//! Exercise interleaved user input and cancellation across feature boundaries.
use gpui_graph_history::navigation::{
    ActivationGuard, DOUBLE_CLICK_COALESCE_MS, Entry, Feature, JumpRequest, Location,
    NavigationHistory, PreviewState, RequestGate, Tab, Transition,
};

fn visit(source: &str, key: &str) -> Entry {
    Entry {
        feature: Feature::Git,
        git: Location::history(source, key),
        ..Entry::default()
    }
}

#[test]
fn scrub_after_jump_or_back_starts_a_new_undo_step() {
    let mut history = NavigationHistory::new(visit("one", "pr:1"));
    history.navigate(visit("one", "pr:2"), Transition::Deliberate);
    history.navigate(visit("one", "pr:3"), Transition::Scrub);
    assert_eq!(history.go_back(|_| {}).unwrap().git.key, "pr:2");
    history.navigate(visit("one", "pr:4"), Transition::Scrub);
    assert!(!history.can_go_forward());
    assert_eq!(history.go_back(|_| {}).unwrap().git.key, "pr:2");
}

#[test]
fn revocation_only_removes_matching_source_from_both_directions() {
    let mut history = NavigationHistory::new(Entry::default());
    for source in ["private", "current", "private", "other"] {
        history.navigate(visit(source, "pr:1"), Transition::Deliberate);
    }
    history.go_back(|_| {});
    history.go_back(|_| {});
    assert_eq!(history.purge_source("private"), 2);
    assert_eq!(history.purge_source("private"), 0);
    assert_eq!(history.go_forward(|_| {}).unwrap().git.source, "other");
    assert_eq!(history.go_back(|_| {}).unwrap().git.source, "current");
    assert_eq!(history.go_back(|_| {}).unwrap().feature, Feature::Compute);
}

#[test]
fn revocation_invalidates_both_pending_reads_and_permission_caches() {
    let mut gate = RequestGate::new();
    let first = gate.issue("private", "pr:1", None);
    let old = gate.issue("private", "pr:1", None);
    assert!(!gate.accepts(&first));
    assert!(gate.accepts(&old));
    gate.revoke_permissions();
    assert!(!gate.accepts(&old));
    assert_ne!(gate.permission_epoch(), old.permission_epoch);
    assert_ne!(gate.generation(), old.generation);
}

#[test]
fn a_late_hover_timer_cannot_override_another_preview_or_a_pin() {
    let mut preview = PreviewState::new();
    preview.begin_hover("pr:1", 0);
    preview.begin_hover("pr:2", 15);
    assert!(!preview.commit_if_pending("pr:1"));
    assert!(preview.commit_if_pending("pr:2"));
    assert_eq!(preview.active(), Some("pr:2"));
    assert!(!preview.commit_if_pending("pr:2"));
    let jump = JumpRequest::details("one", "pr:3");
    assert_eq!(jump.tab, Tab::Details);
    assert!(jump.pin);
    let mut location = Location::history("one", &jump.key);
    assert_eq!(preview.displayed_key(&location), ("pr:2", true));
    location.tab = jump.tab;
    location.pinned = jump.pin;
    assert_eq!(preview.displayed_key(&location), ("pr:3", false));
    let mut guard = ActivationGuard::new();
    assert!(guard.should_activate(&jump.key, 0));
    assert!(!guard.should_activate(&jump.key, DOUBLE_CLICK_COALESCE_MS - 1));
    assert!(guard.should_activate(&jump.key, DOUBLE_CLICK_COALESCE_MS));
}

#[test]
fn revocation_does_not_leave_a_no_op_step_in_either_direction() {
    let mut history = NavigationHistory::new(visit("public", "pr:1"));
    for source in ["private", "public", "private", "public"] {
        history.navigate(visit(source, "pr:1"), Transition::Deliberate);
    }
    history.go_back(|_| {});
    history.go_back(|_| {});
    history.purge_source("private");
    assert!(!history.can_go_back());
    assert!(!history.can_go_forward());
}

#[test]
fn scrub_after_forward_keeps_the_restored_location_as_an_undo_step() {
    let mut history = NavigationHistory::new(visit("repo", "pr:1"));
    history.navigate(visit("repo", "pr:2"), Transition::Deliberate);
    history.go_back(|_| {});
    history.go_forward(|_| {});
    history.navigate(visit("repo", "pr:3"), Transition::Scrub);
    assert_eq!(history.go_back(|_| {}).unwrap().git.key, "pr:2");
}

#[test]
fn revocation_keeps_the_nearest_state_and_respects_distinct_destinations() {
    let mut history = NavigationHistory::new(visit("repo", "pr:1"));
    history.navigate(visit("repo", "pr:2"), Transition::Deliberate);
    history.navigate(visit("private", "pr:3"), Transition::Deliberate);
    let mut latest = visit("repo", "pr:2");
    latest.git.files_open = false;
    history.navigate(latest, Transition::Deliberate);
    history.navigate(visit("repo", "pr:4"), Transition::Deliberate);
    history.purge_source("private");
    assert_eq!(history.back_len(), 2);
    let restored = history.go_back(|_| {}).unwrap();
    assert_eq!(restored.git.key, "pr:2");
    assert!(!restored.git.files_open);
    assert_eq!(history.go_back(|_| {}).unwrap().git.key, "pr:1");
}
