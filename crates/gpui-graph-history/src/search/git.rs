//! Git search provider: commits, refs, and source-grouped paths (§5, §9).
//! Uses O(log N) binary search for hex OID prefixes, a sorted token inverted index for
//! fast warm text queries, and trusted `icons::commit` resolution.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::icons;
use crate::model::{Commit, RefKind, Snapshot};

use super::engine::{compare_hits, compare_recency_desc};
use super::matching::{
    CandidateFields, extract_index_tokens, score_candidate, unambiguous_oid_prefixes,
};
use super::{
    ActivationCheck, AllowedScopes, CoverageState, MatchRank, PathRevision, ScopedKey, SearchBatch,
    SearchDestination, SearchHit, SearchKind, SearchProvider, SearchRequest, SourceDescriptor,
    icon_for_path, trusted_icon_key,
};

const SUPPORTED_KINDS: [SearchKind; 3] = [SearchKind::Commit, SearchKind::Ref, SearchKind::Path];

struct IndexedCommit {
    snapshot_id: String,
    key: String,
    key_lower: String,
    oid: String,
    short_oid: String,
    git_subject: String,
    subject_lower: String,
    message_lower: String,
    author_display: String,
    author_lower: String,
    login_lower: String,
    committed_at: String,
    icon_key: &'static str,
    paths: Vec<String>,
}

struct IndexedRef {
    snapshot_id: String,
    key: String,
    key_lower: String,
    name: String,
    name_lower: String,
    short_name: String,
    short_name_lower: String,
    target_oid: String,
    target_key: String,
    icon_key: &'static str,
    window_scoped: bool,
}

struct IndexedPath {
    key: String,
    key_lower: String,
    path: String,
    path_lower: String,
    basename_lower: String,
    icon_key: &'static str,
    revisions: Vec<PathRevision>,
}

/// Pure, read-only Git search provider indexing one or more [`Snapshot`] windows under a single source.
pub struct GitSearchProvider {
    provider_id: String,
    source: SourceDescriptor,
    coverage: CoverageState,
    commits: Vec<IndexedCommit>,
    /// Sorted `(oid_lower, commit_idx)` for O(log N) full-OID and hex-prefix lookup.
    oids_sorted: Vec<(String, usize)>,
    commits_by_key: HashMap<String, usize>,
    /// Sorted `(token_lower, commit_indices)` inverted index for fast warm queries.
    token_index: Vec<(String, Vec<usize>)>,
    refs: Vec<IndexedRef>,
    refs_by_key: HashMap<String, usize>,
    paths: Vec<IndexedPath>,
    paths_by_key: HashMap<String, usize>,
}

