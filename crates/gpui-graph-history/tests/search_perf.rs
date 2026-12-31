//! Warm search performance and scale checks using actual repository data (§10)
//! plus the 41,356-commit Zed scale reference and 1,000-agent stress case (§8, Test H).
//!
//! Timing figures are reported as measurements; proposed §10 release budgets are not
//! hard-asserted against unoptimized debug CI builds.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_graph_history::example;
use gpui_graph_history::local::Repository;
use gpui_graph_history::model::{Commit, Comparison, Ref, Snapshot};
use gpui_graph_history::search::{
    AllowedScopes, EvidenceSearchProvider, GitSearchProvider, OidFormat, RecordProviderBuilder,
    SearchEngine, SearchKind, SearchRecord, SearchSession, SourceDescriptor, SourceOrigin,
};

fn percentile(sorted: &[Duration], pct: f64) -> Duration {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
fn warm_queries_on_actual_local_repository_and_zed_example_measure_and_verify() {
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();
    let mut queries: Vec<String> = vec![
        "9bf75d5".into(),
        "#63322".into(),
        "\"expanded folders\"".into(),
        "git_graph.rs".into(),
        "type:commit 0943bcb".into(),
        "path:crates/multi_buffer 0dd09b6".into(),
        "Cargo.toml".into(),
    ];

    // Load actual local repository when `.git` is present (gracefully skipped in source tarballs).
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent);
    if let Some(root) = repo_root
        && let Ok(repo) = Repository::open(root)
        && let Ok(mut snapshot) = repo.snapshot(None, None)
        && !snapshot.commits.is_empty()
    {
        let sample_oids: Vec<String> = snapshot
            .commits
            .iter()
            .rev()
            .take(15)
            .map(|c| c.oid.clone())
            .collect();
        for oid in &sample_oids {
            if let Ok(cmp) = repo.compare(oid, None, 16 * 1024)
                && let Some(commit) = snapshot.commits.iter_mut().find(|c| c.oid == *oid)
            {
                commit.comparisons.push(cmp);
            }
        }
        snapshot.rebuild_index();

        let head_oid = snapshot.tip.clone();
        let head_prefix = head_oid[..7.min(head_oid.len())].to_string();
        let first_word = snapshot
            .commits
            .last()
            .and_then(|c| {
                c.git_subject
                    .split(|ch: char| !ch.is_ascii_alphanumeric())
                    .find(|w| w.len() >= 4)
            })
            .unwrap_or("graph")
            .to_string();

        let local_source = SourceDescriptor {
            id: repo.id().to_string(),
            label: format!("{} (local)", repo.repository_name()),
            origin: SourceOrigin::Local,
            repository: Some(repo.repository_name().to_string()),
            oid_format: OidFormat::Sha1,
        };
        engine.register(Arc::new(GitSearchProvider::from_snapshot(
            "git:local:actual",
            local_source.clone(),
            Arc::new(snapshot),
        )));
        allowed.allow_source(local_source.id.clone());
        allowed.current_source = Some(local_source.id);

        queries.push(head_prefix);
        queries.push(head_oid);
        queries.push(first_word);
    }

    let zed_snaps: Vec<Arc<_>> = example::windows(true).into_iter().map(Arc::new).collect();
    let zed_source = SourceDescriptor::new(
        "example:zed",
        "Zed example",
        SourceOrigin::Sample,
        Some("zed-industries/zed".into()),
    );
    engine.register(Arc::new(GitSearchProvider::new(
        "git:example:zed",
        zed_source.clone(),
        zed_snaps.clone(),
    )));
    engine.register(Arc::new(EvidenceSearchProvider::new(
        "ev:example:zed",
        zed_source,
        zed_snaps,
    )));
    allowed.allow_source("example:zed");

    // Warm-up pass
    for q in &queries {
        let _ = engine.search(q, &allowed, 50);
    }

    // Measure >= 100 warm queries (§10)
    let rounds = 100usize.div_ceil(queries.len()).max(1);
    let mut timings = Vec::with_capacity(rounds * queries.len());
    for round in 0..rounds {
        for q in &queries {
            let start = Instant::now();
            let res = engine.search(q, &allowed, 50);
            timings.push(start.elapsed());
            if round == 0 {
                assert!(
                    !res.hits.is_empty(),
                    "expected hit on actual-data query `{q}`"
                );
            }
        }
    }

    timings.sort();
    let p50 = percentile(&timings, 0.50);
    let p95 = percentile(&timings, 0.95);
    let max = *timings.last().unwrap();
    eprintln!(
        "actual-data warm search ({} queries): p50={:?}, p95={:?}, max={:?}",
        timings.len(),
        p50,
        p95,
        max
    );
}

