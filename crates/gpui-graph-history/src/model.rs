//! Domain model for read-only Git history, evidence, linked passages, and provenance.

pub mod evidence;
pub mod graph;
pub mod types;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

pub use evidence::{
    EvidenceSource, ImportedEvidence, SnapshotEvidenceSource, apply_imported_evidence,
    parse_and_validate_local_evidence_import,
};
pub use graph::{
    CycleBackEdge, DecisionNeighborhood, DirectedLink, OrderedEvents, ProposalCommitGap,
    collect_boundary_parents, collect_decision_neighborhood, order_anchored_events,
    proposal_commit_gap, topological_sort_oldest_first, validate_commit_dag,
};
pub use types::{
    COMMIT_KEY_PREFIX, ComparisonAvailability, DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE, DecisionStatus,
    EventTimeKind, EvidenceKind, FileChangeKind, GraphError, ImportError,
    LOCAL_EVIDENCE_IMPORT_FORMAT_V1, LinkDirection, NO_LINKED_DECISIONS_MESSAGE, ObjectFormat,
    ObjectKey, OriginKind, ParentStatus, PassageContentState, PassageSide, Provenance, RawPath,
    RefKind, RelationKind, SourceKind, VerifiedPassageMapping, VisibilityScope, commit_key,
    parse_timestamp_epoch, strip_commit_key,
};

/// Source identity and metadata for a repository or example snapshot (§7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceMeta {
    pub workspace: String,
    pub kind: SourceKind,
    pub source_id: String,
    pub repository: String,
    pub worktree_id: Option<String>,
    pub remote_url: Option<String>,
    pub selected_ref: String,
    pub detached_head: bool,
    pub oid_format: ObjectFormat,
    pub visibility: VisibilityScope,
    pub generation: u64,
    pub coverage: String,
    pub is_shallow: bool,
    pub is_partial: bool,
}

/// A single Git reference (branch, remote-tracking branch, tag, annotated tag, or HEAD) (§7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ref {
    pub name: String,
    pub target: String,
    pub kind: RefKind,
    /// Annotated tag object OID when `kind == RefKind::AnnotatedTag` while `target` holds the peeled commit OID.
    pub tag_object: Option<String>,
    pub generation: u64,
    pub is_head: bool,
}

impl Ref {
    /// Constructs a ref inferring its `RefKind` from `name`.
    pub fn new(name: impl Into<String>, target: impl Into<String>) -> Self {
        let name = name.into();
        let kind = RefKind::from_ref_name(&name);
        Self {
            name,
            target: target.into(),
            kind,
            tag_object: None,
            generation: 1,
            is_head: false,
        }
    }

    /// Constructs an annotated tag preserving both tag object identity and peeled commit target.
    pub fn annotated_tag(
        name: impl Into<String>,
        commit_target: impl Into<String>,
        tag_object: impl Into<String>,
        generation: u64,
    ) -> Self {
        Self {
            name: name.into(),
            target: commit_target.into(),
            kind: RefKind::AnnotatedTag,
            tag_object: Some(tag_object.into()),
            generation,
            is_head: false,
        }
    }

    /// Returns a concise display name without `refs/heads/`, `refs/tags/`, or `refs/remotes/`.
    pub fn short_name(&self) -> &str {
        self.name
            .strip_prefix("refs/heads/")
            .or_else(|| self.name.strip_prefix("refs/tags/"))
            .or_else(|| self.name.strip_prefix("refs/remotes/"))
            .unwrap_or(&self.name)
    }
}

/// Per-file change detail within a commit comparison (supports renames, binary files, and raw non-UTF-8 paths).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub raw_path: RawPath,
    pub old_path: Option<String>,
    pub raw_old_path: Option<RawPath>,
    pub status: FileChangeKind,
    pub binary: bool,
    pub added: Option<u64>,
    pub deleted: Option<u64>,
}

impl FileChange {
    /// Builds a `FileChange` from raw path bytes, populating lossy UTF-8 display strings automatically.
    pub fn from_raw(
        raw_path: impl Into<RawPath>,
        status: FileChangeKind,
        binary: bool,
        added: Option<u64>,
        deleted: Option<u64>,
    ) -> Self {
        let raw_path = raw_path.into();
        let path = raw_path.to_string_lossy().into_owned();
        Self {
            path,
            raw_path,
            old_path: None,
            raw_old_path: None,
            status,
            binary,
            added,
            deleted,
        }
    }

    /// Attaches an original path for renamed or copied files.
    pub fn with_raw_old_path(mut self, raw_old_path: impl Into<RawPath>) -> Self {
        let raw = raw_old_path.into();
        self.old_path = Some(raw.to_string_lossy().into_owned());
        self.raw_old_path = Some(raw);
        self
    }
}

/// Parent-relative comparison for a commit (paths, line counts, optional patch text, truncation, and raw non-UTF-8 paths).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Comparison {
    /// Full parent OID, or empty string `""` when comparing a root commit against the empty tree.
    pub parent: String,
    /// Display UTF-8 paths (lossy when local paths are non-UTF-8).
    pub paths: Vec<String>,
    pub added: u64,
    pub deleted: u64,
    /// Optional unified diff patch body (None in fixture summaries; Some in local Git reads).
    pub patch: Option<String>,
    /// True when the patch body was truncated to fit `max_bytes`.
    pub truncated: bool,
    /// Optional byte-exact paths aligned with `paths` for non-UTF-8 local Git repositories.
    pub raw_paths: Vec<RawPath>,
    /// Optional rich per-file diff metadata (renames, binary files, per-file line counts).
    pub files: Vec<FileChange>,
    /// True when comparing a root commit against the empty tree.
    pub is_root: bool,
    /// True when commit tree and compared parent tree have identical tree OIDs.
    pub identical_trees: Option<bool>,
    /// Distinguishes full diffs, sample summaries, and unavailable content.
    pub availability: ComparisonAvailability,
}

impl Comparison {
    /// Builds a summary comparison from UTF-8 paths.
    pub fn from_paths(
        parent: impl Into<String>,
        paths: Vec<String>,
        added: u64,
        deleted: u64,
    ) -> Self {
        let raw_paths = paths.iter().map(|p| RawPath::from(p.as_str())).collect();
        Self {
            parent: parent.into(),
            paths,
            added,
            deleted,
            patch: None,
            truncated: false,
            raw_paths,
            files: Vec::new(),
            is_root: false,
            identical_trees: None,
            availability: ComparisonAvailability::SummaryOnly,
        }
    }

    /// Builds a comparison from raw byte paths, automatically populating lossy UTF-8 display paths.
    pub fn from_raw_paths(
        parent: impl Into<String>,
        raw_paths: Vec<RawPath>,
        added: u64,
        deleted: u64,
    ) -> Self {
        let paths = raw_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        Self {
            parent: parent.into(),
            paths,
            added,
            deleted,
            patch: None,
            truncated: false,
            raw_paths,
            files: Vec::new(),
            is_root: false,
            identical_trees: None,
            availability: ComparisonAvailability::Available,
        }
    }

    /// Returns the raw byte slice for the path at `index`, falling back to `paths[index]` bytes if `raw_paths` is empty.
    pub fn raw_path_at(&self, index: usize) -> Option<&[u8]> {
        if let Some(raw) = self.raw_paths.get(index) {
            Some(raw.as_bytes())
        } else {
            self.paths.get(index).map(String::as_bytes)
        }
    }

    /// Iterates over all path byte slices in comparison order.
    pub fn iter_raw_paths(&self) -> impl Iterator<Item = &[u8]> {
        let use_raw = !self.raw_paths.is_empty();
        let len = if use_raw {
            self.raw_paths.len()
        } else {
            self.paths.len()
        };
        (0..len).filter_map(move |i| self.raw_path_at(i))
    }

    /// Returns true if any stored raw path contains non-UTF-8 bytes.
    pub fn has_non_utf8_paths(&self) -> bool {
        self.raw_paths.iter().any(|p| !p.is_valid_utf8())
            || self.files.iter().any(|f| {
                !f.raw_path.is_valid_utf8()
                    || f.raw_old_path.as_ref().is_some_and(|p| !p.is_valid_utf8())
            })
    }

    /// Returns true when this comparison is a verified empty diff (zero changed paths and line deltas).
    pub fn is_empty_diff(&self) -> bool {
        self.paths.is_empty()
            && self.files.is_empty()
            && self.added == 0
            && self.deleted == 0
            && self.patch.as_deref().is_none_or(str::is_empty)
    }

