//! Native Git workspace popovers, empty state, and status/recovery banners.

use gpui_graph_canvas::CanvasPalette;
use gpui_graph_history::local::{HeadState, RefKind};
use gpui_graph_history::navigation::RefreshOutcome;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rems,
};

use super::super::FleetApp;
use super::ActivePopover;

impl FleetApp {
    /// Human-readable label for the current Git source and ref in the single toolbar.
    pub(in super::super) fn git_source_label(&self) -> String {
        let Some(snap) = self.git.source() else {
            return "No repository".into();
        };
        let is_example = self.git.is_example_source(&snap.id);
        let name = if is_example {
            match snap.case_id.as_deref() {
                Some("selection") | None => "Zed example".to_owned(),
                Some(case) => format!("Zed example · {case}"),
            }
        } else if !snap.repository.is_empty() {
            snap.repository.clone()
        } else {
            snap.title.clone()
        };
        let ref_part = if let Some(head) = self.git.head_state(&snap.id) {
            match head {
                HeadState::Attached { ref_name, .. } => ref_name
                    .strip_prefix("refs/heads/")
                    .unwrap_or(ref_name)
                    .to_owned(),
                HeadState::Detached { oid } => {
                    let short = &oid[..oid.len().min(7)];
                    format!("detached {short}")
                }
                HeadState::Unborn { .. } => "unborn".to_owned(),
            }
        } else if !snap.selected_ref.is_empty() {
            snap.selected_ref
                .strip_prefix("refs/heads/")
                .unwrap_or(&snap.selected_ref)
                .to_owned()
        } else {
            String::new()
        };
        if ref_part.is_empty() {
            name
        } else {
            format!("{name} · {ref_part}")
        }
    }

    /// Compact source label for narrow toolbars (<= 1100 px), keeping the full label in `accessibility_label`.
    pub(in super::super) fn git_source_label_compact(&self) -> String {
        let Some(snap) = self.git.source() else {
            return "No repo".into();
        };
        let name = if self.git.is_example_source(&snap.id) {
            "Zed".to_owned()
        } else {
            let raw = if !snap.repository.is_empty() {
                snap.repository.as_str()
            } else {
                snap.title.as_str()
            };
            let short = raw.rsplit('/').next().unwrap_or(raw);
            if short.chars().count() > 14 {
                let mut s: String = short.chars().take(13).collect();
                s.push('…');
                s
            } else {
                short.to_owned()
            }
        };
        let ref_part = if let Some(head) = self.git.head_state(&snap.id) {
            match head {
                HeadState::Attached { ref_name, .. } => ref_name
                    .strip_prefix("refs/heads/")
                    .unwrap_or(ref_name)
                    .to_owned(),
                HeadState::Detached { oid } => oid[..oid.len().min(7)].to_owned(),
                HeadState::Unborn { .. } => "unborn".to_owned(),
            }
        } else if !snap.selected_ref.is_empty() {
            snap.selected_ref
                .strip_prefix("refs/heads/")
                .unwrap_or(&snap.selected_ref)
                .to_owned()
        } else {
            String::new()
        };
        if ref_part.is_empty() {
            name
        } else {
            let ref_short = if ref_part.chars().count() > 10 {
                let mut s: String = ref_part.chars().take(9).collect();
                s.push('…');
                s
            } else {
                ref_part
            };
            format!("{name} · {ref_short}")
        }
    }

    /// Empty, loading, or error center state when no Git repository/example is currently loaded.
    pub(in super::super) fn git_empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let (heading, detail, is_loading, is_error) = if self.git.loading {
            (
                "Opening Git repository…".to_owned(),
                "Reading refs and initial commit neighborhood in the background.".to_owned(),
                true,
                false,
            )
        } else if let Some(err) = self.git.error.as_deref() {
            (
                "Unable to open Git repository".to_owned(),
                err.to_owned(),
                false,
                true,
            )
        } else {
            (
                "Open a Git repository or the offline Zed example".to_owned(),
                "Read-only local history, merge comparisons, and linked decisions.".to_owned(),
                false,
                false,
            )
        };

