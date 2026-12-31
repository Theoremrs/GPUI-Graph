use std::collections::{BTreeMap, BTreeSet};

use gpui_graph_history::icons::{
    self, CatalogIconResolver, FallbackReason, GlyphCatalog, GlyphEntry, GlyphFamily,
    GlyphProvenance, GlyphVariant, IconKind, IconLens, IconRequest, IconResolver, PathCommand,
    SubjectBinding, SvgPalette,
};
use gpui_graph_history::model::{Commit, Evidence, Link, Snapshot};

const ACCEPTANCE_JSON: &str = include_str!("../fixtures/acceptance.json");
const ZED_JSON: &str = include_str!("../fixtures/zed.json");

#[test]
fn catalog_matches_all_28_acceptance_glyph_keys_and_families() {
    let acceptance: serde_json::Value =
        serde_json::from_str(ACCEPTANCE_JSON).expect("acceptance.json parses");
    let expected = acceptance["glyph_keys"]
        .as_object()
        .expect("glyph_keys object");

    let catalog = icons::default_catalog();
    assert_eq!(catalog.entries().len(), 28, "initial catalog has 28 glyphs");
    assert!(!catalog.version().is_empty());

    let mut seen = BTreeSet::new();
    for (family_name, keys) in expected {
        let family = match family_name.as_str() {
            "git" => GlyphFamily::Git,
            "discussion" => GlyphFamily::Discussion,
            "code" => GlyphFamily::Code,
            "engineering" => GlyphFamily::Engineering,
            other => panic!("unexpected family {other}"),
        };
        for key in keys.as_array().expect("family key array") {
            let key = key.as_str().expect("key string");
            assert!(seen.insert(key.to_string()), "duplicate key {key}");
            let entry = catalog
                .get(key)
                .unwrap_or_else(|| panic!("missing catalog entry for {key}"));
            assert_eq!(entry.key(), key);
            assert_eq!(entry.family(), family, "family mismatch for {key}");
            assert!(
                !entry.accessible_name().trim().is_empty(),
                "accessible name required for {key}"
            );
            assert!(
                !entry.provenance().origin.trim().is_empty(),
                "provenance origin required for {key}"
            );
            assert!(
                !entry.provenance().license.trim().is_empty(),
                "provenance license required for {key}"
            );
            assert!(
                catalog.get(entry.fallback_key()).is_some(),
                "fallback key {} for {key} must exist in catalog",
                entry.fallback_key()
            );
        }
    }
    assert_eq!(seen.len(), 28);
}

