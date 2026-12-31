//! Offline Zed example loader, §1 HEAD replay, and fixture validation.
//! Parses the bundled `fixtures/zed.json` once per process with zero UI or network calls.

use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use thiserror::Error;

use crate::model::{
    Closure, Commit, Comparison, ComparisonAvailability, DecisionStatus, Evidence, GraphError,
    Link, ObjectFormat, OriginKind, Passage, PassageContentState, PassageSide, Provenance,
    PullRequest, RawPath, Ref, RefKind, RelationKind, ReplaySpec, Snapshot, SnapshotEvidenceSource,
    SourceKind, SourceMeta, TopicBranch, VisibilityScope, commit_key, strip_commit_key,
    topological_sort_oldest_first, validate_commit_dag,
};

const ZED_FIXTURE_FORMAT_V1: &str = "gpui-graph.zed.v1";
const ZED_FIXTURE_JSON: &str = include_str!("../fixtures/zed.json");
const ZED_EXAMPLE_PROVIDER: &str = "zed-example";
const ZED_EXAMPLE_SOURCE_LABEL: &str = "zed-industries/zed public fixture";

/// Top-level provenance metadata for the bundled Zed example fixture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleMetadata {
    pub format: String,
    pub repository: String,
    pub oid_format: ObjectFormat,
    pub date: String,
    pub coverage: String,
}

/// Errors that can occur when parsing or validating a Zed fixture JSON document.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum FixtureError {
    #[error("failed to parse fixture JSON: {0}")]
    Json(String),
    #[error("unsupported fixture format '{0}'")]
    UnsupportedFormat(String),
    #[error("unsupported oid_format '{0}'")]
    UnsupportedOidFormat(String),
    #[error("missing required case focus or tip in case '{case_id}'")]
    MissingCaseTarget { case_id: String },
    #[error("invalid replay specification in case '{case_id}': {detail}")]
    InvalidReplay { case_id: String, detail: String },
    #[error("invalid passage span in '{passage_id}'")]
    InvalidPassage { passage_id: String },
    #[error(transparent)]
    Graph(#[from] GraphError),
}

struct ParsedBundle {
    metadata: ExampleMetadata,
    before_replay: Vec<Snapshot>,
    after_replay: Vec<Snapshot>,
}

static BUNDLED_ZED: OnceLock<ParsedBundle> = OnceLock::new();

fn bundled() -> &'static ParsedBundle {
    BUNDLED_ZED.get_or_init(|| {
        parse_bundle(ZED_FIXTURE_JSON).expect("bundled fixtures/zed.json must be valid")
    })
}

/// Returns the static provenance metadata of the bundled Zed example fixture (parsed once).
pub fn metadata() -> &'static ExampleMetadata {
    &bundled().metadata
}

/// Returns all four isolated Zed history windows.
/// When `replayed == false`, the `selection` window starts at `tip_before` (13 commits, hiding `tip_after` by ID).
/// When `replayed == true`, `selection` advances to `tip_after` (14 commits).
pub fn windows(replayed: bool) -> Vec<Snapshot> {
    if replayed {
        bundled().after_replay.clone()
    } else {
        bundled().before_replay.clone()
    }
}

/// Returns a single Zed example window by case ID (`"selection"`, `"receipts"`, `"highlights"`, `"clipboard"`)
/// or full snapshot ID (`"zed-example:selection"`, etc.).
pub fn window(case_id: &str, replayed: bool) -> Option<Snapshot> {
    let source = if replayed {
        &bundled().after_replay
    } else {
        &bundled().before_replay
    };
    source
        .iter()
        .find(|s| s.case_id.as_deref() == Some(case_id) || s.id == case_id)
        .cloned()
}

/// Case A: Git graph selection window (13 commits before replay, 14 after replay).
pub fn selection(replayed: bool) -> Snapshot {
    window("selection", replayed).expect("selection window exists in bundled fixture")
}

/// Case B: Agent receipts window (40 commits, 37-commit gap, link-only Delta reference).
pub fn receipts() -> Snapshot {
    window("receipts", false).expect("receipts window exists in bundled fixture")
}

/// Case C: Diff highlights window (28 commits, #48321 -> #48416 revert -> #48433 reland).
pub fn highlights() -> Snapshot {
    window("highlights", false).expect("highlights window exists in bundled fixture")
}

/// Case D: Early branches window (18 commits, 5 merges, empty diff comparison on fb3a190).
pub fn clipboard() -> Snapshot {
    window("clipboard", false).expect("clipboard window exists in bundled fixture")
}

/// Parses and validates a Zed fixture JSON string into its four windows (before or after replay).
pub fn parse_fixture_json(json: &str, replayed: bool) -> Result<Vec<Snapshot>, FixtureError> {
    let parsed = parse_bundle(json)?;
    Ok(if replayed {
        parsed.after_replay
    } else {
        parsed.before_replay
    })
}

