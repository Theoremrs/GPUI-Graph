use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};

use super::types::{
    GraphError, LinkDirection, NO_LINKED_DECISIONS_MESSAGE, ObjectFormat, commit_key,
    parse_timestamp_epoch, strip_commit_key,
};
use super::{Commit, Evidence, Link, ResolvedObject, Snapshot};

/// A link viewed from an anchor, preserving traversal direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectedLink<'a> {
    pub direction: LinkDirection,
    pub link: &'a Link,
    pub other_key: &'a str,
}

/// A back-edge discovered while traversing a cyclic reference graph (§3).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CycleBackEdge {
    pub from_key: String,
    pub to_key: String,
    pub relation: String,
}

/// Explicit, cycle-safe decision neighborhood around an anchor key (§3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionNeighborhood {
    pub anchor_key: String,
    pub reached_keys: Vec<String>,
    pub evidence_ids: Vec<String>,
    pub commit_oids: Vec<String>,
    pub passage_ids: Vec<String>,
    pub traversed_links: Vec<Link>,
    pub cycle_back_edges: Vec<CycleBackEdge>,
    pub unverified_targets: Vec<String>,
    pub empty_reason: Option<String>,
}

impl DecisionNeighborhood {
    /// Returns true when the anchor has no linked decision evidence in this source.
    pub fn is_empty(&self) -> bool {
        self.evidence_ids.is_empty() && self.traversed_links.is_empty()
    }
}

/// Anchored events separated into chronologically ordered timed events and unknown-time records (§3).
#[derive(Clone, Debug, Default)]
pub struct OrderedEvents<'a> {
    pub timed: Vec<&'a Evidence>,
    pub unknown_time: Vec<&'a Evidence>,
}

/// Gap report when an evidence proposal lacks a matching commit in the active snapshot (§3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalCommitGap {
    pub evidence_id: String,
    pub explanation: String,
    pub verified_destinations: Vec<String>,
}

/// Deterministic priority key for Kahn's oldest-first topological sort.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ReadyKey<'a> {
    committed_epoch: i64,
    committed_at: &'a str,
    authored_epoch: i64,
    authored_at: &'a str,
    oid: &'a str,
    index: usize,
}

impl<'a> ReadyKey<'a> {
    fn for_commit(commit: &'a Commit, index: usize) -> Self {
        Self {
            committed_epoch: parse_timestamp_epoch(&commit.committed_at).unwrap_or(i64::MAX),
            committed_at: commit.committed_at.as_str(),
            authored_epoch: parse_timestamp_epoch(&commit.authored_at).unwrap_or(i64::MAX),
            authored_at: commit.authored_at.as_str(),
            oid: commit.oid.as_str(),
            index,
        }
    }
}

/// Computes deterministic oldest-first topological index permutation for `commits` without cloning strings.
fn topological_order_indices(commits: &[Commit]) -> Result<Vec<usize>, GraphError> {
    let n = commits.len();
    let mut oid_to_idx: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (idx, commit) in commits.iter().enumerate() {
        if oid_to_idx.insert(commit.oid.as_str(), idx).is_some() {
            return Err(GraphError::DuplicateCommitOid(commit.oid.clone()));
        }
    }

    let mut in_degree = vec![0usize; n];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (child_idx, commit) in commits.iter().enumerate() {
        let mut seen_parents: Vec<usize> = Vec::with_capacity(commit.parents.len());
        for parent_oid in &commit.parents {
            if let Some(&parent_idx) = oid_to_idx.get(parent_oid.as_str())
                && !seen_parents.contains(&parent_idx)
            {
                seen_parents.push(parent_idx);
                in_degree[child_idx] += 1;
                children[parent_idx].push(child_idx);
            }
        }
    }

    let mut ready: BinaryHeap<Reverse<ReadyKey<'_>>> = BinaryHeap::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse(ReadyKey::for_commit(&commits[idx], idx)));
        }
    }

    let mut order = Vec::with_capacity(n);
    while let Some(Reverse(entry)) = ready.pop() {
        order.push(entry.index);
        for &child_idx in &children[entry.index] {
            in_degree[child_idx] -= 1;
            if in_degree[child_idx] == 0 {
                ready.push(Reverse(ReadyKey::for_commit(
                    &commits[child_idx],
                    child_idx,
                )));
            }
        }
    }

    if order.len() != n {
        let mut involved: Vec<String> = in_degree
            .into_iter()
            .enumerate()
            .filter(|&(_, deg)| deg > 0)
            .map(|(idx, _)| commits[idx].oid.clone())
            .collect();
        involved.sort();
        return Err(GraphError::CommitCycle { involved });
    }

    Ok(order)
}

