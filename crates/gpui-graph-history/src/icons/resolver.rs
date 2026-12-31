//! Deterministic, catalog-driven [`IconResolver`] implementation (Spec §6 & §9).
//!
//! The resolver engine holds zero hardcoded software-domain subjects (it knows nothing about
//! Kubernetes, Python, or Rust outside the [`GlyphCatalog`] supplied to it). Untrusted title
//! wording and rejected options never override authoritative bindings or Git semantics.

use std::sync::OnceLock;

use crate::model::{Commit, Evidence, Snapshot};

use super::catalog::{
    FallbackReason, GlyphCatalog, GlyphEntry, GlyphFamily, default_catalog, normalize_token,
};

/// Which representation lens is asking for an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconLens {
    /// Commits lens: preserve Git operational semantics (terminal / merge / revert / branch / tag).
    Commits,
    /// Decisions lens: honor authoritative curated subject, selected option, or typed binding.
    Decisions,
}

/// Kind of record being represented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    Commit,
    Ref,
    Issue,
    Proposal,
    Comment,
    Review,
    Decision,
    Outcome,
    Reference,
}

impl IconKind {
    /// Parse a record kind string (such as `Evidence.kind`).
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "commit" => Self::Commit,
            "ref" | "branch" | "tag" => Self::Ref,
            "issue" => Self::Issue,
            "proposal" | "pr" | "pull_request" => Self::Proposal,
            "comment" => Self::Comment,
            "review" => Self::Review,
            "outcome" | "result" => Self::Outcome,
            "reference" | "passage" => Self::Reference,
            _ => Self::Decision,
        }
    }

    /// Preferred catalog key when falling back to record kind alone.
    pub const fn fallback_key(self) -> &'static str {
        match self {
            Self::Commit => "terminal",
            Self::Ref => "branch",
            Self::Issue => "issue",
            Self::Proposal => "proposal",
            Self::Comment => "comment",
            Self::Review => "review",
            Self::Decision | Self::Outcome => "decision",
            Self::Reference => "reference",
        }
    }
}

/// An explicit subject binding attached to a record (e.g., a bound file or typed resource).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubjectBinding<'a> {
    pub path: Option<&'a str>,
    pub authoritative_type: Option<&'a str>,
    pub is_directory: bool,
}

impl<'a> SubjectBinding<'a> {
    pub const fn from_path(path: &'a str) -> Self {
        Self {
            path: Some(path),
            authoritative_type: None,
            is_directory: false,
        }
    }

    pub const fn with_authoritative_type(mut self, authoritative_type: &'a str) -> Self {
        self.authoritative_type = Some(authoritative_type);
        self
    }

    pub const fn directory(mut self, is_directory: bool) -> Self {
        self.is_directory = is_directory;
        self
    }
}

/// Typed facts supplied by an adapter to an [`IconResolver`].
#[derive(Debug, Clone)]
pub struct IconRequest<'a> {
    pub lens: IconLens,
    pub kind: IconKind,
    pub parent_count: usize,
    pub verified_reversal: bool,
    pub ref_type: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub selected: Option<&'a str>,
    pub rejected: &'a [&'a str],
    pub open_options: &'a [&'a str],
    pub subjects: &'a [&'a str],
    pub binding: Option<SubjectBinding<'a>>,
    /// Untrusted human title: recorded only for provenance/diagnostics, NEVER matched for glyphs.
    pub title: Option<&'a str>,
    pub content_available: bool,
}

impl<'a> IconRequest<'a> {
    pub const fn new(lens: IconLens, kind: IconKind) -> Self {
        Self {
            lens,
            kind,
            parent_count: 1,
            verified_reversal: false,
            ref_type: None,
            subject: None,
            selected: None,
            rejected: &[],
            open_options: &[],
            subjects: &[],
            binding: None,
            title: None,
            content_available: true,
        }
    }

    pub const fn parent_count(mut self, count: usize) -> Self {
        self.parent_count = count;
        self
    }

    pub const fn verified_reversal(mut self, verified: bool) -> Self {
        self.verified_reversal = verified;
        self
    }

    pub const fn ref_type(mut self, ref_type: &'a str) -> Self {
        self.ref_type = Some(ref_type);
        self
    }

    pub const fn subject(mut self, subject: &'a str) -> Self {
        self.subject = Some(subject);
        self
    }

