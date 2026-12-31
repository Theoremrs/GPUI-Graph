//! Universal search engine, incremental batch merger, ambiguity detector, and session controller (§5, §9).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::model::parse_timestamp_epoch;

use super::query::{ParsedQuery, ScopeChip};
use super::{
    ActivationCheck, AllowedScopes, CancellationToken, CoverageState, MatchTier, ScopedKey,
    SearchBatch, SearchDestination, SearchHit, SearchProvider, SearchRequest,
};

/// Per-provider status tracked by a [`SearchSession`] or [`SearchResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderStatus {
    Pending,
    Complete,
    Indexing {
        indexed: usize,
        total: Option<usize>,
    },
    Partial {
        reason: String,
        next_cursor: Option<String>,
    },
    Offline {
        reason: String,
    },
    Failed {
        message: String,
    },
}

impl From<CoverageState> for ProviderStatus {
    fn from(value: CoverageState) -> Self {
        match value {
            CoverageState::Complete => Self::Complete,
            CoverageState::Indexing { indexed, total } => Self::Indexing { indexed, total },
            CoverageState::Partial {
                reason,
                next_cursor,
            } => Self::Partial {
                reason,
                next_cursor,
            },
            CoverageState::Offline { reason } => Self::Offline { reason },
            CoverageState::Failed { message } => Self::Failed { message },
        }
    }
}

/// Overall status distilled across all authorized providers (§5.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchOverallStatus {
    Idle,
    Indexing { hits: usize, in_flight: usize },
    Ready { hits: usize, ambiguous: bool },
    Partial { hits: usize, reasons: Vec<String> },
    NoMatch,
    Offline { sources: Vec<String> },
    Failed { errors: Vec<String> },
}

/// Result of attempting to activate a search result via Return or click (§5.3, §5.6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum ActivationOutcome {
    Activated {
        hit: SearchHit,
        destination: SearchDestination,
        close_palette: bool,
    },
    Ambiguous {
        candidates: Vec<SearchHit>,
    },
    Denied,
    Stale {
        key: ScopedKey,
        reason: String,
    },
    Empty,
}

/// Synchronous search response returned by [`SearchEngine::search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResponse {
    pub generation: u64,
    pub query: ParsedQuery,
    pub hits: Vec<SearchHit>,
    pub ambiguous: bool,
    pub ambiguous_candidates: Vec<SearchHit>,
    pub coverage: BTreeMap<String, ProviderStatus>,
    pub status: SearchOverallStatus,
}

impl SearchResponse {
    pub fn has_offline_sources(&self) -> bool {
        self.coverage
            .values()
            .any(|s| matches!(s, ProviderStatus::Offline { .. }))
    }

    pub fn has_failures(&self) -> bool {
        self.coverage
            .values()
            .any(|s| matches!(s, ProviderStatus::Failed { .. }))
    }

    pub fn is_indexing(&self) -> bool {
        self.coverage
            .values()
            .any(|s| matches!(s, ProviderStatus::Pending | ProviderStatus::Indexing { .. }))
    }

    pub fn is_partial(&self) -> bool {
        self.coverage
            .values()
            .any(|s| matches!(s, ProviderStatus::Partial { .. }))
    }
}

/// Registry of authorized [`SearchProvider`]s.
/// Knows nothing about Git, Compute, or UI entities — all domain logic lives in providers.
#[derive(Default)]
pub struct SearchEngine {
    providers: BTreeMap<String, Arc<dyn SearchProvider>>,
}

