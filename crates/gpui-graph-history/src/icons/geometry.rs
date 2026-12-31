//! Single-source upright vector geometry for the 28-glyph Git & software catalog.
//!
//! All glyphs share a `48 × 48` logical viewBox with optical center `(24, 24)` and shared
//! inset `[6, 42]`. Both the GPUI renderer (`src/git_art.rs`) and the generated SVG review
//! sheet consume these exact [`GlyphDrawing`] shapes so there is never drift between the app
//! and review artifacts.

use std::fmt::Write as _;

/// Shared square viewBox extent for every glyph in the catalog.
pub const VIEW_BOX: f32 = 48.0;
/// Shared optical inset from each edge of [`VIEW_BOX`].
pub const OPTICAL_INSET: f32 = 6.0;

const FULL_PRIMARY: f32 = 1.9;
const FULL_DETAIL: f32 = 1.35;
const COMPACT_PRIMARY: f32 = 2.85;
const COMPACT_DETAIL: f32 = 2.1;

/// Detail variant of a glyph drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlyphVariant {
    /// Rich Hairline-weight silhouette for canvas nodes (36–72 logical units).
    Full,
    /// Simplified bold-stroke silhouette for list rows and search results (12–20 logical units).
    Compact,
}

impl GlyphVariant {
    /// Choose the appropriate silhouette variant for a rendered logical size.
    pub const fn for_size(size: f32) -> Self {
        if size <= 24.0 {
            Self::Compact
        } else {
            Self::Full
        }
    }
}

/// Pure vector path operation inside the `48 × 48` glyph coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathCommand {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo {
        cx: f32,
        cy: f32,
        x: f32,
        y: f32,
    },
    CubicTo {
        c1x: f32,
        c1y: f32,
        c2x: f32,
        c2y: f32,
        x: f32,
        y: f32,
    },
    Close,
}

/// Semantic stroke role resolved against the active appearance/color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StrokeRole {
    /// Main silhouette linework.
    Primary,
    /// Subordinate interior detail linework.
    Secondary,
    /// Highlighted stroke (e.g. selection bar or focus accent).
    Accent,
}

/// Semantic fill role resolved against the active appearance/color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FillRole {
    None,
    /// Quiet surface tint inside closed frames/pages (~9–12% opacity).
    SurfaceTint,
    /// Solid ink fill for dots, eyes, and focal nodes.
    Solid,
    /// Subtle highlight fill for selected rows/bands (~18–22% opacity).
    AccentTint,
}

/// One stroked and/or filled vector path in a [`GlyphDrawing`].
#[derive(Debug, Clone, PartialEq)]
pub struct VectorShape {
    pub commands: Vec<PathCommand>,
    pub stroke: Option<(StrokeRole, f32)>,
    pub fill: FillRole,
    pub dashed: bool,
}

/// Axis-aligned bounding box of a [`GlyphDrawing`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawingBounds {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

/// Complete vector drawing on a square [`VIEW_BOX`].
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphDrawing {
    pub view_box: f32,
    pub shapes: Vec<VectorShape>,
}

/// Concrete SVG color strings for rendering a [`GlyphDrawing`] into standalone SVG markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvgPalette {
    pub primary: String,
    pub secondary: String,
    pub accent: String,
    pub surface_tint: String,
    pub surface_tint_opacity: &'static str,
    pub accent_tint: String,
    pub accent_tint_opacity: &'static str,
}

impl SvgPalette {
    /// Light theme monochrome graphite palette matching GPUI Graph's light surface.
    pub fn light() -> Self {
        Self {
            primary: "#34393c".into(),
            secondary: "#60666b".into(),
            accent: "#2563eb".into(),
            surface_tint: "#34393c".into(),
            surface_tint_opacity: "0.06",
            accent_tint: "#2563eb".into(),
            accent_tint_opacity: "0.18",
        }
    }

    /// Dark theme monochrome palette matching GPUI Graph's dark surface.
    pub fn dark() -> Self {
        Self {
            primary: "#e2e6e9".into(),
            secondary: "#9ca3ab".into(),
            accent: "#60a5fa".into(),
            surface_tint: "#e2e6e9".into(),
            surface_tint_opacity: "0.09",
            accent_tint: "#60a5fa".into(),
            accent_tint_opacity: "0.24",
        }
    }

    /// Single-ink palette derived from one hex color (for dynamic GPUI `Hsla` tinting).
    pub fn monochrome(hex: impl Into<String>, dark: bool) -> Self {
        let hex = hex.into();
        Self {
            primary: hex.clone(),
            secondary: hex.clone(),
            accent: hex.clone(),
            surface_tint: hex.clone(),
            surface_tint_opacity: if dark { "0.10" } else { "0.07" },
            accent_tint: hex,
            accent_tint_opacity: if dark { "0.22" } else { "0.16" },
        }
    }
}

impl GlyphDrawing {
    pub fn new(shapes: Vec<VectorShape>) -> Self {
        Self {
            view_box: VIEW_BOX,
            shapes,
        }
    }

    /// Compute tight bounding box across all control and endpoint coordinates.
    pub fn bounds(&self) -> Option<DrawingBounds> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any = false;

        let mut push = |x: f32, y: f32| {
            any = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        };

        for shape in &self.shapes {
            for &cmd in &shape.commands {
                match cmd {
                    PathCommand::MoveTo(x, y) | PathCommand::LineTo(x, y) => push(x, y),
                    PathCommand::QuadTo { cx, cy, x, y } => {
                        push(cx, cy);
                        push(x, y);
                    }
                    PathCommand::CubicTo {
                        c1x,
                        c1y,
                        c2x,
                        c2y,
                        x,
                        y,
                    } => {
                        push(c1x, c1y);
                        push(c2x, c2y);
                        push(x, y);
                    }
                    PathCommand::Close => {}
                }
            }
        }

