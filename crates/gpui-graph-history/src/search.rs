//! Pure, deterministic, GPUI-free universal search engine (§5, §9).
//!
//! Supports Git commits/refs/grouped paths, curated evidence records, Compute objects,
//! and arbitrary third-party [`SearchProvider`] implementations with strict pre-index
//! access control, incremental batch merging, generation-based cancellation, ambiguity
//! detection, and trusted 28-key catalog icons.

mod engine;
mod evidence;
mod git;
mod matching;
mod query;
mod records;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

pub use engine::{
    ActivationOutcome, ProviderStatus, SearchEngine, SearchOverallStatus, SearchResponse,
    SearchSession,
};
pub use evidence::EvidenceSearchProvider;
pub use git::GitSearchProvider;
pub use matching::unambiguous_oid_prefixes;
pub use query::{ParsedQuery, QueryToken, ScopeChip};
pub use records::{RecordProviderBuilder, RecordSearchProvider, SearchRecord};

/// The 28 trusted semantic icon catalog keys from §6 and `fixtures/acceptance.json`.
pub const TRUSTED_ICON_KEYS: [&str; 28] = [
    // git (5)
    "terminal",
    "merge",
    "branch",
    "tag",
    "revert",
    // discussion (6)
    "issue",
    "proposal",
    "comment",
    "review",
    "decision",
    "reference",
    // code (8)
    "file",
    "python",
    "rust",
    "folder",
    "diff",
    "selection",
    "clipboard",
    "command",
    // engineering (9)
    "test",
    "build",
    "dependency",
    "configuration",
    "deployment",
    "kubernetes",
    "storage",
    "concurrency",
    "agent",
];

/// Validates `candidate` against the 28-key trusted icon catalog, returning `fallback`
/// (or `"file"` if `fallback` itself is not in the catalog) when unrecognized.
pub fn trusted_icon_key(candidate: &str, fallback: &'static str) -> &'static str {
    if let Some(found) = TRUSTED_ICON_KEYS.iter().copied().find(|k| *k == candidate) {
        return found;
    }
    TRUSTED_ICON_KEYS
        .iter()
        .copied()
        .find(|k| *k == fallback)
        .unwrap_or("file")
}

/// Resolves a deterministic, trusted file icon key strictly from a bound path's extension (§6).
/// Untrusted words in file names never override the extension or fallback.
pub fn icon_for_path(path: &str) -> &'static str {
    let basename = path.rsplit('/').next().unwrap_or(path);
    let Some((_, ext)) = basename.rsplit_once('.') else {
        return "file";
    };
    match ext.to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "yaml" | "yml" | "toml" | "json" | "ini" | "cfg" => "configuration",
        _ => "file",
    }
}

/// Origin classification for a search source. Keeps sample, local, live, and test data
/// labeled separately so demo results never silently mix into private work (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SourceOrigin {
    Local,
    Sample,
    Live,
    Test,
}

impl SourceOrigin {
    /// Short display label for UI badges and context strings.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Sample => "Sample",
            Self::Live => "Live",
            Self::Test => "Test",
        }
    }
}

/// Git object ID format supported by a source (§5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum OidFormat {
    #[default]
    Sha1,
    Sha256,
}

impl OidFormat {
    /// Full hexadecimal length of an object ID in this format.
    pub const fn hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }
}

/// Metadata describing a registered searchable source.
/// A local clone and an example with the same repository name MUST use distinct `id`s.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceDescriptor {
    pub id: String,
    pub label: String,
    pub origin: SourceOrigin,
    pub repository: Option<String>,
    pub oid_format: OidFormat,
}

impl SourceDescriptor {
    /// Convenience constructor with default SHA-1 OID format.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        origin: SourceOrigin,
        repository: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            origin,
            repository,
            oid_format: OidFormat::Sha1,
        }
    }
}

/// Scoped stable identity: `(source_id, key)`.
/// Deduplication and selection preservation operate on `ScopedKey`, never bare keys or list indices.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScopedKey {
    pub source_id: String,
    pub key: String,
}

impl ScopedKey {
    pub fn new(source_id: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            source_id: source_id.into(),
            key: key.into(),
        }
    }
}