impl SearchEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) a provider by its stable [`SearchProvider::id`].
    pub fn register(&mut self, provider: Arc<dyn SearchProvider>) {
        self.providers.insert(provider.id().to_string(), provider);
    }

    /// Unregisters a provider by ID. Returns `true` if it was registered.
    pub fn unregister(&mut self, provider_id: &str) -> bool {
        self.providers.remove(provider_id).is_some()
    }

    /// Unregisters all providers belonging to `source_id`. Returns count removed.
    pub fn unregister_source(&mut self, source_id: &str) -> usize {
        let to_remove: Vec<String> = self
            .providers
            .iter()
            .filter(|(_, p)| p.source().id == source_id)
            .map(|(id, _)| id.clone())
            .collect();
        let count = to_remove.len();
        for id in to_remove {
            self.providers.remove(&id);
        }
        count
    }

    /// All registered provider IDs in deterministic sorted order.
    pub fn provider_ids(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    /// Authorized provider IDs for `allowed` (filtered BEFORE querying).
    pub fn allowed_provider_ids(&self, allowed: &AllowedScopes) -> Vec<String> {
        self.providers
            .iter()
            .filter(|(_, p)| allowed.is_source_allowed(&p.source().id))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Authorized `(provider_id, source_id)` pairs for `allowed` (filtered BEFORE querying).
    pub fn allowed_provider_sources(&self, allowed: &AllowedScopes) -> Vec<(String, String)> {
        self.providers
            .iter()
            .filter(|(_, p)| allowed.is_source_allowed(&p.source().id))
            .map(|(id, p)| (id.clone(), p.source().id.clone()))
            .collect()
    }

    /// Runs a single authorized provider for incremental or background execution.
    pub fn search_provider(
        &self,
        provider_id: &str,
        request: &SearchRequest,
    ) -> Option<SearchBatch> {
        let provider = self.providers.get(provider_id)?;
        let source_id = provider.source().id.clone();
        let expected_origin = provider.source().origin;
        if !request.allowed.is_source_allowed(&source_id) {
            return None;
        }
        if request.cancel.is_cancelled() {
            return Some(SearchBatch::empty(
                provider_id,
                source_id,
                request.generation,
                CoverageState::Complete,
            ));
        }
        let mut batch = provider.search(request);
        // Bind batch identity to the registered provider and reject any spoofed source_id,
        // origin, provider_id, or cross-source destination before leaving the trust boundary.
        batch.provider_id = provider_id.to_string();
        batch.source_id = source_id.clone();
        batch.hits.retain(|hit| {
            hit.provider_id == provider_id
                && hit.scoped_key.source_id == source_id
                && hit.origin == expected_origin
                && destination_source_id(&hit.destination) == source_id
                && request.allowed.is_key_allowed(&hit.scoped_key)
        });
        Some(batch)
    }

    /// Executes a synchronous search across all authorized providers and merges deterministically.
    pub fn search(&self, raw_query: &str, allowed: &AllowedScopes, limit: usize) -> SearchResponse {
        let mut session = SearchSession::new(allowed.clone());
        let status = session.run_sync(self, raw_query, limit);
        let ambiguous = session.is_ambiguous();
        let ambiguous_candidates = session
            .ambiguous_candidates()
            .into_iter()
            .cloned()
            .collect();
        SearchResponse {
            generation: session.generation(),
            query: session.query().clone(),
            hits: session.hits().to_vec(),
            ambiguous,
            ambiguous_candidates,
            coverage: session.coverage().clone(),
            status,
        }
    }

    /// Revalidates access and target existence at activation time (§5.6).
    pub fn validate(&self, key: &ScopedKey, allowed: &AllowedScopes) -> ActivationCheck {
        if !allowed.is_key_allowed(key) {
            return ActivationCheck::Denied;
        }
        let mut saw_provider_for_source = false;
        let mut last_stale: Option<String> = None;
        for provider in self.providers.values() {
            if provider.source().id != key.source_id {
                continue;
            }
            saw_provider_for_source = true;
            match provider.validate(key, allowed) {
                ActivationCheck::Valid(dest) => {
                    if destination_source_id(&dest) == key.source_id {
                        return ActivationCheck::Valid(dest);
                    }
                    return ActivationCheck::Denied;
                }
                ActivationCheck::Denied => return ActivationCheck::Denied,
                ActivationCheck::Stale { reason } => last_stale = Some(reason),
            }
        }
        if !saw_provider_for_source {
            return ActivationCheck::Stale {
                reason: format!("Source `{}` is no longer loaded", key.source_id),
            };
        }
        ActivationCheck::Stale {
            reason: last_stale
                .unwrap_or_else(|| format!("Target `{}` is no longer present", key.key)),
        }
    }
}

/// Stateful search controller shared by a transient palette and a pinned dock (§5).
/// Preserves query, hits, highlight, and scope across pin/unpin; merges incremental batches;
/// discards stale generations; blocks Return on unresolved ambiguity; purges revoked sources immediately.
pub struct SearchSession {
    open: bool,
    pinned: bool,
    generation: u64,
    query: ParsedQuery,
    allowed: AllowedScopes,
    active_cancel: CancellationToken,
    hits: Vec<SearchHit>,
    highlighted: Option<ScopedKey>,
    explicit_selection: bool,
    coverage: BTreeMap<String, ProviderStatus>,
    provider_sources: BTreeMap<String, String>,
    in_flight: BTreeSet<String>,
    limit: usize,
}

impl SearchSession {
    pub fn new(allowed: AllowedScopes) -> Self {
        Self {
            open: false,
            pinned: false,
            generation: 0,
            query: ParsedQuery::default(),
            allowed,
            active_cancel: CancellationToken::new(),
            hits: Vec::new(),
            highlighted: None,
            explicit_selection: false,
            coverage: BTreeMap::new(),
            provider_sources: BTreeMap::new(),
            in_flight: BTreeSet::new(),
            limit: 100,
        }
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn pinned(&self) -> bool {
        self.pinned
    }

    /// Pin or unpin without losing query, merged hits, or highlighted identity (§5).
    pub fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
        if pinned {
            self.open = true;
        }
    }

    pub fn toggle_pinned(&mut self) {
        self.set_pinned(!self.pinned);
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn query(&self) -> &ParsedQuery {
        &self.query
    }

    pub fn allowed(&self) -> &AllowedScopes {
        &self.allowed
    }

    pub fn allowed_mut(&mut self) -> &mut AllowedScopes {
        &mut self.allowed
    }

    pub fn set_current_source(&mut self, source_id: Option<String>) {
        self.allowed.current_source = source_id;
        self.sort_hits();
    }

    pub fn allow_source(&mut self, source_id: impl Into<String>) {
        self.allowed.allow_source(source_id);
    }

    /// Immediately revokes `source_id`, purging its rows, counts, coverage, pending in-flight
    /// providers, cached snippets, and highlight with zero leakage (§11 Test H).
    pub fn revoke_source(&mut self, source_id: &str) {
        self.allowed.revoke_source(source_id);
        let suffix = format!(":{source_id}");
        let mut removed_providers: BTreeSet<String> = self
            .provider_sources
            .iter()
            .filter(|(_, src)| src.as_str() == source_id)
            .map(|(pid, _)| pid.clone())
            .collect();

        // Also match pending providers whose source mapping has not yet arrived via apply_batch.
        for pid in self.in_flight.iter().chain(self.coverage.keys()) {
            if !self.provider_sources.contains_key(pid)
                && (pid == source_id || pid.ends_with(&suffix))
            {
                removed_providers.insert(pid.clone());
            }
        }

        let mut removed_in_flight = false;
        for pid in &removed_providers {
            self.provider_sources.remove(pid);
            self.coverage.remove(pid);
            if self.in_flight.remove(pid) {
                removed_in_flight = true;
            }
        }
        if removed_in_flight && self.in_flight.is_empty() {
            self.active_cancel.cancel();
        }

        self.hits.retain(|h| {
            h.scoped_key.source_id != source_id && !removed_providers.contains(&h.provider_id)
        });
        if self
            .highlighted
            .as_ref()
            .is_some_and(|k| k.source_id == source_id)
        {
            self.highlighted = self.hits.first().map(|h| h.scoped_key.clone());
            self.explicit_selection = false;
        }
    }

    /// Immediately revokes an individual object key and purges it from the session.
    pub fn deny_key(&mut self, key: ScopedKey) {
        self.allowed.deny_key(key.clone());
        self.hits.retain(|h| h.scoped_key != key);
        if self.highlighted.as_ref() == Some(&key) {
            self.highlighted = self.hits.first().map(|h| h.scoped_key.clone());
            self.explicit_selection = false;
        }
    }

    pub fn hits(&self) -> &[SearchHit] {
        &self.hits
    }

    pub fn highlighted(&self) -> Option<&ScopedKey> {
        self.highlighted.as_ref()
    }

    pub fn highlighted_index(&self) -> Option<usize> {
        let target = self.highlighted.as_ref()?;
        self.hits.iter().position(|h| &h.scoped_key == target)
    }

    pub fn highlighted_hit(&self) -> Option<&SearchHit> {
        let idx = self.highlighted_index()?;
        self.hits.get(idx)
    }

    pub fn coverage(&self) -> &BTreeMap<String, ProviderStatus> {
        &self.coverage
    }

    pub fn is_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub fn has_offline_sources(&self) -> bool {
        self.coverage
            .values()
            .any(|s| matches!(s, ProviderStatus::Offline { .. }))
    }

    pub fn has_failures(&self) -> bool {
        self.coverage
            .values()
            .any(|s| matches!(s, ProviderStatus::Failed { .. }))
    }

    /// Starts a new query generation, cancelling any superseded in-flight request (§5.6).
    pub fn start_query(
        &mut self,
        raw: &str,
        expected_providers: impl IntoIterator<Item = String>,
        limit: usize,
    ) -> SearchRequest {
        self.active_cancel.cancel();
        self.generation = self.generation.saturating_add(1);
        self.query = ParsedQuery::parse(raw);
        self.active_cancel = CancellationToken::new();
        self.hits.clear();
        self.highlighted = None;
        self.explicit_selection = false;
        self.coverage.clear();
        self.provider_sources.clear();
        self.in_flight.clear();
        self.limit = limit.max(1);

        if !self.query.is_empty() {
            for pid in expected_providers {
                self.coverage.insert(pid.clone(), ProviderStatus::Pending);
                self.in_flight.insert(pid);
            }
        }

        SearchRequest {
            generation: self.generation,
            query: self.query.clone(),
            allowed: self.allowed.clone(),
            limit: self.limit,
            cursor: None,
            cancel: self.active_cancel.clone(),
        }
    }

    /// Starts a new query generation with explicit `(provider_id, source_id)` ownership so
    /// pending providers can always be cleared cleanly if a source is revoked mid-flight.
    pub fn start_query_with_sources(
        &mut self,
        raw: &str,
        expected_providers: impl IntoIterator<Item = (String, String)>,
        limit: usize,
    ) -> SearchRequest {
        self.active_cancel.cancel();
        self.generation = self.generation.saturating_add(1);
        self.query = ParsedQuery::parse(raw);
        self.active_cancel = CancellationToken::new();
        self.hits.clear();
        self.highlighted = None;
        self.explicit_selection = false;
        self.coverage.clear();
        self.provider_sources.clear();
        self.in_flight.clear();
        self.limit = limit.max(1);

        if !self.query.is_empty() {
            for (pid, source_id) in expected_providers {
                if !self.allowed.is_source_allowed(&source_id) {
                    continue;
                }
                self.provider_sources.insert(pid.clone(), source_id);
                self.coverage.insert(pid.clone(), ProviderStatus::Pending);
                self.in_flight.insert(pid);
            }
        }

        SearchRequest {
            generation: self.generation,
            query: self.query.clone(),
            allowed: self.allowed.clone(),
            limit: self.limit,
            cursor: None,
            cancel: self.active_cancel.clone(),
        }
    }

    /// Convenience synchronous execution across all authorized providers in `engine`.
    pub fn run_sync(
        &mut self,
        engine: &SearchEngine,
        raw: &str,
        limit: usize,
    ) -> SearchOverallStatus {
        let provider_sources = engine.allowed_provider_sources(&self.allowed);
        let request = self.start_query_with_sources(raw, provider_sources.clone(), limit);
        if request.query.is_empty() {
            return self.status();
        }
        for (pid, _) in provider_sources {
            if let Some(batch) = engine.search_provider(&pid, &request) {
                self.apply_batch(batch);
            }
        }
        self.status()
    }

    /// Merges one incremental [`SearchBatch`].
    /// Discards stale generations, enforces [`AllowedScopes`] and batch/source binding,
    /// deduplicates by [`ScopedKey`], maintains deterministic ordering, and preserves the
    /// highlighted [`ScopedKey`] (§5.5).
    pub fn apply_batch(&mut self, batch: SearchBatch) -> bool {
        if batch.generation != self.generation {
            return false;
        }
        if let Some(expected_source) = self.provider_sources.get(&batch.provider_id)
            && expected_source != &batch.source_id
        {
            return false;
        }
        if !self.allowed.is_source_allowed(&batch.source_id) {
            self.in_flight.remove(&batch.provider_id);
            self.coverage.remove(&batch.provider_id);
            return false;
        }

        self.provider_sources
            .insert(batch.provider_id.clone(), batch.source_id.clone());
        let is_still_indexing = matches!(batch.coverage, CoverageState::Indexing { .. });
        self.coverage.insert(
            batch.provider_id.clone(),
            ProviderStatus::from(batch.coverage),
        );
        if !is_still_indexing {
            self.in_flight.remove(&batch.provider_id);
        }

        for hit in batch.hits {
            if hit.provider_id != batch.provider_id
                || hit.scoped_key.source_id != batch.source_id
                || destination_source_id(&hit.destination) != batch.source_id
                || !self.allowed.is_key_allowed(&hit.scoped_key)
            {
                continue;
            }
            if let Some(existing) = self
                .hits
                .iter_mut()
                .find(|h| h.scoped_key == hit.scoped_key)
            {
                if hit.rank < existing.rank {
                    *existing = hit;
                }
            } else {
                self.hits.push(hit);
            }
        }

        self.sort_hits();
        if self.hits.len() > self.limit {
            self.hits.truncate(self.limit);
        }

        // Preserve an explicit user highlight across incremental arrivals; when the user has not
        // explicitly moved selection yet, keep default highlight anchored to the top-ranked hit.
        if self.explicit_selection {
            if let Some(current) = &self.highlighted
                && !self.hits.iter().any(|h| &h.scoped_key == current)
            {
                self.highlighted = self.hits.first().map(|h| h.scoped_key.clone());
                self.explicit_selection = false;
            }
        } else {
            self.highlighted = self.hits.first().map(|h| h.scoped_key.clone());
        }

        true
    }

    /// Moves the highlighted row up or down without moving the graph (§5.6).
    /// Marks the highlight as an explicit user choice, resolving top-level ambiguity.
    pub fn move_highlight(&mut self, delta: isize) -> Option<&ScopedKey> {
        if self.hits.is_empty() {
            self.highlighted = None;
            return None;
        }
        let len = self.hits.len() as isize;
        let current = self.highlighted_index().unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.highlighted = Some(self.hits[next].scoped_key.clone());
        self.explicit_selection = true;
        self.highlighted.as_ref()
    }

    /// Explicitly selects a row by stable [`ScopedKey`], resolving top-level ambiguity.
    pub fn select_key(&mut self, key: &ScopedKey) -> bool {
        if self.hits.iter().any(|h| &h.scoped_key == key) {
            self.highlighted = Some(key.clone());
            self.explicit_selection = true;
            true
        } else {
            false
        }
    }

    /// Returns the query string with `chip` removed so the caller can re-run search cleanly.
    pub fn clear_chip(&self, chip: &ScopeChip) -> String {
        self.query.without_chip(chip)
    }

    /// True if Return without explicit row selection is ambiguous (§5.3).
    /// Ambiguity is evaluated BEFORE `current_source` / recency tie-breakers so two repos
    /// with the same issue number or two colliding OID prefixes always require a visible choice.
    pub fn is_ambiguous(&self) -> bool {
        !self.explicit_selection && self.top_ambiguous_count() >= 2
    }

    /// Candidates tied at the top ambiguous tier (empty when unambiguous).
    pub fn ambiguous_candidates(&self) -> Vec<&SearchHit> {
        let count = self.top_ambiguous_count();
        if count < 2 {
            return Vec::new();
        }
        self.hits.iter().take(count).collect()
    }

    fn top_ambiguous_count(&self) -> usize {
        let Some(top) = self.hits.first() else {
            return 0;
        };
        if top.rank.tier > MatchTier::ExactNameOrPath {
            return 0;
        }
        self.hits.iter().take_while(|h| h.rank == top.rank).count()
    }

    /// Commits an activation (Return or click).
    /// - Blocks Return on unresolved ambiguity (`ActivationOutcome::Ambiguous`).
    /// - Revalidates permissions and target existence via `engine.validate` (§5.6).
    /// - Closes a transient palette on success while keeping a pinned dock open.
    pub fn commit_activation(
        &mut self,
        engine: &SearchEngine,
        clicked: Option<&ScopedKey>,
    ) -> ActivationOutcome {
        let target_key = if let Some(key) = clicked {
            self.select_key(key);
            key.clone()
        } else {
            if self.is_ambiguous() {
                let candidates = self.ambiguous_candidates().into_iter().cloned().collect();
                return ActivationOutcome::Ambiguous { candidates };
            }
            match self
                .highlighted
                .clone()
                .or_else(|| self.hits.first().map(|h| h.scoped_key.clone()))
            {
                Some(k) => k,
                None => return ActivationOutcome::Empty,
            }
        };

        if !self.allowed.is_key_allowed(&target_key) {
            self.hits.retain(|h| h.scoped_key != target_key);
            return ActivationOutcome::Denied;
        }

        match engine.validate(&target_key, &self.allowed) {
            ActivationCheck::Valid(destination) => {
                let Some(hit) = self
                    .hits
                    .iter()
                    .find(|h| h.scoped_key == target_key)
                    .cloned()
                else {
                    return ActivationOutcome::Empty;
                };
                let close_palette = !self.pinned;
                if close_palette {
                    self.open = false;
                }
                ActivationOutcome::Activated {
                    hit,
                    destination,
                    close_palette,
                }
            }
            ActivationCheck::Denied => {
                self.hits.retain(|h| h.scoped_key != target_key);
                if self.highlighted.as_ref() == Some(&target_key) {
                    self.highlighted = self.hits.first().map(|h| h.scoped_key.clone());
                }
                ActivationOutcome::Denied
            }
            ActivationCheck::Stale { reason } => ActivationOutcome::Stale {
                key: target_key,
                reason,
            },
        }
    }

    /// Cancels the active query generation and closes a transient palette without side effects (§5.6).
    pub fn cancel(&mut self) {
        self.active_cancel.cancel();
        self.in_flight.clear();
        if !self.pinned {
            self.open = false;
        }
    }

    /// Computes overall status distinguishing idle, indexing, partial, ready, no-match,
    /// offline, and lookup failure (§5.5).
    pub fn status(&self) -> SearchOverallStatus {
        if self.query.is_empty() {
            return SearchOverallStatus::Idle;
        }
        let indexing_count = self
            .coverage
            .values()
            .filter(|s| matches!(s, ProviderStatus::Pending | ProviderStatus::Indexing { .. }))
            .count();
        if indexing_count > 0 {
            return SearchOverallStatus::Indexing {
                hits: self.hits.len(),
                in_flight: indexing_count,
            };
        }

        let partial_reasons: Vec<String> = self
            .coverage
            .values()
            .filter_map(|s| match s {
                ProviderStatus::Partial { reason, .. } => Some(reason.clone()),
                _ => None,
            })
            .collect();
        if !partial_reasons.is_empty() {
            return SearchOverallStatus::Partial {
                hits: self.hits.len(),
                reasons: partial_reasons,
            };
        }

        if !self.hits.is_empty() {
            return SearchOverallStatus::Ready {
                hits: self.hits.len(),
                ambiguous: self.is_ambiguous(),
            };
        }

        let offline_sources: Vec<String> = self
            .coverage
            .iter()
            .filter_map(|(pid, s)| match s {
                ProviderStatus::Offline { .. } => Some(pid.clone()),
                _ => None,
            })
            .collect();
        let failures: Vec<String> = self
            .coverage
            .values()
            .filter_map(|s| match s {
                ProviderStatus::Failed { message } => Some(message.clone()),
                _ => None,
            })
            .collect();

        if !failures.is_empty() {
            return SearchOverallStatus::Failed { errors: failures };
        }
        if !offline_sources.is_empty() {
            return SearchOverallStatus::Offline {
                sources: offline_sources,
            };
        }

        SearchOverallStatus::NoMatch
    }

    fn sort_hits(&mut self) {
        let current = self.allowed.current_source.as_deref();
        self.hits.sort_by(|a, b| compare_hits(a, b, current));
    }
}

fn destination_source_id(dest: &SearchDestination) -> &str {
    match dest {
        SearchDestination::GitCommit { source_id, .. }
        | SearchDestination::GitRef { source_id, .. }
        | SearchDestination::GitPath { source_id, .. }
        | SearchDestination::Evidence { source_id, .. }
        | SearchDestination::Compute { source_id, .. }
        | SearchDestination::Opaque { source_id, .. } => source_id.as_str(),
    }
}

/// Compares two optional timestamps newest-first, honoring timezone offsets via
/// `parse_timestamp_epoch` before falling back to lexicographic ordering.
pub(crate) fn compare_recency_desc(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (Some(ra), Some(rb)) => match (parse_timestamp_epoch(ra), parse_timestamp_epoch(rb)) {
            (Some(ea), Some(eb)) => eb.cmp(&ea),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => rb.cmp(ra),
        },
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Deterministic hit comparator per §5.4:
/// 1. `MatchRank` (`MatchTier`, `FieldStrength`, `detail`)
/// 2. Current active source tie-break
/// 3. Recency descending (timezone-aware epoch comparison, known timestamps before missing)
/// 4. Stable scoped identity (`source_id`, then `key`)
pub(crate) fn compare_hits(a: &SearchHit, b: &SearchHit, current_source: Option<&str>) -> Ordering {
    a.rank
        .cmp(&b.rank)
        .then_with(|| {
            let a_cur = current_source == Some(a.scoped_key.source_id.as_str());
            let b_cur = current_source == Some(b.scoped_key.source_id.as_str());
            b_cur.cmp(&a_cur)
        })
        .then_with(|| compare_recency_desc(a.recency.as_deref(), b.recency.as_deref()))
        .then_with(|| a.scoped_key.cmp(&b.scoped_key))
}
