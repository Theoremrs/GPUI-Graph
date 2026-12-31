//! §8, §10, and §11 Test H scale, 1,000-agent stress, two-checkout isolation,
//! revocation, offline guarantee, and pinned Zed parity tests.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use gpui_graph_history::layout::{DEFAULT_MAX_VISIBLE_NODES, NodeKind, Rect, project};
use gpui_graph_history::local::{Repository, WalkOptions};
use gpui_graph_history::model::{
    Commit, Comparison, DecisionStatus, Evidence, Link, ObjectFormat, OriginKind, Provenance, Ref,
    RefKind, Snapshot, SourceKind, VisibilityScope, commit_key, validate_commit_dag,
};
use gpui_graph_history::navigation::{
    CameraState, Entry, Feature, FocusTarget, Lens, Location, NavigationHistory, RefreshOutcome,
    RequestGate, Transition, resolve_refresh,
};
use gpui_graph_history::search::{
    ActivationOutcome, AllowedScopes, EvidenceSearchProvider, GitSearchProvider, OidFormat,
    RecordProviderBuilder, ScopedKey, SearchEngine, SearchOverallStatus, SearchRecord,
    SearchSession, SourceDescriptor, SourceOrigin,
};

const ZED_PIN_OID: &str = "a83ce67129ca2ba66addf5f5707cd2aa775f9f5b";
const ZED_EXPECTED_REACHABLE: usize = 41_356;
const ZED_EXPECTED_FIRST_PARENT: usize = 27_797;
const DEFAULT_ZED_PIN_DIR: &str = "/private/tmp/gpui-graph-git.Rtg32j/zed";

/// Deterministic 40-char lowercase SHA-1 hex OID for test-only synthetic commits.
fn synthetic_oid(tag: u32, seq: u32) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ ((tag as u64) << 32) ^ (seq as u64);
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15 ^ ((seq as u64) << 24) ^ (tag as u64);
    let mut h3: u32 = 0x811c_9dc5 ^ tag.wrapping_mul(31) ^ seq;
    for _ in 0..4 {
        h1 = h1.wrapping_mul(0x100_0000_01b3) ^ (h2 >> 17);
        h2 = h2.wrapping_mul(0x517c_c1b7_2722_0a95) ^ (h1 >> 13);
        h3 = h3.wrapping_mul(0x0100_0193) ^ (h1 as u32);
    }
    format!("{h1:016x}{h2:016x}{h3:08x}")
}

/// Deterministic ISO-8601 timestamp progressing monotonically by minute.
fn synthetic_timestamp(minute_index: u32) -> String {
    let day = 1 + (minute_index / 1440) % 28;
    let rem = minute_index % 1440;
    let hour = rem / 60;
    let min = rem % 60;
    format!("2026-12-{day:02}T{hour:02}:{min:02}:00Z")
}

/// Summary of the generated synthetic 1,000-agent stress fixture (explicitly marked test data).
struct AgentFleetFixture {
    checkout_alpha: Snapshot,
    checkout_beta: Snapshot,
    agent_ids: BTreeSet<String>,
    shared_tip_oid: String,
    merge_oids: Vec<String>,
    three_parent_merge_oids: Vec<String>,
    unmerged_fork_oids: Vec<String>,
    retry_issue_ids: Vec<String>,
    alpha_only_excerpt_token: String,
}

