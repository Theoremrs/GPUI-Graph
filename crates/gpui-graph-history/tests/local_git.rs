//! Integration tests for local Git read path (§8, Test G, and Test H synthetic stress).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::TempDir;

use gpui_graph_history::local::{
    FileChangeKind, HeadState, LocalError, ObjectFormat, RefKind, Repository, TextIndex,
    WalkOptions,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Ada Lovelace")
        .env("GIT_AUTHOR_EMAIL", "ada@example.test")
        .env("GIT_COMMITTER_NAME", "Ada Lovelace")
        .env("GIT_COMMITTER_EMAIL", "ada@example.test");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    let out = cmd.output().expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_file(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write file");
}

/// Snapshot directory contents (paths -> bytes) for read-only invariance checks.
fn capture_tree_state(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut state = BTreeMap::new();
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("read_dir")
            .map(|e| e.expect("dir entry"))
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let ft = entry.file_type().expect("file_type");
            if ft.is_dir() {
                walk(base, &path, out);
            } else if ft.is_file() {
                let rel = path.strip_prefix(base).expect("strip_prefix").to_path_buf();
                out.insert(rel, fs::read(&path).expect("read file"));
            }
        }
    }
    walk(root, root, &mut state);
    state
}

fn init_base_repo() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let repo_dir = tmp.path().join("demo-repo");
    fs::create_dir_all(&repo_dir).expect("mkdir");
    git(&repo_dir, &["init", "-b", "main"]);
    git(&repo_dir, &["config", "user.name", "Ada Lovelace"]);
    git(&repo_dir, &["config", "user.email", "ada@example.test"]);
    (tmp, repo_dir)
}

#[test]
fn empty_repo_missing_git_and_non_repo_return_specific_recovery_errors() {
    // 1. Not a git repository
    let plain = TempDir::new().expect("tempdir");
    let err = Repository::open(plain.path()).expect_err("non-repo should fail");
    assert!(
        matches!(err, LocalError::NotARepository { .. }),
        "expected NotARepository, got {err:?}"
    );
    assert!(!err.recovery_message().is_empty());

    // 2. Missing git installation
    let err = Repository::open_with_git(plain.path(), "/nonexistent/definitely-no-git-binary")
        .expect_err("missing git should fail");
    assert!(
        matches!(err, LocalError::GitNotFound { .. }),
        "expected GitNotFound, got {err:?}"
    );
    assert!(
        err.recovery_message().to_lowercase().contains("git"),
        "recovery message should mention Git: {}",
        err.recovery_message()
    );

    // 3. Empty initialized repository (unborn HEAD)
    let (_tmp, repo_dir) = init_base_repo();
    let repo = Repository::open(&repo_dir).expect("empty repo opens metadata");
    assert!(matches!(
        repo.head_state().expect("head_state"),
        HeadState::Unborn { .. }
    ));
    let snap_err = repo
        .snapshot(None, None)
        .expect_err("empty repo snapshot should error");
    assert!(
        matches!(snap_err, LocalError::EmptyRepository { .. }),
        "expected EmptyRepository, got {snap_err:?}"
    );
    assert!(!snap_err.recovery_message().is_empty());
}

