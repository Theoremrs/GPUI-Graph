//! Evidence search provider: PRs, issues, reviews, outcomes, references, and linked passages (§5, §9).
//! Uses trusted `icons::evidence` resolution and primary forge numbering (`#63322`, `63322`).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::icons;
use crate::model::{Evidence, PassageContentState, Snapshot};

use super::engine::compare_hits;
use super::matching::{CandidateFields, score_candidate};
use super::{
    ActivationCheck, AllowedScopes, CoverageState, ScopedKey, SearchBatch, SearchDestination,
    SearchHit, SearchKind, SearchProvider, SearchRequest, SourceDescriptor, trusted_icon_key,
};

const SUPPORTED_KINDS: [SearchKind; 7] = [
    SearchKind::Issue,
    SearchKind::Proposal,
    SearchKind::Review,
    SearchKind::Outcome,
    SearchKind::Reference,
    SearchKind::Decision,
    SearchKind::Passage,
];

struct IndexedEvidence {
    snapshot_id: String,
    key: String,
    key_lower: String,
    kind: SearchKind,
    label: String,
    label_lower: String,
    summary_lower: String,
    excerpt_lower: String,
    reason_lower: String,
    status: String,
    status_lower: String,
    author: Option<String>,
    author_lower: String,
    source_lower: String,
    passage_lower: String,
    at: String,
    at_kind: String,
    forge_number: Option<u64>,
    forge_label: Option<String>,
    commit_key: Option<String>,
    passage_id: Option<String>,
    icon_key: &'static str,
    paths: Vec<String>,
}

/// Pure, read-only search provider over curated [`Evidence`] records across snapshot windows.
pub struct EvidenceSearchProvider {
    provider_id: String,
    source: SourceDescriptor,
    coverage: CoverageState,
    records: Vec<IndexedEvidence>,
    records_by_key: HashMap<String, usize>,
    denied_keys: BTreeSet<String>,
}

impl EvidenceSearchProvider {
    /// Builds an indexed evidence provider across one or more snapshot windows sharing `source`.
    pub fn new(
        provider_id: impl Into<String>,
        source: SourceDescriptor,
        snapshots: Vec<Arc<Snapshot>>,
    ) -> Self {
        let mut records = Vec::new();
        let mut records_by_key = HashMap::new();
        let mut denied_keys = BTreeSet::new();

        for snap in &snapshots {
            if !snap.source.visibility.is_accessible() {
                for ev in &snap.evidence {
                    denied_keys.insert(ev.id.clone());
                }
                for passage in &snap.passages {
                    denied_keys.insert(passage.id.clone());
                }
                continue;
            }
            for ev in &snap.evidence {
                if !ev.visibility.is_accessible() {
                    denied_keys.insert(ev.id.clone());
                    continue;
                }
                if records_by_key.contains_key(&ev.id) {
                    continue;
                }
                let kind = evidence_kind(&ev.kind);
                let (forge_number, forge_label) = extract_primary_forge_number(&ev.id, &kind);
                let commit_key = ev
                    .commit
                    .as_deref()
                    .map(|oid| format!("commit:{}", oid.to_ascii_lowercase()));

                // Use direct `ev.passage` when present, falling back to linked passage IDs.
                let passage_id = ev.passage.clone().or_else(|| {
                    snap.links.iter().find_map(|link| {
                        if link.source_id == ev.id
                            && (link.target_id.starts_with("code:")
                                || link.target_id.starts_with("passage:"))
                        {
                            Some(link.target_id.clone())
                        } else if link.target_id == ev.id
                            && (link.source_id.starts_with("code:")
                                || link.source_id.starts_with("passage:"))
                        {
                            Some(link.source_id.clone())
                        } else {
                            None
                        }
                    })
                });

                // Associate known paths from the linked commit so `path:` filters work cleanly.
                let mut paths = Vec::new();
                if let Some(oid) = ev.commit.as_deref()
                    && let Some(commit) = snap.commit(oid)
                {
                    for cmp in &commit.comparisons {
                        for p in &cmp.paths {
                            if !paths.contains(p) {
                                paths.push(p.clone());
                            }
                        }
                    }
                }

                let icon_key =
                    trusted_icon_key(icons::evidence(ev), fallback_icon_for_evidence(&kind));
                let idx = records.len();
                records_by_key.insert(ev.id.clone(), idx);

                records.push(IndexedEvidence {
                    snapshot_id: snap.id.clone(),
                    key_lower: ev.id.to_ascii_lowercase(),
                    key: ev.id.clone(),
                    kind,
                    label_lower: ev.label.to_ascii_lowercase(),
                    label: ev.label.clone(),
                    summary_lower: ev.summary.to_ascii_lowercase(),
                    excerpt_lower: ev
                        .excerpt
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    reason_lower: ev
                        .reason
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    status_lower: ev.status.to_ascii_lowercase(),
                    status: ev.status.clone(),
                    author_lower: ev
                        .author
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    author: ev.author.clone(),
                    source_lower: ev.source.to_ascii_lowercase(),
                    passage_lower: passage_id
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    at: ev.at.clone(),
                    at_kind: ev.at_kind.clone(),
                    forge_number,
                    forge_label,
                    commit_key,
                    passage_id,
                    icon_key,
                    paths,
                });
            }

            // Index accessible linked passages so `type:passage` queries resolve cleanly (§5, §7).
            for passage in &snap.passages {
                if matches!(passage.content_state, PassageContentState::Restricted) {
                    denied_keys.insert(passage.id.clone());
                    continue;
                }
                if records_by_key.contains_key(&passage.id) {
                    continue;
                }
                let commit_key = (!passage.oid.is_empty())
                    .then(|| format!("commit:{}", passage.oid.to_ascii_lowercase()));
                let label = format!(
                    "{} (L{}-L{})",
                    passage.path, passage.lines_inclusive.0, passage.lines_inclusive.1
                );
                let excerpt_lower = if passage.content_state.is_available() {
                    passage
                        .content
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                } else {
                    String::new()
                };
                let status = if passage.content_state.is_available() {
                    "available"
                } else {
                    "anchored"
                };
                let idx = records.len();
                records_by_key.insert(passage.id.clone(), idx);
                records.push(IndexedEvidence {
                    snapshot_id: snap.id.clone(),
                    key_lower: passage.id.to_ascii_lowercase(),
                    key: passage.id.clone(),
                    kind: SearchKind::Passage,
                    label_lower: label.to_ascii_lowercase(),
                    label,
                    summary_lower: passage.summary.to_ascii_lowercase(),
                    excerpt_lower,
                    reason_lower: String::new(),
                    status_lower: status.to_string(),
                    status: status.to_string(),
                    author_lower: String::new(),
                    author: None,
                    source_lower: passage.url.to_ascii_lowercase(),
                    passage_lower: passage.id.to_ascii_lowercase(),
                    at: String::new(),
                    at_kind: String::new(),
                    forge_number: None,
                    forge_label: None,
                    commit_key,
                    passage_id: Some(passage.id.clone()),
                    icon_key: "reference",
                    paths: vec![passage.path.clone()],
                });
            }
        }

        Self {
            provider_id: provider_id.into(),
            source,
            coverage: CoverageState::Complete,
            records,
            records_by_key,
            denied_keys,
        }
    }

