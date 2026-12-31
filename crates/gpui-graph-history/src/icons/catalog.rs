//! Versioned local glyph catalog with aliases, file-extension bindings, fallbacks,
//! provenance, and controlled asset-removal / malformation simulation for tests.

use std::collections::{BTreeMap, BTreeSet};

use super::geometry::{self, GlyphDrawing, GlyphVariant};

/// Version identifier of the bundled 28-glyph catalog.
pub const CATALOG_VERSION: &str = "gpui-graph-git-icons.v1";

/// Semantic family of a catalog entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GlyphFamily {
    Git,
    Discussion,
    Code,
    Engineering,
}

impl GlyphFamily {
    pub const ALL: [Self; 4] = [Self::Git, Self::Discussion, Self::Code, Self::Engineering];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Git => "Git",
            Self::Discussion => "Discussion",
            Self::Code => "Code",
            Self::Engineering => "Engineering",
        }
    }

    /// Default family fallback glyph key when multiple subjects share a family.
    pub const fn default_key(self) -> &'static str {
        match self {
            Self::Git => "terminal",
            Self::Discussion => "decision",
            Self::Code => "file",
            Self::Engineering => "configuration",
        }
    }
}

/// Recorded provenance for every catalog entry (Spec §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlyphProvenance {
    pub origin: &'static str,
    pub license: &'static str,
    pub original_artwork: bool,
    pub notes: &'static str,
}

impl GlyphProvenance {
    pub const fn original(notes: &'static str) -> Self {
        Self {
            origin: "GPUI Graph original vector artwork",
            license: "MIT (repository license; Hairline visual language by Lucas Marques, MIT)",
            original_artwork: true,
            notes,
        }
    }
}

/// Reason a lookup or resolution fell back to another glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FallbackReason {
    /// Subject was unrecognized in the active catalog.
    UnknownSubject,
    /// Unresolved comparison across competing or unlike options.
    UnresolvedComparison,
    /// Multiple equally relevant subjects in the same family fell back to their shared family.
    SharedFamily,
    /// Bound file had an unrecognized extension and fell back to neutral file.
    UnknownExtension,
    /// Record lacked authoritative subject metadata (untrusted titles are never matched).
    NoAuthoritativeSubject,
    /// Target glyph asset was missing or removed from the catalog.
    AssetUnavailable,
    /// Target glyph asset was malformed and rejected locally.
    AssetMalformed,
}

impl FallbackReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::UnknownSubject => "unrecognized subject",
            Self::UnresolvedComparison => "unresolved comparison",
            Self::SharedFamily => "shared family fallback",
            Self::UnknownExtension => "unknown bound file extension",
            Self::NoAuthoritativeSubject => "no authoritative subject",
            Self::AssetUnavailable => "asset unavailable",
            Self::AssetMalformed => "asset malformed",
        }
    }
}

/// Availability state of a catalog entry's local vector asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetHealth {
    Available,
    Missing,
    Malformed,
}

/// One versioned entry in a [`GlyphCatalog`].
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphEntry {
    key: &'static str,
    family: GlyphFamily,
    accessible_name: &'static str,
    aliases: &'static [&'static str],
    file_extensions: &'static [&'static str],
    fallback_key: &'static str,
    provenance: GlyphProvenance,
    full: GlyphDrawing,
    compact: GlyphDrawing,
    health: AssetHealth,
}

impl GlyphEntry {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        key: &'static str,
        family: GlyphFamily,
        accessible_name: &'static str,
        fallback_key: &'static str,
        provenance: GlyphProvenance,
        full: GlyphDrawing,
        compact: GlyphDrawing,
    ) -> Self {
        Self {
            key,
            family,
            accessible_name,
            aliases: &[],
            file_extensions: &[],
            fallback_key,
            provenance,
            full,
            compact,
            health: AssetHealth::Available,
        }
    }

    pub const fn with_aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    pub const fn with_extensions(mut self, extensions: &'static [&'static str]) -> Self {
        self.file_extensions = extensions;
        self
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn family(&self) -> GlyphFamily {
        self.family
    }

    pub const fn accessible_name(&self) -> &'static str {
        self.accessible_name
    }

    pub const fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }

    pub const fn file_extensions(&self) -> &'static [&'static str] {
        self.file_extensions
    }

    pub const fn fallback_key(&self) -> &'static str {
        self.fallback_key
    }

    pub const fn provenance(&self) -> &GlyphProvenance {
        &self.provenance
    }

    pub const fn health(&self) -> AssetHealth {
        self.health
    }

    pub fn drawing(&self, variant: GlyphVariant) -> &GlyphDrawing {
        match variant {
            GlyphVariant::Full => &self.full,
            GlyphVariant::Compact => &self.compact,
        }
    }
}

