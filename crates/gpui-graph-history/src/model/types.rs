use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt;
use thiserror::Error;

/// Message shown when a local commit has no linked decision evidence in the active source.
pub const NO_LINKED_DECISIONS_MESSAGE: &str = "No linked decisions in this source";

/// Message shown when a sample commit has no bundled diff summary or patch.
pub const DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE: &str = "Diff unavailable in this sample";

/// Format version string required for explicit local evidence imports.
pub const LOCAL_EVIDENCE_IMPORT_FORMAT_V1: &str = "gpui-graph.evidence.v1";

/// Prefix used to form stable commit object keys (`commit:<full_oid>`).
pub const COMMIT_KEY_PREFIX: &str = "commit:";

/// Formats a raw commit OID into its stable object key (`commit:<full_oid>`).
pub fn commit_key(oid: &str) -> String {
    format!("{COMMIT_KEY_PREFIX}{oid}")
}

/// Extracts the raw commit OID from a `"commit:<full_oid>"` key.
pub fn strip_commit_key(key: &str) -> Option<&str> {
    key.strip_prefix(COMMIT_KEY_PREFIX)
}

/// Origin category for a history snapshot source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    Local,
    Example,
    Imported,
}

/// Git object hash format for a repository or fixture source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectFormat {
    #[default]
    Sha1,
    Sha256,
}

impl ObjectFormat {
    /// Expected hex character length of a full object ID in this format.
    pub const fn oid_hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }

    /// Parses an object format label such as `"sha1"` or `"sha256"`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sha1" | "sha-1" => Some(Self::Sha1),
            "sha256" | "sha-256" => Some(Self::Sha256),
            _ => None,
        }
    }

    /// Returns true if `oid` is a valid canonical lowercase hex object ID for this format.
    pub fn is_valid_oid(self, oid: &str) -> bool {
        oid.len() == self.oid_hex_len()
            && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    /// Returns true if `prefix` is a valid hex OID prefix (case-insensitive) of at least `min_len` chars.
    pub fn is_valid_oid_prefix(self, prefix: &str, min_len: usize) -> bool {
        let len = prefix.len();
        len >= min_len && len <= self.oid_hex_len() && prefix.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// Access and visibility boundary for a source, record, or link.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisibilityScope {
    Public,
    #[default]
    Local,
    Workspace,
    Restricted,
}

impl VisibilityScope {
    /// Returns true when the caller is allowed to surface content from this scope.
    pub const fn is_accessible(self) -> bool {
        !matches!(self, Self::Restricted)
    }
}

/// Classification of a Git reference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    #[default]
    Branch,
    RemoteBranch,
    Tag,
    AnnotatedTag,
    Head,
    PullRequest,
    Other,
}

impl RefKind {
    /// Infers a ref kind from its full Git reference name.
    pub fn from_ref_name(name: &str) -> Self {
        if name == "HEAD" {
            Self::Head
        } else if name.starts_with("refs/heads/") {
            Self::Branch
        } else if name.starts_with("refs/remotes/") {
            Self::RemoteBranch
        } else if name.starts_with("refs/tags/") {
            Self::Tag
        } else if name.starts_with("refs/pull/") {
            Self::PullRequest
        } else {
            Self::Other
        }
    }
}

/// File status inside a parent-relative commit comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Added,
    #[default]
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Unmerged,
    Unknown,
}

/// Distinguishes collected diffs, summary-only fixture entries, and unavailable comparisons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonAvailability {
    Available,
    #[default]
    SummaryOnly,
    UnavailableInSample,
    MissingContent,
    Failed,
}

/// Raw byte-preserving repository path for lossless handling of non-UTF-8 local Git paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RawPath(pub Vec<u8>);

impl RawPath {
    /// Creates a raw path from arbitrary path bytes (as emitted by `git -z`).
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    /// Creates a raw path from a UTF-8 string.
    pub fn from_utf8(path: impl Into<String>) -> Self {
        Self(path.into().into_bytes())
    }

