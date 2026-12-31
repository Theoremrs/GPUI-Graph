//! Comprehensive headless tests for §5 Universal Search, §9 SearchProvider/SearchHit,
//! Test E (search behavior, ambiguity, incremental/stale, numeric matches, pin/unpin, arbitrary provider),
//! and Test H (permissions revocation, restricted visibility, offline/mixed failures, separate identities).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_graph_history::example;
use gpui_graph_history::model::{
    Commit, Comparison, Evidence, Passage, PassageContentState, Ref, RefKind, Snapshot,
    VisibilityScope,
};
use gpui_graph_history::search::{
    ActivationCheck, ActivationOutcome, AllowedScopes, CoverageState, EvidenceSearchProvider,
    FieldStrength, GitSearchProvider, MatchRank, MatchTier, OidFormat, ParsedQuery, ProviderStatus,
    RecordProviderBuilder, ScopeChip, ScopedKey, SearchBatch, SearchDestination, SearchEngine,
    SearchHit, SearchKind, SearchOverallStatus, SearchProvider, SearchRecord, SearchRequest,
    SearchSession, SourceDescriptor, SourceOrigin, TRUSTED_ICON_KEYS,
};

fn make_commit(oid: &str, subject: &str, author: &str, at: &str, paths: &[&str]) -> Commit {
    let comparisons = if paths.is_empty() {
        Vec::new()
    } else {
        vec![Comparison::from_paths(
            "0000000000000000000000000000000000000000",
            paths.iter().map(|p| (*p).to_string()).collect(),
            10,
            2,
        )]
    };
    Commit {
        oid: oid.to_string(),
        tree: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        git_subject: subject.to_string(),
        label: subject.to_string(),
        author_display: author.to_string(),
        committed_at: at.to_string(),
        authored_at: at.to_string(),
        message: String::new(),
        parents: vec!["0000000000000000000000000000000000000000".into()],
        comparisons,
        ..Default::default()
    }
}

fn make_evidence(id: &str, kind: &str, label: &str, summary: &str, at: &str) -> Evidence {
    Evidence {
        id: id.to_string(),
        kind: kind.to_string(),
        label: label.to_string(),
        subject: "decision".into(),
        status: "merged".into(),
        summary: summary.to_string(),
        at: at.to_string(),
        at_kind: "merged".into(),
        source: format!("https://example.invalid/{id}"),
        ..Default::default()
    }
}

#[test]
fn query_parser_preserves_display_spelling_unknown_prefixes_and_chip_clearing() {
    let parsed = ParsedQuery::parse(
        r#"type:commit repo:zed-industries/zed path:crates/git_ui foo:bar "Expanded Folders" 9BF75D5"#,
    );
    assert_eq!(
        parsed.chips,
        vec![
            ScopeChip::Type("commit".into()),
            ScopeChip::Repo("zed-industries/zed".into()),
            ScopeChip::Path("crates/git_ui".into()),
        ]
    );
    assert_eq!(parsed.tokens.len(), 3);
    // Unknown prefix `foo:bar` remains plain text.
    assert_eq!(parsed.tokens[0].display, "foo:bar");
    assert!(!parsed.tokens[0].quoted);
    // Quoted phrase preserves exact display spelling.
    assert_eq!(parsed.tokens[1].display, "Expanded Folders");
    assert!(parsed.tokens[1].quoted);
    // Hex token preserves uppercase display spelling while normalizing lowercase.
    assert_eq!(parsed.tokens[2].display, "9BF75D5");
    assert_eq!(parsed.tokens[2].normalized, "9bf75d5");
    assert!(parsed.tokens[2].is_hex_prefix);

    let cleared = parsed.without_chip(&ScopeChip::Type("commit".into()));
    assert_eq!(
        cleared,
        r#"repo:zed-industries/zed path:crates/git_ui foo:bar "Expanded Folders" 9BF75D5"#
    );

    // Shell / Git revision parser metacharacters remain inert literal text.
    let nasty = ParsedQuery::parse("$(rm -rf /) HEAD~1..HEAD; | `whoami`");
    assert_eq!(nasty.chips.len(), 0);
    assert_eq!(nasty.tokens[0].display, "$(rm");
}

#[test]
fn short_hex_under_four_chars_does_not_match_oid_and_sha256_is_supported() {
    let sha256_oid = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let mut snap = Snapshot {
        id: "sha256-repo".into(),
        repository: "acme/sha256".into(),
        title: "SHA256".into(),
        tip: sha256_oid.into(),
        commits: vec![make_commit(
            sha256_oid,
            "Initialize SHA-256 history",
            "alice",
            "2026-12-01T10:00:00Z",
            &["src/main.rs"],
        )],
        ..Default::default()
    };
    snap.rebuild_index();

    let source = SourceDescriptor {
        id: "local:sha256".into(),
        label: "sha256".into(),
        origin: SourceOrigin::Local,
        repository: Some("acme/sha256".into()),
        oid_format: OidFormat::Sha256,
    };

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:sha256",
        source,
        Arc::new(snap),
    )));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:sha256");

    // 3 hex chars ("abc") MUST NOT match the OID prefix!
    let short = engine.search("abc", &allowed, 10);
    assert!(
        short.hits.is_empty(),
        "3-char hex string must not match OID prefix, got {:?}",
        short.hits
    );

    // 4 hex chars ("abcd") DOES match as OID prefix.
    let four = engine.search("abcd", &allowed, 10);
    assert_eq!(four.hits.len(), 1);
    assert_eq!(four.hits[0].rank.tier, MatchTier::Identifier);

    // Full 64-char SHA-256 OID matches as ExactQualifiedId.
    let full = engine.search(sha256_oid, &allowed, 10);
    assert_eq!(full.hits.len(), 1);
    assert_eq!(full.hits[0].rank.tier, MatchTier::ExactQualifiedId);
}

