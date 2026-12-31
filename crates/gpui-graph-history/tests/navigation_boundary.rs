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
    let old = gate.issue("private", "pr:1", None);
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
    let mut guard = ActivationGuard::new();
    assert!(guard.should_activate(&jump.key, 0));
    assert!(!guard.should_activate(&jump.key, DOUBLE_CLICK_COALESCE_MS - 1));
    assert!(guard.should_activate(&jump.key, DOUBLE_CLICK_COALESCE_MS));
}