/// Sorts commits into deterministic oldest-first topological order.
/// Every in-set parent strictly precedes its child even with skewed clocks.
/// Ties are broken deterministically by `(committed_at, authored_at, oid)`, independent of input order.
pub fn topological_sort_oldest_first(commits: Vec<Commit>) -> Result<Vec<Commit>, GraphError> {
    let order = topological_order_indices(&commits)?;
    let mut slots: Vec<Option<Commit>> = commits.into_iter().map(Some).collect();
    let mut sorted = Vec::with_capacity(order.len());
    for idx in order {
        if let Some(commit) = slots[idx].take() {
            sorted.push(commit);
        }
    }
    Ok(sorted)
}

/// Validates commit OIDs, uniqueness, and acyclicity, returning sorted unique boundary parent OIDs
/// (parents referenced by commits in the slice that lie outside the slice).
pub fn validate_commit_dag(
    commits: &[Commit],
    format: ObjectFormat,
) -> Result<Vec<String>, GraphError> {
    for commit in commits {
        if !format.is_valid_oid(&commit.oid) {
            return Err(GraphError::InvalidOid {
                field: "commit.oid".to_string(),
                value: commit.oid.clone(),
                expected_format: format,
            });
        }
        if !format.is_valid_oid(&commit.tree) {
            return Err(GraphError::InvalidOid {
                field: "commit.tree".to_string(),
                value: commit.tree.clone(),
                expected_format: format,
            });
        }
        for parent in &commit.parents {
            if !format.is_valid_oid(parent) {
                return Err(GraphError::InvalidOid {
                    field: "commit.parents".to_string(),
                    value: parent.clone(),
                    expected_format: format,
                });
            }
        }
    }

    let _ = topological_order_indices(commits)?;
    Ok(collect_boundary_parents(commits))
}

/// Computes sorted unique out-of-window parent OIDs referenced by `commits`.
pub fn collect_boundary_parents(commits: &[Commit]) -> Vec<String> {
    let present: HashSet<&str> = commits.iter().map(|c| c.oid.as_str()).collect();
    let mut boundaries: BTreeSet<String> = BTreeSet::new();
    for commit in commits {
        for parent in &commit.parents {
            if !present.contains(parent.as_str()) {
                boundaries.insert(parent.clone());
            }
        }
    }
    boundaries.into_iter().collect()
}

/// Orders anchored evidence events by recorded timestamp, keeping unknown-time records labeled separately (§3).
pub fn order_anchored_events<'a>(records: &[&'a Evidence]) -> OrderedEvents<'a> {
    let mut timed: Vec<&'a Evidence> = Vec::new();
    let mut unknown_time: Vec<&'a Evidence> = Vec::new();

    for &record in records {
        if record.timestamp().is_some() {
            timed.push(record);
        } else {
            unknown_time.push(record);
        }
    }

    timed.sort_by(|a, b| {
        let a_ts = a.timestamp().unwrap_or("");
        let b_ts = b.timestamp().unwrap_or("");
        let a_epoch = parse_timestamp_epoch(a_ts).unwrap_or(i64::MAX);
        let b_epoch = parse_timestamp_epoch(b_ts).unwrap_or(i64::MAX);
        (a_epoch, a_ts, a.at_kind.as_str(), a.id.as_str()).cmp(&(
            b_epoch,
            b_ts,
            b.at_kind.as_str(),
            b.id.as_str(),
        ))
    });

    unknown_time
        .sort_by(|a, b| (a.id.as_str(), a.label.as_str()).cmp(&(b.id.as_str(), b.label.as_str())));

    OrderedEvents {
        timed,
        unknown_time,
    }
}

