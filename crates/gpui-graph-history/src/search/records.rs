//! Reusable provider and builder for Compute objects, test documents, synthetic OID
//! collision suites, and arbitrary host records (§5, §9).
//!
//! Enforces per-record `accessible` BEFORE indexing, OID prefix disambiguation, counting,
//! ranking, snippets, or caching.

use std::collections::{BTreeSet, HashMap};

use super::engine::compare_hits;
use super::matching::{CandidateFields, score_candidate, unambiguous_oid_prefixes};
use super::{
    ActivationCheck, AllowedScopes, CoverageState, ScopedKey, SearchBatch, SearchDestination,
    SearchHit, SearchKind, SearchProvider, SearchRequest, SourceDescriptor, trusted_icon_key,
};

/// A host-defined searchable record for [`RecordProviderBuilder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRecord {
    pub key: String,
    pub kind: SearchKind,
    pub label: String,
    pub context: String,
    pub body: String,
    pub aliases: Vec<String>,
    pub oid: Option<String>,
    pub paths: Vec<String>,
    pub recency: Option<String>,
    pub icon_key: String,
    pub accessible: bool,
    pub destination: SearchDestination,
}

impl SearchRecord {
    /// Helper for a Compute machine (`key = "machine:<id>"`).
    pub fn compute_machine(
        source_id: impl Into<String>,
        id: impl AsRef<str>,
        name: impl Into<String>,
        context: impl Into<String>,
    ) -> Self {
        let source_id = source_id.into();
        let id_str = id.as_ref();
        let key = format!("machine:{id_str}");
        Self {
            destination: SearchDestination::Compute {
                source_id,
                key: key.clone(),
            },
            key,
            kind: SearchKind::Machine,
            label: name.into(),
            context: context.into(),
            body: String::new(),
            aliases: vec![id_str.to_string()],
            oid: None,
            paths: Vec::new(),
            recency: None,
            icon_key: "terminal".into(),
            accessible: true,
        }
    }

    /// Helper for a Compute agent run (`key = "run:<id>"`).
    pub fn compute_run(
        source_id: impl Into<String>,
        id: impl AsRef<str>,
        title: impl Into<String>,
        context: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        let source_id = source_id.into();
        let id_str = id.as_ref();
        let key = format!("run:{id_str}");
        Self {
            destination: SearchDestination::Compute {
                source_id,
                key: key.clone(),
            },
            key,
            kind: SearchKind::Run,
            label: title.into(),
            context: context.into(),
            body: body.into(),
            aliases: vec![id_str.to_string()],
            oid: None,
            paths: Vec::new(),
            recency: None,
            icon_key: "agent".into(),
            accessible: true,
        }
    }

    /// Helper for a Compute build (`key = "build:<machine_id>/<build_id>"`).
    pub fn compute_build(
        source_id: impl Into<String>,
        machine_id: impl AsRef<str>,
        build_id: impl AsRef<str>,
        name: impl Into<String>,
        context: impl Into<String>,
    ) -> Self {
        let source_id = source_id.into();
        let machine = machine_id.as_ref();
        let build = build_id.as_ref();
        let key = format!("build:{machine}/{build}");
        Self {
            destination: SearchDestination::Compute {
                source_id,
                key: key.clone(),
            },
            key,
            kind: SearchKind::Build,
            label: name.into(),
            context: context.into(),
            body: String::new(),
            aliases: vec![format!("{machine}/{build}")],
            oid: None,
            paths: Vec::new(),
            recency: None,
            icon_key: "build".into(),
            accessible: true,
        }
    }