    /// Returns true when a patch body is loaded.
    pub fn has_patch(&self) -> bool {
        self.patch.is_some()
    }
}

/// A Git commit record within a snapshot (§7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Commit {
    pub oid: String,
    pub tree: String,
    pub git_subject: String,
    pub label: String,
    pub author_display: String,
    pub committed_at: String,
    pub authored_at: String,
    pub message: String,
    pub parents: Vec<String>,
    pub comparisons: Vec<Comparison>,
    /// Optional forge login (distinct from `author_display`).
    pub login: Option<String>,
    /// Optional forge PR number noted on the commit metadata.
    pub related_pr: Option<u64>,
    /// True if comparison data was collected (even if empty); false when uncollected in a sample.
    pub comparisons_available: bool,
}

impl Commit {
    /// Returns the canonical stable object key `"commit:<full_oid>"`.
    pub fn stable_key(&self) -> String {
        commit_key(&self.oid)
    }

    /// Returns an abbreviated prefix of the full OID up to `len` characters.
    pub fn short_oid(&self, len: usize) -> &str {
        let end = len.min(self.oid.len());
        &self.oid[..end]
    }

    /// Returns the ordered first parent OID, if any.
    pub fn first_parent(&self) -> Option<&str> {
        self.parents.first().map(String::as_str)
    }

    /// Returns true if this commit has no parents (a root commit).
    pub fn is_root(&self) -> bool {
        self.parents.is_empty()
    }

    /// Returns true if this commit has more than one ordered Git parent.
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }

    /// Finds the comparison relative to the specified parent OID.
    pub fn comparison_for(&self, parent_oid: &str) -> Option<&Comparison> {
        self.comparisons.iter().find(|c| c.parent == parent_oid)
    }

    /// Returns the default comparison (first parent for non-root commits, or root comparison).
    pub fn default_comparison(&self) -> Option<&Comparison> {
        if let Some(first_parent) = self.first_parent() {
            self.comparison_for(first_parent)
                .or_else(|| self.comparisons.first())
        } else {
            self.comparisons
                .iter()
                .find(|c| c.is_root || c.parent.is_empty())
                .or_else(|| self.comparisons.first())
        }
    }

    /// Returns true when diff data is unavailable in this sample rather than an empty diff.
    pub fn is_diff_unavailable(&self) -> bool {
        !self.comparisons_available && self.comparisons.is_empty()
    }
}

/// Recorded closure metadata on an unmerged pull request or proposal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Closure {
    pub pr: u64,
    pub date: String,
    pub actor: String,
    pub url: String,
    pub reason: Option<String>,
}

/// An evidence record (issue, proposal, review, outcome, comment, decision, or external reference) (§7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Evidence {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub subject: String,
    pub status: String,
    pub summary: String,
    /// Primary event timestamp determined by `at_kind`; empty string when time is unknown.
    pub at: String,
    pub at_kind: String,
    pub source: String,
    pub author: Option<String>,
    pub commit: Option<String>,
    /// Provider or source identifier that supplied this record.
    pub provider: String,
    pub opened_at: Option<String>,
    pub closed_at: Option<String>,
    pub merged_at: Option<String>,
    pub closure: Option<Closure>,
    pub reviewed_tip: Option<String>,
    pub excerpt: Option<String>,
    pub passage: Option<String>,
    /// Explicitly stated reason (e.g. reversal or closure reason); `None` when no reason is recorded.
    pub reason: Option<String>,
    pub observation_version: u64,
    pub permitted_references: Vec<String>,
    pub provenance: Provenance,
    pub visibility: VisibilityScope,
    /// True when the record is incomplete or references unverified / out-of-window targets.
    pub partial: bool,
}

impl Evidence {
    /// Returns the stable key of this evidence record (its `id` as-is).
    pub fn stable_key(&self) -> &str {
        &self.id
    }

    /// Parses `kind` into its domain `EvidenceKind`.
    pub fn evidence_kind(&self) -> EvidenceKind {
        EvidenceKind::parse(&self.kind)
    }

    /// Parses `status` into its domain `DecisionStatus`.
    pub fn decision_status(&self) -> DecisionStatus {
        DecisionStatus::parse(&self.status)
    }

    /// Parses `at_kind` into its domain `EventTimeKind`.
    pub fn event_time_kind(&self) -> EventTimeKind {
        EventTimeKind::parse(&self.at_kind)
    }

    /// Returns the recorded timestamp if known, non-empty, and parseable.
    pub fn timestamp(&self) -> Option<&str> {
        let trimmed = self.at.trim();
        if trimmed.is_empty()
            || !self.event_time_kind().is_known()
            || parse_timestamp_epoch(trimmed).is_none()
        {
            None
        } else {
            Some(trimmed)
        }
    }

    /// Returns true if an explicit reason is recorded.
    pub fn has_stated_reason(&self) -> bool {
        self.reason.as_deref().is_some_and(|r| !r.trim().is_empty())
            || self
                .closure
                .as_ref()
                .and_then(|c| c.reason.as_deref())
                .is_some_and(|r| !r.trim().is_empty())
    }

    /// Returns true when this record is a link-only external reference with unavailable content.
    pub fn is_link_only(&self) -> bool {
        self.decision_status() == DecisionStatus::LinkOnly || !self.provenance.content_available
    }
}

/// Directed, evidenced relationship between two stable object keys (§3, §7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Link {
    pub source_id: String,
    pub target_id: String,
    pub relation: String,
    pub evidence_url: String,
    pub supporting_record: Option<String>,
    pub origin: OriginKind,
    pub visibility: VisibilityScope,
    pub curated: bool,
}

impl Link {
    /// Parses `relation` into its domain `RelationKind`.
    pub fn relation_kind(&self) -> RelationKind {
        RelationKind::from_str_lossy(&self.relation)
    }

    /// Returns true when this link represents an explicit verified reversal.
    pub fn is_reversion(&self) -> bool {
        self.relation_kind() == RelationKind::Reverts
    }
}

/// Anchored code or review passage preserving original revision, blob, path, and 1-based inclusive span (§7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Passage {
    pub id: String,
    pub oid: String,
    pub blob: String,
    pub path: String,
    pub raw_path: Option<RawPath>,
    /// 1-based inclusive `[start_line, end_line]` coordinates in the original revision.
    pub lines_inclusive: (u32, u32),
    pub side: PassageSide,
    pub comparison_parent: Option<String>,
    pub url: String,
    pub summary: String,
    pub review_id: Option<String>,
    pub text_version: Option<String>,
    pub content: Option<String>,
    pub content_state: PassageContentState,
    pub provenance: Provenance,
}

impl Passage {
    /// Returns the raw byte path if present, otherwise UTF-8 bytes of `path`.
    pub fn raw_path_bytes(&self) -> &[u8] {
        self.raw_path
            .as_ref()
            .map_or(self.path.as_bytes(), RawPath::as_bytes)
    }

    /// Returns the verified target mapping if the passage was moved with verification.
    pub fn verified_moved_location(&self) -> Option<&VerifiedPassageMapping> {
        match &self.content_state {
            PassageContentState::Moved { mapping } => Some(mapping),
            _ => None,
        }
    }
}

/// Preserved pull request metadata record from the Zed fixture or forge imports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub login: String,
    pub created_at: String,
    pub closed_at: Option<String>,
    pub merged_at: Option<String>,
    pub head: String,
    pub landed: Option<String>,
}

/// Proposal / topic branch metadata within a history window (e.g. PR #63322 in `selection`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TopicBranch {
    pub label: String,
    pub tip: String,
    pub base_in_sample: String,
    pub result: Option<String>,
}

/// In-memory HEAD replay definition for the §1 demonstration (`selection` window).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReplaySpec {
    pub tip_before: String,
    pub tip_after: String,
    pub retain: String,
}

/// Diff between two snapshots' reference tables for incremental refresh invalidation (§8.5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefSnapshotDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub moved: Vec<(String, String, String)>,
}