#[test]
fn full_realistic_repo_covers_test_g_features_and_is_strictly_read_only() {
    let (tmp, repo_dir) = init_base_repo();

    // 1. Root commit
    write_file(&repo_dir.join("README.md"), b"# Demo\nline 2\nline 3\n");
    write_file(
        &repo_dir.join("src/old name.rs"),
        b"pub fn alpha() -> u32 {\n    1\n}\n",
    );
    git(&repo_dir, &["add", "."]);
    git(
        &repo_dir,
        &[
            "commit",
            "-m",
            "Root commit\n\nBody line one\nBody line two",
        ],
    );
    let root_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    // 2. Binary file + rename + spaces in filename
    write_file(
        &repo_dir.join("assets/logo.bin"),
        &[0x00, 0x01, 0x89, 0x50, 0x4E, 0x47, 0xFF, 0x00, 0xDE, 0xAD],
    );
    fs::rename(
        repo_dir.join("src/old name.rs"),
        repo_dir.join("src/new name.rs"),
    )
    .expect("rename");
    write_file(
        &repo_dir.join("src/new name.rs"),
        b"pub fn alpha() -> u32 {\n    1\n}\npub fn beta() -> u32 {\n    2\n}\n",
    );
    git(&repo_dir, &["add", "-A"]);
    git(
        &repo_dir,
        &["commit", "-m", "Rename file and add binary asset"],
    );
    let bin_rename_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    // 3. Annotated tag and lightweight tag
    git(
        &repo_dir,
        &["tag", "-a", "v1.0.0", "-m", "Release v1.0.0 annotated"],
    );
    let annotated_tag_obj = git(&repo_dir, &["rev-parse", "refs/tags/v1.0.0"]);
    assert_ne!(annotated_tag_obj, bin_rename_oid);
    git(&repo_dir, &["tag", "light-v1", &root_oid]);

    // 4. Empty commit (identical trees)
    git(
        &repo_dir,
        &["commit", "--allow-empty", "-m", "Identical tree marker"],
    );
    let empty_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    // 5. Three-parent octopus merge (branch A, branch B, main)
    git(&repo_dir, &["checkout", "-b", "branch-a", &bin_rename_oid]);
    write_file(&repo_dir.join("a.txt"), b"from branch a\n");
    git(&repo_dir, &["add", "a.txt"]);
    git(&repo_dir, &["commit", "-m", "Commit on branch A"]);
    let branch_a_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    git(&repo_dir, &["checkout", "-b", "branch-b", &bin_rename_oid]);
    write_file(&repo_dir.join("b.txt"), b"from branch b\n");
    git(&repo_dir, &["add", "b.txt"]);
    git(&repo_dir, &["commit", "-m", "Commit on branch B"]);
    let branch_b_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    git(&repo_dir, &["checkout", "main"]);
    write_file(&repo_dir.join("main.txt"), b"from main\n");
    git(&repo_dir, &["add", "main.txt"]);
    git(
        &repo_dir,
        &["commit", "-m", "Commit on main before octopus"],
    );
    let main_pre_merge = git(&repo_dir, &["rev-parse", "HEAD"]);

    git(
        &repo_dir,
        &[
            "merge",
            "-m",
            "Three-parent octopus merge",
            "branch-a",
            "branch-b",
        ],
    );
    let octopus_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    // 6. Large diff commit (~400 KB)
    let mut big_content = String::new();
    for i in 0..8_000 {
        big_content.push_str(&format!(
            "line_{i:05}_abcdefghijklmnopqrstuvwxyz_0123456789\n"
        ));
    }
    write_file(&repo_dir.join("large.txt"), big_content.as_bytes());
    git(&repo_dir, &["add", "large.txt"]);
    git(
        &repo_dir,
        &["commit", "-m", "Add large file for truncation test"],
    );
    let large_oid = git(&repo_dir, &["rev-parse", "HEAD"]);

    // 7. Create a fake remote-tracking ref and a temporary disappearing ref
    git(
        &repo_dir,
        &["update-ref", "refs/remotes/origin/main", &octopus_oid],
    );
    git(&repo_dir, &["branch", "ephemeral", &branch_a_oid]);

    // 8. Linked worktree pointing at a separate checkout + subdirectory open
    let wt_dir = tmp.path().join("linked-wt");
    git(
        &repo_dir,
        &[
            "worktree",
            "add",
            "--detach",
            wt_dir.to_str().unwrap(),
            &branch_a_oid,
        ],
    );

    // 9. Create dirty working tree + staged file BEFORE adding hostile config,
    //    then install hostile repo config (external diff, textconv, fsmonitor, pager,
    //    log.showSignature + gpg.program) to prove our library NEVER executes repo code
    //    and NEVER mutates working tree / index / refs.
    write_file(&repo_dir.join(".gitattributes"), b"*.txt diff=evil\n");
    write_file(&repo_dir.join("untracked.tmp"), b"keep me untouched\n");
    write_file(&repo_dir.join("README.md"), b"DIRTY WORKING TREE EDIT\n");
    write_file(&repo_dir.join("staged.tmp"), b"staged content\n");
    git(&repo_dir, &["add", "staged.tmp"]);

    let sentinel_file = tmp.path().join("MUST_NOT_EXIST");
    let hostile_cmd = format!("touch {}", sentinel_file.display());
    git(&repo_dir, &["config", "diff.external", &hostile_cmd]);
    git(&repo_dir, &["config", "diff.evil.textconv", &hostile_cmd]);
    git(&repo_dir, &["config", "core.fsmonitor", &hostile_cmd]);
    git(&repo_dir, &["config", "core.pager", &hostile_cmd]);
    git(&repo_dir, &["config", "log.showSignature", "true"]);
    git(&repo_dir, &["config", "gpg.program", &hostile_cmd]);
    assert!(
        !sentinel_file.exists(),
        "test setup must not have triggered hostile config"
    );

    // Capture full filesystem state (including .git!) before ANY library calls
    let before_state = capture_tree_state(&repo_dir);

    // Open from a subdirectory of main repo AND from linked worktree
    let repo = Repository::open(&repo_dir.join("src")).expect("open from subdir");
    let wt_repo = Repository::open(&wt_dir).expect("open linked worktree");

    assert!(!repo.is_linked_worktree());
    assert!(wt_repo.is_linked_worktree());
    assert_eq!(repo.common_dir(), wt_repo.common_dir());
    assert_ne!(
        repo.id(),
        wt_repo.id(),
        "linked worktree must have distinct Snapshot.id"
    );
    assert_eq!(repo.object_format(), ObjectFormat::Sha1);

    // Detached HEAD in linked worktree
    assert_eq!(
        wt_repo.head_state().expect("wt head"),
        HeadState::Detached {
            oid: branch_a_oid.clone()
        }
    );
    let wt_snap = wt_repo.snapshot(None, None).expect("detached snapshot");
    assert_eq!(wt_snap.tip, branch_a_oid);
    assert_eq!(wt_snap.id, wt_repo.id());

    // Attached HEAD in main repo
    assert_eq!(
        repo.head_state().expect("main head"),
        HeadState::Attached {
            ref_name: "refs/heads/main".to_string(),
            oid: large_oid.clone()
        }
    );

    // Refs: local branches, remote-tracking branches, annotated + lightweight tags
    let refs = repo.refs().expect("refs");
    let tag_v1 = refs
        .iter()
        .find(|r| r.name == "refs/tags/v1.0.0")
        .expect("annotated tag present");
    assert!(tag_v1.is_annotated_tag);
    assert_eq!(tag_v1.object_oid, annotated_tag_obj);
    assert_eq!(
        tag_v1.target, bin_rename_oid,
        "annotated tag peels to commit"
    );
    assert_eq!(tag_v1.kind, RefKind::Tag);

    let light = refs
        .iter()
        .find(|r| r.name == "refs/tags/light-v1")
        .expect("lightweight tag present");
    assert!(!light.is_annotated_tag);
    assert_eq!(light.target, root_oid);

    assert!(
        refs.iter()
            .any(|r| r.name == "refs/remotes/origin/main" && r.kind == RefKind::RemoteBranch)
    );

    // Reading an annotated tag ref directly works and does not alter HEAD
    let tag_snap = repo
        .snapshot(Some("refs/tags/v1.0.0"), None)
        .expect("snapshot by annotated tag");
    assert_eq!(tag_snap.tip, bin_rename_oid);
    assert_eq!(tag_snap.commits.len(), 2);

    // Full snapshot from HEAD: topological oldest-first invariant
    let snap = repo.snapshot(None, None).expect("full snapshot");
    assert_eq!(snap.tip, large_oid);
    assert_eq!(snap.commits.len(), 8);
    let pos: HashMap<&str, usize> = snap
        .commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.as_str(), i))
        .collect();
    for c in &snap.commits {
        let ci = pos[c.oid.as_str()];
        for p in &c.parents {
            let pi = pos[p.as_str()];
            assert!(pi < ci, "parent {p} must precede child {}", c.oid);
        }
    }

    // Three-parent octopus merge preserves exact parent order and distinct per-parent diffs
    let octo = snap
        .commit(&octopus_oid)
        .expect("octopus commit in snapshot");
    assert_eq!(
        octo.parents,
        vec![
            main_pre_merge.clone(),
            branch_a_oid.clone(),
            branch_b_oid.clone()
        ]
    );
    let cmp_default = repo
        .compare(&octopus_oid, None, 64 * 1024)
        .expect("default merge compare");
    assert_eq!(cmp_default.parent, main_pre_merge);
    assert!(cmp_default.paths.contains(&"a.txt".to_string()));
    assert!(cmp_default.paths.contains(&"b.txt".to_string()));

    let cmp_p2 = repo
        .compare(&octopus_oid, Some(&branch_a_oid), 64 * 1024)
        .expect("parent 2 compare");
    assert_eq!(cmp_p2.parent, branch_a_oid);
    assert!(cmp_p2.paths.contains(&"main.txt".to_string()));
    assert!(cmp_p2.paths.contains(&"b.txt".to_string()));
    assert!(!cmp_p2.paths.contains(&"a.txt".to_string()));

    let cmp_p3 = repo
        .compare(&octopus_oid, Some(&branch_b_oid), 64 * 1024)
        .expect("parent 3 compare");
    assert_eq!(cmp_p3.parent, branch_b_oid);
    assert!(cmp_p3.paths.contains(&"main.txt".to_string()));
    assert!(cmp_p3.paths.contains(&"a.txt".to_string()));
    assert!(!cmp_p3.paths.contains(&"b.txt".to_string()));

    // Root commit comparison (empty tree)
    let root_cmp = repo
        .compare_detailed(&root_oid, None, 64 * 1024)
        .expect("root compare");
    assert_eq!(root_cmp.comparison.parent, "");
    assert_eq!(root_cmp.base_oid, "");
    assert!(!root_cmp.identical_trees);
    assert!(root_cmp.comparison.paths.contains(&"README.md".to_string()));
    assert!(
        root_cmp
            .comparison
            .paths
            .contains(&"src/old name.rs".to_string())
    );
    assert_eq!(root_cmp.comparison.added, 6);
    assert_eq!(root_cmp.comparison.deleted, 0);

    // Binary + Rename detection
    let bin_cmp = repo
        .compare_detailed(&bin_rename_oid, None, 64 * 1024)
        .expect("binary + rename compare");
    let bin_file = bin_cmp
        .files
        .iter()
        .find(|f| f.path == "assets/logo.bin")
        .expect("binary entry");
    assert!(bin_file.is_binary);
    assert_eq!(bin_file.added, None);
    assert_eq!(bin_file.deleted, None);

    let renamed = bin_cmp
        .files
        .iter()
        .find(|f| f.path == "src/new name.rs")
        .expect("renamed entry");
    assert!(!renamed.is_binary);
    assert!(
        matches!(&renamed.status, FileChangeKind::Renamed { from, .. } if from == "src/old name.rs"),
        "expected rename from src/old name.rs, got {:?}",
        renamed.status
    );
    assert_eq!(renamed.old_path.as_deref(), Some("src/old name.rs"));

    // Identical trees (empty commit)
    let empty_cmp = repo
        .compare_detailed(&empty_oid, None, 64 * 1024)
        .expect("empty compare");
    assert!(empty_cmp.identical_trees);
    assert!(empty_cmp.comparison.paths.is_empty());
    assert_eq!(empty_cmp.comparison.added, 0);
    assert_eq!(empty_cmp.comparison.deleted, 0);
    assert!(!empty_cmp.comparison.truncated);

    // Large diff truncation + single-file incremental patch
    let trunc_cmp = repo
        .compare(&large_oid, None, 4096)
        .expect("truncated compare");
    assert!(
        trunc_cmp.truncated,
        "400KB diff with 4KB limit must truncate"
    );
    let patch_text = trunc_cmp.patch.as_deref().expect("patch present");
    assert!(patch_text.len() <= 4096);
    assert!(!patch_text.is_empty());

    let single_file = repo
        .compare_file_patch(&octopus_oid, &large_oid, "large.txt", 2048)
        .expect("single file patch");
    assert!(single_file.truncated);
    assert!(single_file.patch.len() <= 2048);

    // Historical blob reading does NOT substitute dirty working tree!
    let hist_lines = repo
        .read_blob_lines(&root_oid, "README.md", 1, 2)
        .expect("historical blob lines");
    assert_eq!(hist_lines, vec!["# Demo".to_string(), "line 2".to_string()]);

    // Explicit two-revision comparison
    let rev_cmp = repo
        .compare_revisions(&root_oid, &branch_a_oid, 64 * 1024)
        .expect("two-rev compare");
    assert_eq!(rev_cmp.base_oid, root_oid);
    assert_eq!(rev_cmp.head_oid, branch_a_oid);
    assert!(rev_cmp.comparison.paths.contains(&"a.txt".to_string()));

    // Also run incremental path indexing on the hostile repo to prove `git log` never
    // invokes `log.showSignature`, `gpg.program`, `core.pager`, or `diff.external`.
    let hostile_idx = repo
        .index_paths_incremental(&large_oid, 4, &AtomicBool::new(false), |_| true)
        .expect("path index on hostile repo");
    assert!(hostile_idx.coverage().complete);

    // Flag injection safety
    let inj = repo.resolve_commit("--exec=evil");
    assert!(matches!(inj, Err(LocalError::InvalidInput { .. })));
    let inj_cmp = repo.compare("--no-index", None, 1024);
    assert!(matches!(inj_cmp, Err(LocalError::InvalidInput { .. })));

    // Verify hostile config NEVER executed and repo files/.git are 100% unchanged!
    assert!(
        !sentinel_file.exists(),
        "hostile git config command must NEVER execute!"
    );
    let after_state = capture_tree_state(&repo_dir);
    assert_eq!(
        before_state, after_state,
        "read-only operations must not mutate any file, ref, index, or HEAD"
    );

    // Disappearing ref test (delete ephemeral branch AFTER read-only invariant check)
    git(&repo_dir, &["branch", "-D", "ephemeral"]);
    let missing_ref = repo
        .snapshot(Some("refs/heads/ephemeral"), None)
        .expect_err("deleted ref should error");
    assert!(
        matches!(missing_ref, LocalError::MissingRef { .. }),
        "expected MissingRef, got {missing_ref:?}"
    );
    assert!(!missing_ref.recovery_message().is_empty());
}