#[test]
fn all_22_acceptance_icon_vectors_resolve_deterministically() {
    let acceptance: serde_json::Value =
        serde_json::from_str(ACCEPTANCE_JSON).expect("acceptance.json parses");
    let vectors = acceptance["icons"].as_array().expect("icons array");
    assert_eq!(vectors.len(), 22, "expected 22 acceptance icon vectors");

    let resolver = icons::default_resolver();

    for (idx, case) in vectors.iter().enumerate() {
        let input = &case["input"];
        let expected_glyph = case["glyph"].as_str().expect("expected glyph");

        let lens = match input["lens"].as_str().expect("lens") {
            "commits" => IconLens::Commits,
            "decisions" => IconLens::Decisions,
            other => panic!("case {idx}: unexpected lens {other}"),
        };
        let kind = match input["kind"].as_str().expect("kind") {
            "commit" => IconKind::Commit,
            "ref" => IconKind::Ref,
            "decision" => IconKind::Decision,
            "review" => IconKind::Review,
            "reference" => IconKind::Reference,
            "issue" => IconKind::Issue,
            "proposal" => IconKind::Proposal,
            "comment" => IconKind::Comment,
            "outcome" => IconKind::Outcome,
            other => panic!("case {idx}: unexpected kind {other}"),
        };

        let mut req = IconRequest::new(lens, kind);
        if let Some(count) = input.get("parent_count").and_then(|v| v.as_u64()) {
            req = req.parent_count(count as usize);
        }
        if let Some(rev) = input.get("verified_reversal").and_then(|v| v.as_bool()) {
            req = req.verified_reversal(rev);
        }
        if let Some(ref_type) = input.get("ref_type").and_then(|v| v.as_str()) {
            req = req.ref_type(ref_type);
        }
        if let Some(subject) = input.get("subject").and_then(|v| v.as_str()) {
            req = req.subject(subject);
        }
        if let Some(selected) = input.get("selected").and_then(|v| v.as_str()) {
            req = req.selected(selected);
        }
        let rejected_owned: Vec<String> = input
            .get("rejected")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let rejected_refs: Vec<&str> = rejected_owned.iter().map(String::as_str).collect();
        if !rejected_refs.is_empty() {
            req = req.rejected(&rejected_refs);
        }
        let open_owned: Vec<String> = input
            .get("open_options")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let open_refs: Vec<&str> = open_owned.iter().map(String::as_str).collect();
        if !open_refs.is_empty() {
            req = req.open_options(&open_refs);
        }
        if let Some(binding_obj) = input.get("binding").and_then(|v| v.as_object()) {
            let mut binding = SubjectBinding::default();
            if let Some(path) = binding_obj.get("path").and_then(|v| v.as_str()) {
                binding.path = Some(path);
            }
            if let Some(auth) = binding_obj
                .get("authoritative_type")
                .and_then(|v| v.as_str())
            {
                binding.authoritative_type = Some(auth);
            }
            req = req.binding(binding);
        }
        if let Some(title) = input.get("title").and_then(|v| v.as_str()) {
            req = req.title(title);
        }
        if let Some(avail) = input.get("content_available").and_then(|v| v.as_bool()) {
            req = req.content_available(avail);
        }

        let resolved = resolver.resolve(&req);
        assert_eq!(
            resolved.key, expected_glyph,
            "case {idx} ({input}) resolved to {} ({}) instead of {expected_glyph}",
            resolved.key, resolved.reason
        );
        assert!(
            !resolved.accessible_name.is_empty(),
            "case {idx}: accessible_name must be populated"
        );
        assert!(
            !resolved.reason.is_empty(),
            "case {idx}: explanation reason must be populated"
        );

        // Verify fallback reasons on fallback vectors.
        if input.get("subject").and_then(|v| v.as_str()) == Some("unrecognized") {
            assert_eq!(
                resolved.fallback,
                Some(FallbackReason::UnknownSubject),
                "case {idx}: unrecognized subject must report FallbackReason::UnknownSubject"
            );
        }
        if input.get("open_options").is_some() {
            assert_eq!(
                resolved.fallback,
                Some(FallbackReason::UnresolvedComparison),
                "case {idx}: open_options must report FallbackReason::UnresolvedComparison"
            );
        }
        if input
            .get("binding")
            .and_then(|b| b.get("path"))
            .and_then(|p| p.as_str())
            == Some("fixture.unfamiliar")
        {
            assert_eq!(
                resolved.fallback,
                Some(FallbackReason::UnknownExtension),
                "case {idx}: unknown bound extension must report FallbackReason::UnknownExtension"
            );
        }
        if input.get("title").is_some()
            && input.get("binding").is_none()
            && input.get("selected").is_none()
            && input.get("subject").is_none()
            && lens == IconLens::Decisions
        {
            assert_eq!(
                resolved.fallback,
                Some(FallbackReason::NoAuthoritativeSubject),
                "case {idx}: title-only decision must report FallbackReason::NoAuthoritativeSubject"
            );
        }
    }
}

