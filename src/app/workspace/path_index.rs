//! Local Git `PathIndex`-backed `SearchProvider` (§5, §8).
//!
//! Supplies source-grouped changed paths and `path:`-filtered commit hits for local
//! repositories with explicit indexing coverage, without fabricating `Comparison` data.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use gpui_graph_history::local::{IndexCoverage, PathIndex};
use gpui_graph_history::model::{ObjectFormat, Snapshot};
use gpui_graph_history::search::{
    ActivationCheck, AllowedScopes, CoverageState, FieldStrength, MatchRank, MatchTier, OidFormat,
    PathRevision, ScopedKey, SearchBatch, SearchDestination, SearchHit, SearchKind, SearchProvider,
    SearchRequest, SourceDescriptor, SourceOrigin,
};

const SUPPORTED_KINDS: [SearchKind; 2] = [SearchKind::Path, SearchKind::Commit];

/// Stable provider ID for a local repository's incremental path index.
pub(crate) fn local_path_provider_id(source_id: &str) -> String {
    format!("git-paths:{source_id}")
}

/// Pure `SearchProvider` backed by a local repository's `PathIndex` and live `IndexCoverage`.
pub(crate) struct LocalPathSearchProvider {
    provider_id: String,
    source: SourceDescriptor,
    snapshot: Arc<Snapshot>,
    path_index: Option<Arc<PathIndex>>,
    coverage: Arc<RwLock<IndexCoverage>>,
}

impl LocalPathSearchProvider {
    pub(crate) fn new(
        snapshot: Arc<Snapshot>,
        path_index: Option<Arc<PathIndex>>,
        coverage: IndexCoverage,
    ) -> Self {
        Self::with_shared_coverage(snapshot, path_index, Arc::new(RwLock::new(coverage)))
    }

    pub(crate) fn with_shared_coverage(
        snapshot: Arc<Snapshot>,
        path_index: Option<Arc<PathIndex>>,
        coverage: Arc<RwLock<IndexCoverage>>,
    ) -> Self {
        let source_id = snapshot.id.clone();
        let label = if !snapshot.title.is_empty() {
            snapshot.title.clone()
        } else if !snapshot.repository.is_empty() {
            snapshot.repository.clone()
        } else {
            source_id.clone()
        };
        let oid_format = match snapshot.source.oid_format {
            ObjectFormat::Sha1 => OidFormat::Sha1,
            ObjectFormat::Sha256 => OidFormat::Sha256,
        };
        let source = SourceDescriptor {
            id: source_id.clone(),
            label,
            origin: SourceOrigin::Local,
            repository: (!snapshot.repository.is_empty()).then(|| snapshot.repository.clone()),
            oid_format,
        };
        Self {
            provider_id: local_path_provider_id(&source_id),
            source,
            snapshot,
            path_index,
            coverage,
        }
    }

    fn coverage_state(&self) -> CoverageState {
        let cov = self
            .coverage
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        if cov.complete && self.path_index.is_some() {
            CoverageState::Complete
        } else {
            CoverageState::Indexing {
                indexed: cov.indexed_commits,
                total: cov.total_commits,
            }
        }
    }

    fn matches_repo_filter(&self, request: &SearchRequest) -> bool {
        let mut has_repo_chip = false;
        for chip in &request.query.chips {
            if let gpui_graph_history::search::ScopeChip::Repo(wanted) = chip {
                has_repo_chip = true;
                let w = wanted.to_ascii_lowercase();
                let id_match = self.source.id.to_ascii_lowercase().contains(&w);
                let label_match = self.source.label.to_ascii_lowercase().contains(&w);
                let repo_match = self
                    .source
                    .repository
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains(&w));
                if id_match || label_match || repo_match {
                    return true;
                }
            }
        }
        !has_repo_chip
    }

    fn build_path_revisions(&self, oids: &[String]) -> Vec<PathRevision> {
        let mut revisions = Vec::new();
        for oid in oids {
            if let Some(commit) = self.snapshot.commit(oid) {
                let short = commit.short_oid(7).to_owned();
                revisions.push(PathRevision {
                    snapshot_id: self.snapshot.id.clone(),
                    commit_key: commit.stable_key(),
                    oid: commit.oid.clone(),
                    short_oid: short,
                    subject: commit.git_subject.clone(),
                    committed_at: commit.committed_at.clone(),
                    added: 0,
                    deleted: 0,
                });
            }
        }
        revisions.sort_by(|a, b| {
            b.committed_at
                .cmp(&a.committed_at)
                .then_with(|| a.oid.cmp(&b.oid))
        });
        revisions
    }
}