    pub const fn selected(mut self, selected: &'a str) -> Self {
        self.selected = Some(selected);
        self
    }

    pub const fn rejected(mut self, rejected: &'a [&'a str]) -> Self {
        self.rejected = rejected;
        self
    }

    pub const fn open_options(mut self, open_options: &'a [&'a str]) -> Self {
        self.open_options = open_options;
        self
    }

    pub const fn subjects(mut self, subjects: &'a [&'a str]) -> Self {
        self.subjects = subjects;
        self
    }

    pub const fn binding(mut self, binding: SubjectBinding<'a>) -> Self {
        self.binding = Some(binding);
        self
    }

    pub const fn title(mut self, title: &'a str) -> Self {
        self.title = Some(title);
        self
    }

    pub const fn content_available(mut self, available: bool) -> Self {
        self.content_available = available;
        self
    }
}

/// Deterministic output returned by an [`IconResolver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIcon {
    pub key: &'static str,
    pub family: GlyphFamily,
    pub accessible_name: &'static str,
    pub reason: String,
    pub fallback: Option<FallbackReason>,
}

/// Reusable icon resolution contract (Spec §9).
pub trait IconResolver {
    fn catalog_version(&self) -> &'static str;
    fn resolve(&self, request: &IconRequest<'_>) -> ResolvedIcon;
}

/// Catalog-driven implementation of [`IconResolver`].
#[derive(Debug, Clone)]
pub struct CatalogIconResolver {
    catalog: GlyphCatalog,
}

impl CatalogIconResolver {
    pub fn new(catalog: GlyphCatalog) -> Self {
        Self { catalog }
    }

    pub fn catalog(&self) -> &GlyphCatalog {
        &self.catalog
    }

    fn finalize(
        &self,
        desired_key: &str,
        reason: String,
        fallback: Option<FallbackReason>,
    ) -> ResolvedIcon {
        let (entry, health_fallback) = self.catalog.resolve_healthy_entry(desired_key);
        let final_fallback = health_fallback.or(fallback);
        match entry {
            Some(entry) => {
                let final_reason = if let Some(hf) = health_fallback {
                    format!(
                        "{reason}; fell back from `{desired_key}` to `{}` ({})",
                        entry.key(),
                        hf.label()
                    )
                } else {
                    reason
                };
                ResolvedIcon {
                    key: entry.key(),
                    family: entry.family(),
                    accessible_name: entry.accessible_name(),
                    reason: final_reason,
                    fallback: final_fallback,
                }
            }
            None => ResolvedIcon {
                key: self.catalog.default_fallback(),
                family: GlyphFamily::Discussion,
                accessible_name: "Decision",
                reason: format!("{reason}; emergency local fallback"),
                fallback: Some(final_fallback.unwrap_or(FallbackReason::AssetUnavailable)),
            },
        }
    }

    fn resolve_commits(&self, req: &IconRequest<'_>) -> ResolvedIcon {
        match req.kind {
            IconKind::Ref => {
                if req.ref_type.is_some_and(is_tag_ref_type) {
                    self.finalize("tag", "Git tag ref in Commits lens".into(), None)
                } else {
                    self.finalize("branch", "Git branch ref in Commits lens".into(), None)
                }
            }
            _ => {
                if req.parent_count > 1 {
                    self.finalize(
                        "merge",
                        format!(
                            "Merge commit with {} ordered parents in Commits lens",
                            req.parent_count
                        ),
                        None,
                    )
                } else if req.verified_reversal {
                    self.finalize(
                        "revert",
                        "Explicit verified reversal in Commits lens".into(),
                        None,
                    )
                } else if req.parent_count == 0 {
                    self.finalize(
                        "terminal",
                        "Root commit in Commits lens (Git operation preserved)".into(),
                        None,
                    )
                } else {
                    self.finalize(
                        "terminal",
                        "Ordinary commit in Commits lens (subject and title wording ignored)"
                            .into(),
                        None,
                    )
                }
            }
        }
    }

