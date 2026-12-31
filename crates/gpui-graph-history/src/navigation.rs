//! Pure navigation state machine, location identity, Back/Forward history,
//! hover preview, request staleness guards, refresh resolution, and Escape routing.
//!
//! Zero GPUI dependencies: host-facing contracts usable by any graph application.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Prefix for stable commit object keys (`"commit:<full_oid>"`).
pub const COMMIT_KEY_PREFIX: &str = "commit:";

/// Deliberate hover preview delay in milliseconds (§4).
pub const PREVIEW_DELAY_MS: u64 = 200;

/// Window in milliseconds to collapse duplicate double-click activations (§4).
pub const DOUBLE_CLICK_COALESCE_MS: u64 = 350;

/// Build a stable object key for a full commit OID.
pub fn commit_key(oid: &str) -> String {
    if oid.starts_with(COMMIT_KEY_PREFIX) {
        oid.to_owned()
    } else {
        format!("{COMMIT_KEY_PREFIX}{oid}")
    }
}

/// Extract the raw commit OID if `key` is a commit key (`"commit:<oid>"`).
pub fn parse_commit_oid(key: &str) -> Option<&str> {
    key.strip_prefix(COMMIT_KEY_PREFIX)
        .filter(|oid| !oid.is_empty())
}

/// Top-level application feature owning the canvas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Feature {
    #[default]
    Compute,
    Git,
}

/// Active Git canvas lens (§3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lens {
    #[default]
    Commits,
    Decisions,
}

/// Mutually exclusive right-hand inspector tab (§2, §3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tab {
    #[default]
    History,
    Details,
}

/// Domain-independent camera transform saved with a navigation entry (§4).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraState {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
}

impl CameraState {
    pub const fn new(pan_x: f32, pan_y: f32, zoom: f32) -> Self {
        Self { pan_x, pan_y, zoom }
    }
}

/// Stable focus return target stored per navigation entry (§4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FocusTarget {
    #[default]
    Root,
    GitCanvas,
    GitHistory,
    GitDetails,
    SearchInput,
    ComputeCanvas,
    ComputePane,
    Object(String),
}

/// Committed Git location shared by graph, History list, inspector, and Back/Forward (§4, UI.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    /// Stable `Snapshot.id` of the active source (never a bare remote URL).
    pub source: String,
    /// Stable object key (`"commit:<full_oid>"` or evidence ID), never a list index.
    pub key: String,
    pub lens: Lens,
    pub tab: Tab,
    pub pinned: bool,
    /// Selected comparison parent raw OID (`None` = default first parent or root empty tree).
    pub parent: Option<String>,
    /// Active literal path filter, if any.
    pub path: Option<String>,
    /// Whether traversal is restricted to first-parent lineage.
    pub first_parent: bool,
    /// Folded range IDs currently expanded on the canvas.
    pub expanded_ranges: BTreeSet<String>,
    /// Whether the changed-files disclosure group in Details is open.
    pub files_open: bool,
    /// Individual changed file paths whose inline diff disclosure is expanded.
    pub expanded_files: BTreeSet<String>,
    /// Optional explicit second-revision base raw OID for two-revision Compare (§8).
    pub compare_base: Option<String>,
    /// Active linked passage / excerpt identifier, if focused (§7).
    pub passage: Option<String>,
    /// Stable focus target inside Git when restoring this location (§4).
    pub focus_target: FocusTarget,
}

impl Default for Location {
    fn default() -> Self {
        Self {
            source: String::new(),
            key: String::new(),
            lens: Lens::Commits,
            tab: Tab::History,
            pinned: false,
            parent: None,
            path: None,
            first_parent: false,
            expanded_ranges: BTreeSet::new(),
            files_open: true,
            expanded_files: BTreeSet::new(),
            compare_base: None,
            passage: None,
            focus_target: FocusTarget::GitCanvas,
        }
    }
}

