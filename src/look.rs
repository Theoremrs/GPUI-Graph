//! Typeface, icon weight, state colours and small charts shared by the cards and the detail pane.

use std::borrow::Cow;

use gpui_graph_canvas::CanvasPalette;
use gpui_kit::assets::{AllAssets, IconName};
use gpui_kit::component::{ActiveTheme as _, Icon, Theme, ThemeMode, h_flex};
use gpui_kit::{
    AnyElement, App, AssetSource, Font, Hsla, IntoElement, ParentElement as _, PathBuilder, Result,
    SharedString, Styled as _, Window, canvas, div, font, point, px, rems,
};

use crate::telemetry::{Health, Kind, Level, Thresholds};

pub const TYPEFACE: &str = "IBM Plex Sans";

/// The kit's Lucide icons, drawn with a thinner line. The glyphs themselves are unchanged.
pub struct ThinIcons;

impl AssetSource for ThinIcons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let Some(bytes) = AllAssets.load(path)? else {
            return Ok(None);
        };
        match std::str::from_utf8(&bytes) {
            Ok(svg) if path.ends_with(".svg") && svg.contains(r#"stroke-width="2""#) => {
                let thin = svg.replace(r#"stroke-width="2""#, r#"stroke-width="1.5""#);
                Ok(Some(Cow::Owned(thin.into_bytes())))
            }
            _ => Ok(Some(bytes)),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

/// Use IBM Plex Sans for every role, numbers and code included.
pub fn set_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    Theme::change(mode, window, cx);
    let theme = Theme::global_mut(cx);
    theme.font_family = TYPEFACE.into();
    theme.mono_font_family = TYPEFACE.into();
}

/// Whether text really is set in [`TYPEFACE`], rather than in what the system fell back to.
pub fn typeface_is_installed(cx: &App) -> bool {
    let text = cx.text_system();
    let family = |name: &str| -> Font { font(SharedString::from(name.to_string())) };
    text.all_font_names().iter().any(|name| name == TYPEFACE)
        && text.resolve_font(&family(TYPEFACE)) != text.resolve_font(&family(".SystemUIFont"))
}

pub fn level_color(level: Option<Level>, cx: &App) -> Hsla {
    let theme = cx.theme();
    match level {
        None => theme.muted_foreground,
        Some(Level::Ok) => theme.green,
        Some(Level::Busy) => theme.yellow,
        Some(Level::Strained) => strained(cx),
        Some(Level::Critical) => theme.red,
    }
}

/// Orange, between the theme's "busy" yellow and "critical" red.
pub fn strained(cx: &App) -> Hsla {
    let theme = cx.theme();
    theme.yellow.blend(theme.red.opacity(0.45))
}

pub const fn machine_icon(kind: Kind) -> IconName {
    match kind {
        Kind::Laptop => IconName::Laptop,
        Kind::Desktop => IconName::Computer,
        Kind::Server => IconName::Server,
        Kind::Runner => IconName::Container,
        Kind::Rig => IconName::Cpu,
    }
}

/// Thin glyph on a tinted plate.
pub fn plate(icon: IconName, tint: Hsla, size: f32) -> AnyElement {
    h_flex()
        .size(rems(size))
        .flex_shrink_0()
        .justify_center()
        .rounded(rems(size * 0.25))
        .bg(tint.opacity(0.13))
        .child(Icon::new(icon).size(rems(size * 0.66)).text_color(tint))
        .into_any_element()
}

/// The verdict in words, with bars that repeat it for anyone who cannot rely on colour.
pub fn verdict(health: &Health, cx: &App) -> AnyElement {
    let color = level_color(health.level, cx);
    let lit = health.level.map_or(0, |level| level as usize + 1);
    let quiet = matches!(health.level, None | Some(Level::Ok));
    let ink = if quiet {
        CanvasPalette::of(cx).ink_muted
    } else {
        cx.theme().foreground.blend(color.opacity(0.35))
    };
    h_flex()
        .gap(rems(0.25))
        .h(rems(1.0))
        .text_size(rems(0.6875))
        .text_color(ink)
        .child(
            h_flex()
                .h(rems(0.5625))
                .items_end()
                .gap(rems(0.09))
                .children((0..4).map(|bar| {
                    div()
                        .w(rems(0.14))
                        .h(rems(0.17 + bar as f32 * 0.13))
                        .rounded(rems(0.05))
                        .bg(if bar < lit {
                            color
                        } else {
                            color.opacity(0.25)
                        })
                })),
        )
        .child(health.label())
        .into_any_element()
}

/// How one history is drawn.
#[derive(Clone, Copy)]
pub struct Trace {
    pub height: f32,
    pub thresholds: Thresholds,
    /// Drawn neutral and dashed, because an estimate says nothing about health.
    pub estimated: bool,
    /// Mark where "strained" begins.
    pub limit: bool,
    /// Plot what is left instead of what is used, so the line moves with an "available" figure.
    /// Colour still follows use: a low line is a strained one.
    pub remaining: bool,
}

impl Trace {
    pub fn plotted(&self, used: f32) -> f32 {
        if self.remaining { 100.0 - used } else { used }
    }
}

/// The last 15 minutes of a share in use, from 0% (bottom) to 100% (top). Gaps stay gaps.
pub fn sparkline(history: &[Option<f32>], trace: Trace, cx: &App) -> impl IntoElement + use<> {
    let neutral = CanvasPalette::of(cx).ink_muted;
    let base = CanvasPalette::of(cx).hairline;
    let limit_color = strained(cx);
    let color_of = {
        let levels = [Level::Ok, Level::Busy, Level::Strained, Level::Critical]
            .map(|level| level_color(Some(level), cx));
        move |value: f32| {
            if trace.estimated {
                neutral
            } else {
                levels[trace.thresholds.level(value) as usize]
            }
        }
    };
    let history = history.to_vec();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let unit = f32::from(window.rem_size()) / 16.0;
            let (left, bottom) = (bounds.left(), bounds.bottom());
            let step = bounds.size.width / (history.len().max(2) - 1) as f32;
            let at = |ix: usize, value: f32| {
                let rise = bounds.size.height * (trace.plotted(value) / 100.0) * 0.94;
                point(left + step * ix as f32, bottom - rise)
            };
            let mut rule = |y, color: Hsla, dashed: bool| {
                let mut line = PathBuilder::stroke(px(unit));
                if dashed {
                    line = line.dash_array(&[px(2.0 * unit), px(3.0 * unit)]);
                }
                line.move_to(point(left, y));
                line.line_to(point(bounds.right(), y));
                if let Ok(path) = line.build() {
                    window.paint_path(path, color);
                }
            };
            rule(bottom, base, false);
            if trace.limit {
                rule(
                    at(0, trace.thresholds.strained()).y,
                    limit_color.opacity(0.7),
                    true,
                );
            }
            let ending = history.iter().rev().find_map(|value| *value);
            let fill =
                color_of(ending.unwrap_or(0.0)).opacity(if trace.estimated { 0.06 } else { 0.12 });
            // Runs of one colour, each starting on the last point of the one before.
            let mut ix = 0;
            while ix + 1 < history.len() {
                let Some(first) = history[ix] else {
                    ix += 1;
                    continue;
                };
                let mut points = vec![at(ix, first)];
                let mut color = None;
                while let Some(Some(value)) = history.get(ix + 1).copied() {
                    let next = color_of(value);
                    if color.is_some_and(|color| color != next) {
                        break;
                    }
                    color = Some(next);
                    ix += 1;
                    points.push(at(ix, value));
                }
                let Some(color) = color else {
                    ix += 1;
                    continue;
                };
                let mut area = PathBuilder::fill();
                area.move_to(point(points[0].x, bottom));
                points.iter().for_each(|p| area.line_to(*p));
                area.line_to(point(points[points.len() - 1].x, bottom));
                area.close();
                if let Ok(path) = area.build() {
                    window.paint_path(path, fill);
                }
                let mut line = PathBuilder::stroke(px(1.25 * unit));
                if trace.estimated {
                    line = line.dash_array(&[px(3.0 * unit), px(2.5 * unit)]);
                }
                line.move_to(points[0]);
                points[1..].iter().for_each(|p| line.line_to(*p));
                if let Ok(path) = line.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .w_full()
    .h(rems(trace.height))
}