#[test]
fn shallow_clone_and_unavailable_object_report_boundaries_and_recovery() {
    let tmp = TempDir::new().expect("tempdir");
    let origin = tmp.path().join("origin");
    fs::create_dir_all(&origin).expect("mkdir");
    git(&origin, &["init", "-b", "main"]);
    git(&origin, &["config", "user.name", "Ada"]);
    git(&origin, &["config", "user.email", "ada@example.test"]);

    let mut oids = Vec::new();
    for i in 1..=5 {
        write_file(&origin.join("count.txt"), format!("{i}\n").as_bytes());
        git(&origin, &["add", "count.txt"]);
        git(&origin, &["commit", "-m", &format!("Commit {i}")]);
        oids.push(git(&origin, &["rev-parse", "HEAD"]));
    }

    let shallow_dir = tmp.path().join("shallow");
    let origin_url = format!("file://{}", origin.display());
    git(
        tmp.path(),
        &[
            "clone",
            "--depth=2",
            &origin_url,
            shallow_dir.to_str().unwrap(),
        ],
    );

    let repo = Repository::open(&shallow_dir).expect("open shallow repo");
    assert!(repo.is_shallow());
    let bounds = repo.boundaries().expect("boundaries");
    assert!(bounds.is_shallow);
    assert_eq!(bounds.shallow_roots, vec![oids[3].clone()]);

    // Snapshot succeeds with the 2 locally available commits
    let snap = repo.snapshot(None, None).expect("shallow snapshot");
    assert_eq!(snap.commits.len(), 2);
    assert_eq!(snap.commits[0].oid, oids[3]);
    assert_eq!(snap.commits[1].oid, oids[4]);

    // Reading an unavailable commit beyond the shallow boundary errors specifically
    let missing_oid = &oids[1];
    let err = repo
        .read_commit(missing_oid)
        .expect_err("unavailable commit must error");
    assert!(
        err.is_missing_object(),
        "expected missing/shallow object error, got {err:?}"
    );
    assert!(!err.recovery_message().is_empty());

    // Comparing the shallow root commit against its unavailable parent (explicit OR default None)
    // MUST report ShallowBoundary and preserve grafted parents on Snapshot.boundary_parents!
    assert_eq!(snap.commits[0].parents, vec![oids[2].clone()]);
    assert_eq!(snap.boundary_parents, vec![oids[2].clone()]);
    assert!(matches!(
        snap.classify_parent(&oids[2]),
        gpui_graph_history::model::ParentStatus::ShallowBoundary
    ));
    let default_cmp_err = repo
        .compare(&oids[3], None, 4096)
        .expect_err("default compare on shallow boundary commit must report ShallowBoundary");
    assert!(
        matches!(default_cmp_err, LocalError::ShallowBoundary { .. }),
        "expected ShallowBoundary for default compare on shallow root, got {default_cmp_err:?}"
    );
    let cmp_err = repo
        .compare(&oids[3], Some(&oids[2]), 4096)
        .expect_err("comparing across shallow boundary must error");
    assert!(
        matches!(
            cmp_err,
            LocalError::ShallowBoundary { .. } | LocalError::UnavailableObject { .. }
        ),
        "expected ShallowBoundary or UnavailableObject, got {cmp_err:?}"
    );
}

