//! What someone can choose about Fleet, and the window they choose it in.
//!
//! Choices apply at once and are kept in one small file. A choice that cannot be read back falls
//! back to its default on its own.

use std::path::{Path, PathBuf};

use gpui_graph_canvas::ScrollGesture;
use gpui_kit::assets::IconName;
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState, ColorSelect};
use gpui_kit::component::setting::{
    SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{ActiveTheme as _, TitleBar, v_flex};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Global, Hsla,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, Rgba,
    SharedString, Styled as _, Subscription, Window, WindowBounds, WindowOptions, actions, div, px,
    size,
};
use serde_json::{Value, json};

use crate::app::StepBack;

actions!(fleet, [OpenSettings, CloseSettings]);

pub const WINDOW: (f32, f32) = (720.0, 420.0);

#[derive(Debug, Clone, PartialEq)]
pub struct Preferences {
    /// Light up the build queue in hand.
    pub highlight: bool,
    /// `None` is the theme's green, which differs between light and dark.
    pub highlight_color: Option<Hsla>,
    pub scroll: ScrollGesture,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            highlight: true,
            highlight_color: None,
            scroll: ScrollGesture::ByDevice,
        }
    }
}

const SCROLLING: [(ScrollGesture, &str, &str); 3] = [
    (ScrollGesture::ByDevice, "by-device", "Automatic"),
    (ScrollGesture::Pan, "pan", "Always pans"),
    (ScrollGesture::Zoom, "zoom", "Always zooms"),
];

fn key_of(scroll: ScrollGesture) -> &'static str {
    let found = SCROLLING.iter().find(|(gesture, ..)| *gesture == scroll);
    found.map_or("", |(_, key, _)| key)
}

fn scroll_from(key: &str) -> Option<ScrollGesture> {
    let found = SCROLLING.iter().find(|(_, known, _)| *known == key);
    found.map(|(gesture, ..)| *gesture)
}

impl Preferences {
    pub fn parse(text: &str) -> Self {
        let saved: Value = serde_json::from_str(text).unwrap_or_default();
        let default = Self::default();
        let words = |key: &str| saved[key].as_str();
        Self {
            highlight: saved["highlight_build_queue"]
                .as_bool()
                .unwrap_or(default.highlight),
            highlight_color: words("highlight_color")
                .and_then(|hex| Rgba::try_from(hex).ok())
                .map(|color| Hsla::from(color).alpha(1.0)),
            scroll: words("scrolling")
                .and_then(scroll_from)
                .unwrap_or(default.scroll),
        }
    }

    pub fn to_json(&self) -> String {
        let color = self.highlight_color.map(|color| {
            let Rgba { r, g, b, .. } = color.to_rgb();
            let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
            format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
        });
        let saved = json!({
            "highlight_build_queue": self.highlight,
            "highlight_color": color,
            "scrolling": key_of(self.scroll),
        });
        format!("{saved:#}\n")
    }
}

struct Current {
    preferences: Preferences,
    file: Option<PathBuf>,
}

impl Global for Current {}

#[derive(Default)]
struct SettingsWindow(Option<AnyWindowHandle>);

impl Global for SettingsWindow {}

/// Observe changes with this, after [`init`].
pub fn on_change<T: 'static>(
    cx: &mut Context<T>,
    mut changed: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global::<Current>(move |view, cx| changed(view, cx))
}

pub fn current(cx: &App) -> Preferences {
    cx.try_global::<Current>()
        .map_or_else(Preferences::default, |current| current.preferences.clone())
}

/// The colour of the build queue in hand, unless it is not to stand out.
pub fn highlight(cx: &App) -> Option<Hsla> {
    let preferences = current(cx);
    preferences.highlight.then(|| {
        preferences
            .highlight_color
            .unwrap_or_else(|| cx.theme().green)
    })
}

pub fn change(cx: &mut App, how: impl FnOnce(&mut Preferences)) {
    let mut preferences = current(cx);
    how(&mut preferences);
    let file = cx
        .try_global::<Current>()
        .and_then(|current| current.file.clone());
    if let Some(file) = &file
        && let Err(error) = save(file, &preferences)
    {
        eprintln!("fleet: could not save settings: {error}");
    }
    cx.set_global(Current { preferences, file });
}

fn save(file: &Path, preferences: &Preferences) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // Replaced in one step, so that a crash cannot leave half a file.
    let next = file.with_extension("json.new");
    std::fs::write(&next, preferences.to_json())?;
    std::fs::rename(next, file)
}

/// Where this user's choices are kept.
pub fn file() -> Option<PathBuf> {
    // An empty or relative one would leave files wherever Fleet was started.
    let folder = |name: &str| {
        let folder = PathBuf::from(std::env::var_os(name)?);
        folder.is_absolute().then_some(folder)
    };
    let settings = if cfg!(target_os = "macos") {
        folder("HOME")?.join("Library/Application Support/Fleet")
    } else if cfg!(windows) {
        folder("APPDATA")?.join("Fleet")
    } else {
        folder("XDG_CONFIG_HOME")
            .or_else(|| Some(folder("HOME")?.join(".config")))?
            .join("fleet")
    };
    Some(settings.join("settings.json"))
}