impl Location {
    /// Create a fresh location for a source and key in Commits · History.
    pub fn history(source: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            key: key.into(),
            lens: Lens::Commits,
            tab: Tab::History,
            pinned: false,
            focus_target: FocusTarget::GitHistory,
            ..Self::default()
        }
    }

    /// Create a pinned Details location for an explicit activation or search jump.
    pub fn details(source: impl Into<String>, key: impl Into<String>, lens: Lens) -> Self {
        Self {
            source: source.into(),
            key: key.into(),
            lens,
            tab: Tab::Details,
            pinned: true,
            focus_target: FocusTarget::GitDetails,
            ..Self::default()
        }
    }

    /// Raw commit OID if `self.key` addresses a commit.
    pub fn commit_oid(&self) -> Option<&str> {
        parse_commit_oid(&self.key)
    }
}

/// Complete reversible window location across Git and Compute (§4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry<S = ()> {
    pub feature: Feature,
    pub git: Location,
    /// Stable Compute destination key (`machine:<id>`, `run:<id>`, `build:<machine>/<id>`), if any.
    pub compute_key: Option<String>,
    /// Whether Compute is showing its sample History projection.
    pub compute_history: bool,
    pub camera: Option<CameraState>,
    pub focus: FocusTarget,
    /// Host-owned restoration state (e.g., inspector scroll anchor, Compute camera home).
    pub host_state: S,
}

impl<S: Default> Default for Entry<S> {
    fn default() -> Self {
        Self {
            feature: Feature::Compute,
            git: Location::default(),
            compute_key: None,
            compute_history: false,
            camera: None,
            focus: FocusTarget::ComputeCanvas,
            host_state: S::default(),
        }
    }
}

impl<S> Entry<S> {
    /// Whether two entries point to the same logical destination (ignoring camera/scroll/disclosures).
    pub fn same_place(&self, other: &Self) -> bool {
        if self.feature != other.feature {
            return false;
        }
        match self.feature {
            Feature::Compute => {
                self.compute_key == other.compute_key
                    && self.compute_history == other.compute_history
            }
            Feature::Git => {
                self.git.source == other.git.source
                    && self.git.key == other.git.key
                    && self.git.lens == other.git.lens
                    && self.git.tab == other.git.tab
                    && self.git.parent == other.git.parent
                    && self.git.path == other.git.path
                    && self.git.first_parent == other.git.first_parent
                    && self.git.compare_base == other.git.compare_base
                    && self.git.passage == other.git.passage
            }
        }
    }
}

/// How a navigation change affects the Back/Forward stacks (§4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Deliberate jump (search, click, lens/tab switch, link follow): pushes Back, clears Forward.
    Deliberate,
    /// Continuous History scrub: coalesces consecutive scrubs into one Back entry.
    Scrub,
    /// Non-navigational update (preview, refresh, zoom, disclosure, scroll): no Back/Forward change.
    InPlace,
}

/// Window-owned Back/Forward navigation history (§4).
#[derive(Debug, Clone)]
pub struct NavigationHistory<S = ()> {
    back: Vec<Entry<S>>,
    current: Entry<S>,
    forward: Vec<Entry<S>>,
    scrubbing: bool,
}

impl<S> NavigationHistory<S> {
    pub fn new(initial: Entry<S>) -> Self {
        Self {
            back: Vec::new(),
            current: initial,
            forward: Vec::new(),
            scrubbing: false,
        }
    }

    pub fn current(&self) -> &Entry<S> {
        &self.current
    }

