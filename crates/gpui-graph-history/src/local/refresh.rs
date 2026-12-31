use std::collections::{HashMap, HashSet};

use crate::model;

use super::error::LocalError;
use super::{Repository, WalkOptions};

/// A ref whose target OID moved between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefUpdate {
    pub name: String,
    pub old_target: String,
    pub new_target: String,
}

/// Difference between two ref lists (§8.5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefDiff {
    pub added: Vec<model::Ref>,
    pub removed: Vec<model::Ref>,
    pub updated: Vec<RefUpdate>,
}

impl RefDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.updated.is_empty()
    }
}

/// Outcome of refreshing a snapshot against current local refs (§8.5).
#[derive(Debug, Clone)]
pub struct RefreshResult {
    pub snapshot: model::Snapshot,
    pub ref_diff: RefDiff,
    pub unchanged: bool,
    pub added_oids: Vec<String>,
    pub unreachable_oids: Vec<String>,
}

pub(crate) fn diff_refs(previous: &[model::Ref], current: &[model::Ref]) -> RefDiff {
    let prev_map: HashMap<&str, &str> = previous
        .iter()
        .map(|r| (r.name.as_str(), r.target.as_str()))
        .collect();
    let curr_map: HashMap<&str, &str> = current
        .iter()
        .map(|r| (r.name.as_str(), r.target.as_str()))
        .collect();

    let mut added = Vec::new();
    let mut updated = Vec::new();
    let mut removed = Vec::new();

    for r in current {
        match prev_map.get(r.name.as_str()) {
            None => added.push(r.clone()),
            Some(&old_target) if old_target != r.target => updated.push(RefUpdate {
                name: r.name.clone(),
                old_target: old_target.to_string(),
                new_target: r.target.clone(),
            }),
            Some(_) => {}
        }
    }

    for r in previous {
        if !curr_map.contains_key(r.name.as_str()) {
            removed.push(r.clone());
        }
    }

    RefDiff {
        added,
        removed,
        updated,
    }
}

impl Repository {
    /// Cheap ref-only diff without traversing the commit DAG (§8.5).
    pub fn check_refs_changed(&self, previous_refs: &[model::Ref]) -> Result<RefDiff, LocalError> {
        let current: Vec<model::Ref> = self
            .refs()?
            .into_iter()
            .map(|r| r.into_model_ref())
            .collect();
        Ok(diff_refs(previous_refs, &current))
    }

    /// Refresh `previous` against current local refs and tip, reusing immutable
    /// commits by OID and computing `added_oids` and `unreachable_oids` (§8.5).
    pub fn refresh(
        &self,
        previous: &model::Snapshot,
        reference: Option<&str>,
        limit: Option<usize>,
    ) -> Result<RefreshResult, LocalError> {
        let local_refs = self.refs()?;
        let current_refs: Vec<model::Ref> = local_refs.iter().map(|r| r.to_model_ref()).collect();
        let ref_diff = diff_refs(&previous.refs, &current_refs);

        let (selected_ref, tip_oid) = self.resolve_selected_tip(reference)?;

        let has_unloaded_history = self.has_unloaded_local_history(previous);
        let limit_satisfied = match limit {
            None => !has_unloaded_history,
            Some(l) => {
                previous.commits.len() == l || (previous.commits.len() < l && !has_unloaded_history)
            }
        };

        if tip_oid == previous.tip
            && selected_ref == previous.selected_ref
            && ref_diff.is_empty()
            && limit_satisfied
        {
            return Ok(RefreshResult {
                snapshot: previous.clone(),
                ref_diff,
                unchanged: true,
                added_oids: Vec::new(),
                unreachable_oids: Vec::new(),
            });
        }

        // Reuse immutable commit objects from previous snapshot by OID.
        let mut cached_by_oid: HashMap<&str, &model::Commit> = previous
            .commits
            .iter()
            .map(|c| (c.oid.as_str(), c))
            .collect();

        let window = self.read_commits_window(
            &tip_oid,
            &WalkOptions {
                limit,
                ..Default::default()
            },
        )?;

        let prev_oid_set: HashSet<&str> = previous.commits.iter().map(|c| c.oid.as_str()).collect();
        let mut new_oid_set: HashSet<String> = HashSet::with_capacity(window.commits.len());
        let mut added_oids = Vec::new();
        let mut merged_commits = Vec::with_capacity(window.commits.len());

        for fresh in window.commits {
            new_oid_set.insert(fresh.oid.clone());
            if !prev_oid_set.contains(fresh.oid.as_str()) {
                added_oids.push(fresh.oid.clone());
                merged_commits.push(fresh);
            } else if let Some(cached) = cached_by_oid.remove(fresh.oid.as_str()) {
                // Preserve any already-loaded comparisons/metadata attached to the immutable OID.
                merged_commits.push(cached.clone());
            } else {
                merged_commits.push(fresh);
            }
        }

        let unreachable_oids: Vec<String> = previous
            .commits
            .iter()
            .filter(|c| !new_oid_set.contains(&c.oid))
            .map(|c| c.oid.clone())
            .collect();

        let next_gen = previous.generation.saturating_add(1);
        let model_refs: Vec<model::Ref> = current_refs
            .into_iter()
            .map(|mut r| {
                r.generation = next_gen;
                r
            })
            .collect();
        let head = self.head_state()?;
        let boundary_parents = model::collect_boundary_parents(&merged_commits);
        let source_meta = self.build_source_meta(&selected_ref, head.is_detached(), next_gen);
        let snapshot = model::Snapshot {
            id: self.id.clone(),
            repository: self.repository_name.clone(),
            title: self.repository_name.clone(),
            tip: tip_oid,
            selected_ref,
            refs: model_refs,
            commits: merged_commits,
            evidence: previous.evidence.clone(),
            links: previous.links.clone(),
            passages: previous.passages.clone(),
            pull_requests: previous.pull_requests.clone(),
            focus: previous.focus.clone(),
            topic: previous.topic.clone(),
            replay: previous.replay.clone(),
            case_id: previous.case_id.clone(),
            replayed: previous.replayed,
            generation: next_gen,
            source: source_meta,
            boundary_parents,
            ..Default::default()
        }
        .with_index();

        Ok(RefreshResult {
            snapshot,
            ref_diff,
            unchanged: false,
            added_oids,
            unreachable_oids,
        })
    }

    fn has_unloaded_local_history(&self, previous: &model::Snapshot) -> bool {
        if previous.boundary_parents.is_empty() {
            return false;
        }
        if !self.is_shallow {
            return true;
        }
        let shallow_set: HashSet<String> = self.read_shallow_roots().into_iter().collect();
        let boundary_set: HashSet<&str> = previous
            .boundary_parents
            .iter()
            .map(String::as_str)
            .collect();
        // If any commit with a boundary parent is NOT a shallow root, more local history exists.
        previous.commits.iter().any(|c| {
            !shallow_set.contains(&c.oid)
                && c.parents.iter().any(|p| boundary_set.contains(p.as_str()))
        })
    }
}
