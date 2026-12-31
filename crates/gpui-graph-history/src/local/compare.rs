use std::ffi::OsString;

use crate::model;

use super::Repository;
use super::error::LocalError;
use super::git::{raw_bytes_to_os_string, validate_oid, validate_raw_path};
use super::parse::{merge_diff_entries, parse_name_status_z, parse_numstat_z, truncate_utf8_lossy};

/// File-level change status from Git diff-tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed { from: String, similarity: u8 },
    Copied { from: String, similarity: u8 },
    TypeChanged,
    Other(String),
}

/// Per-file summary entry within a comparison (§8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiffEntry {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileChangeKind,
    pub added: Option<u64>,
    pub deleted: Option<u64>,
    pub is_binary: bool,
}

/// Rich comparison result wrapping `model::Comparison` with explicit labeled
/// sides, identical-tree detection, and per-file rename/binary metadata (§8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedComparison {
    pub comparison: model::Comparison,
    pub base_oid: String,
    pub head_oid: String,
    pub base_label: String,
    pub head_label: String,
    pub identical_trees: bool,
    pub files: Vec<FileDiffEntry>,
}

/// Incremental single-file patch payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePatch {
    pub path: String,
    pub patch: String,
    pub truncated: bool,
    pub is_binary: bool,
}

impl Repository {
    /// Compare `oid` against `parent` (or parent 1 / empty tree for root when `None`),
    /// capping the patch body at `max_bytes` (§8.2, TEAM.md).
    pub fn compare(
        &self,
        oid: &str,
        parent: Option<&str>,
        max_bytes: usize,
    ) -> Result<model::Comparison, LocalError> {
        Ok(self.compare_detailed(oid, parent, max_bytes)?.comparison)
    }

    /// Detailed comparison of `oid` against `parent` (`None` = first parent, or empty
    /// tree when `oid` is a root commit).
    pub fn compare_detailed(
        &self,
        oid: &str,
        parent: Option<&str>,
        max_bytes: usize,
    ) -> Result<DetailedComparison, LocalError> {
        validate_oid(oid, self.object_format)?;
        let head_commit = self.read_commit(oid)?;
        let head_oid = head_commit.oid.clone();

        let (base_oid, base_tree, base_label) = match parent {
            Some(p) if !p.is_empty() => {
                validate_oid(p, self.object_format)?;
                let parent_commit = self.read_commit(p)?;
                let label = short_oid(&parent_commit.oid);
                (parent_commit.oid, parent_commit.tree, label)
            }
            Some(_) => (
                String::new(),
                self.object_format.empty_tree_oid().to_string(),
                "empty tree".to_string(),
            ),
            None => match head_commit.parents.first() {
                Some(p1) => {
                    let parent_commit = match self.read_commit(p1) {
                        Ok(c) => c,
                        Err(err)
                            if err.is_missing_object()
                                && self.is_shallow
                                && self.read_shallow_roots().iter().any(|r| r == &head_oid) =>
                        {
                            return Err(LocalError::ShallowBoundary { oid: head_oid });
                        }
                        Err(err) => return Err(err),
                    };
                    let label = short_oid(&parent_commit.oid);
                    (parent_commit.oid, parent_commit.tree, label)
                }
                None => {
                    if self.is_shallow && self.read_shallow_roots().iter().any(|r| r == &head_oid) {
                        // Confirm whether the raw commit object has grafted parents.
                        let raw_parents = self.read_raw_commit_parents(&head_oid)?;
                        if !raw_parents.is_empty() {
                            return Err(LocalError::ShallowBoundary { oid: head_oid });
                        }
                    }
                    (
                        String::new(),
                        self.object_format.empty_tree_oid().to_string(),
                        "empty tree".to_string(),
                    )
                }
            },
        };

        let head_label = short_oid(&head_oid);
        self.diff_resolved_trees(
            base_oid,
            &base_tree,
            base_label,
            head_oid,
            &head_commit.tree,
            head_label,
            max_bytes,
        )
    }

    /// Explicit two-revision comparison with labeled sides (§8.2).
    pub fn compare_revisions(
        &self,
        base: &str,
        head: &str,
        max_bytes: usize,
    ) -> Result<DetailedComparison, LocalError> {
        let base_oid = self.resolve_commit(base)?;
        let head_oid = self.resolve_commit(head)?;
        let base_commit = self.read_commit(&base_oid)?;
        let head_commit = self.read_commit(&head_oid)?;

        self.diff_resolved_trees(
            base_oid,
            &base_commit.tree,
            base.to_string(),
            head_oid,
            &head_commit.tree,
            head.to_string(),
            max_bytes,
        )
    }

