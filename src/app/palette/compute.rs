//! Pure search adapters bridging real Compute (`Fleet`) and authorized Git `Snapshot`s
//! into `gpui_graph_history::search` providers (§5, §9, Tests E & H).
//!
//! Zero GPUI dependencies, zero job dispatch, and strict pre-index access filtering.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui_graph_history::model::{ObjectFormat, Snapshot, SourceKind};
use gpui_graph_history::search::{
    EvidenceSearchProvider, GitSearchProvider, OidFormat, RecordProviderBuilder, SearchProvider,
    SearchRecord, SourceDescriptor, SourceOrigin,
};

use crate::builds::BuildQueue;
use crate::telemetry::{Fleet, Origin};

/// Stable source ID for the bundled synthetic Compute sample.
pub(crate) const SAMPLE_COMPUTE_SOURCE_ID: &str = "sample-compute";
/// Stable source ID for the bundled offline Zed example windows.
pub(crate) const EXAMPLE_ZED_SOURCE_ID: &str = "example:zed";

/// Grouping of authorized Git snapshots sharing one logical `SourceDescriptor`.
pub(crate) struct GitSourceGroup {
    pub(crate) descriptor: SourceDescriptor,
    pub(crate) snapshots: Vec<Arc<Snapshot>>,
}

/// Maps `model::ObjectFormat` into `search::OidFormat`.
pub(crate) const fn map_oid_format(format: ObjectFormat) -> OidFormat {
    match format {
        ObjectFormat::Sha1 => OidFormat::Sha1,
        ObjectFormat::Sha256 => OidFormat::Sha256,
    }
}

/// Builds the `SourceDescriptor` for the current Compute `Fleet`, keeping sample and live
/// origins strictly separate (§5).
pub(crate) fn compute_source_descriptor(fleet: &Fleet) -> SourceDescriptor {
    match &fleet.origin {
        Origin::Synthetic => SourceDescriptor {
            id: SAMPLE_COMPUTE_SOURCE_ID.to_owned(),
            label: "Sample Compute".to_owned(),
            origin: SourceOrigin::Sample,
            repository: None,
            oid_format: OidFormat::Sha1,
        },
        Origin::Live { from } => SourceDescriptor {
            id: format!("live-compute:{from}"),
            label: format!("Compute · {from}"),
            origin: SourceOrigin::Live,
            repository: None,
            oid_format: OidFormat::Sha1,
        },
    }
}

/// Builds a pure `SearchProvider` over the real `Fleet` machines, runs, and known build queues.
/// Never fabricates entries and never dispatches jobs.
pub(crate) fn build_compute_provider(fleet: &Fleet) -> Arc<dyn SearchProvider> {
    let source = compute_source_descriptor(fleet);
    let source_id = source.id.clone();
    let mut builder = RecordProviderBuilder::new(source_id.clone(), source);

    for machine in &fleet.machines {
        let status = machine
            .absence()
            .unwrap_or_else(|| machine.health().label().to_owned());
        let context = if machine.cores > 0 {
            format!("{} · {} cores · {status}", machine.system, machine.cores)
        } else {
            format!("{} · {status}", machine.system)
        };
        builder = builder.record(SearchRecord::compute_machine(
            source_id.clone(),
            machine.id.clone(),
            machine.name.clone(),
            context,
        ));
    }

    for run in &fleet.runs {
        let machine_name = fleet
            .machine(&run.machine)
            .map_or(run.machine.as_str(), |m| m.name.as_str());
        let place = run.place();
        let context = if place.is_empty() {
            format!("{machine_name} · {}", run.state.label())
        } else {
            format!("{machine_name} · {place} · {}", run.state.label())
        };
        let mut body_parts = Vec::with_capacity(run.thread.len() + 3);
        if !run.workspace.is_empty() {
            body_parts.push(run.workspace.as_str());
        }
        if !run.branch.is_empty() {
            body_parts.push(run.branch.as_str());
        }
        if !run.agent.is_empty() {
            body_parts.push(run.agent.as_str());
        }
        for turn in &run.thread {
            body_parts.push(turn.text);
        }
        let body = body_parts.join(" ");
        builder = builder.record(SearchRecord::compute_run(
            source_id.clone(),
            run.id.clone(),
            run.title.clone(),
            context,
            body,
        ));
    }

    for (machine_id, queue) in &fleet.builds {
        let BuildQueue::Known { builds, current } = queue else {
            continue;
        };
        let machine_name = fleet
            .machine(machine_id)
            .map_or(machine_id.as_str(), |m| m.name.as_str());
        let stale_suffix = if *current { "" } else { " · Stale queue" };
        for build in builds {
            let context = format!("{machine_name} · {}{stale_suffix}", build.state_label());
            builder = builder.record(SearchRecord::compute_build(
                source_id.clone(),
                machine_id.clone(),
                build.id.clone(),
                build.name.clone(),
                context,
            ));
        }
    }

    Arc::new(builder.build())
}