#[test]
fn incremental_reads_path_filter_preserves_parents_indexing_and_refresh() {
    let (_tmp, repo_dir) = init_base_repo();

    write_file(&repo_dir.join("target.rs"), b"v1\n");
    write_file(&repo_dir.join("other.rs"), b"o1\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c1 target"]);
    let c1 = git(&repo_dir, &["rev-parse", "HEAD"]);

    write_file(&repo_dir.join("other.rs"), b"o2\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c2 other"]);
    let _c2 = git(&repo_dir, &["rev-parse", "HEAD"]);

    write_file(&repo_dir.join("other.rs"), b"o3\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c3 other"]);
    let c3 = git(&repo_dir, &["rev-parse", "HEAD"]);

    write_file(&repo_dir.join("target.rs"), b"v2\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c4 target"]);
    let c4 = git(&repo_dir, &["rev-parse", "HEAD"]);

    let repo = Repository::open(&repo_dir).expect("open");

    // 1. Path filter MUST retain exact baseline parent order (NEVER turn c1 into c4's parent!)
    let filtered = repo
        .read_commits_window(
            &c4,
            &WalkOptions {
                path_filter: Some("target.rs".to_string()),
                ..Default::default()
            },
        )
        .expect("filtered window");
    let filtered_oids: Vec<&str> = filtered.commits.iter().map(|c| c.oid.as_str()).collect();
    assert_eq!(filtered_oids, vec![c1.as_str(), c4.as_str()]);
    assert_eq!(
        filtered.commits[1].parents,
        vec![c3.clone()],
        "path filter must preserve real parent c3, not rewrite to c1"
    );

    // 2. Windowed paging with limit + skip
    let page1 = repo
        .read_commits_window(
            &c4,
            &WalkOptions {
                limit: Some(2),
                skip: 0,
                ..Default::default()
            },
        )
        .expect("page1");
    assert!(page1.has_more);
    assert_eq!(
        page1
            .commits
            .iter()
            .map(|c| c.oid.as_str())
            .collect::<Vec<_>>(),
        vec![c3.as_str(), c4.as_str()]
    );

    // 3. Streaming with batches + cancellation
    let cancel = AtomicBool::new(false);
    let mut batches = 0usize;
    let mut streamed = Vec::new();
    let summary = repo
        .stream_commits(&c4, &WalkOptions::default(), 2, &cancel, |batch| {
            batches += 1;
            streamed.extend(batch.commits.into_iter().map(|c| c.oid));
            true
        })
        .expect("stream");
    assert!(!summary.canceled);
    assert_eq!(summary.total_loaded, 4);
    assert!(batches >= 2);
    assert_eq!(streamed.len(), 4);

    let cancel_early = AtomicBool::new(false);
    let mut stopped_after = 0usize;
    let canceled_summary = repo
        .stream_commits(&c4, &WalkOptions::default(), 1, &cancel_early, |batch| {
            stopped_after += batch.commits.len();
            cancel_early.store(true, Ordering::Relaxed);
            false
        })
        .expect("canceled stream");
    assert!(canceled_summary.canceled);
    assert!(stopped_after < 4);

    // 4. Incremental path index + coverage
    let mut coverage_updates = Vec::new();
    let path_idx = repo
        .index_paths_incremental(&c4, 2, &AtomicBool::new(false), |cov| {
            coverage_updates.push(cov.indexed_commits);
            true
        })
        .expect("path index");
    assert!(path_idx.coverage().complete);
    assert_eq!(path_idx.coverage().indexed_commits, 4);
    assert!(!coverage_updates.is_empty());
    let target_commits: HashSet<&str> = path_idx
        .commits_for_path("target.rs")
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(target_commits, HashSet::from([c1.as_str(), c4.as_str()]));

    let direct_touching = repo
        .commits_touching_path(&c4, "target.rs", false, None)
        .expect("commits_touching_path");
    assert_eq!(direct_touching, vec![c4.clone(), c1]);

    // 5. TextIndex unambiguous short OIDs
    let snap1 = repo.snapshot(None, None).expect("snap1");
    let local_refs = repo.refs().expect("refs");
    let mut text_idx = TextIndex::build(&snap1.commits, &local_refs);
    text_idx.merge_paths(&path_idx);
    let short = text_idx.unambiguous_short_oid(&c4, 7);
    assert!(short.len() >= 7 && c4.starts_with(&short));
    assert_eq!(text_idx.lookup_oid_prefix(&short), vec![c4.clone()]);

    // 6. Refresh: unchanged fast-path, then advance HEAD and verify ref diff + generation bump
    let unchanged = repo.refresh(&snap1, None, None).expect("refresh unchanged");
    assert!(unchanged.unchanged);
    assert!(unchanged.ref_diff.is_empty());
    assert_eq!(unchanged.snapshot.generation, snap1.generation);

    write_file(&repo_dir.join("target.rs"), b"v3\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c5 target"]);
    let c5 = git(&repo_dir, &["rev-parse", "HEAD"]);

    let updated = repo.refresh(&snap1, None, None).expect("refresh updated");
    assert!(!updated.unchanged);
    assert_eq!(updated.snapshot.generation, snap1.generation + 1);
    assert_eq!(updated.snapshot.tip, c5);
    assert_eq!(updated.added_oids, vec![c5.clone()]);
    assert!(updated.unreachable_oids.is_empty());
    assert_eq!(updated.ref_diff.updated.len(), 1);
    assert_eq!(updated.ref_diff.updated[0].name, "refs/heads/main");
    assert_eq!(updated.ref_diff.updated[0].old_target, c4);
    assert_eq!(updated.ref_diff.updated[0].new_target, c5);
}

