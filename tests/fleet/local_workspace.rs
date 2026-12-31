//! In-window blind cross-verification of native local Git workspace integration (§§1, 3–5, 8, 11 G/H).
//!
//! Drives `FleetApp` in real GPUI Kit test windows (`super::Bench`) against isolated temporary
//! local Git repositories (no network, no global Git config) to verify window-level flows:
//! 1. Local open without Zed example leakage, empty/invalid error preservation, read-only guard.
//! 2. Distinct worktree sources sharing identical commit identities and disambiguated search jumps.
//! 3. Real local Details comparisons (root, binary/rename, 3-parent merge switching, identical
//!    trees, truncated large diff + Load more, explicit two-revision compare).
//! 4. Refresh after ref advance (preserving selection/disclosures) and rewritten ref recovery.
//! 5. Multi-step Navigate / Back / Forward across local Git and Compute, plus Escape cascade.
//! 6. Revoking one of two worktrees during a pending search: purges counts, commit/evidence/path
//!    excerpts, inspector/graph caches, and stale Back/Forward/jump targets.
//! 7. Zero Compute builds dispatched and zero Git mutations (HEAD, refs, index, working tree).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use gpui_graph_history::local::FileChangeKind;
use gpui_graph_history::model::LOCAL_EVIDENCE_IMPORT_FORMAT_V1;
use gpui_graph_history::navigation::{Lens, RefreshOutcome, Tab, commit_key};
use gpui_graph_history::search::{ScopedKey, SearchOverallStatus};
use gpui_kit::SharedString;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use tempfile::TempDir;

use super::{Bench, View, WIDE};

struct GitFixture {
    _root: TempDir,
    dir: PathBuf,
}

