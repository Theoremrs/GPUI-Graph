use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

use super::graph::DirectedLink;
use super::types::{
    DecisionStatus, EventTimeKind, EvidenceKind, GraphError, ImportError,
    LOCAL_EVIDENCE_IMPORT_FORMAT_V1, ObjectFormat, OriginKind, PassageContentState, PassageSide,
    Provenance, RawPath, RelationKind, VisibilityScope, parse_timestamp_epoch, strip_commit_key,
};
use super::{Closure, Evidence, Link, Passage, Snapshot};

/// Field names forbidden by the Delta/Git privacy boundary (§7).
const FORBIDDEN_PRIVATE_FIELDS: &[&str] = &[
    "join_token",
    "private_title",
    "inferred_speaker",
    "inferred_machine",
    "credentials",
    "credential",
    "auth_token",
    "api_key",
    "secret",
    "cookie",
    "private_thread",
    "thread_url",
];

/// Reusable host contract for enumerating scoped evidence records, passages, and typed links (§9).
pub trait EvidenceSource: Send + Sync {
    /// Stable source identifier (e.g. `"zed-example:selection"` or `"local:..."`).
    fn source_id(&self) -> &str;

    /// Observation / snapshot version for cache invalidation.
    fn version(&self) -> u64;

    /// Visibility scope governing whether records may be surfaced.
    fn visibility(&self) -> VisibilityScope;

    /// All accessible evidence records in this source.
    fn records(&self) -> &[Evidence];

    /// All accessible links in this source.
    fn links(&self) -> &[Link];

    /// All accessible linked passages in this source.
    fn passages(&self) -> &[Passage];

    /// Looks up a single evidence record by its stable ID.
    fn record(&self, id: &str) -> Option<&Evidence>;

    /// Looks up a single linked passage by its stable ID.
    fn passage(&self, id: &str) -> Option<&Passage>;

    /// Returns both outgoing and reverse incoming links for `anchor_key`.
    fn links_for_anchor(&self, anchor_key: &str) -> Vec<DirectedLink<'_>>;

    /// Returns evidence records directly associated with `anchor_key` (via commit or links).
    fn records_for_anchor(&self, anchor_key: &str) -> Vec<&Evidence>;

    /// Returns linked passages directly associated with `anchor_key`.
    fn passages_for_anchor(&self, anchor_key: &str) -> Vec<&Passage>;
}

/// Borrowed `EvidenceSource` view over any `Snapshot`.
#[derive(Clone, Copy, Debug)]
pub struct SnapshotEvidenceSource<'a> {
    snapshot: &'a Snapshot,
}

impl<'a> SnapshotEvidenceSource<'a> {
    pub const fn new(snapshot: &'a Snapshot) -> Self {
        Self { snapshot }
    }

    pub const fn snapshot(&self) -> &'a Snapshot {
        self.snapshot
    }
}

impl EvidenceSource for SnapshotEvidenceSource<'_> {
    fn source_id(&self) -> &str {
        &self.snapshot.id
    }

    fn version(&self) -> u64 {
        self.snapshot.generation
    }

    fn visibility(&self) -> VisibilityScope {
        self.snapshot.source.visibility
    }

    fn records(&self) -> &[Evidence] {
        if !self.snapshot.source.visibility.is_accessible() {
            return &[];
        }
        &self.snapshot.evidence
    }

    fn links(&self) -> &[Link] {
        if !self.snapshot.source.visibility.is_accessible() {
            return &[];
        }
        &self.snapshot.links
    }

    fn passages(&self) -> &[Passage] {
        if !self.snapshot.source.visibility.is_accessible() {
            return &[];
        }
        &self.snapshot.passages
    }

    fn record(&self, id: &str) -> Option<&Evidence> {
        if !self.snapshot.source.visibility.is_accessible() {
            return None;
        }
        self.snapshot
            .record(id)
            .filter(|e| e.visibility.is_accessible())
    }

    fn passage(&self, id: &str) -> Option<&Passage> {
        if !self.snapshot.source.visibility.is_accessible() {
            return None;
        }
        self.snapshot.passage(id)
    }

    fn links_for_anchor(&self, anchor_key: &str) -> Vec<DirectedLink<'_>> {
        if !self.snapshot.source.visibility.is_accessible() {
            return Vec::new();
        }
        self.snapshot
            .links_for(anchor_key)
            .into_iter()
            .filter(|dl| dl.link.visibility.is_accessible())
            .collect()
    }

    fn records_for_anchor(&self, anchor_key: &str) -> Vec<&Evidence> {
        if !self.snapshot.source.visibility.is_accessible() {
            return Vec::new();
        }
        self.snapshot
            .records_for_anchor(anchor_key)
            .into_iter()
            .filter(|e| e.visibility.is_accessible())
            .collect()
    }

    fn passages_for_anchor(&self, anchor_key: &str) -> Vec<&Passage> {
        if !self.snapshot.source.visibility.is_accessible() {
            return Vec::new();
        }
        self.snapshot.passages_for_anchor(anchor_key)
    }
}

