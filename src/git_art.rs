//! Native GPUI vector rendering and caching for the 28-glyph Git & software catalog.
//!
//! Consumes the single-source [`GlyphDrawing`] path geometry from
//! [`gpui_graph_history::icons`] so the native app and the generated review sheet
//! (`docs/git-illustrations-sheet.svg`) always share identical upright geometry.
//!
//! Glyphs are cached per `(catalog_revision, resolved_key, variant, scale_bucket, appearance)`.
//! Switching themes (Light ↔ Dark) or updating the catalog immediately invalidates and drops
//! stale GPU rasters. If an asset is removed or malformed, local fallback preserves exact
//! layout bounds so node ports and wires never move.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_graph_canvas::CanvasPalette;
#[cfg(test)]
use gpui_graph_history::icons::FallbackReason;
use gpui_graph_history::icons::{
    self, FillRole, GlyphCatalog, GlyphDrawing, GlyphVariant, PathCommand, StrokeRole, SvgPalette,
    VIEW_BOX,
};
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    AnyElement, App, Bounds, FillOptions, FillRule, Global, Hsla, IntoElement, LineCap, LineJoin,
    ParentElement as _, PathBuilder, PathStyle, Pixels, RenderImage, RenderOnce, SharedString,
    StrokeOptions, Styled as _, Window, canvas, div, img, point, prelude::FluentBuilder as _, px,
    rems,
};

/// Discrete device-pixel rasterization buckets to avoid cache thrash during smooth zoom.
const SCALE_BUCKETS: [u16; 6] = [24, 36, 48, 64, 96, 128];