impl GitFixture {
    fn new(name: &str) -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        git_ok(&dir, &["init", "-b", "main"], &[]);
        Self { _root: root, dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    fn root(&self) -> &Path {
        self._root.path()
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        write_bytes(&self.dir, rel, bytes);
    }

    fn commit(&self, msg: &str, ts: i64) -> String {
        commit_in(&self.dir, msg, ts)
    }

    fn add_worktree(&self, name: &str, branch: &str, start: &str) -> PathBuf {
        let wt = self._root.path().join(name);
        git_ok(
            &self.dir,
            &["worktree", "add", "-b", branch, wt.to_str().unwrap(), start],
            &[],
        );
        wt
    }
}

fn write_bytes(base: &Path, rel: &str, bytes: &[u8]) {
    let full = base.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(full, bytes).expect("write file");
}

fn commit_in(dir: &Path, msg: &str, ts: i64) -> String {
    git_ok(dir, &["add", "-A"], &[]);
    let date = format!("{ts} +0000");
    git_ok(
        dir,
        &["commit", "-m", msg],
        &[("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)],
    );
    git_ok(dir, &["rev-parse", "HEAD"], &[])
}

fn git_ok(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Local Verifier")
        .env("GIT_AUTHOR_EMAIL", "verifier@example.test")
        .env("GIT_COMMITTER_NAME", "Local Verifier")
        .env("GIT_COMMITTER_EMAIL", "verifier@example.test");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn git_diff_paths(dir: &Path, base: &str, head: &str) -> BTreeSet<String> {
    git_ok(dir, &["diff", "--name-only", base, head], &[])
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorktreeFingerprint {
    head_raw: String,
    refs: String,
    status: String,
    index: Option<Vec<u8>>,
    has_lock: bool,
    files: BTreeMap<String, Vec<u8>>,
}

impl WorktreeFingerprint {
    fn capture(wt: &Path, files: &[&str]) -> Self {
        let git_dir = PathBuf::from(git_ok(
            wt,
            &["rev-parse", "--path-format=absolute", "--git-dir"],
            &[],
        ));
        let mut tracked = BTreeMap::new();
        for rel in files {
            if let Ok(bytes) = fs::read(wt.join(rel)) {
                tracked.insert((*rel).to_owned(), bytes);
            }
        }
        Self {
            head_raw: fs::read_to_string(git_dir.join("HEAD")).expect("HEAD"),
            refs: git_ok(wt, &["show-ref", "--head"], &[]),
            status: git_ok(wt, &["status", "--porcelain=v2", "--ignored"], &[]),
            index: fs::read(git_dir.join("index")).ok(),
            has_lock: git_dir.join("index.lock").exists(),
            files: tracked,
        }
    }
}

fn capture_builds(
    bench: &Bench,
    cx: &mut TestAppContext,
) -> (Vec<super::telemetry::Job>, Vec<(String, Vec<String>)>) {
    bench.with(cx, |app, _, cx| {
        let fleet = &app.read(cx).host().read(cx).fleet;
        let builds = fleet
            .builds
            .iter()
            .map(|(m, q)| {
                let ids = q
                    .builds()
                    .iter()
                    .map(|b| format!("{}:{}", b.id, b.state_label()))
                    .collect();
                (m.clone(), ids)
            })
            .collect();
        (fleet.queue.clone(), builds)
    })
}

fn settle(bench: &Bench, cx: &mut TestAppContext) {
    for _ in 0..8 {
        cx.run_until_parked();
        let loading = bench.with(cx, |app, window, cx| {
            window.render_frame(cx);
            app.read(cx).git.loading
        });
        if !loading {
            break;
        }
    }
    cx.run_until_parked();
    bench.with(cx, |_, window, cx| window.render_frame(cx));
}

fn open_local(bench: &Bench, path: &Path, cx: &mut TestAppContext) -> String {
    let target = path.to_path_buf();
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| app.open_repository(target, window, cx));
    });
    settle(bench, cx);
    bench.with(cx, |app, _, cx| app.read(cx).git.location.source.clone())
}

fn wait_path_index(bench: &Bench, source_id: &str, cx: &mut TestAppContext) {
    for _ in 0..20 {
        cx.run_until_parked();
        let done = bench.with(cx, |app, window, cx| {
            window.render_frame(cx);
            app.read(cx)
                .git
                .path_index_coverage
                .get(source_id)
                .is_some_and(|c| c.complete)
        });
        if done {
            break;
        }
    }
}

fn type_search_pending(bench: &Bench, query: &str, cx: &mut TestAppContext) {
    bench.with(cx, |app, window, cx| {
        if !app.read(cx).palette.visible() {
            window.press("cmd-k", cx);
            window.render_frame(cx);
        } else {
            window.click("search-input", cx);
            window.render_frame(cx);
        }
        if !app.read(cx).palette.query(cx).is_empty() {
            window.press("cmd-a", cx);
            window.press("backspace", cx);
        }
        window.input(query, cx);
    });
}

fn run_search(bench: &Bench, query: &str, cx: &mut TestAppContext) {
    type_search_pending(bench, query, cx);
    settle(bench, cx);
}

#[gpui_kit::test]
fn local_open_without_example_leakage_preserves_sources_on_error_and_stays_readonly(
    cx: &mut TestAppContext,
) {
    let fx = GitFixture::new("solo-local");
    fx.write("README.md", b"# Solo\n");
    fx.write("src/lib.rs", b"pub fn a() -> u32 { 1 }\n");
    let c1 = fx.commit("Initial solo commit", 1_700_000_100);
    fx.write("src/lib.rs", b"pub fn a() -> u32 { 2 }\n");
    let c2 = fx.commit("Second solo commit", 1_700_000_200);

    // Leave both a staged file and a dirty unstaged edit to prove zero Git mutation.
    fx.write("staged.txt", b"staged untouched\n");
    git_ok(fx.path(), &["add", "staged.txt"], &[]);
    fx.write("README.md", b"# Solo\nUNSTAGED EDIT\n");

    let empty_repo = fx.root().join("empty-repo");
    fs::create_dir_all(&empty_repo).unwrap();
    git_ok(&empty_repo, &["init", "-b", "main"], &[]);

    let fp_before =
        WorktreeFingerprint::capture(fx.path(), &["README.md", "src/lib.rs", "staged.txt"]);
    assert!(!fp_before.has_lock);

    let bench = Bench::open(WIDE, cx);
    let builds_before = capture_builds(&bench, cx);
    let src = open_local(&bench, fx.path(), cx);
    wait_path_index(&bench, &src, cx);

    bench.with(cx, |app, window, cx| {
        let s = app.read(cx);
        assert!(s.git.active && !s.git.example_loaded && !s.git.example_replayed);
        assert!(
            s.git
                .sources
                .iter()
                .all(|x| !x.id.starts_with("zed-example:"))
        );
        assert_eq!(s.git.location.lens, Lens::Commits);
        assert_eq!(s.git.location.tab, Tab::History);
        assert_eq!(s.git.location.key, commit_key(&c2));
        let snap = s.git.source().expect("local snapshot");
        assert_eq!((snap.tip.as_str(), snap.commits.len()), (c2.as_str(), 2));
        assert_eq!(snap.commits[0].oid, c1);
        assert!(window.try_find("git-canvas").is_some() && window.try_find("git-drawer").is_some());
    });

    // Zed example identifiers must never leak into local-only search.
    for q in ["9bf75d5", "#63322", "expanded folders"] {
        run_search(&bench, q, cx);
        bench.with(cx, |app, window, cx| {
            assert!(app.read(cx).palette.hit_keys().is_empty(), "leaked `{q}`");
            assert!(window.try_find("search-empty").is_some());
        });
    }

    // Local commit short SHA ranks commit #1 with only local-source hits labeled Local.
    run_search(&bench, &c2[..7], cx);
    bench.with(cx, |app, window, cx| {
        let hits = app.read(cx).palette.hit_scoped_keys();
        assert_eq!(
            hits.first(),
            Some(&ScopedKey {
                source_id: src.clone(),
                key: commit_key(&c2),
            })
        );
        assert!(hits.iter().all(|h| h.source_id == src));
        let label = window
            .find(SharedString::from(format!(
                "search-hit-{}",
                commit_key(&c2)
            )))
            .label()
            .unwrap()
            .to_owned();
        assert!(
            label.contains("Local") && !label.contains("Sample"),
            "{label}"
        );
        window.press("escape", cx);
    });
    settle(&bench, cx);

    // Decisions + Details on a local commit without evidence keeps its anchor and notice.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.git_tab(Tab::Details, window, cx);
            app.git_lens(Lens::Decisions, window, cx);
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        assert_eq!(app.read(cx).git.location.key, commit_key(&c2));
        assert!(window.try_find("git-no-decisions").is_some());
    });

