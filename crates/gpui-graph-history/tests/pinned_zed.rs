//! Optional acceptance check against the public Zed revision in the 1.0 handoff.
//! Exercise the same indexed snapshot the app consumes, including parsed Git messages.
use std::{collections::HashSet, path::PathBuf, process::Command};

use gpui_graph_history::{example, local::Repository};

const PIN: &str = "a83ce67129ca2ba66addf5f5707cd2aa775f9f5b";

#[test]
#[ignore = "set ZED_REPOSITORY to a complete local clone containing the target revision"]
fn full_snapshot_has_exact_ordered_ancestry_and_keeps_proposals_separate() {
    let root = PathBuf::from(std::env::var_os("ZED_REPOSITORY").expect("set ZED_REPOSITORY"));
    let repo = Repository::open(&root).unwrap();
    let boundaries = repo.boundaries().unwrap();
    assert!(!boundaries.is_shallow && boundaries.shallow_roots.is_empty());
    assert!(!boundaries.is_partial_clone);
    assert!(boundaries.replace_refs.is_empty());
    let snapshot = repo.snapshot(Some(PIN), None).unwrap();
    assert_eq!(snapshot.tip, PIN);
    assert_eq!(snapshot.commits.len(), 41_356);
    assert!(snapshot.boundary_parents.is_empty());
    let oracle = Command::new("git")
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["--no-replace-objects", "rev-list", "--parents", PIN])
        .output()
        .unwrap();
    assert!(oracle.status.success());
    let parents = String::from_utf8(oracle.stdout).unwrap();
    assert_eq!(parents.lines().count(), snapshot.commits.len());
    for line in parents.lines() {
        let mut ids = line.split_ascii_whitespace();
        let oid = ids.next().unwrap();
        let commit = snapshot.commit(oid).unwrap();
        assert_eq!(commit.oid, oid);
        assert!(ids.eq(commit.parents.iter()), "parent order at {oid}");
    }

    let mut seen = HashSet::new();
    for commit in &snapshot.commits {
        assert!(commit.parents.iter().all(|p| seen.contains(p)));
        assert!(seen.insert(&commit.oid), "duplicate {}", commit.oid);
    }
    let first_parent = std::iter::successors(snapshot.commit(PIN), |commit| {
        snapshot.commit(commit.parents.first()?)
    });
    assert_eq!(first_parent.count(), 27_797);

    let mut separate = Vec::new();
    for sample in example::windows(true) {
        for commit in sample.commits {
            if let Some(actual) = snapshot.commit(&commit.oid) {
                assert_eq!(actual.parents, commit.parents);
                assert_eq!(actual.tree, commit.tree);
                assert_eq!(actual.git_subject, commit.git_subject, "{}", commit.oid);
            } else {
                separate.push(commit.oid[..7].to_owned());
            }
        }
    }
    assert_eq!(separate, ["ace2932", "13fc525", "bf8152b"]);
}