/// Returns true when a snapshot belongs to the bundled offline Zed example.
pub(crate) fn is_example_snapshot(snap: &Snapshot) -> bool {
    snap.source.kind == SourceKind::Example
        || snap.case_id.is_some()
        || snap.id.starts_with("zed-example:")
}

/// Computes the canonical search `source_id` for a Git snapshot, guaranteeing that a local clone
/// of the same repository never collides with the bundled Zed example (§5).
pub(crate) fn git_source_id_for_snapshot(snap: &Snapshot) -> String {
    if is_example_snapshot(snap) {
        return EXAMPLE_ZED_SOURCE_ID.to_owned();
    }
    let raw = if !snap.id.is_empty() {
        snap.id.as_str()
    } else if !snap.source.source_id.is_empty() {
        snap.source.source_id.as_str()
    } else {
        "local"
    };
    if raw == EXAMPLE_ZED_SOURCE_ID {
        format!("local:{raw}")
    } else {
        raw.to_owned()
    }
}

/// Returns true when a snapshot is explicitly revoked or marked `VisibilityScope::Restricted`.
pub(crate) fn is_snapshot_revoked(snap: &Snapshot, revoked: &BTreeSet<String>) -> bool {
    if !snap.source.visibility.is_accessible() {
        return true;
    }
    if is_example_snapshot(snap) && revoked.contains(EXAMPLE_ZED_SOURCE_ID) {
        return true;
    }
    revoked.contains(&snap.id)
        || (!snap.source.source_id.is_empty() && revoked.contains(&snap.source.source_id))
}

/// Groups currently open, non-revoked Git snapshots into distinct `SourceDescriptor`s:
/// all Zed example windows share one `SourceOrigin::Sample` descriptor (`"example:zed"`),
/// while every local repository/worktree keeps its own `SourceOrigin::Local` descriptor.
pub(crate) fn group_authorized_git_sources(
    sources: &[Arc<Snapshot>],
    revoked: &BTreeSet<String>,
) -> Vec<GitSourceGroup> {
    let mut example_snapshots: Vec<Arc<Snapshot>> = Vec::new();
    let mut local_groups: Vec<GitSourceGroup> = Vec::new();

    for snap in sources {
        if is_snapshot_revoked(snap, revoked) {
            continue;
        }
        if is_example_snapshot(snap) {
            example_snapshots.push(Arc::clone(snap));
        } else {
            let source_id = git_source_id_for_snapshot(snap);
            let label = if !snap.title.is_empty() {
                snap.title.clone()
            } else if !snap.repository.is_empty() {
                snap.repository.clone()
            } else {
                source_id.clone()
            };
            let descriptor = SourceDescriptor {
                id: source_id,
                label,
                origin: SourceOrigin::Local,
                repository: (!snap.repository.is_empty()).then(|| snap.repository.clone()),
                oid_format: map_oid_format(snap.source.oid_format),
            };
            local_groups.push(GitSourceGroup {
                descriptor,
                snapshots: vec![Arc::clone(snap)],
            });
        }
    }

    let mut groups =
        Vec::with_capacity(local_groups.len() + usize::from(!example_snapshots.is_empty()));
    if !example_snapshots.is_empty() {
        let first = &example_snapshots[0];
        let repository = (!first.repository.is_empty())
            .then(|| first.repository.clone())
            .or_else(|| Some("zed-industries/zed".to_owned()));
        let descriptor = SourceDescriptor {
            id: EXAMPLE_ZED_SOURCE_ID.to_owned(),
            label: "Zed example".to_owned(),
            origin: SourceOrigin::Sample,
            repository,
            oid_format: map_oid_format(first.source.oid_format),
        };
        groups.push(GitSourceGroup {
            descriptor,
            snapshots: example_snapshots,
        });
    }
    groups.extend(local_groups);
    groups
}