/// Validated explicit local evidence import payload ready to attach to a matching `Snapshot` (§7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedEvidence {
    pub format: String,
    pub repository: String,
    pub source_id: Option<String>,
    pub oid_format: ObjectFormat,
    pub observation_version: u64,
    pub provider: String,
    pub evidence: Vec<Evidence>,
    pub links: Vec<Link>,
    pub passages: Vec<Passage>,
    pub partial_record_ids: Vec<String>,
}

#[derive(Deserialize)]
struct RawImportBundle {
    format: String,
    repository: String,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    oid_format: Option<String>,
    #[serde(default = "default_observation_version")]
    observation_version: u64,
    #[serde(default = "default_import_provider")]
    provider: String,
    #[serde(default)]
    evidence: Vec<RawImportEvidence>,
    #[serde(default)]
    links: Vec<RawImportLink>,
    #[serde(default)]
    passages: Vec<RawImportPassage>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawImportEvidence {
    id: String,
    kind: String,
    label: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    at_kind: Option<String>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    opened_at: Option<String>,
    #[serde(default)]
    closed_at: Option<String>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    closure: Option<RawImportClosure>,
    #[serde(default)]
    reviewed_tip: Option<String>,
    #[serde(default)]
    excerpt: Option<String>,
    #[serde(default)]
    passage: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    observation_version: Option<u64>,
    #[serde(default)]
    permitted_references: Vec<String>,
    #[serde(default)]
    curated: bool,
    #[serde(default)]
    visibility: Option<VisibilityScope>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawImportLink {
    source_id: String,
    target_id: String,
    relation: String,
    #[serde(default)]
    evidence_url: String,
    #[serde(default)]
    supporting_record: Option<String>,
    #[serde(default)]
    curated: bool,
    #[serde(default)]
    visibility: Option<VisibilityScope>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawImportClosure {
    pr: u64,
    date: String,
    actor: String,
    url: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawImportPassage {
    id: String,
    oid: String,
    blob: String,
    path: String,
    lines_inclusive: [u32; 2],
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    comparison_parent: Option<String>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    review_id: Option<String>,
    #[serde(default)]
    text_version: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    observation_version: Option<u64>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

fn default_observation_version() -> u64 {
    1
}

fn default_import_provider() -> String {
    "local-import".to_string()
}

fn is_forbidden_field_name(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    FORBIDDEN_PRIVATE_FIELDS.iter().any(|&f| f == lower)
}

fn check_forbidden_value(
    record_id: &str,
    prefix: &str,
    value: &serde_json::Value,
) -> Result<(), ImportError> {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if is_forbidden_field_name(k) {
                    return Err(ImportError::ForbiddenPrivateField {
                        record_id: record_id.to_string(),
                        field: path,
                    });
                }
                check_forbidden_value(record_id, &path, v)?;
            }
        }
        serde_json::Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                let path = format!("{prefix}[{idx}]");
                check_forbidden_value(record_id, &path, item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_forbidden_fields(
    record_id: &str,
    extra: &BTreeMap<String, serde_json::Value>,
) -> Result<(), ImportError> {
    for (key, value) in extra {
        if is_forbidden_field_name(key) {
            return Err(ImportError::ForbiddenPrivateField {
                record_id: record_id.to_string(),
                field: key.clone(),
            });
        }
        check_forbidden_value(record_id, key, value)?;
    }
    Ok(())
}

fn validate_optional_timestamp(
    record_id: &str,
    field: &'static str,
    raw: Option<&str>,
) -> Result<(), ImportError> {
    if let Some(value) = raw {
        let trimmed = value.trim();
        if !trimmed.is_empty() && parse_timestamp_epoch(trimmed).is_none() {
            return Err(ImportError::InvalidTimestamp {
                record_id: record_id.to_string(),
                field,
                value: value.to_string(),
            });
        }
    }
    Ok(())
}

fn validate_optional_oid(
    field: &str,
    oid: Option<&str>,
    format: ObjectFormat,
) -> Result<(), ImportError> {
    if let Some(value) = oid
        && !format.is_valid_oid(value)
    {
        return Err(ImportError::Graph(GraphError::InvalidOid {
            field: field.to_string(),
            value: value.to_string(),
            expected_format: format,
        }));
    }
    Ok(())
}

fn validate_bundle_header(
    raw: &RawImportBundle,
    target: &Snapshot,
) -> Result<ObjectFormat, ImportError> {
    check_forbidden_fields("bundle", &raw.extra)?;
    if raw.format != LOCAL_EVIDENCE_IMPORT_FORMAT_V1 {
        return Err(ImportError::UnsupportedFormatVersion {
            found: raw.format.clone(),
            expected: LOCAL_EVIDENCE_IMPORT_FORMAT_V1.to_string(),
        });
    }
    if raw.repository.trim().is_empty() {
        return Err(ImportError::EmptyIdentifier {
            field: "repository",
        });
    }
    if raw.repository != target.repository {
        return Err(ImportError::RepositoryMismatch {
            expected: target.repository.clone(),
            found: raw.repository.clone(),
        });
    }
    if let Some(source_id) = raw.source_id.as_deref()
        && source_id != target.id
    {
        return Err(ImportError::SourceIdMismatch {
            expected: target.id.clone(),
            found: source_id.to_string(),
        });
    }
    let format = match raw.oid_format.as_deref() {
        Some(label) => ObjectFormat::parse(label)
            .ok_or_else(|| ImportError::Json(format!("unknown oid_format '{label}'")))?,
        None => target.source.oid_format,
    };
    if format != target.source.oid_format {
        return Err(ImportError::ObjectFormatMismatch {
            expected: target.source.oid_format,
            found: format,
        });
    }
    Ok(format)
}

fn build_imported_evidence_record(
    raw: RawImportEvidence,
    bundle_provider: &str,
    bundle_version: u64,
    format: ObjectFormat,
    target: &Snapshot,
) -> Result<Evidence, ImportError> {
    if raw.id.trim().is_empty() {
        return Err(ImportError::EmptyIdentifier {
            field: "evidence.id",
        });
    }
    if raw.kind.trim().is_empty() {
        return Err(ImportError::EmptyIdentifier {
            field: "evidence.kind",
        });
    }
    check_forbidden_fields(&raw.id, &raw.extra)?;
    let closure = match raw.closure {
        Some(c) => {
            check_forbidden_fields(&raw.id, &c.extra)?;
            validate_optional_timestamp(&raw.id, "evidence.closure.date", Some(&c.date))?;
            Some(Closure {
                pr: c.pr,
                date: c.date,
                actor: c.actor,
                url: c.url,
                reason: c.reason,
            })
        }
        None => None,
    };
    validate_optional_oid("evidence.commit", raw.commit.as_deref(), format)?;
    validate_optional_oid("evidence.reviewed_tip", raw.reviewed_tip.as_deref(), format)?;
    validate_optional_timestamp(&raw.id, "evidence.at", raw.at.as_deref())?;
    validate_optional_timestamp(&raw.id, "evidence.opened_at", raw.opened_at.as_deref())?;
    validate_optional_timestamp(&raw.id, "evidence.closed_at", raw.closed_at.as_deref())?;
    validate_optional_timestamp(&raw.id, "evidence.merged_at", raw.merged_at.as_deref())?;

    let at = raw.at.unwrap_or_default();
    let at_kind = raw.at_kind.unwrap_or_else(|| {
        if at.trim().is_empty() {
            "unknown".to_string()
        } else {
            "reported".to_string()
        }
    });
    let status = if raw.status.trim().is_empty() {
        "unknown".to_string()
    } else {
        raw.status
    };

    let status_enum = DecisionStatus::parse(&status);
    let kind_enum = EvidenceKind::parse(&raw.kind);
    let time_kind = EventTimeKind::parse(&at_kind);
    let version = raw.observation_version.unwrap_or(bundle_version);

    let commit_outside = raw
        .commit
        .as_deref()
        .is_some_and(|oid| target.commit(oid).is_none());
    let tip_outside = raw
        .reviewed_tip
        .as_deref()
        .is_some_and(|oid| target.commit(oid).is_none());
    let is_link_only = status_enum == DecisionStatus::LinkOnly
        || (kind_enum == EvidenceKind::Reference && raw.excerpt.is_none());

    let partial = is_link_only
        || commit_outside
        || tip_outside
        || at.trim().is_empty()
        || !time_kind.is_known()
        || raw.source.trim().is_empty();

    let provenance = if is_link_only {
        Provenance::link_only(
            format!("local import ({bundle_provider})"),
            (!raw.source.is_empty()).then(|| raw.source.clone()),
            if raw.summary.is_empty() {
                "External reference contains no bundled content.".to_string()
            } else {
                raw.summary.clone()
            },
            version,
        )
    } else {
        Provenance {
            origin: OriginKind::LocalImport,
            source_label: format!("local import ({bundle_provider})"),
            primary_url: (!raw.source.is_empty()).then(|| raw.source.clone()),
            curated: raw.curated,
            content_available: true,
            missing_reason: None,
            observation_version: version,
        }
    };

    Ok(Evidence {
        id: raw.id,
        kind: raw.kind,
        label: raw.label,
        subject: raw.subject,
        status,
        summary: raw.summary,
        at,
        at_kind,
        source: raw.source,
        author: raw.author,
        commit: raw.commit,
        provider: bundle_provider.to_string(),
        opened_at: raw.opened_at,
        closed_at: raw.closed_at,
        merged_at: raw.merged_at,
        closure,
        reviewed_tip: raw.reviewed_tip,
        excerpt: raw.excerpt,
        passage: raw.passage,
        reason: raw.reason,
        observation_version: version,
        permitted_references: raw.permitted_references,
        provenance,
        visibility: raw.visibility.unwrap_or(VisibilityScope::Local),
        partial,
    })
}

fn build_imported_passage(
    raw: RawImportPassage,
    bundle_provider: &str,
    bundle_version: u64,
    format: ObjectFormat,
    target: &Snapshot,
) -> Result<(Passage, bool), ImportError> {
    if raw.id.trim().is_empty() {
        return Err(ImportError::EmptyIdentifier {
            field: "passage.id",
        });
    }
    check_forbidden_fields(&raw.id, &raw.extra)?;
    validate_optional_oid("passage.oid", Some(&raw.oid), format)?;
    validate_optional_oid("passage.blob", Some(&raw.blob), format)?;
    validate_optional_oid(
        "passage.comparison_parent",
        raw.comparison_parent.as_deref(),
        format,
    )?;

    let [start, end] = raw.lines_inclusive;
    if start == 0 || end < start {
        return Err(ImportError::InvalidLineSpan {
            passage_id: raw.id,
            start,
            end,
        });
    }

    let in_window = target.commit(&raw.oid).is_some();
    let has_content = raw.content.is_some();
    let content_state = if !in_window {
        PassageContentState::MissingAtRevision {
            reason: format!(
                "Revision '{}' is outside the loaded snapshot; original coordinates preserved.",
                raw.oid
            ),
        }
    } else if has_content {
        PassageContentState::Available
    } else {
        PassageContentState::MissingAtRevision {
            reason: "No passage body supplied in local evidence import.".to_string(),
        }
    };
    let is_partial = !in_window || !has_content;
    let raw_path = Some(RawPath::from_utf8(raw.path.clone()));
    let version = raw.observation_version.unwrap_or(bundle_version);

    let passage = Passage {
        id: raw.id,
        oid: raw.oid,
        blob: raw.blob,
        path: raw.path,
        raw_path,
        lines_inclusive: (start, end),
        side: raw
            .side
            .as_deref()
            .map_or(PassageSide::Result, PassageSide::parse),
        comparison_parent: raw.comparison_parent,
        url: raw.url.clone(),
        summary: raw.summary,
        review_id: raw.review_id,
        text_version: raw.text_version,
        content: raw.content,
        content_state,
        provenance: Provenance {
            origin: OriginKind::LocalImport,
            source_label: format!("local import ({bundle_provider})"),
            primary_url: (!raw.url.is_empty()).then_some(raw.url),
            curated: true,
            content_available: has_content && in_window,
            missing_reason: (!has_content || !in_window)
                .then(|| "Passage content unavailable at original revision.".to_string()),
            observation_version: version,
        },
    };
    Ok((passage, is_partial))
}

fn validate_link_endpoint(
    endpoint: &str,
    source_id: &str,
    target_id: &str,
    format: ObjectFormat,
    bundle_ids: &HashSet<String>,
    target: &Snapshot,
) -> Result<(), ImportError> {
    if endpoint.trim().is_empty() {
        return Err(ImportError::EmptyIdentifier {
            field: "link.endpoint",
        });
    }
    if let Some(oid) = strip_commit_key(endpoint) {
        if !format.is_valid_oid(oid) {
            return Err(ImportError::Graph(GraphError::InvalidOid {
                field: "link.commit".to_string(),
                value: oid.to_string(),
                expected_format: format,
            }));
        }
        return Ok(());
    }
    if bundle_ids.contains(endpoint)
        || target.record(endpoint).is_some()
        || target.passage(endpoint).is_some()
    {
        return Ok(());
    }
    Err(ImportError::Graph(GraphError::BrokenLinkEndpoint {
        source_id: source_id.to_string(),
        target_id: target_id.to_string(),
        missing: endpoint.to_string(),
    }))
}

/// Parses and strictly validates an explicit local evidence import JSON document against `target`.
/// Validates format version, repository/source identity, object format, IDs, line spans,
/// non-parent evidence relations, and the Delta/Git privacy boundary.
/// Incomplete records are preserved and visibly marked `partial = true`.
pub fn parse_and_validate_local_evidence_import(
    json: &str,
    target: &Snapshot,
) -> Result<ImportedEvidence, ImportError> {
    let raw: RawImportBundle =
        serde_json::from_str(json).map_err(|e| ImportError::Json(e.to_string()))?;
    let oid_format = validate_bundle_header(&raw, target)?;

    let mut evidence = Vec::with_capacity(raw.evidence.len());
    let mut seen_evidence_ids: HashSet<String> = HashSet::with_capacity(raw.evidence.len());
    let mut bundle_ids: HashSet<String> = HashSet::new();
    let mut partial_record_ids = Vec::new();

    for item in raw.evidence {
        let record = build_imported_evidence_record(
            item,
            &raw.provider,
            raw.observation_version,
            oid_format,
            target,
        )?;
        if !seen_evidence_ids.insert(record.id.clone()) {
            return Err(ImportError::DuplicateEvidenceId(record.id));
        }
        if record.partial {
            partial_record_ids.push(record.id.clone());
        }
        bundle_ids.insert(record.id.clone());
        evidence.push(record);
    }

    let mut passages = Vec::with_capacity(raw.passages.len());
    let mut seen_passage_ids: HashSet<String> = HashSet::with_capacity(raw.passages.len());
    for item in raw.passages {
        let (passage, is_partial) = build_imported_passage(
            item,
            &raw.provider,
            raw.observation_version,
            oid_format,
            target,
        )?;
        if !seen_passage_ids.insert(passage.id.clone()) {
            return Err(ImportError::DuplicatePassageId(passage.id));
        }
        if is_partial {
            partial_record_ids.push(passage.id.clone());
        }
        bundle_ids.insert(passage.id.clone());
        passages.push(passage);
    }

    // Validate evidence passage references point to known passages.
    for ev in &evidence {
        if let Some(pid) = ev.passage.as_deref()
            && !seen_passage_ids.contains(pid)
            && target.passage(pid).is_none()
        {
            return Err(ImportError::Graph(GraphError::BrokenLinkEndpoint {
                source_id: ev.id.clone(),
                target_id: pid.to_string(),
                missing: pid.to_string(),
            }));
        }
    }

    let mut links = Vec::with_capacity(raw.links.len());
    for item in raw.links {
        check_forbidden_fields(
            &format!("{}->{}", item.source_id, item.target_id),
            &item.extra,
        )?;
        if item.relation.trim().is_empty() {
            return Err(ImportError::EmptyIdentifier {
                field: "link.relation",
            });
        }
        let _ = RelationKind::parse_strict(&item.relation, &item.source_id, &item.target_id)?;
        validate_link_endpoint(
            &item.source_id,
            &item.source_id,
            &item.target_id,
            oid_format,
            &bundle_ids,
            target,
        )?;
        validate_link_endpoint(
            &item.target_id,
            &item.source_id,
            &item.target_id,
            oid_format,
            &bundle_ids,
            target,
        )?;
        links.push(Link {
            source_id: item.source_id,
            target_id: item.target_id,
            relation: item.relation,
            evidence_url: item.evidence_url,
            supporting_record: item.supporting_record,
            origin: OriginKind::LocalImport,
            visibility: item.visibility.unwrap_or(VisibilityScope::Local),
            curated: item.curated,
        });
    }

    Ok(ImportedEvidence {
        format: raw.format,
        repository: raw.repository,
        source_id: raw.source_id,
        oid_format,
        observation_version: raw.observation_version,
        provider: raw.provider,
        evidence,
        links,
        passages,
        partial_record_ids,
    })
}

/// Applies a previously validated `ImportedEvidence` bundle to `target` idempotently.
pub fn apply_imported_evidence(
    target: &mut Snapshot,
    imported: ImportedEvidence,
) -> Result<(), ImportError> {
    if imported.format != LOCAL_EVIDENCE_IMPORT_FORMAT_V1 {
        return Err(ImportError::UnsupportedFormatVersion {
            found: imported.format,
            expected: LOCAL_EVIDENCE_IMPORT_FORMAT_V1.to_string(),
        });
    }
    if imported.repository != target.repository {
        return Err(ImportError::RepositoryMismatch {
            expected: target.repository.clone(),
            found: imported.repository,
        });
    }
    if let Some(source_id) = imported.source_id.as_deref()
        && source_id != target.id
    {
        return Err(ImportError::SourceIdMismatch {
            expected: target.id.clone(),
            found: source_id.to_string(),
        });
    }
    if imported.oid_format != target.source.oid_format {
        return Err(ImportError::ObjectFormatMismatch {
            expected: target.source.oid_format,
            found: imported.oid_format,
        });
    }

    let mut changed = false;

    for record in imported.evidence {
        if let Some(existing) = target.evidence.iter_mut().find(|e| e.id == record.id) {
            if record.observation_version >= existing.observation_version && *existing != record {
                *existing = record;
                changed = true;
            }
        } else {
            target.evidence.push(record);
            changed = true;
        }
    }

    for passage in imported.passages {
        if let Some(existing) = target.passages.iter_mut().find(|p| p.id == passage.id) {
            if passage.provenance.observation_version >= existing.provenance.observation_version
                && *existing != passage
            {
                *existing = passage;
                changed = true;
            }
        } else {
            target.passages.push(passage);
            changed = true;
        }
    }

    for link in imported.links {
        let already_exists = target.links.iter().any(|existing| {
            existing.source_id == link.source_id
                && existing.target_id == link.target_id
                && existing.relation == link.relation
                && existing.evidence_url == link.evidence_url
        });
        if !already_exists {
            target.links.push(link);
            changed = true;
        }
    }

    if changed {
        target.generation = target.generation.saturating_add(1);
        target.source.generation = target.generation;
        target.rebuild_index();
    }

    Ok(())
}