/// Kind of searchable object. Extensible via `Custom(String)` for arbitrary host providers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SearchKind {
    Commit,
    Ref,
    Path,
    Issue,
    Proposal,
    Review,
    Outcome,
    Reference,
    Decision,
    Passage,
    Machine,
    Run,
    Build,
    Custom(String),
}

impl SearchKind {
    /// Human-readable kind label for display.
    pub fn label(&self) -> &str {
        match self {
            Self::Commit => "Commit",
            Self::Ref => "Ref",
            Self::Path => "Path",
            Self::Issue => "Issue",
            Self::Proposal => "PR",
            Self::Review => "Review",
            Self::Outcome => "Outcome",
            Self::Reference => "Reference",
            Self::Decision => "Decision",
            Self::Passage => "Passage",
            Self::Machine => "Machine",
            Self::Run => "Run",
            Self::Build => "Build",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// True if this kind is an evidence / decision record kind.
    pub fn is_evidence(&self) -> bool {
        matches!(
            self,
            Self::Issue
                | Self::Proposal
                | Self::Review
                | Self::Outcome
                | Self::Reference
                | Self::Decision
                | Self::Passage
        )
    }

    /// Matches a normalized (lowercased) `type:` filter value.
    pub fn matches_type_filter(&self, filter_lower: &str) -> bool {
        match filter_lower {
            "commit" | "commits" => matches!(self, Self::Commit),
            "ref" | "refs" | "branch" | "branches" | "tag" | "tags" => matches!(self, Self::Ref),
            "path" | "paths" | "file" | "files" => matches!(self, Self::Path),
            "git" => matches!(self, Self::Commit | Self::Ref | Self::Path),
            "evidence" | "decision" | "decisions" => self.is_evidence(),
            "issue" | "issues" => matches!(self, Self::Issue),
            "pr" | "prs" | "pull" | "proposal" | "proposals" => matches!(self, Self::Proposal),
            "review" | "reviews" => matches!(self, Self::Review),
            "outcome" | "outcomes" | "result" | "results" => matches!(self, Self::Outcome),
            "reference" | "references" => matches!(self, Self::Reference),
            "passage" | "passages" => matches!(self, Self::Passage),
            "machine" | "machines" => matches!(self, Self::Machine),
            "run" | "runs" => matches!(self, Self::Run),
            "build" | "builds" => matches!(self, Self::Build),
            "compute" => matches!(self, Self::Machine | Self::Run | Self::Build),
            "doc" | "docs" | "document" | "documents" => match self {
                Self::Custom(name) => {
                    let lower = name.to_ascii_lowercase();
                    lower == "doc" || lower == "document" || lower == "documents"
                }
                _ => false,
            },
            other => match self {
                Self::Custom(name) => name.eq_ignore_ascii_case(other),
                _ => self.label().eq_ignore_ascii_case(other),
            },
        }
    }
}

/// Ranking tier per §5.4 (ordered strongest to weakest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MatchTier {
    ExactQualifiedId = 0,
    Identifier = 1,
    ExactNameOrPath = 2,
    Phrase = 3,
    PrefixOrToken = 4,
    Fuzzy = 5,
}

/// Field authority per §5.4: a literal name/path/identifier outranks a body/summary mention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FieldStrength {
    Primary = 0,
    Secondary = 1,
}

/// Deterministic match rank (smaller sorts higher).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MatchRank {
    pub tier: MatchTier,
    pub field: FieldStrength,
    pub detail: u16,
}

impl MatchRank {
    pub const fn new(tier: MatchTier, field: FieldStrength, detail: u16) -> Self {
        Self {
            tier,
            field,
            detail,
        }
    }
}

/// One revision touching a matched path (grouped by source and revision per §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRevision {
    pub snapshot_id: String,
    pub commit_key: String,
    pub oid: String,
    pub short_oid: String,
    pub subject: String,
    pub committed_at: String,
    pub added: u64,
    pub deleted: u64,
}