#[test]
fn dag_parity_matches_git_rev_list_and_handles_synthetic_agent_stress() {
    // Synthetic test data per §8: parallel work, forks, retries, two checkouts on same branch,
    // and 1,000 simulated agent identities (via fast-import for speed).
    let tmp = TempDir::new().expect("tempdir");
    let repo_dir = tmp.path().join("stress-test-data");
    fs::create_dir_all(&repo_dir).expect("mkdir");
    git(&repo_dir, &["init", "-b", "main"]);

    let mut import_script = String::new();
    // Root commit (mark :1)
    import_script.push_str(
        "commit refs/heads/main\n\
         mark :1\n\
         author Agent-0000 <agent0@test.local> 1700000000 +0000\n\
         committer Agent-0000 <agent0@test.local> 1700000000 +0000\n\
         data 28\n\
         [TEST DATA] root commit 0000\n\
         M 100644 inline README.md\n\
         data 12\n\
         stress test\n\n",
    );

    let mut main_tip = 1usize;
    let mut active_forks: Vec<usize> = Vec::new();

    // 1,000 simulated agent identities with parallel work, forks, retries, and merges
    for (mark_id, agent) in (2usize..).zip(1..=1000usize) {
        let ts = 1700000000 + agent * 60;
        let msg = format!("[TEST DATA] agent-{agent:04} task");
        if agent % 10 == 0 && !active_forks.is_empty() {
            // Merge parallel agent fork back into main
            let fork_mark = active_forks.remove(0);
            import_script.push_str(&format!(
                "commit refs/heads/main\n\
                 mark :{mark_id}\n\
                 author Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 committer Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 data {}\n\
                 {msg}\n\
                 from :{main_tip}\n\
                 merge :{fork_mark}\n\
                 M 100644 inline work/agent_{agent:04}.txt\n\
                 data 3\n\
                 ok\n\n",
                msg.len()
            ));
            main_tip = mark_id;
        } else if agent % 5 == 0 {
            // Parallel fork / retry branch
            let branch_name = format!("refs/heads/agent-fork-{agent:04}");
            import_script.push_str(&format!(
                "commit {branch_name}\n\
                 mark :{mark_id}\n\
                 author Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 committer Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 data {}\n\
                 {msg}\n\
                 from :{main_tip}\n\
                 M 100644 inline forks/agent_{agent:04}.txt\n\
                 data 6\n\
                 retry\n\n",
                msg.len()
            ));
            active_forks.push(mark_id);
        } else {
            // Main line advance
            import_script.push_str(&format!(
                "commit refs/heads/main\n\
                 mark :{mark_id}\n\
                 author Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 committer Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 data {}\n\
                 {msg}\n\
                 from :{main_tip}\n\
                 M 100644 inline work/agent_{agent:04}.txt\n\
                 data 3\n\
                 ok\n\n",
                msg.len()
            ));
            main_tip = mark_id;
        }
    }

    let mut import_cmd = Command::new("git");
    import_cmd
        .arg("-C")
        .arg(&repo_dir)
        .args(["fast-import", "--quiet"])
        .stdin(std::process::Stdio::piped());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        import_cmd.env_remove(key);
    }
    let mut child = import_cmd.spawn().expect("spawn fast-import");
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(import_script.as_bytes())
            .expect("write fast-import");
    }
    assert!(child.wait().expect("wait fast-import").success());
    git(&repo_dir, &["reset", "--hard", "refs/heads/main"]);

    // Second checkout pointing at the same branch/commit (via detached worktree + second clone)
    let wt2_dir = tmp.path().join("stress-wt2");
    git(
        &repo_dir,
        &[
            "worktree",
            "add",
            "--detach",
            wt2_dir.to_str().unwrap(),
            "main",
        ],
    );

    let repo1 = Repository::open(&repo_dir).expect("open stress repo1");
    let repo2 = Repository::open(&wt2_dir).expect("open stress wt2");
    assert_ne!(repo1.id(), repo2.id());

    let pin = git(&repo_dir, &["rev-parse", "refs/heads/main"]);
    let dag = repo1.read_dag(&pin).expect("read_dag");

    // Exact ground-truth parity vs raw git rev-list
    let expected_total: usize = git(&repo_dir, &["rev-list", "--count", &pin])
        .parse()
        .expect("count");
    let expected_fp: usize = git(&repo_dir, &["rev-list", "--first-parent", "--count", &pin])
        .parse()
        .expect("fp count");
    let raw_parents = git(&repo_dir, &["rev-list", "--parents", &pin]);

    assert_eq!(dag.nodes.len(), expected_total);
    assert_eq!(dag.first_parent_oids.len(), expected_fp);

    let dag_map: HashMap<&str, &[String]> = dag
        .nodes
        .iter()
        .map(|n| (n.oid.as_str(), n.parents.as_slice()))
        .collect();
    for line in raw_parents.lines() {
        let mut parts = line.split_whitespace();
        let oid = parts.next().expect("oid");
        let parents: Vec<String> = parts.map(ToString::to_string).collect();
        assert_eq!(
            dag_map.get(oid).copied(),
            Some(parents.as_slice()),
            "parent order mismatch for {oid}"
        );
    }

    // Windowed read (visible work independent of total history size)
    let win = repo1
        .snapshot(Some(&pin), Some(40))
        .expect("bounded window");
    assert_eq!(win.commits.len(), 40);
}