    /// Borrows the underlying raw path bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Returns the exact UTF-8 string slice if valid UTF-8.
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    /// Returns a lossy UTF-8 display representation.
    pub fn to_string_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }

    /// Returns true if the stored bytes are valid UTF-8.
    pub fn is_valid_utf8(&self) -> bool {
        self.as_str().is_some()
    }

    /// Returns true if the path has zero bytes.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Converts the raw path into a platform `OsString` without losing bytes on Unix.
    pub fn to_os_string(&self) -> OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(self.0.clone())
        }
        #[cfg(not(unix))]
        {
            OsString::from(self.to_string_lossy().into_owned())
        }
    }
}

impl From<String> for RawPath {
    fn from(value: String) -> Self {
        Self(value.into_bytes())
    }
}

impl From<&str> for RawPath {
    fn from(value: &str) -> Self {
        Self(value.as_bytes().to_vec())
    }
}

impl From<Vec<u8>> for RawPath {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl From<&[u8]> for RawPath {
    fn from(value: &[u8]) -> Self {
        Self(value.to_vec())
    }
}

/// Domain kind of an evidence record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Issue,
    Proposal,
    Comment,
    Review,
    #[default]
    Decision,
    Outcome,
    Reference,
    Other(String),
}

impl EvidenceKind {
    /// Parses a string evidence kind into its domain variant.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "issue" => Self::Issue,
            "proposal" | "pr" | "pull_request" => Self::Proposal,
            "comment" => Self::Comment,
            "review" => Self::Review,
            "decision" => Self::Decision,
            "outcome" | "result" => Self::Outcome,
            "reference" => Self::Reference,
            other => Self::Other(other.to_string()),
        }
    }

    /// Canonical lowercase label for this evidence kind.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Issue => "issue",
            Self::Proposal => "proposal",
            Self::Comment => "comment",
            Self::Review => "review",
            Self::Decision => "decision",
            Self::Outcome => "outcome",
            Self::Reference => "reference",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// Distinct disposition / lifecycle statuses required by §3 and bundled fixtures.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionStatus {
    Proposed,
    Reported,
    Approved,
    Merged,
    Landed,
    Closed,
    Withdrawn,
    Duplicate,
    ClosedWithoutExplanation,
    Reverted,
    Superseded,
    LinkOnly,
    Disputed,
    #[default]
    Unknown,
    Other(String),
}

impl DecisionStatus {
    /// Parses a status label into a distinct §3 domain status.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "proposed" | "open" => Self::Proposed,
            "reported" => Self::Reported,
            "approved" => Self::Approved,
            "merged" => Self::Merged,
            "landed" => Self::Landed,
            "closed" => Self::Closed,
            "withdrawn" => Self::Withdrawn,
            "duplicate" => Self::Duplicate,
            "closed_without_explanation" | "closed without explanation" => {
                Self::ClosedWithoutExplanation
            }
            "reverted" => Self::Reverted,
            "superseded" => Self::Superseded,
            "link_only" | "link-only" => Self::LinkOnly,
            "disputed" => Self::Disputed,
            "" | "unknown" => Self::Unknown,
            other => Self::Other(other.to_string()),
        }
    }

    /// Canonical status identifier.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Proposed => "proposed",
            Self::Reported => "reported",
            Self::Approved => "approved",
            Self::Merged => "merged",
            Self::Landed => "landed",
            Self::Closed => "closed",
            Self::Withdrawn => "withdrawn",
            Self::Duplicate => "duplicate",
            Self::ClosedWithoutExplanation => "closed_without_explanation",
            Self::Reverted => "reverted",
            Self::Superseded => "superseded",
            Self::LinkOnly => "link_only",
            Self::Disputed => "disputed",
            Self::Unknown => "unknown",
            Self::Other(s) => s.as_str(),
        }
    }

    /// Returns true for dispositions representing a closed alternative (capped end in Decisions).
    pub const fn is_closed_alternative(&self) -> bool {
        matches!(
            self,
            Self::Closed
                | Self::Withdrawn
                | Self::Duplicate
                | Self::ClosedWithoutExplanation
                | Self::Superseded
        )
    }
}