/// Resolved target of a stable object key lookup on a `Snapshot`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedObject<'a> {
    Commit(&'a Commit),
    Evidence(&'a Evidence),
    Passage(&'a Passage),
}

/// Lazily initialized, `Arc`-shared O(1) lookup tables for `Snapshot`.
/// Comparing two `SnapshotIndex` values always returns equal because the index is a pure cache.
#[derive(Default)]
pub struct SnapshotIndex {
    inner: OnceLock<Arc<SnapshotLookup>>,
}

#[derive(Debug)]
struct SnapshotLookup {
    commit_len: usize,
    evidence_len: usize,
    passage_len: usize,
    commits: HashMap<String, usize>,
    evidence: HashMap<String, usize>,
    passages: HashMap<String, usize>,
}

impl SnapshotIndex {
    fn build(snapshot: &Snapshot) -> Arc<SnapshotLookup> {
        let mut commits = HashMap::with_capacity(snapshot.commits.len());
        for (idx, commit) in snapshot.commits.iter().enumerate() {
            commits.insert(commit.oid.clone(), idx);
        }
        let mut evidence = HashMap::with_capacity(snapshot.evidence.len());
        for (idx, record) in snapshot.evidence.iter().enumerate() {
            evidence.insert(record.id.clone(), idx);
        }
        let mut passages = HashMap::with_capacity(snapshot.passages.len());
        for (idx, passage) in snapshot.passages.iter().enumerate() {
            passages.insert(passage.id.clone(), idx);
        }
        Arc::new(SnapshotLookup {
            commit_len: snapshot.commits.len(),
            evidence_len: snapshot.evidence.len(),
            passage_len: snapshot.passages.len(),
            commits,
            evidence,
            passages,
        })
    }

    fn get_or_init(&self, snapshot: &Snapshot) -> &Arc<SnapshotLookup> {
        self.inner.get_or_init(|| Self::build(snapshot))
    }

    fn rebuild(&mut self, snapshot: &Snapshot) {
        let lock = OnceLock::new();
        let _ = lock.set(Self::build(snapshot));
        self.inner = lock;
    }
}

impl Clone for SnapshotIndex {
    fn clone(&self) -> Self {
        let lock = OnceLock::new();
        if let Some(arc) = self.inner.get() {
            let _ = lock.set(Arc::clone(arc));
        }
        Self { inner: lock }
    }
}

impl fmt::Debug for SnapshotIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotIndex")
            .field("indexed", &self.inner.get().is_some())
            .finish()
    }
}

impl PartialEq for SnapshotIndex {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for SnapshotIndex {}

/// Immutable read-only history snapshot of a local repository worktree or bundled example window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Unique identifier per example window or local worktree (never remote URL alone).
    pub id: String,
    pub repository: String,
    pub title: String,
    pub tip: String,
    pub selected_ref: String,
    pub refs: Vec<Ref>,
    /// Commits in deterministic oldest-first topological order.
    pub commits: Vec<Commit>,
    pub evidence: Vec<Evidence>,
    pub links: Vec<Link>,
    pub generation: u64,
    /// Optional fixture case identifier (`"selection"`, `"receipts"`, `"highlights"`, `"clipboard"`).
    pub case_id: Option<String>,
    /// Optional default focused commit OID.
    pub focus: Option<String>,
    /// Full §7 source provenance and identity metadata.
    pub source: SourceMeta,
    pub passages: Vec<Passage>,
    pub pull_requests: Vec<PullRequest>,
    pub topic: Option<TopicBranch>,
    pub replay: Option<ReplaySpec>,
    pub replayed: bool,
    /// Out-of-window parent OIDs referenced by commits in this snapshot.
    pub boundary_parents: Vec<String>,
    #[doc(hidden)]
    #[serde(skip)]
    pub _index: SnapshotIndex,
}

impl Snapshot {
    /// Constructs a snapshot, sorts `commits` into deterministic oldest-first topological order,
    /// records boundary parents, and pre-builds O(1) lookup indexes.
    pub fn new(
        id: impl Into<String>,
        repository: impl Into<String>,
        title: impl Into<String>,
        tip: impl Into<String>,
        selected_ref: impl Into<String>,
        commits: Vec<Commit>,
    ) -> Result<Self, GraphError> {
        let sorted = topological_sort_oldest_first(commits)?;
        let id = id.into();
        let repository = repository.into();
        let selected_ref = selected_ref.into();
        let boundary_parents = collect_boundary_parents(&sorted);
        let source = SourceMeta {
            workspace: "default".to_string(),
            kind: SourceKind::Local,
            source_id: id.clone(),
            repository: repository.clone(),
            selected_ref: selected_ref.clone(),
            generation: 1,
            ..Default::default()
        };
        let mut snapshot = Self {
            id,
            repository,
            title: title.into(),
            tip: tip.into(),
            selected_ref,
            refs: Vec::new(),
            commits: sorted,
            evidence: Vec::new(),
            links: Vec::new(),
            generation: 1,
            case_id: None,
            focus: None,
            source,
            passages: Vec::new(),
            pull_requests: Vec::new(),
            topic: None,
            replay: None,
            replayed: false,
            boundary_parents,
            _index: SnapshotIndex::default(),
        };
        snapshot.rebuild_index();
        Ok(snapshot)
    }

    /// Pre-builds O(1) lookup tables and returns `self` (builder-style helper for efficient construction).
    pub fn with_index(mut self) -> Self {
        self.rebuild_index();
        self
    }

    /// Rebuilds the internal O(1) lookup tables after direct field mutations.
    pub fn rebuild_index(&mut self) {
        let mut index = SnapshotIndex::default();
        index.rebuild(self);
        self._index = index;
    }

    /// Looks up a commit by its raw full OID in O(1).
    pub fn commit(&self, oid: &str) -> Option<&Commit> {
        let idx = self.commit_index(oid)?;
        self.commits.get(idx)
    }

    /// Returns the index of a commit in `self.commits` by raw full OID in O(1).
    pub fn commit_index(&self, oid: &str) -> Option<usize> {
        let lookup = self._index.get_or_init(self);
        if lookup.commit_len == self.commits.len() {
            if let Some(&idx) = lookup.commits.get(oid) {
                if self.commits.get(idx).is_some_and(|c| c.oid == oid) {
                    return Some(idx);
                }
            } else if oid.bytes().any(|b| b.is_ascii_uppercase()) {
                let lower = oid.to_ascii_lowercase();
                if let Some(&idx) = lookup.commits.get(&lower)
                    && self.commits.get(idx).is_some_and(|c| c.oid == lower)
                {
                    return Some(idx);
                }
                return None;
            } else {
                return None;
            }
        }
        self.commits
            .iter()
            .position(|c| c.oid.eq_ignore_ascii_case(oid))
    }

    /// Looks up a commit by either `"commit:<full_oid>"` or raw `<full_oid>`.
    pub fn commit_by_key(&self, key: &str) -> Option<&Commit> {
        let oid = strip_commit_key(key).unwrap_or(key);
        self.commit(oid)
    }

    /// Looks up an evidence record by its stable ID in O(1).
    pub fn record(&self, id: &str) -> Option<&Evidence> {
        let lookup = self._index.get_or_init(self);
        if lookup.evidence_len == self.evidence.len() {
            if let Some(&idx) = lookup.evidence.get(id) {
                if self.evidence.get(idx).is_some_and(|e| e.id == id) {
                    return Some(&self.evidence[idx]);
                }
            } else {
                return None;
            }
        }
        self.evidence.iter().find(|e| e.id == id)
    }

    /// Looks up a linked passage by its stable ID in O(1).
    pub fn passage(&self, id: &str) -> Option<&Passage> {
        let lookup = self._index.get_or_init(self);
        if lookup.passage_len == self.passages.len() {
            if let Some(&idx) = lookup.passages.get(id) {
                if self.passages.get(idx).is_some_and(|p| p.id == id) {
                    return Some(&self.passages[idx]);
                }
            } else {
                return None;
            }
        }
        self.passages.iter().find(|p| p.id == id)
    }

