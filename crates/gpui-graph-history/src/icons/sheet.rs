//! Generated SVG review sheet displaying every glyph in the catalog across both
//! Light and Dark themes at Node (40 px) and List (16 px) sizes, plus fallback specimen.

use std::fmt::Write as _;

use super::catalog::{GlyphCatalog, GlyphFamily};
use super::geometry::{GlyphDrawing, GlyphVariant, SvgPalette, VIEW_BOX};

/// Render a complete self-contained SVG review sheet for `catalog`.
///
/// Consumes the exact same [`GlyphDrawing`] path geometry used by the native GPUI app.
pub fn render_review_sheet_svg(catalog: &GlyphCatalog) -> String {
    let entries = catalog.entries();
    let row_h = 64.0_f32;
    let header_h = 104.0_f32;
    let family_h = 34.0_f32;
    let footer_h = 92.0_f32;
    let width = 980.0_f32;

    // Count family headers present
    let mut grouped: Vec<(GlyphFamily, Vec<&super::catalog::GlyphEntry>)> = Vec::new();
    for family in GlyphFamily::ALL {
        let members: Vec<_> = entries.iter().filter(|e| e.family() == family).collect();
        if !members.is_empty() {
            grouped.push((family, members));
        }
    }

    let body_h = grouped.len() as f32 * family_h + entries.len() as f32 * row_h;
    let total_h = header_h + body_h + footer_h;

    let light = SvgPalette::light();
    let dark = SvgPalette::dark();

    let mut svg = String::with_capacity(48 * 1024);
    let _ = write!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{total_h:.0}" viewBox="0 0 {width:.0} {total_h:.0}">"##
    );
    svg.push_str(
        r##"<style>
text { font-family: 'IBM Plex Sans', -apple-system, BlinkMacSystemFont, sans-serif; }
.title { font-size: 18px; font-weight: 600; fill: #181a1c; }
.sub { font-size: 12px; fill: #5c636a; }
.col { font-size: 11px; font-weight: 600; fill: #5c636a; letter-spacing: 0.02em; }
.col-dark { font-size: 11px; font-weight: 600; fill: #aeb5bd; letter-spacing: 0.02em; }
.fam { font-size: 12px; font-weight: 600; fill: #34393c; }
.key { font-size: 13px; font-weight: 600; fill: #181a1c; }
.meta { font-size: 11px; fill: #60666b; }
</style>"##,
    );

    // Page background + dark preview column panel
    let _ = write!(
        svg,
        r##"<rect x="0" y="0" width="{width:.0}" height="{total_h:.0}" fill="#fafafa"/>"##
    );
    let dark_x = 670.0_f32;
    let dark_w = width - dark_x - 20.0;
    let _ = write!(
        svg,
        r##"<rect x="{dark_x:.0}" y="{:.0}" width="{dark_w:.0}" height="{:.0}" rx="10" fill="#18191b" stroke="#2c2f34" stroke-width="1"/>"##,
        header_h - 32.0,
        body_h + 40.0
    );

    // Header
    let _ = write!(
        svg,
        r##"<text x="24" y="34" class="title">GPUI Graph · Git Illustration Review Sheet</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="24" y="54" class="sub">Catalog {} · {} original upright vectors · 48×48 optical viewBox · single-source path geometry</text>"##,
        escape_xml(catalog.version()),
        entries.len()
    );

    // Column headers
    let col_y = header_h - 12.0;
    let _ = write!(
        svg,
        r##"<text x="24" y="{col_y:.0}" class="col">KEY &amp; ACCESSIBLE NAME</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="315" y="{col_y:.0}" class="col">FALLBACK</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="424" y="{col_y:.0}" class="col">Light · Node 40 px</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="556" y="{col_y:.0}" class="col">Light · List 16 px</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="694" y="{col_y:.0}" class="col-dark">Dark · Node 40 px</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="826" y="{col_y:.0}" class="col-dark">Dark · List 16 px</text>"##
    );
    let _ = write!(
        svg,
        r##"<line x1="20" y1="{:.0}" x2="{:.0}" y2="{:.0}" stroke="#e2e5e8" stroke-width="1"/>"##,
        header_h,
        dark_x - 12.0,
        header_h
    );

    let mut y = header_h;
    for (family, members) in grouped {
        // Family banner
        let _ = write!(
            svg,
            r##"<text x="24" y="{:.1}" class="fam">{} ({})</text>"##,
            y + 22.0,
            family.label(),
            members.len()
        );
        let _ = write!(
            svg,
            r##"<line x1="24" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="#e7eaed" stroke-width="1"/>"##,
            y + family_h - 1.0,
            dark_x - 12.0,
            y + family_h - 1.0
        );
        y += family_h;

        for entry in members {
            let cy = y + row_h * 0.5;
            let _ = write!(
                svg,
                r##"<text x="24" y="{:.1}" class="key">{}</text>"##,
                cy - 4.0,
                escape_xml(entry.key())
            );
            let _ = write!(
                svg,
                r##"<text x="24" y="{:.1}" class="meta">{}</text>"##,
                cy + 14.0,
                escape_xml(entry.accessible_name())
            );
            let _ = write!(
                svg,
                r##"<text x="315" y="{:.1}" class="meta">→ {}</text>"##,
                cy + 4.0,
                escape_xml(entry.fallback_key())
            );

            // Light Node 40px inside 56x56 frame
            place_specimen(
                &mut svg,
                448.0,
                cy - 28.0,
                56.0,
                40.0,
                "#ffffff",
                "#e4e7ea",
                entry.drawing(GlyphVariant::Full),
                &light,
            );
            // Light List 16px inside 24x24 tinted tile (mirroring 18x18 compact tile)
            place_specimen(
                &mut svg,
                590.0,
                cy - 12.0,
                24.0,
                16.0,
                "#eef0f2",
                "#dfe3e7",
                entry.drawing(GlyphVariant::Compact),
                &light,
            );
            // Dark Node 40px inside 56x56 frame
            place_specimen(
                &mut svg,
                718.0,
                cy - 28.0,
                56.0,
                40.0,
                "#222428",
                "#32363c",
                entry.drawing(GlyphVariant::Full),
                &dark,
            );
            // Dark List 16px inside 24x24 tinted tile
            place_specimen(
                &mut svg,
                860.0,
                cy - 12.0,
                24.0,
                16.0,
                "#292c31",
                "#383d44",
                entry.drawing(GlyphVariant::Compact),
                &dark,
            );

            let _ = write!(
                svg,
                r##"<line x1="24" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="#eef0f2" stroke-width="1"/>"##,
                y + row_h,
                dark_x - 12.0,
                y + row_h
            );
            let _ = write!(
                svg,
                r##"<line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="#25282d" stroke-width="1"/>"##,
                dark_x + 12.0,
                y + row_h,
                width - 32.0,
                y + row_h
            );
            y += row_h;
        }
    }

    // Footer: Provenance + Fallback summary
    let fy = y + 28.0;
    let _ = write!(
        svg,
        r##"<text x="24" y="{fy:.1}" class="fam">Provenance &amp; Fallback Policy</text>"##
    );
    let _ = write!(
        svg,
        r##"<text x="24" y="{:.1}" class="meta">All 28 drawings are original upright local vectors (MIT; Hairline language by Lucas Marques, MIT; Lucide utility glyphs via GPUI Kit). Kubernetes uses original abstract cluster geometry.</text>"##,
        fy + 18.0
    );
    let _ = write!(
        svg,
        r##"<text x="24" y="{:.1}" class="meta">Missing or malformed assets walk entry.fallback_key → family default → decision locally inside identical 48×48 bounds without moving node ports or making network calls.</text>"##,
        fy + 35.0
    );

    svg.push_str("</svg>");
    svg
}

#[allow(clippy::too_many_arguments)]
fn place_specimen(
    out: &mut String,
    box_x: f32,
    box_y: f32,
    box_size: f32,
    glyph_size: f32,
    bg: &str,
    border: &str,
    drawing: &GlyphDrawing,
    palette: &SvgPalette,
) {
    let radius = (box_size * 0.18).min(10.0);
    let _ = write!(
        out,
        r##"<rect x="{box_x:.1}" y="{box_y:.1}" width="{box_size:.1}" height="{box_size:.1}" rx="{radius:.1}" fill="{bg}" stroke="{border}" stroke-width="1"/>"##
    );
    let inset = (box_size - glyph_size) * 0.5;
    let scale = glyph_size / VIEW_BOX;
    let _ = write!(
        out,
        r##"<g transform="translate({:.2} {:.2}) scale({:.4})">"##,
        box_x + inset,
        box_y + inset,
        scale
    );
    drawing.write_svg_group(out, palette);
    out.push_str("</g>");
}

fn escape_xml(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