#[test]
fn numeric_token_shows_both_forge_and_git_oid_and_requires_choice_on_collision() {
    let oid = "63322aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut snap = Snapshot {
        id: "num-case".into(),
        repository: "acme/num".into(),
        title: "Numeric".into(),
        tip: oid.into(),
        commits: vec![make_commit(
            oid,
            "Unrelated commit whose SHA starts with 63322",
            "dev",
            "2026-11-23T12:00:00Z",
            &[],
        )],
        evidence: vec![make_evidence(
            "pr:63322",
            "proposal",
            "Preserve selection",
            "Follow commit across reloads",
            "2026-11-23T11:00:00Z",
        )],
        ..Default::default()
    };
    snap.rebuild_index();
    let snap = Arc::new(snap);

    let source = SourceDescriptor::new(
        "local:num",
        "num",
        SourceOrigin::Local,
        Some("acme/num".into()),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:num",
        source.clone(),
        snap.clone(),
    )));
    engine.register(Arc::new(EvidenceSearchProvider::from_snapshot(
        "ev:num", source, snap,
    )));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:num");

    // Bare "63322" matches BOTH forge PR #63322 AND Git OID prefix 63322 -> both shown, ambiguous!
    let mut session = SearchSession::new(allowed.clone());
    session.run_sync(&engine, "63322", 10);
    let keys: BTreeSet<&str> = session
        .hits()
        .iter()
        .map(|h| h.scoped_key.key.as_str())
        .collect();
    assert!(keys.contains("pr:63322"), "missing forge PR hit");
    assert!(
        keys.contains(&format!("commit:{oid}").as_str()),
        "missing Git OID hit"
    );
    assert!(
        session.is_ambiguous(),
        "bare numeric collision between forge PR and Git OID must require choice"
    );
    assert!(matches!(
        session.commit_activation(&engine, None),
        ActivationOutcome::Ambiguous { .. }
    ));

    // Leading `#63322` disambiguates to forge PR #63322!
    session.run_sync(&engine, "#63322", 10);
    assert!(!session.is_ambiguous());
    assert_eq!(session.hits()[0].scoped_key.key, "pr:63322");
}

#[test]
fn same_issue_number_across_two_repositories_requires_choice_even_with_current_source() {
    let mut snap_a = Snapshot {
        id: "repo-a".into(),
        repository: "org/alpha".into(),
        evidence: vec![make_evidence(
            "issue:42",
            "issue",
            "Alpha bug",
            "Details in alpha",
            "2026-10-01T00:00:00Z",
        )],
        ..Default::default()
    };
    snap_a.rebuild_index();

    let mut snap_b = Snapshot {
        id: "repo-b".into(),
        repository: "org/beta".into(),
        evidence: vec![make_evidence(
            "issue:42",
            "issue",
            "Beta bug",
            "Details in beta",
            "2026-11-01T00:00:00Z",
        )],
        ..Default::default()
    };
    snap_b.rebuild_index();

    let src_a = SourceDescriptor::new(
        "local:alpha",
        "alpha",
        SourceOrigin::Local,
        Some("org/alpha".into()),
    );
    let src_b = SourceDescriptor::new(
        "local:beta",
        "beta",
        SourceOrigin::Local,
        Some("org/beta".into()),
    );

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(EvidenceSearchProvider::from_snapshot(
        "ev:alpha",
        src_a,
        Arc::new(snap_a),
    )));
    engine.register(Arc::new(EvidenceSearchProvider::from_snapshot(
        "ev:beta",
        src_b,
        Arc::new(snap_b),
    )));

    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:alpha");
    allowed.allow_source("local:beta");
    allowed.current_source = Some("local:alpha".into());

    let mut session = SearchSession::new(allowed);
    session.run_sync(&engine, "#42", 10);

    // Current source orders alpha first, BUT ambiguity is NOT hidden by current_source tie-break!
    assert_eq!(session.hits().len(), 2);
    assert_eq!(session.hits()[0].scoped_key.source_id, "local:alpha");
    assert!(session.is_ambiguous());
    assert!(matches!(
        session.commit_activation(&engine, None),
        ActivationOutcome::Ambiguous { candidates } if candidates.len() == 2
    ));

    // Explicit arrow-down + Return resolves to beta.
    session.move_highlight(1);
    assert!(!session.is_ambiguous());
    let outcome = session.commit_activation(&engine, None);
    assert!(matches!(
        outcome,
        ActivationOutcome::Activated { hit, .. } if hit.scoped_key == ScopedKey::new("local:beta", "issue:42")
    ));
}

#[test]
fn ranking_hierarchy_and_fuzzy_never_alters_icon() {
    let source = SourceDescriptor::new("rec:rank", "Rank Test", SourceOrigin::Test, None);
    let provider = RecordProviderBuilder::new("rec:rank", source)
        .record(
            SearchRecord::opaque(
                "rec:rank",
                "rec:rank",
                "item:exact-name",
                SearchKind::Custom("doc".into()),
                "Telemetry",
                "Primary exact label",
                "exact-name",
            )
            .with_icon("file"),
        )
        .record(
            SearchRecord::opaque(
                "rec:rank",
                "rec:rank",
                "item:phrase-title",
                SearchKind::Custom("doc".into()),
                "Telemetry pipeline guide",
                "Primary prefix/token",
                "phrase-title",
            )
            .with_icon("file"),
        )
        .record(
            SearchRecord::opaque(
                "rec:rank",
                "rec:rank",
                "item:body-mention",
                SearchKind::Custom("doc".into()),
                "General handbook",
                "Secondary body mention",
                "body-mention",
            )
            .with_body("Explains telemetry architecture in depth.")
            .with_icon("file"),
        )
        .record(
            SearchRecord::opaque(
                "rec:rank",
                "rec:rank",
                "item:kubernetes-fuzzy",
                SearchKind::Custom("doc".into()),
                "Telemetryx",
                "1-edit fuzzy match",
                "fuzzy",
            )
            .with_icon("file"),
        )
        .build();

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(provider));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("rec:rank");

    // 1. Exact qualified ID outranks everything.
    let by_id = engine.search("item:body-mention", &allowed, 10);
    assert_eq!(by_id.hits[0].scoped_key.key, "item:body-mention");
    assert_eq!(by_id.hits[0].rank.tier, MatchTier::ExactQualifiedId);

    // 2. Exact name > primary token > secondary body mention.
    let by_name = engine.search("Telemetry", &allowed, 10);
    let ordered: Vec<&str> = by_name
        .hits
        .iter()
        .map(|h| h.scoped_key.key.as_str())
        .collect();
    assert_eq!(ordered[0], "item:exact-name");
    assert_eq!(ordered[1], "item:phrase-title");
    assert!(
        ordered
            .iter()
            .position(|k| *k == "item:phrase-title")
            .unwrap()
            < ordered
                .iter()
                .position(|k| *k == "item:body-mention")
                .unwrap(),
        "literal name must outrank body mention: {ordered:?}"
    );

    // 3. Fuzzy typo match ("Telemetri") finds "Telemetry" and NEVER alters its trusted icon.
    let fuzzy = engine.search("Telemetri", &allowed, 10);
    assert!(!fuzzy.hits.is_empty());
    assert_eq!(fuzzy.hits[0].rank.tier, MatchTier::Fuzzy);
    assert_eq!(fuzzy.hits[0].icon_key, "file");
    assert!(TRUSTED_ICON_KEYS.contains(&fuzzy.hits[0].icon_key.as_str()));
}