fn matches_literal_path_prefix(path: &str, prefix: &str) -> bool {
    let norm = path.trim_start_matches("./");
    let pf = prefix.trim().trim_start_matches("./").trim_end_matches('/');
    pf.is_empty() || norm == pf || norm.starts_with(&format!("{pf}/"))
}

fn path_icon_key(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".rs") {
        "rust"
    } else if lower.ends_with(".py") {
        "python"
    } else if lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".toml")
        || lower.ends_with(".json")
    {
        "configuration"
    } else {
        "file"
    }
}

impl SearchProvider for LocalPathSearchProvider {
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
        let empty = |coverage| SearchBatch {
            provider_id: self.provider_id.clone(),
            source_id: self.source.id.clone(),
            generation: request.generation,
            hits: Vec::new(),
            coverage,
            next_cursor: None,
        };

        if request.cancel.is_cancelled()
            || !request.allowed.is_source_allowed(&self.source.id)
            || !self.snapshot.source.visibility.is_accessible()
            || !self.matches_repo_filter(request)
        {
            return empty(self.coverage_state());
        }

        let Some(path_index) = &self.path_index else {
            return empty(self.coverage_state());
        };

        let path_chips: Vec<String> = request
            .query
            .chips
            .iter()
            .filter_map(|c| match c {
                gpui_graph_history::search::ScopeChip::Path(p) => Some(p.clone()),
                _ => None,
            })
            .collect();