/// Helper to borrow a window snapshot as an `EvidenceSource`.
pub const fn as_evidence_source(snapshot: &Snapshot) -> SnapshotEvidenceSource<'_> {
    snapshot.evidence_source()
}

#[derive(Deserialize)]
struct RawFixture {
    format: String,
    repository: String,
    oid_format: String,
    date: String,
    coverage: String,
    cases: Vec<RawCase>,
    #[serde(default)]
    passages: Vec<RawPassage>,
    #[serde(default)]
    pull_requests: Vec<PullRequest>,
}

#[derive(Deserialize)]
struct RawCase {
    id: String,
    title: String,
    tip: String,
    focus: String,
    commits: Vec<RawCommit>,
    #[serde(default)]
    topic: Option<TopicBranch>,
    #[serde(default)]
    replay: Option<ReplaySpec>,
    #[serde(default)]
    evidence: Vec<RawEvidence>,
    #[serde(default)]
    links: Vec<RawLink>,
}

#[derive(Deserialize)]
struct RawCommit {
    oid: String,
    tree: String,
    parents: Vec<String>,
    #[serde(default)]
    login: Option<String>,
    committed_at: String,
    authored_at: String,
    git_subject: String,
    label: String,
    author_display: String,
    #[serde(default)]
    related_pr: Option<u64>,
    #[serde(default)]
    comparisons: Option<Vec<RawComparison>>,
}

#[derive(Deserialize)]
struct RawComparison {
    parent: String,
    paths: Vec<String>,
    added: u64,
    deleted: u64,
}