    /// Resolves any stable object key (`"commit:<oid>"`, evidence ID, or passage ID) in O(1).
    pub fn resolve(&self, key: &str) -> Option<ResolvedObject<'_>> {
        if let Some(oid) = strip_commit_key(key) {
            return self.commit(oid).map(ResolvedObject::Commit);
        }
        if let Some(ev) = self.record(key) {
            return Some(ResolvedObject::Evidence(ev));
        }
        self.passage(key).map(ResolvedObject::Passage)
    }

    /// Finds all commits whose full OID starts with the case-insensitive hex `prefix`.
    pub fn commits_by_oid_prefix(&self, prefix: &str) -> Vec<&Commit> {
        if !self.source.oid_format.is_valid_oid_prefix(prefix, 1) {
            return Vec::new();
        }
        let lower = prefix.to_ascii_lowercase();
        self.commits
            .iter()
            .filter(|c| c.oid.starts_with(&lower))
            .collect()
    }

    /// Computes the shortest OID display prefix length (at least `min_len`) that is unique across all commits in this snapshot.
    pub fn unambiguous_oid_prefix_len(&self, min_len: usize) -> usize {
        let max_len = self.source.oid_format.oid_hex_len();
        let mut len = min_len.clamp(4, max_len);
        if self.commits.len() <= 1 {
            return len;
        }
        let mut oids: Vec<&str> = self.commits.iter().map(|c| c.oid.as_str()).collect();
        oids.sort_unstable();
        for pair in oids.windows(2) {
            let common = pair[0]
                .bytes()
                .zip(pair[1].bytes())
                .take_while(|(a, b)| a == b)
                .count();
            if common + 1 > len {
                len = (common + 1).min(max_len);
            }
        }
        len
    }

    /// Returns all commits in this snapshot that directly list `oid` as one of their parents.
    pub fn children_of(&self, oid: &str) -> Vec<&Commit> {
        self.commits
            .iter()
            .filter(|c| c.parents.iter().any(|p| p == oid))
            .collect()
    }

    /// Returns all refs pointing to `oid`.
    pub fn refs_for_commit(&self, oid: &str) -> Vec<&Ref> {
        self.refs.iter().filter(|r| r.target == oid).collect()
    }

    /// Looks up a ref by exact full name or short name.
    pub fn ref_by_name(&self, name: &str) -> Option<&Ref> {
        self.refs
            .iter()
            .find(|r| r.name == name)
            .or_else(|| self.refs.iter().find(|r| r.short_name() == name))
    }

    /// Looks up preserved pull request metadata by PR number.
    pub fn pull_request(&self, number: u64) -> Option<&PullRequest> {
        self.pull_requests.iter().find(|pr| pr.number == number)
    }

    /// Returns true if `oid` is a known out-of-window parent boundary of this snapshot.
    pub fn is_boundary_parent(&self, oid: &str) -> bool {
        if self.commit(oid).is_some() {
            return false;
        }
        self.boundary_parents.iter().any(|b| b == oid)
            || self
                .commits
                .iter()
                .any(|c| c.parents.iter().any(|p| p == oid))
    }

    /// Classifies a parent OID relative to this snapshot (in-window, out-of-window, shallow, or unavailable).
    pub fn classify_parent(&self, oid: &str) -> ParentStatus<'_> {
        if let Some(commit) = self.commit(oid) {
            ParentStatus::InWindow(commit)
        } else if self.is_boundary_parent(oid) {
            if self.source.is_shallow {
                ParentStatus::ShallowBoundary
            } else {
                ParentStatus::OutOfWindowBoundary
            }
        } else {
            ParentStatus::Unavailable
        }
    }

    /// Returns all outgoing links originating from `key`.
    pub fn links_from(&self, key: &str) -> Vec<&Link> {
        self.links.iter().filter(|l| l.source_id == key).collect()
    }

    /// Returns all reverse (incoming) links targeting `key`.
    pub fn links_to(&self, key: &str) -> Vec<&Link> {
        self.links.iter().filter(|l| l.target_id == key).collect()
    }

    /// Returns both outgoing and incoming links for `key`, preserving direction.
    pub fn links_for(&self, key: &str) -> Vec<DirectedLink<'_>> {
        let mut out = Vec::new();
        for link in &self.links {
            if link.source_id == key {
                out.push(DirectedLink {
                    direction: LinkDirection::Outgoing,
                    link,
                    other_key: &link.target_id,
                });
            }
            if link.target_id == key {
                out.push(DirectedLink {
                    direction: LinkDirection::Incoming,
                    link,
                    other_key: &link.source_id,
                });
            }
        }
        out
    }

    /// Returns all evidence records directly associated with commit `oid` (via `.commit`, `.reviewed_tip`, or links).
    pub fn evidence_for_commit(&self, oid: &str) -> Vec<&Evidence> {
        let key = commit_key(oid);
        self.records_for_anchor(&key)
    }

    /// Returns all evidence records associated with `anchor_key` (directly or through a link).
    pub fn records_for_anchor(&self, anchor_key: &str) -> Vec<&Evidence> {
        let mut seen = Vec::new();
        let commit_oid = strip_commit_key(anchor_key);
        if let Some(ev) = self.record(anchor_key) {
            seen.push(ev.id.as_str());
        }
        if let Some(oid) = commit_oid {
            for ev in &self.evidence {
                if (ev.commit.as_deref() == Some(oid) || ev.reviewed_tip.as_deref() == Some(oid))
                    && !seen.contains(&ev.id.as_str())
                {
                    seen.push(ev.id.as_str());
                }
            }
        }
        for dl in self.links_for(anchor_key) {
            if let Some(ev) = self.record(dl.other_key)
                && !seen.contains(&ev.id.as_str())
            {
                seen.push(ev.id.as_str());
            }
        }
        seen.into_iter().filter_map(|id| self.record(id)).collect()
    }

    /// Returns all linked passages associated with commit `oid`.
    pub fn passages_for_commit(&self, oid: &str) -> Vec<&Passage> {
        let key = commit_key(oid);
        self.passages_for_anchor(&key)
    }

    /// Returns all linked passages associated with `anchor_key`.
    pub fn passages_for_anchor(&self, anchor_key: &str) -> Vec<&Passage> {
        let mut seen = Vec::new();
        if let Some(p) = self.passage(anchor_key) {
            seen.push(p.id.as_str());
        }
        if let Some(oid) = strip_commit_key(anchor_key) {
            for p in &self.passages {
                if p.oid == oid && !seen.contains(&p.id.as_str()) {
                    seen.push(p.id.as_str());
                }
            }
        }
        if let Some(ev) = self.record(anchor_key)
            && let Some(pid) = ev.passage.as_deref()
            && self.passage(pid).is_some()
            && !seen.contains(&pid)
        {
            seen.push(pid);
        }
        for dl in self.links_for(anchor_key) {
            if let Some(p) = self.passage(dl.other_key)
                && !seen.contains(&p.id.as_str())
            {
                seen.push(p.id.as_str());
            }
        }
        seen.into_iter().filter_map(|id| self.passage(id)).collect()
    }

    /// Returns true if an accessible, explicit verified `reverts` evidence relationship
    /// identifies `oid` as a reversal. Restricted sources, records, or links never qualify.
    pub fn is_verified_revert(&self, oid: &str) -> bool {
        if !self.source.visibility.is_accessible() {
            return false;
        }
        let key = commit_key(oid);

        // Direct accessible `commit:<oid> --reverts--> ...` link.
        if self
            .links
            .iter()
            .any(|l| l.visibility.is_accessible() && l.source_id == key && l.is_reversion())
        {
            return true;
        }

        // Collect accessible evidence IDs bound to `oid` via `evidence.commit` or
        // accessible `landed_as` / `identifies` links (including 1-hop `pr -> result -> commit`).
        let mut bound_ids: Vec<&str> = Vec::new();
        for ev in &self.evidence {
            if ev.visibility.is_accessible()
                && ev.commit.as_deref() == Some(oid)
                && !bound_ids.contains(&ev.id.as_str())
            {
                bound_ids.push(ev.id.as_str());
            }
        }
        for link in &self.links {
            if !link.visibility.is_accessible()
                || link.target_id != key
                || !matches!(
                    link.relation_kind(),
                    RelationKind::LandedAs | RelationKind::Identifies
                )
            {
                continue;
            }
            if self
                .record(&link.source_id)
                .is_none_or(|ev| ev.visibility.is_accessible())
                && !bound_ids.contains(&link.source_id.as_str())
            {
                bound_ids.push(link.source_id.as_str());
            }
        }
        let initial_len = bound_ids.len();
        for link in &self.links {
            if !link.visibility.is_accessible() || link.relation_kind() != RelationKind::LandedAs {
                continue;
            }
            if bound_ids[..initial_len].contains(&link.target_id.as_str())
                && self
                    .record(&link.source_id)
                    .is_none_or(|ev| ev.visibility.is_accessible())
                && !bound_ids.contains(&link.source_id.as_str())
            {
                bound_ids.push(link.source_id.as_str());
            }
        }

        self.links.iter().any(|l| {
            l.visibility.is_accessible()
                && l.is_reversion()
                && bound_ids.contains(&l.source_id.as_str())
        })
    }

    /// Collects the cycle-safe decision neighborhood around `anchor_key`.
    pub fn decision_neighborhood(
        &self,
        anchor_key: &str,
        max_depth: usize,
    ) -> DecisionNeighborhood {
        collect_decision_neighborhood(self, anchor_key, max_depth)
    }

    /// Borrows this snapshot as an `EvidenceSource`.
    pub const fn evidence_source(&self) -> SnapshotEvidenceSource<'_> {
        SnapshotEvidenceSource::new(self)
    }

    /// Applies a validated explicit local evidence import idempotently.
    pub fn apply_imported_evidence(
        &mut self,
        imported: ImportedEvidence,
    ) -> Result<(), ImportError> {
        apply_imported_evidence(self, imported)
    }

    /// Computes added, removed, and moved references between `self` and `newer` (§8.5).
    pub fn diff_refs(&self, newer: &Snapshot) -> RefSnapshotDiff {
        let old_map: HashMap<&str, &str> = self
            .refs
            .iter()
            .map(|r| (r.name.as_str(), r.target.as_str()))
            .collect();
        let new_map: HashMap<&str, &str> = newer
            .refs
            .iter()
            .map(|r| (r.name.as_str(), r.target.as_str()))
            .collect();

        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut moved = Vec::new();

        for (name, new_target) in &new_map {
            match old_map.get(name) {
                None => added.push((*name).to_string()),
                Some(old_target) if old_target != new_target => {
                    moved.push((
                        (*name).to_string(),
                        (*old_target).to_string(),
                        (*new_target).to_string(),
                    ));
                }
                Some(_) => {}
            }
        }
        for name in old_map.keys() {
            if !new_map.contains_key(name) {
                removed.push((*name).to_string());
            }
        }

        added.sort();
        removed.sort();
        moved.sort();
        RefSnapshotDiff {
            added,
            removed,
            moved,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_commit(oid: &str, parents: &[&str], committed_at: &str) -> Commit {
        Commit {
            oid: oid.to_string(),
            tree: "1".repeat(40),
            git_subject: format!("commit {oid}"),
            label: format!("commit {oid}"),
            author_display: "tester".to_string(),
            committed_at: committed_at.to_string(),
            authored_at: committed_at.to_string(),
            message: format!("commit {oid}"),
            parents: parents.iter().map(|p| (*p).to_string()).collect(),
            comparisons: Vec::new(),
            login: None,
            related_pr: None,
            comparisons_available: false,
        }
    }

    #[test]
    fn raw_path_preserves_non_utf8_bytes_and_lossy_display() {
        let non_utf8 = vec![b's', b'r', b'c', b'/', 0xff, 0xfe, b'.', b'r', b's'];
        let raw = RawPath::from_bytes(non_utf8.clone());
        assert!(!raw.is_valid_utf8());
        assert_eq!(raw.as_bytes(), non_utf8.as_slice());
        assert_eq!(raw.as_str(), None);
        assert!(raw.to_string_lossy().contains('\u{FFFD}'));

        let cmp = Comparison::from_raw_paths("0".repeat(40), vec![raw], 3, 1);
        assert!(cmp.has_non_utf8_paths());
        assert_eq!(cmp.raw_path_at(0), Some(non_utf8.as_slice()));
        assert_eq!(cmp.paths.len(), 1);
        assert_eq!(cmp.patch, None);
        assert!(!cmp.truncated);
    }

    #[test]
    fn topo_sort_handles_skewed_clocks_and_is_input_order_independent() {
        // Parent committed_at is LATER than child (clock skew) — parent MUST still precede child!
        let parent_oid = "a".repeat(40);
        let child_oid = "b".repeat(40);
        let side_oid = "c".repeat(40);

        let c_parent = sample_commit(&parent_oid, &[], "2026-11-23T12:00:00Z");
        let c_child = sample_commit(&child_oid, &[&parent_oid], "2026-11-23T10:00:00Z");
        let c_side = sample_commit(&side_oid, &[&parent_oid], "2026-11-23T11:00:00Z");

        let order_a =
            topological_sort_oldest_first(vec![c_side.clone(), c_child.clone(), c_parent.clone()])
                .expect("acyclic DAG");
        let order_b =
            topological_sort_oldest_first(vec![c_child, c_parent, c_side]).expect("acyclic DAG");

        assert_eq!(order_a.len(), 3);
        let oids_a: Vec<&str> = order_a.iter().map(|c| c.oid.as_str()).collect();
        let oids_b: Vec<&str> = order_b.iter().map(|c| c.oid.as_str()).collect();
        assert_eq!(oids_a, oids_b);
        assert_eq!(
            oids_a,
            vec![parent_oid.as_str(), child_oid.as_str(), side_oid.as_str()]
        );
    }

    #[test]
    fn topo_sort_rejects_cycles_and_duplicate_oids() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let c_a = sample_commit(&a, &[&b], "2026-11-23T10:00:00Z");
        let c_b = sample_commit(&b, &[&a], "2026-11-23T11:00:00Z");
        let err = topological_sort_oldest_first(vec![c_a.clone(), c_b]).unwrap_err();
        assert!(matches!(err, GraphError::CommitCycle { .. }));

        let dup = topological_sort_oldest_first(vec![c_a.clone(), c_a]).unwrap_err();
        assert!(matches!(dup, GraphError::DuplicateCommitOid(_)));
    }

    #[test]
    fn decision_neighborhood_handles_reference_cycles_without_infinite_loop() {
        let mut snap = Snapshot {
            id: "test:cycle".into(),
            ..Default::default()
        };
        snap.evidence.push(Evidence {
            id: "pr:1".into(),
            kind: "proposal".into(),
            ..Default::default()
        });
        snap.evidence.push(Evidence {
            id: "pr:2".into(),
            kind: "proposal".into(),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:1".into(),
            target_id: "pr:2".into(),
            relation: "references".into(),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:2".into(),
            target_id: "pr:1".into(),
            relation: "references".into(),
            ..Default::default()
        });
        snap.rebuild_index();

        let nb = snap.decision_neighborhood("pr:1", 4);
        assert_eq!(nb.evidence_ids, vec!["pr:1", "pr:2"]);
        assert!(!nb.cycle_back_edges.is_empty());
        assert_eq!(nb.empty_reason, None);
    }

    #[test]
    fn order_anchored_events_separates_unknown_times_and_sorts_timed() {
        let e_unknown = Evidence {
            id: "reference:1".into(),
            at: String::new(),
            at_kind: "unknown".into(),
            ..Default::default()
        };
        let e_later = Evidence {
            id: "pr:2".into(),
            at: "2026-10-14T19:32:05Z".into(),
            at_kind: "merged".into(),
            ..Default::default()
        };
        let e_earlier = Evidence {
            id: "pr:1".into(),
            at: "2026-10-12T16:08:51Z".into(),
            at_kind: "merged".into(),
            ..Default::default()
        };
        let ordered = order_anchored_events(&[&e_unknown, &e_later, &e_earlier]);
        let timed_ids: Vec<&str> = ordered.timed.iter().map(|e| e.id.as_str()).collect();
        let unknown_ids: Vec<&str> = ordered.unknown_time.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(timed_ids, vec!["pr:1", "pr:2"]);
        assert_eq!(unknown_ids, vec!["reference:1"]);
    }

    #[test]
    fn local_evidence_import_validates_format_repo_delta_boundary_and_idempotency() {
        let oid = "9bf75d543485f1778362fedf27faf245146da531";
        let mut target = Snapshot::new(
            "local:repo-a",
            "acme/widget",
            "Widget",
            oid,
            "refs/heads/main",
            vec![sample_commit(oid, &[], "2026-11-23T11:04:40Z")],
        )
        .expect("valid snapshot");

        let valid_json = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/widget",
            "oid_format": "sha1",
            "observation_version": 3,
            "provider": "local-notes",
            "evidence": [
                {
                    "id": "pr:42",
                    "kind": "proposal",
                    "label": "Keep selection",
                    "subject": "selection",
                    "status": "merged",
                    "summary": "Preserve selection across reload.",
                    "at": "2026-11-23T11:04:40Z",
                    "at_kind": "merged",
                    "source": "file:///notes/pr-42.json",
                    "commit": "9bf75d543485f1778362fedf27faf245146da531"
                },
                {
                    "id": "reference:99",
                    "kind": "reference",
                    "label": "Delta thread",
                    "subject": "reference",
                    "status": "link_only",
                    "summary": "Public link only.",
                    "at": null,
                    "at_kind": "unknown",
                    "source": "https://example.invalid/pr/42"
                }
            ],
            "links": [
                {
                    "source_id": "pr:42",
                    "target_id": "commit:9bf75d543485f1778362fedf27faf245146da531",
                    "relation": "landed_as",
                    "evidence_url": "file:///notes/pr-42.json"
                },
                {
                    "source_id": "pr:42",
                    "target_id": "reference:99",
                    "relation": "references",
                    "evidence_url": "file:///notes/pr-42.json"
                }
            ],
            "passages": []
        }"#;

        let imported = parse_and_validate_local_evidence_import(valid_json, &target)
            .expect("valid local evidence import");
        assert_eq!(imported.evidence.len(), 2);
        assert!(
            imported
                .partial_record_ids
                .contains(&"reference:99".to_string())
        );

        target
            .apply_imported_evidence(imported.clone())
            .expect("apply once");
        assert_eq!(target.evidence.len(), 2);
        assert!(target.record("reference:99").unwrap().is_link_only());
        assert!(target.record("reference:99").unwrap().partial);

        // Idempotent second application.
        target
            .apply_imported_evidence(imported)
            .expect("apply twice idempotently");
        assert_eq!(target.evidence.len(), 2);
        assert_eq!(target.links.len(), 2);

        // Wrong repository must fail.
        let wrong_repo = valid_json.replace("acme/widget", "other/repo");
        assert!(matches!(
            parse_and_validate_local_evidence_import(&wrong_repo, &target),
            Err(ImportError::RepositoryMismatch { .. })
        ));

        // Forbidden "parent" relation in evidence must fail.
        let parent_rel = valid_json.replace("landed_as", "parent");
        assert!(matches!(
            parse_and_validate_local_evidence_import(&parent_rel, &target),
            Err(ImportError::Graph(
                GraphError::EvidenceParentLinkForbidden { .. }
            ))
        ));

        // Forbidden Delta private field must fail.
        let forbidden_delta = valid_json.replace(
            "\"Public link only.\"",
            "\"Public link only.\", \"join_token\": \"secret-123\"",
        );
        assert!(matches!(
            parse_and_validate_local_evidence_import(&forbidden_delta, &target),
            Err(ImportError::ForbiddenPrivateField { .. })
        ));
    }

    #[test]
    fn decision_statuses_cover_all_spec_states_distinctly() {
        let pairs = [
            ("proposed", DecisionStatus::Proposed, false),
            ("approved", DecisionStatus::Approved, false),
            ("merged", DecisionStatus::Merged, false),
            ("withdrawn", DecisionStatus::Withdrawn, true),
            ("duplicate", DecisionStatus::Duplicate, true),
            (
                "closed_without_explanation",
                DecisionStatus::ClosedWithoutExplanation,
                true,
            ),
            ("reverted", DecisionStatus::Reverted, false),
            ("superseded", DecisionStatus::Superseded, true),
            ("unknown", DecisionStatus::Unknown, false),
            ("disputed", DecisionStatus::Disputed, false),
            ("reported", DecisionStatus::Reported, false),
            ("landed", DecisionStatus::Landed, false),
            ("link_only", DecisionStatus::LinkOnly, false),
            ("closed", DecisionStatus::Closed, true),
        ];
        for (raw, expected, is_closed) in pairs {
            let parsed = DecisionStatus::parse(raw);
            assert_eq!(parsed, expected, "raw={raw}");
            assert_eq!(parsed.is_closed_alternative(), is_closed, "raw={raw}");
            assert_eq!(parsed.as_str(), raw);
        }
    }

    #[test]
    fn local_commit_without_evidence_preserves_anchor_with_explicit_empty_message() {
        let oid = "1".repeat(40);
        let snap = Snapshot::new(
            "local:only",
            "acme/local",
            "Local",
            &oid,
            "refs/heads/main",
            vec![sample_commit(&oid, &[], "2026-11-23T10:00:00Z")],
        )
        .unwrap();

        let nb = snap.decision_neighborhood(&commit_key(&oid), 3);
        assert!(nb.is_empty());
        assert_eq!(nb.commit_oids, vec![oid]);
        assert_eq!(
            nb.empty_reason.as_deref(),
            Some(NO_LINKED_DECISIONS_MESSAGE)
        );
    }

    #[test]
    fn proposal_commit_gap_reports_missing_commit_and_only_verified_destinations() {
        let present_oid = "2".repeat(40);
        let missing_oid = "3".repeat(40);
        let mut snap = Snapshot::new(
            "local:gap",
            "acme/gap",
            "Gap",
            &present_oid,
            "refs/heads/main",
            vec![sample_commit(&present_oid, &[], "2026-11-23T10:00:00Z")],
        )
        .unwrap();
        snap.evidence.push(Evidence {
            id: "issue:10".into(),
            kind: "issue".into(),
            status: "reported".into(),
            ..Default::default()
        });
        snap.evidence.push(Evidence {
            id: "pr:11".into(),
            kind: "proposal".into(),
            status: "closed".into(),
            commit: None,
            ..Default::default()
        });
        snap.evidence.push(Evidence {
            id: "pr:12".into(),
            kind: "proposal".into(),
            status: "merged".into(),
            commit: Some(missing_oid.clone()),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:11".into(),
            target_id: "issue:10".into(),
            relation: "addresses".into(),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:11".into(),
            target_id: "issue:999-missing".into(),
            relation: "references".into(),
            ..Default::default()
        });
        snap.rebuild_index();

        assert!(proposal_commit_gap(&snap, "issue:10").is_none());
        let gap11 = proposal_commit_gap(&snap, "pr:11").expect("closed PR lacks commit");
        assert!(gap11.explanation.contains("pr:11"));
        assert_eq!(gap11.verified_destinations, vec!["issue:10"]);

        let gap12 = proposal_commit_gap(&snap, "pr:12").expect("out-of-window commit gap");
        assert!(gap12.explanation.contains(&missing_oid));
        assert!(gap12.verified_destinations.is_empty());
    }

    #[test]
    fn decision_neighborhood_handles_three_node_cycle_and_self_loop() {
        let mut snap = Snapshot::default();
        for id in ["pr:1", "pr:2", "pr:3"] {
            snap.evidence.push(Evidence {
                id: id.into(),
                kind: "proposal".into(),
                ..Default::default()
            });
        }
        snap.links.push(Link {
            source_id: "pr:1".into(),
            target_id: "pr:2".into(),
            relation: "references".into(),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:2".into(),
            target_id: "pr:3".into(),
            relation: "references".into(),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:3".into(),
            target_id: "pr:1".into(),
            relation: "references".into(),
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:1".into(),
            target_id: "pr:1".into(),
            relation: "mentions".into(),
            ..Default::default()
        });
        snap.rebuild_index();

        let nb = snap.decision_neighborhood("pr:1", 5);
        assert_eq!(nb.evidence_ids.len(), 3);
        assert!(nb.cycle_back_edges.len() >= 2);
    }

    #[test]
    fn evidence_source_enforces_visibility_scope_and_revocation() {
        let mut snap = Snapshot {
            id: "local:vis".into(),
            ..Default::default()
        };
        snap.source.visibility = VisibilityScope::Local;
        snap.evidence.push(Evidence {
            id: "pr:public".into(),
            visibility: VisibilityScope::Local,
            ..Default::default()
        });
        snap.evidence.push(Evidence {
            id: "pr:secret".into(),
            visibility: VisibilityScope::Restricted,
            ..Default::default()
        });
        snap.links.push(Link {
            source_id: "pr:public".into(),
            target_id: "pr:secret".into(),
            relation: "references".into(),
            visibility: VisibilityScope::Restricted,
            ..Default::default()
        });
        snap.rebuild_index();

        {
            let src = snap.evidence_source();
            assert!(src.record("pr:public").is_some());
            assert!(src.record("pr:secret").is_none());
            assert!(src.links_for_anchor("pr:public").is_empty());
        }

        // Revoking the entire source hides all records, links, and passages immediately.
        snap.source.visibility = VisibilityScope::Restricted;
        let revoked = snap.evidence_source();
        assert!(revoked.records().is_empty());
        assert!(revoked.links().is_empty());
        assert!(revoked.passages().is_empty());
        assert!(revoked.record("pr:public").is_none());
    }

    #[test]
    fn local_evidence_import_validates_all_error_paths_and_sha256_and_upgrades() {
        let sha256_oid = "a".repeat(64);
        let sha256_blob = "b".repeat(64);
        let mut target = Snapshot::new(
            "local:sha256",
            "acme/sha256",
            "SHA256",
            &sha256_oid,
            "refs/heads/main",
            vec![Commit {
                oid: sha256_oid.clone(),
                tree: "c".repeat(64),
                committed_at: "2026-11-23T10:00:00Z".into(),
                authored_at: "2026-11-23T10:00:00Z".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        target.source.oid_format = ObjectFormat::Sha256;

        // ObjectFormat mismatch (sha1 against sha256 target) must fail.
        let wrong_fmt = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/sha256",
            "oid_format": "sha1",
            "evidence": [],
            "links": [],
            "passages": []
        }"#;
        assert!(matches!(
            parse_and_validate_local_evidence_import(wrong_fmt, &target),
            Err(ImportError::ObjectFormatMismatch { .. })
        ));

        // Source ID mismatch must fail.
        let wrong_src = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/sha256",
            "source_id": "local:other",
            "oid_format": "sha256",
            "evidence": [],
            "links": [],
            "passages": []
        }"#;
        assert!(matches!(
            parse_and_validate_local_evidence_import(wrong_src, &target),
            Err(ImportError::SourceIdMismatch { .. })
        ));

        // Invalid line span [0, 5] must fail.
        let bad_span = format!(
            r#"{{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/sha256",
            "oid_format": "sha256",
            "evidence": [],
            "links": [],
            "passages": [{{
                "id": "code:p1",
                "oid": "{sha256_oid}",
                "blob": "{sha256_blob}",
                "path": "src/lib.rs",
                "lines_inclusive": [0, 5]
            }}]
        }}"#
        );
        assert!(matches!(
            parse_and_validate_local_evidence_import(&bad_span, &target),
            Err(ImportError::InvalidLineSpan { .. })
        ));

        // Broken link endpoint must fail.
        let broken_link = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/sha256",
            "oid_format": "sha256",
            "evidence": [],
            "links": [{
                "source_id": "pr:missing",
                "target_id": "issue:missing",
                "relation": "addresses"
            }],
            "passages": []
        }"#;
        assert!(matches!(
            parse_and_validate_local_evidence_import(broken_link, &target),
            Err(ImportError::Graph(GraphError::BrokenLinkEndpoint { .. }))
        ));

        // Valid SHA-256 import with passage and observation version upgrade v1 -> v2.
        let valid_v1 = format!(
            r#"{{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/sha256",
            "source_id": "local:sha256",
            "oid_format": "sha256",
            "observation_version": 1,
            "evidence": [{{
                "id": "review:1",
                "kind": "review",
                "label": "Initial note",
                "status": "approved",
                "at": "2026-11-23T10:05:00Z",
                "at_kind": "reviewed",
                "source": "file:///review.json",
                "commit": "{sha256_oid}",
                "passage": "code:p1"
            }}],
            "links": [{{
                "source_id": "review:1",
                "target_id": "code:p1",
                "relation": "explains",
                "evidence_url": "file:///review.json"
            }}],
            "passages": [{{
                "id": "code:p1",
                "oid": "{sha256_oid}",
                "blob": "{sha256_blob}",
                "path": "src/lib.rs",
                "lines_inclusive": [10, 20],
                "content": "fn ok() {{}}"
            }}]
        }}"#
        );
        let imp1 = parse_and_validate_local_evidence_import(&valid_v1, &target).unwrap();
        let gen0 = target.generation;
        target.apply_imported_evidence(imp1.clone()).unwrap();
        assert_eq!(target.generation, gen0 + 1);
        assert_eq!(
            target.passage("code:p1").unwrap().content_state,
            PassageContentState::Available
        );

        // Re-applying identical v1 does not bump generation.
        target.apply_imported_evidence(imp1).unwrap();
        assert_eq!(target.generation, gen0 + 1);

        // Applying v2 updates the record and bumps generation.
        let valid_v2 = valid_v1
            .replace("\"observation_version\": 1", "\"observation_version\": 2")
            .replace("Initial note", "Updated note");
        let imp2 = parse_and_validate_local_evidence_import(&valid_v2, &target).unwrap();
        target.apply_imported_evidence(imp2).unwrap();
        assert_eq!(target.generation, gen0 + 2);
        assert_eq!(target.record("review:1").unwrap().label, "Updated note");
    }

    #[test]
    fn snapshot_lookup_prefix_disambiguation_ref_diff_and_large_dag_topo() {
        // Test prefix collision disambiguation (abcd91... vs abcd92...).
        let oid1 = format!("abcd91{}", "1".repeat(34));
        let oid2 = format!("abcd92{}", "2".repeat(34));
        let snap = Snapshot {
            id: "test:prefix".into(),
            commits: vec![
                sample_commit(&oid1, &[], "2026-11-23T10:00:00Z"),
                sample_commit(&oid2, &[&oid1], "2026-11-23T10:01:00Z"),
            ],
            refs: vec![
                Ref::new("refs/heads/main", &oid1),
                Ref::annotated_tag("refs/tags/v1.0", &oid1, "9".repeat(40), 1),
            ],
            ..Default::default()
        };
        // Lazy index works even when constructed via struct literal without rebuild_index().
        assert_eq!(snap.commit(&oid1).unwrap().oid, oid1);
        assert_eq!(snap.commit(&oid2.to_ascii_uppercase()).unwrap().oid, oid2);
        assert_eq!(snap.commits_by_oid_prefix("ABCD9").len(), 2);
        assert_eq!(snap.commits_by_oid_prefix("abcd91").len(), 1);
        assert_eq!(snap.unambiguous_oid_prefix_len(4), 6);
        assert_eq!(
            snap.ref_by_name("v1.0").unwrap().kind,
            RefKind::AnnotatedTag
        );
        assert!(snap.ref_by_name("v1.0").unwrap().tag_object.is_some());

        // Ref diff between snapshots.
        let mut newer = snap.clone();
        newer.refs = vec![
            Ref::new("refs/heads/main", &oid2),
            Ref::new("refs/heads/topic", &oid2),
        ];
        let diff = snap.diff_refs(&newer);
        assert_eq!(diff.added, vec!["refs/heads/topic"]);
        assert_eq!(diff.removed, vec!["refs/tags/v1.0"]);
        assert_eq!(
            diff.moved,
            vec![("refs/heads/main".to_string(), oid1, oid2)]
        );

        // Timestamp parser handles timezone offsets and epoch seconds accurately.
        let utc = parse_timestamp_epoch("2026-11-23T10:00:00Z").unwrap();
        let offset = parse_timestamp_epoch("2026-11-23T05:00:00-05:00").unwrap();
        let plus = parse_timestamp_epoch("2026-11-23T12:00:00+02:00").unwrap();
        assert_eq!(utc, offset);
        assert_eq!(utc, plus);
        assert_eq!(parse_timestamp_epoch(&utc.to_string()), Some(utc));

        // 2,000-commit synthetic DAG with merges & skewed clocks sorts strictly parent-before-child.
        let mut big = Vec::with_capacity(2000);
        for i in 0..2000usize {
            let oid = format!("{i:040x}");
            let mut parents = Vec::new();
            if i > 0 {
                parents.push(format!("{:040x}", i - 1));
            }
            if i >= 10 && i % 10 == 0 {
                parents.push(format!("{:040x}", i - 7));
            }
            // Intentionally reverse timestamp every 5th commit to exercise clock skew.
            let ts = if i % 5 == 0 {
                format!("{}", 1_700_000_000i64 - i as i64)
            } else {
                format!("{}", 1_700_000_000i64 + i as i64)
            };
            big.push(Commit {
                oid,
                tree: "e".repeat(40),
                committed_at: ts.clone(),
                authored_at: ts,
                parents,
                ..Default::default()
            });
        }
        big.reverse();
        let sorted = topological_sort_oldest_first(big).expect("acyclic 2000-commit DAG");
        assert_eq!(sorted.len(), 2000);
        let pos: HashMap<&str, usize> = sorted
            .iter()
            .enumerate()
            .map(|(idx, c)| (c.oid.as_str(), idx))
            .collect();
        for (idx, c) in sorted.iter().enumerate() {
            for p in &c.parents {
                assert!(pos[p.as_str()] < idx);
            }
        }
    }

    #[test]
    fn parse_timestamp_epoch_handles_offsets_compact_offsets_and_rejects_malformed() {
        let utc = parse_timestamp_epoch("2026-11-23T10:00:00Z").unwrap();
        assert_eq!(parse_timestamp_epoch("2026-11-23T10:00:00.500Z"), Some(utc));
        assert_eq!(
            parse_timestamp_epoch("2026-11-23T05:00:00-05:00"),
            Some(utc)
        );
        assert_eq!(
            parse_timestamp_epoch("2026-11-23T12:00:00+02:00"),
            Some(utc)
        );
        assert_eq!(parse_timestamp_epoch("2026-11-23T05:00:00-0500"), Some(utc));
        assert_eq!(parse_timestamp_epoch("2026-11-23T12:00:00+0200"), Some(utc));
        assert_eq!(parse_timestamp_epoch(&utc.to_string()), Some(utc));
        assert!(parse_timestamp_epoch("2024-02-29T00:00:00Z").is_some());
        assert_eq!(parse_timestamp_epoch("2023-02-29T00:00:00Z"), None);
        assert_eq!(parse_timestamp_epoch("not-a-timestamp"), None);
        assert_eq!(parse_timestamp_epoch(""), None);
    }

    #[test]
    fn import_rejects_nested_forbidden_delta_fields_and_malformed_timestamps_and_stale_passages() {
        let oid = "9bf75d543485f1778362fedf27faf245146da531";
        let blob = "073283f76a3677e11f1c6dbfa5c2415e09eb859c";
        let mut target = Snapshot::new(
            "local:strict",
            "acme/strict",
            "Strict",
            oid,
            "refs/heads/main",
            vec![sample_commit(oid, &[], "2026-11-23T10:00:00Z")],
        )
        .unwrap();

        // 1. Nested forbidden Delta fields inside object and array must be rejected.
        let nested_obj = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/strict",
            "evidence": [{
                "id": "reference:delta1",
                "kind": "reference",
                "label": "Delta ref",
                "status": "link_only",
                "at_kind": "unknown",
                "source": "https://example.invalid/pr/1",
                "meta": { "join_token": "secret-nested", "inferred_machine": "mac-mini" }
            }],
            "links": [],
            "passages": []
        }"#;
        assert!(matches!(
            parse_and_validate_local_evidence_import(nested_obj, &target),
            Err(ImportError::ForbiddenPrivateField { .. })
        ));

        let nested_arr = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/strict",
            "evidence": [{
                "id": "reference:delta2",
                "kind": "reference",
                "label": "Delta ref",
                "status": "link_only",
                "at_kind": "unknown",
                "source": "https://example.invalid/pr/1",
                "items": [{ "nested": { "private_title": "secret" } }]
            }],
            "links": [],
            "passages": []
        }"#;
        assert!(matches!(
            parse_and_validate_local_evidence_import(nested_arr, &target),
            Err(ImportError::ForbiddenPrivateField { .. })
        ));

        // 2. Malformed timestamp on import must be rejected, and Evidence::timestamp() never treats malformed text as valid.
        let bad_ts = r#"{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/strict",
            "evidence": [{
                "id": "pr:badts",
                "kind": "proposal",
                "label": "Bad ts",
                "at": "not-a-timestamp",
                "at_kind": "merged"
            }],
            "links": [],
            "passages": []
        }"#;
        assert!(
            parse_and_validate_local_evidence_import(bad_ts, &target).is_err(),
            "malformed non-empty timestamp must fail validation"
        );

        let manual_bad_ts = Evidence {
            id: "pr:manual-badts".into(),
            at: "not-a-timestamp".into(),
            at_kind: "merged".into(),
            ..Default::default()
        };
        assert_eq!(manual_bad_ts.timestamp(), None);
        let ordered = order_anchored_events(&[&manual_bad_ts]);
        assert!(ordered.timed.is_empty());
        assert_eq!(ordered.unknown_time.len(), 1);

        // 3. Stale observation_version v1 must NOT downgrade newer v2 passage.
        let p_v2 = format!(
            r#"{{
            "format": "gpui-graph.evidence.v1",
            "repository": "acme/strict",
            "observation_version": 2,
            "evidence": [],
            "links": [],
            "passages": [{{
                "id": "code:p1",
                "oid": "{oid}",
                "blob": "{blob}",
                "path": "src/lib.rs",
                "lines_inclusive": [1, 5],
                "summary": "v2 summary",
                "content": "fn v2() {{}}"
            }}]
        }}"#
        );
        let p_v1 = p_v2
            .replace("\"observation_version\": 2", "\"observation_version\": 1")
            .replace("v2 summary", "stale v1 summary")
            .replace("fn v2()", "fn v1()");
        let imp_v2 = parse_and_validate_local_evidence_import(&p_v2, &target).unwrap();
        target.apply_imported_evidence(imp_v2).unwrap();
        let gen_after_v2 = target.generation;

        let imp_v1 = parse_and_validate_local_evidence_import(&p_v1, &target).unwrap();
        target.apply_imported_evidence(imp_v1).unwrap();
        assert_eq!(target.passage("code:p1").unwrap().summary, "v2 summary");
        assert_eq!(
            target.passage("code:p1").unwrap().content.as_deref(),
            Some("fn v2() {}")
        );
        assert_eq!(target.generation, gen_after_v2);
    }

    #[test]
    fn is_verified_revert_enforces_visibility_and_supports_landed_as_links() {
        let rev_oid = "7".repeat(40);
        let parent_oid = "6".repeat(40);
        let c = sample_commit(&rev_oid, &[&parent_oid], "2026-11-23T10:00:00Z");

        // 1. Restricted evidence + restricted link must NOT leak as verified revert.
        let mut restricted_snap = Snapshot {
            id: "vis:rev".into(),
            commits: vec![c.clone()],
            evidence: vec![Evidence {
                id: "pr:500".into(),
                kind: "proposal".into(),
                commit: Some(rev_oid.clone()),
                visibility: VisibilityScope::Restricted,
                ..Default::default()
            }],
            links: vec![Link {
                source_id: "pr:500".into(),
                target_id: "pr:499".into(),
                relation: "reverts".into(),
                visibility: VisibilityScope::Restricted,
                ..Default::default()
            }],
            ..Default::default()
        };
        restricted_snap.rebuild_index();
        assert!(!restricted_snap.is_verified_revert(&rev_oid));

        // 2. Accessible evidence + restricted reverts link must still return false.
        restricted_snap.evidence[0].visibility = VisibilityScope::Public;
        assert!(!restricted_snap.is_verified_revert(&rev_oid));

        // 3. Restricted evidence + accessible reverts link must still return false.
        restricted_snap.evidence[0].visibility = VisibilityScope::Restricted;
        restricted_snap.links[0].visibility = VisibilityScope::Public;
        assert!(!restricted_snap.is_verified_revert(&rev_oid));

        // 4. Accessible evidence bound ONLY via `landed_as` link (commit: None) returns true.
        let mut landed_as_snap = Snapshot {
            id: "rev:landed-as".into(),
            commits: vec![c],
            evidence: vec![Evidence {
                id: "pr:777".into(),
                kind: "proposal".into(),
                commit: None,
                visibility: VisibilityScope::Public,
                ..Default::default()
            }],
            links: vec![
                Link {
                    source_id: "pr:777".into(),
                    target_id: commit_key(&rev_oid),
                    relation: "landed_as".into(),
                    visibility: VisibilityScope::Public,
                    ..Default::default()
                },
                Link {
                    source_id: "pr:777".into(),
                    target_id: "pr:776".into(),
                    relation: "reverts".into(),
                    visibility: VisibilityScope::Public,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        landed_as_snap.rebuild_index();
        assert!(landed_as_snap.is_verified_revert(&rev_oid));

        // 5. Revoking the entire source returns false immediately.
        landed_as_snap.source.visibility = VisibilityScope::Restricted;
        assert!(!landed_as_snap.is_verified_revert(&rev_oid));
    }
}
