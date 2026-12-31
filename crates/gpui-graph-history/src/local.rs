//! Read-only local Git repository reader, comparison engine, incremental path
//! indexes, and ref-diffing refresh support (§8, Tests G & H).

mod compare;
mod error;
mod git;
mod index;
mod parse;
mod refresh;

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::model;

pub use compare::{DetailedComparison, FileChangeKind, FileDiffEntry, FilePatch};
pub use error::LocalError;
pub use git::ObjectFormat;
pub use index::{IndexCoverage, PathIndex, TextIndex};
pub use refresh::{RefDiff, RefUpdate, RefreshResult};

use error::classify_git_failure;
use git::{GitRunner, raw_bytes_to_os_string, validate_oid, validate_raw_path, validate_ref};
use parse::{
    COMMIT_FORMAT, FOR_EACH_REF_FORMAT, parse_commits_bytes, parse_dag_parents, parse_for_each_ref,
    read_commit_stream,
};

/// Current HEAD state of a local repository or linked worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    Attached { ref_name: String, oid: String },
    Detached { oid: String },
    Unborn { ref_name: Option<String> },
}

impl HeadState {
    pub fn oid(&self) -> Option<&str> {
        match self {
            Self::Attached { oid, .. } | Self::Detached { oid } => Some(oid.as_str()),
            Self::Unborn { .. } => None,
        }
    }

    pub fn is_detached(&self) -> bool {
        matches!(self, Self::Detached { .. })
    }

    pub fn display_ref(&self) -> String {
        match self {
            Self::Attached { ref_name, .. } => ref_name.clone(),
            Self::Detached { .. } => "HEAD".to_string(),
            Self::Unborn {
                ref_name: Some(name),
            } => name.clone(),
            Self::Unborn { ref_name: None } => "HEAD".to_string(),
        }
    }
}

/// Classification of a Git ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
    Other,
}

/// Local Git ref with annotated-tag peeling metadata (§7, §8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRef {
    pub name: String,
    pub short_name: String,
    pub kind: RefKind,
    /// Commit OID that this ref targets (peeled commit OID for annotated tags).
    pub target: String,
    /// Raw ref object OID (tag object OID for annotated tags).
    pub object_oid: String,
    pub is_annotated_tag: bool,
    pub is_head: bool,
    pub symref: Option<String>,
}

impl LocalRef {
    pub fn to_model_ref(&self) -> model::Ref {
        let model_kind = if self.is_annotated_tag {
            model::RefKind::AnnotatedTag
        } else {
            match self.kind {
                RefKind::LocalBranch => model::RefKind::Branch,
                RefKind::RemoteBranch => model::RefKind::RemoteBranch,
                RefKind::Tag => model::RefKind::Tag,
                RefKind::Other => model::RefKind::Other,
            }
        };
        model::Ref {
            name: self.name.clone(),
            target: self.target.clone(),
            kind: model_kind,
            tag_object: if self.is_annotated_tag {
                Some(self.object_oid.clone())
            } else {
                None
            },
            generation: 1,
            is_head: self.is_head,
        }
    }

    pub fn into_model_ref(self) -> model::Ref {
        let model_kind = if self.is_annotated_tag {
            model::RefKind::AnnotatedTag
        } else {
            match self.kind {
                RefKind::LocalBranch => model::RefKind::Branch,
                RefKind::RemoteBranch => model::RefKind::RemoteBranch,
                RefKind::Tag => model::RefKind::Tag,
                RefKind::Other => model::RefKind::Other,
            }
        };
        model::Ref {
            name: self.name,
            target: self.target,
            kind: model_kind,
            tag_object: if self.is_annotated_tag {
                Some(self.object_oid)
            } else {
                None
            },
            generation: 1,
            is_head: self.is_head,
        }
    }
}

/// Boundary & optimization metadata recorded before interpreting DAG parity (§8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoBoundaries {
    pub object_format: ObjectFormat,
    pub is_shallow: bool,
    pub shallow_roots: Vec<String>,
    pub is_partial_clone: bool,
    pub replace_refs: Vec<LocalRef>,
    pub has_commit_graph: bool,
}