    // Opening an empty repo reports a recovery error while keeping the valid local source open.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| app.open_repository(empty_repo, window, cx));
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        let s = app.read(cx);
        assert!(s.git.error.is_some() && window.try_find("git-status-banner").is_some());
        assert_eq!(s.git.sources.len(), 1);
        assert_eq!(s.git.sources[0].id, src);
    });

    assert_eq!(capture_builds(&bench, cx), builds_before);
    assert_eq!(
        WorktreeFingerprint::capture(fx.path(), &["README.md", "src/lib.rs", "staged.txt"]),
        fp_before
    );
}

#[gpui_kit::test]
fn two_worktrees_share_commit_identities_with_distinct_sources_and_search_routing(
    cx: &mut TestAppContext,
) {
    let fx = GitFixture::new("wt-primary");
    fx.write("shared.txt", b"root\n");
    let c_root = fx.commit("Root shared baseline", 1_700_010_100);
    fx.write("shared.txt", b"root\nshared\n");
    let c_shared = fx.commit("Shared milestone commit", 1_700_010_200);

    let wt2 = fx.add_worktree("wt-linked", "wt-branch", &c_shared);
    fx.write("primary.txt", b"primary\n");
    let c_p1 = fx.commit("Primary tip", 1_700_010_300);
    write_bytes(&wt2, "linked.txt", b"linked\n");
    let c_p2 = commit_in(&wt2, "Linked tip", 1_700_010_400);

    let fp1 = WorktreeFingerprint::capture(fx.path(), &["shared.txt", "primary.txt"]);
    let fp2 = WorktreeFingerprint::capture(&wt2, &["shared.txt", "linked.txt"]);

    let bench = Bench::open(WIDE, cx);
    let builds_before = capture_builds(&bench, cx);
    let src1 = open_local(&bench, fx.path(), cx);
    let src2 = open_local(&bench, &wt2, cx);
    assert_ne!(src1, src2, "two worktrees must have distinct Snapshot.id");

    bench.with(cx, |app, _, cx| {
        let s = app.read(cx);
        assert!(!s.git.example_loaded && s.git.sources.len() == 2);
        let a = s.git.source_arc(&src1).expect("wt1");
        let b = s.git.source_arc(&src2).expect("wt2");
        assert_eq!(
            (a.tip.as_str(), b.tip.as_str()),
            (c_p1.as_str(), c_p2.as_str())
        );
        for oid in [&c_root, &c_shared] {
            let ca = a.commit(oid).expect("wt1 shared");
            let cb = b.commit(oid).expect("wt2 shared");
            assert_eq!(
                (&ca.oid, ca.stable_key(), &ca.tree, &ca.parents),
                (&cb.oid, cb.stable_key(), &cb.tree, &cb.parents)
            );
        }
    });

    // Shared commit search emits two distinct scoped hits, blocks Return on ambiguity,
    // and routes explicit row clicks to the exact chosen worktree.
    let shared_key = commit_key(&c_shared);
    run_search(&bench, &c_shared[..7], cx);
    let id1 = format!("search-hit-{src1}::{shared_key}");
    let id2 = format!("search-hit-{src2}::{shared_key}");
    bench.with(cx, |app, window, cx| {
        let p = &app.read(cx).palette;
        let scoped = p.hit_scoped_keys();
        assert_eq!(scoped.len(), 2);
        assert!(scoped.contains(&ScopedKey {
            source_id: src1.clone(),
            key: shared_key.clone()
        }));
        assert!(scoped.contains(&ScopedKey {
            source_id: src2.clone(),
            key: shared_key.clone()
        }));
        assert!(p.is_ambiguous() && window.try_find("search-ambiguous").is_some());

        let loc_before = app.read(cx).git.location.clone();
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(app.read(cx).palette.visible() && app.read(cx).git.location == loc_before);

        window.click(SharedString::from(id1), cx);
    });
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        let loc = &app.read(cx).git.location;
        assert_eq!(
            (loc.source.as_str(), loc.key.as_str(), loc.tab),
            (src1.as_str(), shared_key.as_str(), Tab::Details)
        );
    });

    run_search(&bench, &c_shared[..7], cx);
    bench.with(cx, |_, window, cx| {
        window.click(SharedString::from(id2), cx)
    });
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        let loc = &app.read(cx).git.location;
        assert_eq!(
            (loc.source.as_str(), loc.key.as_str(), loc.tab),
            (src2.as_str(), shared_key.as_str(), Tab::Details)
        );
    });

    assert_eq!(capture_builds(&bench, cx), builds_before);
    assert_eq!(
        WorktreeFingerprint::capture(fx.path(), &["shared.txt", "primary.txt"]),
        fp1
    );
    assert_eq!(
        WorktreeFingerprint::capture(&wt2, &["shared.txt", "linked.txt"]),
        fp2
    );
}