/// Build a deterministic synthetic stress fixture containing:
/// - `agent_count` (1,000) distinct simulated agent identities (`agent-0000`..`agent-0999`)
/// - Parallel work waves (up to `wave_width` concurrent branches active per epoch)
/// - Forks (divergent proposal branches, unmerged fork heads, 2-parent and 3-parent merges)
/// - Retries (issues with closed/withdrawn/superseded/disputed attempts + final landed/reverted attempts)
/// - Two distinct checkout snapshots (`checkout:alpha`, `checkout:beta`) pointing at the exact same
///   `refs/heads/main` and tip OID, explicitly marked as test data.
fn build_simulated_agent_fleet(
    agent_count: usize,
    wave_count: usize,
    wave_width: usize,
) -> AgentFleetFixture {
    assert!(
        agent_count >= 1000,
        "§8 requires 1,000 simulated agent identities"
    );
    assert!(
        wave_width >= 4,
        "need parallel wave width >= 4 for forks & 3-parent merges"
    );

    let mut commits: Vec<Commit> = Vec::new();
    let mut refs: Vec<Ref> = Vec::new();
    let mut evidence: Vec<Evidence> = Vec::new();
    let mut links: Vec<Link> = Vec::new();
    let mut agent_ids: BTreeSet<String> = BTreeSet::new();
    let mut merge_oids: Vec<String> = Vec::new();
    let mut three_parent_merge_oids: Vec<String> = Vec::new();
    let mut unmerged_fork_oids: Vec<String> = Vec::new();
    let mut retry_issue_ids: Vec<String> = Vec::new();

    let mut seq = 0u32;
    let mut next_agent = 0usize;

    let mut take_agent = |agent_ids: &mut BTreeSet<String>| -> (String, String) {
        let id = next_agent % agent_count;
        next_agent += 1;
        let login = format!("agent-{id:04}");
        let display = format!("Agent {id:04} (test)");
        agent_ids.insert(login.clone());
        (login, display)
    };

    // Root commit
    let root_oid = synthetic_oid(1, seq);
    let root_tree = synthetic_oid(2, seq);
    let (root_login, root_display) = take_agent(&mut agent_ids);
    commits.push(Commit {
        oid: root_oid.clone(),
        tree: root_tree,
        git_subject: "test-data: initialize simulated 1000-agent repository".into(),
        label: "init simulated fleet".into(),
        author_display: root_display,
        login: Some(root_login),
        committed_at: synthetic_timestamp(seq),
        authored_at: synthetic_timestamp(seq),
        message: "Synthetic test data for §8 scale and agent concurrency stress.".into(),
        parents: Vec::new(),
        comparisons: vec![Comparison::from_paths(
            "",
            vec!["README.md".into(), "src/scheduler.rs".into()],
            42,
            0,
        )],
        comparisons_available: true,
        related_pr: None,
    });
    seq += 1;

    let mut trunk_oid = root_oid;

    for wave in 0..wave_count {
        // Trunk spine commits between waves so folded linear stretches (<= max_inline_expand) also occur.
        let spine_len = if wave == 0 { 12 } else { 3 };
        for spine in 0..spine_len {
            let oid = synthetic_oid(10, seq);
            let (login, display) = take_agent(&mut agent_ids);
            let path = format!("crates/worker_{}/src/lib.rs", (wave + spine) % 16);
            commits.push(Commit {
                oid: oid.clone(),
                tree: synthetic_oid(11, seq),
                git_subject: format!("wave {wave}: checkpoint {spine} by {login}"),
                label: format!("wave {wave} cp {spine}"),
                author_display: display,
                login: Some(login),
                committed_at: synthetic_timestamp(seq),
                authored_at: synthetic_timestamp(seq),
                message: format!("Synthetic spine commit in wave {wave}."),
                parents: vec![trunk_oid.clone()],
                comparisons: vec![Comparison::from_paths(trunk_oid.clone(), vec![path], 14, 3)],
                comparisons_available: true,
                related_pr: None,
            });
            trunk_oid = oid;
            seq += 1;
        }

        // Parallel work + forks off `fork_base`
        let fork_base = trunk_oid.clone();
        let mut branch_tips: Vec<String> = Vec::with_capacity(wave_width);
        let issue_num = 10_000 + wave as u64;
        let issue_id = format!("issue:{issue_num}");
        retry_issue_ids.push(issue_id.clone());

        evidence.push(Evidence {
            id: issue_id.clone(),
            kind: "issue".into(),
            label: format!("Task wave #{issue_num} parallel retry coordination"),
            subject: "concurrency".into(),
            status: "reported".into(),
            summary: format!(
                "Test-data issue tracking parallel agent forks and retries in wave {wave}."
            ),
            at: synthetic_timestamp(seq),
            at_kind: "reported".into(),
            source: "test-data/simulated-agent-fleet".into(),
            author: Some(format!("agent-{:04}", wave % agent_count)),
            commit: None,
            provider: "test-data".into(),
            provenance: Provenance {
                origin: OriginKind::LocalImport,
                source_label: "Synthetic test data".into(),
                content_available: true,
                observation_version: 1,
                ..Provenance::default()
            },
            visibility: VisibilityScope::Local,
            ..Evidence::default()
        });

        for lane in 0..wave_width {
            let mut parent = fork_base.clone();
            // Two commits per parallel agent attempt (initial + retry/fixup)
            for step in 0..2 {
                let oid = synthetic_oid(20 + lane as u32, seq);
                let (login, display) = take_agent(&mut agent_ids);
                let path = format!("crates/worker_{}/src/task_{lane}.rs", wave % 16);
                let pr_num = 50_000 + (wave * wave_width + lane) as u64;
                commits.push(Commit {
                    oid: oid.clone(),
                    tree: synthetic_oid(21 + lane as u32, seq),
                    git_subject: format!(
                        "wave {wave} fork {lane} retry {step}: {login} updates task_{lane}"
                    ),
                    label: format!("w{wave}-f{lane}-r{step}"),
                    author_display: display,
                    login: Some(login),
                    committed_at: synthetic_timestamp(seq),
                    authored_at: synthetic_timestamp(seq),
                    message: format!("Parallel attempt lane={lane} step={step} for {issue_id}."),
                    parents: vec![parent.clone()],
                    comparisons: vec![Comparison::from_paths(parent, vec![path], 22, 5)],
                    comparisons_available: true,
                    related_pr: Some(pr_num),
                });
                parent = oid;
                seq += 1;
            }
            branch_tips.push(parent.clone());

            // Retry disposition evidence: earlier lanes closed/withdrawn/superseded/disputed, last merged
            let pr_num = 50_000 + (wave * wave_width + lane) as u64;
            let pr_id = format!("pr:{pr_num}");
            let (status, reason) = match lane {
                0 => (DecisionStatus::ClosedWithoutExplanation.as_str(), None),
                1 => (
                    DecisionStatus::Superseded.as_str(),
                    Some("Superseded by subsequent parallel retry attempt.".to_string()),
                ),
                2 => (
                    DecisionStatus::Withdrawn.as_str(),
                    Some("Agent withdrew flaky attempt before merge.".to_string()),
                ),
                l if l + 1 == wave_width => (
                    DecisionStatus::Merged.as_str(),
                    Some("Accepted after passing verification.".to_string()),
                ),
                _ => (
                    DecisionStatus::Disputed.as_str(),
                    Some("Conflicting benchmark results under review.".to_string()),
                ),
            };
            evidence.push(Evidence {
                id: pr_id.clone(),
                kind: "proposal".into(),
                label: format!("Attempt #{pr_num} for wave {wave} lane {lane}"),
                subject: "agent".into(),
                status: status.into(),
                summary: format!("Simulated agent retry proposal {pr_id} ({status})."),
                at: synthetic_timestamp(seq),
                at_kind: "proposed".into(),
                source: "test-data/simulated-agent-fleet".into(),
                author: Some(format!(
                    "agent-{:04}",
                    (wave * wave_width + lane) % agent_count
                )),
                commit: Some(parent.clone()),
                reason,
                provider: "test-data".into(),
                provenance: Provenance {
                    origin: OriginKind::LocalImport,
                    source_label: "Synthetic test data".into(),
                    content_available: true,
                    observation_version: 1,
                    ..Provenance::default()
                },
                visibility: VisibilityScope::Local,
                ..Evidence::default()
            });
            links.push(Link {
                source_id: pr_id.clone(),
                target_id: issue_id.clone(),
                relation: "addresses".into(),
                evidence_url: String::new(),
                supporting_record: Some(pr_id.clone()),
                origin: OriginKind::LocalImport,
                visibility: VisibilityScope::Local,
                curated: false,
            });
            links.push(Link {
                source_id: pr_id,
                target_id: commit_key(&parent),
                relation: "implements".into(),
                evidence_url: String::new(),
                supporting_record: None,
                origin: OriginKind::LocalImport,
                visibility: VisibilityScope::Local,
                curated: false,
            });
        }

        // Leave lane 0 as an unmerged proposal fork ref; merge remaining branches back onto trunk
        // using alternating 2-parent and 3-parent merges so multi-parent merges are heavily exercised.
        let unmerged = branch_tips[0].clone();
        unmerged_fork_oids.push(unmerged.clone());
        refs.push(Ref {
            name: format!("refs/heads/fork/wave-{wave}-unmerged"),
            target: unmerged,
            kind: RefKind::Branch,
            tag_object: None,
            generation: 1,
            is_head: false,
        });

        let merge_oid = synthetic_oid(30, seq);
        let (login, display) = take_agent(&mut agent_ids);
        let parents = if wave % 2 == 0 {
            three_parent_merge_oids.push(merge_oid.clone());
            vec![
                trunk_oid.clone(),
                branch_tips[1].clone(),
                branch_tips[wave_width - 1].clone(),
            ]
        } else {
            vec![trunk_oid.clone(), branch_tips[wave_width - 1].clone()]
        };
        let comparisons: Vec<Comparison> = parents
            .iter()
            .enumerate()
            .map(|(p_idx, p_oid)| {
                Comparison::from_paths(
                    p_oid.clone(),
                    vec![format!("crates/worker_{}/src/merge_p{p_idx}.rs", wave % 16)],
                    (10 + p_idx * 7) as u64,
                    (2 + p_idx) as u64,
                )
            })
            .collect();
        commits.push(Commit {
            oid: merge_oid.clone(),
            tree: synthetic_oid(31, seq),
            git_subject: format!(
                "wave {wave}: integrate parallel work ({} parents)",
                parents.len()
            ),
            label: format!("merge wave {wave}"),
            author_display: display,
            login: Some(login),
            committed_at: synthetic_timestamp(seq),
            authored_at: synthetic_timestamp(seq),
            message: format!("Synthetic {}-parent merge for wave {wave}.", parents.len()),
            parents,
            comparisons,
            comparisons_available: true,
            related_pr: None,
        });
        merge_oids.push(merge_oid.clone());
        trunk_oid = merge_oid;
        seq += 1;
    }

    // Ensure every single one of the 1,000 simulated agents appears on at least one commit.
    while agent_ids.len() < agent_count {
        let oid = synthetic_oid(40, seq);
        let (login, display) = take_agent(&mut agent_ids);
        commits.push(Commit {
            oid: oid.clone(),
            tree: synthetic_oid(41, seq),
            git_subject: format!("agent roster verification commit by {login}"),
            label: format!("roster {login}"),
            author_display: display,
            login: Some(login),
            committed_at: synthetic_timestamp(seq),
            authored_at: synthetic_timestamp(seq),
            message: "Ensures all 1,000 simulated agent identities are present in history.".into(),
            parents: vec![trunk_oid.clone()],
            comparisons: vec![Comparison::from_paths(
                trunk_oid.clone(),
                vec!["crates/roster/src/agents.rs".into()],
                1,
                0,
            )],
            comparisons_available: true,
            related_pr: None,
        });
        trunk_oid = oid;
        seq += 1;
    }

    refs.push(Ref {
        name: "refs/heads/main".into(),
        target: trunk_oid.clone(),
        kind: RefKind::Branch,
        tag_object: None,
        generation: 1,
        is_head: true,
    });

    let alpha_only_excerpt_token = "alpha-confidential-revocation-canary-9917".to_string();
    let mut alpha_evidence = evidence.clone();
    alpha_evidence.push(Evidence {
        id: "review:alpha-canary".into(),
        kind: "review".into(),
        label: "Alpha checkout private review note".into(),
        subject: "review".into(),
        status: "approved".into(),
        summary: format!("Restricted review note containing {alpha_only_excerpt_token}."),
        excerpt: Some(format!("Excerpt: {alpha_only_excerpt_token}")),
        at: synthetic_timestamp(seq),
        at_kind: "reviewed".into(),
        source: "checkout:alpha".into(),
        author: Some("agent-0001".into()),
        commit: Some(trunk_oid.clone()),
        provider: "test-data".into(),
        provenance: Provenance {
            origin: OriginKind::LocalImport,
            source_label: "Alpha checkout test data".into(),
            content_available: true,
            observation_version: 1,
            ..Provenance::default()
        },
        visibility: VisibilityScope::Workspace,
        ..Evidence::default()
    });

    let build_checkout = |checkout_id: &str, checkout_title: &str, ev: Vec<Evidence>| -> Snapshot {
        let mut snap = Snapshot::new(
            checkout_id,
            "test-data/simulated-agent-fleet",
            checkout_title,
            trunk_oid.clone(),
            "refs/heads/main",
            commits.clone(),
        )
        .expect("synthetic agent fleet DAG must be valid");
        snap.refs = refs.clone();
        snap.evidence = ev;
        snap.links = links.clone();
        snap.generation = 1;
        snap.source.kind = SourceKind::Imported;
        snap.source.source_id = checkout_id.into();
        snap.source.repository = "test-data/simulated-agent-fleet".into();
        snap.source.worktree_id = Some(checkout_id.into());
        snap.source.visibility = VisibilityScope::Workspace;
        snap.rebuild_index();
        snap
    };

    let checkout_alpha = build_checkout(
        "checkout:alpha",
        "Simulated 1000-agent checkout alpha (test data)",
        alpha_evidence,
    );
    let checkout_beta = build_checkout(
        "checkout:beta",
        "Simulated 1000-agent checkout beta (test data)",
        evidence,
    );

    AgentFleetFixture {
        checkout_alpha,
        checkout_beta,
        agent_ids,
        shared_tip_oid: trunk_oid,
        merge_oids,
        three_parent_merge_oids,
        unmerged_fork_oids,
        retry_issue_ids,
        alpha_only_excerpt_token,
    }
}