/// Options controlling windowed or streaming commit reads (§8.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkOptions {
    pub limit: Option<usize>,
    pub skip: usize,
    pub first_parent_only: bool,
    /// Literal UTF-8 path filter. Preserves each commit's true baseline `parents`
    /// without rewriting ancestry (§3.4, §8.1).
    pub path_filter: Option<String>,
    /// Lossless raw-byte path filter for non-UTF-8 paths (§8.3). Takes precedence
    /// over `path_filter` when both are set.
    pub raw_path_filter: Option<model::RawPath>,
}

impl WalkOptions {
    pub(crate) fn effective_path_bytes(&self) -> Option<&[u8]> {
        if let Some(raw) = &self.raw_path_filter {
            Some(raw.as_bytes())
        } else {
            self.path_filter.as_deref().map(str::as_bytes)
        }
    }
}

/// Rich snapshot carrying both the shared `model::Snapshot` and local metadata.
#[derive(Debug, Clone)]
pub struct LocalSnapshot {
    pub snapshot: model::Snapshot,
    pub head_state: HeadState,
    pub local_refs: Vec<LocalRef>,
    pub has_more: bool,
    pub shallow_roots: Vec<String>,
    pub first_parent_only: bool,
    pub filtered_path: Option<String>,
}

/// Windowed slice of commits in topological oldest-first order.
#[derive(Debug, Clone)]
pub struct CommitWindow {
    pub tip_oid: String,
    pub commits: Vec<model::Commit>,
    pub has_more: bool,
    pub shallow_roots: Vec<String>,
}

/// One incremental batch yielded by `Repository::stream_commits`.
#[derive(Debug, Clone)]
pub struct CommitBatch {
    pub commits: Vec<model::Commit>,
    pub loaded_so_far: usize,
    pub done: bool,
}

/// Completion summary for `Repository::stream_commits`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSummary {
    pub tip_oid: String,
    pub total_loaded: usize,
    pub canceled: bool,
}

/// Compact commit node used by `DagIndex`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagNode {
    pub oid: String,
    pub parents: Vec<String>,
}

/// Full reachable DAG and reverse child links for scale and parity verification (§8, H).
#[derive(Debug, Clone)]
pub struct DagIndex {
    pub tip_oid: String,
    pub nodes: Vec<DagNode>,
    pub first_parent_oids: Vec<String>,
    pub children: HashMap<String, Vec<String>>,
    pub boundaries: RepoBoundaries,
}

/// Thread-safe, strictly read-only handle to a local Git repository or worktree.
#[derive(Debug, Clone)]
pub struct Repository {
    pub(crate) id: String,
    pub(crate) repository_name: String,
    worktree_root: Option<PathBuf>,
    git_dir: PathBuf,
    common_dir: PathBuf,
    is_bare: bool,
    pub(crate) is_shallow: bool,
    pub(crate) object_format: ObjectFormat,
    pub(crate) runner: GitRunner,
}

impl Repository {
    /// Open a local working tree (root or subdirectory), linked worktree, or bare repository.
    pub fn open(path: &Path) -> Result<Self, LocalError> {
        Self::open_with_git(path, "git")
    }

    /// Open a repository using an explicit Git executable path.
    pub fn open_with_git(path: &Path, git_program: impl Into<PathBuf>) -> Result<Self, LocalError> {
        let program = git_program.into();
        let probe_runner = GitRunner::new(program.clone(), None, false);

        if !path.exists() {
            // Check git availability first so missing-git reports GitNotFound cleanly.
            probe_runner.run("--version", &["--version"], None)?;
            return Err(LocalError::NotARepository {
                path: path.to_path_buf(),
                detail: "path does not exist".to_string(),
            });
        }

        let probe_dir = if path.is_file() {
            path.parent().unwrap_or(path)
        } else {
            path
        };

        let raw = probe_runner.run_in_dir(
            probe_dir,
            "rev-parse",
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
                "--is-bare-repository",
                "--is-shallow-repository",
                "--show-object-format",
            ],
            Some(&path.display().to_string()),
        )?;