    /// Helper for an opaque host-owned record (e.g. test documents, synthetic objects).
    pub fn opaque(
        provider_id: impl Into<String>,
        source_id: impl Into<String>,
        key: impl Into<String>,
        kind: SearchKind,
        label: impl Into<String>,
        context: impl Into<String>,
        payload: impl Into<String>,
    ) -> Self {
        let provider_id = provider_id.into();
        let source_id = source_id.into();
        let key = key.into();
        let fallback = default_icon_for_kind(&kind);
        Self {
            destination: SearchDestination::Opaque {
                provider_id,
                source_id,
                key: key.clone(),
                payload: payload.into(),
            },
            key,
            kind,
            label: label.into(),
            context: context.into(),
            body: String::new(),
            aliases: Vec::new(),
            oid: None,
            paths: Vec::new(),
            recency: None,
            icon_key: fallback.into(),
            accessible: true,
        }
    }

    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.aliases.push(alias.into());
        self
    }

    pub fn with_oid(mut self, oid: impl Into<String>) -> Self {
        self.oid = Some(oid.into());
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.paths.push(path.into());
        self
    }

    pub fn with_recency(mut self, recency: impl Into<String>) -> Self {
        self.recency = Some(recency.into());
        self
    }

    /// Sets a trusted catalog icon key (validated at build time against the 28-key catalog).
    pub fn with_icon(mut self, icon_key: impl Into<String>) -> Self {
        self.icon_key = icon_key.into();
        self
    }

    pub fn with_accessible(mut self, accessible: bool) -> Self {
        self.accessible = accessible;
        self
    }
}

/// Fluent builder for [`RecordSearchProvider`].
pub struct RecordProviderBuilder {
    provider_id: String,
    source: SourceDescriptor,
    records: Vec<SearchRecord>,
    coverage: CoverageState,
}

impl RecordProviderBuilder {
    pub fn new(provider_id: impl Into<String>, source: SourceDescriptor) -> Self {
        Self {
            provider_id: provider_id.into(),
            source,
            records: Vec::new(),
            coverage: CoverageState::Complete,
        }
    }

    pub fn record(mut self, record: SearchRecord) -> Self {
        self.records.push(record);
        self
    }

    pub fn records(mut self, records: impl IntoIterator<Item = SearchRecord>) -> Self {
        self.records.extend(records);
        self
    }

    pub fn with_coverage(mut self, coverage: CoverageState) -> Self {
        self.coverage = coverage;
        self
    }

    pub fn build(self) -> RecordSearchProvider {
        // Strict access boundary: inaccessible records are NEVER indexed, counted, or cached.
        let mut denied_keys = BTreeSet::new();
        let mut accessible_records = Vec::new();
        for rec in self.records {
            if !rec.accessible {
                denied_keys.insert(rec.key);
            } else {
                accessible_records.push(rec);
            }
        }

        let oid_strings: Vec<String> = accessible_records
            .iter()
            .filter_map(|r| r.oid.as_deref().map(str::to_ascii_lowercase))
            .collect();
        let oid_refs: Vec<&str> = oid_strings.iter().map(String::as_str).collect();
        let prefixes = unambiguous_oid_prefixes(&oid_refs, 7);

        let mut indexed = Vec::with_capacity(accessible_records.len());
        let mut by_key = HashMap::with_capacity(accessible_records.len());
        let mut kinds_set = BTreeSet::new();

        for rec in accessible_records {
            if by_key.contains_key(&rec.key) {
                continue;
            }
            kinds_set.insert(rec.kind.clone());
            let oid_lower = rec.oid.as_deref().map(str::to_ascii_lowercase);
            let short_oid = oid_lower.as_deref().and_then(|o| prefixes.get(o).cloned());
            let fallback_icon = default_icon_for_kind(&rec.kind);
            let icon_key = trusted_icon_key(&rec.icon_key, fallback_icon);
            let aliases_lower: Vec<String> =
                rec.aliases.iter().map(|a| a.to_ascii_lowercase()).collect();
            let idx = indexed.len();
            by_key.insert(rec.key.clone(), idx);

            indexed.push(IndexedRecord {
                key_lower: rec.key.to_ascii_lowercase(),
                key: rec.key,
                kind: rec.kind,
                label_lower: rec.label.to_ascii_lowercase(),
                label: rec.label,
                context_lower: rec.context.to_ascii_lowercase(),
                context: rec.context,
                body_lower: rec.body.to_ascii_lowercase(),
                aliases_lower,
                oid_lower,
                short_oid,
                paths: rec.paths,
                recency: rec.recency,
                icon_key,
                destination: rec.destination,
            });
        }

        let supported_kinds = kinds_set.into_iter().collect();

        RecordSearchProvider {
            provider_id: self.provider_id,
            source: self.source,
            coverage: self.coverage,
            supported_kinds,
            records: indexed,
            by_key,
            denied_keys,
        }
    }
}