/// Quantize a rendered device-pixel extent into a stable cache bucket.
pub fn scale_bucket(device_px: f32) -> u16 {
    let target = device_px.ceil().max(1.0) as u32;
    SCALE_BUCKETS
        .iter()
        .copied()
        .find(|&bucket| u32::from(bucket) >= target)
        .unwrap_or(128)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey {
    revision: u64,
    key: &'static str,
    variant: GlyphVariant,
    bucket: u16,
    rgb24: u32,
    dark: bool,
}

/// Application-wide catalog and rasterized-glyph cache stored as a GPUI [`Global`].
struct GlyphArtState {
    catalog: GlyphCatalog,
    catalog_version: &'static str,
    revision: u64,
    theme_dark: Option<bool>,
    images: HashMap<CacheKey, Arc<RenderImage>>,
}

impl Default for GlyphArtState {
    fn default() -> Self {
        let catalog = icons::default_catalog();
        let catalog_version = catalog.version();
        Self {
            catalog,
            catalog_version,
            revision: 1,
            theme_dark: None,
            images: HashMap::new(),
        }
    }
}

impl Global for GlyphArtState {}

impl GlyphArtState {
    /// Drain stale images when the active theme or catalog version changes.
    fn sync_appearance_and_catalog(&mut self, dark: bool) -> Vec<Arc<RenderImage>> {
        let theme_changed = self.theme_dark.is_some_and(|prev| prev != dark);
        let version_changed = self.catalog_version != self.catalog.version();
        self.theme_dark = Some(dark);
        self.catalog_version = self.catalog.version();
        if theme_changed || version_changed {
            self.revision = self.revision.wrapping_add(1).max(1);
            self.images.drain().map(|(_, image)| image).collect()
        } else {
            Vec::new()
        }
    }
}

/// Replace the active glyph catalog (for example when testing asset removal or malformation)
/// and immediately invalidate and drop all cached images.
#[cfg(test)]
pub fn set_catalog(catalog: GlyphCatalog, window: Option<&mut Window>, cx: &mut App) {
    let old_images: Vec<Arc<RenderImage>> = {
        let state = cx.default_global::<GlyphArtState>();
        state.catalog_version = catalog.version();
        state.catalog = catalog;
        state.revision = state.revision.wrapping_add(1).max(1);
        state.images.drain().map(|(_, img)| img).collect()
    };
    drop_images(old_images, window, cx);
}

/// Restore the default bundled 28-glyph catalog and clear the cache.
#[cfg(test)]
pub fn reset_catalog(window: Option<&mut Window>, cx: &mut App) {
    set_catalog(icons::default_catalog(), window, cx);
}

/// Drop all cached glyph rasters immediately.
#[cfg(test)]
pub fn invalidate_cache(window: Option<&mut Window>, cx: &mut App) {
    if !cx.has_global::<GlyphArtState>() {
        return;
    }
    let old_images: Vec<Arc<RenderImage>> = {
        let state = cx.global_mut::<GlyphArtState>();
        state.revision = state.revision.wrapping_add(1).max(1);
        state.images.drain().map(|(_, img)| img).collect()
    };
    drop_images(old_images, window, cx);
}

/// Number of rasterized glyph entries currently retained in the cache.
#[cfg(test)]
pub fn cache_len(cx: &App) -> usize {
    cx.try_global::<GlyphArtState>()
        .map_or(0, |state| state.images.len())
}

fn drop_images(images: Vec<Arc<RenderImage>>, mut window: Option<&mut Window>, cx: &mut App) {
    for image in images {
        cx.drop_image(image, window.as_deref_mut());
    }
}

fn rgb24_of(color: Hsla) -> (u32, f32) {
    let rgba = color.to_rgb();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    ((r << 16) | (g << 8) | b, rgba.a.clamp(0.0, 1.0))
}

fn hex_of(rgb24: u32) -> String {
    format!("#{rgb24:06x}")
}

/// Whether `key` already carries its own complete outer frame silhouette (Spec §2 Shape rule).
///
/// Illustrations with their own frame never get a second surrounding tile; standalone unframed
/// symbols may take a subtle continuous squircle boundary when needed.
pub fn has_own_frame(key: &str) -> bool {
    matches!(
        key,
        "terminal"
            | "proposal"
            | "comment"
            | "review"
            | "decision"
            | "file"
            | "python"
            | "rust"
            | "folder"
            | "diff"
            | "selection"
            | "clipboard"
            | "build"
            | "dependency"
            | "deployment"
            | "storage"
            | "agent"
    )
}

/// Required TEAM contract: render the semantic glyph `key` at logical `size` tinted with `color`.
///
/// Automatically picks [`GlyphVariant::Compact`] for `size <= 24.0` and [`GlyphVariant::Full`]
/// above that, scales cleanly with the canvas camera (`rems(size / 16.0)`), and guarantees fixed
/// `size × size` bounds even on missing or malformed asset fallback.
pub fn glyph(key: &str, size: f32, color: Hsla) -> AnyElement {
    glyph_with_variant(key, GlyphVariant::for_size(size), size, color)
}

/// Render the semantic glyph `key` using an explicit [`GlyphVariant`].
pub fn glyph_with_variant(key: &str, variant: GlyphVariant, size: f32, color: Hsla) -> AnyElement {
    GitGlyph {
        key: SharedString::from(key.to_string()),
        variant,
        size: size.max(1.0),
        color,
    }
    .into_any_element()
}

/// Compact list/search tile matching Fleet's `look::plate` (18 × 18 tile, glyph ~2/3 of tile).
pub fn glyph_tile(key: &str, tile_size: f32, tint: Hsla) -> AnyElement {
    let tile_size = tile_size.max(8.0);
    let inner_size = (tile_size * 0.68).max(8.0);
    h_flex()
        .size(rems(tile_size / 16.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(rems(tile_size * 0.25 / 16.0))
        .bg(tint.opacity(0.13))
        .child(glyph_with_variant(
            key,
            GlyphVariant::Compact,
            inner_size,
            tint,
        ))
        .into_any_element()
}

/// Render a canvas node illustration obeying Spec §2's single-silhouette and identical-bounds rule.
///
/// The outer element ALWAYS occupies `area_size × area_size` (e.g. 56 × 56 for commits,
/// 72 × 72 for decisions) across idle, hover, selected, focused, theme-switch, and fallback
/// states so ports and connecting wires never shift.
pub fn node_illustration(
    key: &str,
    area_size: f32,
    drawing_size: f32,
    selected: bool,
    focused: bool,
    cx: &App,
) -> AnyElement {
    let palette = CanvasPalette::of(cx);
    let tint = if selected {
        palette.active
    } else {
        palette.ink
    };
    let framed = has_own_frame(key);
    let radius = (area_size * 0.22).min(14.0);

    let mut container = h_flex()
        .relative()
        .size(rems(area_size / 16.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(rems(radius / 16.0));

    // Standalone symbols (such as merge, branch, tag, revert, kubernetes) take a subtle
    // single squircle boundary; framed illustrations (terminal, file, selection, etc.) never
    // get a second box around them.
    if !framed {
        container = container
            .bg(if selected {
                palette.active.opacity(0.08)
            } else {
                palette.sheet
            })
            .border_1()
            .border_color(if selected {
                palette.active
            } else {
                palette.hairline
            });
    } else if selected {
        // Subtle selection halo without adding a second nested frame border.
        container = container.bg(palette.active.opacity(0.07));
    }

    // Distinct non-color selection/focus bar inside identical outer bounds.
    let underline = (selected || focused).then(|| {
        div()
            .absolute()
            .bottom(rems(2.0 / 16.0))
            .w(rems((if focused { 24.0 } else { 18.0 }) / 16.0))
            .h(rems((if focused { 2.5 } else { 2.0 }) / 16.0))
            .rounded_full()
            .bg(if selected {
                palette.active
            } else {
                palette.ink
            })
    });

    container
        .child(glyph_with_variant(
            key,
            GlyphVariant::Full,
            drawing_size.min(area_size),
            tint,
        ))
        .children(underline)
        .into_any_element()
}

/// Resolution receipt returned by [`resolve_visual_glyph`] for diagnostics and testing.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct VisualGlyphInfo {
    pub resolved_key: &'static str,
    pub accessible_name: &'static str,
    pub fallback: Option<FallbackReason>,
    pub drawing: GlyphDrawing,
}

/// Resolve `key` against the active GPUI catalog without requiring a window.
#[cfg(test)]
pub fn resolve_visual_glyph(key: &str, variant: GlyphVariant, cx: &mut App) -> VisualGlyphInfo {
    let state = cx.default_global::<GlyphArtState>();
    let (resolved_key, drawing, fallback) = state.catalog.drawing_or_fallback(key, variant);
    let accessible_name = state
        .catalog
        .get(resolved_key)
        .map_or("Illustration", |entry| entry.accessible_name());
    VisualGlyphInfo {
        resolved_key,
        accessible_name,
        fallback,
        drawing,
    }
}

#[derive(IntoElement)]
struct GitGlyph {
    key: SharedString,
    variant: GlyphVariant,
    size: f32,
    color: Hsla,
}

impl RenderOnce for GitGlyph {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let dark = cx.theme().is_dark();
        let (rgb24, alpha) = rgb24_of(self.color);
        let rem_scale = f32::from(window.rem_size()) / 16.0;
        let device_px = self.size * rem_scale * window.scale_factor();
        let bucket = scale_bucket(device_px);

        let (stale_images, revision, resolved_key, drawing, cached_image) = {
            let state = cx.default_global::<GlyphArtState>();
            let stale_images = state.sync_appearance_and_catalog(dark);
            let revision = state.revision;
            let (resolved_key, drawing, _fallback) = state
                .catalog
                .drawing_or_fallback(self.key.as_ref(), self.variant);
            let cache_key = CacheKey {
                revision,
                key: resolved_key,
                variant: self.variant,
                bucket,
                rgb24,
                dark,
            };
            let cached = state.images.get(&cache_key).cloned();
            (stale_images, revision, resolved_key, drawing, cached)
        };
        if !stale_images.is_empty() {
            drop_images(stale_images, Some(window), cx);
        }

        let image = match cached_image {
            Some(existing) => Some(existing),
            None => {
                let palette = SvgPalette::monochrome(hex_of(rgb24), dark);
                let svg = drawing.to_svg(&palette);
                // SvgRenderer::render_parsed multiplies scale_factor by SMOOTH_SVG_SCALE_FACTOR (2.0).
                let scale_factor = (f32::from(bucket) / VIEW_BOX) * 0.5;
                match cx
                    .svg_renderer()
                    .render_single_frame(svg.as_bytes(), scale_factor)
                {
                    Ok(rendered) => {
                        let cache_key = CacheKey {
                            revision,
                            key: resolved_key,
                            variant: self.variant,
                            bucket,
                            rgb24,
                            dark,
                        };
                        cx.default_global::<GlyphArtState>()
                            .images
                            .insert(cache_key, rendered.clone());
                        Some(rendered)
                    }
                    Err(_) => None,
                }
            }
        };

        let box_size = rems(self.size / 16.0);
        let color = self.color;

        let inner = match image {
            Some(image) => img(image).size_full().into_any_element(),
            // Local vector PathBuilder fallback if SVG rasterization ever fails.
            None => canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    paint_drawing_paths(&drawing, bounds, color, dark, window);
                },
            )
            .size_full()
            .into_any_element(),
        };

        div()
            .relative()
            .size(box_size)
            .flex_shrink_0()
            .when(alpha < 0.999, |el| el.opacity(alpha))
            .child(inner)
    }
}

/// Direct GPUI [`PathBuilder`] painter consuming the exact same [`GlyphDrawing`] path commands.
///
/// Used as a zero-dependency local fallback if rasterization fails, and available for direct
/// vector verification tests.
pub fn paint_drawing_paths(
    drawing: &GlyphDrawing,
    bounds: Bounds<Pixels>,
    color: Hsla,
    dark: bool,
    window: &mut Window,
) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0.0 || height <= 0.0 || drawing.view_box <= 0.0 {
        return;
    }
    let scale = width.min(height) / drawing.view_box;
    let ox = f32::from(bounds.origin.x) + (width - drawing.view_box * scale) * 0.5;
    let oy = f32::from(bounds.origin.y) + (height - drawing.view_box * scale) * 0.5;
    let map = |x: f32, y: f32| point(px(ox + x * scale), px(oy + y * scale));

    for shape in &drawing.shapes {
        if shape.fill != FillRole::None {
            let fill_color = match shape.fill {
                FillRole::None => continue,
                FillRole::SurfaceTint => color.opacity(if dark { 0.10 } else { 0.07 }),
                FillRole::Solid => color,
                FillRole::AccentTint => color.opacity(if dark { 0.22 } else { 0.16 }),
            };
            let mut fill = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
                fill_rule: FillRule::NonZero,
            }));
            replay_commands(&mut fill, &shape.commands, &map);
            if let Ok(path) = fill.build() {
                window.paint_path(path, fill_color);
            }
        }

        if let Some((role, stroke_w)) = shape.stroke {
            let stroke_color = match role {
                StrokeRole::Primary | StrokeRole::Accent => color,
                StrokeRole::Secondary => color.opacity(0.75),
            };
            let mut stroke = PathBuilder::stroke(px((stroke_w * scale).max(0.75))).with_style(
                PathStyle::Stroke(StrokeOptions {
                    line_width: (stroke_w * scale).max(0.75),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    miter_limit: 4.0,
                }),
            );
            if shape.dashed {
                stroke = stroke.dash_array(&[px(2.4 * scale), px(2.6 * scale)]);
            }
            replay_commands(&mut stroke, &shape.commands, &map);
            if let Ok(path) = stroke.build() {
                window.paint_path(path, stroke_color);
            }
        }
    }
}