#[test]
fn bare_repository_opens_and_reads_snapshots_and_diffs() {
    let (tmp, repo_dir) = init_base_repo();
    write_file(&repo_dir.join("hello.txt"), b"hello bare\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "bare root"]);
    let head = git(&repo_dir, &["rev-parse", "HEAD"]);

    let bare_dir = tmp.path().join("demo.git");
    git(
        tmp.path(),
        &[
            "clone",
            "--bare",
            repo_dir.to_str().unwrap(),
            bare_dir.to_str().unwrap(),
        ],
    );

    let bare = Repository::open(&bare_dir).expect("open bare repo");
    assert!(bare.is_bare());
    assert!(bare.worktree_root().is_none());
    let snap = bare.snapshot(None, None).expect("bare snapshot");
    assert_eq!(snap.tip, head);
    assert_eq!(snap.commits.len(), 1);
    let cmp = bare.compare(&head, None, 4096).expect("bare root diff");
    assert_eq!(cmp.parent, "");
    assert_eq!(cmp.paths, vec!["hello.txt".to_string()]);
}

#[test]
fn regression_fixes_s2_s3_s4_and_m1_m2_m3_m4() {
    use gpui_graph_history::model::{Passage, PassageContentState, RawPath};
    use std::io::Write;
    use std::process::Stdio;

    let tmp = TempDir::new().expect("tempdir");

    // --- S2: refresh limit increase & passage/ref-generation preservation ---
    let dir_s2 = tmp.path().join("s2-refresh");
    fs::create_dir_all(&dir_s2).unwrap();
    git(&dir_s2, &["init", "-b", "main"]);
    git(&dir_s2, &["config", "user.name", "Ada"]);
    git(&dir_s2, &["config", "user.email", "ada@example.test"]);
    for i in 1..=6 {
        write_file(&dir_s2.join("f.txt"), format!("{i}\n").as_bytes());
        git(&dir_s2, &["add", "."]);
        git(&dir_s2, &["commit", "-m", &format!("c{i}")]);
    }
    let repo_s2 = Repository::open(&dir_s2).unwrap();
    let mut snap2 = repo_s2.snapshot(None, Some(2)).unwrap();
    assert_eq!(snap2.commits.len(), 2);
    snap2.passages.push(Passage {
        id: "code:test".into(),
        oid: snap2.tip.clone(),
        blob: "1".repeat(40),
        path: "f.txt".into(),
        lines_inclusive: (1, 1),
        content_state: PassageContentState::Available,
        ..Default::default()
    });
    let r_more = repo_s2.refresh(&snap2, None, Some(5)).unwrap();
    assert!(!r_more.unchanged);
    assert_eq!(r_more.snapshot.commits.len(), 5);
    assert_eq!(r_more.snapshot.passages.len(), 1);
    assert!(r_more.snapshot.refs.iter().all(|r| r.generation == 2));

    let r_all = repo_s2.refresh(&snap2, None, None).unwrap();
    assert!(!r_all.unchanged);
    assert_eq!(r_all.snapshot.commits.len(), 6);
    assert_eq!(r_all.snapshot.passages.len(), 1);

    // --- S3: stream_commits parity with read_commits_window on TREESAME path_filter ---
    let dir_s3 = tmp.path().join("s3-stream-path");
    fs::create_dir_all(&dir_s3).unwrap();
    git(&dir_s3, &["init", "-b", "main"]);
    git(&dir_s3, &["config", "user.name", "Ada"]);
    git(&dir_s3, &["config", "user.email", "ada@example.test"]);
    write_file(&dir_s3.join("x.txt"), b"base\n");
    git(&dir_s3, &["add", "."]);
    git(&dir_s3, &["commit", "-m", "c1"]);
    let c1 = git(&dir_s3, &["rev-parse", "HEAD"]);
    git(&dir_s3, &["checkout", "-b", "side", &c1]);
    write_file(&dir_s3.join("x.txt"), b"side\n");
    git(&dir_s3, &["add", "."]);
    git(&dir_s3, &["commit", "-m", "c2"]);
    let c2 = git(&dir_s3, &["rev-parse", "HEAD"]);
    write_file(&dir_s3.join("x.txt"), b"base\n");
    git(&dir_s3, &["add", "."]);
    git(&dir_s3, &["commit", "-m", "c3 revert"]);
    git(&dir_s3, &["checkout", "main"]);
    write_file(&dir_s3.join("y.txt"), b"main\n");
    git(&dir_s3, &["add", "."]);
    git(&dir_s3, &["commit", "-m", "c4"]);
    git(&dir_s3, &["merge", "--no-ff", "-m", "c5 merge", "side"]);
    let c5 = git(&dir_s3, &["rev-parse", "HEAD"]);

    let repo_s3 = Repository::open(&dir_s3).unwrap();
    let opts = WalkOptions {
        path_filter: Some("x.txt".to_string()),
        ..Default::default()
    };
    let win = repo_s3.read_commits_window(&c5, &opts).unwrap();
    let mut streamed = Vec::new();
    let sum = repo_s3
        .stream_commits(&c5, &opts, 2, &AtomicBool::new(false), |b| {
            streamed.extend(b.commits.into_iter().map(|c| c.oid));
            true
        })
        .unwrap();
    assert_eq!(sum.total_loaded, win.commits.len());
    let win_set: HashSet<String> = win.commits.iter().map(|c| c.oid.clone()).collect();
    let stream_set: HashSet<String> = streamed.into_iter().collect();
    assert_eq!(win_set, stream_set);
    assert!(stream_set.contains(&c2));

    // --- S4: TextIndex::unambiguous_short_oid must not panic on short/empty OID ---
    let tidx = TextIndex::default();
    assert_eq!(tidx.unambiguous_short_oid("", 7), "");
    assert_eq!(tidx.unambiguous_short_oid("AB", 7), "ab");

    // --- M2: raw non-UTF-8 path support across compare_file_patch_raw, read_blob_lines_raw,
    //         WalkOptions.raw_path_filter, commits_touching_raw_path, and PathIndex ---
    let dir_m2 = tmp.path().join("m2-non-utf8");
    fs::create_dir_all(&dir_m2).unwrap();
    git(&dir_m2, &["init", "-b", "main"]);
    let mut script = Vec::new();
    script.extend_from_slice(
        b"commit refs/heads/main\n\
          mark :1\n\
          author Ada <a@b.test> 1700000000 +0000\n\
          committer Ada <a@b.test> 1700000000 +0000\n\
          data 4\n\
          init\n\
          M 100644 inline src/",
    );
    script.extend_from_slice(b"\xff\xfe.rs\n");
    script.extend_from_slice(
        b"data 12\n\
          fn raw() {}\n\n\
          commit refs/heads/main\n\
          mark :2\n\
          author Ada <a@b.test> 1700000060 +0000\n\
          committer Ada <a@b.test> 1700000060 +0000\n\
          data 4\n\
          edit\n\
          from :1\n\
          M 100644 inline src/",
    );
    script.extend_from_slice(b"\xff\xfe.rs\n");
    script.extend_from_slice(
        b"data 22\n\
          fn raw() { let x = 1;}\n\n",
    );
    let mut imp = Command::new("git");
    imp.arg("-C")
        .arg(&dir_m2)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        imp.env_remove(key);
    }
    let mut child = imp.spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(&script).unwrap();
    assert!(child.wait().unwrap().success());

    let m2_root = git(&dir_m2, &["rev-parse", "refs/heads/main~1"]);
    let m2_head = git(&dir_m2, &["rev-parse", "refs/heads/main"]);
    let repo_m2 = Repository::open(&dir_m2).unwrap();
    let raw_p = RawPath::from_bytes(b"src/\xff\xfe.rs".as_slice());

    let raw_patch = repo_m2
        .compare_file_patch_raw(&m2_root, &m2_head, &raw_p, None, 4096)
        .unwrap();
    assert!(raw_patch.patch.contains("let x = 1;"));

    let raw_lines = repo_m2.read_blob_lines_raw(&m2_root, &raw_p, 1, 1).unwrap();
    assert_eq!(raw_lines, vec!["fn raw() {}"]);

    let raw_touch = repo_m2
        .commits_touching_raw_path(&m2_head, &raw_p, false, None)
        .unwrap();
    assert_eq!(raw_touch, vec![m2_head.clone(), m2_root]);

    let raw_win = repo_m2
        .read_commits_window(
            &m2_head,
            &WalkOptions {
                raw_path_filter: Some(raw_p.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(raw_win.commits.len(), 2);

    let pidx = repo_m2
        .index_paths_incremental(&m2_head, 10, &AtomicBool::new(false), |_| true)
        .unwrap();
    assert!(pidx.raw_paths_for_commit(&m2_head).contains(&raw_p));
    assert_eq!(pidx.commits_for_raw_path(&raw_p).len(), 2);

    // --- M3 & M4: rename hunk in compare_file_patch + UnavailableObject for missing historical blob ---
    let dir_m3 = tmp.path().join("m3-m4");
    fs::create_dir_all(&dir_m3).unwrap();
    git(&dir_m3, &["init", "-b", "main"]);
    git(&dir_m3, &["config", "user.name", "Ada"]);
    git(&dir_m3, &["config", "user.email", "ada@example.test"]);
    write_file(&dir_m3.join("orig.txt"), b"l1\nl2\nl3\nl4\n");
    git(&dir_m3, &["add", "."]);
    git(&dir_m3, &["commit", "-m", "c1"]);
    let r1 = git(&dir_m3, &["rev-parse", "HEAD"]);
    fs::rename(dir_m3.join("orig.txt"), dir_m3.join("renamed.txt")).unwrap();
    write_file(&dir_m3.join("renamed.txt"), b"l1\nl2\nl3\nl4\nl5\n");
    git(&dir_m3, &["add", "-A"]);
    git(&dir_m3, &["commit", "-m", "c2 rename"]);
    let r2 = git(&dir_m3, &["rev-parse", "HEAD"]);

    let repo_m3 = Repository::open(&dir_m3).unwrap();
    let fp_auto = repo_m3
        .compare_file_patch(&r1, &r2, "renamed.txt", 4096)
        .unwrap();
    assert!(
        fp_auto.patch.contains("rename from orig.txt")
            && fp_auto.patch.contains("rename to renamed.txt"),
        "expected rename diff from compare_file_patch, got:\n{}",
        fp_auto.patch
    );
    let fp_explicit = repo_m3
        .compare_file_patch_with_old(&r1, &r2, "renamed.txt", Some("orig.txt"), 4096)
        .unwrap();
    assert!(fp_explicit.patch.contains("rename from orig.txt"));

    let missing_err = repo_m3
        .read_blob_lines(&r1, "does-not-exist.txt", 1, 5)
        .expect_err("missing historical path must error");
    assert!(
        matches!(missing_err, LocalError::UnavailableObject { .. }),
        "expected UnavailableObject for missing historical path, got {missing_err:?}"
    );
    assert!(missing_err.is_missing_object());
}

#[test]
fn replace_graft_is_reported_in_boundaries_without_altering_parents_or_comparisons() {
    let (_tmp, repo_dir) = init_base_repo();

    write_file(&repo_dir.join("a.txt"), b"from c1\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c1"]);
    let c1 = git(&repo_dir, &["rev-parse", "HEAD"]);

    write_file(&repo_dir.join("b.txt"), b"from c2\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c2"]);
    let c2 = git(&repo_dir, &["rev-parse", "HEAD"]);

    write_file(&repo_dir.join("c.txt"), b"from c3\n");
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "c3"]);
    let c3 = git(&repo_dir, &["rev-parse", "HEAD"]);

    // Graft c3 directly onto c1, bypassing c2 via refs/replace/*.
    git(&repo_dir, &["replace", "--graft", &c3, &c1]);

    let repo = Repository::open(&repo_dir).expect("open repo with replace graft");

    // 1. Replacement ref MUST remain visible in boundaries().
    let bounds = repo.boundaries().expect("boundaries");
    assert_eq!(
        bounds.replace_refs.len(),
        1,
        "boundaries() must report the active replace ref"
    );

    // 2. Snapshot topology & ordered parents MUST preserve original commits and parents.
    let snap = repo.snapshot(None, None).expect("snapshot");
    let oids: Vec<&str> = snap.commits.iter().map(|c| c.oid.as_str()).collect();
    assert_eq!(
        oids,
        vec![c1.as_str(), c2.as_str(), c3.as_str()],
        "snapshot must preserve original commits without applying replace grafts"
    );
    assert_eq!(
        snap.commit(&c3).expect("c3 in snapshot").parents,
        vec![c2.clone()],
        "c3 must retain its original parent c2, not grafted parent c1"
    );

    // 3. Single commit read and full DAG parity MUST keep original parent order.
    let read_c3 = repo.read_commit(&c3).expect("read_commit c3");
    assert_eq!(read_c3.parents, vec![c2.clone()]);

    let dag = repo.read_dag(&c3).expect("read_dag");
    assert_eq!(dag.nodes.len(), 3);
    assert_eq!(dag.first_parent_oids, vec![c3.clone(), c2.clone(), c1]);
    let dag_c3 = dag.nodes.iter().find(|n| n.oid == c3).expect("dag c3");
    assert_eq!(dag_c3.parents, vec![c2.clone()]);

    // 4. Default comparison of c3 MUST compare against original parent c2 (only c.txt, not b.txt).
    let cmp = repo.compare(&c3, None, 64 * 1024).expect("compare c3");
    assert_eq!(cmp.parent, c2);
    assert_eq!(cmp.paths, vec!["c.txt".to_string()]);
}