/// Normalize a trusted subject token or alias (trim, ASCII lowercase, unify `_`/`-`/spaces).
pub(crate) fn normalize_token(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Versioned local catalog of glyphs, aliases, extensions, and fallback rules.
#[derive(Debug, Clone)]
pub struct GlyphCatalog {
    version: &'static str,
    default_fallback: &'static str,
    entries: Vec<GlyphEntry>,
    by_key: BTreeMap<&'static str, usize>,
    by_alias: BTreeMap<String, usize>,
    by_extension: BTreeMap<String, usize>,
}

impl GlyphCatalog {
    /// Construct a catalog from an explicit version, ultimate fallback key, and entry list.
    pub fn from_entries(
        version: &'static str,
        default_fallback: &'static str,
        entries: Vec<GlyphEntry>,
    ) -> Self {
        let mut by_key = BTreeMap::new();
        let mut by_alias = BTreeMap::new();
        let mut by_extension = BTreeMap::new();

        for (idx, entry) in entries.iter().enumerate() {
            by_key.insert(entry.key, idx);
            by_alias.insert(normalize_token(entry.key), idx);
            for &alias in entry.aliases {
                by_alias.insert(normalize_token(alias), idx);
            }
            for &ext in entry.file_extensions {
                by_extension.insert(ext.trim().trim_start_matches('.').to_ascii_lowercase(), idx);
            }
        }

        Self {
            version,
            default_fallback,
            entries,
            by_key,
            by_alias,
            by_extension,
        }
    }

    pub const fn version(&self) -> &'static str {
        self.version
    }

    pub const fn default_fallback(&self) -> &'static str {
        self.default_fallback
    }

    pub fn entries(&self) -> &[GlyphEntry] {
        &self.entries
    }

    pub fn get(&self, key: &str) -> Option<&GlyphEntry> {
        self.by_key.get(key).map(|&idx| &self.entries[idx])
    }

    /// Look up a catalog entry by exact normalized key or trusted alias.
    pub fn lookup_subject(&self, raw: &str) -> Option<&GlyphEntry> {
        let norm = normalize_token(raw);
        if norm.is_empty() {
            return None;
        }
        self.by_alias.get(&norm).map(|&idx| &self.entries[idx])
    }

    /// Look up a catalog entry by lowercase file extension (without leading dot).
    pub fn lookup_extension(&self, ext: &str) -> Option<&GlyphEntry> {
        let norm = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        self.by_extension.get(&norm).map(|&idx| &self.entries[idx])
    }

    /// Return a copy of this catalog with the named glyph asset marked removed/unavailable.
    pub fn without_asset(&self, key: &str) -> Self {
        let mut next = self.clone();
        if let Some(&idx) = next.by_key.get(key) {
            next.entries[idx].health = AssetHealth::Missing;
        }
        next
    }

    /// Return a copy of this catalog with the named glyph asset marked malformed.
    pub fn with_malformed_asset(&self, key: &str) -> Self {
        let mut next = self.clone();
        if let Some(&idx) = next.by_key.get(key) {
            next.entries[idx].health = AssetHealth::Malformed;
        }
        next
    }

    /// Walk the fallback chain until an available, healthy entry is found.
    pub fn resolve_healthy_entry(
        &self,
        requested_key: &str,
    ) -> (Option<&GlyphEntry>, Option<FallbackReason>) {
        let Some(start) = self.get(requested_key) else {
            return (
                self.find_healthy_from(self.default_fallback),
                Some(FallbackReason::AssetUnavailable),
            );
        };
        let initial_reason = match start.health {
            AssetHealth::Available => return (Some(start), None),
            AssetHealth::Missing => FallbackReason::AssetUnavailable,
            AssetHealth::Malformed => FallbackReason::AssetMalformed,
        };
        let healthy = self
            .find_healthy_from(start.fallback_key)
            .or_else(|| self.find_healthy_from(start.family.default_key()))
            .or_else(|| self.find_healthy_from(self.default_fallback));
        (healthy, Some(initial_reason))
    }

    fn find_healthy_from(&self, start_key: &str) -> Option<&GlyphEntry> {
        let mut visited = BTreeSet::new();
        let mut current = start_key;
        while visited.insert(current) {
            let entry = self.get(current)?;
            if entry.health == AssetHealth::Available {
                return Some(entry);
            }
            current = entry.fallback_key;
        }
        None
    }

    /// Retrieve a valid drawing for `key`, walking fallback keys locally if the asset is missing
    /// or malformed. Guarantees the returned drawing always has the shared [`geometry::VIEW_BOX`].
    pub fn drawing_or_fallback(
        &self,
        key: &str,
        variant: GlyphVariant,
    ) -> (&'static str, GlyphDrawing, Option<FallbackReason>) {
        let (entry, fallback) = self.resolve_healthy_entry(key);
        match entry {
            Some(entry) => (entry.key, entry.drawing(variant).clone(), fallback),
            None => (
                self.default_fallback,
                geometry::emergency_fallback_drawing(variant),
                Some(fallback.unwrap_or(FallbackReason::AssetUnavailable)),
            ),
        }
    }
}