        any.then_some(DrawingBounds {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    /// Render the inner `<g>...</g>` SVG fragment without an outer `<svg>` wrapper.
    pub fn write_svg_group(&self, out: &mut String, palette: &SvgPalette) {
        out.push_str(r#"<g stroke-linecap="round" stroke-linejoin="round">"#);
        for shape in &self.shapes {
            out.push_str(r#"<path d=""#);
            for (idx, &cmd) in shape.commands.iter().enumerate() {
                if idx > 0 {
                    out.push(' ');
                }
                match cmd {
                    PathCommand::MoveTo(x, y) => {
                        let _ = write!(out, "M{x:.2} {y:.2}");
                    }
                    PathCommand::LineTo(x, y) => {
                        let _ = write!(out, "L{x:.2} {y:.2}");
                    }
                    PathCommand::QuadTo { cx, cy, x, y } => {
                        let _ = write!(out, "Q{cx:.2} {cy:.2} {x:.2} {y:.2}");
                    }
                    PathCommand::CubicTo {
                        c1x,
                        c1y,
                        c2x,
                        c2y,
                        x,
                        y,
                    } => {
                        let _ = write!(out, "C{c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {x:.2} {y:.2}");
                    }
                    PathCommand::Close => out.push('Z'),
                }
            }
            out.push('"');

            match shape.fill {
                FillRole::None => out.push_str(r#" fill="none""#),
                FillRole::SurfaceTint => {
                    let _ = write!(
                        out,
                        r#" fill="{}" fill-opacity="{}""#,
                        palette.surface_tint, palette.surface_tint_opacity
                    );
                }
                FillRole::Solid => {
                    let _ = write!(out, r#" fill="{}""#, palette.primary);
                }
                FillRole::AccentTint => {
                    let _ = write!(
                        out,
                        r#" fill="{}" fill-opacity="{}""#,
                        palette.accent_tint, palette.accent_tint_opacity
                    );
                }
            }

            if let Some((role, width)) = shape.stroke {
                let color = match role {
                    StrokeRole::Primary => &palette.primary,
                    StrokeRole::Secondary => &palette.secondary,
                    StrokeRole::Accent => &palette.accent,
                };
                let _ = write!(out, r#" stroke="{color}" stroke-width="{width:.2}""#);
            }
            if shape.dashed {
                out.push_str(r#" stroke-dasharray="2.4 2.6""#);
            }
            out.push_str("/>");
        }
        out.push_str("</g>");
    }

    /// Render a standalone SVG document sized to [`Self::view_box`].
    pub fn to_svg(&self, palette: &SvgPalette) -> String {
        self.to_svg_sized(self.view_box, palette)
    }

    /// Render a standalone SVG document with an explicit width/height and shared `viewBox`.
    pub fn to_svg_sized(&self, pixel_size: f32, palette: &SvgPalette) -> String {
        let vb = self.view_box;
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{pixel_size:.2}" height="{pixel_size:.2}" viewBox="0 0 {vb:.0} {vb:.0}">"#
        );
        self.write_svg_group(&mut svg, palette);
        svg.push_str("</svg>");
        svg
    }
}

// ---------------------------------------------------------------------------
// Geometry primitives (strictly upright, continuous corners, clean negative space)
// ---------------------------------------------------------------------------

fn line(x1: f32, y1: f32, x2: f32, y2: f32, role: StrokeRole, width: f32) -> VectorShape {
    VectorShape {
        commands: vec![PathCommand::MoveTo(x1, y1), PathCommand::LineTo(x2, y2)],
        stroke: Some((role, width)),
        fill: FillRole::None,
        dashed: false,
    }
}

fn dashed_line(x1: f32, y1: f32, x2: f32, y2: f32, role: StrokeRole, width: f32) -> VectorShape {
    VectorShape {
        commands: vec![PathCommand::MoveTo(x1, y1), PathCommand::LineTo(x2, y2)],
        stroke: Some((role, width)),
        fill: FillRole::None,
        dashed: true,
    }
}

fn polyline(pts: &[(f32, f32)], role: StrokeRole, width: f32, closed: bool) -> VectorShape {
    let mut commands = Vec::with_capacity(pts.len() + usize::from(closed));
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 {
            commands.push(PathCommand::MoveTo(x, y));
        } else {
            commands.push(PathCommand::LineTo(x, y));
        }
    }
    if closed {
        commands.push(PathCommand::Close);
    }
    VectorShape {
        commands,
        stroke: Some((role, width)),
        fill: FillRole::None,
        dashed: false,
    }
}

/// Upright continuous-corner rectangle (soft squircle shoulder with strictly level/vertical edges).
fn continuous_rect(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    stroke: Option<(StrokeRole, f32)>,
    fill: FillRole,
) -> VectorShape {
    let r = r.min(w * 0.45).min(h * 0.45).max(0.0);
    // Slightly softer shoulder than a circular quadrant for a continuous-curvature feel.
    let s = (r * 1.18).min(w * 0.48).min(h * 0.48);
    let k = s * 0.48;
    let x2 = x + w;
    let y2 = y + h;

    let commands = vec![
        PathCommand::MoveTo(x + s, y),
        // Strictly horizontal top edge
        PathCommand::LineTo(x2 - s, y),
        // Top-right continuous corner
        PathCommand::CubicTo {
            c1x: x2 - s + k,
            c1y: y,
            c2x: x2,
            c2y: y + s - k,
            x: x2,
            y: y + s,
        },
        // Strictly vertical right wall
        PathCommand::LineTo(x2, y2 - s),
        // Bottom-right continuous corner
        PathCommand::CubicTo {
            c1x: x2,
            c1y: y2 - s + k,
            c2x: x2 - s + k,
            c2y: y2,
            x: x2 - s,
            y: y2,
        },
        // Strictly horizontal bottom edge
        PathCommand::LineTo(x + s, y2),
        // Bottom-left continuous corner
        PathCommand::CubicTo {
            c1x: x + s - k,
            c1y: y2,
            c2x: x,
            c2y: y2 - s + k,
            x,
            y: y2 - s,
        },
        // Strictly vertical left wall
        PathCommand::LineTo(x, y + s),
        // Top-left continuous corner
        PathCommand::CubicTo {
            c1x: x,
            c1y: y + s - k,
            c2x: x + s - k,
            c2y: y,
            x: x + s,
            y,
        },
        PathCommand::Close,
    ];
    VectorShape {
        commands,
        stroke,
        fill,
        dashed: false,
    }
}

/// Circle approximated by 4 symmetric cubic Bézier arcs.
fn circle(
    cx: f32,
    cy: f32,
    r: f32,
    stroke: Option<(StrokeRole, f32)>,
    fill: FillRole,
) -> VectorShape {
    let k = r * 0.552_284_8;
    let commands = vec![
        PathCommand::MoveTo(cx, cy - r),
        PathCommand::CubicTo {
            c1x: cx + k,
            c1y: cy - r,
            c2x: cx + r,
            c2y: cy - k,
            x: cx + r,
            y: cy,
        },
        PathCommand::CubicTo {
            c1x: cx + r,
            c1y: cy + k,
            c2x: cx + k,
            c2y: cy + r,
            x: cx,
            y: cy + r,
        },
        PathCommand::CubicTo {
            c1x: cx - k,
            c1y: cy + r,
            c2x: cx - r,
            c2y: cy + k,
            x: cx - r,
            y: cy,
        },
        PathCommand::CubicTo {
            c1x: cx - r,
            c1y: cy - k,
            c2x: cx - k,
            c2y: cy - r,
            x: cx,
            y: cy - r,
        },
        PathCommand::Close,
    ];
    VectorShape {
        commands,
        stroke,
        fill,
        dashed: false,
    }
}

fn ellipse(
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    stroke: Option<(StrokeRole, f32)>,
    fill: FillRole,
) -> VectorShape {
    let kx = rx * 0.552_284_8;
    let ky = ry * 0.552_284_8;
    let commands = vec![
        PathCommand::MoveTo(cx, cy - ry),
        PathCommand::CubicTo {
            c1x: cx + kx,
            c1y: cy - ry,
            c2x: cx + rx,
            c2y: cy - ky,
            x: cx + rx,
            y: cy,
        },
        PathCommand::CubicTo {
            c1x: cx + rx,
            c1y: cy + ky,
            c2x: cx + kx,
            c2y: cy + ry,
            x: cx,
            y: cy + ry,
        },
        PathCommand::CubicTo {
            c1x: cx - kx,
            c1y: cy + ry,
            c2x: cx - rx,
            c2y: cy + ky,
            x: cx - rx,
            y: cy,
        },
        PathCommand::CubicTo {
            c1x: cx - rx,
            c1y: cy - ky,
            c2x: cx - kx,
            c2y: cy - ry,
            x: cx,
            y: cy - ry,
        },
        PathCommand::Close,
    ];
    VectorShape {
        commands,
        stroke,
        fill,
        dashed: false,
    }
}

/// Upright folded-corner page shared by neutral file, Python file, and Rust file.
fn folded_page(x: f32, y: f32, w: f32, h: f32, fold: f32, stroke_w: f32) -> Vec<VectorShape> {
    let r = 2.5;
    let x2 = x + w;
    let y2 = y + h;
    let outline = VectorShape {
        commands: vec![
            PathCommand::MoveTo(x + r, y),
            PathCommand::LineTo(x2 - fold, y),
            PathCommand::LineTo(x2, y + fold),
            PathCommand::LineTo(x2, y2 - r),
            PathCommand::QuadTo {
                cx: x2,
                cy: y2,
                x: x2 - r,
                y: y2,
            },
            PathCommand::LineTo(x + r, y2),
            PathCommand::QuadTo {
                cx: x,
                cy: y2,
                x,
                y: y2 - r,
            },
            PathCommand::LineTo(x, y + r),
            PathCommand::QuadTo {
                cx: x,
                cy: y,
                x: x + r,
                y,
            },
            PathCommand::Close,
        ],
        stroke: Some((StrokeRole::Primary, stroke_w)),
        fill: FillRole::SurfaceTint,
        dashed: false,
    };
    let crease = VectorShape {
        commands: vec![
            PathCommand::MoveTo(x2 - fold, y),
            PathCommand::LineTo(x2 - fold, y + fold - 1.2),
            PathCommand::QuadTo {
                cx: x2 - fold,
                cy: y + fold,
                x: x2 - fold + 1.2,
                y: y + fold,
            },
            PathCommand::LineTo(x2, y + fold),
        ],
        stroke: Some((StrokeRole::Secondary, (stroke_w * 0.78).max(1.25))),
        fill: FillRole::None,
        dashed: false,
    };
    vec![outline, crease]
}

// ---------------------------------------------------------------------------
// Built-in emergency fallback drawing (used if even catalog lookup fails)
// ---------------------------------------------------------------------------

/// Minimal neutral frame fallback that preserves the exact `48 × 48` viewBox.
pub fn emergency_fallback_drawing(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    GlyphDrawing::new(vec![
        continuous_rect(
            9.0,
            9.0,
            30.0,
            30.0,
            5.0,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        circle(
            24.0,
            24.0,
            3.0,
            Some((StrokeRole::Secondary, w)),
            FillRole::None,
        ),
    ])
}

// ---------------------------------------------------------------------------
// Family 1: Git (5 glyphs)
// ---------------------------------------------------------------------------

pub(crate) fn terminal(variant: GlyphVariant) -> GlyphDrawing {
    match variant {
        GlyphVariant::Full => GlyphDrawing::new(vec![
            // Head-on level terminal frame: strictly horizontal top/bottom, vertical sides.
            continuous_rect(
                7.0,
                10.0,
                34.0,
                28.0,
                4.5,
                Some((StrokeRole::Primary, FULL_PRIMARY)),
                FillRole::SurfaceTint,
            ),
            // Strictly level titlebar divider
            line(7.0, 17.5, 41.0, 17.5, StrokeRole::Secondary, FULL_DETAIL),
            // Quiet window controls
            circle(12.2, 13.8, 1.15, None, FillRole::Solid),
            circle(16.0, 13.8, 1.15, None, FillRole::Solid),
            circle(19.8, 13.8, 1.15, None, FillRole::Solid),
            // Prompt chevron `>`
            polyline(
                &[(13.5, 23.0), (19.0, 27.2), (13.5, 31.4)],
                StrokeRole::Primary,
                FULL_PRIMARY,
                false,
            ),
            // Strictly level cursor `_`
            line(22.5, 31.4, 31.5, 31.4, StrokeRole::Primary, FULL_PRIMARY),
        ]),
        GlyphVariant::Compact => GlyphDrawing::new(vec![
            continuous_rect(
                7.0,
                10.0,
                34.0,
                28.0,
                5.0,
                Some((StrokeRole::Primary, COMPACT_PRIMARY)),
                FillRole::SurfaceTint,
            ),
            polyline(
                &[(14.0, 19.0), (20.5, 24.5), (14.0, 30.0)],
                StrokeRole::Primary,
                COMPACT_PRIMARY,
                false,
            ),
            line(24.0, 30.0, 33.5, 30.0, StrokeRole::Primary, COMPACT_PRIMARY),
        ]),
    }
}

pub(crate) fn merge(variant: GlyphVariant) -> GlyphDrawing {
    let (w, r_in, r_out) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, 3.2, 3.8),
        GlyphVariant::Compact => (COMPACT_PRIMARY, 3.6, 4.1),
    };
    let mut shapes = vec![
        // Upper incoming path converging to junction
        VectorShape {
            commands: vec![
                PathCommand::MoveTo(14.5, 14.0),
                PathCommand::CubicTo {
                    c1x: 21.5,
                    c1y: 14.0,
                    c2x: 22.0,
                    c2y: 24.0,
                    x: 28.0,
                    y: 24.0,
                },
                PathCommand::LineTo(32.8, 24.0),
            ],
            stroke: Some((StrokeRole::Primary, w)),
            fill: FillRole::None,
            dashed: false,
        },
        // Lower incoming path converging to same junction
        VectorShape {
            commands: vec![
                PathCommand::MoveTo(14.5, 34.0),
                PathCommand::CubicTo {
                    c1x: 21.5,
                    c1y: 34.0,
                    c2x: 22.0,
                    c2y: 24.0,
                    x: 28.0,
                    y: 24.0,
                },
            ],
            stroke: Some((StrokeRole::Primary, w)),
            fill: FillRole::None,
            dashed: false,
        },
        circle(
            11.3,
            14.0,
            r_in,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        circle(
            11.3,
            34.0,
            r_in,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        circle(
            36.6,
            24.0,
            r_out,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(36.6, 24.0, 1.35, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn branch(variant: GlyphVariant) -> GlyphDrawing {
    let (w, r) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, 3.3),
        GlyphVariant::Compact => (COMPACT_PRIMARY, 3.7),
    };
    let mut shapes = vec![
        // Origin stem splitting into upper and lower branches
        VectorShape {
            commands: vec![
                PathCommand::MoveTo(14.8, 24.0),
                PathCommand::LineTo(20.0, 24.0),
                PathCommand::CubicTo {
                    c1x: 26.0,
                    c1y: 24.0,
                    c2x: 26.5,
                    c2y: 14.0,
                    x: 33.4,
                    y: 14.0,
                },
            ],
            stroke: Some((StrokeRole::Primary, w)),
            fill: FillRole::None,
            dashed: false,
        },
        VectorShape {
            commands: vec![
                PathCommand::MoveTo(20.0, 24.0),
                PathCommand::CubicTo {
                    c1x: 26.0,
                    c1y: 24.0,
                    c2x: 26.5,
                    c2y: 34.0,
                    x: 33.4,
                    y: 34.0,
                },
            ],
            stroke: Some((StrokeRole::Primary, w)),
            fill: FillRole::None,
            dashed: false,
        },
        circle(
            11.4,
            24.0,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        circle(
            36.7,
            14.0,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        circle(
            36.7,
            34.0,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(36.7, 14.0, 1.25, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn tag(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let outline = VectorShape {
        commands: vec![
            PathCommand::MoveTo(8.5, 24.0),
            PathCommand::LineTo(16.8, 13.5),
            PathCommand::LineTo(36.5, 13.5),
            PathCommand::QuadTo {
                cx: 39.5,
                cy: 13.5,
                x: 39.5,
                y: 16.5,
            },
            PathCommand::LineTo(39.5, 31.5),
            PathCommand::QuadTo {
                cx: 39.5,
                cy: 34.5,
                x: 36.5,
                y: 34.5,
            },
            PathCommand::LineTo(16.8, 34.5),
            PathCommand::Close,
        ],
        stroke: Some((StrokeRole::Primary, w)),
        fill: FillRole::SurfaceTint,
        dashed: false,
    };
    let mut shapes = vec![
        outline,
        circle(
            16.8,
            24.0,
            2.5,
            Some((StrokeRole::Primary, w * 0.88)),
            FillRole::None,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(line(
            24.0,
            21.2,
            34.0,
            21.2,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            24.0,
            26.8,
            31.0,
            26.8,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn revert(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Returning U-path from bottom-left around right arc back to top-left
        VectorShape {
            commands: vec![
                PathCommand::MoveTo(14.0, 33.5),
                PathCommand::LineTo(28.5, 33.5),
                PathCommand::CubicTo {
                    c1x: 34.5,
                    c1y: 33.5,
                    c2x: 38.0,
                    c2y: 29.2,
                    x: 38.0,
                    y: 24.0,
                },
                PathCommand::CubicTo {
                    c1x: 38.0,
                    c1y: 18.8,
                    c2x: 34.5,
                    c2y: 14.5,
                    x: 28.5,
                    y: 14.5,
                },
                PathCommand::LineTo(11.5, 14.5),
            ],
            stroke: Some((StrokeRole::Primary, w)),
            fill: FillRole::None,
            dashed: false,
        },
        // Left-pointing open arrowhead
        polyline(
            &[(17.0, 9.5), (11.0, 14.5), (17.0, 19.5)],
            StrokeRole::Primary,
            w,
            false,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(
            13.0,
            33.5,
            2.4,
            Some((StrokeRole::Primary, FULL_DETAIL)),
            FillRole::SurfaceTint,
        ));
    }
    GlyphDrawing::new(shapes)
}

// ---------------------------------------------------------------------------
// Family 2: Discussion (6 glyphs)
// ---------------------------------------------------------------------------

pub(crate) fn issue(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        circle(
            24.0,
            24.0,
            15.2,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        line(24.0, 15.5, 24.0, 25.5, StrokeRole::Primary, w),
        circle(
            24.0,
            31.2,
            if variant == GlyphVariant::Full {
                1.55
            } else {
                1.9
            },
            None,
            FillRole::Solid,
        ),
    ];
    if variant == GlyphVariant::Full {
        // Subtle inner ring accent to distinguish from generic info circles
        shapes.push(circle(
            24.0,
            24.0,
            11.8,
            Some((StrokeRole::Secondary, 0.95)),
            FillRole::None,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn proposal(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Back paired sheet (peeking top-right)
        continuous_rect(
            16.5,
            8.5,
            21.5,
            25.5,
            2.8,
            Some((
                StrokeRole::Secondary,
                if variant == GlyphVariant::Full {
                    FULL_DETAIL
                } else {
                    COMPACT_DETAIL
                },
            )),
            FillRole::None,
        ),
        // Front paired sheet
        continuous_rect(
            10.0,
            14.0,
            21.5,
            25.5,
            2.8,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    match variant {
        GlyphVariant::Full => {
            shapes.push(line(
                14.5,
                21.5,
                27.0,
                21.5,
                StrokeRole::Primary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                14.5,
                26.8,
                27.0,
                26.8,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                14.5,
                32.1,
                22.5,
                32.1,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
        }
        GlyphVariant::Compact => {
            shapes.push(line(
                15.0,
                23.5,
                26.5,
                23.5,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
            shapes.push(line(
                15.0,
                30.0,
                23.5,
                30.0,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
        }
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn comment(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let bubble = VectorShape {
        commands: vec![
            PathCommand::MoveTo(13.0, 10.0),
            PathCommand::LineTo(35.0, 10.0),
            PathCommand::QuadTo {
                cx: 40.0,
                cy: 10.0,
                x: 40.0,
                y: 15.0,
            },
            PathCommand::LineTo(40.0, 27.5),
            PathCommand::QuadTo {
                cx: 40.0,
                cy: 32.5,
                x: 35.0,
                y: 32.5,
            },
            PathCommand::LineTo(20.5, 32.5),
            PathCommand::LineTo(12.5, 38.5),
            PathCommand::LineTo(14.0, 32.5),
            PathCommand::LineTo(13.0, 32.5),
            PathCommand::QuadTo {
                cx: 8.0,
                cy: 32.5,
                x: 8.0,
                y: 27.5,
            },
            PathCommand::LineTo(8.0, 15.0),
            PathCommand::QuadTo {
                cx: 8.0,
                cy: 10.0,
                x: 13.0,
                y: 10.0,
            },
            PathCommand::Close,
        ],
        stroke: Some((StrokeRole::Primary, w)),
        fill: FillRole::SurfaceTint,
        dashed: false,
    };
    let mut shapes = vec![bubble];
    match variant {
        GlyphVariant::Full => {
            shapes.push(line(
                15.0,
                18.5,
                33.0,
                18.5,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                15.0,
                24.5,
                27.5,
                24.5,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
        }
        GlyphVariant::Compact => {
            shapes.push(line(
                15.5,
                21.0,
                32.5,
                21.0,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
        }
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn review(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Main upright page on left
        continuous_rect(
            9.0,
            8.5,
            22.0,
            31.0,
            2.8,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Right margin annotation rule
        line(36.5, 13.5, 36.5, 27.5, StrokeRole::Accent, w),
        // Callout bridge from page line to margin note
        line(
            31.0,
            20.5,
            36.5,
            20.5,
            StrokeRole::Secondary,
            if variant == GlyphVariant::Full {
                FULL_DETAIL
            } else {
                COMPACT_DETAIL
            },
        ),
    ];
    match variant {
        GlyphVariant::Full => {
            shapes.push(line(
                13.5,
                15.5,
                26.5,
                15.5,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                13.5,
                20.5,
                26.5,
                20.5,
                StrokeRole::Primary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                13.5,
                25.5,
                26.5,
                25.5,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                13.5,
                31.5,
                22.0,
                31.5,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(circle(36.5, 32.5, 1.5, None, FillRole::Solid));
        }
        GlyphVariant::Compact => {
            shapes.push(line(
                14.0,
                19.5,
                26.0,
                19.5,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
            shapes.push(line(
                14.0,
                27.0,
                23.0,
                27.0,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
        }
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn decision(variant: GlyphVariant) -> GlyphDrawing {
    // Spec §6: "open list of choices ... An undecided choice has no checkmark."
    match variant {
        GlyphVariant::Full => GlyphDrawing::new(vec![
            continuous_rect(
                9.0,
                8.5,
                30.0,
                31.0,
                4.2,
                Some((StrokeRole::Primary, FULL_PRIMARY)),
                FillRole::SurfaceTint,
            ),
            // Three hollow radio circles (no checkmark) + option lines
            circle(
                16.0,
                16.5,
                2.2,
                Some((StrokeRole::Primary, FULL_DETAIL)),
                FillRole::None,
            ),
            line(21.5, 16.5, 33.5, 16.5, StrokeRole::Primary, FULL_DETAIL),
            circle(
                16.0,
                24.0,
                2.2,
                Some((StrokeRole::Primary, FULL_DETAIL)),
                FillRole::None,
            ),
            line(21.5, 24.0, 33.5, 24.0, StrokeRole::Primary, FULL_DETAIL),
            circle(
                16.0,
                31.5,
                2.2,
                Some((StrokeRole::Primary, FULL_DETAIL)),
                FillRole::None,
            ),
            line(21.5, 31.5, 30.0, 31.5, StrokeRole::Secondary, FULL_DETAIL),
        ]),
        GlyphVariant::Compact => GlyphDrawing::new(vec![
            circle(
                13.0,
                14.0,
                2.6,
                Some((StrokeRole::Primary, COMPACT_PRIMARY)),
                FillRole::None,
            ),
            line(20.5, 14.0, 37.5, 14.0, StrokeRole::Primary, COMPACT_PRIMARY),
            circle(
                13.0,
                24.0,
                2.6,
                Some((StrokeRole::Primary, COMPACT_PRIMARY)),
                FillRole::None,
            ),
            line(20.5, 24.0, 37.5, 24.0, StrokeRole::Primary, COMPACT_PRIMARY),
            circle(
                13.0,
                34.0,
                2.6,
                Some((StrokeRole::Primary, COMPACT_PRIMARY)),
                FillRole::None,
            ),
            line(20.5, 34.0, 34.0, 34.0, StrokeRole::Primary, COMPACT_PRIMARY),
        ]),
    }
}

pub(crate) fn reference(variant: GlyphVariant) -> GlyphDrawing {
    // Spec §6: "linked passage" (margin rule + excerpt lines + link loop)
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Single margin rule on the left
        line(10.5, 10.5, 10.5, 37.5, StrokeRole::Accent, w * 1.1),
        // Excerpt lines
        line(16.5, 14.5, 36.5, 14.5, StrokeRole::Primary, w * 0.9),
        line(16.5, 21.5, 33.5, 21.5, StrokeRole::Primary, w * 0.9),
        // Link capsule at lower right
        continuous_rect(
            23.0,
            29.0,
            15.0,
            7.5,
            3.7,
            Some((StrokeRole::Primary, w * 0.9)),
            FillRole::SurfaceTint,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(line(
            16.5,
            28.5,
            20.5,
            28.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            27.5,
            32.75,
            33.5,
            32.75,
            StrokeRole::Accent,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

// ---------------------------------------------------------------------------
// Family 3: Code (8 glyphs)
// ---------------------------------------------------------------------------

pub(crate) fn file(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = folded_page(11.5, 8.0, 25.0, 32.0, 8.5, w);
    if variant == GlyphVariant::Full {
        shapes.push(line(
            16.5,
            22.5,
            31.5,
            22.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            16.5,
            27.8,
            31.5,
            27.8,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            16.5,
            33.1,
            26.0,
            33.1,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn python(variant: GlyphVariant) -> GlyphDrawing {
    let (w, mw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, 1.55),
        GlyphVariant::Compact => (COMPACT_PRIMARY, 2.2),
    };
    let mut shapes = folded_page(11.0, 8.0, 26.0, 32.0, 8.0, w);
    // Clean geometric lowercase `p`
    shapes.push(line(16.5, 22.5, 16.5, 34.5, StrokeRole::Primary, mw));
    shapes.push(VectorShape {
        commands: vec![
            PathCommand::MoveTo(16.5, 24.5),
            PathCommand::CubicTo {
                c1x: 16.5,
                c1y: 22.2,
                c2x: 22.2,
                c2y: 22.2,
                x: 22.2,
                y: 26.2,
            },
            PathCommand::CubicTo {
                c1x: 22.2,
                c1y: 30.2,
                c2x: 16.5,
                c2y: 30.2,
                x: 16.5,
                y: 28.0,
            },
        ],
        stroke: Some((StrokeRole::Primary, mw)),
        fill: FillRole::None,
        dashed: false,
    });
    // Clean geometric lowercase `y`
    shapes.push(polyline(
        &[(25.5, 23.0), (28.7, 29.2), (32.0, 23.0)],
        StrokeRole::Primary,
        mw,
        false,
    ));
    shapes.push(VectorShape {
        commands: vec![
            PathCommand::MoveTo(28.7, 29.2),
            PathCommand::LineTo(27.0, 33.8),
            PathCommand::QuadTo {
                cx: 26.4,
                cy: 34.8,
                x: 25.0,
                y: 34.8,
            },
        ],
        stroke: Some((StrokeRole::Primary, mw)),
        fill: FillRole::None,
        dashed: false,
    });
    GlyphDrawing::new(shapes)
}

pub(crate) fn rust(variant: GlyphVariant) -> GlyphDrawing {
    let (w, mw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, 1.55),
        GlyphVariant::Compact => (COMPACT_PRIMARY, 2.2),
    };
    let mut shapes = folded_page(11.0, 8.0, 26.0, 32.0, 8.0, w);
    // Clean geometric lowercase `r`
    shapes.push(line(16.5, 23.0, 16.5, 32.5, StrokeRole::Primary, mw));
    shapes.push(VectorShape {
        commands: vec![
            PathCommand::MoveTo(16.5, 26.2),
            PathCommand::CubicTo {
                c1x: 16.8,
                c1y: 23.0,
                c2x: 20.0,
                c2y: 22.8,
                x: 22.0,
                y: 23.6,
            },
        ],
        stroke: Some((StrokeRole::Primary, mw)),
        fill: FillRole::None,
        dashed: false,
    });
    // Clean geometric lowercase `s`
    shapes.push(VectorShape {
        commands: vec![
            PathCommand::MoveTo(31.5, 24.4),
            PathCommand::CubicTo {
                c1x: 30.2,
                c1y: 22.6,
                c2x: 25.4,
                c2y: 22.8,
                x: 25.4,
                y: 25.4,
            },
            PathCommand::CubicTo {
                c1x: 25.4,
                c1y: 28.0,
                c2x: 31.8,
                c2y: 27.6,
                x: 31.8,
                y: 30.2,
            },
            PathCommand::CubicTo {
                c1x: 31.8,
                c1y: 32.8,
                c2x: 26.8,
                c2y: 33.0,
                x: 25.2,
                y: 31.2,
            },
        ],
        stroke: Some((StrokeRole::Primary, mw)),
        fill: FillRole::None,
        dashed: false,
    });
    GlyphDrawing::new(shapes)
}

pub(crate) fn folder(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let outline = VectorShape {
        commands: vec![
            PathCommand::MoveTo(8.0, 14.5),
            PathCommand::QuadTo {
                cx: 8.0,
                cy: 11.5,
                x: 11.0,
                y: 11.5,
            },
            PathCommand::LineTo(19.5, 11.5),
            PathCommand::LineTo(23.5, 16.0),
            PathCommand::LineTo(37.0, 16.0),
            PathCommand::QuadTo {
                cx: 40.0,
                cy: 16.0,
                x: 40.0,
                y: 19.0,
            },
            PathCommand::LineTo(40.0, 34.5),
            PathCommand::QuadTo {
                cx: 40.0,
                cy: 37.5,
                x: 37.0,
                y: 37.5,
            },
            PathCommand::LineTo(11.0, 37.5),
            PathCommand::QuadTo {
                cx: 8.0,
                cy: 37.5,
                x: 8.0,
                y: 34.5,
            },
            PathCommand::Close,
        ],
        stroke: Some((StrokeRole::Primary, w)),
        fill: FillRole::SurfaceTint,
        dashed: false,
    };
    let mut shapes = vec![outline];
    if variant == GlyphVariant::Full {
        shapes.push(line(
            8.0,
            21.0,
            40.0,
            21.0,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn diff(variant: GlyphVariant) -> GlyphDrawing {
    let (w, dw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, FULL_DETAIL),
        GlyphVariant::Compact => (COMPACT_PRIMARY, COMPACT_DETAIL),
    };
    let mut shapes = vec![
        continuous_rect(
            8.0,
            10.0,
            32.0,
            28.0,
            4.0,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        line(24.0, 10.0, 24.0, 38.0, StrokeRole::Secondary, dw),
        // Left pane: `+`
        line(13.0, 21.5, 19.0, 21.5, StrokeRole::Primary, w * 0.9),
        line(16.0, 18.5, 16.0, 24.5, StrokeRole::Primary, w * 0.9),
        // Right pane: `−`
        line(29.0, 21.5, 35.0, 21.5, StrokeRole::Primary, w * 0.9),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(line(
            12.5,
            30.5,
            19.5,
            30.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            28.5,
            30.5,
            35.5,
            30.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn selection(variant: GlyphVariant) -> GlyphDrawing {
    // Spec §6: "A selection drawing highlights a row in a level window."
    let (w, dw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, FULL_DETAIL),
        GlyphVariant::Compact => (COMPACT_PRIMARY, COMPACT_DETAIL),
    };
    let mut shapes = vec![
        // Level upright window
        continuous_rect(
            7.0,
            10.0,
            34.0,
            28.0,
            4.2,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Highlighted selected row band
        continuous_rect(
            10.5,
            20.2,
            27.0,
            7.6,
            2.0,
            Some((StrokeRole::Accent, dw)),
            FillRole::AccentTint,
        ),
        line(14.5, 24.0, 33.5, 24.0, StrokeRole::Accent, w * 0.95),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(line(
            13.0,
            15.6,
            28.0,
            15.6,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            13.0,
            32.4,
            25.0,
            32.4,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn clipboard(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Upright board
        continuous_rect(
            11.0,
            12.0,
            26.0,
            28.5,
            3.5,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Top clip
        continuous_rect(
            17.5,
            8.0,
            13.0,
            7.0,
            2.0,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    match variant {
        GlyphVariant::Full => {
            shapes.push(line(
                16.5,
                22.0,
                31.5,
                22.0,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                16.5,
                27.5,
                31.5,
                27.5,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
            shapes.push(line(
                16.5,
                33.0,
                26.0,
                33.0,
                StrokeRole::Secondary,
                FULL_DETAIL,
            ));
        }
        GlyphVariant::Compact => {
            shapes.push(line(
                17.0,
                24.0,
                31.0,
                24.0,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
            shapes.push(line(
                17.0,
                31.0,
                27.0,
                31.0,
                StrokeRole::Primary,
                COMPACT_DETAIL,
            ));
        }
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn command(variant: GlyphVariant) -> GlyphDrawing {
    // Upright looped-square command motif (`⌘`), distinct from `terminal`.
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    // Center square [18.5..29.5] with 4 corner loops extending to [10..38]
    let (a, b, lo, hi, r) = (18.5_f32, 29.5_f32, 10.0_f32, 38.0_f32, 4.25_f32);
    let mut shapes = vec![
        // Continuous center square + 4 loops in clean symmetric lines & corner loops
        continuous_rect(
            lo,
            lo,
            a - lo,
            a - lo,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        continuous_rect(
            b,
            lo,
            hi - b,
            a - lo,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        continuous_rect(
            lo,
            b,
            a - lo,
            hi - b,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        continuous_rect(
            b,
            b,
            hi - b,
            hi - b,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Central bridge bars connecting the four corner loops
        line(a, a, b, a, StrokeRole::Primary, w),
        line(a, b, b, b, StrokeRole::Primary, w),
        line(a, a, a, b, StrokeRole::Primary, w),
        line(b, a, b, b, StrokeRole::Primary, w),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(24.0, 24.0, 1.35, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

// ---------------------------------------------------------------------------
// Family 4: Engineering (9 glyphs)
// ---------------------------------------------------------------------------

pub(crate) fn test_glyph(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let flask = VectorShape {
        commands: vec![
            PathCommand::MoveTo(19.5, 9.5),
            PathCommand::LineTo(19.5, 19.0),
            PathCommand::LineTo(10.5, 34.8),
            PathCommand::QuadTo {
                cx: 9.2,
                cy: 37.5,
                x: 12.2,
                y: 37.5,
            },
            PathCommand::LineTo(35.8, 37.5),
            PathCommand::QuadTo {
                cx: 38.8,
                cy: 37.5,
                x: 37.5,
                y: 34.8,
            },
            PathCommand::LineTo(28.5, 19.0),
            PathCommand::LineTo(28.5, 9.5),
        ],
        stroke: Some((StrokeRole::Primary, w)),
        fill: FillRole::SurfaceTint,
        dashed: false,
    };
    let mut shapes = vec![
        line(17.0, 9.5, 31.0, 9.5, StrokeRole::Primary, w),
        flask,
        // Fluid level line
        line(
            14.6,
            28.5,
            33.4,
            28.5,
            StrokeRole::Primary,
            if variant == GlyphVariant::Full {
                FULL_DETAIL
            } else {
                COMPACT_DETAIL
            },
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(21.5, 33.0, 1.3, None, FillRole::Solid));
        shapes.push(circle(26.8, 31.8, 1.0, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn build(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Top assembled block
        continuous_rect(
            17.0,
            9.5,
            14.0,
            12.0,
            2.4,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Bottom-left block
        continuous_rect(
            9.0,
            25.5,
            13.5,
            12.0,
            2.4,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Bottom-right block
        continuous_rect(
            25.5,
            25.5,
            13.5,
            12.0,
            2.4,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    if variant == GlyphVariant::Full {
        // Subtle assembly join ticks between top and base
        shapes.push(line(
            24.0,
            21.5,
            24.0,
            25.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            21.0,
            15.5,
            27.0,
            15.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn dependency(variant: GlyphVariant) -> GlyphDrawing {
    let (w, dw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, FULL_DETAIL),
        GlyphVariant::Compact => (COMPACT_PRIMARY, COMPACT_DETAIL),
    };
    let mut shapes = vec![
        // Upper-left package
        continuous_rect(
            9.0,
            9.5,
            13.5,
            13.5,
            2.6,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Lower-right package
        continuous_rect(
            25.5,
            25.0,
            13.5,
            13.5,
            2.6,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Orthogonal dependency link
        polyline(
            &[(22.5, 16.2), (32.2, 16.2), (32.2, 25.0)],
            StrokeRole::Primary,
            w * 0.9,
            false,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(line(15.75, 9.5, 15.75, 14.5, StrokeRole::Secondary, dw));
        shapes.push(line(32.25, 25.0, 32.25, 30.0, StrokeRole::Secondary, dw));
        shapes.push(dashed_line(
            15.75,
            23.0,
            15.75,
            31.8,
            StrokeRole::Secondary,
            dw,
        ));
        shapes.push(dashed_line(
            15.75,
            31.8,
            25.5,
            31.8,
            StrokeRole::Secondary,
            dw,
        ));
        shapes.push(circle(32.2, 16.2, 1.5, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn configuration(variant: GlyphVariant) -> GlyphDrawing {
    let (w, r) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, 3.2),
        GlyphVariant::Compact => (COMPACT_PRIMARY, 3.6),
    };
    let row = |y: f32, kx: f32| -> [VectorShape; 3] {
        [
            line(9.0, y, kx - r, y, StrokeRole::Primary, w),
            line(kx + r, y, 39.0, y, StrokeRole::Primary, w),
            circle(
                kx,
                y,
                r,
                Some((StrokeRole::Primary, w)),
                FillRole::SurfaceTint,
            ),
        ]
    };
    let mut shapes = Vec::with_capacity(9);
    shapes.extend(row(14.0, 18.0));
    shapes.extend(row(24.0, 30.5));
    shapes.extend(row(34.0, 20.5));
    GlyphDrawing::new(shapes)
}

pub(crate) fn deployment(variant: GlyphVariant) -> GlyphDrawing {
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let mut shapes = vec![
        // Upward deployment arrow
        line(24.0, 20.5, 24.0, 9.5, StrokeRole::Primary, w),
        polyline(
            &[(18.5, 14.8), (24.0, 9.2), (29.5, 14.8)],
            StrokeRole::Primary,
            w,
            false,
        ),
        // Upper stack tier
        continuous_rect(
            12.0,
            22.5,
            24.0,
            6.2,
            2.2,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Lower stack tier
        continuous_rect(
            9.0,
            31.8,
            30.0,
            6.5,
            2.2,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(15.5, 25.6, 1.15, None, FillRole::Solid));
        shapes.push(circle(13.2, 35.0, 1.15, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn kubernetes(variant: GlyphVariant) -> GlyphDrawing {
    // Spec §6: "Use original abstract cluster geometry for Kubernetes unless a reviewed asset
    // with appropriate notices is available."
    let (w, dw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, FULL_DETAIL),
        GlyphVariant::Compact => (COMPACT_PRIMARY, COMPACT_DETAIL),
    };
    let cx = 24.0_f32;
    let cy = 24.0_f32;
    let radius = 14.2_f32;
    let mut nodes = [(0.0_f32, 0.0_f32); 6];
    for (i, slot) in nodes.iter_mut().enumerate() {
        let angle = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::FRAC_PI_3;
        *slot = (cx + radius * angle.cos(), cy + radius * angle.sin());
    }

    let mut shapes = vec![
        // Outer cluster perimeter ring connecting all 6 cluster nodes
        polyline(&nodes, StrokeRole::Primary, w, true),
    ];
    match variant {
        GlyphVariant::Full => {
            // Radial spokes from central hub to all 6 perimeter nodes
            for &(nx, ny) in &nodes {
                let dx = nx - cx;
                let dy = ny - cy;
                let len = (dx * dx + dy * dy).sqrt();
                let sx = cx + dx * (4.4 / len);
                let sy = cy + dy * (4.4 / len);
                let ex = nx - dx * (2.5 / len);
                let ey = ny - dy * (2.5 / len);
                shapes.push(line(sx, sy, ex, ey, StrokeRole::Secondary, dw));
            }
            // Central hub + 6 small perimeter cluster nodes
            shapes.push(circle(
                cx,
                cy,
                4.4,
                Some((StrokeRole::Primary, w)),
                FillRole::SurfaceTint,
            ));
            shapes.push(circle(cx, cy, 1.4, None, FillRole::Solid));
            for &(nx, ny) in &nodes {
                shapes.push(circle(
                    nx,
                    ny,
                    2.3,
                    Some((StrokeRole::Primary, dw)),
                    FillRole::SurfaceTint,
                ));
            }
        }
        GlyphVariant::Compact => {
            for &idx in &[0usize, 2, 4] {
                let (nx, ny) = nodes[idx];
                shapes.push(line(cx, cy, nx, ny, StrokeRole::Primary, dw));
            }
            shapes.push(circle(
                cx,
                cy,
                4.8,
                Some((StrokeRole::Primary, w)),
                FillRole::SurfaceTint,
            ));
        }
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn storage(variant: GlyphVariant) -> GlyphDrawing {
    let (w, dw) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, FULL_DETAIL),
        GlyphVariant::Compact => (COMPACT_PRIMARY, COMPACT_DETAIL),
    };
    let (cx, rx, ry) = (24.0_f32, 13.5_f32, 4.6_f32);
    let kx = rx * 0.552_284_8;
    let body = VectorShape {
        commands: vec![
            PathCommand::MoveTo(cx - rx, 14.0),
            PathCommand::LineTo(cx - rx, 34.0),
            PathCommand::CubicTo {
                c1x: cx - rx,
                c1y: 34.0 + ry * 0.55,
                c2x: cx - kx,
                c2y: 34.0 + ry,
                x: cx,
                y: 34.0 + ry,
            },
            PathCommand::CubicTo {
                c1x: cx + kx,
                c1y: 34.0 + ry,
                c2x: cx + rx,
                c2y: 34.0 + ry * 0.55,
                x: cx + rx,
                y: 34.0,
            },
            PathCommand::LineTo(cx + rx, 14.0),
        ],
        stroke: Some((StrokeRole::Primary, w)),
        fill: FillRole::SurfaceTint,
        dashed: false,
    };
    let mid_seam = VectorShape {
        commands: vec![
            PathCommand::MoveTo(cx - rx, 24.0),
            PathCommand::CubicTo {
                c1x: cx - rx,
                c1y: 24.0 + ry * 0.55,
                c2x: cx - kx,
                c2y: 24.0 + ry,
                x: cx,
                y: 24.0 + ry,
            },
            PathCommand::CubicTo {
                c1x: cx + kx,
                c1y: 24.0 + ry,
                c2x: cx + rx,
                c2y: 24.0 + ry * 0.55,
                x: cx + rx,
                y: 24.0,
            },
        ],
        stroke: Some((StrokeRole::Secondary, dw)),
        fill: FillRole::None,
        dashed: false,
    };
    let mut shapes = vec![
        body,
        ellipse(
            cx,
            14.0,
            rx,
            ry,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        mid_seam,
    ];
    if variant == GlyphVariant::Full {
        shapes.push(circle(32.5, 31.0, 1.25, None, FillRole::Solid));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn concurrency(variant: GlyphVariant) -> GlyphDrawing {
    let (w, r) = match variant {
        GlyphVariant::Full => (FULL_PRIMARY, 2.8),
        GlyphVariant::Compact => (COMPACT_PRIMARY, 3.2),
    };
    let mut shapes = vec![
        // Upper parallel track + right arrowhead
        line(9.0, 16.5, 18.0 - r, 16.5, StrokeRole::Primary, w),
        line(18.0 + r, 16.5, 38.5, 16.5, StrokeRole::Primary, w),
        polyline(
            &[(34.2, 12.2), (38.8, 16.5), (34.2, 20.8)],
            StrokeRole::Primary,
            w,
            false,
        ),
        circle(
            18.0,
            16.5,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Lower parallel track + right arrowhead
        line(9.0, 31.5, 28.0 - r, 31.5, StrokeRole::Primary, w),
        line(28.0 + r, 31.5, 38.5, 31.5, StrokeRole::Primary, w),
        polyline(
            &[(34.2, 27.2), (38.8, 31.5), (34.2, 35.8)],
            StrokeRole::Primary,
            w,
            false,
        ),
        circle(
            28.0,
            31.5,
            r,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
    ];
    if variant == GlyphVariant::Full {
        shapes.push(dashed_line(
            23.0,
            19.0,
            23.0,
            29.0,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}

pub(crate) fn agent(variant: GlyphVariant) -> GlyphDrawing {
    // Matches the upright rounded robot/bot motif in `GPUI-Graph-visual-reference.webp`.
    let w = match variant {
        GlyphVariant::Full => FULL_PRIMARY,
        GlyphVariant::Compact => COMPACT_PRIMARY,
    };
    let eye_r = if variant == GlyphVariant::Full {
        1.9
    } else {
        2.3
    };
    let mut shapes = vec![
        // Antenna
        line(24.0, 16.0, 24.0, 11.2, StrokeRole::Primary, w),
        circle(
            24.0,
            9.5,
            if variant == GlyphVariant::Full {
                1.8
            } else {
                2.1
            },
            Some((StrokeRole::Primary, w * 0.85)),
            FillRole::SurfaceTint,
        ),
        // Upright rounded head
        continuous_rect(
            10.0,
            16.0,
            28.0,
            22.5,
            5.2,
            Some((StrokeRole::Primary, w)),
            FillRole::SurfaceTint,
        ),
        // Eyes
        circle(18.5, 25.5, eye_r, None, FillRole::Solid),
        circle(29.5, 25.5, eye_r, None, FillRole::Solid),
    ];
    if variant == GlyphVariant::Full {
        // Side ear lugs + calm level mouth line
        shapes.push(line(7.2, 24.0, 7.2, 30.5, StrokeRole::Primary, FULL_DETAIL));
        shapes.push(line(
            40.8,
            24.0,
            40.8,
            30.5,
            StrokeRole::Primary,
            FULL_DETAIL,
        ));
        shapes.push(line(
            19.5,
            32.5,
            28.5,
            32.5,
            StrokeRole::Secondary,
            FULL_DETAIL,
        ));
    }
    GlyphDrawing::new(shapes)
}