        let type_chips: Vec<String> = request
            .query
            .chips
            .iter()
            .filter_map(|c| match c {
                gpui_graph_history::search::ScopeChip::Type(t) => Some(t.to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        let wants_paths = type_chips.is_empty()
            || type_chips
                .iter()
                .any(|t| t == "path" || t == "paths" || t == "file" || t == "files");
        let wants_commits =
            type_chips.is_empty() || type_chips.iter().any(|t| t == "commit" || t == "commits");

        let query_text = request.query.text_normalized.trim();
        let mut hits = Vec::new();

        // 1. Source-grouped path matches (when searching by filename / path fragment).
        if wants_paths && (!query_text.is_empty() || !path_chips.is_empty()) {
            let needle = if !query_text.is_empty() {
                query_text.to_owned()
            } else {
                path_chips[0].clone()
            };
            let matches = path_index.commits_matching_path_query(&needle);
            let mut by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (oid, paths) in matches {
                if request.cancel.is_cancelled() {
                    break;
                }
                for p in paths {
                    let chip_ok = path_chips
                        .iter()
                        .all(|pf| matches_literal_path_prefix(&p, pf));
                    if chip_ok {
                        by_path.entry(p).or_default().push(oid.clone());
                    }
                }
            }

            for (path, oids) in by_path {
                if request.cancel.is_cancelled() || hits.len() >= request.limit {
                    break;
                }
                let key = format!("path:{path}");
                let scoped_key = ScopedKey {
                    source_id: self.source.id.clone(),
                    key,
                };
                if !request.allowed.is_key_allowed(&scoped_key) {
                    continue;
                }
                let revisions = self.build_path_revisions(&oids);
                let Some(latest) = revisions.first() else {
                    continue;
                };
                let lower = path.to_ascii_lowercase();
                let basename = lower.rsplit('/').next().unwrap_or(&lower);
                let (tier, reason) = if lower == needle || basename == needle {
                    (MatchTier::ExactNameOrPath, "Exact path match")
                } else if lower.starts_with(&needle) || basename.starts_with(&needle) {
                    (MatchTier::PrefixOrToken, "Path prefix match")
                } else {
                    (MatchTier::PrefixOrToken, "Changed path match")
                };
                let count = revisions.len();
                let context = format!(
                    "{count} {} · latest {} ({})",
                    if count == 1 { "commit" } else { "commits" },
                    latest.short_oid,
                    latest.subject
                );
                hits.push(SearchHit {
                    scoped_key,
                    provider_id: self.provider_id.clone(),
                    source_label: self.source.label.clone(),
                    origin: SourceOrigin::Local,
                    kind: SearchKind::Path,
                    label: path.clone(),
                    context,
                    match_reason: reason.to_owned(),
                    icon_key: path_icon_key(&path).to_owned(),
                    rank: MatchRank {
                        tier,
                        field: FieldStrength::Primary,
                        detail: 0,
                    },
                    recency: Some(latest.committed_at.clone()),
                    destination: SearchDestination::GitPath {
                        source_id: self.source.id.clone(),
                        snapshot_id: self.snapshot.id.clone(),
                        path,
                        revision_key: latest.commit_key.clone(),
                        revisions,
                    },
                });
            }
        }

        // 2. `path:<prefix>`-filtered commit matches using strict literal path prefix semantics (§5.1).
        if wants_commits && !path_chips.is_empty() {
            let mut candidate_oids: Option<Vec<String>> = None;
            for pf in &path_chips {
                let oids = path_index.commits_matching_path_prefix(pf);
                candidate_oids = Some(match candidate_oids {
                    None => oids,
                    Some(prev) => prev
                        .into_iter()
                        .filter(|o| oids.iter().any(|x| x == o))
                        .collect(),
                });
            }
            if let Some(oids) = candidate_oids {
                for oid in oids {
                    if request.cancel.is_cancelled() || hits.len() >= request.limit {
                        break;
                    }
                    let Some(commit) = self.snapshot.commit(&oid) else {
                        continue;
                    };
                    let key = commit.stable_key();
                    let scoped_key = ScopedKey {
                        source_id: self.source.id.clone(),
                        key: key.clone(),
                    };
                    if !request.allowed.is_key_allowed(&scoped_key) {
                        continue;
                    }
                    let oid_lower = commit.oid.to_ascii_lowercase();
                    let subject_lower = commit.git_subject.to_ascii_lowercase();
                    let author_lower = commit.author_display.to_ascii_lowercase();
                    let matched = if query_text.is_empty() {
                        Some((MatchTier::PrefixOrToken, "Touched filtered path"))
                    } else if oid_lower == query_text
                        || (query_text.len() >= 4 && oid_lower.starts_with(query_text))
                    {
                        Some((MatchTier::Identifier, "Commit OID in path scope"))
                    } else if subject_lower.contains(query_text)
                        || author_lower.contains(query_text)
                    {
                        Some((MatchTier::PrefixOrToken, "Commit in path scope"))
                    } else {
                        None
                    };
                    let Some((tier, reason)) = matched else {
                        continue;
                    };
                    hits.push(SearchHit {
                        scoped_key,
                        provider_id: self.provider_id.clone(),
                        source_label: self.source.label.clone(),
                        origin: SourceOrigin::Local,
                        kind: SearchKind::Commit,
                        label: commit.git_subject.clone(),
                        context: format!("{} · {}", commit.short_oid(7), commit.author_display),
                        match_reason: reason.to_owned(),
                        icon_key: gpui_graph_history::icons::commit(&self.snapshot, commit)
                            .to_owned(),
                        rank: MatchRank {
                            tier,
                            field: FieldStrength::Primary,
                            detail: 0,
                        },
                        recency: Some(commit.committed_at.clone()),
                        destination: SearchDestination::GitCommit {
                            source_id: self.source.id.clone(),
                            snapshot_id: self.snapshot.id.clone(),
                            key,
                            oid: commit.oid.clone(),
                        },
                    });
                }
            }
        }

        SearchBatch {
            provider_id: self.provider_id.clone(),
            source_id: self.source.id.clone(),
            generation: request.generation,
            hits,
            coverage: self.coverage_state(),
            next_cursor: None,
        }
    }

    fn validate(&self, key: &ScopedKey, allowed: &AllowedScopes) -> ActivationCheck {
        if key.source_id != self.source.id
            || !allowed.is_key_allowed(key)
            || !self.snapshot.source.visibility.is_accessible()
        {
            return ActivationCheck::Denied;
        }
        if let Some(path) = key.key.strip_prefix("path:") {
            let Some(path_index) = &self.path_index else {
                return ActivationCheck::Stale {
                    reason: "Path index is still building.".into(),
                };
            };
            let oids = path_index.commits_for_path(path);
            let revisions = self.build_path_revisions(oids);
            if let Some(latest) = revisions.first() {
                return ActivationCheck::Valid(SearchDestination::GitPath {
                    source_id: self.source.id.clone(),
                    snapshot_id: self.snapshot.id.clone(),
                    path: path.to_owned(),
                    revision_key: latest.commit_key.clone(),
                    revisions,
                });
            }
            return ActivationCheck::Stale {
                reason: format!("Path `{path}` is no longer present in this snapshot."),
            };
        }
        if let Some(commit) = self.snapshot.commit_by_key(&key.key) {
            return ActivationCheck::Valid(SearchDestination::GitCommit {
                source_id: self.source.id.clone(),
                snapshot_id: self.snapshot.id.clone(),
                key: commit.stable_key(),
                oid: commit.oid.clone(),
            });
        }
        ActivationCheck::Stale {
            reason: format!("Object `{}` was not found in local repository.", key.key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::AtomicBool;

    use gpui_graph_history::local::Repository;
    use gpui_graph_history::search::{CancellationToken, ParsedQuery};

    fn run_git(dir: &std::path::Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.com")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.com")
            .output()
            .expect("git command runs");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn local_path_provider_searches_paths_reports_coverage_and_enforces_access() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run_git(tmp.path(), &["init", "-b", "main"]);
        std::fs::create_dir_all(tmp.path().join("crates/demo")).unwrap();
        std::fs::write(tmp.path().join("crates/demo/graph.rs"), "fn main() {}\n").unwrap();
        run_git(tmp.path(), &["add", "."]);
        run_git(tmp.path(), &["commit", "-m", "Add graph view"]);

        let repo = Repository::open(tmp.path()).expect("open repo");
        let snap = Arc::new(repo.snapshot(None, None).expect("snapshot"));
        let cancel = AtomicBool::new(false);
        let idx = Arc::new(
            repo.index_paths_incremental(&snap.tip, 16, &cancel, |_| true)
                .expect("path index"),
        );

        // 1. Indexing coverage before completion yields CoverageState::Indexing.
        let pending = LocalPathSearchProvider::new(
            snap.clone(),
            None,
            IndexCoverage {
                indexed_commits: 0,
                total_commits: Some(1),
                complete: false,
                canceled: false,
                used_commit_graph: false,
                generation: 1,
            },
        );
        let mut allowed = AllowedScopes::default();
        allowed.allow_source(snap.id.clone());
        let req = SearchRequest {
            generation: 1,
            query: ParsedQuery::parse("graph.rs"),
            allowed: allowed.clone(),
            limit: 20,
            cursor: None,
            cancel: CancellationToken::new(),
        };
        let pending_batch = pending.search(&req);
        assert!(matches!(
            pending_batch.coverage,
            CoverageState::Indexing {
                indexed: 0,
                total: Some(1)
            }
        ));
        assert!(pending_batch.hits.is_empty());

        // 2. Completed PathIndex finds source-grouped path & path-scoped commit with zero fabricated comparisons.
        assert!(snap.commits[0].comparisons.is_empty());
        let provider = LocalPathSearchProvider::new(
            snap.clone(),
            Some(idx),
            IndexCoverage {
                indexed_commits: 1,
                total_commits: Some(1),
                complete: true,
                canceled: false,
                used_commit_graph: false,
                generation: 1,
            },
        );
        let batch = provider.search(&req);
        assert_eq!(batch.coverage, CoverageState::Complete);
        assert_eq!(batch.hits.len(), 1);
        assert_eq!(batch.hits[0].scoped_key.key, "path:crates/demo/graph.rs");

        // 3. `path:` scoped commit search uses strict literal path prefix semantics (§5.1).
        let scoped_req = SearchRequest {
            generation: 2,
            query: ParsedQuery::parse("path:crates/demo graph"),
            allowed: allowed.clone(),
            limit: 20,
            cursor: None,
            cancel: CancellationToken::new(),
        };
        let scoped_batch = provider.search(&scoped_req);
        assert!(
            scoped_batch
                .hits
                .iter()
                .any(|h| h.kind == SearchKind::Commit
                    && h.scoped_key.key == format!("commit:{}", snap.tip))
        );

        let non_prefix_req = SearchRequest {
            generation: 3,
            query: ParsedQuery::parse("path:demo graph"),
            allowed: allowed.clone(),
            limit: 20,
            cursor: None,
            cancel: CancellationToken::new(),
        };
        assert!(
            provider.search(&non_prefix_req).hits.is_empty(),
            "`path:demo` must not match `crates/demo/graph.rs` via substring"
        );

        // 4. Shared live coverage updates without rebuilding provider.
        let shared_cov = Arc::new(RwLock::new(IndexCoverage {
            indexed_commits: 5,
            total_commits: Some(20),
            complete: false,
            canceled: false,
            used_commit_graph: false,
            generation: 1,
        }));
        let live_provider =
            LocalPathSearchProvider::with_shared_coverage(snap.clone(), None, shared_cov.clone());
        assert_eq!(
            live_provider.search(&req).coverage,
            CoverageState::Indexing {
                indexed: 5,
                total: Some(20)
            }
        );
        shared_cov.write().unwrap().indexed_commits = 15;
        assert_eq!(
            live_provider.search(&req).coverage,
            CoverageState::Indexing {
                indexed: 15,
                total: Some(20)
            }
        );

        // 5. Revoked source returns zero hits and ActivationCheck::Denied.
        let mut revoked = allowed;
        revoked.revoke_source(&snap.id);
        let denied_batch = provider.search(&SearchRequest {
            generation: 3,
            query: ParsedQuery::parse("graph.rs"),
            allowed: revoked.clone(),
            limit: 20,
            cursor: None,
            cancel: CancellationToken::new(),
        });
        assert!(denied_batch.hits.is_empty());
        assert!(matches!(
            provider.validate(&batch.hits[0].scoped_key, &revoked),
            ActivationCheck::Denied
        ));
    }
}