/// Build the initial 28-key local catalog defined in Spec §6 and `fixtures/acceptance.json`.
pub fn default_catalog() -> GlyphCatalog {
    use GlyphFamily as F;
    use GlyphVariant as V;

    let entry = |key: &'static str,
                 family: F,
                 accessible_name: &'static str,
                 fallback_key: &'static str,
                 notes: &'static str,
                 build_fn: fn(V) -> GlyphDrawing| {
        GlyphEntry::new(
            key,
            family,
            accessible_name,
            fallback_key,
            GlyphProvenance::original(notes),
            build_fn(V::Full),
            build_fn(V::Compact),
        )
    };

    let entries = vec![
        // --- Git (5) ---
        entry(
            "terminal",
            F::Git,
            "Commit",
            "decision",
            "Level upright terminal with prompt and cursor; zero shear.",
            geometry::terminal,
        )
        .with_aliases(&["commit", "shell", "cli"]),
        entry(
            "merge",
            F::Git,
            "Merge commit",
            "terminal",
            "Two paths converging cleanly into one junction.",
            geometry::merge,
        ),
        entry(
            "branch",
            F::Git,
            "Branch",
            "terminal",
            "One path splitting into two branches.",
            geometry::branch,
        ),
        entry(
            "tag",
            F::Git,
            "Tag",
            "terminal",
            "Horizontal upright punched tag label.",
            geometry::tag,
        ),
        entry(
            "revert",
            F::Git,
            "Reverted commit",
            "terminal",
            "Verified reversal returning path.",
            geometry::revert,
        )
        .with_aliases(&["reversal"]),
        // --- Discussion (6) ---
        entry(
            "issue",
            F::Discussion,
            "Issue",
            "decision",
            "Monochrome upright problem marker.",
            geometry::issue,
        )
        .with_aliases(&["bug", "problem"]),
        entry(
            "proposal",
            F::Discussion,
            "Proposal",
            "decision",
            "Paired upright sheets representing a pull request or proposal.",
            geometry::proposal,
        )
        .with_aliases(&["pull request", "pr"]),
        entry(
            "comment",
            F::Discussion,
            "Comment",
            "decision",
            "Upright speech bubble.",
            geometry::comment,
        ),
        entry(
            "review",
            F::Discussion,
            "Review",
            "decision",
            "Annotated page with margin review rule.",
            geometry::review,
        ),
        entry(
            "decision",
            F::Discussion,
            "Decision",
            "decision",
            "Open list of choices without a checkmark.",
            geometry::decision,
        )
        .with_aliases(&["outcome", "choice"]),
        entry(
            "reference",
            F::Discussion,
            "Linked reference",
            "decision",
            "Linked passage with margin rule and link capsule.",
            geometry::reference,
        )
        .with_aliases(&["passage", "source reference"]),
        // --- Code (8) ---
        entry(
            "file",
            F::Code,
            "File",
            "decision",
            "Neutral folded-corner upright page.",
            geometry::file,
        ),
        entry(
            "python",
            F::Code,
            "Python file",
            "file",
            "Folded-corner page with geometric py monogram.",
            geometry::python,
        )
        .with_aliases(&["py", "python3"])
        .with_extensions(&["py", "pyi"]),
        entry(
            "rust",
            F::Code,
            "Rust file",
            "file",
            "Folded-corner page with geometric rs monogram.",
            geometry::rust,
        )
        .with_aliases(&["rs", "rustlang"])
        .with_extensions(&["rs"]),
        entry(
            "folder",
            F::Code,
            "Folder",
            "file",
            "Upright folder with tab.",
            geometry::folder,
        )
        .with_aliases(&["directory", "dir"]),
        entry(
            "diff",
            F::Code,
            "Diff",
            "file",
            "Split addition/deletion pane legible in monochrome.",
            geometry::diff,
        )
        .with_aliases(&["patch", "highlights"])
        .with_extensions(&["diff", "patch"]),
        entry(
            "selection",
            F::Code,
            "Editor selection",
            "file",
            "Level window highlighting a single selected row.",
            geometry::selection,
        )
        .with_aliases(&["editor selection"]),
        entry(
            "clipboard",
            F::Code,
            "Clipboard",
            "file",
            "Upright clipboard with centered top clip.",
            geometry::clipboard,
        )
        .with_aliases(&["paste"]),
        entry(
            "command",
            F::Code,
            "Command",
            "file",
            "Upright looped-square command symbol distinct from terminal.",
            geometry::command,
        )
        .with_aliases(&["action", "keybinding"]),
        // --- Engineering (9) ---
        entry(
            "test",
            F::Engineering,
            "Test",
            "build",
            "Repeatable upright test flask mark.",
            geometry::test_glyph,
        )
        .with_aliases(&["tests", "testing"]),
        entry(
            "build",
            F::Engineering,
            "Build",
            "configuration",
            "Interlocking upright assembly blocks.",
            geometry::build,
        )
        .with_aliases(&["assembly", "compile"]),
        entry(
            "dependency",
            F::Engineering,
            "Dependency",
            "configuration",
            "Connected upright package blocks.",
            geometry::dependency,
        )
        .with_aliases(&["dependencies", "package", "crate"]),
        entry(
            "configuration",
            F::Engineering,
            "Configuration",
            "decision",
            "Three horizontal adjustment tracks with staggered knobs.",
            geometry::configuration,
        )
        .with_aliases(&["config", "settings", "yaml"])
        .with_extensions(&["yaml", "yml", "toml", "json", "ini", "cfg", "conf"]),
        entry(
            "deployment",
            F::Engineering,
            "Deployment",
            "configuration",
            "Stacked deployment tiers with upward arrow.",
            geometry::deployment,
        )
        .with_aliases(&["deploy", "release"]),
        entry(
            "kubernetes",
            F::Engineering,
            "Kubernetes cluster",
            "deployment",
            "Original abstract hexagonal cluster geometry with central hub; no third-party logo.",
            geometry::kubernetes,
        )
        .with_aliases(&["k8s", "kube"]),
        entry(
            "storage",
            F::Engineering,
            "Storage",
            "configuration",
            "Upright cylindrical disk stack.",
            geometry::storage,
        )
        .with_aliases(&["disk", "database", "volume"]),
        entry(
            "concurrency",
            F::Engineering,
            "Concurrency",
            "configuration",
            "Parallel horizontal execution tracks with sync marker.",
            geometry::concurrency,
        )
        .with_aliases(&["parallel", "threads", "async"]),
        entry(
            "agent",
            F::Engineering,
            "Agent",
            "configuration",
            "Upright rounded agent motif matching GPUI Graph's native cards.",
            geometry::agent,
        )
        .with_aliases(&["bot", "assistant"]),
    ];

    GlyphCatalog::from_entries(CATALOG_VERSION, "decision", entries)
}