    pub fn from_snapshot(
        provider_id: impl Into<String>,
        source: SourceDescriptor,
        snapshot: Arc<Snapshot>,
    ) -> Self {
        Self::new(provider_id, source, vec![snapshot])
    }

    pub fn with_coverage(mut self, coverage: CoverageState) -> Self {
        self.coverage = coverage;
        self
    }

    fn build_context(&self, r: &IndexedEvidence) -> String {
        let mut parts = vec![r.key.clone()];
        if !r.status.is_empty() {
            parts.push(r.status.clone());
        }
        if let Some(author) = &r.author
            && !author.is_empty()
        {
            parts.push(author.clone());
        }
        if !r.at.is_empty() {
            if !r.at_kind.is_empty() {
                parts.push(format!("{} {}", r.at_kind, r.at));
            } else {
                parts.push(r.at.clone());
            }
        }
        parts.join(" · ")
    }

    fn build_destination(&self, r: &IndexedEvidence) -> SearchDestination {
        SearchDestination::Evidence {
            source_id: self.source.id.clone(),
            snapshot_id: r.snapshot_id.clone(),
            key: r.key.clone(),
            passage_id: r.passage_id.clone(),
            commit_key: r.commit_key.clone(),
        }
    }
}

impl SearchProvider for EvidenceSearchProvider {
    fn id(&self) -> &str {
        &self.provider_id
    }

    fn source(&self) -> &SourceDescriptor {
        &self.source
    }

    fn supported_kinds(&self) -> &[SearchKind] {
        &SUPPORTED_KINDS
    }