    pub fn current_mut(&mut self) -> &mut Entry<S> {
        &mut self.current
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn back_len(&self) -> usize {
        self.back.len()
    }

    pub fn forward_len(&self) -> usize {
        self.forward.len()
    }

    pub fn back_entries(&self) -> &[Entry<S>] {
        &self.back
    }

    pub fn forward_entries(&self) -> &[Entry<S>] {
        &self.forward
    }

    /// Update live state (camera, scroll anchor, disclosures) on the current entry in place.
    pub fn update_current_in_place(&mut self, update: impl FnOnce(&mut Entry<S>)) {
        update(&mut self.current);
    }

    /// Move to `next` using `transition`, optionally snapshotting live state onto `current` first.
    pub fn navigate_with_snapshot(
        &mut self,
        next: Entry<S>,
        transition: Transition,
        snapshot_current: impl FnOnce(&mut Entry<S>),
    ) {
        match transition {
            Transition::InPlace => {
                self.current = next;
            }
            Transition::Scrub => {
                if self.current.same_place(&next) || self.scrubbing {
                    self.current = next;
                } else {
                    snapshot_current(&mut self.current);
                    let prev = std::mem::replace(&mut self.current, next);
                    self.back.push(prev);
                    self.forward.clear();
                    self.scrubbing = true;
                }
            }
            Transition::Deliberate => {
                self.scrubbing = false;
                if self.current.same_place(&next) {
                    self.current = next;
                } else {
                    snapshot_current(&mut self.current);
                    let prev = std::mem::replace(&mut self.current, next);
                    self.back.push(prev);
                    self.forward.clear();
                }
            }
        }
    }

    /// Move to `next` using `transition`.
    pub fn navigate(&mut self, next: Entry<S>, transition: Transition) {
        self.navigate_with_snapshot(next, transition, |_| {});
    }

    /// Navigate Back, first snapshotting live state onto the entry being left.
    pub fn go_back(&mut self, snapshot_current: impl FnOnce(&mut Entry<S>)) -> Option<&Entry<S>> {
        let prev = self.back.pop()?;
        snapshot_current(&mut self.current);
        let left = std::mem::replace(&mut self.current, prev);
        self.forward.push(left);
        self.scrubbing = false;
        Some(&self.current)
    }

    /// Navigate Forward, first snapshotting live state onto the entry being left.
    pub fn go_forward(
        &mut self,
        snapshot_current: impl FnOnce(&mut Entry<S>),
    ) -> Option<&Entry<S>> {
        let next = self.forward.pop()?;
        snapshot_current(&mut self.current);
        let left = std::mem::replace(&mut self.current, next);
        self.back.push(left);
        self.scrubbing = false;
        Some(&self.current)
    }

    /// Remove all Back and Forward entries belonging to a revoked Git source (§4, Test H).
    pub fn purge_source(&mut self, source_id: &str) -> usize {
        self.purge_where(|entry| entry.feature == Feature::Git && entry.git.source == source_id)
    }

    /// Remove Back and Forward entries matching `predicate`.
    pub fn purge_where(&mut self, predicate: impl Fn(&Entry<S>) -> bool) -> usize {
        let before = self.back.len() + self.forward.len();
        for stack in [&mut self.back, &mut self.forward] {
            let old_len = stack.len();
            stack.retain(|entry| !predicate(entry));
            if stack.len() == old_len {
                continue;
            }
            // Removing the middle of A → revoked → A can create a no-op Back
            // or Forward step. Keep the state nearest to the current location.
            stack.dedup_by(|near, far| {
                if near.same_place(far) {
                    std::mem::swap(near, far);
                    true
                } else {
                    false
                }
            });
            if stack
                .last()
                .is_some_and(|entry| entry.same_place(&self.current))
            {
                stack.pop();
            }
        }
        before - (self.back.len() + self.forward.len())
    }
}

/// Token attached to every asynchronous read/diff/index request (§4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestToken {
    pub generation: u64,
    pub permission_epoch: u64,
    pub source: String,
    pub key: String,
    pub parent: Option<String>,
}

/// Guards committed state against stale async responses, old comparison parents, or revoked access.
#[derive(Debug, Clone, Default)]
pub struct RequestGate {
    generation: u64,
    permission_epoch: u64,
    active_source: String,
    active_key: String,
    active_parent: Option<String>,
}

impl RequestGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn permission_epoch(&self) -> u64 {
        self.permission_epoch
    }

    /// Issue a fresh token for a new user selection or comparison parent; invalidates older tokens.
    pub fn issue(
        &mut self,
        source: impl Into<String>,
        key: impl Into<String>,
        parent: Option<String>,
    ) -> RequestToken {
        self.generation = self.generation.wrapping_add(1);
        self.active_source = source.into();
        self.active_key = key.into();
        self.active_parent = parent.clone();
        RequestToken {
            generation: self.generation,
            permission_epoch: self.permission_epoch,
            source: self.active_source.clone(),
            key: self.active_key.clone(),
            parent,
        }
    }

    /// Immediately invalidate every in-flight response across all scopes.
    pub fn revoke_permissions(&mut self) {
        self.permission_epoch = self.permission_epoch.wrapping_add(1);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Returns `true` only if `token` still matches the active generation, scope, object, and parent.
    pub fn accepts(&self, token: &RequestToken) -> bool {
        token.generation == self.generation
            && token.permission_epoch == self.permission_epoch
            && token.source == self.active_source
            && token.key == self.active_key
            && token.parent == self.active_parent
    }
}