#[test]
fn authoritative_binding_overrides_generic_yaml_and_multi_subject_family_fallback_works() {
    let resolver = icons::default_resolver();

    // Generic YAML yields configuration.
    let yaml_only = resolver.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision)
            .binding(SubjectBinding::from_path("deploy/service.yml")),
    );
    assert_eq!(yaml_only.key, "configuration");
    assert_eq!(yaml_only.fallback, None);

    // Authoritative Kubernetes metadata overrides generic YAML extension.
    let k8s_yaml = resolver.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision).binding(
            SubjectBinding::from_path("deploy/service.yaml").with_authoritative_type("k8s"),
        ),
    );
    assert_eq!(k8s_yaml.key, "kubernetes");
    assert_eq!(k8s_yaml.fallback, None);

    // Bound directory yields folder.
    let dir = resolver.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision)
            .binding(SubjectBinding::from_path("crates/git_ui/")),
    );
    assert_eq!(dir.key, "folder");

    // Multiple equally relevant subjects in the same family fall back to shared family glyph.
    let same_family = resolver.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision).subjects(&["python", "rust"]),
    );
    assert_eq!(same_family.key, "file");
    assert_eq!(same_family.fallback, Some(FallbackReason::SharedFamily));

    // Multiple unlike subjects across families fall back to neutral decision.
    let unlike = resolver.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision)
            .subjects(&["rust", "kubernetes"]),
    );
    assert_eq!(unlike.key, "decision");
    assert_eq!(unlike.fallback, Some(FallbackReason::UnresolvedComparison));
}

#[test]
fn resolver_engine_is_catalog_driven_and_knows_nothing_about_kubernetes() {
    let base_drawing = icons::default_catalog()
        .get("decision")
        .expect("decision")
        .drawing(GlyphVariant::Full)
        .clone();
    let custom_entries = vec![
        GlyphEntry::new(
            "harbor",
            GlyphFamily::Engineering,
            "Harbor",
            "anchor",
            GlyphProvenance::original("Test catalog"),
            base_drawing.clone(),
            base_drawing.clone(),
        )
        .with_aliases(&["port"]),
        GlyphEntry::new(
            "anchor",
            GlyphFamily::Discussion,
            "Anchor",
            "anchor",
            GlyphProvenance::original("Test catalog"),
            base_drawing.clone(),
            base_drawing,
        ),
    ];
    let catalog = GlyphCatalog::from_entries("custom-v1", "anchor", custom_entries);
    let resolver = CatalogIconResolver::new(catalog);

    assert_eq!(resolver.catalog_version(), "custom-v1");

    // Resolves custom alias from catalog data.
    let hit = resolver
        .resolve(&IconRequest::new(IconLens::Decisions, IconKind::Decision).selected("port"));
    assert_eq!(hit.key, "harbor");
    assert_eq!(hit.fallback, None);

    // "k8s" / "kubernetes" means nothing to the engine when absent from the catalog!
    let k8s = resolver
        .resolve(&IconRequest::new(IconLens::Decisions, IconKind::Decision).selected("k8s"));
    assert_eq!(k8s.key, "anchor");
    assert_eq!(k8s.fallback, Some(FallbackReason::UnknownSubject));
}

#[test]
fn asset_removal_and_malformed_assets_fall_back_locally_with_constant_bounds() {
    // 1. Removing "python" falls back to "file" with AssetUnavailable.
    let without_python = icons::default_catalog().without_asset("python");
    let resolver = CatalogIconResolver::new(without_python.clone());
    let res = resolver.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision)
            .binding(SubjectBinding::from_path("importer.py")),
    );
    assert_eq!(res.key, "file");
    assert_eq!(res.fallback, Some(FallbackReason::AssetUnavailable));

    // Drawing lookup for removed key also falls back cleanly and keeps 48x48 viewBox.
    let (resolved_key, drawing, fallback) =
        without_python.drawing_or_fallback("python", GlyphVariant::Full);
    assert_eq!(resolved_key, "file");
    assert_eq!(fallback, Some(FallbackReason::AssetUnavailable));
    assert_eq!(drawing.view_box, icons::VIEW_BOX);
    assert!(!drawing.shapes.is_empty());

    // 2. Removing both "python" and "file" walks the chain to "decision".
    let without_both = without_python.without_asset("file");
    let resolver2 = CatalogIconResolver::new(without_both);
    let res2 = resolver2.resolve(
        &IconRequest::new(IconLens::Decisions, IconKind::Decision)
            .binding(SubjectBinding::from_path("importer.py")),
    );
    assert_eq!(res2.key, "decision");
    assert_eq!(res2.fallback, Some(FallbackReason::AssetUnavailable));

    // 3. Marking "kubernetes" as malformed falls back locally with AssetMalformed.
    let malformed = icons::default_catalog().with_malformed_asset("kubernetes");
    let resolver3 = CatalogIconResolver::new(malformed.clone());
    let res3 = resolver3
        .resolve(&IconRequest::new(IconLens::Decisions, IconKind::Decision).selected("k8s"));
    assert_eq!(res3.key, "deployment");
    assert_eq!(res3.fallback, Some(FallbackReason::AssetMalformed));
    let (key3, drawing3, fb3) = malformed.drawing_or_fallback("kubernetes", GlyphVariant::Compact);
    assert_eq!(key3, "deployment");
    assert_eq!(fb3, Some(FallbackReason::AssetMalformed));
    assert_eq!(drawing3.view_box, icons::VIEW_BOX);

    // 4. Even an unknown key never panics and returns a valid fallback drawing on the same viewBox.
    let (ukey, udrawing, ufb) =
        icons::default_catalog().drawing_or_fallback("nonexistent-key", GlyphVariant::Full);
    assert_eq!(ukey, "decision");
    assert_eq!(ufb, Some(FallbackReason::AssetUnavailable));
    assert_eq!(udrawing.view_box, icons::VIEW_BOX);
}