fn register_checkout(engine: &mut SearchEngine, allowed: &mut AllowedScopes, snap: &Snapshot) {
    let descriptor = SourceDescriptor {
        id: snap.id.clone(),
        label: snap.title.clone(),
        origin: SourceOrigin::Test,
        repository: Some(snap.repository.clone()),
        oid_format: OidFormat::Sha1,
    };
    let snap_arc = Arc::new(snap.clone());
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        format!("git:{}", snap.id),
        descriptor.clone(),
        Arc::clone(&snap_arc),
    )));
    engine.register(Arc::new(EvidenceSearchProvider::new(
        format!("evidence:{}", snap.id),
        descriptor,
        vec![snap_arc],
    )));
    allowed.allow_source(snap.id.clone());
}

#[test]
fn simulated_1000_agents_topology_forks_retries_and_two_checkouts() {
    let fleet = build_simulated_agent_fleet(1000, 32, 6);

    assert_eq!(
        fleet.agent_ids.len(),
        1000,
        "must cover 1,000 distinct simulated agent identities"
    );
    assert!(fleet.checkout_alpha.commits.len() >= 1000);
    assert_eq!(fleet.checkout_alpha.tip, fleet.shared_tip_oid);
    assert_eq!(fleet.checkout_beta.tip, fleet.shared_tip_oid);
    assert_eq!(fleet.checkout_alpha.selected_ref, "refs/heads/main");
    assert_eq!(fleet.checkout_beta.selected_ref, "refs/heads/main");
    assert_ne!(
        fleet.checkout_alpha.id, fleet.checkout_beta.id,
        "two checkouts pointing at the same branch must keep distinct source identities"
    );
    assert!(
        fleet.checkout_alpha.title.contains("test data")
            && fleet.checkout_beta.title.contains("test data"),
        "synthetic stress fixtures must be explicitly marked as test data"
    );

    // Verify DAG validity, oldest-first parent order, multi-parent merges, and unmerged forks.
    validate_commit_dag(&fleet.checkout_alpha.commits, ObjectFormat::Sha1)
        .expect("1000-agent DAG must validate cleanly");
    let pos: HashMap<&str, usize> = fleet
        .checkout_alpha
        .commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.as_str(), i))
        .collect();
    for (idx, commit) in fleet.checkout_alpha.commits.iter().enumerate() {
        for parent in &commit.parents {
            let p_idx = pos[parent.as_str()];
            assert!(
                p_idx < idx,
                "parent {} (idx {p_idx}) must precede child {} (idx {idx})",
                parent,
                commit.oid
            );
        }
    }

    assert!(!fleet.merge_oids.is_empty());
    assert!(
        !fleet.three_parent_merge_oids.is_empty(),
        "must exercise 3-parent merges"
    );
    for oid in &fleet.three_parent_merge_oids {
        let commit = fleet.checkout_alpha.commit(oid).expect("merge exists");
        assert_eq!(commit.parents.len(), 3);
        assert_eq!(commit.comparisons.len(), 3);
    }

    // Unmerged fork tips must remain independent (never parents of any other commit).
    for unmerged_oid in &fleet.unmerged_fork_oids {
        assert!(
            fleet.checkout_alpha.children_of(unmerged_oid).is_empty(),
            "unmerged proposal fork {unmerged_oid} must not become a parent"
        );
    }

    // Retry chains have distinct dispositions linked to their anchor issue.
    assert_eq!(fleet.retry_issue_ids.len(), 32);
    let statuses: HashSet<DecisionStatus> = fleet
        .checkout_alpha
        .evidence
        .iter()
        .map(Evidence::decision_status)
        .collect();
    assert!(statuses.contains(&DecisionStatus::ClosedWithoutExplanation));
    assert!(statuses.contains(&DecisionStatus::Superseded));
    assert!(statuses.contains(&DecisionStatus::Withdrawn));
    assert!(statuses.contains(&DecisionStatus::Disputed));
    assert!(statuses.contains(&DecisionStatus::Merged));
}