/// Transient hover preview state; never replaces committed `Location` (§4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewState {
    pending: Option<(String, u64)>,
    active: Option<String>,
}

impl PreviewState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Begin hovering `key` at `now_ms`. Becomes active once `PREVIEW_DELAY_MS` elapses.
    pub fn begin_hover(&mut self, key: impl Into<String>, now_ms: u64) {
        let key = key.into();
        if self.active.as_deref() == Some(key.as_str()) {
            self.pending = None;
            return;
        }
        self.pending = Some((key, now_ms));
    }

    /// Promote a pending hover to active if the deliberate delay has elapsed.
    pub fn poll(&mut self, now_ms: u64) -> bool {
        let ready = self
            .pending
            .as_ref()
            .is_some_and(|(_, started)| now_ms.saturating_sub(*started) >= PREVIEW_DELAY_MS);
        if ready && let Some((key, _)) = self.pending.take() {
            self.active = Some(key);
            return true;
        }
        false
    }

    /// Immediately set active preview (e.g. after a GPUI timer fires for the same pending key).
    pub fn commit_if_pending(&mut self, key: &str) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending_key, _)| pending_key == key)
        {
            self.pending = None;
            self.active = Some(key.to_owned());
            return true;
        }
        false
    }

    /// Clear any pending or active hover preview (on mouse exit, click, activate, or Escape).
    pub fn clear(&mut self) -> bool {
        self.pending = None;
        self.active.take().is_some()
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn pending(&self) -> Option<&str> {
        self.pending.as_ref().map(|(k, _)| k.as_str())
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// The key the drawer should display: preview only applies to History or an unpinned Details tab.
    pub fn displayed_key<'a>(&'a self, location: &'a Location) -> (&'a str, bool) {
        if let Some(preview) = self.active.as_deref()
            && !(location.tab == Tab::Details && location.pinned)
            && preview != location.key
        {
            return (preview, true);
        }
        (&location.key, false)
    }
}

/// Collapses duplicate double-click activations into one logical activation (§4).
#[derive(Debug, Clone, Default)]
pub struct ActivationGuard {
    last_key: Option<String>,
    last_at_ms: u64,
}

impl ActivationGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if this activation should execute, or `false` if coalesced as a double-click.
    pub fn should_activate(&mut self, key: &str, now_ms: u64) -> bool {
        if self.last_key.as_deref() == Some(key)
            && now_ms.saturating_sub(self.last_at_ms) < DOUBLE_CLICK_COALESCE_MS
        {
            return false;
        }
        self.last_key = Some(key.to_owned());
        self.last_at_ms = now_ms;
        true
    }
}

/// Outcome of re-resolving a committed selection after a ref update, reindex, or filter change (§4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// Selected full key survives in the refreshed scope; keep loaded details, scroll, disclosures.
    Preserved,
    /// Object is outside the active branch/filter scope, but reachable via a verified route/source.
    OutsideCurrentHistory {
        key: String,
        verified_routes: Vec<String>,
    },
    /// Confirmed removal (e.g. rebase/prune); clear stale highlights and offer nearest surviving ancestor.
    Removed {
        key: String,
        nearest_ancestor: Option<String>,
    },
    /// Access to this source was revoked; purge immediately.
    Revoked { source: String },
}

/// Resolve what happened to `selected_key` after a refresh or scope change (§4).
///
/// Strictly matches full object identities; never substitutes by title or abbreviated SHA.
pub fn resolve_refresh(
    selected_key: &str,
    survives_in_scope: impl Fn(&str) -> bool,
    verified_other_routes: Vec<String>,
    known_ancestors_nearest_first: &[String],
    survives_in_source: impl Fn(&str) -> bool,
) -> RefreshOutcome {
    if survives_in_scope(selected_key) {
        return RefreshOutcome::Preserved;
    }
    if !verified_other_routes.is_empty() {
        return RefreshOutcome::OutsideCurrentHistory {
            key: selected_key.to_owned(),
            verified_routes: verified_other_routes,
        };
    }
    let nearest_ancestor = known_ancestors_nearest_first
        .iter()
        .find(|ancestor| survives_in_source(ancestor))
        .cloned();
    RefreshOutcome::Removed {
        key: selected_key.to_owned(),
        nearest_ancestor,
    }
}