/// Event timestamp semantics (`at_kind`) distinguishing proposal, review, commit and merge times.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventTimeKind {
    Reported,
    Opened,
    Proposed,
    Reviewed,
    Committed,
    Merged,
    Closed,
    #[default]
    Unknown,
    Other(String),
}

impl EventTimeKind {
    /// Parses an `at_kind` label into a typed event timestamp kind.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "reported" => Self::Reported,
            "opened" => Self::Opened,
            "proposed" => Self::Proposed,
            "reviewed" => Self::Reviewed,
            "committed" => Self::Committed,
            "merged" => Self::Merged,
            "closed" => Self::Closed,
            "" | "unknown" => Self::Unknown,
            other => Self::Other(other.to_string()),
        }
    }

    /// Returns true when the event time type is known.
    pub const fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown)
    }

    /// Canonical string label for this event time kind.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Reported => "reported",
            Self::Opened => "opened",
            Self::Proposed => "proposed",
            Self::Reviewed => "reviewed",
            Self::Committed => "committed",
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::Unknown => "unknown",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// Typed relationship between evidence, commits, and passages.
/// Solid Git parentage (`"parent"`) is explicitly forbidden in evidence links.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Addresses,
    ClosedInFavorOf,
    Reviews,
    ReviewsTip,
    Discusses,
    LandedAs,
    Identifies,
    Implements,
    Explains,
    LocatedIn,
    DependsOn,
    References,
    Reverts,
    Relands,
    Supersedes,
    AlternativeTo,
    Mentions,
    Other(String),
}

impl RelationKind {
    /// Strictly parses an evidence relation, rejecting `"parent"` (Git parents are never evidence).
    pub fn parse_strict(raw: &str, source_id: &str, target_id: &str) -> Result<Self, GraphError> {
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized == "parent" {
            return Err(GraphError::EvidenceParentLinkForbidden {
                source_id: source_id.to_string(),
                target_id: target_id.to_string(),
            });
        }
        Ok(Self::from_normalized(&normalized))
    }

    /// Parses a relation string without erroring (for already-constructed records).
    pub fn from_str_lossy(raw: &str) -> Self {
        let normalized = raw.trim().to_ascii_lowercase();
        Self::from_normalized(&normalized)
    }

    fn from_normalized(normalized: &str) -> Self {
        match normalized {
            "addresses" => Self::Addresses,
            "closed_in_favor_of" => Self::ClosedInFavorOf,
            "reviews" => Self::Reviews,
            "reviews_tip" => Self::ReviewsTip,
            "discusses" => Self::Discusses,
            "landed_as" => Self::LandedAs,
            "identifies" => Self::Identifies,
            "implements" => Self::Implements,
            "explains" => Self::Explains,
            "located_in" => Self::LocatedIn,
            "depends_on" => Self::DependsOn,
            "references" => Self::References,
            "reverts" => Self::Reverts,
            "relands" => Self::Relands,
            "supersedes" => Self::Supersedes,
            "alternative_to" => Self::AlternativeTo,
            "mentions" => Self::Mentions,
            other => Self::Other(other.to_string()),
        }
    }

    /// Canonical snake_case relation identifier.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Addresses => "addresses",
            Self::ClosedInFavorOf => "closed_in_favor_of",
            Self::Reviews => "reviews",
            Self::ReviewsTip => "reviews_tip",
            Self::Discusses => "discusses",
            Self::LandedAs => "landed_as",
            Self::Identifies => "identifies",
            Self::Implements => "implements",
            Self::Explains => "explains",
            Self::LocatedIn => "located_in",
            Self::DependsOn => "depends_on",
            Self::References => "references",
            Self::Reverts => "reverts",
            Self::Relands => "relands",
            Self::Supersedes => "supersedes",
            Self::AlternativeTo => "alternative_to",
            Self::Mentions => "mentions",
            Self::Other(s) => s.as_str(),
        }
    }

    /// Human-readable relation label for focus and Details presentation.
    pub fn display_label(&self) -> &str {
        match self {
            Self::Addresses => "addresses",
            Self::ClosedInFavorOf => "closed in favor of",
            Self::Reviews => "reviews",
            Self::ReviewsTip => "reviews tip",
            Self::Discusses => "discusses",
            Self::LandedAs => "landed as",
            Self::Identifies => "identifies",
            Self::Implements => "implements",
            Self::Explains => "explains",
            Self::LocatedIn => "located in",
            Self::DependsOn => "depends on",
            Self::References => "references",
            Self::Reverts => "reverts",
            Self::Relands => "relands",
            Self::Supersedes => "supersedes",
            Self::AlternativeTo => "alternative to",
            Self::Mentions => "mentions",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// Direction of an evidence link relative to a queried anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkDirection {
    Outgoing,
    Incoming,
}

/// Provenance origin of an evidence record, link, or passage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind {
    #[default]
    GitLocal,
    BundledExample,
    PublicForge,
    Curated,
    LocalImport,
    ExternalReference,
}