/// Typed destination for activating a [`SearchHit`].
/// Arbitrary providers use [`SearchDestination::Opaque`] without modifying the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchDestination {
    GitCommit {
        source_id: String,
        snapshot_id: String,
        key: String,
        oid: String,
    },
    GitRef {
        source_id: String,
        snapshot_id: String,
        ref_name: String,
        target_key: String,
        target_oid: String,
    },
    GitPath {
        source_id: String,
        snapshot_id: String,
        path: String,
        revision_key: String,
        revisions: Vec<PathRevision>,
    },
    Evidence {
        source_id: String,
        snapshot_id: String,
        key: String,
        passage_id: Option<String>,
        commit_key: Option<String>,
    },
    Compute {
        source_id: String,
        key: String,
    },
    Opaque {
        provider_id: String,
        source_id: String,
        key: String,
        payload: String,
    },
}

/// A single search hit returned by a [`SearchProvider`] (§9).
/// Carries no UI entities and no private text across scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub scoped_key: ScopedKey,
    pub provider_id: String,
    pub source_label: String,
    pub origin: SourceOrigin,
    pub kind: SearchKind,
    pub label: String,
    pub context: String,
    pub match_reason: String,
    pub icon_key: String,
    pub rank: MatchRank,
    pub recency: Option<String>,
    pub destination: SearchDestination,
}

/// Authorized scopes for a search query.
/// Access checks precede counts, ranking, suggestions, previews, and caches (§5.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AllowedScopes {
    pub sources: BTreeSet<String>,
    pub denied_keys: BTreeSet<ScopedKey>,
    /// Currently active source (tie-break only; never suppresses cross-source ambiguity).
    pub current_source: Option<String>,
}

impl AllowedScopes {
    pub fn allow_source(&mut self, source_id: impl Into<String>) -> &mut Self {
        self.sources.insert(source_id.into());
        self
    }

    pub fn revoke_source(&mut self, source_id: &str) -> bool {
        if self.current_source.as_deref() == Some(source_id) {
            self.current_source = None;
        }
        self.sources.remove(source_id)
    }

    pub fn deny_key(&mut self, key: ScopedKey) -> &mut Self {
        self.denied_keys.insert(key);
        self
    }

    pub fn is_source_allowed(&self, source_id: &str) -> bool {
        self.sources.contains(source_id)
    }

    pub fn is_key_allowed(&self, key: &ScopedKey) -> bool {
        self.sources.contains(&key.source_id) && !self.denied_keys.contains(key)
    }
}

/// Cooperative cancellation token shared across a query generation (§5.6).
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Search request dispatched to each authorized [`SearchProvider`].
#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub generation: u64,
    pub query: ParsedQuery,
    pub allowed: AllowedScopes,
    pub limit: usize,
    pub cursor: Option<String>,
    pub cancel: CancellationToken,
}

/// Indexing and retrieval coverage reported by a provider (§5.5, §9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoverageState {
    Complete,
    Indexing {
        indexed: usize,
        total: Option<usize>,
    },
    Partial {
        reason: String,
        next_cursor: Option<String>,
    },
    Offline {
        reason: String,
    },
    Failed {
        message: String,
    },
}

/// One deterministic result batch emitted by a [`SearchProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchBatch {
    pub provider_id: String,
    pub source_id: String,
    pub generation: u64,
    pub hits: Vec<SearchHit>,
    pub coverage: CoverageState,
    pub next_cursor: Option<String>,
}

impl SearchBatch {
    /// Empty batch helper for cancelled, empty, offline, or failed provider responses.
    pub fn empty(
        provider_id: impl Into<String>,
        source_id: impl Into<String>,
        generation: u64,
        coverage: CoverageState,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            source_id: source_id.into(),
            generation,
            hits: Vec::new(),
            coverage,
            next_cursor: None,
        }
    }
}

/// Target validation result at activation time (§5.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationCheck {
    Valid(SearchDestination),
    Denied,
    Stale { reason: String },
}

/// Reusable search provider contract (§9).
/// Hosts implement this trait to participate in universal search without modifying the engine.
pub trait SearchProvider: Send + Sync {
    /// Stable unique provider identifier.
    fn id(&self) -> &str;
    /// Source metadata owned by this provider.
    fn source(&self) -> &SourceDescriptor;
    /// Object kinds this provider can return.
    fn supported_kinds(&self) -> &[SearchKind];
    /// Execute a search request and return a deterministic batch.
    fn search(&self, request: &SearchRequest) -> SearchBatch;
    /// Revalidate access and target existence at activation time.
    fn validate(&self, key: &ScopedKey, allowed: &AllowedScopes) -> ActivationCheck;
}