    /// Incrementally load the patch for a single file between `base_oid` and `head_oid`.
    /// Pass `base_oid = ""` to compare a root commit against the empty tree.
    /// Automatically preserves rename hunks when `path` was renamed from another path.
    pub fn compare_file_patch(
        &self,
        base_oid: &str,
        head_oid: &str,
        path: &str,
        max_bytes: usize,
    ) -> Result<FilePatch, LocalError> {
        self.compare_file_patch_raw(
            base_oid,
            head_oid,
            &model::RawPath::from(path),
            None,
            max_bytes,
        )
    }

    /// Incrementally load the patch for a single UTF-8 file, supplying an explicit
    /// `old_path` for renames/copies so rename detection renders a rename hunk (§8.2).
    pub fn compare_file_patch_with_old(
        &self,
        base_oid: &str,
        head_oid: &str,
        path: &str,
        old_path: Option<&str>,
        max_bytes: usize,
    ) -> Result<FilePatch, LocalError> {
        let old_raw = old_path.map(model::RawPath::from);
        self.compare_file_patch_raw(
            base_oid,
            head_oid,
            &model::RawPath::from(path),
            old_raw.as_ref(),
            max_bytes,
        )
    }

    /// Lossless raw-byte single-file patch loader supporting non-UTF-8 paths and
    /// explicit rename/copy origin paths (§8.2, §8.3).
    pub fn compare_file_patch_raw(
        &self,
        base_oid: &str,
        head_oid: &str,
        path: &model::RawPath,
        old_path: Option<&model::RawPath>,
        max_bytes: usize,
    ) -> Result<FilePatch, LocalError> {
        validate_raw_path(path.as_bytes())?;
        if let Some(old) = old_path {
            validate_raw_path(old.as_bytes())?;
        }
        validate_oid(head_oid, self.object_format)?;
        let head_commit = self.read_commit(head_oid)?;
        let base_tree = if base_oid.is_empty() {
            self.object_format.empty_tree_oid().to_string()
        } else {
            validate_oid(base_oid, self.object_format)?;
            self.read_commit(base_oid)?.tree
        };

        let display_path = path.to_string_lossy().into_owned();
        if base_tree == head_commit.tree {
            return Ok(FilePatch {
                path: display_path,
                patch: String::new(),
                truncated: false,
                is_binary: false,
            });
        }

        let (mut patch_bytes, mut truncated) = self.run_single_file_diff(
            &base_tree,
            &head_commit.tree,
            path,
            old_path,
            max_bytes,
            head_oid,
        )?;

        // When caller didn't supply `old_path` and the single-path diff reports a brand-new
        // file, check whether `path` is actually a rename/copy so we emit a real rename diff.
        if old_path.is_none()
            && patch_bytes
                .windows(b"new file mode ".len())
                .any(|w| w == b"new file mode ")
            && let Some(detected_old) =
                self.find_rename_origin(&base_tree, &head_commit.tree, path, head_oid)?
        {
            let (renamed_bytes, renamed_trunc) = self.run_single_file_diff(
                &base_tree,
                &head_commit.tree,
                path,
                Some(&detected_old),
                max_bytes,
                head_oid,
            )?;
            patch_bytes = renamed_bytes;
            truncated = renamed_trunc;
        }

        let patch = truncate_utf8_lossy(&patch_bytes, max_bytes);
        let is_binary = patch.contains("Binary files ") && patch.contains(" differ");

        Ok(FilePatch {
            path: display_path,
            patch,
            truncated,
            is_binary,
        })
    }

    fn run_single_file_diff(
        &self,
        base_tree: &str,
        head_tree: &str,
        path: &model::RawPath,
        old_path: Option<&model::RawPath>,
        max_bytes: usize,
        head_oid: &str,
    ) -> Result<(Vec<u8>, bool), LocalError> {
        let mut args: Vec<OsString> = vec![
            OsString::from("diff-tree"),
            OsString::from("-r"),
            OsString::from("-p"),
            OsString::from("-M"),
            OsString::from("--no-ext-diff"),
            OsString::from("--no-textconv"),
            OsString::from(base_tree),
            OsString::from(head_tree),
            OsString::from("--"),
        ];
        if let Some(old) = old_path {
            args.push(raw_bytes_to_os_string(old.as_bytes()));
        }
        args.push(raw_bytes_to_os_string(path.as_bytes()));

        self.runner
            .run_capped_os("diff-tree file patch", &args, max_bytes, Some(head_oid))
    }

    fn find_rename_origin(
        &self,
        base_tree: &str,
        head_tree: &str,
        target_path: &model::RawPath,
        head_oid: &str,
    ) -> Result<Option<model::RawPath>, LocalError> {
        let raw = self.runner.run(
            "diff-tree --name-status",
            &[
                "diff-tree",
                "-r",
                "-M",
                "--name-status",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                base_tree,
                head_tree,
            ],
            Some(head_oid),
        )?;
        let entries = parse_name_status_z(&raw)?;
        for entry in entries {
            if entry.raw_path == target_path.as_bytes() {
                return Ok(entry.raw_old_path.map(model::RawPath::from_bytes));
            }
        }
        Ok(None)
    }