#[test]
fn two_checkouts_same_branch_search_disambiguation_and_100_warm_queries() {
    let fleet = build_simulated_agent_fleet(1000, 32, 6);
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();
    register_checkout(&mut engine, &mut allowed, &fleet.checkout_alpha);
    register_checkout(&mut engine, &mut allowed, &fleet.checkout_beta);

    let mut session = SearchSession::new(allowed);
    session.open();

    // Searching the shared tip OID must surface BOTH checkouts separately and require choice (§5.3).
    let tip_prefix = &fleet.shared_tip_oid[..8];
    let status = session.run_sync(&engine, tip_prefix, 50);
    assert!(
        matches!(
            status,
            SearchOverallStatus::Ready {
                ambiguous: true,
                ..
            }
        ),
        "identical tip OID in two checkouts must be ambiguous, got {status:?}"
    );
    let sources: BTreeSet<&str> = session
        .hits()
        .iter()
        .map(|h| h.scoped_key.source_id.as_str())
        .collect();
    assert!(sources.contains("checkout:alpha"));
    assert!(sources.contains("checkout:beta"));

    // Bare Return on unresolved ambiguity must NOT silently jump.
    assert!(
        matches!(
            session.commit_activation(&engine, None),
            ActivationOutcome::Ambiguous { .. }
        ),
        "Return on unresolved two-checkout ambiguity must not jump silently"
    );

    // Explicit row selection resolves cleanly to the chosen checkout.
    let target = ScopedKey::new("checkout:beta", commit_key(&fleet.shared_tip_oid));
    assert!(session.select_key(&target));
    match session.commit_activation(&engine, None) {
        ActivationOutcome::Activated { hit, .. } => {
            assert_eq!(hit.scoped_key, target);
        }
        other => panic!("expected explicit activation on checkout:beta, got {other:?}"),
    }

    // Warm up then run 100 warm search queries across the 1,000-agent dataset offline.
    let queries: Vec<String> = (0..100)
        .map(|i| match i % 4 {
            0 => {
                let commit =
                    &fleet.checkout_alpha.commits[(i * 11) % fleet.checkout_alpha.commits.len()];
                commit.oid[..8].to_string()
            }
            1 => format!("agent-{:04}", (i * 9) % 1000),
            2 => format!("#{}", 10_000 + (i % 32)),
            _ => format!("path:crates/worker_{}", i % 16),
        })
        .collect();

    for q in queries.iter().take(10) {
        session.run_sync(&engine, q, 25);
    }

    let mut timings_ms = Vec::with_capacity(queries.len());
    let mut matched = 0usize;
    for q in &queries {
        let t0 = Instant::now();
        session.run_sync(&engine, q, 25);
        timings_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        if !session.hits().is_empty() {
            matched += 1;
        }
    }
    assert_eq!(
        matched,
        queries.len(),
        "every one of the 100 warm stress queries should find deterministic matches"
    );

    // Verify deterministic results under identical input.
    session.run_sync(&engine, &queries[0], 25);
    let first_keys: Vec<ScopedKey> = session
        .hits()
        .iter()
        .map(|h| h.scoped_key.clone())
        .collect();
    session.run_sync(&engine, &queries[0], 25);
    let second_keys: Vec<ScopedKey> = session
        .hits()
        .iter()
        .map(|h| h.scoped_key.clone())
        .collect();
    assert_eq!(first_keys, second_keys);

    timings_ms.sort_by(f64::total_cmp);
    let p95 = timings_ms
        [((timings_ms.len() as f64 * 0.95).ceil() as usize - 1).min(timings_ms.len() - 1)];
    eprintln!(
        "stress: 100 warm queries across 2x{} commits (1000 agents): p50={:.2}ms p95={:.2}ms",
        fleet.checkout_alpha.commits.len(),
        timings_ms[timings_ms.len() / 2],
        p95
    );
}