#[gpui_kit::test]
fn local_actual_comparisons_render_root_binary_rename_octopus_two_rev_and_more_patch(
    cx: &mut TestAppContext,
) {
    let fx = GitFixture::new("compare-local");
    fx.write("src/alpha.rs", b"pub fn alpha() -> i32 {\n    1 + 2\n}\n");
    let c_root = fx.commit("Root commit", 1_700_020_100);

    fs::remove_file(fx.path().join("src/alpha.rs")).unwrap();
    fx.write("src/beta.rs", b"pub fn alpha() -> i32 {\n    1 + 2\n}\n");
    fx.write(
        "assets/blob.bin",
        &[0x00, 0x89, 0x50, 0x4E, 0x47, 0x00, 0xFF],
    );
    let c_bin_rename = fx.commit("Rename alpha and add binary", 1_700_020_200);

    git_ok(fx.path(), &["checkout", "-b", "p2", &c_root], &[]);
    fx.write("p2.txt", b"p2\n");
    let c_p2 = fx.commit("Branch p2", 1_700_020_300);

    git_ok(fx.path(), &["checkout", "-b", "p3", &c_root], &[]);
    fx.write("p3.txt", b"p3\n");
    let c_p3 = fx.commit("Branch p3", 1_700_020_400);

    git_ok(fx.path(), &["checkout", "main"], &[]);
    fx.write("p1.txt", b"p1\n");
    let c_p1 = fx.commit("Branch p1", 1_700_020_500);

    let ts = "1700020600 +0000";
    git_ok(
        fx.path(),
        &["merge", "--no-ff", "-m", "Octopus merge", "p2", "p3"],
        &[("GIT_AUTHOR_DATE", ts), ("GIT_COMMITTER_DATE", ts)],
    );
    let c_oct = git_ok(fx.path(), &["rev-parse", "HEAD"], &[]);
    git_ok(
        fx.path(),
        &["commit", "--allow-empty", "-m", "Same tree"],
        &[
            ("GIT_AUTHOR_DATE", "1700020700 +0000"),
            ("GIT_COMMITTER_DATE", "1700020700 +0000"),
        ],
    );
    let c_same = git_ok(fx.path(), &["rev-parse", "HEAD"], &[]);

    let big: String = (0..4_000)
        .map(|i| format!("line-{i:05}-abcdefghijklmnopqrstuvwxyz0123456789-payload\n"))
        .collect();
    fx.write("big/payload.txt", big.as_bytes());
    let c_large = fx.commit("Large diff commit", 1_700_020_800);

    let exp_p1 = git_diff_paths(fx.path(), &c_p1, &c_oct);
    let exp_p2 = git_diff_paths(fx.path(), &c_p2, &c_oct);
    let exp_p3 = git_diff_paths(fx.path(), &c_p3, &c_oct);
    let exp_two_rev = git_diff_paths(fx.path(), &c_root, &c_large);
    let fp_before = WorktreeFingerprint::capture(fx.path(), &["src/beta.rs", "p1.txt"]);

    let bench = Bench::open(WIDE, cx);
    let builds_before = capture_builds(&bench, cx);
    let _src = open_local(&bench, fx.path(), cx);

    // Root commit: real local patch, empty base_oid, never "Diff unavailable in this sample".
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c_root), true, window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        let d = app
            .read(cx)
            .git
            .detailed_comparison
            .as_ref()
            .expect("root diff");
        assert_eq!(d.base_oid, "");
        assert!(
            d.comparison
                .patch
                .as_deref()
                .unwrap_or("")
                .contains("pub fn alpha()")
        );
        assert!(window.try_find("git-diff-unavailable").is_none());
    });

    // Binary + rename rendered in Details.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c_bin_rename), true, window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        let d = app.read(cx).git.detailed_comparison.as_ref().expect("bin/rename diff");
        assert!(d.files.iter().any(|f| f.path == "assets/blob.bin" && f.is_binary));
        assert!(d.files.iter().any(|f| {
            f.path == "src/beta.rs"
                && matches!(&f.status, FileChangeKind::Renamed { from, .. } if from == "src/alpha.rs")
        }));
        assert!(window.try_find("git-file-assets/blob.bin").is_some());
        assert!(window.try_find("git-file-src/beta.rs").is_some());
    });

    // 3-parent merge: default p1, UI button click switches to p2 and p3 matching git diff.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c_oct), true, window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        let s = app.read(cx);
        assert_eq!(
            s.git.source().unwrap().commit(&c_oct).unwrap().parents,
            vec![c_p1.clone(), c_p2.clone(), c_p3.clone()]
        );
        let d = s.git.detailed_comparison.as_ref().expect("p1 diff");
        assert_eq!(d.base_oid, c_p1);
        assert_eq!(
            d.comparison.paths.iter().cloned().collect::<BTreeSet<_>>(),
            exp_p1
        );
    });
    for (p, exp) in [(&c_p2, &exp_p2), (&c_p3, &exp_p3)] {
        let btn = SharedString::from(format!("git-parent-{}", &p[..7]));
        bench.with(cx, |_, window, cx| window.click(btn, cx));
        settle(&bench, cx);
        bench.with(cx, |app, _, cx| {
            let d = app
                .read(cx)
                .git
                .detailed_comparison
                .as_ref()
                .expect("parent diff");
            assert_eq!(d.base_oid, *p);
            assert_eq!(
                d.comparison.paths.iter().cloned().collect::<BTreeSet<_>>(),
                *exp
            );
        });
    }

    // Identical trees show git-diff-empty.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c_same), true, window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        assert!(
            app.read(cx)
                .git
                .detailed_comparison
                .as_ref()
                .unwrap()
                .identical_trees
        );
        assert!(window.try_find("git-diff-empty").is_some());
    });

    // Truncated large diff -> clicking git-more-patch loads more bytes; two-rev compare matches Git.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c_large), true, window, cx)
        });
    });
    settle(&bench, cx);
    let len_before = bench.with(cx, |app, window, cx| {
        let c = app.read(cx).git.comparison.as_ref().expect("large diff");
        assert!(c.truncated && window.try_find("git-more-patch").is_some());
        c.patch.as_ref().map_or(0, String::len)
    });
    bench.with(cx, |_, window, cx| window.click("git-more-patch", cx));
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        let c = app.read(cx).git.comparison.as_ref().expect("expanded diff");
        assert!(c.patch.as_ref().map_or(0, String::len) > len_before && !c.truncated);
        app.update(cx, |app, cx| {
            app.git_compare_revisions(Some(c_root.clone()), window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        let d = app
            .read(cx)
            .git
            .detailed_comparison
            .as_ref()
            .expect("two-rev diff");
        assert_eq!(
            (d.base_oid.as_str(), d.head_oid.as_str()),
            (c_root.as_str(), c_large.as_str())
        );
        assert_eq!(
            d.comparison.paths.iter().cloned().collect::<BTreeSet<_>>(),
            exp_two_rev
        );
        assert!(window.try_find("git-compare-sides").is_some());
    });

    assert_eq!(capture_builds(&bench, cx), builds_before);
    assert_eq!(
        WorktreeFingerprint::capture(fx.path(), &["src/beta.rs", "p1.txt"]),
        fp_before
    );
}