/// Reference provenance tracking origin, curation, external URL, and content availability.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Provenance {
    pub origin: OriginKind,
    pub source_label: String,
    pub primary_url: Option<String>,
    pub curated: bool,
    pub content_available: bool,
    pub missing_reason: Option<String>,
    pub observation_version: u64,
}

impl Default for Provenance {
    fn default() -> Self {
        Self {
            origin: OriginKind::GitLocal,
            source_label: String::new(),
            primary_url: None,
            curated: false,
            content_available: true,
            missing_reason: None,
            observation_version: 1,
        }
    }
}

impl Provenance {
    /// Builds provenance for a link-only external reference (e.g. a public Delta review reference
    /// whose private contents and role remain unknown).
    pub fn link_only(
        source_label: impl Into<String>,
        primary_url: Option<String>,
        missing_reason: impl Into<String>,
        observation_version: u64,
    ) -> Self {
        Self {
            origin: OriginKind::ExternalReference,
            source_label: source_label.into(),
            primary_url,
            curated: false,
            content_available: false,
            missing_reason: Some(missing_reason.into()),
            observation_version,
        }
    }
}

/// Side of a diff or commit revision to which a passage coordinate refers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassageSide {
    Old,
    New,
    #[default]
    Result,
    Unknown,
}

impl PassageSide {
    /// Parses a passage side identifier.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "old" | "base" | "left" => Self::Old,
            "new" | "head" | "right" => Self::New,
            "result" => Self::Result,
            _ => Self::Unknown,
        }
    }
}

/// Verified mapping from a moved or rewritten passage to a newer revision.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VerifiedPassageMapping {
    pub oid: String,
    pub blob: Option<String>,
    pub path: String,
    pub raw_path: Option<RawPath>,
    pub lines_inclusive: (u32, u32),
    pub mapping_basis: String,
}

/// Explicit content availability state for a linked passage (§7).
/// Preserves the original revision coordinates and never silently substitutes current lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassageContentState {
    #[default]
    Available,
    UnavailableInSample,
    MissingAtRevision {
        reason: String,
    },
    Moved {
        mapping: VerifiedPassageMapping,
    },
    Restricted,
}

impl PassageContentState {
    /// Returns true if passage content can be shown directly at the original revision.
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }
}

/// Classification of a commit parent reference relative to the current snapshot window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentStatus<'a> {
    InWindow(&'a super::Commit),
    OutOfWindowBoundary,
    ShallowBoundary,
    Unavailable,
}

/// Strongly typed stable object identifier within a source namespace.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ObjectKey {
    Commit(String),
    Evidence(String),
    Passage(String),
}

impl ObjectKey {
    /// Formats the key in its canonical wire/lookup string representation.
    pub fn to_key_string(&self) -> String {
        match self {
            Self::Commit(oid) => commit_key(oid),
            Self::Evidence(id) | Self::Passage(id) => id.clone(),
        }
    }

    /// Parses a string key into a typed `ObjectKey`.
    pub fn parse(raw: &str) -> Self {
        if let Some(oid) = strip_commit_key(raw) {
            Self::Commit(oid.to_string())
        } else if raw.starts_with("code:") || raw.starts_with("passage:") {
            Self::Passage(raw.to_string())
        } else {
            Self::Evidence(raw.to_string())
        }
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Commit(oid) => write!(f, "{COMMIT_KEY_PREFIX}{oid}"),
            Self::Evidence(id) | Self::Passage(id) => f.write_str(id),
        }
    }
}