#[derive(Deserialize)]
struct RawEvidence {
    id: String,
    kind: String,
    label: String,
    subject: String,
    status: String,
    summary: String,
    #[serde(default)]
    at: Option<String>,
    at_kind: String,
    source: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    opened_at: Option<String>,
    #[serde(default)]
    closed_at: Option<String>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    closure: Option<Closure>,
    #[serde(default)]
    reviewed_tip: Option<String>,
    #[serde(default)]
    excerpt: Option<String>,
    #[serde(default)]
    passage: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
struct RawLink {
    source_id: String,
    relation: String,
    target_id: String,
    evidence_url: String,
}

#[derive(Deserialize)]
struct RawPassage {
    id: String,
    oid: String,
    blob: String,
    path: String,
    lines_inclusive: [u32; 2],
    side: String,
    url: String,
    summary: String,
}

fn parse_bundle(json: &str) -> Result<ParsedBundle, FixtureError> {
    let raw: RawFixture =
        serde_json::from_str(json).map_err(|e| FixtureError::Json(e.to_string()))?;
    if raw.format != ZED_FIXTURE_FORMAT_V1 {
        return Err(FixtureError::UnsupportedFormat(raw.format));
    }
    let oid_format = ObjectFormat::parse(&raw.oid_format)
        .ok_or_else(|| FixtureError::UnsupportedOidFormat(raw.oid_format.clone()))?;

    let metadata = ExampleMetadata {
        format: raw.format,
        repository: raw.repository,
        oid_format,
        date: raw.date,
        coverage: raw.coverage,
    };

    let mut before_replay = Vec::with_capacity(raw.cases.len());
    let mut after_replay = Vec::with_capacity(raw.cases.len());

    for case in &raw.cases {
        before_replay.push(build_case_snapshot(
            &metadata,
            case,
            &raw.passages,
            &raw.pull_requests,
            false,
        )?);
        after_replay.push(build_case_snapshot(
            &metadata,
            case,
            &raw.passages,
            &raw.pull_requests,
            true,
        )?);
    }

    Ok(ParsedBundle {
        metadata,
        before_replay,
        after_replay,
    })
}

fn build_case_snapshot(
    meta: &ExampleMetadata,
    case: &RawCase,
    all_passages: &[RawPassage],
    all_prs: &[PullRequest],
    replayed: bool,
) -> Result<Snapshot, FixtureError> {
    let hidden_oid = match (&case.replay, replayed) {
        (Some(spec), false) => Some(spec.tip_after.as_str()),
        _ => None,
    };

    // Build tree map first across visible commits so empty-diff tree equality can be recorded accurately.
    let visible_raw_commits: Vec<&RawCommit> = case
        .commits
        .iter()
        .filter(|c| hidden_oid != Some(c.oid.as_str()))
        .collect();
    let tree_by_oid: HashMap<&str, &str> = visible_raw_commits
        .iter()
        .map(|c| (c.oid.as_str(), c.tree.as_str()))
        .collect();

    let mut commits: Vec<Commit> = Vec::with_capacity(visible_raw_commits.len());
    for raw_c in &visible_raw_commits {
        let comparisons_available = raw_c.comparisons.is_some();
        let comparisons = match &raw_c.comparisons {
            Some(list) => list
                .iter()
                .map(|rc| {
                    let identical_trees = tree_by_oid
                        .get(rc.parent.as_str())
                        .map(|&parent_tree| parent_tree == raw_c.tree.as_str());
                    let raw_paths = rc.paths.iter().map(|p| RawPath::from(p.as_str())).collect();
                    Comparison {
                        parent: rc.parent.clone(),
                        paths: rc.paths.clone(),
                        added: rc.added,
                        deleted: rc.deleted,
                        patch: None,
                        truncated: false,
                        raw_paths,
                        files: Vec::new(),
                        is_root: false,
                        identical_trees,
                        availability: ComparisonAvailability::SummaryOnly,
                    }
                })
                .collect(),
            None => Vec::new(),
        };

        commits.push(Commit {
            oid: raw_c.oid.clone(),
            tree: raw_c.tree.clone(),
            git_subject: raw_c.git_subject.clone(),
            label: raw_c.label.clone(),
            author_display: raw_c.author_display.clone(),
            committed_at: raw_c.committed_at.clone(),
            authored_at: raw_c.authored_at.clone(),
            message: raw_c.git_subject.clone(),
            parents: raw_c.parents.clone(),
            comparisons,
            login: raw_c.login.clone(),
            related_pr: raw_c.related_pr,
            comparisons_available,
        });
    }

    let boundary_parents = validate_commit_dag(&commits, meta.oid_format)?;
    let commits = topological_sort_oldest_first(commits)?;
    let commit_ids: HashSet<&str> = commits.iter().map(|c| c.oid.as_str()).collect();

    let (active_tip, is_replayed, generation) = match &case.replay {
        Some(spec) => {
            if !commit_ids.contains(spec.retain.as_str()) {
                return Err(FixtureError::InvalidReplay {
                    case_id: case.id.clone(),
                    detail: format!("retain commit '{}' missing", spec.retain),
                });
            }
            if replayed {
                (spec.tip_after.clone(), true, 2)
            } else {
                (spec.tip_before.clone(), false, 1)
            }
        }
        None => (case.tip.clone(), false, 1),
    };

    if !commit_ids.contains(active_tip.as_str()) || !commit_ids.contains(case.focus.as_str()) {
        return Err(FixtureError::MissingCaseTarget {
            case_id: case.id.clone(),
        });
    }
    if let Some(topic) = &case.topic
        && !commit_ids.contains(topic.tip.as_str())
    {
        return Err(FixtureError::MissingCaseTarget {
            case_id: case.id.clone(),
        });
    }

    // Filter out any evidence, passages, and links tied to the hidden replay tip.
    let mut withheld_keys: HashSet<String> = HashSet::new();
    if let Some(hidden) = hidden_oid {
        withheld_keys.insert(commit_key(hidden));
        for p in all_passages {
            if p.oid == hidden {
                withheld_keys.insert(p.id.clone());
            }
        }
    }

    let mut evidence: Vec<Evidence> = Vec::with_capacity(case.evidence.len());
    for raw_e in &case.evidence {
        let is_withheld = hidden_oid.is_some_and(|hidden| {
            raw_e.commit.as_deref() == Some(hidden)
                || raw_e.reviewed_tip.as_deref() == Some(hidden)
                || raw_e
                    .passage
                    .as_deref()
                    .is_some_and(|pid| withheld_keys.contains(pid))
        });
        if is_withheld {
            withheld_keys.insert(raw_e.id.clone());
        } else {
            evidence.push(convert_evidence(raw_e));
        }
    }
    let evidence_ids: HashSet<&str> = evidence.iter().map(|e| e.id.as_str()).collect();

    let passages = collect_case_passages(all_passages, &commit_ids, &evidence, meta.oid_format)?;
    let passage_ids: HashSet<&str> = passages.iter().map(|p| p.id.as_str()).collect();

    let mut links = Vec::with_capacity(case.links.len());
    for raw_l in &case.links {
        if withheld_keys.contains(&raw_l.source_id) || withheld_keys.contains(&raw_l.target_id) {
            continue;
        }
        let _ = RelationKind::parse_strict(&raw_l.relation, &raw_l.source_id, &raw_l.target_id)?;
        validate_case_endpoint(
            &raw_l.source_id,
            &raw_l.source_id,
            &raw_l.target_id,
            &commit_ids,
            &evidence_ids,
            &passage_ids,
        )?;
        validate_case_endpoint(
            &raw_l.target_id,
            &raw_l.source_id,
            &raw_l.target_id,
            &commit_ids,
            &evidence_ids,
            &passage_ids,
        )?;
        links.push(Link {
            source_id: raw_l.source_id.clone(),
            target_id: raw_l.target_id.clone(),
            relation: raw_l.relation.clone(),
            evidence_url: raw_l.evidence_url.clone(),
            supporting_record: None,
            origin: OriginKind::Curated,
            visibility: VisibilityScope::Public,
            curated: true,
        });
    }

    let pull_requests = collect_case_pull_requests(all_prs, &commits, &evidence, hidden_oid);

    let mut refs = vec![Ref {
        name: "refs/heads/main".to_string(),
        target: active_tip.clone(),
        kind: RefKind::Branch,
        tag_object: None,
        generation,
        is_head: true,
    }];
    if let Some(topic) = &case.topic {
        let ref_name = topic.label.strip_prefix("PR #").map_or_else(
            || {
                format!(
                    "refs/heads/{}",
                    topic.label.replace(' ', "-").to_ascii_lowercase()
                )
            },
            |num| format!("refs/pull/{num}/head"),
        );
        refs.push(Ref {
            name: ref_name,
            target: topic.tip.clone(),
            kind: RefKind::PullRequest,
            tag_object: None,
            generation: 1,
            is_head: false,
        });
    }

    let snapshot_id = format!("zed-example:{}", case.id);
    let selected_ref = "refs/heads/main".to_string();
    let source = SourceMeta {
        workspace: "example".to_string(),
        kind: SourceKind::Example,
        source_id: snapshot_id.clone(),
        repository: meta.repository.clone(),
        worktree_id: None,
        remote_url: Some(format!("https://github.com/{}", meta.repository)),
        selected_ref: selected_ref.clone(),
        detached_head: false,
        oid_format: meta.oid_format,
        visibility: VisibilityScope::Public,
        generation,
        coverage: meta.coverage.clone(),
        is_shallow: false,
        is_partial: true,
    };

    let mut snapshot = Snapshot {
        id: snapshot_id,
        repository: meta.repository.clone(),
        title: case.title.clone(),
        tip: active_tip,
        selected_ref,
        refs,
        commits,
        evidence,
        links,
        generation,
        case_id: Some(case.id.clone()),
        focus: Some(case.focus.clone()),
        source,
        passages,
        pull_requests,
        topic: case.topic.clone(),
        replay: case.replay.clone(),
        replayed: is_replayed,
        boundary_parents,
        _index: Default::default(),
    };
    snapshot.rebuild_index();
    Ok(snapshot)
}

fn convert_evidence(raw: &RawEvidence) -> Evidence {
    let at = raw.at.clone().unwrap_or_default();
    let is_link_only = DecisionStatus::parse(&raw.status) == DecisionStatus::LinkOnly;
    let provenance = if is_link_only {
        Provenance::link_only(
            ZED_EXAMPLE_SOURCE_LABEL,
            (!raw.source.is_empty()).then(|| raw.source.clone()),
            raw.summary.clone(),
            1,
        )
    } else {
        Provenance {
            origin: if raw.kind == "review" {
                OriginKind::PublicForge
            } else {
                OriginKind::BundledExample
            },
            source_label: ZED_EXAMPLE_SOURCE_LABEL.to_string(),
            primary_url: (!raw.source.is_empty()).then(|| raw.source.clone()),
            curated: true,
            content_available: true,
            missing_reason: None,
            observation_version: 1,
        }
    };

    Evidence {
        id: raw.id.clone(),
        kind: raw.kind.clone(),
        label: raw.label.clone(),
        subject: raw.subject.clone(),
        status: raw.status.clone(),
        summary: raw.summary.clone(),
        at: at.clone(),
        at_kind: raw.at_kind.clone(),
        source: raw.source.clone(),
        author: raw.author.clone(),
        commit: raw.commit.clone(),
        provider: ZED_EXAMPLE_PROVIDER.to_string(),
        opened_at: raw.opened_at.clone(),
        closed_at: raw.closed_at.clone(),
        merged_at: raw.merged_at.clone(),
        closure: raw.closure.clone(),
        reviewed_tip: raw.reviewed_tip.clone(),
        excerpt: raw.excerpt.clone(),
        passage: raw.passage.clone(),
        reason: raw.reason.clone(),
        observation_version: 1,
        permitted_references: Vec::new(),
        provenance,
        visibility: VisibilityScope::Public,
        partial: is_link_only || at.is_empty(),
    }
}

fn collect_case_passages(
    all_passages: &[RawPassage],
    commit_ids: &HashSet<&str>,
    evidence: &[Evidence],
    oid_format: ObjectFormat,
) -> Result<Vec<Passage>, FixtureError> {
    let mut out = Vec::new();
    for raw in all_passages {
        if !commit_ids.contains(raw.oid.as_str()) {
            continue;
        }
        if !oid_format.is_valid_oid(&raw.blob) {
            return Err(FixtureError::Graph(GraphError::InvalidOid {
                field: "passage.blob".to_string(),
                value: raw.blob.clone(),
                expected_format: oid_format,
            }));
        }
        let [start, end] = raw.lines_inclusive;
        if start == 0 || end < start {
            return Err(FixtureError::InvalidPassage {
                passage_id: raw.id.clone(),
            });
        }
        let review_id = evidence
            .iter()
            .find(|e| e.kind == "review" && e.passage.as_deref() == Some(raw.id.as_str()))
            .map(|e| e.id.clone());

        out.push(Passage {
            id: raw.id.clone(),
            oid: raw.oid.clone(),
            blob: raw.blob.clone(),
            path: raw.path.clone(),
            raw_path: Some(RawPath::from(raw.path.as_str())),
            lines_inclusive: (start, end),
            side: PassageSide::parse(&raw.side),
            comparison_parent: None,
            url: raw.url.clone(),
            summary: raw.summary.clone(),
            review_id,
            text_version: None,
            content: None,
            content_state: PassageContentState::UnavailableInSample,
            provenance: Provenance {
                origin: OriginKind::Curated,
                source_label: ZED_EXAMPLE_SOURCE_LABEL.to_string(),
                primary_url: Some(raw.url.clone()),
                curated: true,
                content_available: false,
                missing_reason: Some(
                    "No executable project code is bundled in this sample.".to_string(),
                ),
                observation_version: 1,
            },
        });
    }
    Ok(out)
}

fn collect_case_pull_requests(
    all_prs: &[PullRequest],
    commits: &[Commit],
    evidence: &[Evidence],
    hidden_oid: Option<&str>,
) -> Vec<PullRequest> {
    let commit_oids: HashSet<&str> = commits.iter().map(|c| c.oid.as_str()).collect();
    let related_pr_nums: HashSet<u64> = commits.iter().filter_map(|c| c.related_pr).collect();
    let evidence_pr_nums: HashSet<u64> = evidence
        .iter()
        .filter_map(|e| e.id.strip_prefix("pr:").and_then(|n| n.parse::<u64>().ok()))
        .collect();

    all_prs
        .iter()
        .filter(|pr| {
            if hidden_oid.is_some() && pr.landed.as_deref() == hidden_oid {
                return false;
            }
            let landed_in_case = pr
                .landed
                .as_deref()
                .is_some_and(|oid| commit_oids.contains(oid));
            landed_in_case
                || evidence_pr_nums.contains(&pr.number)
                || related_pr_nums.contains(&pr.number)
        })
        .cloned()
        .collect()
}

fn validate_case_endpoint(
    endpoint: &str,
    source_id: &str,
    target_id: &str,
    commit_ids: &HashSet<&str>,
    evidence_ids: &HashSet<&str>,
    passage_ids: &HashSet<&str>,
) -> Result<(), FixtureError> {
    let valid = if let Some(oid) = strip_commit_key(endpoint) {
        commit_ids.contains(oid)
    } else {
        evidence_ids.contains(endpoint) || passage_ids.contains(endpoint)
    };
    if !valid {
        return Err(FixtureError::Graph(GraphError::BrokenLinkEndpoint {
            source_id: source_id.to_string(),
            target_id: target_id.to_string(),
            missing: endpoint.to_string(),
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        DecisionStatus, EvidenceSource, ParentStatus, PassageContentState, RelationKind, commit_key,
    };

    const TIP_BEFORE: &str = "78edf1df9794e55b68aa1af98cd728102300859c";
    const TIP_AFTER: &str = "d5b6a7f1ec4610dd58ee71a199581eed3ac5ada0";
    const FOCUS_SELECTION: &str = "9bf75d543485f1778362fedf27faf245146da531";
    const FOCUS_PARENT: &str = "d551a5fd50ebb12188b2b168423a0832b4d56ac6";
    const PROPOSAL_TIP: &str = "bf8152b92378b69f35d541309de7635dbde65661";
    const PROPOSAL_CHANGE: &str = "13fc52572759aafc5a72c85d5e2a9a10371d26e8";
    const PROPOSAL_FIRST: &str = "ace29327fe73808b86254e4861af0f1df10d9b9e";

    #[test]
    fn four_isolated_windows_preserve_metadata_and_unique_ids() {
        let before = windows(false);
        let after = windows(true);
        assert_eq!(before.len(), 4);
        assert_eq!(after.len(), 4);
        assert_eq!(metadata().format, "gpui-graph.zed.v1");
        assert_eq!(metadata().repository, "zed-industries/zed");

        let mut ids: Vec<&str> = after.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 4, "each window must have a unique snapshot ID");

        let total_commits: usize = after.iter().map(|s| s.commits.len()).sum();
        let total_evidence: usize = after.iter().map(|s| s.evidence.len()).sum();
        assert_eq!(total_commits, 100);
        assert_eq!(total_evidence, 17);

        // Every window must be topologically sorted oldest-first.
        for snap in &after {
            for (idx, c) in snap.commits.iter().enumerate() {
                for p in &c.parents {
                    if let Some(p_idx) = snap.commit_index(p) {
                        assert!(p_idx < idx, "parent {p} must precede child {}", c.oid);
                    }
                }
            }
            // Out-of-window boundary parent exists for each of the 4 isolated windows.
            assert_eq!(snap.boundary_parents.len(), 1);
            assert_eq!(
                snap.classify_parent(&snap.boundary_parents[0]),
                ParentStatus::OutOfWindowBoundary
            );
        }
    }

    #[test]
    fn case_a_selection_replay_hides_tip_after_by_id_and_preserves_chain() {
        let before = selection(false);
        let after = selection(true);

        // Before replay: 13 commits, tip_before is HEAD, tip_after is hidden by ID, proposal branch retained.
        assert_eq!(before.commits.len(), 13);
        assert_eq!(before.tip, TIP_BEFORE);
        assert!(!before.replayed);
        assert_eq!(before.commit(TIP_AFTER), None);
        assert!(before.commit(FOCUS_SELECTION).is_some());
        assert!(before.commit(PROPOSAL_FIRST).is_some());
        assert!(before.commit(PROPOSAL_CHANGE).is_some());
        assert!(before.commit(PROPOSAL_TIP).is_some());
        assert!(before.pull_request(67320).is_none());
        assert!(before.pull_request(63322).is_some());

        // After replay: 14 commits, tip_after advances HEAD, generation increments, selection survives.
        assert_eq!(after.commits.len(), 14);
        assert_eq!(after.tip, TIP_AFTER);
        assert!(after.replayed);
        assert!(after.generation > before.generation);
        assert!(after.commit(TIP_AFTER).is_some());
        assert!(after.pull_request(67320).is_some());

        // Shipped commit has exactly one Git parent (d551a5f), NOT proposal tip bf8152b.
        let shipped = after.commit(FOCUS_SELECTION).expect("9bf75d5");
        assert_eq!(shipped.parents, vec![FOCUS_PARENT]);
        assert!(!shipped.is_merge());

        // Proposal branch has 3 commits.
        assert_eq!(
            after.commit(PROPOSAL_TIP).unwrap().parents,
            vec![PROPOSAL_CHANGE]
        );
        assert_eq!(
            after.commit(PROPOSAL_CHANGE).unwrap().parents,
            vec![PROPOSAL_FIRST]
        );

        // New tip d5b6a7f touches git_graph.rs but stays OUT of the decision chain.
        let new_tip_cmp = after
            .commit(TIP_AFTER)
            .unwrap()
            .default_comparison()
            .expect("d5b6a7f comparison");
        assert!(
            new_tip_cmp
                .paths
                .contains(&"crates/git_ui/src/git_graph.rs".to_string())
        );
        assert!(after.evidence_for_commit(TIP_AFTER).is_empty());
        assert!(after.links_for(&commit_key(TIP_AFTER)).is_empty());

        // Issue #61299 links to 3 proposals with distinct closure metadata.
        let issue_incoming = after.links_to("issue:61299");
        assert_eq!(issue_incoming.len(), 3);
        let pr61666 = after.record("pr:61666").unwrap();
        let pr67263 = after.record("pr:67263").unwrap();
        assert_eq!(pr61666.decision_status(), DecisionStatus::Closed);
        assert_eq!(pr67263.decision_status(), DecisionStatus::Closed);
        assert!(pr61666.closure.is_some());
        assert!(pr67263.closure.is_some());
        assert!(
            after
                .links_from("pr:67263")
                .iter()
                .any(|l| l.relation_kind() == RelationKind::ClosedInFavorOf
                    && l.target_id == "pr:63322")
        );

        // Linked passage code:selected-sha and review:6020488479 bidirectional links & provenance.
        let review = after.record("review:6020488479").unwrap();
        assert_eq!(review.reviewed_tip.as_deref(), Some(PROPOSAL_TIP));
        assert_eq!(review.passage.as_deref(), Some("code:selected-sha"));
        assert!(
            review
                .excerpt
                .as_deref()
                .unwrap()
                .contains("expanded folders")
        );

        let passage = after.passage("code:selected-sha").unwrap();
        assert_eq!(passage.oid, FOCUS_SELECTION);
        assert_eq!(passage.lines_inclusive, (2412, 2423));
        assert_eq!(passage.path, "crates/git_ui/src/git_graph.rs");
        assert_eq!(
            passage.content_state,
            PassageContentState::UnavailableInSample
        );
        assert!(passage.provenance.curated);

        // Reverse links work via EvidenceSource too.
        let src = after.evidence_source();
        assert!(!src.links_for_anchor("code:selected-sha").is_empty());
        assert!(
            !src.passages_for_anchor(&commit_key(FOCUS_SELECTION))
                .is_empty()
        );
    }

    #[test]
    fn case_b_receipts_prerequisites_gap_and_link_only_delta_reference() {
        let snap = receipts();
        assert_eq!(snap.commits.len(), 40);
        assert_eq!(snap.evidence.len(), 4);

        // #65420 opened before #65502 and #65504, yet depends on both.
        let pr65420 = snap.pull_request(65420).unwrap();
        let pr65502 = snap.pull_request(65502).unwrap();
        let pr65504 = snap.pull_request(65504).unwrap();
        assert!(pr65420.created_at < pr65502.created_at);
        assert!(pr65420.created_at < pr65504.created_at);

        let deps: Vec<&str> = snap
            .links_from("pr:65420")
            .into_iter()
            .filter(|l| l.relation_kind() == RelationKind::DependsOn)
            .map(|l| l.target_id.as_str())
            .collect();
        assert!(deps.contains(&"pr:65502"));
        assert!(deps.contains(&"pr:65504"));

        // Walk 38 first-parent steps from d67bbfd to c66312b (37 intervening commits).
        let mut cursor = "d67bbfda3c010bce64a5a9a1bb7977ef2423fd03";
        for _ in 0..38 {
            cursor = snap.commit(cursor).unwrap().first_parent().unwrap();
        }
        assert_eq!(cursor, "c66312b200d113694fca08c1d468669028a09a0e");

        // Interior commits without bundled comparisons report unavailable diff cleanly.
        let interior = snap
            .commit("0943bcb76cd57b06f35bb8ef7885368e24205527")
            .expect("interior commit in 37-commit gap");
        assert!(interior.is_diff_unavailable());

        // Delta reference has no inferred content, unknown timestamp, link_only status.
        let delta_ref = snap.record("reference:65420").unwrap();
        assert!(delta_ref.is_link_only());
        assert_eq!(delta_ref.timestamp(), None);
        assert_eq!(delta_ref.author, None);
        assert!(!delta_ref.provenance.content_available);
    }

    #[test]
    fn case_c_highlights_reversal_unknown_reason_and_multi_buffer_relanding() {
        let snap = highlights();
        assert_eq!(snap.commits.len(), 28);
        assert_eq!(snap.evidence.len(), 3);

        // Trace #48321 -> #48416 (reverts) -> #48433 (relands).
        assert!(
            snap.links_from("pr:48416")
                .iter()
                .any(|l| l.relation_kind() == RelationKind::Reverts && l.target_id == "pr:48321")
        );
        assert!(
            snap.links_from("pr:48433")
                .iter()
                .any(|l| l.relation_kind() == RelationKind::Relands && l.target_id == "pr:48321")
        );

        // Reversal commit dd6f327 is recognized as a verified revert, and its reason remains unknown.
        let revert_ev = snap.record("pr:48416").unwrap();
        assert!(!revert_ev.has_stated_reason());
        assert!(snap.is_verified_revert("dd6f327c999ba111e38f967ff10c2e8de9cafa1a"));
        assert!(!snap.is_verified_revert("0dd09b6097b8245e1d7f0a4ace99b831e813c8d8"));

        // Relanding commit 0dd09b6 touches crates/multi_buffer/src/multi_buffer.rs.
        let reland = snap
            .commit("0dd09b6097b8245e1d7f0a4ace99b831e813c8d8")
            .unwrap();
        let cmp = reland.default_comparison().unwrap();
        assert!(
            cmp.paths
                .contains(&"crates/multi_buffer/src/multi_buffer.rs".to_string())
        );
    }

    #[test]
    fn case_d_clipboard_preserves_five_merges_empty_parent_diff_and_independent_pr19() {
        let snap = clipboard();
        assert_eq!(snap.commits.len(), 18);
        assert_eq!(snap.evidence.len(), 4);

        let merges: Vec<&crate::model::Commit> =
            snap.commits.iter().filter(|c| c.is_merge()).collect();
        assert_eq!(merges.len(), 5);

        // At fb3a190: parent 0 = 0a2d2aa (12 paths), parent 1 = 40980ed (0 paths, real empty diff).
        let merge = snap
            .commit("fb3a190a038404b56829b32a6cdcf40f2703f8ae")
            .unwrap();
        assert_eq!(merge.parents.len(), 2);
        let p0 = &merge.parents[0];
        let p1 = &merge.parents[1];
        assert!(p0.starts_with("0a2d2aa"));
        assert!(p1.starts_with("40980ed"));

        let cmp0 = merge.comparison_for(p0).unwrap();
        let cmp1 = merge.comparison_for(p1).unwrap();
        assert_eq!(cmp0.paths.len(), 12);
        assert!(!cmp0.is_empty_diff());
        assert_eq!(cmp1.paths.len(), 0);
        assert!(cmp1.is_empty_diff());
        assert_eq!(cmp1.identical_trees, Some(true));
        assert!(!merge.is_diff_unavailable());

        // #19 is independent (no depends_on / addresses link to #18).
        let pr19_links = snap.links_for("pr:19");
        assert_eq!(pr19_links.len(), 1);
        assert_eq!(pr19_links[0].link.relation_kind(), RelationKind::LandedAs);
    }

    #[test]
    fn bundled_fixture_parses_once_preserves_compact_scroll_commit_and_rejects_malformed_inputs() {
        // Parsed once via OnceLock (same static pointer every call).
        assert!(std::ptr::eq(metadata(), metadata()));

        // §11 compact refresh commit d3bba51 preserves all 19 changed paths.
        let sel = selection(false);
        let d3 = sel
            .commit("d3bba51492c0d68d92de388204f6e257fd2b0740")
            .expect("d3bba51 in selection");
        assert_eq!(d3.default_comparison().unwrap().paths.len(), 19);

        // Replay ref diff moves refs/heads/main from tip_before to tip_after while keeping PR #63322 ref stable.
        let sel_after = selection(true);
        let ref_diff = sel.diff_refs(&sel_after);
        assert!(ref_diff.added.is_empty());
        assert!(ref_diff.removed.is_empty());
        assert_eq!(
            ref_diff.moved,
            vec![(
                "refs/heads/main".to_string(),
                TIP_BEFORE.to_string(),
                TIP_AFTER.to_string()
            )]
        );
        assert_eq!(
            sel.ref_by_name("refs/pull/63322/head").unwrap().target,
            PROPOSAL_TIP
        );

        // Verify total 30 comparisons across 25 commits across all 4 windows.
        let all = windows(true);
        let commits_with_comparisons: usize = all
            .iter()
            .flat_map(|w| &w.commits)
            .filter(|c| !c.comparisons.is_empty())
            .count();
        let total_comparisons: usize = all
            .iter()
            .flat_map(|w| &w.commits)
            .map(|c| c.comparisons.len())
            .sum();
        assert_eq!(commits_with_comparisons, 25);
        assert_eq!(total_comparisons, 30);

        // Negative fixture checks: wrong format version and forbidden "parent" evidence link.
        let wrong_fmt = ZED_FIXTURE_JSON.replace("gpui-graph.zed.v1", "gpui-graph.zed.v99");
        assert!(matches!(
            parse_fixture_json(&wrong_fmt, false),
            Err(FixtureError::UnsupportedFormat(_))
        ));

        let bad_parent_link =
            ZED_FIXTURE_JSON.replace("\"relation\": \"addresses\"", "\"relation\": \"parent\"");
        assert!(matches!(
            parse_fixture_json(&bad_parent_link, false),
            Err(FixtureError::Graph(
                GraphError::EvidenceParentLinkForbidden { .. }
            ))
        ));
    }

    #[test]
    fn replay_withholds_links_and_passages_referencing_withheld_evidence() {
        let mut zed_val: serde_json::Value =
            serde_json::from_str(ZED_FIXTURE_JSON).expect("valid bundled json");
        zed_val["cases"][0]["evidence"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "pr:67320",
                "kind": "proposal",
                "label": "Match selection colors",
                "subject": "selection",
                "status": "merged",
                "summary": "Dependent on tip_after",
                "at": "2026-11-23T11:30:55Z",
                "at_kind": "merged",
                "source": "https://github.com/zed-industries/zed/pull/67320",
                "commit": TIP_AFTER
            }));
        zed_val["cases"][0]["links"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "source_id": "pr:67320",
                "relation": "mentions",
                "target_id": "issue:61299",
                "evidence_url": "https://github.com/zed-industries/zed/pull/67320"
            }));
        let mutated = serde_json::to_string(&zed_val).unwrap();

        let before = parse_fixture_json(&mutated, false)
            .expect("before replay must cleanly withhold links referencing withheld evidence");
        assert_eq!(before[0].record("pr:67320"), None);
        assert!(before[0].links_from("pr:67320").is_empty());

        let after = parse_fixture_json(&mutated, true)
            .expect("after replay must include pr:67320 and its link");
        assert!(after[0].record("pr:67320").is_some());
        assert_eq!(after[0].links_from("pr:67320").len(), 1);
    }
}