    fn resolve_binding(&self, binding: SubjectBinding<'_>) -> ResolvedIcon {
        // 1. Authoritative metadata type overrides generic file extension (e.g. Kubernetes YAML).
        if let Some(auth) = binding.authoritative_type.filter(|s| !s.trim().is_empty())
            && let Some(entry) = self.catalog.lookup_subject(auth)
        {
            return self.finalize(
                entry.key(),
                format!(
                    "Authoritative binding type `{auth}` matched `{}`",
                    entry.key()
                ),
                None,
            );
        }

        // 2. Bound directory yields folder.
        if binding.is_directory
            || binding
                .path
                .is_some_and(|p| p.ends_with('/') || p.ends_with('\\'))
        {
            return self.finalize(
                "folder",
                "Bound directory path matched `folder`".into(),
                None,
            );
        }

        // 3. Known file extension on a bound file selects its catalog entry.
        if let Some(path) = binding.path {
            if let Some(ext) = file_extension(path) {
                if let Some(entry) = self.catalog.lookup_extension(ext) {
                    return self.finalize(
                        entry.key(),
                        format!("Bound file extension `.{ext}` matched `{}`", entry.key()),
                        None,
                    );
                }
                return self.finalize(
                    "file",
                    format!(
                        "Bound file `{path}` has unknown extension `.{ext}`; fell back to `file`"
                    ),
                    Some(FallbackReason::UnknownExtension),
                );
            }
            return self.finalize(
                "file",
                format!("Bound file `{path}` has no extension; fell back to `file`"),
                Some(FallbackReason::UnknownExtension),
            );
        }

        self.finalize(
            "file",
            "Bound attachment without specific type fell back to `file`".into(),
            Some(FallbackReason::UnknownExtension),
        )
    }

    fn kind_fallback_key(&self, kind: IconKind) -> &'static str {
        let preferred = kind.fallback_key();
        if self.catalog.get(preferred).is_some() {
            preferred
        } else {
            self.catalog.default_fallback()
        }
    }

    fn resolve_decisions(&self, req: &IconRequest<'_>) -> ResolvedIcon {
        // 1. Curated subject on the record.
        if let Some(subject) = req.subject.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(entry) = self.catalog.lookup_subject(subject) {
                return self.finalize(
                    entry.key(),
                    format!("Curated subject `{subject}` matched `{}`", entry.key()),
                    None,
                );
            }
            let kind_key = self.kind_fallback_key(req.kind);
            return self.finalize(
                kind_key,
                format!("Unrecognized subject `{subject}`; fell back to record kind `{kind_key}`"),
                Some(FallbackReason::UnknownSubject),
            );
        }

        // 2. Explicitly selected option (rejected alternatives are ignored).
        if let Some(selected) = req.selected.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(entry) = self.catalog.lookup_subject(selected) {
                return self.finalize(
                    entry.key(),
                    format!(
                        "Explicitly selected option `{selected}` matched `{}`",
                        entry.key()
                    ),
                    None,
                );
            }
            let kind_key = self.kind_fallback_key(req.kind);
            return self.finalize(
                kind_key,
                format!("Unrecognized selected option `{selected}`; fell back to `{kind_key}`"),
                Some(FallbackReason::UnknownSubject),
            );
        }

        // 3. Unresolved comparison of open options yields neutral choice (`decision`).
        if !req.open_options.is_empty() {
            return self.finalize(
                self.catalog.default_fallback(),
                format!(
                    "Unresolved comparison across {} open options; using neutral decision",
                    req.open_options.len()
                ),
                Some(FallbackReason::UnresolvedComparison),
            );
        }

        // 4. Typed attachment / explicit file binding.
        if let Some(binding) = req.binding {
            return self.resolve_binding(binding);
        }

        // 5. Multiple equally relevant authoritative subjects.
        if !req.subjects.is_empty() {
            let matched: Vec<&GlyphEntry> = req
                .subjects
                .iter()
                .filter_map(|s| self.catalog.lookup_subject(s))
                .collect();
            if matched.len() == 1 {
                let entry = matched[0];
                return self.finalize(
                    entry.key(),
                    format!("Single recognized subject matched `{}`", entry.key()),
                    None,
                );
            }
            if matched.len() > 1 {
                let first_key = matched[0].key();
                if matched.iter().all(|e| e.key() == first_key) {
                    return self.finalize(
                        first_key,
                        format!("All subjects resolved to `{first_key}`"),
                        None,
                    );
                }
                let first_family = matched[0].family();
                if matched.iter().all(|e| e.family() == first_family) {
                    let family_key = first_family.default_key();
                    return self.finalize(
                        family_key,
                        format!(
                            "Multiple subjects in {} family fell back to `{family_key}`",
                            first_family.label()
                        ),
                        Some(FallbackReason::SharedFamily),
                    );
                }
                return self.finalize(
                    self.catalog.default_fallback(),
                    "Multiple unlike subjects across families; using neutral decision".into(),
                    Some(FallbackReason::UnresolvedComparison),
                );
            }
        }

        // 6. Fallback to record kind (untrusted title wording is NEVER matched).
        let kind_key = self.kind_fallback_key(req.kind);
        let (reason, fallback) = if req.kind == IconKind::Reference && !req.content_available {
            (
                "Link-only reference (content unavailable); using `reference`".to_string(),
                None,
            )
        } else if req.title.is_some() {
            (
                format!(
                    "No authoritative subject (untrusted title ignored); fell back to `{kind_key}`"
                ),
                Some(FallbackReason::NoAuthoritativeSubject),
            )
        } else {
            (
                format!("No subject specified; using record kind `{kind_key}`"),
                if req.kind == IconKind::Reference {
                    None
                } else {
                    Some(FallbackReason::NoAuthoritativeSubject)
                },
            )
        };
        self.finalize(kind_key, reason, fallback)
    }
}