#[test]
fn geometry_is_upright_within_shared_viewbox_and_terminal_lines_are_strictly_level() {
    let catalog = icons::default_catalog();
    let mut full_fingerprints: BTreeMap<String, String> = BTreeMap::new();

    for entry in catalog.entries() {
        for variant in [GlyphVariant::Full, GlyphVariant::Compact] {
            let drawing = entry.drawing(variant);
            assert_eq!(
                drawing.view_box,
                icons::VIEW_BOX,
                "{} {variant:?} must use shared 48x48 viewBox",
                entry.key()
            );
            assert!(
                !drawing.shapes.is_empty(),
                "{} {variant:?} must not be empty",
                entry.key()
            );
            let bounds = drawing
                .bounds()
                .unwrap_or_else(|| panic!("{} {variant:?} has no points", entry.key()));
            assert!(
                bounds.min_x >= 3.0 && bounds.max_x <= 45.0,
                "{} {variant:?} x bounds {:?} exceed optical inset",
                entry.key(),
                bounds
            );
            assert!(
                bounds.min_y >= 3.0 && bounds.max_y <= 45.0,
                "{} {variant:?} y bounds {:?} exceed optical inset",
                entry.key(),
                bounds
            );
            let cx = (bounds.min_x + bounds.max_x) * 0.5;
            let cy = (bounds.min_y + bounds.max_y) * 0.5;
            assert!(
                (cx - 24.0).abs() <= 4.5 && (cy - 24.0).abs() <= 4.5,
                "{} {variant:?} optical center ({cx:.1}, {cy:.1}) drifted too far from (24, 24)",
                entry.key()
            );

            // Must emit valid SVG with shared viewBox.
            let svg = drawing.to_svg(&SvgPalette::light());
            assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
            assert!(svg.contains(r#"viewBox="0 0 48 48""#));
        }

        // Every one of the 28 full glyphs has a distinct silhouette.
        let fingerprint = entry
            .drawing(GlyphVariant::Full)
            .to_svg(&SvgPalette::light());
        if let Some(other) = full_fingerprints.insert(fingerprint, entry.key().to_string()) {
            panic!(
                "duplicate full geometry between `{}` and `{other}`",
                entry.key()
            );
        }
    }

    // Specific Test F requirement: terminal frame horizontal lines stay strictly level and sides vertical.
    let terminal = catalog.get("terminal").expect("terminal entry");
    for variant in [GlyphVariant::Full, GlyphVariant::Compact] {
        let drawing = terminal.drawing(variant);
        let mut horizontal_lines = 0usize;
        let mut vertical_lines = 0usize;
        for shape in &drawing.shapes {
            let mut cursor = None;
            for &cmd in &shape.commands {
                match cmd {
                    PathCommand::MoveTo(x, y) => cursor = Some((x, y)),
                    PathCommand::LineTo(x, y) => {
                        if let Some((px, py)) = cursor {
                            let dx = (x - px).abs();
                            let dy = (y - py).abs();
                            if dx > 5.0 && dy < 1.0 {
                                assert!(
                                    dy < 1e-4,
                                    "terminal {variant:?} horizontal segment is tilted: ({px},{py})->({x},{y})"
                                );
                                horizontal_lines += 1;
                            }
                            if dy > 5.0 && dx < 1.0 {
                                assert!(
                                    dx < 1e-4,
                                    "terminal {variant:?} vertical segment is tilted: ({px},{py})->({x},{y})"
                                );
                                vertical_lines += 1;
                            }
                        }
                        cursor = Some((x, y));
                    }
                    PathCommand::QuadTo { x, y, .. } | PathCommand::CubicTo { x, y, .. } => {
                        cursor = Some((x, y));
                    }
                    PathCommand::Close => {}
                }
            }
        }
        assert!(
            horizontal_lines >= 2 && vertical_lines >= 2,
            "terminal {variant:?} must have level horizontal and vertical frame lines (got h={horizontal_lines}, v={vertical_lines})"
        );
    }

    // Spec §6: "An undecided choice has no checkmark."
    // Verify `decision` contains no diagonal line segments in either variant.
    let decision = catalog.get("decision").expect("decision entry");
    for variant in [GlyphVariant::Full, GlyphVariant::Compact] {
        let drawing = decision.drawing(variant);
        for shape in &drawing.shapes {
            let mut cursor = None;
            for &cmd in &shape.commands {
                match cmd {
                    PathCommand::MoveTo(x, y) => cursor = Some((x, y)),
                    PathCommand::LineTo(x, y) => {
                        if let Some((px, py)) = cursor {
                            let dx = (x - px).abs();
                            let dy = (y - py).abs();
                            assert!(
                                dx < 1e-4 || dy < 1e-4,
                                "decision {variant:?} must not contain diagonal checkmark strokes: ({px},{py})->({x},{y})"
                            );
                        }
                        cursor = Some((x, y));
                    }
                    PathCommand::QuadTo { x, y, .. } | PathCommand::CubicTo { x, y, .. } => {
                        cursor = Some((x, y));
                    }
                    PathCommand::Close => {}
                }
            }
        }
    }
}

#[test]
fn alias_normalization_is_exact_and_resolution_is_deterministic() {
    let resolver = icons::default_resolver();
    let req = IconRequest::new(IconLens::Decisions, IconKind::Decision)
        .selected("  K8S ")
        .rejected(&["Rust", "Python"]);
    let first = resolver.resolve(&req);
    let second = resolver.resolve(&req);
    assert_eq!(first, second);
    assert_eq!(first.key, "kubernetes");
    assert_eq!(first.fallback, None);

    // Partial substring inside trusted field does NOT fuzzy-match an alias.
    let partial = resolver
        .resolve(&IconRequest::new(IconLens::Decisions, IconKind::Decision).selected("k8s-ish"));
    assert_eq!(partial.key, "decision");
    assert_eq!(partial.fallback, Some(FallbackReason::UnknownSubject));
}

#[test]
fn commit_and_evidence_contract_functions_match_team_signatures_and_zed_fixture() {
    let mut snapshot = Snapshot::default();
    let mut root = Commit::default();
    root.oid = "0000000000000000000000000000000000000001".into();
    root.git_subject = "Initial commit".into();

    let mut misleading_merge_title = Commit::default();
    misleading_merge_title.oid = "0000000000000000000000000000000000000002".into();
    misleading_merge_title.parents = vec![root.oid.clone()];
    misleading_merge_title.git_subject = "Merge handling for parser".into();

    let mut real_merge = Commit::default();
    real_merge.oid = "0000000000000000000000000000000000000003".into();
    real_merge.parents = vec![root.oid.clone(), misleading_merge_title.oid.clone()];
    real_merge.git_subject = "Combine branches".into();

    let mut unverified_revert = Commit::default();
    unverified_revert.oid = "0000000000000000000000000000000000000004".into();
    unverified_revert.parents = vec![real_merge.oid.clone()];
    unverified_revert.git_subject = "Revert something maybe".into();

    let mut verified_revert = Commit::default();
    verified_revert.oid = "dd6f327c999ba111e38f967ff10c2e8de9cafa1a".into();
    verified_revert.parents = vec![unverified_revert.oid.clone()];
    verified_revert.git_subject = "Revert highlights (#48416)".into();

    let mut ev_revert = Evidence::default();
    ev_revert.id = "pr:48416".into();
    ev_revert.kind = "proposal".into();
    ev_revert.subject = "diff".into();
    ev_revert.commit = Some(verified_revert.oid.clone());

    let mut link_revert = Link::default();
    link_revert.source_id = "pr:48416".into();
    link_revert.target_id = "pr:48321".into();
    link_revert.relation = "reverts".into();

    snapshot.commits = vec![
        root.clone(),
        misleading_merge_title.clone(),
        real_merge.clone(),
        unverified_revert.clone(),
        verified_revert.clone(),
    ];
    snapshot.evidence = vec![ev_revert];
    snapshot.links = vec![link_revert];

    assert_eq!(icons::commit(&snapshot, &root), "terminal");
    assert_eq!(
        icons::commit(&snapshot, &misleading_merge_title),
        "terminal"
    );
    assert_eq!(icons::commit(&snapshot, &real_merge), "merge");
    assert_eq!(icons::commit(&snapshot, &unverified_revert), "terminal");
    assert_eq!(icons::commit(&snapshot, &verified_revert), "revert");

    // Check every evidence record in fixtures/zed.json resolves cleanly.
    let zed: serde_json::Value = serde_json::from_str(ZED_JSON).expect("zed.json parses");
    let mut checked = 0usize;
    for case in zed["cases"].as_array().expect("cases") {
        for raw in case["evidence"].as_array().expect("evidence") {
            let mut ev = Evidence::default();
            ev.id = raw["id"].as_str().unwrap_or_default().into();
            ev.kind = raw["kind"].as_str().unwrap_or_default().into();
            ev.subject = raw["subject"].as_str().unwrap_or_default().into();
            ev.status = raw["status"].as_str().unwrap_or_default().into();
            ev.label = raw["label"].as_str().unwrap_or_default().into();
            let resolved_key = icons::evidence(&ev);
            assert_eq!(
                resolved_key, ev.subject,
                "zed evidence {} should resolve to its curated subject",
                ev.id
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 17, "checked all 17 zed fixture evidence records");
}

#[test]
fn review_sheet_svg_includes_all_28_glyphs_both_themes_and_sizes() {
    let svg = icons::render_review_sheet_svg(&icons::default_catalog());
    assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
    assert!(svg.contains("Light"));
    assert!(svg.contains("Dark"));
    assert!(svg.contains("40 px") || svg.contains("Node"));
    assert!(svg.contains("16 px") || svg.contains("List"));
    for entry in icons::default_catalog().entries() {
        assert!(
            svg.contains(entry.key()),
            "review sheet SVG missing glyph key {}",
            entry.key()
        );
    }
}

#[test]
fn annotated_tag_and_tag_ref_variants_resolve_to_tag() {
    let resolver = icons::default_resolver();
    for tag_kind in [
        "tag",
        "annotated_tag",
        "annotated-tag",
        "AnnotatedTag",
        "lightweight_tag",
        "refs/tags/v1.0.0",
    ] {
        let resolved = resolver
            .resolve(&IconRequest::new(IconLens::Commits, IconKind::Ref).ref_type(tag_kind));
        assert_eq!(
            resolved.key, "tag",
            "ref_type `{tag_kind}` should resolve to `tag` (got `{}`: {})",
            resolved.key, resolved.reason
        );
        assert_eq!(resolved.fallback, None);
    }

    for branch_kind in ["branch", "remote_branch", "head", "refs/heads/main"] {
        let resolved = resolver
            .resolve(&IconRequest::new(IconLens::Commits, IconKind::Ref).ref_type(branch_kind));
        assert_eq!(
            resolved.key, "branch",
            "ref_type `{branch_kind}` should resolve to `branch`"
        );
    }
}

#[test]
fn resolve_evidence_handles_hyphenated_and_provenance_link_only_references() {
    for status in ["link_only", "link-only", "LINK-ONLY", "link only"] {
        let mut ev = Evidence::default();
        ev.id = "reference:99".into();
        ev.kind = "reference".into();
        ev.status = status.into();
        ev.label = "Delta link".into();
        let resolved = icons::resolve_evidence(&ev);
        assert_eq!(resolved.key, "reference");
        assert_eq!(
            resolved.fallback, None,
            "status `{status}` must not report a fallback (got {:?}: {})",
            resolved.fallback, resolved.reason
        );
    }

    // Provenance `content_available = false` also signals link-only reference cleanly.
    let mut ev_prov = Evidence::default();
    ev_prov.id = "reference:100".into();
    ev_prov.kind = "reference".into();
    ev_prov.label = "External passage".into();
    ev_prov.provenance.content_available = false;
    let resolved_prov = icons::resolve_evidence(&ev_prov);
    assert_eq!(resolved_prov.key, "reference");
    assert_eq!(resolved_prov.fallback, None);
}

#[test]
fn is_verified_reversal_delegates_to_model_authority() {
    let rev_oid = "0000000000000000000000000000000000000777";
    let mut rev_commit = Commit::default();
    rev_commit.oid = rev_oid.into();
    rev_commit.parents = vec!["0000000000000000000000000000000000000776".into()];
    rev_commit.git_subject = "Revert foo".into();

    // Case 1: Evidence bound only via `landed_as` link (not `evidence.commit`) must agree with model.
    let mut ev_landed_only = Evidence::default();
    ev_landed_only.id = "pr:777".into();
    ev_landed_only.kind = "proposal".into();
    ev_landed_only.commit = None;

    let mut link_landed = Link::default();
    link_landed.source_id = "pr:777".into();
    link_landed.target_id = format!("commit:{rev_oid}");
    link_landed.relation = "landed_as".into();

    let mut link_reverts = Link::default();
    link_reverts.source_id = "pr:777".into();
    link_reverts.target_id = "pr:776".into();
    link_reverts.relation = "reverts".into();

    let mut snap_landed = Snapshot::default();
    snap_landed.id = "rev:landed-only".into();
    snap_landed.commits = vec![rev_commit.clone()];
    snap_landed.evidence = vec![ev_landed_only];
    snap_landed.links = vec![link_landed, link_reverts];
    snap_landed.rebuild_index();

    assert_eq!(
        icons::is_verified_reversal(&snap_landed, &rev_commit),
        snap_landed.is_verified_revert(rev_oid),
        "icons::is_verified_reversal must match Snapshot::is_verified_revert"
    );

    // Case 2: Direct `evidence.commit` + `reverts` link must agree with model.
    let mut ev_direct = Evidence::default();
    ev_direct.id = "pr:778".into();
    ev_direct.kind = "proposal".into();
    ev_direct.commit = Some(rev_oid.into());

    let mut link_direct_revert = Link::default();
    link_direct_revert.source_id = "pr:778".into();
    link_direct_revert.target_id = "pr:776".into();
    link_direct_revert.relation = "reverts".into();

    let mut snap_direct = Snapshot::default();
    snap_direct.id = "rev:direct".into();
    snap_direct.commits = vec![rev_commit.clone()];
    snap_direct.evidence = vec![ev_direct];
    snap_direct.links = vec![link_direct_revert];
    snap_direct.rebuild_index();

    assert!(snap_direct.is_verified_revert(rev_oid));
    assert_eq!(
        icons::is_verified_reversal(&snap_direct, &rev_commit),
        snap_direct.is_verified_revert(rev_oid)
    );
    assert_eq!(icons::commit(&snap_direct, &rev_commit), "revert");
}