impl GitSearchProvider {
    /// Builds an indexed Git provider across one or more snapshot windows sharing `source`.
    pub fn new(
        provider_id: impl Into<String>,
        source: SourceDescriptor,
        snapshots: Vec<Arc<Snapshot>>,
    ) -> Self {
        let mut raw_commits: Vec<(&Snapshot, &Commit, String)> = Vec::new();
        let mut seen_oids: HashMap<String, usize> = HashMap::new();

        for snap in &snapshots {
            if !snap.source.visibility.is_accessible() {
                continue;
            }
            for commit in &snap.commits {
                let oid_lower = commit.oid.to_ascii_lowercase();
                if seen_oids.contains_key(&oid_lower) {
                    continue;
                }
                seen_oids.insert(oid_lower.clone(), raw_commits.len());
                raw_commits.push((snap.as_ref(), commit, oid_lower));
            }
        }

        let oid_refs: Vec<&str> = raw_commits.iter().map(|(_, _, oid)| oid.as_str()).collect();
        let prefixes = unambiguous_oid_prefixes(&oid_refs, 7);

        let mut commits = Vec::with_capacity(raw_commits.len());
        let mut oids_sorted = Vec::with_capacity(raw_commits.len());
        let mut commits_by_key = HashMap::with_capacity(raw_commits.len());
        let mut postings_map: HashMap<String, Vec<usize>> = HashMap::new();
        let mut path_revisions: BTreeMap<String, Vec<PathRevision>> = BTreeMap::new();

        for (idx, (snap, commit, oid_lower)) in raw_commits.into_iter().enumerate() {
            let short_oid = prefixes
                .get(&oid_lower)
                .cloned()
                .unwrap_or_else(|| oid_lower[..oid_lower.len().min(7)].to_string());
            let key = format!("commit:{oid_lower}");
            let subject_lower = commit.git_subject.to_ascii_lowercase();
            let message_lower = commit.message.to_ascii_lowercase();
            let author_lower = commit.author_display.to_ascii_lowercase();
            let login_lower = commit
                .login
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let icon_key = trusted_icon_key(icons::commit(snap, commit), "terminal");

            // Collect unique changed paths for this commit and populate source-grouped path revisions.
            let mut commit_paths = Vec::new();
            for cmp in &commit.comparisons {
                for p in &cmp.paths {
                    if !commit_paths.contains(p) {
                        commit_paths.push(p.clone());
                        path_revisions
                            .entry(p.clone())
                            .or_default()
                            .push(PathRevision {
                                snapshot_id: snap.id.clone(),
                                commit_key: key.clone(),
                                oid: oid_lower.clone(),
                                short_oid: short_oid.clone(),
                                subject: commit.git_subject.clone(),
                                committed_at: commit.committed_at.clone(),
                                added: cmp.added,
                                deleted: cmp.deleted,
                            });
                    }
                }
            }

            // Build inverted token index for subject, author, login, and message.
            let mut doc_tokens = extract_index_tokens(&subject_lower);
            doc_tokens.extend(extract_index_tokens(&author_lower));
            if !login_lower.is_empty() && login_lower != author_lower {
                doc_tokens.extend(extract_index_tokens(&login_lower));
            }
            if !message_lower.is_empty() {
                doc_tokens.extend(extract_index_tokens(&message_lower));
            }
            doc_tokens.sort();
            doc_tokens.dedup();
            for tok in doc_tokens {
                postings_map.entry(tok).or_default().push(idx);
            }

            oids_sorted.push((oid_lower.clone(), idx));
            commits_by_key.insert(key.clone(), idx);

            commits.push(IndexedCommit {
                snapshot_id: snap.id.clone(),
                key_lower: key.clone(),
                key,
                oid: oid_lower,
                short_oid,
                git_subject: commit.git_subject.clone(),
                subject_lower,
                message_lower,
                author_display: commit.author_display.clone(),
                author_lower,
                login_lower,
                committed_at: commit.committed_at.clone(),
                icon_key,
                paths: commit_paths,
            });
        }

        oids_sorted.sort_by(|a, b| a.0.cmp(&b.0));

        let mut token_index: Vec<(String, Vec<usize>)> = postings_map.into_iter().collect();
        token_index.sort_by(|a, b| a.0.cmp(&b.0));

        // Count ref name occurrences across snapshots so multi-window sources (e.g. 4 Zed
        // example windows all carrying `refs/heads/main`) preserve every window's ref with
        // distinct per-window scoped keys.
        let mut ref_name_counts: HashMap<&str, usize> = HashMap::new();
        for snap in &snapshots {
            if !snap.source.visibility.is_accessible() {
                continue;
            }
            for r in &snap.refs {
                *ref_name_counts.entry(r.name.as_str()).or_insert(0) += 1;
            }
        }

        // Index refs across snapshots.
        let mut refs = Vec::new();
        let mut refs_by_key = HashMap::new();
        for snap in &snapshots {
            if !snap.source.visibility.is_accessible() {
                continue;
            }
            for r in &snap.refs {
                let window_scoped = ref_name_counts.get(r.name.as_str()).copied().unwrap_or(0) > 1;
                let key = if window_scoped {
                    format!("ref:{}:{}", snap.id, r.name)
                } else {
                    format!("ref:{}", r.name)
                };
                if refs_by_key.contains_key(&key) {
                    continue;
                }
                let short_name = shorten_ref_name(&r.name).to_string();
                let target_oid = r.target.to_ascii_lowercase();
                let target_key = format!("commit:{target_oid}");
                let icon_key = if matches!(r.kind, RefKind::Tag | RefKind::AnnotatedTag)
                    || r.name.starts_with("refs/tags/")
                {
                    "tag"
                } else {
                    "branch"
                };
                let idx = refs.len();
                refs_by_key.insert(key.clone(), idx);
                refs.push(IndexedRef {
                    snapshot_id: snap.id.clone(),
                    key_lower: key.to_ascii_lowercase(),
                    key,
                    name_lower: r.name.to_ascii_lowercase(),
                    name: r.name.clone(),
                    short_name_lower: short_name.to_ascii_lowercase(),
                    short_name,
                    target_oid,
                    target_key,
                    icon_key,
                    window_scoped,
                });
            }
        }

        // Index source-grouped paths with newest-first deterministic revision ordering.
        let mut paths = Vec::with_capacity(path_revisions.len());
        let mut paths_by_key = HashMap::with_capacity(path_revisions.len());

        for (path, mut revisions) in path_revisions {
            revisions.sort_by(|a, b| {
                let a_ts = (!a.committed_at.is_empty()).then_some(a.committed_at.as_str());
                let b_ts = (!b.committed_at.is_empty()).then_some(b.committed_at.as_str());
                compare_recency_desc(a_ts, b_ts).then_with(|| a.oid.cmp(&b.oid))
            });
            let key = format!("path:{path}");
            let path_lower = path.to_ascii_lowercase();
            let basename_lower = path_lower
                .rsplit('/')
                .next()
                .unwrap_or(&path_lower)
                .to_string();
            let icon_key = icon_for_path(&path);
            let idx = paths.len();
            paths_by_key.insert(key.clone(), idx);
            paths.push(IndexedPath {
                key_lower: key.to_ascii_lowercase(),
                key,
                path,
                path_lower,
                basename_lower,
                icon_key,
                revisions,
            });
        }

        Self {
            provider_id: provider_id.into(),
            source,
            coverage: CoverageState::Complete,
            commits,
            oids_sorted,
            commits_by_key,
            token_index,
            refs,
            refs_by_key,
            paths,
            paths_by_key,
        }
    }