    fn search(&self, request: &SearchRequest) -> SearchBatch {
        if !request.allowed.is_source_allowed(&self.source.id) {
            return SearchBatch::empty(
                &self.provider_id,
                &self.source.id,
                request.generation,
                CoverageState::Complete,
            );
        }
        if matches!(
            self.coverage,
            CoverageState::Offline { .. } | CoverageState::Failed { .. }
        ) {
            return SearchBatch::empty(
                &self.provider_id,
                &self.source.id,
                request.generation,
                self.coverage.clone(),
            );
        }
        if request.query.is_empty()
            || !request.query.matches_repo(&self.source)
            || request.cancel.is_cancelled()
        {
            return SearchBatch::empty(
                &self.provider_id,
                &self.source.id,
                request.generation,
                self.coverage.clone(),
            );
        }

        let query = &request.query;
        let mut hits = Vec::new();

        for r in &self.records {
            if request.cancel.is_cancelled() {
                return SearchBatch::empty(
                    &self.provider_id,
                    &self.source.id,
                    request.generation,
                    self.coverage.clone(),
                );
            }
            if !query.matches_kind(&r.kind) {
                continue;
            }
            if query.has_path_filters() && !query.matches_path_filters(&r.paths) {
                continue;
            }
            let scoped_key = ScopedKey::new(self.source.id.clone(), r.key.clone());
            if !request.allowed.is_key_allowed(&scoped_key) {
                continue;
            }

            let primary = [("label", r.label_lower.as_str())];
            let secondary = [
                ("review excerpt", r.excerpt_lower.as_str()),
                ("summary", r.summary_lower.as_str()),
                ("reason", r.reason_lower.as_str()),
                ("author", r.author_lower.as_str()),
                ("status", r.status_lower.as_str()),
                ("passage", r.passage_lower.as_str()),
                ("source", r.source_lower.as_str()),
            ];
            let fields = CandidateFields {
                key_lower: &r.key_lower,
                oid_lower: None,
                oid_format: self.source.oid_format,
                forge_number: r.forge_number,
                forge_label: r.forge_label.as_deref(),
                exact_identifiers: &[],
                primary_fields: &primary,
                secondary_fields: &secondary,
                path_basename: None,
                full_path: None,
            };

            if let Some(outcome) = score_candidate(query, &fields) {
                let reason = if r.passage_id.is_some()
                    && matches!(r.kind, SearchKind::Review)
                    && !outcome.reason.contains("passage")
                {
                    format!("{} (linked passage)", outcome.reason)
                } else {
                    outcome.reason
                };
                hits.push(SearchHit {
                    scoped_key,
                    provider_id: self.provider_id.clone(),
                    source_label: self.source.label.clone(),
                    origin: self.source.origin,
                    kind: r.kind.clone(),
                    label: r.label.clone(),
                    context: self.build_context(r),
                    match_reason: reason,
                    icon_key: r.icon_key.to_string(),
                    rank: outcome.rank,
                    recency: (!r.at.is_empty()).then(|| r.at.clone()),
                    destination: self.build_destination(r),
                });
            }
        }

        let current = request.allowed.current_source.as_deref();
        hits.sort_by(|a, b| compare_hits(a, b, current));
        if hits.len() > request.limit {
            hits.truncate(request.limit);
        }

        SearchBatch {
            provider_id: self.provider_id.clone(),
            source_id: self.source.id.clone(),
            generation: request.generation,
            hits,
            coverage: self.coverage.clone(),
            next_cursor: None,
        }
    }

    fn validate(&self, key: &ScopedKey, allowed: &AllowedScopes) -> ActivationCheck {
        if key.source_id != self.source.id {
            return ActivationCheck::Stale {
                reason: "Source mismatch".into(),
            };
        }
        if !allowed.is_key_allowed(key) || self.denied_keys.contains(&key.key) {
            return ActivationCheck::Denied;
        }
        if let Some(&idx) = self.records_by_key.get(&key.key) {
            return ActivationCheck::Valid(self.build_destination(&self.records[idx]));
        }
        ActivationCheck::Stale {
            reason: format!(
                "Evidence record `{}` is no longer present in `{}`",
                key.key, self.source.label
            ),
        }
    }
}

fn evidence_kind(kind: &str) -> SearchKind {
    match kind {
        "issue" => SearchKind::Issue,
        "proposal" | "pr" => SearchKind::Proposal,
        "review" => SearchKind::Review,
        "outcome" | "result" => SearchKind::Outcome,
        "reference" => SearchKind::Reference,
        "decision" => SearchKind::Decision,
        "passage" => SearchKind::Passage,
        other => SearchKind::Custom(other.to_string()),
    }
}

fn fallback_icon_for_evidence(kind: &SearchKind) -> &'static str {
    match kind {
        SearchKind::Issue => "issue",
        SearchKind::Proposal => "proposal",
        SearchKind::Review => "review",
        SearchKind::Reference => "reference",
        _ => "decision",
    }
}

/// Only primary PR (`pr:<N>`) and Issue (`issue:<N>`) records claim a primary forge number.
/// Derived outcomes (`result:63322`) and references (`reference:65420`) do not cause false
/// ambiguity with the primary PR/issue identifier.
fn extract_primary_forge_number(id: &str, kind: &SearchKind) -> (Option<u64>, Option<String>) {
    if matches!(kind, SearchKind::Proposal)
        && let Some(rest) = id.strip_prefix("pr:")
        && let Ok(num) = rest.parse::<u64>()
    {
        return (Some(num), Some(format!("PR #{num}")));
    }
    if matches!(kind, SearchKind::Issue)
        && let Some(rest) = id.strip_prefix("issue:")
        && let Ok(num) = rest.parse::<u64>()
    {
        return (Some(num), Some(format!("Issue #{num}")));
    }
    (None, None)
}

#[allow(dead_code)]
fn _assert_evidence_type(_: &Evidence) {}