/// Traverses explicit forward and reverse evidence links around `anchor_key` up to `max_depth`.
/// Records cycles as back-edges to the already-visited object instead of looping infinitely.
pub fn collect_decision_neighborhood(
    snapshot: &Snapshot,
    anchor_key: &str,
    max_depth: usize,
) -> DecisionNeighborhood {
    let mut neighborhood = DecisionNeighborhood {
        anchor_key: anchor_key.to_string(),
        ..Default::default()
    };

    let mut visited: HashSet<String> = HashSet::new();
    let mut seen_links: HashSet<(String, String, String, String)> = HashSet::new();
    let mut seen_back_edges: HashSet<(String, String, String)> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();

    visited.insert(anchor_key.to_string());
    record_reached_key(snapshot, anchor_key, &mut neighborhood);
    queue.push_back((anchor_key.to_string(), 0));

    while let Some((current, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }

        // 1. Follow explicit forward & reverse evidence links.
        for dl in snapshot.links_for(&current) {
            if !dl.link.visibility.is_accessible() {
                continue;
            }
            let edge_id = (
                dl.link.source_id.clone(),
                dl.link.target_id.clone(),
                dl.link.relation.clone(),
                dl.link.evidence_url.clone(),
            );
            if !seen_links.insert(edge_id) {
                continue;
            }
            neighborhood.traversed_links.push(dl.link.clone());

            let next = dl.other_key;
            if visited.contains(next) {
                let back_key = (
                    dl.link.source_id.clone(),
                    dl.link.target_id.clone(),
                    dl.link.relation.clone(),
                );
                if seen_back_edges.insert(back_key) {
                    neighborhood.cycle_back_edges.push(CycleBackEdge {
                        from_key: dl.link.source_id.clone(),
                        to_key: dl.link.target_id.clone(),
                        relation: dl.link.relation.clone(),
                    });
                }
            } else {
                visited.insert(next.to_string());
                record_reached_key(snapshot, next, &mut neighborhood);
                queue.push_back((next.to_string(), depth + 1));
            }
        }

        // 2. Follow direct anchor associations (commit <-> evidence, evidence <-> passage).
        for next in direct_neighbors(snapshot, &current) {
            if visited.insert(next.clone()) {
                record_reached_key(snapshot, &next, &mut neighborhood);
                queue.push_back((next, depth + 1));
            }
        }
    }

    if neighborhood.is_empty() {
        neighborhood.empty_reason = Some(NO_LINKED_DECISIONS_MESSAGE.to_string());
    }

    neighborhood
}

fn record_reached_key(snapshot: &Snapshot, key: &str, out: &mut DecisionNeighborhood) {
    out.reached_keys.push(key.to_string());
    match snapshot.resolve(key) {
        Some(ResolvedObject::Commit(c)) => out.commit_oids.push(c.oid.clone()),
        Some(ResolvedObject::Evidence(e)) => out.evidence_ids.push(e.id.clone()),
        Some(ResolvedObject::Passage(p)) => out.passage_ids.push(p.id.clone()),
        None => {
            if !out.unverified_targets.iter().any(|k| k == key) {
                out.unverified_targets.push(key.to_string());
            }
        }
    }
}

fn direct_neighbors(snapshot: &Snapshot, key: &str) -> Vec<String> {
    let mut neighbors = Vec::new();
    if let Some(oid) = strip_commit_key(key) {
        for ev in &snapshot.evidence {
            if ev.visibility.is_accessible()
                && (ev.commit.as_deref() == Some(oid) || ev.reviewed_tip.as_deref() == Some(oid))
            {
                neighbors.push(ev.id.clone());
            }
        }
        for p in &snapshot.passages {
            if p.oid == oid {
                neighbors.push(p.id.clone());
            }
        }
    } else if let Some(ev) = snapshot.record(key) {
        if let Some(oid) = ev.commit.as_deref() {
            neighbors.push(commit_key(oid));
        }
        if let Some(tip) = ev.reviewed_tip.as_deref() {
            neighbors.push(commit_key(tip));
        }
        if let Some(pid) = ev.passage.as_deref() {
            neighbors.push(pid.to_string());
        }
    } else if let Some(p) = snapshot.passage(key) {
        neighbors.push(commit_key(&p.oid));
    }
    neighbors
}

/// Explains the gap when a proposal lacks a matching in-window commit, listing only verified destinations (§3).
pub fn proposal_commit_gap(snapshot: &Snapshot, evidence_id: &str) -> Option<ProposalCommitGap> {
    let ev = snapshot.record(evidence_id)?;
    if ev.evidence_kind() != super::EvidenceKind::Proposal {
        return None;
    }
    let explanation = match ev.commit.as_deref() {
        None => format!(
            "Record '{}' ({}) has no landed commit in this source.",
            ev.id, ev.status
        ),
        Some(oid) if snapshot.commit(oid).is_none() => format!(
            "Record '{}' references commit '{}', which is outside the currently loaded snapshot.",
            ev.id, oid
        ),
        Some(_) => return None,
    };

    let mut verified: BTreeSet<String> = BTreeSet::new();
    for dl in snapshot.links_for(evidence_id) {
        if dl.link.visibility.is_accessible() && snapshot.resolve(dl.other_key).is_some() {
            verified.insert(dl.other_key.to_string());
        }
    }
    if let Some(tip) = ev.reviewed_tip.as_deref()
        && snapshot.commit(tip).is_some()
    {
        verified.insert(commit_key(tip));
    }
    if let Some(pid) = ev.passage.as_deref()
        && snapshot.passage(pid).is_some()
    {
        verified.insert(pid.to_string());
    }

    Some(ProposalCommitGap {
        evidence_id: ev.id.clone(),
        explanation,
        verified_destinations: verified.into_iter().collect(),
    })
}