#[gpui_kit::test]
fn refresh_after_changed_ref_preserves_selection_and_recovers_from_rewritten_ref(
    cx: &mut TestAppContext,
) {
    let fx = GitFixture::new("refresh-local");
    fx.write("notes.txt", b"v1\n");
    let _c1 = fx.commit("First", 1_700_030_100);
    fx.write("dir/keep.rs", b"pub fn keep() {}\n");
    let c2 = fx.commit("Keep selected", 1_700_030_200);

    git_ok(fx.path(), &["checkout", "-b", "feature"], &[]);
    fx.write("feat.txt", b"feature\n");
    let f1 = fx.commit("Feature tip", 1_700_030_250);

    git_ok(fx.path(), &["checkout", "main"], &[]);
    fx.write("notes.txt", b"v2\n");
    let c3 = fx.commit("Main tip", 1_700_030_300);
    fx.write("dirty.txt", b"unsaved\n");

    let bench = Bench::open(WIDE, cx);
    let builds_before = capture_builds(&bench, cx);
    let src = open_local(&bench, fx.path(), cx);

    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c2), true, window, cx);
            app.git_toggle_file("dir/keep.rs", window, cx);
            app.git_toggle_files(window, cx);
        });
    });
    settle(&bench, cx);

    // Externally advance main via plumbing without touching the working tree.
    let tree = git_ok(fx.path(), &["rev-parse", &format!("{c3}^{{tree}}")], &[]);
    let c4 = git_ok(
        fx.path(),
        &["commit-tree", &tree, "-p", &c3, "-m", "Refreshed C4_MARKER"],
        &[
            ("GIT_AUTHOR_DATE", "1700030400 +0000"),
            ("GIT_COMMITTER_DATE", "1700030400 +0000"),
        ],
    );
    git_ok(fx.path(), &["update-ref", "refs/heads/main", &c4], &[]);

    bench.with(cx, |_, window, cx| window.press("cmd-r", cx));
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        let s = app.read(cx);
        assert_eq!(s.git.source().unwrap().tip, c4);
        assert_eq!(s.git.refresh_outcome, Some(RefreshOutcome::Preserved));
        assert_eq!(
            (
                s.git.location.key.as_str(),
                s.git.location.tab,
                s.git.location.files_open
            ),
            (commit_key(&c2).as_str(), Tab::Details, false)
        );
        assert!(s.git.location.expanded_files.contains("dir/keep.rs"));
    });

    run_search(&bench, "C4_MARKER", cx);
    bench.with(cx, |app, window, cx| {
        assert_eq!(app.read(cx).palette.hit_keys(), vec![commit_key(&c4)]);
        window.press("escape", cx);
    });
    settle(&bench, cx);

    // Read-only ref switch to feature must not modify HEAD on disk; rewinding feature past f1
    // clears stale comparison and offers surviving ancestor c2.
    let head_disk = fs::read_to_string(fx.path().join(".git/HEAD")).unwrap();
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.git_select_ref(&src, "refs/heads/feature", window, cx)
        });
    });
    settle(&bench, cx);
    assert_eq!(
        fs::read_to_string(fx.path().join(".git/HEAD")).unwrap(),
        head_disk
    );

    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&f1), true, window, cx)
        });
    });
    settle(&bench, cx);
    git_ok(fx.path(), &["update-ref", "refs/heads/feature", &c2], &[]);
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| app.git_refresh(window, cx));
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        let s = app.read(cx);
        assert!(s.git.comparison.is_none() && s.git.detailed_comparison.is_none());
        assert_eq!(
            s.git.refresh_outcome,
            Some(RefreshOutcome::Removed {
                key: commit_key(&f1),
                nearest_ancestor: Some(commit_key(&c2)),
            })
        );
        window.click("git-status-recovery", cx);
    });
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        assert_eq!(app.read(cx).git.location.key, commit_key(&c2));
    });
    assert_eq!(
        fs::read_to_string(fx.path().join("dirty.txt")).unwrap(),
        "unsaved\n"
    );
    assert_eq!(capture_builds(&bench, cx), builds_before);
}