struct IndexedRecord {
    key: String,
    key_lower: String,
    kind: SearchKind,
    label: String,
    label_lower: String,
    context: String,
    context_lower: String,
    body_lower: String,
    aliases_lower: Vec<String>,
    oid_lower: Option<String>,
    short_oid: Option<String>,
    paths: Vec<String>,
    recency: Option<String>,
    icon_key: &'static str,
    destination: SearchDestination,
}

/// Reusable search provider for Compute, test documents, synthetic objects, or arbitrary host data.
pub struct RecordSearchProvider {
    provider_id: String,
    source: SourceDescriptor,
    coverage: CoverageState,
    supported_kinds: Vec<SearchKind>,
    records: Vec<IndexedRecord>,
    by_key: HashMap<String, usize>,
    denied_keys: BTreeSet<String>,
}

impl RecordSearchProvider {
    /// Returns the unambiguous display OID prefix for an accessible OID-bearing record.
    pub fn unambiguous_prefix(&self, key: &str) -> Option<&str> {
        let idx = *self.by_key.get(key)?;
        self.records[idx].short_oid.as_deref()
    }
}

impl SearchProvider for RecordSearchProvider {
    fn id(&self) -> &str {
        &self.provider_id
    }

    fn source(&self) -> &SourceDescriptor {
        &self.source
    }

    fn supported_kinds(&self) -> &[SearchKind] {
        &self.supported_kinds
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

            let alias_refs: Vec<&str> = r.aliases_lower.iter().map(String::as_str).collect();
            let primary = [("name", r.label_lower.as_str())];
            let secondary = [
                ("context", r.context_lower.as_str()),
                ("body", r.body_lower.as_str()),
            ];
            let fields = CandidateFields {
                key_lower: &r.key_lower,
                oid_lower: r.oid_lower.as_deref(),
                oid_format: self.source.oid_format,
                forge_number: None,
                forge_label: None,
                exact_identifiers: &alias_refs,
                primary_fields: &primary,
                secondary_fields: &secondary,
                path_basename: None,
                full_path: None,
            };

            if let Some(outcome) = score_candidate(query, &fields) {
                let context = match (&r.short_oid, r.context.is_empty()) {
                    (Some(short), true) => short.clone(),
                    (Some(short), false) => format!("{short} · {}", r.context),
                    (None, _) => r.context.clone(),
                };
                hits.push(SearchHit {
                    scoped_key,
                    provider_id: self.provider_id.clone(),
                    source_label: self.source.label.clone(),
                    origin: self.source.origin,
                    kind: r.kind.clone(),
                    label: r.label.clone(),
                    context,
                    match_reason: outcome.reason,
                    icon_key: r.icon_key.to_string(),
                    rank: outcome.rank,
                    recency: r.recency.clone(),
                    destination: r.destination.clone(),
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
        if let Some(&idx) = self.by_key.get(&key.key) {
            return ActivationCheck::Valid(self.records[idx].destination.clone());
        }
        ActivationCheck::Stale {
            reason: format!("Record `{}` is no longer present", key.key),
        }
    }
}

fn default_icon_for_kind(kind: &SearchKind) -> &'static str {
    match kind {
        SearchKind::Commit | SearchKind::Machine => "terminal",
        SearchKind::Ref => "branch",
        SearchKind::Path => "file",
        SearchKind::Issue => "issue",
        SearchKind::Proposal => "proposal",
        SearchKind::Review => "review",
        SearchKind::Outcome | SearchKind::Decision => "decision",
        SearchKind::Reference | SearchKind::Passage => "reference",
        SearchKind::Run => "agent",
        SearchKind::Build => "build",
        SearchKind::Custom(_) => "file",
    }
}