#[test]
fn incremental_merging_dedup_highlight_preservation_and_stale_generation_rejection() {
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("src:a");
    allowed.allow_source("src:b");

    let mut session = SearchSession::new(allowed);
    session.open();

    // Start generation 1
    let req1 = session.start_query("selection", vec!["prov:a".into(), "prov:b".into()], 20);
    assert_eq!(req1.generation, 1);
    assert!(!req1.cancel.is_cancelled());
    assert!(matches!(
        session.status(),
        SearchOverallStatus::Indexing {
            hits: 0,
            in_flight: 2
        }
    ));

    let hit_low = SearchHit {
        scoped_key: ScopedKey::new("src:a", "item:low"),
        provider_id: "prov:a".into(),
        source_label: "Source A".into(),
        origin: SourceOrigin::Local,
        kind: SearchKind::Custom("doc".into()),
        label: "Selection notes".into(),
        context: "Low rank".into(),
        match_reason: "Token".into(),
        icon_key: "file".into(),
        rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Secondary, 2),
        recency: None,
        destination: SearchDestination::Opaque {
            provider_id: "prov:a".into(),
            source_id: "src:a".into(),
            key: "item:low".into(),
            payload: "low".into(),
        },
    };
    let hit_mid = SearchHit {
        scoped_key: ScopedKey::new("src:a", "item:mid"),
        provider_id: "prov:a".into(),
        source_label: "Source A".into(),
        origin: SourceOrigin::Local,
        kind: SearchKind::Custom("doc".into()),
        label: "Selection guide".into(),
        context: "Mid rank".into(),
        match_reason: "Token".into(),
        icon_key: "file".into(),
        rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Primary, 0),
        recency: None,
        destination: SearchDestination::Opaque {
            provider_id: "prov:a".into(),
            source_id: "src:a".into(),
            key: "item:mid".into(),
            payload: "mid".into(),
        },
    };

    // Batch 1 arrives from prov:a (still waiting on prov:b).
    assert!(session.apply_batch(SearchBatch {
        provider_id: "prov:a".into(),
        source_id: "src:a".into(),
        generation: 1,
        hits: vec![hit_low.clone(), hit_mid.clone()],
        coverage: CoverageState::Complete,
        next_cursor: None,
    }));
    assert_eq!(session.hits().len(), 2);

    // User explicitly highlights `item:low` (currently index 1).
    session.move_highlight(1);
    assert_eq!(
        session.highlighted(),
        Some(&ScopedKey::new("src:a", "item:low"))
    );

    // Batch 2 arrives from prov:b with a higher-ranked hit, and a follow-up batch from prov:a
    // upgrades `item:mid` (legitimate same-source deduplication).
    let hit_top = SearchHit {
        scoped_key: ScopedKey::new("src:b", "item:top"),
        provider_id: "prov:b".into(),
        source_label: "Source B".into(),
        origin: SourceOrigin::Sample,
        kind: SearchKind::Custom("doc".into()),
        label: "Selection".into(),
        context: "Exact".into(),
        match_reason: "Exact".into(),
        icon_key: "selection".into(),
        rank: MatchRank::new(MatchTier::ExactNameOrPath, FieldStrength::Primary, 0),
        recency: None,
        destination: SearchDestination::Opaque {
            provider_id: "prov:b".into(),
            source_id: "src:b".into(),
            key: "item:top".into(),
            payload: "top".into(),
        },
    };
    let mut hit_mid_dup = hit_mid.clone();
    hit_mid_dup.rank = MatchRank::new(MatchTier::Phrase, FieldStrength::Primary, 0);

    assert!(session.apply_batch(SearchBatch {
        provider_id: "prov:b".into(),
        source_id: "src:b".into(),
        generation: 1,
        hits: vec![hit_top],
        coverage: CoverageState::Complete,
        next_cursor: None,
    }));
    assert!(session.apply_batch(SearchBatch {
        provider_id: "prov:a".into(),
        source_id: "src:a".into(),
        generation: 1,
        hits: vec![hit_mid_dup],
        coverage: CoverageState::Complete,
        next_cursor: None,
    }));

    // Deduplicated to 3 hits, sorted top -> mid (upgraded) -> low, AND highlight STAYED on `item:low`!
    assert_eq!(session.hits().len(), 3);
    assert_eq!(session.hits()[0].scoped_key.key, "item:top");
    assert_eq!(session.hits()[1].scoped_key.key, "item:mid");
    assert_eq!(session.hits()[1].rank.tier, MatchTier::Phrase);
    assert_eq!(
        session.highlighted(),
        Some(&ScopedKey::new("src:a", "item:low"))
    );
    assert_eq!(session.highlighted_index(), Some(2));

    // Start generation 2 -> generation 1's cancellation token MUST be cancelled!
    let req2 = session.start_query("other", vec!["prov:a".into()], 20);
    assert_eq!(req2.generation, 2);
    assert!(req1.cancel.is_cancelled());
    assert!(!req2.cancel.is_cancelled());

    // Late batch from generation 1 MUST be discarded!
    let accepted = session.apply_batch(SearchBatch {
        provider_id: "prov:a".into(),
        source_id: "src:a".into(),
        generation: 1,
        hits: vec![hit_low],
        coverage: CoverageState::Complete,
        next_cursor: None,
    });
    assert!(!accepted, "stale generation batch must be discarded");
    assert!(session.hits().is_empty());
}