/// Ordered Escape key action priority (§4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeAction {
    /// Dismiss the topmost transient surface (search palette, menu, overlay drawer).
    DismissTransient,
    /// Clear an active hover preview without changing committed selection.
    ClearPreview,
    /// Leave Details and return to History in Git mode.
    SwitchToHistory,
    /// Let Compute handle Escape (clear multi-select, step back from run/machine, clear preview).
    DelegateToCompute,
    /// Nothing left to dismiss.
    None,
}

/// Determine what Escape should do right now (§4).
pub const fn resolve_escape(
    transient_open: bool,
    preview_active: bool,
    feature: Feature,
    tab: Tab,
) -> EscapeAction {
    if transient_open {
        return EscapeAction::DismissTransient;
    }
    if preview_active {
        return EscapeAction::ClearPreview;
    }
    match feature {
        Feature::Compute => EscapeAction::DelegateToCompute,
        Feature::Git => match tab {
            Tab::Details => EscapeAction::SwitchToHistory,
            Tab::History => EscapeAction::None,
        },
    }
}

/// Failure modes for validated jumps (§9 `Navigator`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JumpError {
    #[error("Unknown source `{0}`")]
    UnknownSource(String),
    #[error("Access to source `{0}` was revoked")]
    UnauthorizedSource(String),
    #[error("Object `{key}` was not found in source `{source_id}`")]
    MissingObject { source_id: String, key: String },
    #[error("Destination `{0}` is unreachable")]
    UnreachableDestination(String),
}

/// Typed request for a validated jump (§9 `Navigator`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpRequest {
    pub source: String,
    pub key: String,
    pub lens: Option<Lens>,
    pub tab: Tab,
    pub pin: bool,
    pub path: Option<String>,
    pub passage: Option<String>,
}

impl JumpRequest {
    pub fn details(source: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            key: key.into(),
            lens: None,
            tab: Tab::Details,
            pin: true,
            path: None,
            passage: None,
        }
    }
}