/// Graph and validation errors for commits and evidence relationships.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum GraphError {
    #[error("duplicate commit OID in snapshot: {0}")]
    DuplicateCommitOid(String),

    #[error("commit ancestry contains a cycle involving {} commit(s): {}", involved.len(), involved.join(", "))]
    CommitCycle { involved: Vec<String> },

    #[error("invalid {expected_format:?} object ID in field '{field}': '{value}'")]
    InvalidOid {
        field: String,
        value: String,
        expected_format: ObjectFormat,
    },

    #[error(
        "evidence link from '{source_id}' to '{target_id}' cannot use relation 'parent'; Git parents are exclusive to commit ancestry"
    )]
    EvidenceParentLinkForbidden {
        source_id: String,
        target_id: String,
    },

    #[error(
        "evidence link from '{source_id}' to '{target_id}' references unknown endpoint '{missing}'"
    )]
    BrokenLinkEndpoint {
        source_id: String,
        target_id: String,
        missing: String,
    },
}

/// Validation errors returned when importing explicit local evidence bundles (§7).
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ImportError {
    #[error("failed to parse evidence import JSON: {0}")]
    Json(String),

    #[error("unsupported evidence import format '{found}' (expected '{expected}')")]
    UnsupportedFormatVersion { found: String, expected: String },

    #[error("evidence import repository '{found}' does not match target repository '{expected}'")]
    RepositoryMismatch { expected: String, found: String },

    #[error("evidence import source_id '{found}' does not match target source '{expected}'")]
    SourceIdMismatch { expected: String, found: String },

    #[error("evidence import object format {found:?} does not match target {expected:?}")]
    ObjectFormatMismatch {
        expected: ObjectFormat,
        found: ObjectFormat,
    },

    #[error("missing or empty required identifier in field '{field}'")]
    EmptyIdentifier { field: &'static str },

    #[error("duplicate evidence record ID in import bundle: '{0}'")]
    DuplicateEvidenceId(String),

    #[error("duplicate passage ID in import bundle: '{0}'")]
    DuplicatePassageId(String),

    #[error(
        "forbidden private or inferred field '{field}' on record '{record_id}' violates the Delta/Git boundary"
    )]
    ForbiddenPrivateField { record_id: String, field: String },

    #[error("invalid 1-based inclusive line span [{start}, {end}] on passage '{passage_id}'")]
    InvalidLineSpan {
        passage_id: String,
        start: u32,
        end: u32,
    },

    #[error(transparent)]
    Graph(#[from] GraphError),
}

/// Parses an RFC-3339 / ISO-8601 UTC or offset timestamp, or integer Unix seconds, into UTC epoch seconds.
pub fn parse_timestamp_epoch(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(epoch) = trimmed.parse::<i64>() {
        return Some(epoch);
    }

    let bytes = trimmed.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }

    let year: i64 = trimmed.get(0..4)?.parse().ok()?;
    let month: u32 = trimmed.get(5..7)?.parse().ok()?;
    let day: u32 = trimmed.get(8..10)?.parse().ok()?;
    let hour: u32 = trimmed.get(11..13)?.parse().ok()?;
    let minute: u32 = trimmed.get(14..16)?.parse().ok()?;
    let second: u32 = trimmed.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = trimmed.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        let off_h: i64 = rest.get(1..3)?.parse().ok()?;
        let off_m: i64 = rest.get(4..6)?.parse().ok()?;
        if off_h > 23 || off_m > 59 {
            return None;
        }
        sign * (off_h * 3600 + off_m * 60)
    } else if rest.len() == 5 && matches!(rest.as_bytes()[0], b'+' | b'-') {
        let sign = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        let off_h: i64 = rest.get(1..3)?.parse().ok()?;
        let off_m: i64 = rest.get(3..5)?.parse().ok()?;
        if off_h > 23 || off_m > 59 {
            return None;
        }
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day)?;
    let local_secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?;
    local_secs.checked_sub(offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if day > max_day {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}