fn replay_commands(
    builder: &mut PathBuilder,
    commands: &[PathCommand],
    map: &impl Fn(f32, f32) -> gpui_kit::Point<Pixels>,
) {
    for &cmd in commands {
        match cmd {
            PathCommand::MoveTo(x, y) => builder.move_to(map(x, y)),
            PathCommand::LineTo(x, y) => builder.line_to(map(x, y)),
            PathCommand::QuadTo { cx, cy, x, y } => builder.curve_to(map(x, y), map(cx, cy)),
            PathCommand::CubicTo {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => builder.cubic_bezier_to(map(x, y), map(c1x, c1y), map(c2x, c2y)),
            PathCommand::Close => builder.close(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::{Context, Render, TestAppContext};

    struct GlyphHost {
        key: &'static str,
        size: f32,
        selected: bool,
        focused: bool,
        measured_node_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    }

    impl Render for GlyphHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let color = CanvasPalette::of(cx).ink;
            let measured = Rc::clone(&self.measured_node_bounds);
            div()
                .size_full()
                .child(glyph(self.key, self.size, color))
                .child(glyph_tile(self.key, 18.0, color))
                .child(
                    div()
                        .relative()
                        .size(rems(56.0 / 16.0))
                        .child(node_illustration(
                            self.key,
                            56.0,
                            40.0,
                            self.selected,
                            self.focused,
                            cx,
                        ))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    *measured.borrow_mut() = Some(bounds);
                                },
                                |_, (), _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        ),
                )
        }
    }

    struct PathPaintHost;

    impl Render for PathPaintHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let color = CanvasPalette::of(cx).ink;
            div().size(px(56.0)).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        for entry in icons::default_catalog().entries() {
                            paint_drawing_paths(
                                entry.drawing(GlyphVariant::Full),
                                bounds,
                                color,
                                false,
                                window,
                            );
                            paint_drawing_paths(
                                entry.drawing(GlyphVariant::Compact),
                                bounds,
                                color,
                                true,
                                window,
                            );
                        }
                    },
                )
                .size_full(),
            )
        }
    }

    #[gpui_kit::test]
    fn renders_all_28_glyphs_across_themes_invalidates_cache_and_preserves_bounds(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let measured = Rc::new(RefCell::new(None));
        let measured_ref = Rc::clone(&measured);
        let (view, cx) = cx.add_window_view(move |_, _| GlyphHost {
            key: "terminal",
            size: 40.0,
            selected: false,
            focused: false,
            measured_node_bounds: measured_ref,
        });

        let baseline_bounds = measured.borrow().expect("initial bounds measured");
        assert_eq!(f32::from(baseline_bounds.size.width), 56.0);
        assert_eq!(f32::from(baseline_bounds.size.height), 56.0);

        // Render all 28 catalog glyphs in Light theme and verify identical bounds.
        cx.update(|window, cx| {
            Theme::change(ThemeMode::Light, Some(window), cx);
        });
        for entry in icons::default_catalog().entries() {
            let key = entry.key();
            view.update(cx, |host, cx| {
                host.key = key;
                cx.notify();
            });
            cx.run_until_parked();
            let current = measured.borrow().expect("bounds measured");
            assert_eq!(
                current.size, baseline_bounds.size,
                "bounds drifted for `{key}` in Light theme"
            );
        }

        let light_cached = cx.read(cache_len);
        assert!(
            light_cached >= 28 * 2,
            "expected cached Full+Compact rasters for all 28 Light glyphs, got {light_cached}"
        );

        // Switching Light -> Dark must immediately invalidate stale Light rasters on next paint.
        cx.update(|window, cx| {
            Theme::change(ThemeMode::Dark, Some(window), cx);
        });
        view.update(cx, |host, cx| {
            host.key = "terminal";
            cx.notify();
        });
        cx.run_until_parked();
        let after_theme_switch = cx.read(cache_len);
        assert!(
            after_theme_switch > 0 && after_theme_switch < light_cached,
            "theme change must drop stale Light cache entries (light={light_cached}, after_switch={after_theme_switch})"
        );

        // Render all 28 glyphs in Dark theme and verify identical bounds.
        for entry in icons::default_catalog().entries() {
            let key = entry.key();
            view.update(cx, |host, cx| {
                host.key = key;
                cx.notify();
            });
            cx.run_until_parked();
            let current = measured.borrow().expect("bounds measured");
            assert_eq!(
                current.size, baseline_bounds.size,
                "bounds drifted for `{key}` in Dark theme"
            );
        }
        assert!(cx.read(cache_len) >= 28 * 2);

        // Explicit cache invalidation clears all retained rasters and next paint repopulates them.
        cx.update(|window, cx| {
            invalidate_cache(Some(window), cx);
            assert_eq!(cache_len(cx), 0, "invalidate_cache must drain cache");
        });
        view.update(cx, |host, cx| {
            host.key = "merge";
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.read(cache_len) > 0);

        // Removing an asset invalidates cache and falls back cleanly with identical bounds.
        cx.update(|window, cx| {
            set_catalog(
                icons::default_catalog().without_asset("python"),
                Some(window),
                cx,
            );
            assert_eq!(cache_len(cx), 0, "catalog change must invalidate cache");
            let info = resolve_visual_glyph("python", GlyphVariant::Full, cx);
            assert_eq!(info.resolved_key, "file");
            assert_eq!(info.accessible_name, "File");
            assert_eq!(info.fallback, Some(FallbackReason::AssetUnavailable));
            assert_eq!(info.drawing.view_box, VIEW_BOX);
            assert!(!info.drawing.shapes.is_empty());
        });
        view.update(cx, |host, cx| {
            host.key = "python";
            host.selected = true;
            host.focused = true;
            cx.notify();
        });
        cx.run_until_parked();
        let fallback_bounds = measured.borrow().expect("fallback bounds measured");
        assert_eq!(fallback_bounds.size, baseline_bounds.size);

        // Malformed asset also falls back locally with identical bounds.
        cx.update(|window, cx| {
            set_catalog(
                icons::default_catalog().with_malformed_asset("kubernetes"),
                Some(window),
                cx,
            );
            assert_eq!(cache_len(cx), 0, "catalog swap must invalidate cache");
            let info = resolve_visual_glyph("kubernetes", GlyphVariant::Compact, cx);
            assert_eq!(info.resolved_key, "deployment");
            assert_eq!(info.accessible_name, "Deployment");
            assert_eq!(info.fallback, Some(FallbackReason::AssetMalformed));
            assert_eq!(info.drawing.view_box, VIEW_BOX);
            assert!(!info.drawing.shapes.is_empty());
        });
        view.update(cx, |host, cx| {
            host.key = "kubernetes";
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            measured.borrow().expect("malformed bounds").size,
            baseline_bounds.size
        );

        // Restore default catalog and verify recovery.
        cx.update(|window, cx| {
            reset_catalog(Some(window), cx);
            assert_eq!(cache_len(cx), 0);
            let info = resolve_visual_glyph("python", GlyphVariant::Full, cx);
            assert_eq!(info.resolved_key, "python");
            assert_eq!(info.accessible_name, "Python file");
            assert_eq!(info.fallback, None);
        });
    }

    #[gpui_kit::test]
    fn scale_factors_1x_and_2x_keep_identical_bounds_and_fallback_cleanly(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let measured = Rc::new(RefCell::new(None));
        let measured_ref = Rc::clone(&measured);
        let (view, cx) = cx.add_window_view(move |_, _| GlyphHost {
            key: "terminal",
            size: 40.0,
            selected: false,
            focused: false,
            measured_node_bounds: measured_ref,
        });

        let expected_size = measured.borrow().expect("initial bounds measured").size;
        assert_eq!(f32::from(expected_size.width), 56.0);
        assert_eq!(f32::from(expected_size.height), 56.0);

        let mut prev_cache_len = 0usize;
        for (scale, expected_bucket) in [(1.0_f32, 48_u16), (2.0_f32, 96_u16)] {
            cx.simulate_scale_factor_change(scale);
            cx.run_until_parked();
            let actual_scale = cx.update(|window, _| window.scale_factor());
            assert_eq!(
                actual_scale, scale,
                "simulated scale factor should apply to test window"
            );
            assert_eq!(scale_bucket(40.0 * actual_scale), expected_bucket);

            for key in ["terminal", "merge", "python", "kubernetes", "selection"] {
                view.update(cx, |host, cx| {
                    host.key = key;
                    cx.notify();
                });
                cx.run_until_parked();
                assert_eq!(
                    measured.borrow().expect("scaled bounds").size,
                    expected_size,
                    "logical node bounds drifted for `{key}` at {scale}x"
                );
            }

            let after_scale_len = cx.read(cache_len);
            assert!(
                after_scale_len > prev_cache_len,
                "expected distinct scale-bucketed cache entries at {scale}x (prev={prev_cache_len}, now={after_scale_len})"
            );
            prev_cache_len = after_scale_len;
        }

        // Verify removed & malformed asset fallbacks keep identical logical bounds at both 1x and 2x.
        for scale in [1.0_f32, 2.0_f32] {
            cx.simulate_scale_factor_change(scale);
            cx.update(|window, cx| {
                set_catalog(
                    icons::default_catalog()
                        .without_asset("python")
                        .with_malformed_asset("kubernetes"),
                    Some(window),
                    cx,
                );
                let removed = resolve_visual_glyph("python", GlyphVariant::Full, cx);
                assert_eq!(removed.resolved_key, "file");
                assert_eq!(removed.fallback, Some(FallbackReason::AssetUnavailable));
                let malformed = resolve_visual_glyph("kubernetes", GlyphVariant::Compact, cx);
                assert_eq!(malformed.resolved_key, "deployment");
                assert_eq!(malformed.fallback, Some(FallbackReason::AssetMalformed));
            });
            for key in ["python", "kubernetes"] {
                view.update(cx, |host, cx| {
                    host.key = key;
                    host.selected = true;
                    cx.notify();
                });
                cx.run_until_parked();
                assert_eq!(
                    measured.borrow().expect("fallback scaled bounds").size,
                    expected_size,
                    "fallback bounds drifted for `{key}` at {scale}x"
                );
            }
        }

        cx.update(|window, cx| {
            reset_catalog(Some(window), cx);
        });
    }

    #[gpui_kit::test]
    fn direct_path_builder_paints_every_glyph_without_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_view, cx) = cx.add_window_view(|_, _| PathPaintHost);
        for scale in [1.0_f32, 2.0_f32] {
            cx.simulate_scale_factor_change(scale);
            cx.run_until_parked();
        }
    }

    #[test]
    fn scale_buckets_are_monotonic_and_bounded() {
        assert_eq!(scale_bucket(12.0), 24);
        assert_eq!(scale_bucket(24.0), 24);
        assert_eq!(scale_bucket(32.0), 36);
        assert_eq!(scale_bucket(40.0), 48);
        assert_eq!(scale_bucket(80.0), 96);
        assert_eq!(scale_bucket(250.0), 128);
    }

    #[test]
    fn shape_rule_separates_framed_and_unframed_glyphs() {
        assert!(has_own_frame("terminal"));
        assert!(has_own_frame("selection"));
        assert!(has_own_frame("python"));
        assert!(!has_own_frame("merge"));
        assert!(!has_own_frame("branch"));
        assert!(!has_own_frame("kubernetes"));
    }
}