        let lines: Vec<&str> = std::str::from_utf8(&raw)
            .map_err(|e| LocalError::ParseError {
                operation: "rev-parse".to_string(),
                detail: e.to_string(),
            })?
            .lines()
            .collect();

        if lines.len() < 5 {
            return Err(LocalError::ParseError {
                operation: "rev-parse".to_string(),
                detail: format!("expected 5 metadata lines, got {}", lines.len()),
            });
        }

        let git_dir = canonicalize_or_keep(Path::new(lines[0]));
        let common_dir = canonicalize_or_keep(Path::new(lines[1]));
        let is_bare = lines[2].trim() == "true";
        let is_shallow = lines[3].trim() == "true";
        let object_format = ObjectFormat::from_git_name(lines[4]);

        let worktree_root = if is_bare {
            None
        } else {
            let top = probe_runner.run_in_dir(
                probe_dir,
                "rev-parse --show-toplevel",
                &["rev-parse", "--path-format=absolute", "--show-toplevel"],
                Some(&path.display().to_string()),
            )?;
            let top_str = String::from_utf8_lossy(&top).trim().to_string();
            if top_str.is_empty() {
                None
            } else {
                Some(canonicalize_or_keep(Path::new(&top_str)))
            }
        };

        let repository_name = derive_repo_name(worktree_root.as_deref(), &common_dir, &git_dir);
        // Unique per local worktree (main worktree has `<repo>/.git`, linked worktrees have
        // `<repo>/.git/worktrees/<name>`).
        let id = format!("local:{}", git_dir.display());
        let runner = GitRunner::new(program, Some(git_dir.clone()), is_shallow);

