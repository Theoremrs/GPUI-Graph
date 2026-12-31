//! Bidirectional evidence/passage resolution, typed provenance, missing-reason labeling,
//! timestamp formatting, and deterministic icon-resolution explanations (§3, §6, §7).

use gpui_graph_history::model::{
    DecisionStatus, EventTimeKind, Evidence, EvidenceKind, LinkDirection, PassageContentState,
    RelationKind, ResolvedObject, Snapshot, SourceKind, commit_key, strip_commit_key,
};

/// Resolved linked-passage presentation connecting review, proposal change, and landed span (§1, §7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkedPassageView {
    pub(crate) passage_id: String,
    pub(crate) path: String,
    pub(crate) lines_inclusive: (u32, u32),
    pub(crate) revision_oid: String,
    pub(crate) blob: String,
    pub(crate) url: String,
    pub(crate) summary: String,
    pub(crate) author: Option<String>,
    pub(crate) excerpt: Option<String>,
    pub(crate) reviewed_tip: Option<String>,
    pub(crate) review_source_url: Option<String>,
    pub(crate) curated: bool,
    pub(crate) curated_note: Option<String>,
    pub(crate) content: Option<String>,
    pub(crate) content_state: PassageContentState,
    /// Stable key for the "Read review" button (`git-review`), omitted if already viewing it.
    pub(crate) review_target: Option<String>,
    /// Stable key for the "Inspect proposal change" button (`git-proposal`), omitted if already viewing it.
    pub(crate) proposal_target: Option<String>,
    /// Stable key for the "Return to landed commit" button (`git-landed`), omitted if already viewing it.
    pub(crate) landed_target: Option<String>,
}

/// Resolves a linked passage reachable from `key` (commit, review, PR, outcome, or passage)
/// in both directions without joining unrelated commits (§1, §7).
pub(crate) fn resolve_linked_passage(snapshot: &Snapshot, key: &str) -> Option<LinkedPassageView> {
    let mut passage = snapshot.passages_for_anchor(key).into_iter().next();

    // Follow 1-hop evidence links (e.g. proposal commit 13fc525 <-discusses- review:6020488479 -> passage,
    // or pr:63322 -> result:63322 -> passage) without traversing across unrelated commits.
    if passage.is_none() {
        for dl in snapshot.links_for(key) {
            if let Some(ev) = snapshot.record(dl.other_key)
                && let Some(pid) = ev.passage.as_deref()
                && let Some(found) = snapshot.passage(pid)
            {
                passage = Some(found);
                break;
            }
        }
    }

    let passage = passage?;

    // Locate the associated review evidence record (if any).
    let review = passage
        .review_id
        .as_deref()
        .and_then(|id| snapshot.record(id))
        .or_else(|| {
            snapshot.evidence.iter().find(|ev| {
                ev.passage.as_deref() == Some(passage.id.as_str())
                    && ev.evidence_kind() == EvidenceKind::Review
            })
        });

    let review_key = review.map(|r| r.id.clone());

    // Locate the discussed proposal commit from the review's explicit `discusses` link.
    let proposal_key = review.and_then(|r| {
        snapshot
            .links_from(&r.id)
            .into_iter()
            .find(|l| l.relation_kind() == RelationKind::Discusses)
            .map(|l| l.target_id.clone())
            .filter(|target| snapshot.resolve(target).is_some())
    });

    let landed_key = if !passage.oid.is_empty() && snapshot.commit(&passage.oid).is_some() {
        Some(commit_key(&passage.oid))
    } else {
        None
    };

    let reviewed_tip = review.and_then(|r| r.reviewed_tip.clone());
    let curated = passage.provenance.curated;
    let curated_note = if curated {
        let mut parts = Vec::new();
        if let Some(tip) = reviewed_tip.as_deref() {
            parts.push(format!("review submitted on {}", short_oid(tip, 7)));
        }
        if let Some(prop) = proposal_key.as_deref().and_then(strip_commit_key) {
            parts.push(format!("proposal change {}", short_oid(prop, 7)));
        }
        if !passage.oid.is_empty() {
            parts.push(format!(
                "shipped span {}:{}–{} at {}",
                passage.path,
                passage.lines_inclusive.0,
                passage.lines_inclusive.1,
                short_oid(&passage.oid, 7)
            ));
        }
        if parts.is_empty() {
            Some("Curated association; original revision coordinates preserved.".to_owned())
        } else {
            Some(format!(
                "Curated association ({}). Not a line comment on the shipped commit.",
                parts.join(" · ")
            ))
        }
    } else {
        None
    };

    Some(LinkedPassageView {
        passage_id: passage.id.clone(),
        path: passage.path.clone(),
        lines_inclusive: passage.lines_inclusive,
        revision_oid: passage.oid.clone(),
        blob: passage.blob.clone(),
        url: passage.url.clone(),
        summary: passage.summary.clone(),
        author: review.and_then(|r| r.author.clone()),
        excerpt: review.and_then(|r| r.excerpt.clone()),
        reviewed_tip,
        review_source_url: review.map(|r| r.source.clone()).filter(|s| !s.is_empty()),
        curated,
        curated_note,
        content: passage.content.clone(),
        content_state: passage.content_state.clone(),
        review_target: review_key.filter(|target| target != key),
        proposal_target: proposal_key.filter(|target| target != key),
        landed_target: landed_key.filter(|target| target != key),
    })
}