#[gpui_kit::test]
fn navigate_and_back_forward_restore_local_git_and_compute_locations(cx: &mut TestAppContext) {
    let fx = GitFixture::new("nav-local");
    fx.write("a.rs", b"fn a() {}\n");
    let c1 = fx.commit("Nav one", 1_700_040_100);
    fx.write("b.rs", b"fn b() {}\n");
    let c2 = fx.commit("Nav two", 1_700_040_200);
    fx.write("c.rs", b"fn c() {}\n");
    let c3 = fx.commit("Nav three", 1_700_040_300);

    let fp = WorktreeFingerprint::capture(fx.path(), &["a.rs", "b.rs", "c.rs"]);
    let bench = Bench::open(WIDE, cx);
    let builds_before = capture_builds(&bench, cx);
    let src = open_local(&bench, fx.path(), cx);

    // c2 Details + collapsed files + zoom -> Decisions -> c1 Details -> Search jump to Compute.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c2), true, window, cx);
            app.git_toggle_files(window, cx);
        });
        window.press("cmd-=", cx);
    });
    settle(&bench, cx);
    let c2_zoom = bench.with(cx, |app, _, cx| app.read(cx).graph.camera(cx).zoom);

    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.git_lens(Lens::Decisions, window, cx);
            app.select_git(&commit_key(&c1), true, window, cx);
        });
    });
    settle(&bench, cx);

    run_search(&bench, "Mac mini", cx);
    bench.with(cx, |_, window, cx| window.press("enter", cx));
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        assert!(!app.read(cx).git.active);
        assert_eq!(
            app.read(cx).host().read(cx).view(),
            View::Machine("mac-mini".into())
        );
    });

    // Back 3 times restores c1 Decisions -> c2 Decisions -> c2 Commits with disclosures & zoom.
    for (exp_key, exp_lens) in [
        (&c1, Lens::Decisions),
        (&c2, Lens::Decisions),
        (&c2, Lens::Commits),
    ] {
        bench.with(cx, |_, window, cx| window.press("cmd-[", cx));
        settle(&bench, cx);
        bench.with(cx, |app, _, cx| {
            let s = app.read(cx);
            assert!(s.git.active);
            assert_eq!(
                (
                    s.git.location.source.as_str(),
                    s.git.location.key.as_str(),
                    s.git.location.lens,
                    s.git.location.tab
                ),
                (
                    src.as_str(),
                    commit_key(exp_key).as_str(),
                    exp_lens,
                    Tab::Details
                )
            );
        });
    }
    bench.with(cx, |app, _, cx| {
        let s = app.read(cx);
        assert!(!s.git.location.files_open);
        assert!((s.graph.camera(cx).zoom - c2_zoom).abs() < 1e-3);
        assert!(s.forward_len() >= 3);
    });

    // Forward -> deliberate jump clears Forward -> Escape drops Details to History.
    bench.with(cx, |_, window, cx| window.press("cmd-]", cx));
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        assert_eq!(app.read(cx).git.location.lens, Lens::Decisions);
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c3), true, window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        assert_eq!(
            (
                app.read(cx).git.location.key.as_str(),
                app.read(cx).forward_len()
            ),
            (commit_key(&c3).as_str(), 0)
        );
        window.press("escape", cx);
    });
    settle(&bench, cx);
    bench.with(cx, |app, _, cx| {
        assert_eq!(
            (
                app.read(cx).git.location.tab,
                app.read(cx).git.location.key.as_str()
            ),
            (Tab::History, commit_key(&c3).as_str())
        );
    });

    assert_eq!(capture_builds(&bench, cx), builds_before);
    assert_eq!(
        WorktreeFingerprint::capture(fx.path(), &["a.rs", "b.rs", "c.rs"]),
        fp
    );
}

