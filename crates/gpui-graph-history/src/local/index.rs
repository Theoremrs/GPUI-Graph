use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::io::{BufReader, Read};
use std::sync::atomic::AtomicBool;

use crate::model;

use super::error::{LocalError, classify_git_failure};
use super::git::{raw_bytes_to_os_string, validate_oid, validate_raw_path};
use super::parse::read_path_log_stream;
use super::{LocalRef, Repository};

/// Coverage metadata for an incremental path or text index (§8.4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexCoverage {
    pub indexed_commits: usize,
    pub total_commits: Option<usize>,
    pub complete: bool,
    pub canceled: bool,
    pub used_commit_graph: bool,
    pub generation: u64,
}

/// Incremental changed-path index mapping commits <-> literal paths (§8.4).
#[derive(Debug, Clone, Default)]
pub struct PathIndex {
    coverage: IndexCoverage,
    commit_paths: HashMap<String, Vec<String>>,
    path_commits: HashMap<String, Vec<String>>,
    commit_raw_paths: HashMap<String, Vec<model::RawPath>>,
    raw_path_commits: HashMap<model::RawPath, Vec<String>>,
}

impl PathIndex {
    pub fn coverage(&self) -> &IndexCoverage {
        &self.coverage
    }

    pub fn paths_for_commit(&self, oid: &str) -> &[String] {
        self.commit_paths.get(oid).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn raw_paths_for_commit(&self, oid: &str) -> &[model::RawPath] {
        self.commit_raw_paths
            .get(oid)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn commits_for_path(&self, path: &str) -> &[String] {
        self.path_commits
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn commits_for_raw_path(&self, path: &model::RawPath) -> &[String] {
        self.raw_path_commits
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn commits_matching_path_prefix(&self, prefix: &str) -> Vec<String> {
        let mut seen = BTreeSet::new();
        for (path, commits) in &self.path_commits {
            if path.starts_with(prefix) {
                for oid in commits {
                    seen.insert(oid.clone());
                }
            }
        }
        seen.into_iter().collect()
    }

    pub fn commits_matching_path_query(&self, query: &str) -> Vec<(String, Vec<String>)> {
        let needle = query.to_ascii_lowercase();
        let mut by_commit: HashMap<String, Vec<String>> = HashMap::new();
        for (path, commits) in &self.path_commits {
            if path.to_ascii_lowercase().contains(&needle) {
                for oid in commits {
                    by_commit.entry(oid.clone()).or_default().push(path.clone());
                }
            }
        }
        let mut rows: Vec<(String, Vec<String>)> = by_commit
            .into_iter()
            .map(|(oid, mut paths)| {
                paths.sort();
                paths.dedup();
                (oid, paths)
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    fn record_commit_paths(&mut self, oid: String, raw_paths: Vec<model::RawPath>) {
        let display_entry = self.commit_paths.entry(oid.clone()).or_default();
        let raw_entry = self.commit_raw_paths.entry(oid.clone()).or_default();

        for rp in raw_paths {
            let p = rp.to_string_lossy().into_owned();
            if !display_entry.iter().any(|existing| existing == &p) {
                display_entry.push(p.clone());
                let list = self.path_commits.entry(p).or_default();
                if !list.iter().any(|existing| existing == &oid) {
                    list.push(oid.clone());
                }
            }
            if !raw_entry.iter().any(|existing| existing == &rp) {
                raw_entry.push(rp.clone());
                let list = self.raw_path_commits.entry(rp).or_default();
                if !list.iter().any(|existing| existing == &oid) {
                    list.push(oid.clone());
                }
            }
        }
        display_entry.sort();
        raw_entry.sort();
    }
}

/// Incremental text & OID-prefix index over loaded commits, refs, and paths (§5, §8.4).
#[derive(Debug, Clone, Default)]
pub struct TextIndex {
    oids_sorted: Vec<String>,
    subjects: HashMap<String, String>,
    authors: HashMap<String, String>,
    refs_by_name: HashMap<String, String>,
    paths_by_commit: HashMap<String, Vec<String>>,
    coverage: IndexCoverage,
}

impl TextIndex {
    pub fn build(commits: &[model::Commit], refs: &[LocalRef]) -> Self {
        let mut index = Self::default();
        index.extend(commits);
        for r in refs {
            index.refs_by_name.insert(r.name.clone(), r.target.clone());
        }
        index
    }

    pub fn extend(&mut self, commits: &[model::Commit]) {
        for c in commits {
            if !self.subjects.contains_key(&c.oid) {
                self.oids_sorted.push(c.oid.clone());
            }
            self.subjects.insert(c.oid.clone(), c.git_subject.clone());
            self.authors.insert(c.oid.clone(), c.author_display.clone());
        }
        self.oids_sorted.sort();
        self.oids_sorted.dedup();
        self.coverage.indexed_commits = self.oids_sorted.len();
    }

    pub fn merge_paths(&mut self, path_index: &PathIndex) {
        for (oid, paths) in &path_index.commit_paths {
            self.paths_by_commit.insert(oid.clone(), paths.clone());
        }
        self.coverage.complete = path_index.coverage.complete;
        self.coverage.used_commit_graph = path_index.coverage.used_commit_graph;
    }

    pub fn coverage(&self) -> &IndexCoverage {
        &self.coverage
    }

    /// Return all indexed commit OIDs matching a lowercase/uppercase hex prefix.
    pub fn lookup_oid_prefix(&self, hex_prefix: &str) -> Vec<String> {
        let prefix = hex_prefix.to_ascii_lowercase();
        if prefix.len() < 4 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Vec::new();
        }
        let start = self
            .oids_sorted
            .partition_point(|oid| oid.as_str() < prefix.as_str());
        let mut matches = Vec::new();
        for oid in &self.oids_sorted[start..] {
            if oid.starts_with(&prefix) {
                matches.push(oid.clone());
            } else {
                break;
            }
        }
        matches
    }

    /// Compute the shortest unambiguous prefix (at least `min_len`) for `oid`
    /// within the indexed OIDs (§5.2).
    pub fn unambiguous_short_oid(&self, oid: &str, min_len: usize) -> String {
        let target = oid.to_ascii_lowercase();
        if target.len() <= 4 {
            return target;
        }
        let min_len = min_len.max(4).min(target.len());
        let Ok(pos) = self.oids_sorted.binary_search(&target) else {
            return target[..min_len].to_string();
        };

        let mut needed = min_len;
        if pos > 0 {
            let lcp = common_prefix_len(&target, &self.oids_sorted[pos - 1]);
            needed = needed.max((lcp + 1).min(target.len()));
        }
        if pos + 1 < self.oids_sorted.len() {
            let lcp = common_prefix_len(&target, &self.oids_sorted[pos + 1]);
            needed = needed.max((lcp + 1).min(target.len()));
        }
        target[..needed].to_string()
    }
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

impl Repository {
    /// Incrementally build a `PathIndex` reachable from `tip_oid`, inspecting merge
    /// parents separately (`-m`) and reporting coverage after each batch (§8.4).
    pub fn index_paths_incremental<F>(
        &self,
        tip_oid: &str,
        batch_size: usize,
        cancel: &AtomicBool,
        mut on_progress: F,
    ) -> Result<PathIndex, LocalError>
    where
        F: FnMut(&IndexCoverage) -> bool,
    {
        validate_oid(tip_oid, self.object_format)?;
        let resolved = self.resolve_commit(tip_oid)?;

        let mut child = self.runner.spawn_stream(
            "log --name-only",
            &[
                "log",
                "--no-show-signature",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "-m",
                "--name-only",
                "-z",
                "--format=tformat:%x1e%H",
                "--end-of-options",
                &resolved,
            ],
        )?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LocalError::CommandFailed {
                operation: "log --name-only".to_string(),
                exit_code: None,
                stderr: "missing stdout pipe".to_string(),
            })?;
        let mut stderr_pipe = child.stderr.take();

        let mut index = PathIndex {
            coverage: IndexCoverage {
                indexed_commits: 0,
                total_commits: None,
                complete: false,
                canceled: false,
                used_commit_graph: self.has_commit_graph(),
                generation: 1,
            },
            commit_paths: HashMap::new(),
            path_commits: HashMap::new(),
            commit_raw_paths: HashMap::new(),
            raw_path_commits: HashMap::new(),
        };

        let reader = BufReader::new(stdout);
        let oid_len = self.object_format.hex_len();
        let (_emitted, canceled) =
            read_path_log_stream(reader, oid_len, batch_size, cancel, |entries| {
                for (oid, paths) in entries {
                    index.record_commit_paths(oid, paths);
                }
                index.coverage.indexed_commits = index.commit_paths.len();
                on_progress(&index.coverage)
            })?;

        if canceled {
            let _ = child.kill();
            let _ = child.wait();
            index.coverage.canceled = true;
            index.coverage.complete = false;
            return Ok(index);
        }

        let mut stderr_bytes = Vec::new();
        if let Some(mut pipe) = stderr_pipe.take() {
            let _ = pipe.read_to_end(&mut stderr_bytes);
        }
        let status = child
            .wait()
            .map_err(|e| self.runner.map_spawn_error("log --name-only", e))?;
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            return Err(classify_git_failure(
                "log --name-only",
                status.code(),
                &stderr,
                Some(&resolved),
                self.is_shallow,
            ));
        }

        index.coverage.indexed_commits = index.commit_paths.len();
        index.coverage.total_commits = Some(index.commit_paths.len());
        index.coverage.complete = true;
        index.coverage.canceled = false;
        let _ = on_progress(&index.coverage);
        Ok(index)
    }

    /// Return commit OIDs touching a literal `path` (newest-first), using Git's
    /// local commit-graph changed-path Bloom filters when available and inspecting
    /// merge parents separately via `-m` (§8.4).
    pub fn commits_touching_path(
        &self,
        tip_oid: &str,
        path: &str,
        first_parent_only: bool,
        limit: Option<usize>,
    ) -> Result<Vec<String>, LocalError> {
        self.commits_touching_raw_path(
            tip_oid,
            &model::RawPath::from(path),
            first_parent_only,
            limit,
        )
    }

    /// Lossless raw-byte variant of `commits_touching_path` supporting non-UTF-8 paths (§8.3, §8.4).
    pub fn commits_touching_raw_path(
        &self,
        tip_oid: &str,
        path: &model::RawPath,
        first_parent_only: bool,
        limit: Option<usize>,
    ) -> Result<Vec<String>, LocalError> {
        validate_oid(tip_oid, self.object_format)?;
        validate_raw_path(path.as_bytes())?;
        let resolved = self.resolve_commit(tip_oid)?;

        let mut args: Vec<OsString> = vec![
            OsString::from("rev-list"),
            OsString::from("--no-commit-header"),
            OsString::from("--format=%H"),
            OsString::from("-m"),
            OsString::from("--full-history"),
        ];
        if first_parent_only {
            args.push(OsString::from("--first-parent"));
        }
        if let Some(n) = limit {
            args.push(OsString::from(format!("--max-count={n}")));
        }
        args.push(OsString::from(&resolved));
        args.push(OsString::from("--"));
        args.push(raw_bytes_to_os_string(path.as_bytes()));

        let raw = self
            .runner
            .run_os("rev-list path filter", &args, Some(&resolved))?;

        let text = String::from_utf8_lossy(&raw);
        let mut seen = HashMap::new();
        let mut oids = Vec::new();
        for line in text.lines() {
            let oid = line.trim();
            if !oid.is_empty() && seen.insert(oid.to_string(), ()).is_none() {
                oids.push(oid.to_string());
            }
        }
        Ok(oids)
    }
}
