//! Semantic Git & software illustration catalog, single-source vector geometry,
//! deterministic [`IconResolver`], and generated review sheet (Spec §6 & §9).

pub mod catalog;
pub mod geometry;
pub mod resolver;
pub mod sheet;

pub use catalog::{
    AssetHealth, CATALOG_VERSION, FallbackReason, GlyphCatalog, GlyphEntry, GlyphFamily,
    GlyphProvenance, default_catalog,
};
pub use geometry::{
    DrawingBounds, FillRole, GlyphDrawing, GlyphVariant, OPTICAL_INSET, PathCommand, StrokeRole,
    SvgPalette, VIEW_BOX, VectorShape, emergency_fallback_drawing,
};
pub use resolver::{
    CatalogIconResolver, IconKind, IconLens, IconRequest, IconResolver, ResolvedIcon,
    SubjectBinding, commit, default_resolver, evidence, is_verified_reversal, resolve_commit,
    resolve_evidence,
};
pub use sheet::render_review_sheet_svg;