#[test]
fn revocation_with_open_search_purges_rows_counts_excerpts_and_stale_back_targets() {
    let fleet = build_simulated_agent_fleet(1000, 32, 6);
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();
    register_checkout(&mut engine, &mut allowed, &fleet.checkout_alpha);
    register_checkout(&mut engine, &mut allowed, &fleet.checkout_beta);

    // Also register a provider containing a restricted record (`accessible = false`) to verify
    // access control precedes counts, snippets, and suggestions (§5, Test H).
    let restricted_source = SourceDescriptor {
        id: "docs:restricted-test".into(),
        label: "Restricted test provider".into(),
        origin: SourceOrigin::Test,
        repository: None,
        oid_format: OidFormat::Sha1,
    };
    engine.register(Arc::new(
        RecordProviderBuilder::new("provider:restricted", restricted_source)
            .record(
                SearchRecord::opaque(
                    "provider:restricted",
                    "docs:restricted-test",
                    "doc:secret",
                    gpui_graph_history::search::SearchKind::Custom("document".into()),
                    "Classified canary schedule",
                    "Restricted test-only document",
                    "doc:secret",
                )
                .with_body("classified-body-snippet-8821")
                .with_accessible(false),
            )
            .build(),
    ));
    allowed.allow_source("docs:restricted-test");

    let mut session = SearchSession::new(allowed);
    session.open();

    // Restricted record must never leak in hits, counts, or excerpts.
    let secret_status = session.run_sync(&engine, "Classified canary schedule", 20);
    assert_eq!(secret_status, SearchOverallStatus::NoMatch);
    assert!(session.hits().is_empty());

    // Open search with the alpha-only review excerpt visible before revocation.
    let before = session.run_sync(&engine, &fleet.alpha_only_excerpt_token, 20);
    assert!(
        matches!(before, SearchOverallStatus::Ready { hits: 1, .. }),
        "before revocation, alpha excerpt should match; got {before:?}"
    );
    assert_eq!(session.hits()[0].scoped_key.source_id, "checkout:alpha");

    // Populate navigation Back/Forward stack across both checkouts and issue a pending request token.
    let mut nav: NavigationHistory<()> = NavigationHistory::new(Entry {
        feature: Feature::Git,
        git: Location::details(
            "checkout:beta",
            commit_key(&fleet.shared_tip_oid),
            Lens::Commits,
        ),
        camera: Some(CameraState::new(10.0, 20.0, 1.0)),
        focus: FocusTarget::GitDetails,
        ..Entry::default()
    });
    nav.navigate(
        Entry {
            feature: Feature::Git,
            git: Location::details("checkout:alpha", "review:alpha-canary", Lens::Decisions),
            camera: Some(CameraState::new(30.0, 40.0, 1.2)),
            focus: FocusTarget::GitDetails,
            ..Entry::default()
        },
        Transition::Deliberate,
    );
    nav.navigate(
        Entry {
            feature: Feature::Git,
            git: Location::details(
                "checkout:beta",
                commit_key(&fleet.merge_oids[0]),
                Lens::Commits,
            ),
            camera: Some(CameraState::new(50.0, 60.0, 0.9)),
            focus: FocusTarget::GitDetails,
            ..Entry::default()
        },
        Transition::Deliberate,
    );
    assert_eq!(nav.back_len(), 2);

    let mut gate = RequestGate::new();
    let stale_alpha_token = gate.issue("checkout:alpha", "review:alpha-canary", None);
    assert!(gate.accepts(&stale_alpha_token));

    // NOW REVOKE checkout:alpha WHILE SEARCH IS OPEN!
    session.revoke_source("checkout:alpha");
    engine.unregister_source("checkout:alpha");
    let purged_nav = nav.purge_source("checkout:alpha");
    gate.revoke_permissions();

    // 1. Open search session immediately drops all alpha rows and cached excerpts.
    assert!(
        session.hits().is_empty(),
        "open search must immediately purge revoked source rows"
    );
    assert!(
        session
            .hits()
            .iter()
            .all(|h| h.scoped_key.source_id != "checkout:alpha")
    );

    // 2. Re-running the alpha-only excerpt query returns NoMatch with zero counts/snippets.
    let after = session.run_sync(&engine, &fleet.alpha_only_excerpt_token, 20);
    assert_eq!(after, SearchOverallStatus::NoMatch);
    assert!(session.hits().is_empty());

    // 3. Stale Back targets in checkout:alpha are purged while checkout:beta survives.
    assert_eq!(
        purged_nav, 1,
        "exactly one checkout:alpha Back entry should be purged"
    );
    assert_eq!(nav.back_len(), 1);
    let back = nav
        .go_back(|_| {})
        .expect("checkout:beta Back entry survives");
    assert_eq!(back.git.source, "checkout:beta");
    assert_eq!(back.git.key, commit_key(&fleet.shared_tip_oid));

    // 4. Late responses from before revocation are discarded by RequestGate.
    assert!(
        !gate.accepts(&stale_alpha_token),
        "late response from revoked permission scope must be rejected"
    );

    // 5. Refresh resolution on a removed key offers nearest surviving ancestor without substituting by title.
    let surviving_ancestor = commit_key(&fleet.shared_tip_oid);
    let outcome = resolve_refresh(
        "review:alpha-canary",
        |_| false,
        Vec::new(),
        std::slice::from_ref(&surviving_ancestor),
        |k| k == surviving_ancestor,
    );
    assert_eq!(
        outcome,
        RefreshOutcome::Removed {
            key: "review:alpha-canary".into(),
            nearest_ancestor: Some(surviving_ancestor),
        }
    );

    // 6. checkout:beta remains unaffected and unambiguously searchable (zero alpha hits).
    let beta_status = session.run_sync(&engine, &fleet.shared_tip_oid[..8], 20);
    assert!(
        matches!(
            beta_status,
            SearchOverallStatus::Ready { hits, ambiguous: false } if hits >= 1
        ),
        "after revoking alpha, beta should be unambiguous; got {beta_status:?}"
    );
    assert!(
        session
            .hits()
            .iter()
            .all(|h| h.scoped_key.source_id == "checkout:beta"),
        "zero hits from revoked checkout:alpha may remain"
    );
    assert_eq!(
        session.hits()[0].scoped_key,
        ScopedKey::new("checkout:beta", commit_key(&fleet.shared_tip_oid))
    );
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Stress Agent")
        .env("GIT_AUTHOR_EMAIL", "stress@example.invalid")
        .env("GIT_COMMITTER_NAME", "Stress Agent")
        .env("GIT_COMMITTER_EMAIL", "stress@example.invalid")
        .output()
        .unwrap_or_else(|e| panic!("failed to run git {:?}: {e}", args));
    assert!(
        output.status.success(),
        "git {:?} failed in {}: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn two_real_git_checkouts_pointing_at_same_branch_are_isolated_and_read_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let primary = tmp.path().join("checkout-primary");
    let secondary = tmp.path().join("checkout-secondary");
    let worktree = tmp.path().join("checkout-worktree");
    std::fs::create_dir_all(&primary).expect("create primary dir");

    run_git(&primary, &["init", "-b", "main"]);
    std::fs::write(primary.join("base.txt"), "initial\n").unwrap();
    run_git(&primary, &["add", "base.txt"]);
    run_git(&primary, &["commit", "-m", "root commit"]);

    // Create two parallel side branches and a 3-parent octopus merge.
    run_git(&primary, &["checkout", "-b", "fork-a"]);
    std::fs::write(primary.join("a.txt"), "branch a\n").unwrap();
    run_git(&primary, &["add", "a.txt"]);
    run_git(&primary, &["commit", "-m", "fork-a parallel work"]);

    run_git(&primary, &["checkout", "main"]);
    run_git(&primary, &["checkout", "-b", "fork-b"]);
    std::fs::write(primary.join("b.txt"), "branch b\n").unwrap();
    run_git(&primary, &["add", "b.txt"]);
    run_git(&primary, &["commit", "-m", "fork-b parallel work"]);

    run_git(&primary, &["checkout", "main"]);
    std::fs::write(primary.join("main.txt"), "trunk work\n").unwrap();
    run_git(&primary, &["add", "main.txt"]);
    run_git(&primary, &["commit", "-m", "trunk progress"]);
    run_git(
        &primary,
        &[
            "merge",
            "--no-ff",
            "-m",
            "three-parent merge",
            "fork-a",
            "fork-b",
        ],
    );

    // Clone a second independent checkout pointing at the exact same branch `main`,
    // AND add a detached linked worktree at the same commit.
    run_git(
        tmp.path(),
        &[
            "clone",
            "--branch",
            "main",
            primary.to_str().unwrap(),
            secondary.to_str().unwrap(),
        ],
    );
    run_git(
        &primary,
        &[
            "worktree",
            "add",
            "--detach",
            worktree.to_str().unwrap(),
            "main",
        ],
    );

    let refs_before = run_git(&primary, &["show-ref"]);
    let status_before = run_git(&primary, &["status", "--porcelain"]);

    let repo_primary = Repository::open(&primary).expect("open primary");
    let repo_secondary = Repository::open(&secondary).expect("open secondary");
    let repo_worktree = Repository::open(&worktree).expect("open linked worktree");

    assert_ne!(
        repo_primary.id(),
        repo_secondary.id(),
        "two clones on the same branch must have distinct repository IDs"
    );
    assert_ne!(
        repo_primary.id(),
        repo_worktree.id(),
        "linked worktree must have distinct identity from main checkout"
    );
    assert!(repo_worktree.is_linked_worktree());

    let snap_primary = repo_primary
        .snapshot(Some("refs/heads/main"), None)
        .unwrap();
    let snap_secondary = repo_secondary
        .snapshot(Some("refs/heads/main"), None)
        .unwrap();
    assert_eq!(snap_primary.tip, snap_secondary.tip);
    assert_ne!(snap_primary.id, snap_secondary.id);

    // Verify the 3-parent merge is preserved in exact parent order.
    let tip_commit = snap_primary.commit(&snap_primary.tip).expect("tip exists");
    assert_eq!(tip_commit.parents.len(), 3);

    // Register both real checkouts in SearchEngine and verify disambiguation & revocation.
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();
    register_checkout(&mut engine, &mut allowed, &snap_primary);
    register_checkout(&mut engine, &mut allowed, &snap_secondary);

    let mut session = SearchSession::new(allowed);
    session.open();
    let status = session.run_sync(&engine, &snap_primary.tip[..8], 20);
    assert!(matches!(
        status,
        SearchOverallStatus::Ready {
            ambiguous: true,
            ..
        }
    ));

    // Revoke primary; secondary stays usable with zero primary hits.
    session.revoke_source(&snap_primary.id);
    engine.unregister_source(&snap_primary.id);
    let after = session.run_sync(&engine, &snap_primary.tip[..8], 20);
    assert!(matches!(
        after,
        SearchOverallStatus::Ready { hits, ambiguous: false } if hits >= 1
    ));
    assert!(
        session
            .hits()
            .iter()
            .all(|h| h.scoped_key.source_id == snap_secondary.id)
    );
    assert_eq!(
        session.hits()[0].scoped_key,
        ScopedKey::new(&snap_secondary.id, commit_key(&snap_primary.tip))
    );

    // Strictly read-only guarantee: no files, refs, stage entries, or checkout changed.
    assert_eq!(run_git(&primary, &["show-ref"]), refs_before);
    assert_eq!(run_git(&primary, &["status", "--porcelain"]), status_before);
}

fn zed_pin_repo_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("ZED_PIN_REPO") {
        let p = PathBuf::from(custom);
        if p.exists() {
            return Some(p);
        }
    }
    let default = PathBuf::from(DEFAULT_ZED_PIN_DIR);
    default.exists().then_some(default)
}