/// Human-readable directional relation label for bidirectional links (§3, §7).
pub(crate) fn relation_label(direction: LinkDirection, relation: &RelationKind) -> String {
    match (direction, relation) {
        (LinkDirection::Outgoing, RelationKind::Addresses) => "Addresses".into(),
        (LinkDirection::Incoming, RelationKind::Addresses) => "Addressed by".into(),
        (LinkDirection::Outgoing, RelationKind::ClosedInFavorOf) => "Closed in favor of".into(),
        (LinkDirection::Incoming, RelationKind::ClosedInFavorOf) => "Chosen over".into(),
        (LinkDirection::Outgoing, RelationKind::Reviews) => "Reviews".into(),
        (LinkDirection::Incoming, RelationKind::Reviews) => "Reviewed by".into(),
        (LinkDirection::Outgoing, RelationKind::ReviewsTip) => "Reviews tip".into(),
        (LinkDirection::Incoming, RelationKind::ReviewsTip) => "Reviewed at tip by".into(),
        (LinkDirection::Outgoing, RelationKind::Discusses) => "Discusses".into(),
        (LinkDirection::Incoming, RelationKind::Discusses) => "Discussed in".into(),
        (LinkDirection::Outgoing, RelationKind::LandedAs) => "Landed as".into(),
        (LinkDirection::Incoming, RelationKind::LandedAs) => "Landed from".into(),
        (LinkDirection::Outgoing, RelationKind::Identifies) => "Identifies".into(),
        (LinkDirection::Incoming, RelationKind::Identifies) => "Identified by".into(),
        (LinkDirection::Outgoing, RelationKind::Implements) => "Implements".into(),
        (LinkDirection::Incoming, RelationKind::Implements) => "Implemented by".into(),
        (LinkDirection::Outgoing, RelationKind::Explains) => "Explains".into(),
        (LinkDirection::Incoming, RelationKind::Explains) => "Explained by".into(),
        (LinkDirection::Outgoing, RelationKind::LocatedIn) => "Located in".into(),
        (LinkDirection::Incoming, RelationKind::LocatedIn) => "Contains passage".into(),
        (LinkDirection::Outgoing, RelationKind::DependsOn) => "Prerequisite".into(),
        (LinkDirection::Incoming, RelationKind::DependsOn) => "Required by".into(),
        (LinkDirection::Outgoing, RelationKind::References) => "References".into(),
        (LinkDirection::Incoming, RelationKind::References) => "Referenced by".into(),
        (LinkDirection::Outgoing, RelationKind::Reverts) => "Reverts".into(),
        (LinkDirection::Incoming, RelationKind::Reverts) => "Reverted by".into(),
        (LinkDirection::Outgoing, RelationKind::Relands) => "Relands".into(),
        (LinkDirection::Incoming, RelationKind::Relands) => "Relanded by".into(),
        (LinkDirection::Outgoing, RelationKind::Supersedes) => "Supersedes".into(),
        (LinkDirection::Incoming, RelationKind::Supersedes) => "Superseded by".into(),
        (LinkDirection::Outgoing, RelationKind::AlternativeTo) => "Alternative to".into(),
        (LinkDirection::Incoming, RelationKind::AlternativeTo) => "Alternative to".into(),
        (LinkDirection::Outgoing, RelationKind::Mentions) => "Mentions".into(),
        (LinkDirection::Incoming, RelationKind::Mentions) => "Mentioned by".into(),
        (LinkDirection::Outgoing, RelationKind::Other(other)) => other.clone(),
        (LinkDirection::Incoming, RelationKind::Other(other)) => format!("{other} (incoming)"),
    }
}