        Ok(Self {
            id,
            repository_name,
            worktree_root,
            git_dir,
            common_dir,
            is_bare,
            is_shallow,
            object_format,
            runner,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn repository_name(&self) -> &str {
        &self.repository_name
    }

    pub fn worktree_root(&self) -> Option<&Path> {
        self.worktree_root.as_deref()
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    pub fn is_linked_worktree(&self) -> bool {
        self.git_dir != self.common_dir
    }

    pub fn is_bare(&self) -> bool {
        self.is_bare
    }

    pub fn is_shallow(&self) -> bool {
        self.is_shallow
    }

    pub fn object_format(&self) -> ObjectFormat {
        self.object_format
    }

    pub fn has_commit_graph(&self) -> bool {
        let info_dir = self.common_dir.join("objects").join("info");
        info_dir.join("commit-graph").is_file()
            || info_dir
                .join("commit-graphs")
                .join("commit-graph-chain")
                .is_file()
    }

    /// Inspect HEAD without mutating repository state.
    pub fn head_state(&self) -> Result<HeadState, LocalError> {
        let sym_out = self
            .runner
            .command(None, &["symbolic-ref", "-q", "HEAD"])
            .output()
            .map_err(|e| self.runner.map_spawn_error("symbolic-ref", e))?;

        let attached_ref = if sym_out.status.success() {
            let s = String::from_utf8_lossy(&sym_out.stdout).trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        };

        let rev_out = self
            .runner
            .command(
                None,
                &["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"],
            )
            .output()
            .map_err(|e| self.runner.map_spawn_error("rev-parse HEAD", e))?;

        if rev_out.status.success() {
            let oid = String::from_utf8_lossy(&rev_out.stdout).trim().to_string();
            return Ok(match attached_ref {
                Some(ref_name) => HeadState::Attached { ref_name, oid },
                None => HeadState::Detached { oid },
            });
        }

        // Unborn HEAD (empty repository with no commits yet).
        Ok(HeadState::Unborn {
            ref_name: attached_ref,
        })
    }

    /// List local branches, locally known remote-tracking branches, and tags.
    /// Annotated tags are peeled to their commit OID while retaining tag identity.
    pub fn refs(&self) -> Result<Vec<LocalRef>, LocalError> {
        let raw = self.runner.run(
            "for-each-ref",
            &[
                "for-each-ref",
                "--sort=refname",
                &format!("--format={FOR_EACH_REF_FORMAT}"),
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
            None,
        )?;
        parse_for_each_ref(&raw)
    }

    /// Resolve a branch, tag, `HEAD`, or OID to an immutable full commit OID
    /// without altering the checkout (§8.1).
    pub fn resolve_commit(&self, reference: &str) -> Result<String, LocalError> {
        validate_ref(reference)?;
        let peeled = format!("{reference}^{{commit}}");
        let raw = self.runner.run(
            "rev-parse",
            &["rev-parse", "--verify", "--end-of-options", &peeled],
            Some(reference),
        )?;
        let oid = String::from_utf8_lossy(&raw).trim().to_string();
        if oid.is_empty() {
            return Err(LocalError::MissingRef {
                reference: reference.to_string(),
            });
        }
        Ok(oid)
    }

    /// Record repository boundaries (shallow roots, partial clone, replacement refs,
    /// commit-graph availability) before interpreting DAG parity (§8).
    pub fn boundaries(&self) -> Result<RepoBoundaries, LocalError> {
        let shallow_roots = self.read_shallow_roots();
        let is_shallow = self.is_shallow || !shallow_roots.is_empty();

        let replace_raw = self.runner.run(
            "for-each-ref replace",
            &[
                "for-each-ref",
                "--sort=refname",
                &format!("--format={FOR_EACH_REF_FORMAT}"),
                "refs/replace",
            ],
            None,
        )?;
        let replace_refs = parse_for_each_ref(&replace_raw)?;

        let partial_out = self
            .runner
            .command(None, &["config", "--get-regexp", r"^remote\..*\.promisor$"])
            .output()
            .map_err(|e| self.runner.map_spawn_error("config promisor", e))?;
        let is_partial_clone = partial_out.status.success() && !partial_out.stdout.is_empty();

        Ok(RepoBoundaries {
            object_format: self.object_format,
            is_shallow,
            shallow_roots,
            is_partial_clone,
            replace_refs,
            has_commit_graph: self.has_commit_graph(),
        })
    }

    /// Produce a `model::Snapshot` for `reference` (`None` = `HEAD`), with commits
    /// ordered topologically oldest-first (TEAM.md contract).
    pub fn snapshot(
        &self,
        reference: Option<&str>,
        limit: Option<usize>,
    ) -> Result<model::Snapshot, LocalError> {
        let opts = WalkOptions {
            limit,
            ..Default::default()
        };
        Ok(self.snapshot_with_options(reference, &opts)?.snapshot)
    }

    /// Produce a rich `LocalSnapshot` with head state, annotated-tag metadata,
    /// shallow boundaries, and pagination state.
    pub fn snapshot_with_options(
        &self,
        reference: Option<&str>,
        options: &WalkOptions,
    ) -> Result<LocalSnapshot, LocalError> {
        let head_state = self.head_state()?;
        let (selected_ref, tip_oid) =
            self.resolve_selected_tip_with_head(reference, &head_state)?;
        let local_refs = self.refs()?;
        let model_refs: Vec<model::Ref> = local_refs.iter().map(LocalRef::to_model_ref).collect();
        let window = self.read_commits_window(&tip_oid, options)?;

        let boundary_parents = model::collect_boundary_parents(&window.commits);
        let source_meta = self.build_source_meta(&selected_ref, head_state.is_detached(), 1);
        let snapshot = model::Snapshot {
            id: self.id.clone(),
            repository: self.repository_name.clone(),
            title: self.repository_name.clone(),
            tip: tip_oid,
            selected_ref,
            refs: model_refs,
            commits: window.commits,
            evidence: Vec::new(),
            links: Vec::new(),
            generation: 1,
            source: source_meta,
            boundary_parents,
            ..Default::default()
        }
        .with_index();

        Ok(LocalSnapshot {
            snapshot,
            head_state,
            local_refs,
            has_more: window.has_more,
            shallow_roots: window.shallow_roots,
            first_parent_only: options.first_parent_only,
            filtered_path: options.path_filter.clone(),
        })
    }

    /// Read a single commit object by full or unambiguous OID.
    pub fn read_commit(&self, oid: &str) -> Result<model::Commit, LocalError> {
        validate_oid(oid, self.object_format)?;
        let resolved = self.resolve_commit(oid)?;
        let raw = self.runner.run(
            "rev-list single commit",
            &[
                "rev-list",
                "--no-walk=unsorted",
                "--no-commit-header",
                &format!("--format={COMMIT_FORMAT}"),
                "--end-of-options",
                &resolved,
            ],
            Some(&resolved),
        )?;
        let mut commits = parse_commits_bytes(&raw)?;
        let mut commit = commits.pop().ok_or_else(|| LocalError::UnavailableObject {
            oid: resolved,
            detail: "commit object produced no output".to_string(),
        })?;
        if self.is_shallow && commit.parents.is_empty() {
            let shallow_roots = self.read_shallow_roots();
            if shallow_roots.iter().any(|r| r == &commit.oid) {
                let raw_parents = self.read_raw_commit_parents(&commit.oid)?;
                if !raw_parents.is_empty() {
                    commit.parents = raw_parents;
                }
            }
        }
        Ok(commit)
    }

    /// Read a bounded or full window of commits reachable from `tip_oid` in
    /// topological oldest-first order, preserving true baseline parent order.
    pub fn read_commits_window(
        &self,
        tip_oid: &str,
        options: &WalkOptions,
    ) -> Result<CommitWindow, LocalError> {
        validate_oid(tip_oid, self.object_format)?;
        let path_bytes = options.effective_path_bytes();
        if let Some(p) = path_bytes {
            validate_raw_path(p)?;
        }

        let resolved = self.resolve_commit(tip_oid)?;
        // Request one extra commit when `limit` is set so we know `has_more` accurately.
        let fetch_limit = options.limit.map(|l| l.saturating_add(1));

        let mut args: Vec<OsString> = vec![
            OsString::from("rev-list"),
            OsString::from("--topo-order"),
            OsString::from("--no-commit-header"),
            OsString::from(format!("--format={COMMIT_FORMAT}")),
        ];
        if options.first_parent_only {
            args.push(OsString::from("--first-parent"));
        }
        if options.skip > 0 {
            args.push(OsString::from(format!("--skip={}", options.skip)));
        }
        if let Some(n) = fetch_limit {
            args.push(OsString::from(format!("--max-count={n}")));
        }
        if path_bytes.is_some() {
            // Inspect merge parents separately without rewriting `%P` parent list.
            args.push(OsString::from("-m"));
            args.push(OsString::from("--full-history"));
        }
        args.push(OsString::from(&resolved));
        if let Some(p) = path_bytes {
            args.push(OsString::from("--"));
            args.push(raw_bytes_to_os_string(p));
        }

        let raw = self.runner.run_os("rev-list", &args, Some(&resolved))?;
        let mut commits = parse_commits_bytes(&raw)?;

        // With `-m`, rev-list can emit a merge commit once per matching parent;
        // deduplicate while preserving newest-first topo order before reversing.
        if path_bytes.is_some() {
            let mut seen = HashSet::with_capacity(commits.len());
            commits.retain(|c| seen.insert(c.oid.clone()));
        }

        let has_more = match options.limit {
            Some(limit) if commits.len() > limit => {
                commits.truncate(limit);
                true
            }
            _ => false,
        };

        let shallow_roots = self.read_shallow_roots();
        if self.is_shallow && !shallow_roots.is_empty() {
            self.restore_shallow_commit_parents(&mut commits, &shallow_roots)?;
        }

        // Reverse from Git's newest-first `--topo-order` to oldest-first topological order.
        commits.reverse();

        Ok(CommitWindow {
            tip_oid: resolved,
            commits,
            has_more,
            shallow_roots,
        })
    }

    /// Stream commits incrementally off the UI thread in batches of `batch_size`,
    /// stopping immediately when `cancel` is set or `on_batch` returns `false` (§8.1).
    pub fn stream_commits<F>(
        &self,
        tip_oid: &str,
        options: &WalkOptions,
        batch_size: usize,
        cancel: &AtomicBool,
        mut on_batch: F,
    ) -> Result<StreamSummary, LocalError>
    where
        F: FnMut(CommitBatch) -> bool,
    {
        validate_oid(tip_oid, self.object_format)?;
        let path_bytes = options.effective_path_bytes();
        if let Some(p) = path_bytes {
            validate_raw_path(p)?;
        }
        let resolved = self.resolve_commit(tip_oid)?;

        let mut args: Vec<OsString> = vec![
            OsString::from("rev-list"),
            OsString::from("--topo-order"),
            OsString::from("--no-commit-header"),
            OsString::from(format!("--format={COMMIT_FORMAT}")),
        ];
        if options.first_parent_only {
            args.push(OsString::from("--first-parent"));
        }
        if options.skip > 0 {
            args.push(OsString::from(format!("--skip={}", options.skip)));
        }
        if let Some(n) = options.limit {
            args.push(OsString::from(format!("--max-count={n}")));
        }
        if path_bytes.is_some() {
            args.push(OsString::from("-m"));
            args.push(OsString::from("--full-history"));
        }
        args.push(OsString::from(&resolved));
        if let Some(p) = path_bytes {
            args.push(OsString::from("--"));
            args.push(raw_bytes_to_os_string(p));
        }

        let mut child = self.runner.spawn_stream_os("rev-list stream", &args)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LocalError::CommandFailed {
                operation: "rev-list stream".to_string(),
                exit_code: None,
                stderr: "missing stdout pipe".to_string(),
            })?;
        let mut stderr_pipe = child.stderr.take();

        let shallow_roots = if self.is_shallow {
            self.read_shallow_roots()
        } else {
            Vec::new()
        };
        let shallow_set: HashSet<String> = shallow_roots.iter().cloned().collect();
        let dedup_needed = path_bytes.is_some();
        let mut seen = HashSet::new();
        let mut unique_loaded = 0usize;

        let reader = BufReader::new(stdout);
        let (_raw_loaded, canceled) =
            read_commit_stream(reader, batch_size, cancel, |mut batch| {
                if dedup_needed {
                    batch.commits.retain(|c| seen.insert(c.oid.clone()));
                }
                if self.is_shallow && !shallow_set.is_empty() {
                    for c in &mut batch.commits {
                        if c.parents.is_empty()
                            && shallow_set.contains(&c.oid)
                            && let Ok(raw_parents) = self.read_raw_commit_parents(&c.oid)
                            && !raw_parents.is_empty()
                        {
                            c.parents = raw_parents;
                        }
                    }
                }
                if batch.commits.is_empty() && !batch.done {
                    return true;
                }
                unique_loaded += batch.commits.len();
                batch.loaded_so_far = unique_loaded;
                if batch.commits.is_empty() {
                    return true;
                }
                on_batch(batch)
            })?;

        if canceled {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(StreamSummary {
                tip_oid: resolved,
                total_loaded: unique_loaded,
                canceled: true,
            });
        }

        let mut stderr_bytes = Vec::new();
        if let Some(mut pipe) = stderr_pipe.take() {
            let _ = pipe.read_to_end(&mut stderr_bytes);
        }
        let status = child
            .wait()
            .map_err(|e| self.runner.map_spawn_error("rev-list stream", e))?;
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            return Err(classify_git_failure(
                "rev-list stream",
                status.code(),
                &stderr,
                Some(&resolved),
                self.is_shallow,
            ));
        }

        Ok(StreamSummary {
            tip_oid: resolved,
            total_loaded: unique_loaded,
            canceled: false,
        })
    }

    /// Read the full reachable commit DAG (ordered parent lists, first-parent walk,
    /// reverse child links, and repository boundaries) for scale and parity checks (§8, H).
    pub fn read_dag(&self, tip_ref_or_oid: &str) -> Result<DagIndex, LocalError> {
        let tip_oid = self.resolve_commit(tip_ref_or_oid)?;
        let boundaries = self.boundaries()?;
        let raw = self.runner.run(
            "rev-list --parents",
            &["rev-list", "--parents", "--end-of-options", &tip_oid],
            Some(&tip_oid),
        )?;
        let (nodes, first_parent_oids, children) = parse_dag_parents(&raw, &tip_oid)?;
        Ok(DagIndex {
            tip_oid,
            nodes,
            first_parent_oids,
            children,
            boundaries,
        })
    }

    pub(crate) fn build_source_meta(
        &self,
        selected_ref: &str,
        detached_head: bool,
        generation: u64,
    ) -> model::SourceMeta {
        let oid_format = match self.object_format {
            ObjectFormat::Sha1 => model::ObjectFormat::Sha1,
            ObjectFormat::Sha256 => model::ObjectFormat::Sha256,
        };
        model::SourceMeta {
            workspace: self
                .worktree_root
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| self.git_dir.display().to_string()),
            kind: model::SourceKind::Local,
            source_id: self.id.clone(),
            repository: self.repository_name.clone(),
            worktree_id: if self.is_linked_worktree() {
                Some(self.git_dir.display().to_string())
            } else {
                None
            },
            remote_url: None,
            selected_ref: selected_ref.to_string(),
            detached_head,
            oid_format,
            visibility: model::VisibilityScope::Local,
            generation,
            coverage: if self.is_shallow {
                "shallow local clone".to_string()
            } else {
                "local repository".to_string()
            },
            is_shallow: self.is_shallow,
            is_partial: false,
        }
    }

    pub(crate) fn resolve_selected_tip(
        &self,
        reference: Option<&str>,
    ) -> Result<(String, String), LocalError> {
        let head = self.head_state()?;
        self.resolve_selected_tip_with_head(reference, &head)
    }

    fn resolve_selected_tip_with_head(
        &self,
        reference: Option<&str>,
        head: &HeadState,
    ) -> Result<(String, String), LocalError> {
        match reference {
            Some(r) => {
                let oid = self.resolve_commit(r)?;
                Ok((r.to_string(), oid))
            }
            None => match head {
                HeadState::Attached { ref_name, oid } => Ok((ref_name.clone(), oid.clone())),
                HeadState::Detached { oid } => Ok(("HEAD".to_string(), oid.clone())),
                HeadState::Unborn { .. } => Err(LocalError::EmptyRepository {
                    path: self
                        .worktree_root
                        .clone()
                        .unwrap_or_else(|| self.git_dir.clone()),
                }),
            },
        }
    }

    pub(crate) fn read_shallow_roots(&self) -> Vec<String> {
        let candidates = [
            self.git_dir.join("shallow"),
            self.common_dir.join("shallow"),
        ];
        for path in candidates {
            if let Ok(content) = fs::read_to_string(&path) {
                let mut roots: Vec<String> = content
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(ToString::to_string)
                    .collect();
                roots.sort();
                roots.dedup();
                if !roots.is_empty() {
                    return roots;
                }
            }
        }
        Vec::new()
    }

    /// Read raw `parent <oid>` headers directly from a commit object (bypassing
    /// shallow grafts) so shallow boundary commits retain their true parent OIDs (§3.3, §8).
    pub(crate) fn read_raw_commit_parents(&self, oid: &str) -> Result<Vec<String>, LocalError> {
        let raw = self.runner.run(
            "cat-file commit",
            &["cat-file", "commit", "--end-of-options", oid],
            Some(oid),
        )?;
        let text = String::from_utf8_lossy(&raw);
        let mut parents = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                break;
            }
            if let Some(rest) = line.strip_prefix("parent ") {
                let p = rest.trim();
                if !p.is_empty() {
                    parents.push(p.to_string());
                }
            }
        }
        Ok(parents)
    }

    fn restore_shallow_commit_parents(
        &self,
        commits: &mut [model::Commit],
        shallow_roots: &[String],
    ) -> Result<(), LocalError> {
        let shallow_set: HashSet<&str> = shallow_roots.iter().map(String::as_str).collect();
        for commit in commits {
            if commit.parents.is_empty() && shallow_set.contains(commit.oid.as_str()) {
                let raw_parents = self.read_raw_commit_parents(&commit.oid)?;
                if !raw_parents.is_empty() {
                    commit.parents = raw_parents;
                }
            }
        }
        Ok(())
    }
}