#[test]
fn zed_pin_full_clone_parity_and_cold_neighborhood_scale() {
    let Some(zed_path) = zed_pin_repo_path() else {
        eprintln!(
            "skipping Zed pin parity check: neither ZED_PIN_REPO nor {DEFAULT_ZED_PIN_DIR} exists"
        );
        return;
    };

    let repo = Repository::open(&zed_path).expect("open read-only Zed pin checkout");
    let boundaries = repo.boundaries().expect("read boundaries");
    assert!(
        !boundaries.is_shallow,
        "Zed pin checkout must not be shallow for parity check"
    );
    assert!(
        boundaries.replace_refs.is_empty(),
        "unexpected replace refs in Zed pin checkout: {:?}",
        boundaries.replace_refs
    );

    // 1. Cold neighborhood read must succeed quickly with exact topological order and boundary parents.
    let t_cold = Instant::now();
    let local_snap = repo
        .snapshot_with_options(
            Some(ZED_PIN_OID),
            &WalkOptions {
                limit: Some(200),
                ..WalkOptions::default()
            },
        )
        .expect("cold neighborhood snapshot on Zed pin");
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(local_snap.snapshot.tip, ZED_PIN_OID);
    assert_eq!(local_snap.snapshot.commits.len(), 200);
    assert!(local_snap.has_more);
    assert!(
        !local_snap.snapshot.boundary_parents.is_empty(),
        "200-commit window of 41,356-commit repo must preserve boundary parents"
    );

    // 2. Full DAG parity against `git rev-list --parents` and `--first-parent --count`.
    let t_dag = Instant::now();
    let dag = repo.read_dag(ZED_PIN_OID).expect("read full Zed DAG");
    let dag_ms = t_dag.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(dag.nodes.len(), ZED_EXPECTED_REACHABLE);
    assert_eq!(dag.first_parent_oids.len(), ZED_EXPECTED_FIRST_PARENT);

    let git_parents_out = run_git(&zed_path, &["rev-list", "--parents", ZED_PIN_OID]);
    let mut git_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in git_parents_out.lines() {
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else { continue };
        let parents: Vec<String> = parts.map(str::to_string).collect();
        git_map.insert(oid.to_string(), parents);
    }

    assert_eq!(
        dag.nodes.len(),
        git_map.len(),
        "reachable OID count must match `git rev-list --parents`"
    );

    let mut dag_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in &dag.nodes {
        dag_map.insert(node.oid.clone(), node.parents.clone());
    }
    assert_eq!(
        dag_map, git_map,
        "full OID set and ordered parent list for every commit must match Git exactly"
    );

    let git_fp_count: usize = run_git(
        &zed_path,
        &["rev-list", "--first-parent", "--count", ZED_PIN_OID],
    )
    .parse()
    .expect("numeric first-parent count");
    assert_eq!(dag.first_parent_oids.len(), git_fp_count);

    eprintln!(
        "zed pin parity ok: reachable={} first_parent={} cold_200_ms={:.1} full_dag_ms={:.1} has_commit_graph={}",
        dag.nodes.len(),
        dag.first_parent_oids.len(),
        cold_ms,
        dag_ms,
        boundaries.has_commit_graph
    );
}