/// Sentence-case display label for a §3 decision status.
pub(crate) fn status_label(status: &DecisionStatus) -> String {
    match status {
        DecisionStatus::Proposed => "Proposed".into(),
        DecisionStatus::Reported => "Reported".into(),
        DecisionStatus::Approved => "Approved".into(),
        DecisionStatus::Merged => "Merged".into(),
        DecisionStatus::Landed => "Landed".into(),
        DecisionStatus::Closed => "Closed".into(),
        DecisionStatus::Withdrawn => "Withdrawn".into(),
        DecisionStatus::Duplicate => "Duplicate".into(),
        DecisionStatus::ClosedWithoutExplanation => "Closed without explanation".into(),
        DecisionStatus::Reverted => "Reverted".into(),
        DecisionStatus::Superseded => "Superseded".into(),
        DecisionStatus::LinkOnly => "Link only".into(),
        DecisionStatus::Disputed => "Disputed".into(),
        DecisionStatus::Unknown => "Unknown".into(),
        DecisionStatus::Other(other) => other.clone(),
    }
}

/// Sentence-case display label for an evidence kind.
pub(crate) fn evidence_kind_label(kind: &EvidenceKind) -> String {
    match kind {
        EvidenceKind::Issue => "Issue".into(),
        EvidenceKind::Proposal => "Proposal".into(),
        EvidenceKind::Comment => "Comment".into(),
        EvidenceKind::Review => "Review".into(),
        EvidenceKind::Decision => "Decision".into(),
        EvidenceKind::Outcome => "Outcome".into(),
        EvidenceKind::Reference => "Reference".into(),
        EvidenceKind::Other(other) => other.clone(),
    }
}

/// Explicit missing-reason or non-technical-verdict notice for an evidence record (§3, §7, Tests A–C).
pub(crate) fn missing_reason_note(snapshot: &Snapshot, ev: &Evidence) -> Option<String> {
    if ev.is_link_only() {
        return Some(ev.provenance.missing_reason.clone().unwrap_or_else(|| {
            "Public link only — private contents are not available in this source.".into()
        }));
    }

    let is_revert = snapshot
        .links_from(&ev.id)
        .iter()
        .any(|l| l.relation_kind() == RelationKind::Reverts);
    if is_revert && !ev.has_stated_reason() {
        return Some("Reason for reversal is not recorded in this source.".into());
    }

    match ev.decision_status() {
        DecisionStatus::ClosedWithoutExplanation => {
            Some("Closed without a recorded explanation or technical verdict.".into())
        }
        DecisionStatus::Closed if !ev.has_stated_reason() => {
            Some("Closure carries no technical verdict against this approach.".into())
        }
        DecisionStatus::Unknown => Some("Disposition is unknown in this source.".into()),
        _ => None,
    }
}

/// Explains the content state of a linked passage when full blob text is unavailable (§7).
pub(crate) fn passage_state_note(state: &PassageContentState) -> Option<String> {
    match state {
        PassageContentState::Available => None,
        PassageContentState::UnavailableInSample => Some(
            "Passage source lines are not bundled in this sample; original coordinates preserved."
                .into(),
        ),
        PassageContentState::MissingAtRevision { reason } => Some(format!(
            "Passage unavailable at original revision ({reason}); current file lines are not substituted."
        )),
        PassageContentState::Moved { mapping } => Some(format!(
            "Verified move: {}:{}–{} at {} ({})",
            mapping.path,
            mapping.lines_inclusive.0,
            mapping.lines_inclusive.1,
            short_oid(&mapping.oid, 7),
            mapping.mapping_basis
        )),
        PassageContentState::Restricted => {
            Some("Passage content is restricted in this source; provenance preserved.".into())
        }
    }
}