    /// Read 1-based inclusive line span from a file at a specific historical revision
    /// without touching or substituting the current working tree (§7).
    pub fn read_blob_lines(
        &self,
        revision: &str,
        path: &str,
        start_line: usize,
        end_line: usize,
    ) -> Result<Vec<String>, LocalError> {
        self.read_blob_lines_raw(revision, &model::RawPath::from(path), start_line, end_line)
    }

    /// Lossless raw-byte historical blob line reader supporting non-UTF-8 paths (§7, §8.3).
    pub fn read_blob_lines_raw(
        &self,
        revision: &str,
        path: &model::RawPath,
        start_line: usize,
        end_line: usize,
    ) -> Result<Vec<String>, LocalError> {
        validate_raw_path(path.as_bytes())?;
        if start_line == 0 || end_line < start_line {
            return Err(LocalError::InvalidInput {
                detail: format!("invalid 1-based line range {start_line}..={end_line}"),
            });
        }
        let commit_oid = self.resolve_commit(revision)?;
        let mut spec_bytes = Vec::with_capacity(commit_oid.len() + 1 + path.as_bytes().len());
        spec_bytes.extend_from_slice(commit_oid.as_bytes());
        spec_bytes.push(b':');
        spec_bytes.extend_from_slice(path.as_bytes());
        let spec_os = raw_bytes_to_os_string(&spec_bytes);

        let args = [
            OsString::from("cat-file"),
            OsString::from("-p"),
            OsString::from("--end-of-options"),
            spec_os,
        ];
        let raw = self
            .runner
            .run_os("cat-file blob", &args, Some(&commit_oid))?;
        let text = String::from_utf8_lossy(&raw);
        let lines: Vec<String> = text
            .lines()
            .skip(start_line - 1)
            .take(end_line - start_line + 1)
            .map(ToString::to_string)
            .collect();
        Ok(lines)
    }

    #[allow(clippy::too_many_arguments)]
    fn diff_resolved_trees(
        &self,
        base_oid: String,
        base_tree: &str,
        base_label: String,
        head_oid: String,
        head_tree: &str,
        head_label: String,
        max_bytes: usize,
    ) -> Result<DetailedComparison, LocalError> {
        let is_root = base_oid.is_empty();
        if base_tree == head_tree {
            return Ok(DetailedComparison {
                comparison: model::Comparison {
                    parent: base_oid.clone(),
                    paths: Vec::new(),
                    added: 0,
                    deleted: 0,
                    patch: Some(String::new()),
                    truncated: false,
                    raw_paths: Vec::new(),
                    files: Vec::new(),
                    is_root,
                    identical_trees: Some(true),
                    availability: model::ComparisonAvailability::Available,
                },
                base_oid,
                head_oid,
                base_label,
                head_label,
                identical_trees: true,
                files: Vec::new(),
            });
        }

        let numstat_raw = self.runner.run(
            "diff-tree --numstat",
            &[
                "diff-tree",
                "-r",
                "-M",
                "--numstat",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                base_tree,
                head_tree,
            ],
            Some(&head_oid),
        )?;

        let name_status_raw = self.runner.run(
            "diff-tree --name-status",
            &[
                "diff-tree",
                "-r",
                "-M",
                "--name-status",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                base_tree,
                head_tree,
            ],
            Some(&head_oid),
        )?;

        let numstat = parse_numstat_z(&numstat_raw)?;
        let name_status = parse_name_status_z(&name_status_raw)?;
        let (files, raw_paths, model_files) = merge_diff_entries(numstat, name_status);

        let mut added = 0u64;
        let mut deleted = 0u64;
        let mut paths = Vec::with_capacity(files.len());
        for f in &files {
            paths.push(f.path.clone());
            added = added.saturating_add(f.added.unwrap_or(0));
            deleted = deleted.saturating_add(f.deleted.unwrap_or(0));
        }

        let (patch, truncated) = if max_bytes == 0 {
            (None, false)
        } else {
            let (patch_bytes, is_truncated) = self.runner.run_capped(
                "diff-tree -p",
                &[
                    "diff-tree",
                    "-r",
                    "-p",
                    "-M",
                    "--no-ext-diff",
                    "--no-textconv",
                    base_tree,
                    head_tree,
                ],
                max_bytes,
                Some(&head_oid),
            )?;
            (
                Some(truncate_utf8_lossy(&patch_bytes, max_bytes)),
                is_truncated,
            )
        };

        let comparison = model::Comparison {
            parent: base_oid.clone(),
            paths,
            added,
            deleted,
            patch,
            truncated,
            raw_paths,
            files: model_files,
            is_root,
            identical_trees: Some(false),
            availability: model::ComparisonAvailability::Available,
        };

        Ok(DetailedComparison {
            comparison,
            base_oid,
            head_oid,
            base_label,
            head_label,
            identical_trees: false,
            files,
        })
    }
}

fn short_oid(oid: &str) -> String {
    oid.chars().take(7).collect()
}