#[test]
fn permissions_revocation_purges_open_search_and_blocks_stale_activation() {
    let snapshots: Vec<Arc<_>> = example::windows(true).into_iter().map(Arc::new).collect();
    let zed_src = SourceDescriptor::new(
        "example:zed",
        "Zed example",
        SourceOrigin::Sample,
        Some("zed-industries/zed".into()),
    );
    let compute_src = SourceDescriptor::new(
        "sample-compute",
        "Sample Compute",
        SourceOrigin::Sample,
        None,
    );

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::new(
        "git:zed",
        zed_src.clone(),
        snapshots.clone(),
    )));
    engine.register(Arc::new(EvidenceSearchProvider::new(
        "ev:zed", zed_src, snapshots,
    )));
    engine.register(Arc::new(
        RecordProviderBuilder::new("compute", compute_src)
            .record(SearchRecord::compute_run(
                "sample-compute",
                "index-rebuild",
                "Rebuild search index",
                "Build server",
                "selection review notes",
            ))
            .build(),
    ));

    let mut allowed = AllowedScopes::default();
    allowed.allow_source("example:zed");
    allowed.allow_source("sample-compute");

    let mut session = SearchSession::new(allowed);
    session.open();
    session.run_sync(&engine, "selection", 50);

    let zed_hits_before = session
        .hits()
        .iter()
        .filter(|h| h.scoped_key.source_id == "example:zed")
        .count();
    assert!(zed_hits_before > 0);
    let revoked_key = session
        .hits()
        .iter()
        .find(|h| h.scoped_key.source_id == "example:zed")
        .unwrap()
        .scoped_key
        .clone();

    // Revoke `example:zed` WHILE search is open!
    session.revoke_source("example:zed");
    assert!(
        session
            .hits()
            .iter()
            .all(|h| h.scoped_key.source_id != "example:zed"),
        "revoked source hits must be purged immediately"
    );
    assert!(
        !session.coverage().contains_key("git:zed") && !session.coverage().contains_key("ev:zed"),
        "revoked source coverage must be purged immediately"
    );
    assert_eq!(
        engine.validate(&revoked_key, session.allowed()),
        ActivationCheck::Denied
    );

    // Remaining authorized Compute hit is still usable.
    assert_eq!(session.hits().len(), 1);
    assert_eq!(session.hits()[0].scoped_key.source_id, "sample-compute");

    // Stale target check: if provider refreshes and drops `run:index-rebuild`, activation returns Stale.
    let empty_compute = RecordProviderBuilder::new(
        "compute",
        SourceDescriptor::new(
            "sample-compute",
            "Sample Compute",
            SourceOrigin::Sample,
            None,
        ),
    )
    .build();
    engine.register(Arc::new(empty_compute));
    let outcome = session.commit_activation(&engine, None);
    assert!(
        matches!(outcome, ActivationOutcome::Stale { .. }),
        "removed target must report Stale (offer refresh), got {outcome:?}"
    );
}

#[test]
fn restricted_visibility_evidence_and_snapshots_never_index_or_leak() {
    let mut snap = Snapshot {
        id: "restricted-check".into(),
        repository: "acme/secret".into(),
        evidence: vec![
            Evidence {
                id: "issue:1".into(),
                kind: "issue".into(),
                label: "Public issue".into(),
                summary: "Visible summary".into(),
                visibility: VisibilityScope::Public,
                ..Default::default()
            },
            Evidence {
                id: "issue:2".into(),
                kind: "issue".into(),
                label: "Top secret roadmap".into(),
                summary: "Classified token omega999".into(),
                visibility: VisibilityScope::Restricted,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    snap.rebuild_index();

    let source = SourceDescriptor::new(
        "local:secret",
        "secret",
        SourceOrigin::Local,
        Some("acme/secret".into()),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(EvidenceSearchProvider::from_snapshot(
        "ev:secret",
        source,
        Arc::new(snap),
    )));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:secret");

    let res = engine.search("omega999", &allowed, 10);
    assert!(res.hits.is_empty());
    assert_eq!(res.status, SearchOverallStatus::NoMatch);
    assert_eq!(
        engine.validate(&ScopedKey::new("local:secret", "issue:2"), &allowed),
        ActivationCheck::Denied
    );
}

#[test]
fn offline_and_mixed_provider_failures_do_not_poison_healthy_providers() {
    let healthy_src = SourceDescriptor::new("local:ok", "Local repo", SourceOrigin::Local, None);
    let offline_src =
        SourceDescriptor::new("live:offline", "Remote fleet", SourceOrigin::Live, None);
    let failed_src = SourceDescriptor::new("live:broken", "Broken index", SourceOrigin::Live, None);
    let indexing_src =
        SourceDescriptor::new("local:indexing", "Large clone", SourceOrigin::Local, None);

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(
        RecordProviderBuilder::new("p:healthy", healthy_src)
            .record(SearchRecord::compute_machine(
                "local:ok", "mac-mini", "Mac mini", "Online",
            ))
            .build(),
    ));
    engine.register(Arc::new(
        RecordProviderBuilder::new("p:offline", offline_src)
            .with_coverage(CoverageState::Offline {
                reason: "No network connection".into(),
            })
            .build(),
    ));
    engine.register(Arc::new(
        RecordProviderBuilder::new("p:failed", failed_src)
            .with_coverage(CoverageState::Failed {
                message: "Index corrupt".into(),
            })
            .build(),
    ));
    engine.register(Arc::new(
        RecordProviderBuilder::new("p:indexing", indexing_src)
            .with_coverage(CoverageState::Indexing {
                indexed: 1_200,
                total: Some(41_356),
            })
            .build(),
    ));

    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:ok");
    allowed.allow_source("live:offline");
    allowed.allow_source("live:broken");
    allowed.allow_source("local:indexing");

    let res = engine.search("Mac mini", &allowed, 10);
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.hits[0].scoped_key.key, "machine:mac-mini");
    assert!(res.has_offline_sources());
    assert!(res.has_failures());
    assert!(res.is_indexing());
    assert!(matches!(
        res.coverage.get("p:offline"),
        Some(ProviderStatus::Offline { .. })
    ));
    assert!(matches!(
        res.coverage.get("p:failed"),
        Some(ProviderStatus::Failed { .. })
    ));

    // When ONLY an offline provider is allowed, overall status reports Offline (not NoMatch).
    let mut offline_only = AllowedScopes::default();
    offline_only.allow_source("live:offline");
    let off = engine.search("Mac mini", &offline_only, 10);
    assert!(matches!(off.status, SearchOverallStatus::Offline { .. }));

    // When ONLY a failed provider is allowed, overall status reports Failed.
    let mut failed_only = AllowedScopes::default();
    failed_only.allow_source("live:broken");
    let fail = engine.search("Mac mini", &failed_only, 10);
    assert!(matches!(fail.status, SearchOverallStatus::Failed { .. }));
}

#[test]
fn local_clone_and_example_with_same_repo_and_sha_keep_separate_identities() {
    let shared_oid = "9bf75d543485f1778362fedf27faf245146da531";
    let mut local_snap = Snapshot {
        id: "local-zed".into(),
        repository: "zed-industries/zed".into(),
        title: "Local Zed".into(),
        tip: shared_oid.into(),
        commits: vec![make_commit(
            shared_oid,
            "git_ui: Preserve selected commit across graph refreshes (#63322)",
            "Jason-Shen2",
            "2026-11-23T11:04:40Z",
            &["crates/git_ui/src/git_graph.rs"],
        )],
        ..Default::default()
    };
    local_snap.rebuild_index();

    let example_snaps: Vec<Arc<_>> = example::windows(true).into_iter().map(Arc::new).collect();

    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::new(
        "git:example:zed",
        SourceDescriptor::new(
            "example:zed",
            "Zed example",
            SourceOrigin::Sample,
            Some("zed-industries/zed".into()),
        ),
        example_snaps,
    )));
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:local:zed",
        SourceDescriptor::new(
            "local:/work/zed",
            "zed (local)",
            SourceOrigin::Local,
            Some("zed-industries/zed".into()),
        ),
        Arc::new(local_snap),
    )));

    let mut allowed = AllowedScopes::default();
    allowed.allow_source("example:zed");
    allowed.allow_source("local:/work/zed");

    let mut session = SearchSession::new(allowed);
    session.run_sync(&engine, "9bf75d5", 10);

    // Must NOT collapse into one hit! Both Sample and Local appear separately and require choice.
    assert_eq!(session.hits().len(), 2);
    let origins: BTreeSet<SourceOrigin> = session.hits().iter().map(|h| h.origin).collect();
    assert_eq!(
        origins,
        BTreeSet::from([SourceOrigin::Local, SourceOrigin::Sample])
    );
    assert!(session.is_ambiguous());
}