#[test]
fn zed_scale_41356_commits_warm_search_measures_and_verifies_all_query_shapes() {
    // Mirrors §8 scale reference (41,356 reachable commits) with realistic vocabulary & paths.
    const TOTAL: usize = 41_356;
    let subjects = [
        "git_ui: Preserve selected commit across graph refreshes",
        "editor: Highlight changed hunks in side-by-side diff gutter",
        "multi_buffer: Re-anchor selection after excerpt reload",
        "agent_ui: Stream receipt status and tool cancellation",
        "gpui: Batch small monochrome quads in atlas renderer",
        "workspace: Persist split drawer width and dock state",
        "project: Reuse commit-graph index for changed paths",
        "search: Rank exact identifier matches ahead of body mentions",
    ];
    let authors = [
        "benbrandt",
        "cole-miller",
        "as-cii",
        "nathansobo",
        "Jason-Shen2",
    ];
    let files = [
        "crates/git_ui/src/git_graph.rs",
        "crates/editor/src/editor.rs",
        "crates/multi_buffer/src/multi_buffer.rs",
        "crates/agent_ui/src/thread_view.rs",
        "crates/gpui/src/platform/mac/metal_renderer.rs",
        "crates/workspace/src/workspace.rs",
        "crates/project/src/git_store.rs",
        "crates/search/src/project_search.rs",
    ];

    let mut commits = Vec::with_capacity(TOTAL);
    let mut prev_oid = "0000000000000000000000000000000000000000".to_string();
    for i in 0..TOTAL {
        let oid = format!("{i:08x}a1b2c3d4e5f60718293a4b5c6d7e8f90");
        let subj = format!("{} (#{})", subjects[i % subjects.len()], 10_000 + i);
        // Cycle across all 8 files across every 4th commit (i=8 -> files[2] = multi_buffer.rs).
        let paths = if i % 4 == 0 {
            vec![files[(i / 4) % files.len()].to_string()]
        } else {
            Vec::new()
        };
        let comparisons = if paths.is_empty() {
            Vec::new()
        } else {
            vec![Comparison::from_paths(prev_oid.clone(), paths, 24, 6)]
        };
        commits.push(Commit {
            oid: oid.clone(),
            tree: format!("{i:08x}99999999999999999999999999999999"),
            git_subject: subj.clone(),
            label: subj,
            author_display: authors[i % authors.len()].to_string(),
            committed_at: format!(
                "2026-11-{:02}T{:02}:{:02}:00Z",
                1 + (i % 28),
                (i / 60) % 24,
                i % 60
            ),
            authored_at: "2026-11-01T00:00:00Z".into(),
            message: String::new(),
            parents: vec![prev_oid],
            comparisons,
            ..Default::default()
        });
        prev_oid = oid;
    }

    let snap = Arc::new(Snapshot {
        id: "scale:41356".into(),
        repository: "zed-industries/zed".into(),
        title: "Scale benchmark (test data)".into(),
        tip: prev_oid.clone(),
        refs: vec![Ref::new("refs/heads/main", prev_oid)],
        commits,
        ..Default::default()
    });

    let cold_start = Instant::now();
    let provider = Arc::new(GitSearchProvider::from_snapshot(
        "git:scale",
        SourceDescriptor::new(
            "scale:zed-41k",
            "Scale 41k (test data)",
            SourceOrigin::Test,
            Some("zed-industries/zed".into()),
        ),
        snap,
    ));
    let cold_build = cold_start.elapsed();

    let mut engine = SearchEngine::new();
    engine.register(provider);
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("scale:zed-41k");

    // 100 warm queries covering OID prefixes, full OIDs, text tokens, phrases, paths, refs.
    let target_mid = format!("{:08x}", 20_500usize);
    let target_full = format!("{:08x}a1b2c3d4e5f60718293a4b5c6d7e8f90", 41_000usize);
    let queries = [
        target_mid.as_str(),
        target_full.as_str(),
        "00001234",
        "git_graph.rs",
        "metal_renderer.rs",
        "type:commit atlas renderer",
        "\"side-by-side diff\"",
        "path:crates/multi_buffer 00000008",
        "type:ref main",
        "benbrandt receipt",
    ];

    for q in &queries {
        let _ = engine.search(q, &allowed, 50);
    }

    let mut timings = Vec::with_capacity(100);
    for round in 0..10 {
        for q in &queries {
            let start = Instant::now();
            let res = engine.search(q, &allowed, 50);
            timings.push(start.elapsed());
            if round == 0 {
                assert!(!res.hits.is_empty(), "expected hits on 41k query `{q}`");
            }
        }
    }

    // Verify exact path+OID filter hit on commit #8 (`00000008...` touching `crates/multi_buffer/...`).
    let mb_res = engine.search("path:crates/multi_buffer 00000008", &allowed, 10);
    assert_eq!(
        mb_res.hits[0].scoped_key.key,
        "commit:00000008a1b2c3d4e5f60718293a4b5c6d7e8f90"
    );

    timings.sort();
    let p50 = percentile(&timings, 0.50);
    let p95 = percentile(&timings, 0.95);
    let max = *timings.last().unwrap();
    eprintln!(
        "41,356-commit scale search: cold_build={:?}, warm(100) p50={:?}, p95={:?}, max={:?}",
        cold_build, p50, p95, max
    );
}

