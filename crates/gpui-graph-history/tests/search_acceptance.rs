//! Headless acceptance test suite for all 20 search vectors in `fixtures/acceptance.json`,
//! pre/post replay visibility, path revision grouping, and 28-key trusted icon compliance.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui_graph_history::example;
use gpui_graph_history::search::{
    ActivationOutcome, AllowedScopes, EvidenceSearchProvider, GitSearchProvider, OidFormat,
    RecordProviderBuilder, SearchDestination, SearchEngine, SearchKind, SearchOverallStatus,
    SearchRecord, SearchSession, SourceDescriptor, SourceOrigin,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct AcceptanceFile {
    extra_objects: Vec<ExtraObject>,
    search: Vec<SearchVector>,
    glyph_keys: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct ExtraObject {
    key: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    oid: Option<String>,
    provider: String,
    origin: String,
    #[serde(default = "default_true")]
    accessible: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct SearchVector {
    query: String,
    action: String,
    expected: Vec<String>,
    #[serde(default)]
    destination: Option<String>,
    #[serde(default)]
    known_changes: Vec<String>,
    #[serde(default)]
    unfold: Option<String>,
    #[serde(default)]
    enable: Option<String>,
    #[serde(default)]
    forbid: Vec<String>,
}

fn load_acceptance() -> AcceptanceFile {
    serde_json::from_str(include_str!("../fixtures/acceptance.json"))
        .expect("fixtures/acceptance.json should deserialize")
}

fn zed_source() -> SourceDescriptor {
    SourceDescriptor {
        id: "example:zed".into(),
        label: "Zed example".into(),
        origin: SourceOrigin::Sample,
        repository: Some("zed-industries/zed".into()),
        oid_format: OidFormat::Sha1,
    }
}

fn build_engine(
    acceptance: &AcceptanceFile,
    replayed: bool,
    enabled_test_provider: Option<&str>,
) -> (SearchEngine, AllowedScopes) {
    let mut engine = SearchEngine::new();
    let mut allowed = AllowedScopes::default();

    let snapshots: Vec<Arc<_>> = example::windows(replayed)
        .into_iter()
        .map(Arc::new)
        .collect();
    let zed = zed_source();
    engine.register(Arc::new(GitSearchProvider::new(
        "git:example:zed",
        zed.clone(),
        snapshots.clone(),
    )));
    engine.register(Arc::new(EvidenceSearchProvider::new(
        "evidence:example:zed",
        zed,
        snapshots,
    )));
    allowed.allow_source("example:zed");

    // Register sample-compute always (representing the enabled native Compute sample).
    let compute_source = SourceDescriptor {
        id: "sample-compute".into(),
        label: "Sample Compute".into(),
        origin: SourceOrigin::Sample,
        repository: None,
        oid_format: OidFormat::Sha1,
    };
    let mut compute_builder = RecordProviderBuilder::new("sample-compute", compute_source);
    for obj in acceptance
        .extra_objects
        .iter()
        .filter(|o| o.provider == "sample-compute")
    {
        let label = obj.label.as_deref().unwrap_or(&obj.key);
        let record = if let Some(id) = obj.key.strip_prefix("machine:") {
            SearchRecord::compute_machine("sample-compute", id, label, "Sample machine")
        } else if let Some(id) = obj.key.strip_prefix("run:") {
            SearchRecord::compute_run("sample-compute", id, label, "Build server · search", "")
        } else if let Some(rest) = obj.key.strip_prefix("build:") {
            let (machine, build_id) = rest.split_once('/').expect("build:<machine>/<id>");
            let machine_label = match machine {
                "mac-mini" => "Mac mini",
                "build-server" => "Build server",
                other => other,
            };
            SearchRecord::compute_build(
                "sample-compute",
                machine,
                build_id,
                label,
                format!("{machine_label} · build {build_id}"),
            )
        } else {
            panic!("unexpected sample-compute key: {}", obj.key);
        };
        compute_builder = compute_builder.record(record.with_accessible(obj.accessible));
    }
    engine.register(Arc::new(compute_builder.build()));
    allowed.allow_source("sample-compute");

    // Register test-only provider ONLY when explicitly enabled by the test vector.
    if let Some(provider_name) = enabled_test_provider {
        let origin = acceptance
            .extra_objects
            .iter()
            .find(|o| o.provider == provider_name)
            .map(|o| match o.origin.as_str() {
                "native-sample" => SourceOrigin::Sample,
                _ => SourceOrigin::Test,
            })
            .unwrap_or(SourceOrigin::Test);
        let test_source = SourceDescriptor {
            id: provider_name.into(),
            label: format!("Test provider ({provider_name})"),
            origin,
            repository: None,
            oid_format: OidFormat::Sha1,
        };
        let mut builder = RecordProviderBuilder::new(provider_name, test_source);
        for obj in acceptance
            .extra_objects
            .iter()
            .filter(|o| o.provider == provider_name)
        {
            let label = obj.label.as_deref().unwrap_or(&obj.key);
            let kind = if obj.key.starts_with("doc:") {
                SearchKind::Custom("document".into())
            } else {
                SearchKind::Custom("synthetic".into())
            };
            let mut rec = SearchRecord::opaque(
                provider_name,
                provider_name,
                &obj.key,
                kind,
                label,
                provider_name,
                &obj.key,
            )
            .with_accessible(obj.accessible)
            .with_icon(if obj.key.starts_with("doc:") {
                "file"
            } else {
                "terminal"
            });
            if let Some(oid) = &obj.oid {
                rec = rec.with_oid(oid.clone());
            }
            builder = builder.record(rec);
        }
        engine.register(Arc::new(builder.build()));
        allowed.allow_source(provider_name);
    }

    (engine, allowed)
}

#[test]
fn all_20_acceptance_search_vectors_pass() {
    let acceptance = load_acceptance();
    assert_eq!(
        acceptance.search.len(),
        20,
        "expected exactly 20 search vectors"
    );

    let trusted_icons: BTreeSet<&str> = acceptance
        .glyph_keys
        .values()
        .flatten()
        .map(String::as_str)
        .collect();
    assert_eq!(trusted_icons.len(), 28, "expected 28 trusted glyph keys");

    for (idx, vector) in acceptance.search.iter().enumerate() {
        let (engine, allowed) = build_engine(&acceptance, true, vector.enable.as_deref());
        let mut session = SearchSession::new(allowed);
        session.open();
        let status = session.run_sync(&engine, &vector.query, 50);

        // Every returned hit MUST carry a trusted icon key from the 28-key catalog.
        for hit in session.hits() {
            assert!(
                trusted_icons.contains(hit.icon_key.as_str()),
                "vector #{idx} (`{}`): untrusted icon key `{}` on `{}`",
                vector.query,
                hit.icon_key,
                hit.scoped_key.key
            );
        }

        match vector.action.as_str() {
            "first" => {
                assert!(
                    !session.is_ambiguous(),
                    "vector #{idx} (`{}`): expected unambiguous `first`, got ambiguous: {:?}",
                    vector.query,
                    session
                        .ambiguous_candidates()
                        .iter()
                        .map(|h| &h.scoped_key.key)
                        .collect::<Vec<_>>()
                );
                let top = session.hits().first().unwrap_or_else(|| {
                    panic!(
                        "vector #{idx} (`{}`): expected top hit, got none",
                        vector.query
                    )
                });
                assert_eq!(
                    top.scoped_key.key,
                    vector.expected[0],
                    "vector #{idx} (`{}`): wrong top hit; all hits: {:?}",
                    vector.query,
                    session
                        .hits()
                        .iter()
                        .map(|h| (&h.scoped_key.key, h.rank))
                        .collect::<Vec<_>>()
                );

                let outcome = session.commit_activation(&engine, None);
                let ActivationOutcome::Activated { destination, .. } = outcome else {
                    panic!(
                        "vector #{idx} (`{}`): expected Activated, got {:?}",
                        vector.query, outcome
                    );
                };

                if let Some(expected_dest) = &vector.destination {
                    match expected_dest.as_str() {
                        "Git / Commits / Details" => assert!(
                            matches!(destination, SearchDestination::GitCommit { .. }),
                            "vector #{idx}: expected GitCommit, got {:?}",
                            destination
                        ),
                        "Git / Decisions / Details" => assert!(
                            matches!(destination, SearchDestination::Evidence { .. }),
                            "vector #{idx}: expected Evidence, got {:?}",
                            destination
                        ),
                        "Compute / Machines" => assert!(
                            matches!(destination, SearchDestination::Compute { .. }),
                            "vector #{idx}: expected Compute, got {:?}",
                            destination
                        ),
                        other => panic!("unexpected destination expectation: {other}"),
                    }
                }

                if let Some(expected_window) = &vector.unfold {
                    match destination {
                        SearchDestination::GitCommit { snapshot_id, .. } => {
                            let suffix = format!(":{expected_window}");
                            assert!(
                                snapshot_id == *expected_window || snapshot_id.ends_with(&suffix),
                                "vector #{idx} (`{}`): wrong target window `{snapshot_id}` (expected `{expected_window}`)",
                                vector.query
                            );
                        }
                        other => panic!(
                            "vector #{idx} (`{}`): expected GitCommit for unfold, got {:?}",
                            vector.query, other
                        ),
                    }
                }
            }
            "includes" => {
                let returned_keys: BTreeSet<&str> = session
                    .hits()
                    .iter()
                    .map(|h| h.scoped_key.key.as_str())
                    .collect();
                for expected_key in &vector.expected {
                    assert!(
                        returned_keys.contains(expected_key.as_str()),
                        "vector #{idx} (`{}`): missing `{expected_key}` in {:?}",
                        vector.query,
                        returned_keys
                    );
                }

                // Verify direct passage jump on the review excerpt hit (§5).
                if vector.expected.iter().any(|k| k == "review:6020488479") {
                    let review_hit = session
                        .hits()
                        .iter()
                        .find(|h| h.scoped_key.key == "review:6020488479")
                        .expect("review:6020488479 hit");
                    assert!(
                        matches!(
                            &review_hit.destination,
                            SearchDestination::Evidence {
                                passage_id: Some(pid),
                                ..
                            } if pid == "code:selected-sha"
                        ),
                        "expected review:6020488479 to carry linked passage `code:selected-sha`, got {:?}",
                        review_hit.destination
                    );
                }

                if !vector.known_changes.is_empty() {
                    let path_hit = session
                        .hits()
                        .iter()
                        .find(|h| h.scoped_key.key == vector.expected[0])
                        .expect("expected path hit present");
                    let SearchDestination::GitPath { revisions, .. } = &path_hit.destination else {
                        panic!(
                            "expected GitPath destination, got {:?}",
                            path_hit.destination
                        );
                    };
                    let revision_keys: BTreeSet<&str> =
                        revisions.iter().map(|r| r.commit_key.as_str()).collect();
                    for expected_commit in &vector.known_changes {
                        assert!(
                            revision_keys.contains(expected_commit.as_str()),
                            "vector #{idx} (`{}`): missing known change `{expected_commit}` in {:?}",
                            vector.query,
                            revision_keys
                        );
                    }
                }
            }
            "choose" => {
                assert!(
                    session.is_ambiguous(),
                    "vector #{idx} (`{}`): expected ambiguous choice, got hits {:?}",
                    vector.query,
                    session
                        .hits()
                        .iter()
                        .map(|h| (&h.scoped_key.key, h.rank))
                        .collect::<Vec<_>>()
                );
                let outcome = session.commit_activation(&engine, None);
                let ActivationOutcome::Ambiguous { candidates } = outcome else {
                    panic!(
                        "vector #{idx} (`{}`): Return on ambiguous query must NOT jump, got {:?}",
                        vector.query, outcome
                    );
                };
                let candidate_keys: BTreeSet<&str> = candidates
                    .iter()
                    .map(|h| h.scoped_key.key.as_str())
                    .collect();
                for expected_key in &vector.expected {
                    assert!(
                        candidate_keys.contains(expected_key.as_str()),
                        "vector #{idx} (`{}`): missing ambiguous candidate `{expected_key}` in {:?}",
                        vector.query,
                        candidate_keys
                    );
                }

                // Explicit selection resolves ambiguity.
                let chosen_key = candidates[1].scoped_key.clone();
                assert!(session.select_key(&chosen_key));
                assert!(!session.is_ambiguous());
                let resolved = session.commit_activation(&engine, None);
                assert!(
                    matches!(resolved, ActivationOutcome::Activated { ref hit, .. } if hit.scoped_key == chosen_key),
                    "vector #{idx} (`{}`): explicit selection must resolve ambiguity, got {:?}",
                    vector.query,
                    resolved
                );
            }
            "none" => {
                assert!(
                    session.hits().is_empty(),
                    "vector #{idx} (`{}`): expected no hits, got {:?}",
                    vector.query,
                    session
                        .hits()
                        .iter()
                        .map(|h| (&h.scoped_key.key, &h.match_reason))
                        .collect::<Vec<_>>()
                );
                assert_eq!(status, SearchOverallStatus::NoMatch);
                if !vector.forbid.is_empty() {
                    // Verify no inaccessible record leaked into status, coverage, or hits.
                    assert_eq!(session.hits().len(), 0);
                    assert!(session.highlighted().is_none());
                    for status_entry in session.coverage().values() {
                        let rendered = format!("{status_entry:?}");
                        assert!(
                            !rendered.contains("Unpublished") && !rendered.contains("doc:private"),
                            "restricted object leaked into provider status: {rendered}"
                        );
                    }
                }
            }
            other => panic!("unknown action `{other}` in vector #{idx}"),
        }
    }
}

#[test]
fn pre_replay_hides_new_head_from_commit_and_path_search() {
    let acceptance = load_acceptance();
    let (engine_before, allowed_before) = build_engine(&acceptance, false, None);
    let mut before = SearchSession::new(allowed_before);
    before.run_sync(&engine_before, "d5b6a7f", 20);
    assert!(
        before.hits().is_empty(),
        "new HEAD d5b6a7f must stay hidden before replay"
    );

    before.run_sync(&engine_before, "git_graph.rs", 20);
    let path_hit = before
        .hits()
        .iter()
        .find(|h| h.scoped_key.key == "path:crates/git_ui/src/git_graph.rs")
        .expect("git_graph.rs should exist before replay");
    if let SearchDestination::GitPath { revisions, .. } = &path_hit.destination {
        assert!(
            revisions
                .iter()
                .all(|r| r.commit_key != "commit:d5b6a7f1ec4610dd58ee71a199581eed3ac5ada0"),
            "d5b6a7f must not appear in path revisions before replay"
        );
        assert!(
            revisions
                .iter()
                .any(|r| r.commit_key == "commit:9bf75d543485f1778362fedf27faf245146da531"),
            "9bf75d5 must appear in path revisions before replay"
        );
    } else {
        panic!("expected GitPath destination");
    }

    let (engine_after, allowed_after) = build_engine(&acceptance, true, None);
    let mut after = SearchSession::new(allowed_after);
    after.run_sync(&engine_after, "d5b6a7f", 20);
    assert_eq!(
        after.hits().first().map(|h| h.scoped_key.key.as_str()),
        Some("commit:d5b6a7f1ec4610dd58ee71a199581eed3ac5ada0"),
        "new HEAD d5b6a7f must appear after replay"
    );
}