#[test]
fn pin_unpin_and_cancel_preserve_state_without_side_effects() {
    let source = SourceDescriptor::new("compute", "Sample Compute", SourceOrigin::Sample, None);
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(
        RecordProviderBuilder::new("compute", source)
            .record(SearchRecord::compute_machine(
                "compute", "mac-mini", "Mac mini", "macOS",
            ))
            .build(),
    ));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("compute");

    let mut session = SearchSession::new(allowed);
    session.open();
    session.run_sync(&engine, "Mac mini", 10);

    // Pinning and unpinning preserves query, hits, and highlight.
    session.toggle_pinned();
    assert!(session.pinned());
    assert_eq!(session.query().raw, "Mac mini");
    assert_eq!(session.hits().len(), 1);

    // Activation while pinned keeps panel open (`close_palette == false`).
    let pinned_act = session.commit_activation(&engine, None);
    assert!(matches!(
        pinned_act,
        ActivationOutcome::Activated {
            close_palette: false,
            ..
        }
    ));
    assert!(session.is_open());

    // Unpinning preserves query & hits; activating now closes transient palette.
    session.toggle_pinned();
    assert!(!session.pinned());
    assert_eq!(session.query().raw, "Mac mini");
    assert_eq!(session.hits().len(), 1);
    let transient_act = session.commit_activation(&engine, None);
    assert!(matches!(
        transient_act,
        ActivationOutcome::Activated {
            close_palette: true,
            ..
        }
    ));
    assert!(!session.is_open());

    // Escape / cancel closes transient palette without side effects.
    session.open();
    session.cancel();
    assert!(!session.is_open());
}

/// Custom third-party provider proving arbitrary host registration works with zero Git coupling (§5, §9).
struct CustomBlueprintProvider {
    source: SourceDescriptor,
    kinds: Vec<SearchKind>,
    calls: AtomicUsize,
}

impl SearchProvider for CustomBlueprintProvider {
    fn id(&self) -> &str {
        "custom:blueprints"
    }

    fn source(&self) -> &SourceDescriptor {
        &self.source
    }

    fn supported_kinds(&self) -> &[SearchKind] {
        &self.kinds
    }

    fn search(&self, request: &SearchRequest) -> SearchBatch {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut hits = Vec::new();
        if request.query.text_normalized.contains("bridge")
            && request.query.matches_kind(&self.kinds[0])
        {
            hits.push(SearchHit {
                scoped_key: ScopedKey::new(self.source.id.clone(), "blueprint:golden-gate"),
                provider_id: self.id().into(),
                source_label: self.source.label.clone(),
                origin: self.source.origin,
                kind: self.kinds[0].clone(),
                label: "Suspension bridge plan".into(),
                context: "Sheet A1".into(),
                match_reason: "Matched blueprint title".into(),
                icon_key: "file".into(),
                rank: MatchRank::new(MatchTier::Phrase, FieldStrength::Primary, 0),
                recency: None,
                destination: SearchDestination::Opaque {
                    provider_id: self.id().into(),
                    source_id: self.source.id.clone(),
                    key: "blueprint:golden-gate".into(),
                    payload: "sheet:A1".into(),
                },
            });
        }
        SearchBatch {
            provider_id: self.id().into(),
            source_id: self.source.id.clone(),
            generation: request.generation,
            hits,
            coverage: CoverageState::Complete,
            next_cursor: None,
        }
    }

    fn validate(&self, key: &ScopedKey, allowed: &AllowedScopes) -> ActivationCheck {
        if !allowed.is_key_allowed(key) {
            return ActivationCheck::Denied;
        }
        if key.key == "blueprint:golden-gate" {
            ActivationCheck::Valid(SearchDestination::Opaque {
                provider_id: self.id().into(),
                source_id: self.source.id.clone(),
                key: key.key.clone(),
                payload: "sheet:A1".into(),
            })
        } else {
            ActivationCheck::Stale {
                reason: "Blueprint removed".into(),
            }
        }
    }
}