#[test]
fn thousand_agent_stress_with_two_checkouts_and_live_revocation() {
    // Mirrors §8 / Test H stress case: 1,000 simulated agent identities + two checkouts on same branch + revocation.
    let shared_tip = "feedface00000000000000000000000000000001";
    let make_checkout = |id: &str| {
        Arc::new(Snapshot {
            id: id.to_string(),
            repository: "acme/fleet".into(),
            tip: shared_tip.into(),
            refs: vec![Ref::new("refs/heads/main", shared_tip)],
            commits: vec![Commit {
                oid: shared_tip.into(),
                tree: "1111111111111111111111111111111111111111".into(),
                git_subject: "Shared branch tip across two checkouts".into(),
                label: "Shared branch tip".into(),
                author_display: "bot".into(),
                committed_at: "2026-12-30T10:00:00Z".into(),
                authored_at: "2026-12-30T10:00:00Z".into(),
                parents: Vec::new(),
                ..Default::default()
            }],
            ..Default::default()
        })
    };

    let mut compute_builder = RecordProviderBuilder::new(
        "stress:agents",
        SourceDescriptor::new(
            "stress:agents",
            "1000 Simulated Agents (test data)",
            SourceOrigin::Test,
            None,
        ),
    );
    for i in 0..1_000 {
        let accessible = i != 999; // 1 restricted agent record
        compute_builder = compute_builder.record(
            SearchRecord::compute_run(
                "stress:agents",
                format!("agent-run-{i:04}"),
                format!("Agent worker {i:04} retry pipeline"),
                format!("rig-{:02} · branch task-{i:04}", i % 16),
                format!("Simulated parallel fork attempt {i}"),
            )
            .with_accessible(accessible),
        );
    }

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(compute_builder.build()));
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:wt1",
        SourceDescriptor::new(
            "local:/work/wt1",
            "wt1",
            SourceOrigin::Local,
            Some("acme/fleet".into()),
        ),
        make_checkout("wt1"),
    )));
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:wt2",
        SourceDescriptor::new(
            "local:/work/wt2",
            "wt2",
            SourceOrigin::Local,
            Some("acme/fleet".into()),
        ),
        make_checkout("wt2"),
    )));

    let mut allowed = AllowedScopes::default();
    allowed.allow_source("stress:agents");
    allowed.allow_source("local:/work/wt1");
    allowed.allow_source("local:/work/wt2");

    // Two checkouts on same branch stay distinct: commit hits tie at top tier (ambiguous choice),
    // while `type:commit feedface` isolates strictly the two commit hits.
    let mut session = SearchSession::new(allowed);
    session.open();
    session.run_sync(&engine, "feedface", 20);
    assert!(session.is_ambiguous());
    let ambiguous_commits: BTreeSet<&str> = session
        .ambiguous_candidates()
        .iter()
        .filter(|h| h.kind == SearchKind::Commit)
        .map(|h| h.scoped_key.source_id.as_str())
        .collect();
    assert_eq!(
        ambiguous_commits,
        BTreeSet::from(["local:/work/wt1", "local:/work/wt2"])
    );

    session.run_sync(&engine, "type:commit feedface", 20);
    assert_eq!(session.hits().len(), 2);
    assert!(session.is_ambiguous());

    // Restricted agent #999 is invisible; accessible agent #0420 is found accurately.
    session.run_sync(&engine, "agent-run-0999", 20);
    assert!(session.hits().is_empty());

    let start = Instant::now();
    session.run_sync(&engine, "agent-run-0420", 20);
    let elapsed = start.elapsed();
    assert_eq!(session.hits().len(), 1);
    assert_eq!(session.hits()[0].scoped_key.key, "run:agent-run-0420");
    eprintln!("1,000-agent stress lookup elapsed={:?}", elapsed);

    // Revoke the 1,000-agent source while search is open -> immediate purge.
    session.revoke_source("stress:agents");
    assert!(session.hits().is_empty());
}