impl IconResolver for CatalogIconResolver {
    fn catalog_version(&self) -> &'static str {
        self.catalog.version()
    }

    fn resolve(&self, request: &IconRequest<'_>) -> ResolvedIcon {
        match request.lens {
            IconLens::Commits => self.resolve_commits(request),
            IconLens::Decisions => self.resolve_decisions(request),
        }
    }
}

fn is_tag_ref_type(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() >= 10 && trimmed[..10].eq_ignore_ascii_case("refs/tags/") {
        return true;
    }
    matches!(
        normalize_token(trimmed).as_str(),
        "tag" | "annotated tag" | "annotatedtag" | "lightweight tag" | "lightweighttag"
    )
}

fn file_extension(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(ext)
}

static DEFAULT_RESOLVER: OnceLock<CatalogIconResolver> = OnceLock::new();

/// Shared process-wide default 28-glyph resolver.
pub fn default_resolver() -> &'static CatalogIconResolver {
    DEFAULT_RESOLVER.get_or_init(|| CatalogIconResolver::new(default_catalog()))
}

/// Check whether `commit` is backed by an explicit verified reversal link in `snapshot`.
///
/// Delegates to [`Snapshot::is_verified_revert`] as the single model authority so visibility
/// boundaries (restricted evidence) and reversal semantics always agree.
/// A commit subject starting with `"Revert"` is never sufficient on its own (Spec §6.1).
pub fn is_verified_reversal(snapshot: &Snapshot, commit: &Commit) -> bool {
    snapshot.is_verified_revert(&commit.oid)
}

/// Full resolution details for a commit in the Commits lens (key, accessible name, reason).
pub fn resolve_commit(snapshot: &Snapshot, commit: &Commit) -> ResolvedIcon {
    let req = IconRequest::new(IconLens::Commits, IconKind::Commit)
        .parent_count(commit.parents.len())
        .verified_reversal(is_verified_reversal(snapshot, commit))
        .title(&commit.git_subject);
    default_resolver().resolve(&req)
}

/// Full resolution details for an evidence record in the Decisions lens.
pub fn resolve_evidence(ev: &Evidence) -> ResolvedIcon {
    let kind = IconKind::parse(&ev.kind);
    let content_available =
        ev.provenance.content_available && normalize_token(&ev.status) != "link only";
    let mut req = IconRequest::new(IconLens::Decisions, kind)
        .title(&ev.label)
        .content_available(content_available);
    if !ev.subject.trim().is_empty() {
        req = req.subject(&ev.subject);
    }
    default_resolver().resolve(&req)
}

/// Required TEAM contract: deterministic glyph key for a commit in the Commits lens.
pub fn commit(snapshot: &Snapshot, commit: &Commit) -> &'static str {
    resolve_commit(snapshot, commit).key
}

/// Required TEAM contract: deterministic glyph key for an evidence record in the Decisions lens.
pub fn evidence(ev: &Evidence) -> &'static str {
    resolve_evidence(ev).key
}