#[test]
fn partial_clone_reports_boundary_and_never_lazy_fetches() {
    let tmp = TempDir::new().expect("tempdir");
    let origin = tmp.path().join("origin");
    fs::create_dir_all(&origin).expect("mkdir origin");
    git(&origin, &["init", "-b", "main"]);
    git(&origin, &["config", "user.name", "Ada"]);
    git(&origin, &["config", "user.email", "ada@example.test"]);
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);

    write_file(&origin.join("tracked.txt"), b"version one\n");
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "c1"]);
    let c1 = git(&origin, &["rev-parse", "HEAD"]);

    write_file(&origin.join("tracked.txt"), b"version two\n");
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "c2"]);
    let c2 = git(&origin, &["rev-parse", "HEAD"]);

    // Blobless partial clone with --no-checkout while origin remains reachable on disk.
    let partial = tmp.path().join("partial");
    let origin_url = format!("file://{}", origin.display());
    git(
        tmp.path(),
        &[
            "clone",
            "--filter=blob:none",
            "--no-checkout",
            &origin_url,
            partial.to_str().unwrap(),
        ],
    );

    let before = capture_tree_state(&partial);

    let repo = Repository::open(&partial).expect("open partial clone");
    let bounds = repo.boundaries().expect("boundaries");
    assert!(
        bounds.is_partial_clone,
        "partial clone must be reported in boundaries()"
    );

    // Commit/tree metadata is local and readable without fetching.
    let snap = repo
        .snapshot(None, None)
        .expect("snapshot on partial clone");
    assert_eq!(
        snap.commits
            .iter()
            .map(|c| c.oid.as_str())
            .collect::<Vec<_>>(),
        vec![c1.as_str(), c2.as_str()]
    );

    // Reading a missing blob MUST fail as UnavailableObject and NEVER lazy-fetch from origin.
    let blob_err = repo
        .read_blob_lines(&c2, "tracked.txt", 1, 1)
        .expect_err("missing promisor blob must not lazy fetch");
    assert!(
        matches!(blob_err, LocalError::UnavailableObject { .. }),
        "expected UnavailableObject on missing partial-clone blob, got {blob_err:?}"
    );
    assert!(!blob_err.recovery_message().is_empty());

    // Comparing commits whose blobs are missing MUST also fail without lazy-fetching.
    let cmp_err = repo
        .compare(&c2, None, 4096)
        .expect_err("diff needing missing promisor blobs must not lazy fetch");
    assert!(
        matches!(cmp_err, LocalError::UnavailableObject { .. }),
        "expected UnavailableObject on partial-clone diff, got {cmp_err:?}"
    );

    // Verify zero objects/packs were downloaded into the partial clone.
    let after = capture_tree_state(&partial);
    assert_eq!(
        before, after,
        "partial clone must remain byte-for-byte unchanged (no lazy fetch)"
    );
}