    /// Convenience constructor for a single local repository snapshot.
    pub fn from_snapshot(
        provider_id: impl Into<String>,
        source: SourceDescriptor,
        snapshot: Arc<Snapshot>,
    ) -> Self {
        Self::new(provider_id, source, vec![snapshot])
    }

    /// Attaches a coverage state (e.g. `Indexing`, `Partial`, `Offline`, `Failed`).
    pub fn with_coverage(mut self, coverage: CoverageState) -> Self {
        self.coverage = coverage;
        self
    }

    /// Returns the computed unambiguous short prefix for `oid` within this source.
    pub fn unambiguous_prefix(&self, oid: &str) -> Option<&str> {
        let key = format!("commit:{}", oid.to_ascii_lowercase());
        let idx = *self.commits_by_key.get(&key)?;
        Some(self.commits[idx].short_oid.as_str())
    }

    fn oid_prefix_matches(&self, prefix_lower: &str) -> Vec<usize> {
        let start = self
            .oids_sorted
            .partition_point(|(oid, _)| oid.as_str() < prefix_lower);
        let mut out = Vec::new();
        for (oid, idx) in &self.oids_sorted[start..] {
            if oid.starts_with(prefix_lower) {
                out.push(*idx);
            } else {
                break;
            }
        }
        out
    }