#[test]
fn visible_work_and_lanes_bounded_independently_of_total_history_size() {
    // Compare two total history sizes across the same 1,000 simulated agent identities:
    // ~1,000 commits vs ~2,600 commits, plus linear folding and range expansion checks.
    let small = build_simulated_agent_fleet(1000, 32, 6);
    let large = build_simulated_agent_fleet(1000, 128, 6);
    assert!(
        large.checkout_alpha.commits.len() >= small.checkout_alpha.commits.len() * 2,
        "large fixture ({}) must be at least 2x small fixture ({})",
        large.checkout_alpha.commits.len(),
        small.checkout_alpha.commits.len()
    );

    let measure_visible = |snap: &Snapshot| -> (usize, usize, usize, usize) {
        let selected_key = commit_key(&snap.tip);
        let loc = Location::history(&snap.id, &selected_key);
        let layout = project(snap, &loc);

        // Selected anchor must never be hidden inside a collapsed range (§3.5).
        assert!(
            !layout.is_folded(&selected_key),
            "selected anchor must never be folded"
        );
        assert!(
            layout.node(&selected_key).is_some(),
            "selected anchor must be present in projected nodes"
        );

        // Merges must never be hidden inside a collapsed range (§3.5).
        for commit in &snap.commits {
            if commit.parents.len() > 1 {
                let k = commit_key(&commit.oid);
                assert!(
                    !layout.is_folded(&k),
                    "merge commit {k} must never be hidden in a collapsed range"
                );
            }
        }

        // Distinct lanes across 1,000 simulated agents must be reused, never 1-per-agent (§2, §3).
        let distinct_lanes: BTreeSet<i32> = layout.nodes.iter().map(|n| n.lane).collect();
        assert!(
            distinct_lanes.len() <= 32,
            "1,000 agents must reuse lanes rather than allocating 1 lane per agent (got {} lanes)",
            distinct_lanes.len()
        );

        // Viewport-culled visible subgraph around the selected anchor must stay tightly bounded
        // independently of total history size (§8.6).
        let anchor_rect = layout.node(&selected_key).expect("anchor node").rect;
        let viewport = Rect::new(anchor_rect.x - 1000.0, anchor_rect.y - 430.0, 1360.0, 860.0);
        let visible = layout.visible_window(
            Some(viewport),
            Some(&selected_key),
            240.0,
            DEFAULT_MAX_VISIBLE_NODES,
        );
        assert!(
            visible.nodes.len() <= DEFAULT_MAX_VISIBLE_NODES,
            "visible nodes ({}) must stay <= DEFAULT_MAX_VISIBLE_NODES ({DEFAULT_MAX_VISIBLE_NODES})",
            visible.nodes.len()
        );
        assert!(
            visible.nodes.iter().any(|n| n.id == selected_key),
            "visible subgraph must always include the selected anchor"
        );
        assert!(
            visible.culled_count > 0,
            "large graph must cull offscreen nodes instead of mounting the entire DAG"
        );

        (
            snap.commits.len(),
            layout.nodes.len(),
            visible.nodes.len(),
            distinct_lanes.len(),
        )
    };

    let (small_total, small_laid, small_vis, small_lanes) = measure_visible(&small.checkout_alpha);
    let (large_total, large_laid, large_vis, large_lanes) = measure_visible(&large.checkout_alpha);

    // Expanding total history by >2x must NOT multiply visible mounted nodes proportionally.
    assert!(
        large_vis <= DEFAULT_MAX_VISIBLE_NODES,
        "large visible nodes ({large_vis}) exceeded cap"
    );
    assert!(
        (large_vis as isize - small_vis as isize).abs() <= 40 || large_vis <= small_vis + 40,
        "visible work should stay bounded independently of total history: small={small_vis}/{small_total}, large={large_vis}/{large_total}"
    );

    // Verify range folding & full expansion on a normal folded stretch (<= 64 members)
    // AND bounded windowed unfolding on a massive stretch (> 64 members).
    let tip_key = commit_key(&small.shared_tip_oid);
    let mut loc = Location::history(&small.checkout_alpha.id, &tip_key);
    let folded_layout = project(&small.checkout_alpha, &loc);
    let normal_range = folded_layout
        .ranges
        .iter()
        .find(|r| !r.expanded && r.members.len() >= 8 && r.members.len() <= 64)
        .expect("wave 0 12-commit spine should fold into a range <= 64 members");
    let range_id = normal_range.id.clone();
    let expected_members = normal_range.members.clone();

    loc.expanded_ranges.insert(range_id.clone());
    let expanded_layout = project(&small.checkout_alpha, &loc);
    assert!(
        !expanded_layout.nodes.iter().any(
            |n| matches!(&n.kind, NodeKind::FoldedRange { range_id: id, .. } if id == &range_id)
        ),
        "expanding range {range_id} ({} members) must replace its FoldedRange node",
        expected_members.len()
    );
    for member in &expected_members {
        assert!(
            expanded_layout.node(member).is_some(),
            "expanding range {range_id} must restore member {member}"
        );
    }

    // Verify selecting a commit inside a massive stretch (> 64 commits) reveals that commit
    // while keeping inline expansion bounded.
    if let Some(huge_range) = folded_layout
        .ranges
        .iter()
        .find(|r| !r.expanded && r.members.len() > 64)
    {
        let mid_member = huge_range.members[huge_range.members.len() / 2].clone();
        let focus_loc = Location::history(&small.checkout_alpha.id, &mid_member);
        let focus_layout = project(&small.checkout_alpha, &focus_loc);
        assert!(
            focus_layout.node(&mid_member).is_some(),
            "selecting a commit inside a huge folded stretch must materialize it"
        );
        assert!(
            !focus_layout.is_folded(&mid_member),
            "selected commit must never remain folded"
        );
    }

    eprintln!(
        "stress visible work: small=({small_vis} visible / {small_laid} laid / {small_total} commits, {small_lanes} lanes) large=({large_vis} visible / {large_laid} laid / {large_total} commits, {large_lanes} lanes)"
    );
}