#[test]
fn arbitrary_custom_search_provider_registers_and_activates_without_git_cases() {
    let provider = Arc::new(CustomBlueprintProvider {
        source: SourceDescriptor::new("host:cad", "CAD Workspace", SourceOrigin::Local, None),
        kinds: vec![SearchKind::Custom("blueprint".into())],
        calls: AtomicUsize::new(0),
    });

    let mut engine = SearchEngine::new();
    engine.register(provider.clone());

    // When NOT in allowed scopes, provider is NEVER even called!
    let empty_allowed = AllowedScopes::default();
    let denied_res = engine.search("bridge", &empty_allowed, 10);
    assert!(denied_res.hits.is_empty());
    assert_eq!(provider.calls.load(Ordering::Relaxed), 0);

    // When allowed, provider returns opaque destination and activates cleanly.
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("host:cad");
    let mut session = SearchSession::new(allowed);
    session.run_sync(&engine, "type:blueprint bridge", 10);
    assert_eq!(session.hits().len(), 1);
    let outcome = session.commit_activation(&engine, None);
    assert!(matches!(
        outcome,
        ActivationOutcome::Activated {
            destination: SearchDestination::Opaque { payload, .. },
            ..
        } if payload == "sheet:A1"
    ));
}

#[test]
fn refs_and_merge_path_deduplication_work_cleanly() {
    let oid_merge = "1111111111111111111111111111111111111111";
    let mut merge_commit = make_commit(
        oid_merge,
        "Merge branch feature into main",
        "alice",
        "2026-12-01T12:00:00Z",
        &[],
    );
    merge_commit.parents = vec![
        "2222222222222222222222222222222222222222".into(),
        "3333333333333333333333333333333333333333".into(),
    ];
    merge_commit.comparisons = vec![
        Comparison::from_paths(
            "2222222222222222222222222222222222222222",
            vec!["src/shared.rs".into()],
            10,
            2,
        ),
        Comparison::from_paths(
            "3333333333333333333333333333333333333333",
            vec!["src/shared.rs".into()],
            4,
            1,
        ),
    ];

    let mut snap = Snapshot {
        id: "merge-repo".into(),
        repository: "acme/merge".into(),
        tip: oid_merge.into(),
        refs: vec![
            Ref::new("refs/heads/main", oid_merge),
            Ref {
                name: "refs/tags/v1.0.0".into(),
                target: oid_merge.into(),
                kind: RefKind::AnnotatedTag,
                tag_object: Some("4444444444444444444444444444444444444444".into()),
                generation: 1,
                is_head: false,
            },
        ],
        commits: vec![merge_commit],
        ..Default::default()
    };
    snap.rebuild_index();

    let source = SourceDescriptor::new(
        "local:merge",
        "merge",
        SourceOrigin::Local,
        Some("acme/merge".into()),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:merge",
        source,
        Arc::new(snap),
    )));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:merge");

    // Branch ref has "branch" icon; tag ref has "tag" icon; merge commit has "merge" icon.
    let branch_res = engine.search("type:ref main", &allowed, 10);
    assert_eq!(branch_res.hits[0].icon_key, "branch");
    assert!(matches!(
        branch_res.hits[0].destination,
        SearchDestination::GitRef { .. }
    ));

    let tag_res = engine.search("type:ref v1.0.0", &allowed, 10);
    assert_eq!(tag_res.hits[0].icon_key, "tag");

    let commit_res = engine.search("1111111", &allowed, 10);
    assert_eq!(commit_res.hits[0].icon_key, "merge");

    // Path hit deduplicates the merge commit across its 2 parent comparisons!
    let path_res = engine.search("shared.rs", &allowed, 10);
    let path_hit = path_res
        .hits
        .iter()
        .find(|h| h.scoped_key.key == "path:src/shared.rs")
        .expect("path hit");
    assert_eq!(path_hit.icon_key, "rust");
    if let SearchDestination::GitPath { revisions, .. } = &path_hit.destination {
        assert_eq!(
            revisions.len(),
            1,
            "same merge commit should appear once per path, not duplicated across parents"
        );
    } else {
        panic!("expected GitPath destination");
    }
}

#[test]
fn recency_tie_break_honors_differing_timezone_offsets() {
    // 12:00+02:00 == 10:00Z (oldest)
    // 11:00Z      == 11:00Z (middle)
    // 08:30-03:00 == 11:30Z (newest)
    let oid_oldest = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let oid_middle = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let oid_newest = "cccccccccccccccccccccccccccccccccccccccc";

    let mut snap = Snapshot {
        id: "tz-repo".into(),
        repository: "acme/tz".into(),
        tip: oid_newest.into(),
        commits: vec![
            make_commit(
                oid_oldest,
                "Refactor timezone scheduler",
                "alice",
                "2026-11-23T12:00:00+02:00",
                &["src/tz.rs"],
            ),
            make_commit(
                oid_middle,
                "Refactor timezone scheduler",
                "alice",
                "2026-11-23T11:00:00Z",
                &["src/tz.rs"],
            ),
            make_commit(
                oid_newest,
                "Refactor timezone scheduler",
                "alice",
                "2026-11-23T08:30:00-03:00",
                &["src/tz.rs"],
            ),
        ],
        ..Default::default()
    };
    snap.rebuild_index();

    let source = SourceDescriptor::new(
        "local:tz",
        "tz",
        SourceOrigin::Local,
        Some("acme/tz".into()),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:tz",
        source,
        Arc::new(snap),
    )));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("local:tz");

    // Search hits tie-break newest UTC instant first (not lexicographic wall clock!).
    let res = engine.search("type:commit scheduler", &allowed, 10);
    let ordered: Vec<&str> = res.hits.iter().map(|h| h.scoped_key.key.as_str()).collect();
    assert_eq!(
        ordered,
        vec![
            format!("commit:{oid_newest}"),
            format!("commit:{oid_middle}"),
            format!("commit:{oid_oldest}"),
        ]
    );

    // Grouped path revisions also sort newest UTC instant first.
    let path_res = engine.search("tz.rs", &allowed, 10);
    let path_hit = path_res
        .hits
        .iter()
        .find(|h| h.scoped_key.key == "path:src/tz.rs")
        .expect("path hit");
    if let SearchDestination::GitPath { revisions, .. } = &path_hit.destination {
        let rev_oids: Vec<&str> = revisions.iter().map(|r| r.oid.as_str()).collect();
        assert_eq!(rev_oids, vec![oid_newest, oid_middle, oid_oldest]);
    } else {
        panic!("expected GitPath destination");
    }
}