    fn token_prefix_postings(&self, prefix_lower: &str) -> Vec<usize> {
        let start = self
            .token_index
            .partition_point(|(tok, _)| tok.as_str() < prefix_lower);
        let mut out = Vec::new();
        for (tok, docs) in &self.token_index[start..] {
            if tok.starts_with(prefix_lower) {
                out.extend_from_slice(docs);
            } else {
                break;
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn candidate_commits(&self, request: &SearchRequest) -> Vec<usize> {
        let query = &request.query;
        if query.tokens.is_empty() {
            return (0..self.commits.len()).collect();
        }

        // Single-token fast path for exact qualified commit ID or hex OID prefix.
        if query.tokens.len() == 1 && !query.tokens[0].quoted {
            let tok = &query.tokens[0];
            if tok.normalized.starts_with("commit:")
                && let Some(&idx) = self.commits_by_key.get(&tok.normalized)
            {
                return vec![idx];
            }
            if tok.is_valid_hex_for(self.source.oid_format) {
                let mut candidates = self.oid_prefix_matches(&tok.normalized);
                candidates.extend(self.token_prefix_postings(&tok.normalized));
                if let Some(num) = tok.bare_number {
                    candidates.extend(self.token_prefix_postings(&num.to_string()));
                }
                candidates.sort_unstable();
                candidates.dedup();
                if !candidates.is_empty() {
                    return candidates;
                }
            }
        }

        // Intersect inverted index postings across query terms for O(log T + postings) warm lookup.
        let mut narrowed: Option<Vec<usize>> = None;
        for tok in &query.tokens {
            let mut per_token: Vec<usize> = Vec::new();
            if tok.quoted {
                let words: Vec<&str> = tok
                    .normalized
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .collect();
                if let Some((&first, rest)) = words.split_first() {
                    let mut phrase_docs = self.token_prefix_postings(first);
                    for w in rest {
                        let next_docs = self.token_prefix_postings(w);
                        phrase_docs = intersect_sorted(&phrase_docs, &next_docs);
                    }
                    per_token = phrase_docs;
                }
            } else {
                if tok.is_valid_hex_for(self.source.oid_format) {
                    per_token.extend(self.oid_prefix_matches(&tok.normalized));
                }
                if let Some(num) = tok.hash_number {
                    per_token.extend(self.token_prefix_postings(&num.to_string()));
                }
                per_token.extend(self.token_prefix_postings(&tok.normalized));
                // Also try alphanumeric sub-words (e.g. `git_graph.rs` -> `git`, `graph`).
                for sub in tok
                    .normalized
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|w| w.len() >= 2)
                {
                    per_token.extend(self.token_prefix_postings(sub));
                }
                per_token.sort_unstable();
                per_token.dedup();
            }

            narrowed = Some(match narrowed {
                None => per_token,
                Some(prev) => intersect_sorted(&prev, &per_token),
            });
        }

        let candidates = narrowed.unwrap_or_default();
        if !candidates.is_empty() {
            return candidates;
        }

        // Fallback scan for conservative fuzzy matches or mid-word substrings when inverted lookup found none.
        // Bounded for huge repositories to keep warm latency well below budget.
        if self.commits.len() <= 5_000 {
            (0..self.commits.len()).collect()
        } else {
            Vec::new()
        }
    }

    fn make_commit_hit(&self, c: &IndexedCommit, rank: MatchRank, reason: String) -> SearchHit {
        let context = if c.author_display.is_empty() {
            format!("{} · {}", c.short_oid, c.committed_at)
        } else {
            format!(
                "{} · {} · {}",
                c.short_oid, c.author_display, c.committed_at
            )
        };
        SearchHit {
            scoped_key: ScopedKey::new(self.source.id.clone(), c.key.clone()),
            provider_id: self.provider_id.clone(),
            source_label: self.source.label.clone(),
            origin: self.source.origin,
            kind: SearchKind::Commit,
            label: c.git_subject.clone(),
            context,
            match_reason: reason,
            icon_key: c.icon_key.to_string(),
            rank,
            recency: (!c.committed_at.is_empty()).then(|| c.committed_at.clone()),
            destination: SearchDestination::GitCommit {
                source_id: self.source.id.clone(),
                snapshot_id: c.snapshot_id.clone(),
                key: c.key.clone(),
                oid: c.oid.clone(),
            },
        }
    }

    fn make_ref_hit(&self, r: &IndexedRef, rank: MatchRank, reason: String) -> SearchHit {
        let target_short = &r.target_oid[..r.target_oid.len().min(7)];
        let context = if r.window_scoped {
            format!("{} · {} -> {}", r.snapshot_id, r.name, target_short)
        } else {
            format!("{} -> {}", r.name, target_short)
        };
        SearchHit {
            scoped_key: ScopedKey::new(self.source.id.clone(), r.key.clone()),
            provider_id: self.provider_id.clone(),
            source_label: self.source.label.clone(),
            origin: self.source.origin,
            kind: SearchKind::Ref,
            label: r.short_name.clone(),
            context,
            match_reason: reason,
            icon_key: r.icon_key.to_string(),
            rank,
            recency: None,
            destination: SearchDestination::GitRef {
                source_id: self.source.id.clone(),
                snapshot_id: r.snapshot_id.clone(),
                ref_name: r.name.clone(),
                target_key: r.target_key.clone(),
                target_oid: r.target_oid.clone(),
            },
        }
    }

    fn make_path_hit(&self, p: &IndexedPath, rank: MatchRank, reason: String) -> SearchHit {
        let latest = &p.revisions[0];
        let rev_count = p.revisions.len();
        let rev_word = if rev_count == 1 {
            "revision"
        } else {
            "revisions"
        };
        let context = format!(
            "{} · {rev_count} {rev_word} · latest {}",
            self.source.label, latest.short_oid
        );
        SearchHit {
            scoped_key: ScopedKey::new(self.source.id.clone(), p.key.clone()),
            provider_id: self.provider_id.clone(),
            source_label: self.source.label.clone(),
            origin: self.source.origin,
            kind: SearchKind::Path,
            label: p.path.clone(),
            context,
            match_reason: reason,
            icon_key: p.icon_key.to_string(),
            rank,
            recency: (!latest.committed_at.is_empty()).then(|| latest.committed_at.clone()),
            destination: SearchDestination::GitPath {
                source_id: self.source.id.clone(),
                snapshot_id: latest.snapshot_id.clone(),
                path: p.path.clone(),
                revision_key: latest.commit_key.clone(),
                revisions: p.revisions.clone(),
            },
        }
    }
}

impl SearchProvider for GitSearchProvider {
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

        let mut hits = Vec::new();
        let query = &request.query;

        // 1. Search commits
        if query.matches_kind(&SearchKind::Commit) {
            let candidates = self.candidate_commits(request);
            for (step, idx) in candidates.into_iter().enumerate() {
                if step % 256 == 0 && request.cancel.is_cancelled() {
                    return SearchBatch::empty(
                        &self.provider_id,
                        &self.source.id,
                        request.generation,
                        self.coverage.clone(),
                    );
                }
                let c = &self.commits[idx];
                if query.has_path_filters() && !query.matches_path_filters(&c.paths) {
                    continue;
                }
                let scoped_key = ScopedKey::new(self.source.id.clone(), c.key.clone());
                if !request.allowed.is_key_allowed(&scoped_key) {
                    continue;
                }
                let primary = [("subject", c.subject_lower.as_str())];
                let secondary = [
                    ("message", c.message_lower.as_str()),
                    ("author", c.author_lower.as_str()),
                    ("login", c.login_lower.as_str()),
                ];
                let fields = CandidateFields {
                    key_lower: &c.key_lower,
                    oid_lower: Some(&c.oid),
                    oid_format: self.source.oid_format,
                    forge_number: None,
                    forge_label: None,
                    exact_identifiers: &[],
                    primary_fields: &primary,
                    secondary_fields: &secondary,
                    path_basename: None,
                    full_path: None,
                };
                if let Some(outcome) = score_candidate(query, &fields) {
                    hits.push(self.make_commit_hit(c, outcome.rank, outcome.reason));
                }
            }
        }

        // 2. Search refs
        if query.matches_kind(&SearchKind::Ref) && !query.has_path_filters() {
            for r in &self.refs {
                if request.cancel.is_cancelled() {
                    return SearchBatch::empty(
                        &self.provider_id,
                        &self.source.id,
                        request.generation,
                        self.coverage.clone(),
                    );
                }
                let scoped_key = ScopedKey::new(self.source.id.clone(), r.key.clone());
                if !request.allowed.is_key_allowed(&scoped_key) {
                    continue;
                }
                let exact_ids = [r.name_lower.as_str(), r.short_name_lower.as_str()];
                let primary = [
                    ("ref", r.short_name_lower.as_str()),
                    ("full ref", r.name_lower.as_str()),
                ];
                let secondary = [("target", r.target_oid.as_str())];
                let fields = CandidateFields {
                    key_lower: &r.key_lower,
                    oid_lower: None,
                    oid_format: self.source.oid_format,
                    forge_number: None,
                    forge_label: None,
                    exact_identifiers: &exact_ids,
                    primary_fields: &primary,
                    secondary_fields: &secondary,
                    path_basename: None,
                    full_path: None,
                };
                if let Some(outcome) = score_candidate(query, &fields) {
                    hits.push(self.make_ref_hit(r, outcome.rank, outcome.reason));
                }
            }
        }

        // 3. Search source-grouped paths (evaluate all authorized paths so a denied exact
        // basename never suppresses other matching paths; `score_candidate` ranks exact full
        // path and exact basename ahead of prefix/substring matches).
        if query.matches_kind(&SearchKind::Path) {
            for (step, p) in self.paths.iter().enumerate() {
                if step % 256 == 0 && request.cancel.is_cancelled() {
                    return SearchBatch::empty(
                        &self.provider_id,
                        &self.source.id,
                        request.generation,
                        self.coverage.clone(),
                    );
                }
                if query.has_path_filters() && !query.matches_single_path(&p.path) {
                    continue;
                }
                let scoped_key = ScopedKey::new(self.source.id.clone(), p.key.clone());
                if !request.allowed.is_key_allowed(&scoped_key) {
                    continue;
                }
                let primary = [
                    ("path", p.path_lower.as_str()),
                    ("file", p.basename_lower.as_str()),
                ];
                let fields = CandidateFields {
                    key_lower: &p.key_lower,
                    oid_lower: None,
                    oid_format: self.source.oid_format,
                    forge_number: None,
                    forge_label: None,
                    exact_identifiers: &[],
                    primary_fields: &primary,
                    secondary_fields: &[],
                    path_basename: Some(&p.basename_lower),
                    full_path: Some(&p.path_lower),
                };
                if let Some(outcome) = score_candidate(query, &fields) {
                    hits.push(self.make_path_hit(p, outcome.rank, outcome.reason));
                }
            }
        }

        let current = request.allowed.current_source.as_deref();
        hits.sort_by(|a, b| compare_hits(a, b, current));

        let mut coverage = self.coverage.clone();
        let mut next_cursor = None;
        if hits.len() > request.limit {
            hits.truncate(request.limit);
            if matches!(coverage, CoverageState::Complete) {
                next_cursor = Some(format!("offset:{}", request.limit));
                coverage = CoverageState::Complete;
            }
        }

        SearchBatch {
            provider_id: self.provider_id.clone(),
            source_id: self.source.id.clone(),
            generation: request.generation,
            hits,
            coverage,
            next_cursor,
        }
    }

    fn validate(&self, key: &ScopedKey, allowed: &AllowedScopes) -> ActivationCheck {
        if key.source_id != self.source.id {
            return ActivationCheck::Stale {
                reason: "Source mismatch".into(),
            };
        }
        if !allowed.is_key_allowed(key) {
            return ActivationCheck::Denied;
        }
        if let Some(&idx) = self.commits_by_key.get(&key.key) {
            let c = &self.commits[idx];
            return ActivationCheck::Valid(SearchDestination::GitCommit {
                source_id: self.source.id.clone(),
                snapshot_id: c.snapshot_id.clone(),
                key: c.key.clone(),
                oid: c.oid.clone(),
            });
        }
        if let Some(&idx) = self.refs_by_key.get(&key.key) {
            let r = &self.refs[idx];
            return ActivationCheck::Valid(SearchDestination::GitRef {
                source_id: self.source.id.clone(),
                snapshot_id: r.snapshot_id.clone(),
                ref_name: r.name.clone(),
                target_key: r.target_key.clone(),
                target_oid: r.target_oid.clone(),
            });
        }
        if let Some(&idx) = self.paths_by_key.get(&key.key) {
            let p = &self.paths[idx];
            let latest = &p.revisions[0];
            return ActivationCheck::Valid(SearchDestination::GitPath {
                source_id: self.source.id.clone(),
                snapshot_id: latest.snapshot_id.clone(),
                path: p.path.clone(),
                revision_key: latest.commit_key.clone(),
                revisions: p.revisions.clone(),
            });
        }
        ActivationCheck::Stale {
            reason: format!(
                "Git object `{}` is no longer present in `{}`",
                key.key, self.source.label
            ),
        }
    }
}

fn shorten_ref_name(name: &str) -> &str {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/tags/"))
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(name)
}

fn intersect_sorted(a: &[usize], b: &[usize]) -> Vec<usize> {
    let mut out = Vec::with_capacity(a.len().min(b.len()));
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    out
}