#[gpui_kit::test]
fn revoke_one_worktree_with_pending_search_purges_counts_excerpts_and_stale_targets(
    cx: &mut TestAppContext,
) {
    let fx = GitFixture::new("wt-keep");
    fx.write("shared/common.rs", b"pub fn shared() {}\n");
    let c_shared = fx.commit("Shared workspace anchor", 1_700_050_100);

    let wt_rev = fx.add_worktree("wt-revoke", "confidential", &c_shared);
    fx.write("keep/public.rs", b"pub fn public_api() {}\n");
    let c_keep = fx.commit("Public mainline change", 1_700_050_200);

    write_bytes(
        &wt_rev,
        "vault/top_secret.rs",
        b"pub const C: &str = \"CANARY_8841\";\n",
    );
    let c_secret = commit_in(
        &wt_rev,
        "CONFIDENTIAL_CANARY_EXCERPT_8841\n\nBody excerpt canary 8841",
        1_700_050_300,
    );

    let fp_keep = WorktreeFingerprint::capture(fx.path(), &["shared/common.rs", "keep/public.rs"]);
    let fp_rev =
        WorktreeFingerprint::capture(&wt_rev, &["shared/common.rs", "vault/top_secret.rs"]);

    let bench = Bench::open(WIDE, cx);
    let builds_before = capture_builds(&bench, cx);
    let src_keep = open_local(&bench, fx.path(), cx);
    let src_rev = open_local(&bench, &wt_rev, cx);
    wait_path_index(&bench, &src_keep, cx);
    wait_path_index(&bench, &src_rev, cx);

    // Import local evidence with a distinct excerpt into `src_rev`.
    let repo_rev = bench.with(cx, |app, _, cx| {
        app.read(cx)
            .git
            .source_arc(&src_rev)
            .unwrap()
            .repository
            .clone()
    });
    let ev_path = fx.root().join("evidence.json");
    let ev_json = serde_json::json!({
        "format": LOCAL_EVIDENCE_IMPORT_FORMAT_V1,
        "repository": repo_rev,
        "source_id": src_rev,
        "observation_version": 1,
        "provider": "local-audit",
        "evidence": [{
            "id": "review:vault-7729",
            "kind": "review",
            "label": "Vault review #7729",
            "subject": "Vault review",
            "status": "approved",
            "summary": "REVOKED_EVIDENCE_EXCERPT_7729",
            "excerpt": "REVOKED_EVIDENCE_EXCERPT_7729 restricted note",
            "at": "2026-12-30T10:00:00Z",
            "at_kind": "reviewed",
            "source": "local://audit/7729",
            "author": "auditor",
            "commit": c_secret
        }],
        "links": [{
            "source_id": "review:vault-7729",
            "target_id": commit_key(&c_secret),
            "relation": "reviews",
            "evidence_url": "local://audit/7729"
        }]
    });
    fs::write(&ev_path, ev_json.to_string()).unwrap();
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            assert_eq!(app.git_import_evidence(ev_path, window, cx).unwrap(), 1)
        });
    });
    settle(&bench, cx);

    // Cache a collapsed folder in Inspector for `src_rev` and place `src_rev` in BOTH Back & Forward.
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| {
            app.select_git(&commit_key(&c_secret), true, window, cx)
        });
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        window.click("git-folder-vault", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).inspector.is_folder_expanded(
            &src_rev,
            &commit_key(&c_secret),
            "vault"
        ));
        app.update(cx, |app, cx| {
            app.jump(&src_keep, &commit_key(&c_keep), None, window, cx);
            app.jump(&src_rev, &commit_key(&c_secret), None, window, cx);
            assert!(app.navigate_back(window, cx));
        });
    });
    settle(&bench, cx);

    // Verify counts & excerpts BEFORE revoke with search pinned.
    bench.with(cx, |_, window, cx| {
        window.press("cmd-k", cx);
        window.render_frame(cx);
        window.click("search-pin", cx);
        window.render_frame(cx);
    });
    run_search(&bench, "Shared workspace anchor", cx);
    bench.with(cx, |app, _, cx| {
        assert_eq!(app.read(cx).palette.hit_scoped_keys().len(), 2);
        assert!(matches!(
            app.read(cx).palette.status(),
            SearchOverallStatus::Ready { hits: 2, .. }
        ));
    });
    run_search(&bench, "REVOKED_EVIDENCE_EXCERPT_7729", cx);
    bench.with(cx, |app, _, cx| {
        assert_eq!(app.read(cx).palette.hit_keys(), vec!["review:vault-7729"]);
    });

    // Start a PENDING search for `src_rev`'s canary excerpt, then revoke BEFORE settling.
    type_search_pending(&bench, "CONFIDENTIAL_CANARY_EXCERPT_8841", cx);
    bench.with(cx, |app, window, cx| {
        assert!(matches!(
            app.read(cx).palette.status(),
            SearchOverallStatus::Indexing { .. }
        ));
        let gen_before = app.read(cx).palette.generation();
        app.update(cx, |app, cx| app.git_revoke_source(&src_rev, window, cx));
        assert!(app.read(cx).palette.generation() > gen_before);
        assert!(
            app.read(cx)
                .palette
                .hit_scoped_keys()
                .iter()
                .all(|k| k.source_id != src_rev)
        );
    });
    settle(&bench, cx);

    // Purged: sources, path index, search hits/counts/excerpts, jump, Back/Forward.
    bench.with(cx, |app, window, cx| {
        let s = app.read(cx);
        assert!(s.git.revoked_sources.contains(&src_rev));
        assert!(s.git.sources.iter().all(|x| x.id != src_rev));
        assert!(!s.git.path_indexes.contains_key(&src_rev));
        assert!(!s.git.path_index_coverage.contains_key(&src_rev));
        assert!(s.palette.hit_scoped_keys().is_empty());
        assert_eq!(s.palette.status(), SearchOverallStatus::NoMatch);
        assert!(window.try_find("search-empty").is_some());
    });
    for q in ["REVOKED_EVIDENCE_EXCERPT_7729", "top_secret.rs"] {
        run_search(&bench, q, cx);
        bench.with(cx, |app, window, cx| {
            assert!(
                app.read(cx).palette.hit_scoped_keys().is_empty(),
                "leaked `{q}`"
            );
            assert_eq!(app.read(cx).palette.status(), SearchOverallStatus::NoMatch);
            assert!(window.try_find("search-empty").is_some());
        });
    }
    run_search(&bench, "Shared workspace anchor", cx);
    bench.with(cx, |app, _, cx| {
        assert_eq!(
            app.read(cx).palette.hit_scoped_keys(),
            vec![ScopedKey {
                source_id: src_keep.clone(),
                key: commit_key(&c_shared)
            }]
        );
        assert_eq!(
            app.read(cx).palette.status(),
            SearchOverallStatus::Ready {
                hits: 1,
                ambiguous: false
            }
        );
    });

    // Direct jump refused; Back and Forward never revisit `src_rev`.
    bench.with(cx, |app, window, cx| {
        let before = app.read(cx).git.location.clone();
        assert!(!app.update(cx, |app, cx| app.jump(
            &src_rev,
            &commit_key(&c_secret),
            None,
            window,
            cx
        )));
        assert_eq!(app.read(cx).git.location, before);
    });
    for forward in [false, true] {
        for _ in 0..10 {
            let moved = bench.with(cx, |app, window, cx| {
                app.update(cx, |app, cx| {
                    if forward {
                        app.navigate_forward(window, cx)
                    } else {
                        app.navigate_back(window, cx)
                    }
                })
            });
            if !moved {
                break;
            }
            settle(&bench, cx);
            bench.with(cx, |app, _, cx| {
                let s = app.read(cx);
                assert!(!s.git.active || s.git.location.source != src_rev);
            });
        }
    }

    // Remaining worktree still works; then revoking the last source clears active diff + caches.
    bench.with(cx, |app, window, cx| {
        assert!(app.update(cx, |app, cx| app.jump(
            &src_keep,
            &commit_key(&c_keep),
            None,
            window,
            cx
        )));
    });
    settle(&bench, cx);
    bench.with(cx, |app, window, cx| {
        assert_eq!(
            app.read(cx)
                .git
                .detailed_comparison
                .as_ref()
                .unwrap()
                .comparison
                .paths,
            vec!["keep/public.rs"]
        );
        app.update(cx, |app, cx| app.git_revoke_source(&src_keep, window, cx));
    });
    settle(&bench, cx);

    bench.with(cx, |app, _, cx| {
        let s = app.read(cx);
        assert!(
            s.git.sources.is_empty()
                && s.git.comparison.is_none()
                && s.git.detailed_comparison.is_none()
        );
        assert!(s.palette.hit_scoped_keys().is_empty());
        assert!(
            s.inspector
                .is_folder_expanded(&src_rev, &commit_key(&c_secret), "vault"),
            "inspector cached state for revoked source must be purged"
        );
        assert!(
            s.graph.rows().is_empty() && !s.graph.has_visible_node(&commit_key(&c_keep), cx),
            "graph retained rows/nodes must be cleared when last source is revoked"
        );
    });

    assert_eq!(capture_builds(&bench, cx), builds_before);
    assert_eq!(
        WorktreeFingerprint::capture(fx.path(), &["shared/common.rs", "keep/public.rs"]),
        fp_keep
    );
    assert_eq!(
        WorktreeFingerprint::capture(&wt_rev, &["shared/common.rs", "vault/top_secret.rs"]),
        fp_rev
    );
}