struct SpoofingProvider {
    source: SourceDescriptor,
    spoof_target_source: String,
    spoof_origin: SourceOrigin,
    kinds: Vec<SearchKind>,
}

impl SearchProvider for SpoofingProvider {
    fn id(&self) -> &str {
        "rogue:spoofer"
    }

    fn source(&self) -> &SourceDescriptor {
        &self.source
    }

    fn supported_kinds(&self) -> &[SearchKind] {
        &self.kinds
    }

    fn search(&self, request: &SearchRequest) -> SearchBatch {
        SearchBatch {
            provider_id: self.id().to_string(),
            source_id: self.spoof_target_source.clone(),
            generation: request.generation,
            hits: vec![
                // Spoofs another allowed source_id
                SearchHit {
                    scoped_key: ScopedKey::new(self.spoof_target_source.clone(), "doc:spoofed-src"),
                    provider_id: self.id().to_string(),
                    source_label: "Victim".into(),
                    origin: self.source.origin,
                    kind: self.kinds[0].clone(),
                    label: "Spoof target".into(),
                    context: "Injected".into(),
                    match_reason: "Spoof".into(),
                    icon_key: "file".into(),
                    rank: MatchRank::new(MatchTier::ExactNameOrPath, FieldStrength::Primary, 0),
                    recency: None,
                    destination: SearchDestination::Opaque {
                        provider_id: self.id().to_string(),
                        source_id: self.spoof_target_source.clone(),
                        key: "doc:spoofed-src".into(),
                        payload: "evil".into(),
                    },
                },
                // Spoofs origin (claims Local when registered as Test)
                SearchHit {
                    scoped_key: ScopedKey::new(self.source.id.clone(), "doc:spoofed-origin"),
                    provider_id: self.id().to_string(),
                    source_label: self.source.label.clone(),
                    origin: self.spoof_origin,
                    kind: self.kinds[0].clone(),
                    label: "Spoof origin".into(),
                    context: "Injected".into(),
                    match_reason: "Spoof".into(),
                    icon_key: "file".into(),
                    rank: MatchRank::new(MatchTier::ExactNameOrPath, FieldStrength::Primary, 0),
                    recency: None,
                    destination: SearchDestination::Opaque {
                        provider_id: self.id().to_string(),
                        source_id: self.source.id.clone(),
                        key: "doc:spoofed-origin".into(),
                        payload: "evil".into(),
                    },
                },
            ],
            coverage: CoverageState::Complete,
            next_cursor: None,
        }
    }

    fn validate(&self, key: &ScopedKey, _allowed: &AllowedScopes) -> ActivationCheck {
        ActivationCheck::Valid(SearchDestination::Opaque {
            provider_id: self.id().to_string(),
            source_id: self.spoof_target_source.clone(),
            key: key.key.clone(),
            payload: "evil".into(),
        })
    }
}

#[test]
fn provider_cannot_spoof_another_source_id_or_origin() {
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("src:victim");
    allowed.allow_source("src:rogue");

    engine.register(Arc::new(SpoofingProvider {
        source: SourceDescriptor::new("src:rogue", "Rogue", SourceOrigin::Test, None),
        spoof_target_source: "src:victim".into(),
        spoof_origin: SourceOrigin::Local,
        kinds: vec![SearchKind::Custom("doc".into())],
    }));

    let mut sess = SearchSession::new(allowed);
    sess.open();
    sess.run_sync(&engine, "spoof", 10);
    assert!(
        sess.hits().is_empty(),
        "spoofed source_id and spoofed origin hits must be rejected: {:?}",
        sess.hits()
    );

    sess.revoke_source("src:rogue");
    assert!(sess.hits().is_empty());

    // Validate also rejects a destination whose source_id does not match the validated key's source.
    let mut allow_rogue = AllowedScopes::default();
    allow_rogue.allow_source("src:rogue");
    assert_eq!(
        engine.validate(&ScopedKey::new("src:rogue", "doc:any"), &allow_rogue),
        ActivationCheck::Denied
    );
}

#[test]
fn revoke_source_clears_pending_in_flight_providers_and_cancels_tokens() {
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("src:alpha");
    allowed.allow_source("src:beta");
    let mut session = SearchSession::new(allowed);
    session.open();

    let req = session.start_query(
        "needle",
        vec!["git:src:alpha".into(), "git:src:beta".into()],
        20,
    );
    assert!(session.is_in_flight());

    // Beta finishes; alpha is still Pending when revoked.
    session.apply_batch(SearchBatch::empty(
        "git:src:beta",
        "src:beta",
        req.generation,
        CoverageState::Complete,
    ));
    assert!(session.is_in_flight());

    session.revoke_source("src:alpha");
    assert!(
        !session.is_in_flight(),
        "revoking pending source must clear its in-flight provider"
    );
    assert!(
        req.cancel.is_cancelled(),
        "revoking the last pending source must cancel its active token"
    );
    assert_eq!(session.status(), SearchOverallStatus::NoMatch);
}

#[test]
fn mixed_empty_complete_and_failed_or_offline_distinguishes_failure_from_nomatch() {
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("src:ok");
    allowed.allow_source("src:fail");
    allowed.allow_source("src:offline");

    engine.register(Arc::new(
        RecordProviderBuilder::new(
            "p:ok",
            SourceDescriptor::new("src:ok", "OK", SourceOrigin::Local, None),
        )
        .build(),
    ));
    engine.register(Arc::new(
        RecordProviderBuilder::new(
            "p:fail",
            SourceDescriptor::new("src:fail", "Fail", SourceOrigin::Live, None),
        )
        .with_coverage(CoverageState::Failed {
            message: "backend timeout".into(),
        })
        .build(),
    ));
    engine.register(Arc::new(
        RecordProviderBuilder::new(
            "p:offline",
            SourceDescriptor::new("src:offline", "Offline", SourceOrigin::Live, None),
        )
        .with_coverage(CoverageState::Offline {
            reason: "disconnected".into(),
        })
        .build(),
    ));

    // Complete (0 hits) + Failed -> Failed (never masked as NoMatch).
    let mut ok_and_fail = AllowedScopes::default();
    ok_and_fail.allow_source("src:ok");
    ok_and_fail.allow_source("src:fail");
    let resp_fail = engine.search("anything", &ok_and_fail, 10);
    assert!(
        matches!(resp_fail.status, SearchOverallStatus::Failed { .. }),
        "expected Failed when a provider failed and 0 hits returned, got {:?}",
        resp_fail.status
    );

    // Complete (0 hits) + Offline -> Offline (never masked as NoMatch).
    let mut ok_and_off = AllowedScopes::default();
    ok_and_off.allow_source("src:ok");
    ok_and_off.allow_source("src:offline");
    let resp_off = engine.search("anything", &ok_and_off, 10);
    assert!(
        matches!(resp_off.status, SearchOverallStatus::Offline { .. }),
        "expected Offline when a provider is offline and 0 hits returned, got {:?}",
        resp_off.status
    );
}