/// Read what was chosen before, and keep further choices in the same `file`. Without one, choices
/// last as long as the app.
pub fn init(file: Option<PathBuf>, cx: &mut App) {
    let saved = file
        .as_ref()
        .and_then(|file| std::fs::read_to_string(file).ok());
    cx.set_global(Current {
        preferences: saved.map_or_else(Preferences::default, |text| Preferences::parse(&text)),
        file,
    });
    cx.set_global(SettingsWindow::default());
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("cmd-w", CloseSettings, Some("FleetSettings")),
        KeyBinding::new("ctrl-w", CloseSettings, Some("FleetSettings")),
    ]);
    cx.on_action(|_: &OpenSettings, cx| open(cx));
}

/// Show the settings window, or bring it forward.
fn open(cx: &mut App) {
    if let Some(window) = cx.global::<SettingsWindow>().0
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let mut titlebar = TitleBar::title_bar_options();
    titlebar.title = Some("Settings".into());
    let bounds = Bounds::centered(None, size(px(WINDOW.0), px(WINDOW.1)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(520.0), px(320.0))),
        titlebar: Some(titlebar),
        ..TitleBar::window_options()
    };
    let opening = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| SettingsView::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opening.await {
            cx.update(|cx| cx.set_global(SettingsWindow(Some(window))));
        }
    })
    .detach();
}

pub struct SettingsView {
    focus: FocusHandle,
    pub color: Entity<ColorPickerState>,
    _changes: [Subscription; 2],
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shown = current(cx)
            .highlight_color
            .unwrap_or_else(|| cx.theme().green);
        let color = cx.new(|cx| ColorPickerState::new(window, cx).default_value(shown));
        let chosen = cx.subscribe(&color, |_, _, event: &ColorPickerEvent, cx| {
            let ColorPickerEvent::Change(color) = event;
            let color = color.map(|color| color.alpha(1.0));
            change(cx, |preferences| preferences.highlight_color = color);
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            focus,
            color,
            _changes: [chosen, on_change(cx, |_, cx| cx.notify())],
        }
    }

    fn build_queue_page(&self, cx: &App) -> SettingPage {
        let theme = cx.theme();
        let swatches = vec![
            theme.green,
            theme.cyan,
            theme.blue,
            theme.magenta,
            theme.yellow,
            theme.red,
        ];
        let color = self.color.clone();
        let reset = color.clone();
        let picker = SettingField::render(move |_, _, _| {
            ColorSelect::new(&color)
                .featured_colors(swatches.clone())
                .accessibility_label("Highlight color")
        })
        .on_reset(
            |cx| current(cx).highlight_color.is_some(),
            move |window, cx| {
                let green = cx.theme().green;
                reset.update(cx, |color, cx| color.set_value(green, window, cx));
                change(cx, |preferences| preferences.highlight_color = None);
            },
        );
        let switch = SettingField::switch(
            |cx| current(cx).highlight,
            |on, cx| change(cx, |preferences| preferences.highlight = on),
        );
        let mut group = SettingGroup::new().item(
            SettingItem::new("Highlight", switch.default_value(true))
                .description("Light up a machine and its builds while you look at its queue."),
        );
        if current(cx).highlight {
            group = group.item(
                SettingItem::new("Color", picker)
                    .description("Used for the outline and the connections."),
            );
        }
        SettingPage::new("Build queue")
            .icon(IconName::Hammer)
            .group(group)
    }

    fn canvas_page() -> SettingPage {
        let choices = SCROLLING
            .iter()
            .map(|(_, key, label)| (SharedString::from(*key), SharedString::from(*label)))
            .collect();
        SettingPage::new("Canvas").icon(IconName::Move).group(
            SettingGroup::new().item(
                SettingItem::new(
                    "Scrolling",
                    SettingField::dropdown(
                        choices,
                        |cx| key_of(current(cx).scroll).into(),
                        |key, cx| {
                            if let Some(scroll) = scroll_from(&key) {
                                change(cx, |preferences| preferences.scroll = scroll);
                            }
                        },
                    )
                    .default_value(key_of(ScrollGesture::ByDevice)),
                )
                .description("Automatic zooms with a mouse wheel and pans with a trackpad."),
            ),
        )
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("fleet-settings-window")
            .key_context("FleetSettings")
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(|_: &StepBack, window, _| window.remove_window())
            .on_action(|_: &CloseSettings, window, _| window.remove_window())
            .child(TitleBar::new().child(div().text_sm().child("Settings")))
            .child(
                div().flex_1().min_h_0().child(
                    Settings::new("fleet-settings")
                        .searchable(false)
                        .sidebar_width(px(176.0))
                        .page(self.build_queue_page(cx))
                        .page(Self::canvas_page()),
                ),
            )
    }
}