/// Formats an ISO-8601 timestamp compactly, or `"Time unknown"` if absent (§3).
pub(crate) fn format_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Time unknown".into();
    }
    // Turn "2026-11-23T11:04:40Z" into "2026-11-23 11:04 UTC" when standard RFC3339.
    if trimmed.len() >= 16 && trimmed.as_bytes().get(10) == Some(&b'T') {
        let date = &trimmed[..10];
        let hm = &trimmed[11..16];
        let suffix = if trimmed.ends_with('Z') { " UTC" } else { "" };
        return format!("{date} {hm}{suffix}");
    }
    trimmed.to_owned()
}

/// Formats a typed event timestamp combining `at_kind` and `at` (§3).
pub(crate) fn format_event_time(at: &str, at_kind: &str) -> String {
    let kind = EventTimeKind::parse(at_kind);
    let trimmed = at.trim();
    if trimmed.is_empty() || !kind.is_known() {
        return if trimmed.is_empty() {
            "Time unknown".into()
        } else {
            format!("{} · time type unknown", format_timestamp(trimmed))
        };
    }
    let kind_label = match kind {
        EventTimeKind::Reported => "Reported",
        EventTimeKind::Opened => "Opened",
        EventTimeKind::Proposed => "Proposed",
        EventTimeKind::Reviewed => "Reviewed",
        EventTimeKind::Committed => "Committed",
        EventTimeKind::Merged => "Merged",
        EventTimeKind::Closed => "Closed",
        EventTimeKind::Unknown => "Unknown",
        EventTimeKind::Other(ref s) => s.as_str(),
    };
    format!("{kind_label} · {}", format_timestamp(trimmed))
}

/// Human-readable source provenance label distinguishing local worktree vs bundled example (§5, §7).
pub(crate) fn source_provenance_label(snapshot: &Snapshot) -> String {
    let kind = match snapshot.source.kind {
        SourceKind::Example => "Bundled example",
        SourceKind::Local => "Local repository",
        SourceKind::Imported => "Local evidence import",
    };
    let mut parts = vec![kind.to_owned()];
    if !snapshot.repository.is_empty() {
        parts.push(snapshot.repository.clone());
    }
    if !snapshot.selected_ref.is_empty() {
        parts.push(snapshot.selected_ref.clone());
    }
    if snapshot.source.detached_head {
        parts.push("detached HEAD".into());
    }
    parts.join(" · ")
}

/// Display title and compact secondary context for any key inside `snapshot`.
pub(crate) fn target_summary(snapshot: &Snapshot, key: &str) -> (String, String, bool) {
    match snapshot.resolve(key) {
        Some(ResolvedObject::Commit(c)) => {
            let title = if !c.label.is_empty() {
                c.label.clone()
            } else {
                c.git_subject.clone()
            };
            (
                title,
                format!("{} · {}", short_oid(&c.oid, 7), c.author_display),
                true,
            )
        }
        Some(ResolvedObject::Evidence(ev)) => {
            let meta = format!("{} · {}", ev.id, status_label(&ev.decision_status()));
            (ev.label.clone(), meta, true)
        }
        Some(ResolvedObject::Passage(p)) => (
            format!("{}:{}–{}", p.path, p.lines_inclusive.0, p.lines_inclusive.1),
            format!("Passage at {}", short_oid(&p.oid, 7)),
            true,
        ),
        None => (key.to_owned(), "Outside current window".into(), false),
    }
}

/// Shortens an OID safely without panicking on short or non-ASCII strings.
pub(crate) fn short_oid(oid: &str, len: usize) -> &str {
    let mut end = len.min(oid.len());
    while end > 0 && !oid.is_char_boundary(end) {
        end -= 1;
    }
    &oid[..end]
}