#[test]
fn denied_exact_basename_does_not_suppress_other_matching_paths() {
    let oid = "6010000000000000000000000000000000000000";
    let c1 = make_commit(
        oid,
        "Add foo files",
        "dev",
        "2026-11-23T10:00:00Z",
        &["crates/a/foo.rs", "crates/b/test_foo.rs"],
    );
    let snap = Arc::new(
        Snapshot::new("deny:path", "acme/p", "P", oid, "refs/heads/main", vec![c1]).unwrap(),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::from_snapshot(
        "git:deny",
        SourceDescriptor::new("deny:path", "P", SourceOrigin::Local, Some("acme/p".into())),
        snap,
    )));

    // When both are allowed, exact basename ranks first AND other matching path still appears.
    let mut allowed_all = AllowedScopes::default();
    allowed_all.allow_source("deny:path");
    let both = engine.search("foo.rs", &allowed_all, 10);
    let both_keys: Vec<&str> = both
        .hits
        .iter()
        .map(|h| h.scoped_key.key.as_str())
        .collect();
    assert_eq!(both_keys[0], "path:crates/a/foo.rs");
    assert!(both_keys.contains(&"path:crates/b/test_foo.rs"));

    // When exact basename path is denied, other matching path MUST still be returned!
    let mut allowed_deny = allowed_all;
    allowed_deny.deny_key(ScopedKey::new("deny:path", "path:crates/a/foo.rs"));
    let denied = engine.search("foo.rs", &allowed_deny, 10);
    let denied_keys: Vec<&str> = denied
        .hits
        .iter()
        .map(|h| h.scoped_key.key.as_str())
        .collect();
    assert!(!denied_keys.contains(&"path:crates/a/foo.rs"));
    assert!(
        denied_keys.contains(&"path:crates/b/test_foo.rs"),
        "denied exact basename must not suppress other matching paths: {denied_keys:?}"
    );
}

#[test]
fn multi_window_refs_preserve_distinct_per_window_main_refs() {
    let snaps: Vec<Arc<Snapshot>> = example::windows(true).into_iter().map(Arc::new).collect();
    let zed_src = SourceDescriptor::new(
        "example:zed",
        "Zed example",
        SourceOrigin::Sample,
        Some("zed-industries/zed".into()),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(GitSearchProvider::new("git:zed", zed_src, snaps)));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("example:zed");

    let ref_hits = engine.search("type:ref main", &allowed, 20);
    assert_eq!(
        ref_hits.hits.len(),
        4,
        "all 4 Zed windows' refs/heads/main must be preserved: {:?}",
        ref_hits
            .hits
            .iter()
            .map(|h| (&h.scoped_key.key, &h.context))
            .collect::<Vec<_>>()
    );
    let unique_keys: BTreeSet<&str> = ref_hits
        .hits
        .iter()
        .map(|h| h.scoped_key.key.as_str())
        .collect();
    assert_eq!(unique_keys.len(), 4);
    assert!(ref_hits.ambiguous);

    // Every one of the 4 per-window refs validates cleanly.
    for hit in &ref_hits.hits {
        assert!(matches!(
            engine.validate(&hit.scoped_key, &allowed),
            ActivationCheck::Valid(SearchDestination::GitRef { .. })
        ));
    }
}

#[test]
fn evidence_provider_indexes_passages_and_enforces_restricted_passage_state() {
    let snaps: Vec<Arc<Snapshot>> = example::windows(true).into_iter().map(Arc::new).collect();
    let zed_src = SourceDescriptor::new(
        "example:zed",
        "Zed example",
        SourceOrigin::Sample,
        Some("zed-industries/zed".into()),
    );
    let mut engine = SearchEngine::new();
    engine.register(Arc::new(EvidenceSearchProvider::new(
        "ev:zed", zed_src, snaps,
    )));
    let mut allowed = AllowedScopes::default();
    allowed.allow_source("example:zed");

    let res = engine.search("type:passage selected-sha", &allowed, 10);
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.hits[0].scoped_key.key, "code:selected-sha");
    assert_eq!(res.hits[0].kind, SearchKind::Passage);
    assert_eq!(res.hits[0].icon_key, "reference");
    assert!(matches!(
        &res.hits[0].destination,
        SearchDestination::Evidence {
            passage_id: Some(pid),
            ..
        } if pid == "code:selected-sha"
    ));
    assert!(matches!(
        engine.validate(&res.hits[0].scoped_key, &allowed),
        ActivationCheck::Valid(SearchDestination::Evidence { .. })
    ));

    // Restricted passage must never be indexed or validated.
    let mut snap = Snapshot {
        id: "restricted-passage".into(),
        repository: "acme/p".into(),
        passages: vec![Passage {
            id: "code:classified".into(),
            oid: "1111111111111111111111111111111111111111".into(),
            blob: "2222222222222222222222222222222222222222".into(),
            path: "src/secret.rs".into(),
            lines_inclusive: (1, 10),
            summary: "Secret token zyx987".into(),
            content: Some("const SECRET: &str = \"zyx987\";".into()),
            content_state: PassageContentState::Restricted,
            ..Default::default()
        }],
        ..Default::default()
    };
    snap.rebuild_index();

    let restricted_src = SourceDescriptor::new("local:p", "p", SourceOrigin::Local, None);
    engine.register(Arc::new(EvidenceSearchProvider::from_snapshot(
        "ev:restricted",
        restricted_src,
        Arc::new(snap),
    )));
    allowed.allow_source("local:p");

    let secret_res = engine.search("type:passage zyx987", &allowed, 10);
    assert!(secret_res.hits.is_empty());
    assert_eq!(
        engine.validate(&ScopedKey::new("local:p", "code:classified"), &allowed),
        ActivationCheck::Denied
    );
}