/// Constructs both `GitSearchProvider` and `EvidenceSearchProvider` for each authorized group.
pub(crate) fn build_git_providers(
    sources: &[Arc<Snapshot>],
    revoked: &BTreeSet<String>,
) -> Vec<(String, Arc<dyn SearchProvider>)> {
    let groups = group_authorized_git_sources(sources, revoked);
    let mut out: Vec<(String, Arc<dyn SearchProvider>)> = Vec::with_capacity(groups.len() * 2);
    for group in groups {
        let source_id = group.descriptor.id.clone();
        let git_provider: Arc<dyn SearchProvider> = Arc::new(GitSearchProvider::new(
            format!("git:{source_id}"),
            group.descriptor.clone(),
            group.snapshots.clone(),
        ));
        let evidence_provider: Arc<dyn SearchProvider> = Arc::new(EvidenceSearchProvider::new(
            format!("evidence:{source_id}"),
            group.descriptor,
            group.snapshots,
        ));
        out.push((source_id.clone(), git_provider));
        out.push((source_id, evidence_provider));
    }
    out
}

/// Checks whether a Compute destination key (`machine:<id>`, `run:<id>`, `build:<machine>/<id>`)
/// still exists in the current `Fleet`.
pub(crate) fn compute_hit_exists(fleet: &Fleet, key: &str) -> bool {
    if let Some(id) = key.strip_prefix("machine:") {
        return fleet.machine(id).is_some();
    }
    if let Some(id) = key.strip_prefix("run:") {
        return fleet.run(id).is_some();
    }
    if let Some(rest) = key.strip_prefix("build:")
        && let Some((machine_id, build_id)) = rest.split_once('/')
    {
        return fleet
            .builds_on(machine_id)
            .builds()
            .iter()
            .any(|b| b.id == build_id);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_graph_history::example;
    use gpui_graph_history::model::{Commit, SourceMeta, VisibilityScope};
    use gpui_graph_history::search::{
        ActivationOutcome, AllowedScopes, RecordProviderBuilder, SearchEngine, SearchKind,
        SearchRecord, SearchSession,
    };

    #[test]
    fn compute_provider_indexes_real_fleet_without_dispatch() {
        let fleet = crate::fixture::fleet();
        let desc = compute_source_descriptor(&fleet);
        assert_eq!(desc.id, SAMPLE_COMPUTE_SOURCE_ID);
        assert_eq!(desc.origin, SourceOrigin::Sample);

        let provider = build_compute_provider(&fleet);
        let mut engine = SearchEngine::new();
        engine.register(provider);
        let mut allowed = AllowedScopes::default();
        allowed.allow_source(SAMPLE_COMPUTE_SOURCE_ID);

        let mac = engine.search("Mac mini", &allowed, 20);
        assert_eq!(
            mac.hits.first().map(|h| h.scoped_key.key.as_str()),
            Some("machine:mac-mini")
        );

        let run = engine.search("Rebuild search index", &allowed, 20);
        assert_eq!(
            run.hits.first().map(|h| h.scoped_key.key.as_str()),
            Some("run:index-rebuild")
        );

        // Identically named builds on Mac mini and Build server must require explicit choice.
        let mut session = SearchSession::new(allowed);
        session.open();
        session.run_sync(&engine, "Search engine", 20);
        assert!(session.is_ambiguous());
        let keys: Vec<&str> = session
            .hits()
            .iter()
            .map(|h| h.scoped_key.key.as_str())
            .collect();
        assert!(keys.contains(&"build:mac-mini/m1"));
        assert!(keys.contains(&"build:build-server/b1"));
        // Every build hit is labeled by its machine.
        for hit in session.hits() {
            if hit.scoped_key.key == "build:mac-mini/m1" {
                assert!(hit.context.contains("Mac mini"));
            }
            if hit.scoped_key.key == "build:build-server/b1" {
                assert!(hit.context.contains("Build server"));
            }
        }
        assert!(matches!(
            session.commit_activation(&engine, None),
            ActivationOutcome::Ambiguous { .. }
        ));

        assert!(compute_hit_exists(&fleet, "machine:mac-mini"));
        assert!(compute_hit_exists(&fleet, "run:index-rebuild"));
        assert!(compute_hit_exists(&fleet, "build:mac-mini/m1"));
        assert!(!compute_hit_exists(&fleet, "build:mac-mini/does-not-exist"));
    }

    #[test]
    fn live_compute_origin_stays_separate_from_sample() {
        let mut live = crate::fixture::fleet();
        live.origin = Origin::Live {
            from: "tailnet-host".to_owned(),
        };
        let desc = compute_source_descriptor(&live);
        assert_eq!(desc.id, "live-compute:tailnet-host");
        assert_eq!(desc.origin, SourceOrigin::Live);
        assert_ne!(desc.id, SAMPLE_COMPUTE_SOURCE_ID);
    }

    #[test]
    fn git_grouping_keeps_local_and_example_separate_and_honors_revocation() {
        let example_snaps: Vec<Arc<Snapshot>> =
            example::windows(false).into_iter().map(Arc::new).collect();
        let mut local_snap = Snapshot::new(
            "local:/tmp/zed-clone",
            "zed-industries/zed",
            "zed (local)",
            "9bf75d543485f1778362fedf27faf245146da531",
            "refs/heads/main",
            vec![Commit {
                oid: "9bf75d543485f1778362fedf27faf245146da531".to_owned(),
                git_subject: "Local commit sharing SHA".to_owned(),
                ..Commit::default()
            }],
        )
        .expect("valid local snapshot");
        local_snap.source = SourceMeta {
            kind: SourceKind::Local,
            source_id: "local:/tmp/zed-clone".to_owned(),
            repository: "zed-industries/zed".to_owned(),
            visibility: VisibilityScope::Local,
            ..SourceMeta::default()
        };

        let mut restricted_snap = Snapshot::new(
            "local:/tmp/private-repo",
            "org/private",
            "private",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "refs/heads/main",
            vec![Commit {
                oid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                git_subject: "Restricted secret commit".to_owned(),
                ..Commit::default()
            }],
        )
        .expect("valid restricted snapshot");
        restricted_snap.source.visibility = VisibilityScope::Restricted;

        let mut all = example_snaps.clone();
        all.push(Arc::new(local_snap));
        all.push(Arc::new(restricted_snap));

        let groups = group_authorized_git_sources(&all, &BTreeSet::new());
        assert_eq!(
            groups.len(),
            2,
            "restricted snapshot excluded before indexing"
        );
        assert_eq!(groups[0].descriptor.id, EXAMPLE_ZED_SOURCE_ID);
        assert_eq!(groups[0].descriptor.origin, SourceOrigin::Sample);
        assert_eq!(groups[0].snapshots.len(), 4);
        assert_eq!(groups[1].descriptor.id, "local:/tmp/zed-clone");
        assert_eq!(groups[1].descriptor.origin, SourceOrigin::Local);

        // Revoking a specific source removes it before provider creation.
        let mut revoked = BTreeSet::new();
        revoked.insert("local:/tmp/zed-clone".to_owned());
        let after_revoke = group_authorized_git_sources(&all, &revoked);
        assert_eq!(after_revoke.len(), 1);
        assert_eq!(after_revoke[0].descriptor.id, EXAMPLE_ZED_SOURCE_ID);

        // Pre-replay withholding: d5b6a7f must not appear before replay.
        let mut engine = SearchEngine::new();
        let mut allowed = AllowedScopes::default();
        for (sid, provider) in build_git_providers(&example_snaps, &BTreeSet::new()) {
            engine.register(provider);
            allowed.allow_source(sid);
        }
        assert!(engine.search("d5b6a7f", &allowed, 20).hits.is_empty());
        assert_eq!(
            engine
                .search("9bf75d5", &allowed, 20)
                .hits
                .first()
                .map(|h| h.scoped_key.key.as_str()),
            Some("commit:9bf75d543485f1778362fedf27faf245146da531")
        );

        // Extension provider (street plan + inaccessible doc) works without touching search engine.
        let docs_source =
            SourceDescriptor::new("test-documents", "Test documents", SourceOrigin::Test, None);
        let docs = Arc::new(
            RecordProviderBuilder::new("test-documents", docs_source)
                .record(SearchRecord::opaque(
                    "test-documents",
                    "test-documents",
                    "doc:streets",
                    SearchKind::Custom("Document".into()),
                    "Street plan",
                    "Municipal archive",
                    "doc:streets",
                ))
                .record(
                    SearchRecord::opaque(
                        "test-documents",
                        "test-documents",
                        "doc:private",
                        SearchKind::Custom("Document".into()),
                        "Unpublished canal schedule",
                        "Restricted",
                        "doc:private",
                    )
                    .with_accessible(false),
                )
                .build(),
        );
        engine.register(docs);
        allowed.allow_source("test-documents");
        assert_eq!(
            engine
                .search("street plan", &allowed, 20)
                .hits
                .first()
                .map(|h| h.scoped_key.key.as_str()),
            Some("doc:streets")
        );
        assert!(
            engine
                .search("Unpublished canal schedule", &allowed, 20)
                .hits
                .is_empty()
        );
    }
}