/// Host-facing reusable navigation contract (§9).
pub trait Navigator {
    /// Validate scope and target existence, materialize, reveal, and return the committed location.
    /// A failed jump must leave the previous location intact and usable.
    fn validate_and_jump(&mut self, request: JumpRequest) -> Result<Location, JumpError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Default, PartialEq)]
    struct TestAnchor {
        document_offset: f32,
        history_key: Option<String>,
    }

    #[test]
    fn commit_key_helpers_roundtrip_and_reject_evidence_keys() {
        let oid = "9bf75d543485f1778362fedf27faf245146da531";
        let key = commit_key(oid);
        assert_eq!(key, format!("commit:{oid}"));
        assert_eq!(commit_key(&key), key);
        assert_eq!(parse_commit_oid(&key), Some(oid));
        assert_eq!(parse_commit_oid("pr:63322"), None);
        assert_eq!(parse_commit_oid("commit:"), None);
    }

    #[test]
    fn location_defaults_files_open_and_commits_history() {
        let loc = Location::default();
        assert!(loc.files_open);
        assert_eq!(loc.lens, Lens::Commits);
        assert_eq!(loc.tab, Tab::History);
        assert!(!loc.pinned);
        assert!(!loc.first_parent);
        assert!(loc.expanded_ranges.is_empty());
        assert!(loc.expanded_files.is_empty());
    }

    #[test]
    fn first_minute_journey_restores_exact_disclosures_scroll_parent_and_camera() {
        let shipped = commit_key("9bf75d543485f1778362fedf27faf245146da531");
        let proposal = commit_key("13fc52572759aafc5a72c85d5e2a9a10371d26e8");
        let review = "review:6020488479".to_string();
        let parent = "d551a5fd50ebb12188b2b168423a0832b4d56ac6".to_string();

        // Start in Compute
        let initial = Entry {
            feature: Feature::Compute,
            compute_key: None,
            camera: Some(CameraState::new(10.0, 20.0, 1.0)),
            focus: FocusTarget::ComputeCanvas,
            ..Entry::default()
        };
        let mut nav = NavigationHistory::<TestAnchor>::new(initial);

        // Search 9bf75d5 -> Git / Commits / Details (pinned)
        let mut at_shipped = Location::details("zed:selection", &shipped, Lens::Commits);
        at_shipped.parent = Some(parent.clone());
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: at_shipped,
                camera: Some(CameraState::new(-120.0, 45.0, 1.15)),
                focus: FocusTarget::GitDetails,
                host_state: TestAnchor {
                    document_offset: 0.0,
                    history_key: Some(shipped.clone()),
                },
                ..Entry::default()
            },
            Transition::Deliberate,
        );

        // Collapse changed-files group, expand one file, scroll Details
        nav.update_current_in_place(|entry| {
            entry.git.files_open = false;
            entry
                .git
                .expanded_files
                .insert("crates/git_ui/src/git_graph.rs".into());
            entry.host_state.document_offset = 184.5;
            entry.camera = Some(CameraState::new(-180.0, 62.0, 1.25));
        });

        // Read review -> Decisions / Details
        let at_review = Location::details("zed:selection", &review, Lens::Decisions);
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: at_review,
                camera: Some(CameraState::new(-40.0, 10.0, 1.0)),
                focus: FocusTarget::GitDetails,
                host_state: TestAnchor::default(),
                ..Entry::default()
            },
            Transition::Deliberate,
        );

        // Inspect proposal change -> Commits / Details
        let at_proposal = Location::details("zed:selection", &proposal, Lens::Commits);
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: at_proposal,
                camera: Some(CameraState::new(-220.0, -30.0, 1.0)),
                focus: FocusTarget::GitDetails,
                host_state: TestAnchor::default(),
                ..Entry::default()
            },
            Transition::Deliberate,
        );

        // Back twice -> exact restoration of shipped commit
        assert_eq!(nav.go_back(|_| {}).unwrap().git.key, review);
        let restored = nav.go_back(|_| {}).unwrap().clone();
        assert_eq!(restored.feature, Feature::Git);
        assert_eq!(restored.git.key, shipped);
        assert!(!restored.git.files_open);
        assert!(
            restored
                .git
                .expanded_files
                .contains("crates/git_ui/src/git_graph.rs")
        );
        assert_eq!(restored.git.parent.as_deref(), Some(parent.as_str()));
        assert_eq!(restored.host_state.document_offset, 184.5);
        assert_eq!(restored.camera, Some(CameraState::new(-180.0, 62.0, 1.25)));

        // Replay new HEAD preserves selection without pushing a Back entry
        let back_before_replay = nav.back_len();
        let outcome = resolve_refresh(
            &nav.current().git.key,
            |k| k == shipped,
            Vec::new(),
            &[commit_key(&parent)],
            |k| k == shipped,
        );
        assert_eq!(outcome, RefreshOutcome::Preserved);
        assert_eq!(nav.back_len(), back_before_replay);
        assert!(!nav.current().git.files_open);
        assert_eq!(nav.current().host_state.document_offset, 184.5);

        // Search Mac mini -> Compute
        nav.navigate(
            Entry {
                feature: Feature::Compute,
                compute_key: Some("machine:mac-mini".into()),
                camera: Some(CameraState::new(0.0, 0.0, 1.0)),
                focus: FocusTarget::ComputePane,
                ..Entry::default()
            },
            Transition::Deliberate,
        );
        assert_eq!(nav.current().feature, Feature::Compute);
        assert_eq!(
            nav.current().compute_key.as_deref(),
            Some("machine:mac-mini")
        );
        assert!(!nav.can_go_forward(), "new jump clears Forward");

        // Back once -> exact Git location returns intact
        let after_back = nav.go_back(|_| {}).unwrap().clone();
        assert_eq!(after_back.feature, Feature::Git);
        assert_eq!(after_back.git.key, shipped);
        assert!(!after_back.git.files_open);
        assert_eq!(after_back.host_state.document_offset, 184.5);
        assert_eq!(
            after_back.camera,
            Some(CameraState::new(-180.0, 62.0, 1.25))
        );
        assert_eq!(after_back.focus, FocusTarget::GitDetails);

        // Forward returns to Mac mini
        let after_forward = nav.go_forward(|_| {}).unwrap().clone();
        assert_eq!(after_forward.feature, Feature::Compute);
        assert_eq!(
            after_forward.compute_key.as_deref(),
            Some("machine:mac-mini")
        );
    }

    #[test]
    fn continuous_history_scrub_coalesces_into_one_back_step() {
        let mut nav = NavigationHistory::<()>::new(Entry {
            feature: Feature::Git,
            git: Location::history("repo", commit_key("aaa0")),
            ..Entry::default()
        });

        for i in 1..=8 {
            nav.navigate(
                Entry {
                    feature: Feature::Git,
                    git: Location::history("repo", commit_key(&format!("aaa{i}"))),
                    ..Entry::default()
                },
                Transition::Scrub,
            );
        }

        assert_eq!(nav.current().git.key, commit_key("aaa8"));
        assert_eq!(
            nav.back_len(),
            1,
            "continuous scrub coalesces into a single Back entry"
        );
        assert_eq!(nav.go_back(|_| {}).unwrap().git.key, commit_key("aaa0"));
    }

    #[test]
    fn inplace_updates_preserve_back_and_forward_stacks() {
        let mut nav = NavigationHistory::<()>::new(Entry {
            feature: Feature::Git,
            git: Location::history("repo", commit_key("c1")),
            ..Entry::default()
        });
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: Location::details("repo", commit_key("c2"), Lens::Commits),
                ..Entry::default()
            },
            Transition::Deliberate,
        );
        nav.go_back(|_| {});
        assert!(nav.can_go_forward());

        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: Location::history("repo", commit_key("c1")),
                camera: Some(CameraState::new(50.0, 50.0, 1.5)),
                ..Entry::default()
            },
            Transition::InPlace,
        );
        assert_eq!(nav.back_len(), 0);
        assert_eq!(nav.forward_len(), 1);
        assert_eq!(
            nav.current().camera,
            Some(CameraState::new(50.0, 50.0, 1.5))
        );
    }

    #[test]
    fn request_gate_rejects_stale_generation_parent_source_and_revoked_permissions() {
        let mut gate = RequestGate::new();
        let t1 = gate.issue("repo-a", commit_key("aaa"), Some("p1".into()));
        assert!(gate.accepts(&t1));

        // Newer comparison parent invalidates t1
        let t2 = gate.issue("repo-a", commit_key("aaa"), Some("p2".into()));
        assert!(!gate.accepts(&t1));
        assert!(gate.accepts(&t2));

        // Newer selection invalidates t2
        let t3 = gate.issue("repo-a", commit_key("bbb"), None);
        assert!(!gate.accepts(&t2));
        assert!(gate.accepts(&t3));

        // Revocation invalidates t3 immediately
        gate.revoke_permissions();
        assert!(!gate.accepts(&t3));

        // Forged token with mismatched source rejected
        let mut bad = gate.issue("repo-b", commit_key("ccc"), None);
        bad.source = "repo-a".into();
        assert!(!gate.accepts(&bad));
    }

    #[test]
    fn hover_preview_respects_delay_pinned_details_and_explicit_clear() {
        let mut preview = PreviewState::new();
        let history_loc = Location::history("zed:selection", commit_key("aaa"));
        let mut unpinned_details =
            Location::details("zed:selection", commit_key("aaa"), Lens::Commits);
        unpinned_details.pinned = false;
        let pinned_details = Location::details("zed:selection", commit_key("aaa"), Lens::Commits);

        preview.begin_hover(commit_key("bbb"), 1000);
        assert!(!preview.poll(1150), "not active before 200 ms");
        assert_eq!(
            preview.displayed_key(&history_loc),
            (history_loc.key.as_str(), false)
        );

        assert!(preview.poll(1200), "becomes active at 200 ms");
        assert_eq!(
            preview.displayed_key(&history_loc),
            (commit_key("bbb").as_str(), true)
        );
        assert_eq!(
            preview.displayed_key(&unpinned_details),
            (commit_key("bbb").as_str(), true)
        );
        assert_eq!(
            preview.displayed_key(&pinned_details),
            (pinned_details.key.as_str(), false),
            "pinned Details never replaced by hover preview"
        );

        assert!(preview.clear());
        assert!(!preview.is_active());
        assert_eq!(
            preview.displayed_key(&history_loc),
            (history_loc.key.as_str(), false)
        );
    }

    #[test]
    fn double_click_guard_coalesces_rapid_duplicate_activation() {
        let mut guard = ActivationGuard::new();
        assert!(guard.should_activate("commit:aaa", 1000));
        assert!(!guard.should_activate("commit:aaa", 1120));
        assert!(guard.should_activate("commit:bbb", 1130));
        assert!(guard.should_activate("commit:bbb", 1600));
    }

    #[test]
    fn refresh_resolution_distinguishes_preserved_outside_scope_and_removed_with_ancestor() {
        let key = commit_key("deadbeef");
        let ancestor = commit_key("11111111");

        // Preserved even if list order changed
        assert_eq!(
            resolve_refresh(
                &key,
                |k| k == key,
                vec![],
                std::slice::from_ref(&ancestor),
                |k| k == key
            ),
            RefreshOutcome::Preserved
        );

        // Outside current filter/branch but reachable via another verified route
        assert_eq!(
            resolve_refresh(
                &key,
                |_| false,
                vec!["refs/heads/feature".into()],
                std::slice::from_ref(&ancestor),
                |k| k == ancestor
            ),
            RefreshOutcome::OutsideCurrentHistory {
                key: key.clone(),
                verified_routes: vec!["refs/heads/feature".into()],
            }
        );

        // Confirmed removal (e.g. rebase) offers nearest surviving known ancestor
        assert_eq!(
            resolve_refresh(
                &key,
                |_| false,
                vec![],
                &[commit_key("gone-parent"), ancestor.clone()],
                |k| k == ancestor
            ),
            RefreshOutcome::Removed {
                key: key.clone(),
                nearest_ancestor: Some(ancestor),
            }
        );
    }

    #[test]
    fn purge_source_removes_stale_back_and_forward_targets_for_revoked_source() {
        let mut nav = NavigationHistory::<()>::new(Entry {
            feature: Feature::Compute,
            compute_key: Some("machine:mac-mini".into()),
            ..Entry::default()
        });
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: Location::details("private-repo", commit_key("111"), Lens::Commits),
                ..Entry::default()
            },
            Transition::Deliberate,
        );
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: Location::details("public-repo", commit_key("222"), Lens::Commits),
                ..Entry::default()
            },
            Transition::Deliberate,
        );
        nav.navigate(
            Entry {
                feature: Feature::Git,
                git: Location::details("private-repo", commit_key("333"), Lens::Commits),
                ..Entry::default()
            },
            Transition::Deliberate,
        );
        nav.go_back(|_| {}); // current = public-repo, back = [Compute, private-repo], forward = [private-repo]

        let purged = nav.purge_source("private-repo");
        assert_eq!(purged, 2);
        assert_eq!(nav.back_len(), 1);
        assert_eq!(nav.forward_len(), 0);
        assert_eq!(nav.go_back(|_| {}).unwrap().feature, Feature::Compute);
    }

    #[test]
    fn escape_cascade_follows_spec_priority() {
        assert_eq!(
            resolve_escape(true, true, Feature::Git, Tab::Details),
            EscapeAction::DismissTransient
        );
        assert_eq!(
            resolve_escape(false, true, Feature::Git, Tab::Details),
            EscapeAction::ClearPreview
        );
        assert_eq!(
            resolve_escape(false, false, Feature::Git, Tab::Details),
            EscapeAction::SwitchToHistory
        );
        assert_eq!(
            resolve_escape(false, false, Feature::Git, Tab::History),
            EscapeAction::None
        );
        assert_eq!(
            resolve_escape(false, false, Feature::Compute, Tab::History),
            EscapeAction::DelegateToCompute
        );
    }
}