        v_flex()
            .id("git-empty")
            .role(if is_error { Role::Alert } else { Role::Status })
            .aria_label(heading.clone())
            .size_full()
            .items_center()
            .justify_center()
            .gap(rems(0.75))
            .bg(palette.surface)
            .text_color(palette.ink)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .when(is_error, |d| d.text_color(theme.danger))
                    .child(heading),
            )
            .child(
                div()
                    .max_w(px(460.0))
                    .text_xs()
                    .text_color(palette.ink_muted)
                    .child(detail),
            )
            .when(!is_loading, |col| {
                col.child(
                    h_flex()
                        .gap(rems(0.5))
                        .child(
                            Button::new("git-open-repo")
                                .small()
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label("Open Repository…")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.prompt_open_repository(window, cx);
                                })),
                        )
                        .child(
                            Button::new("git-example")
                                .small()
                                .primary()
                                .icon(IconName::GitBranch)
                                .label("Zed example")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.open_example(window, cx);
                                })),
                        ),
                )
            })
            .test_support()
            .into_any_element()
    }

    /// Non-intrusive banner for errors, refresh outcomes, or active filters.
    pub(in super::super) fn git_status_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();

        let message = self
            .git
            .error
            .as_deref()
            .or(self.git.status_note.as_deref())?;
        let is_error = self.git.error.is_some();

        let recovery_action: Option<(SharedString, String)> = match &self.git.refresh_outcome {
            Some(RefreshOutcome::Removed {
                nearest_ancestor: Some(anc),
                ..
            }) => Some((SharedString::from("Go to surviving ancestor"), anc.clone())),
            Some(RefreshOutcome::OutsideCurrentHistory {
                verified_routes, ..
            }) if verified_routes.first().map(String::as_str) == Some("Clear path filter") => {
                Some((SharedString::from("Clear path filter"), String::new()))
            }
            _ => None,
        };

        Some(
            h_flex()
                .id("git-status-banner")
                .role(if is_error { Role::Alert } else { Role::Status })
                .aria_label(message.to_owned())
                .w_full()
                .px(rems(0.75))
                .py(rems(0.375))
                .gap(rems(0.5))
                .border_b_1()
                .border_color(theme.border)
                .bg(if is_error {
                    theme.danger.opacity(0.08)
                } else {
                    theme.muted
                })
                .text_xs()
                .text_color(palette.ink)
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .xsmall()
                        .text_color(if is_error {
                            theme.danger
                        } else {
                            palette.ink_muted
                        }),
                )
                .child(div().flex_1().truncate().child(message.to_owned()))
                .when_some(recovery_action, |bar, (label, target)| {
                    bar.child(
                        Button::new("git-status-recovery")
                            .xsmall()
                            .outline()
                            .label(label)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                if target.is_empty() {
                                    let fp = app.git.location.first_parent;
                                    app.git_scope(fp, None, window, cx);
                                } else {
                                    let src = app.git.location.source.clone();
                                    app.jump(&src, &target, None, window, cx);
                                }
                                app.git.status_note = None;
                                app.git.refresh_outcome = None;
                            })),
                    )
                })
                .child(
                    Button::new("git-status-dismiss")
                        .xsmall()
                        .ghost()
                        .accessibility_label("Dismiss notice")
                        .tooltip("Dismiss notice")
                        .icon(IconName::X)
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.git.error = None;
                            app.git.status_note = None;
                            cx.notify();
                        })),
                )
                .test_support()
                .into_any_element(),
        )
    }

    /// Render the active toolbar popover (Source/Ref selector, Overflow actions, or Compare picker).
    pub(in super::super) fn git_popover_overlay(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let which = self.git.active_popover?;
        let palette = CanvasPalette::of(cx);
        let (radius, border, popover_bg) = {
            let theme = cx.theme();
            (theme.radius, theme.border, theme.popover)
        };

        let panel = match which {
            ActivePopover::SourceMenu => self.source_menu_panel(cx),
            ActivePopover::OverflowMenu => self.overflow_menu_panel(cx),
            ActivePopover::ComparePicker => self.compare_picker_panel(cx),
        };

        let left_offset = match which {
            ActivePopover::SourceMenu => px(140.0),
            ActivePopover::OverflowMenu | ActivePopover::ComparePicker => px(320.0),
        };

        let popover_label = match which {
            ActivePopover::SourceMenu => "Repositories and refs",
            ActivePopover::OverflowMenu => "More Git actions",
            ActivePopover::ComparePicker => "Compare two revisions",
        };

        Some(
            div()
                .id("git-popover-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|app, _, _, cx| {
                        app.git.active_popover = None;
                        cx.notify();
                    }),
                )
                .child(
                    v_flex()
                        .id("git-popover-panel")
                        .role(Role::Menu)
                        .aria_label(popover_label)
                        .absolute()
                        .top(px(4.0))
                        .left(left_offset)
                        .w(px(280.0))
                        .max_h(px(460.0))
                        .overflow_y_scroll()
                        .p(rems(0.375))
                        .gap(rems(0.125))
                        .rounded(radius)
                        .border_1()
                        .border_color(border)
                        .bg(popover_bg)
                        .text_color(palette.ink)
                        .shadow_md()
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(panel)
                        .test_support(),
                )
                .into_any_element(),
        )
    }

    fn source_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let active_source = self.git.location.source.clone();
        let local_refs = self.git.local_refs(&active_source).to_vec();

        let mut list = v_flex()
            .gap(rems(0.125))
            .text_xs()
            .child(menu_heading("Sources", &palette))
            .child(
                Button::new("git-open-repo")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::FolderOpen)
                    .label("Open Repository…")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.prompt_open_repository(window, cx);
                    })),
            )
            .child(
                Button::new("git-example")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::GitBranch)
                    .label(if self.git.example_loaded {
                        "Zed example (loaded)"
                    } else {
                        "Zed example"
                    })
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.open_example(window, cx);
                    })),
            );

        if !self.git.sources.is_empty() {
            list = list.child(menu_heading("Open in workspace", &palette));
            for snap in &self.git.sources {
                let id = snap.id.clone();
                let selected = id == active_source;
                let tag = if self.git.is_example_source(&id) {
                    "Sample"
                } else {
                    "Local"
                };
                let label = if let Some(case) = &snap.case_id {
                    format!("Zed · {case} ({tag})")
                } else {
                    format!("{} ({tag})", snap.repository)
                };
                list = list.child(
                    Button::new(SharedString::from(format!("git-source-{id}")))
                        .small()
                        .ghost()
                        .w_full()
                        .selected(selected)
                        .aria_selected(selected)
                        .label(label)
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.git_switch_source(&id, window, cx);
                        })),
                );
            }
        }

        if !local_refs.is_empty() {
            list = list.child(menu_heading("Refs (read-only)", &palette));
            for git_ref in local_refs.into_iter().take(24) {
                let src = active_source.clone();
                let ref_name = git_ref.name.clone();
                let prefix = match git_ref.kind {
                    RefKind::LocalBranch => "branch",
                    RefKind::RemoteBranch => "remote",
                    RefKind::Tag => "tag",
                    RefKind::Other => "ref",
                };
                let label = format!("{} · {prefix}", git_ref.short_name);
                let btn_id = format!("git-ref-{}", git_ref.short_name);
                list = list.child(
                    Button::new(SharedString::from(btn_id))
                        .small()
                        .ghost()
                        .w_full()
                        .selected(git_ref.is_head)
                        .aria_selected(git_ref.is_head)
                        .label(label)
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.git_select_ref(&src, &ref_name, window, cx);
                        })),
                );
            }
        }

        list.into_any_element()
    }

    fn overflow_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let active_source = self.git.location.source.clone();
        let is_local = self.git.is_local_source(&active_source);
        let first_parent = self.git.location.first_parent;
        let has_path = self.git.location.path.is_some();
        let has_compare_base = self.git.location.compare_base.is_some();

        let mut list = v_flex()
            .gap(rems(0.125))
            .text_xs()
            .child(menu_heading("Navigation", &palette))
            .child(
                Button::new("git-back")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::ArrowLeft)
                    .label("Back (⌘[)")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.git.active_popover = None;
                        app.navigate_back(window, cx);
                    })),
            )
            .child(
                Button::new("git-forward")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::ArrowRight)
                    .label("Forward (⌘])")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.git.active_popover = None;
                        app.navigate_forward(window, cx);
                    })),
            )
            .child(menu_heading("History & Compare", &palette))
            .child(
                Button::new("git-first-parent")
                    .small()
                    .ghost()
                    .w_full()
                    .selected(first_parent)
                    .aria_selected(first_parent)
                    .label(if first_parent {
                        "First-parent only (on)"
                    } else {
                        "First-parent only"
                    })
                    .on_click(cx.listener(|app, _, window, cx| {
                        let next = !app.git.location.first_parent;
                        let path = app.git.location.path.clone();
                        app.git_scope(next, path, window, cx);
                    })),
            )
            .when(has_path, |list| {
                list.child(
                    Button::new("git-clear-path")
                        .small()
                        .ghost()
                        .w_full()
                        .icon(IconName::X)
                        .label("Clear file-history filter")
                        .on_click(cx.listener(|app, _, window, cx| {
                            let fp = app.git.location.first_parent;
                            app.git_scope(fp, None, window, cx);
                        })),
                )
            })
            .child(
                Button::new("git-compare-open")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::GitCompareArrows)
                    .label(if has_compare_base {
                        "Change comparison base…"
                    } else {
                        "Compare two revisions…"
                    })
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.git.active_popover = Some(ActivePopover::ComparePicker);
                        cx.notify();
                    })),
            );

        if is_local {
            let mut status_parts: Vec<String> = Vec::new();
            if self.git.has_more_commits(&active_source) {
                status_parts.push("Loading full history…".into());
            }
            if let Some(cov) = self.git.path_coverage(&active_source)
                && !cov.complete
            {
                status_parts.push(format!("Indexing paths ({})…", cov.indexed_commits));
            }
            let shallow = self.git.shallow_roots(&active_source).len();
            if shallow > 0 {
                status_parts.push(format!(
                    "Shallow boundary ({shallow} {})",
                    if shallow == 1 { "root" } else { "roots" }
                ));
            }
            if !status_parts.is_empty() {
                list = list.child(
                    div()
                        .px(rems(0.5))
                        .py(rems(0.25))
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(status_parts.join(" · ")),
                );
            }
            list = list.child(
                Button::new("git-refresh")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::RefreshCw)
                    .label("Refresh repository")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.git_refresh(window, cx);
                    })),
            );
        }

        if self.git.example_loaded {
            list = list.child(menu_heading("Zed example controls", &palette));
            if !self.git.example_replayed {
                list = list.child(
                    Button::new("git-replay-menu")
                        .small()
                        .ghost()
                        .w_full()
                        .icon(IconName::Play)
                        .label("Replay new HEAD")
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.replay_example(window, cx);
                        })),
                );
            } else {
                list = list.child(
                    Button::new("git-reset-menu")
                        .small()
                        .ghost()
                        .w_full()
                        .icon(IconName::RotateCcw)
                        .label("Reset example")
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.reset_example(window, cx);
                        })),
                );
            }
        }

        list = list
            .child(menu_heading("Evidence & Access", &palette))
            .child(
                Button::new("git-import-evidence")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::Upload)
                    .label("Import local evidence…")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.prompt_import_evidence(window, cx);
                    })),
            );

        if !active_source.is_empty() {
            let revoke_id = active_source;
            list = list.child(
                Button::new("git-revoke-source")
                    .small()
                    .ghost()
                    .w_full()
                    .icon(IconName::X)
                    .label("Revoke active source")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.git_revoke_source(&revoke_id, window, cx);
                    })),
            );
        }

        list.into_any_element()
    }

    fn compare_picker_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let current_oid = self.git.location.commit_oid().unwrap_or_default();
        let active_base = self.git.location.compare_base.as_deref();

        let mut list = v_flex()
            .gap(rems(0.125))
            .text_xs()
            .child(menu_heading("Compare active commit against", &palette))
            .child(
                Button::new("git-compare-default")
                    .small()
                    .ghost()
                    .w_full()
                    .selected(active_base.is_none())
                    .aria_selected(active_base.is_none())
                    .label("Default parent")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.git_compare_revisions(None, window, cx);
                    })),
            );

        if let Some(snap) = self.git.source() {
            for commit in snap.commits.iter().rev().take(20) {
                if commit.oid == current_oid {
                    continue;
                }
                let oid = commit.oid.clone();
                let short = commit.short_oid(7);
                let selected = active_base == Some(oid.as_str());
                let subject = if commit.git_subject.len() > 32 {
                    format!("{}…", &commit.git_subject[..31])
                } else {
                    commit.git_subject.clone()
                };
                list = list.child(
                    Button::new(SharedString::from(format!("git-compare-{short}")))
                        .small()
                        .ghost()
                        .w_full()
                        .selected(selected)
                        .aria_selected(selected)
                        .label(format!("{short} · {subject}"))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.git_compare_revisions(Some(oid.clone()), window, cx);
                        })),
                );
            }
        }

        list.into_any_element()
    }
}

fn menu_heading(text: &'static str, palette: &CanvasPalette) -> gpui_kit::Div {
    div()
        .px(rems(0.5))
        .pt(rems(0.375))
        .pb(rems(0.125))
        .text_size(rems(0.6875))
        .font_semibold()
        .text_color(palette.ink_muted)
        .child(text)
}