fn canonicalize_or_keep(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn derive_repo_name(worktree: Option<&Path>, common_dir: &Path, git_dir: &Path) -> String {
    if let Some(wt) = worktree
        && let Some(name) = wt.file_name().and_then(|s| s.to_str())
    {
        return name.to_string();
    }
    let dir = if common_dir.file_name().and_then(|s| s.to_str()) == Some(".git") {
        common_dir.parent().unwrap_or(common_dir)
    } else {
        common_dir
    };
    dir.file_name()
        .and_then(|s| s.to_str())
        .or_else(|| git_dir.file_name().and_then(|s| s.to_str()))
        .unwrap_or("repository")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::git::{GitRunner, ISOLATED_GIT_ENV_VARS, validate_oid, validate_ref};
    use super::parse::{parse_name_status_z, parse_numstat_z, truncate_utf8_lossy};
    use super::{FileChangeKind, ObjectFormat};
    use std::ffi::OsStr;
    use std::path::PathBuf;

    #[test]
    fn git_runner_clears_inherited_repo_env_vars_and_disables_pagers_and_signatures() {
        let runner = GitRunner::new(
            PathBuf::from("git"),
            Some(PathBuf::from("/tmp/repo/.git")),
            false,
        );
        let cmd = runner.command(None, &["rev-parse", "HEAD"]);

        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        for key in ISOLATED_GIT_ENV_VARS {
            assert!(
                envs.iter()
                    .any(|(k, v)| *k == OsStr::new(key) && v.is_none()),
                "expected env_remove for `{key}`"
            );
        }
        assert!(
            envs.iter()
                .any(|(k, v)| *k == OsStr::new("GIT_NO_LAZY_FETCH") && *v == Some(OsStr::new("1")))
        );

        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert!(args.contains(&OsStr::new("--no-pager")));
        assert!(args.contains(&OsStr::new("--no-optional-locks")));
        assert!(args.contains(&OsStr::new("--literal-pathspecs")));
        assert!(args.contains(&OsStr::new("--no-replace-objects")));
        assert!(args.contains(&OsStr::new("log.showSignature=false")));
        assert!(args.contains(&OsStr::new("core.pager=cat")));
        assert!(args.contains(&OsStr::new("core.fsmonitor=false")));
    }

    #[test]
    fn validators_reject_flag_injection() {
        assert!(validate_ref("--exec=bad").is_err());
        assert!(validate_ref("main..other").is_err());
        assert!(validate_ref("refs/heads/main").is_ok());
        assert!(validate_oid("-n1", ObjectFormat::Sha1).is_err());
        assert!(validate_oid("deadbeef", ObjectFormat::Sha1).is_ok());
        assert!(validate_oid("xyz1234", ObjectFormat::Sha1).is_err());
    }

    #[test]
    fn numstat_and_name_status_parse_renames_and_binaries() {
        let numstat = b"1\t0\t\x00old name.rs\x00new name.rs\x00-\t-\tbin.dat\x00";
        let ns = b"R085\x00old name.rs\x00new name.rs\x00M\x00bin.dat\x00";

        let parsed_num = parse_numstat_z(numstat).expect("numstat");
        assert_eq!(parsed_num.len(), 2);
        assert_eq!(parsed_num[0].old_path.as_deref(), Some("old name.rs"));
        assert_eq!(parsed_num[0].path, "new name.rs");
        assert_eq!(parsed_num[0].added, Some(1));
        assert!(parsed_num[1].is_binary);

        let parsed_ns = parse_name_status_z(ns).expect("name-status");
        assert_eq!(parsed_ns.len(), 2);
        assert_eq!(
            parsed_ns[0].status,
            FileChangeKind::Renamed {
                from: "old name.rs".to_string(),
                similarity: 85
            }
        );
        assert_eq!(parsed_ns[1].status, FileChangeKind::Modified);
    }

    #[test]
    fn utf8_truncation_handles_multibyte_boundaries() {
        let text = "hello 🚀 world";
        let bytes = text.as_bytes();
        // Cut right inside the 4-byte rocket emoji (bytes 6..10)
        let truncated = truncate_utf8_lossy(bytes, 8);
        assert!(truncated.len() <= 8);
        assert!(truncated.starts_with("hello "));
    }
}
