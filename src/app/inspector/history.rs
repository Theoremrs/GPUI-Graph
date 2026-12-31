//! Virtualized History tab for the Git inspector drawer (§2, §3, §4, §6, §8).

use std::collections::HashSet;

use gpui_graph_canvas::CanvasPalette;
use gpui_graph_history::icons;
use gpui_graph_history::model::{Commit, ResolvedObject, Snapshot, strip_commit_key};
use gpui_graph_history::navigation::Lens;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex, v_virtual_list};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, px, rems,
};

use super::provenance::{
    evidence_kind_label, format_event_time, format_timestamp, short_oid, status_label,
};
use super::state::{
    minimal_reveal_scroll_y_uniform, reading_row_index_uniform, resolve_history_restore_scroll_y,
};
use crate::app::FleetApp;

const ROW_HEIGHT_REMS: f32 = 3.25;

impl FleetApp {
    /// Renders the virtualized History tab filling its parent height.
    pub(super) fn render_git_history(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let rows = self.graph.rows();
        let loc = self.git.location.clone();
        let rem_px = f32::from(window.rem_size());
        let row_h_px = (ROW_HEIGHT_REMS * rem_px).max(40.0);

        // Keep an O(1) Arc snapshot of the currently rendered rows and row height for key-based anchor().
        self.inspector.last_history_rows = rows.clone();
        self.inspector.last_history_rows_source = loc.source.clone();
        self.inspector.last_history_row_h = row_h_px;

        // Apply any pending key-based History restore or deliberate reveal before painting the list.
        if let Some(restore_anchor) = self.inspector.state.pending_history_restore.take() {
            let viewport_h = f32::from(self.inspector.history_scroll.bounds().size.height);
            if viewport_h <= 1.0 && restore_anchor.history_top_key.is_none() {
                let target_key = restore_anchor
                    .history_key
                    .as_deref()
                    .filter(|k| !k.is_empty())
                    .unwrap_or(loc.key.as_str());
                if let Some(ix) = rows.iter().position(|r| r == target_key) {
                    let target_y = (ix as f32 * row_h_px).max(0.0);
                    self.inspector.state.scrub.begin_programmatic(target_y);
                    if ix + 1 == rows.len() {
                        self.inspector.history_scroll.scroll_to_bottom();
                    } else {
                        self.inspector
                            .history_scroll
                            .scroll_to_item(ix, gpui_kit::ScrollStrategy::Center);
                    }
                }
            } else if let Some(target_y) = resolve_history_restore_scroll_y(
                &rows,
                &restore_anchor,
                &loc.key,
                row_h_px,
                viewport_h,
            ) {
                self.inspector.state.scrub.begin_programmatic(target_y);
                self.inspector
                    .history_scroll
                    .set_offset(gpui_kit::point(px(0.0), px(-target_y)));
            }
        } else if let Some(reveal_key) = self.inspector.state.pending_history_reveal_key.take()
            && let Some(ix) = rows.iter().position(|r| r == &reveal_key)
        {
            let current_y = (-f32::from(self.inspector.history_scroll.offset().y)).max(0.0);
            let viewport_h = f32::from(self.inspector.history_scroll.bounds().size.height);
            if viewport_h > 1.0 {
                if let Some(target_y) =
                    minimal_reveal_scroll_y_uniform(ix, rows.len(), row_h_px, current_y, viewport_h)
                {
                    self.inspector.state.scrub.begin_programmatic(target_y);
                    self.inspector
                        .history_scroll
                        .set_offset(gpui_kit::point(px(0.0), px(-target_y)));
                }
            } else {
                let target_y = (ix as f32 * row_h_px).max(0.0);
                self.inspector.state.scrub.begin_programmatic(target_y);
                if ix + 1 == rows.len() {
                    self.inspector.history_scroll.scroll_to_bottom();
                } else {
                    self.inspector
                        .history_scroll
                        .scroll_to_item(ix, gpui_kit::ScrollStrategy::Center);
                }
            }
        }

        let scope_bar = self.render_history_scope_bar(cx);
        let Some(snapshot) = self.git.source_arc(&loc.source) else {
            return v_flex()
                .size_full()
                .p(rems(0.75))
                .gap(rems(0.375))
                .text_color(palette.ink_muted)
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.ink)
                        .child("No repository open"),
                )
                .child("Open a local Git repository or load the offline Zed example.")
                .into_any_element();
        };

        if rows.is_empty() {
            self.inspector.mounted_history_rows.set(0);
            let empty_msg = match loc.lens {
                Lens::Commits => {
                    if loc.path.is_some() {
                        "No commits match the active path filter."
                    } else {
                        "No commits in this history window."
                    }
                }
                Lens::Decisions => gpui_graph_history::model::NO_LINKED_DECISIONS_MESSAGE,
            };
            return v_flex()
                .size_full()
                .children(scope_bar)
                .child(
                    v_flex()
                        .id(if loc.lens == Lens::Decisions {
                            "git-no-decisions"
                        } else {
                            "git-history-empty"
                        })
                        .role(Role::Status)
                        .aria_label(empty_msg)
                        .test_support()
                        .flex_1()
                        .p(rems(0.75))
                        .gap(rems(0.375))
                        .text_color(palette.ink_muted)
                        .child(empty_msg)
                        .when(loc.path.is_some() || loc.first_parent, |col| {
                            col.child(
                                Button::new("git-history-clear-scope")
                                    .xsmall()
                                    .outline()
                                    .label("Clear filters")
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.git_scope(false, None, window, cx);
                                    })),
                            )
                        }),
                )
                .into_any_element();
        }

        let cache = self
            .inspector
            .history_render_cache(&snapshot, rows.len(), row_h_px);
        let mainline = cache.mainline.clone();
        let short_len = cache.short_len;
        let item_sizes = cache.item_sizes.clone();

        let vlist = v_virtual_list(
            cx.entity(),
            "git-history-vlist",
            item_sizes,
            move |app, range, _window, cx| {
                app.inspector.mounted_history_rows.set(range.len());
                let palette = CanvasPalette::of(cx);
                let Some(snapshot) = app.git.source_arc(&app.git.location.source) else {
                    return Vec::new();
                };
                let selected_key = app.git.location.key.as_str();
                let preview_key = app.git.preview.as_deref();

                range
                    .filter_map(|ix| {
                        let key = rows.get(ix)?;
                        Some(app.render_history_row(
                            &snapshot,
                            key,
                            key == selected_key,
                            preview_key == Some(key.as_str()) && key != selected_key,
                            &mainline,
                            short_len,
                            &palette,
                            cx,
                        ))
                    })
                    .collect()
            },
        )
        .track_scroll(&self.inspector.history_scroll)
        .size_full();

        let scroll_handle = self.inspector.history_scroll.clone();
        v_flex()
            .flex_1()
            .min_h_0()
            .size_full()
            .children(scope_bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .on_scroll(cx.listener(|_app, _, window, cx| {
                        cx.stop_propagation();
                        cx.defer_in(window, |app, window, cx| {
                            app.sync_history_scrub(window, cx);
                        });
                    }))
                    .child(
                        div()
                            .id("git-history-scroll")
                            .role(Role::List)
                            .aria_label("History")
                            .test_support()
                            .track_focus(&self.inspector.history_focus)
                            .size_full()
                            .overflow_hidden()
                            .on_mouse_move(cx.listener(
                                |app, event: &gpui_kit::MouseMoveEvent, window, cx| {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        app.sync_history_scrub(window, cx);
                                    }
                                },
                            ))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|app, _, window, cx| {
                                    app.sync_history_scrub(window, cx);
                                }),
                            )
                            .on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
                                app.handle_history_key_down(event, window, cx);
                            }))
                            .child(vlist),
                    )
                    .vertical_scrollbar(&scroll_handle),
            )
            .into_any_element()
    }

    fn render_history_scope_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let loc = &self.git.location;
        if !loc.first_parent && loc.path.is_none() {
            return None;
        }
        let palette = CanvasPalette::of(cx);
        let first_parent = loc.first_parent;
        let path_opt = loc.path.clone();

        Some(
            h_flex()
                .id("git-history-scope")
                .test_support()
                .flex_shrink_0()
                .px(rems(0.625))
                .py(rems(0.25))
                .gap(rems(0.375))
                .border_b_1()
                .border_color(palette.hairline)
                .text_size(rems(0.6875))
                .text_color(palette.ink_muted)
                .when(first_parent, |bar| {
                    bar.child(
                        Button::new("git-scope-first-parent")
                            .xsmall()
                            .outline()
                            .label("First parent ×")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                let path = app.git.location.path.clone();
                                app.git_scope(false, path, window, cx);
                            })),
                    )
                })
                .when_some(path_opt, |bar, path| {
                    bar.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("Path: {path}")),
                    )
                    .child(
                        Button::new("git-scope-clear-path")
                            .xsmall()
                            .ghost()
                            .label("Clear")
                            .on_click(cx.listener(|app, _, window, cx| {
                                let fp = app.git.location.first_parent;
                                app.git_scope(fp, None, window, cx);
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_history_row(
        &self,
        snapshot: &Snapshot,
        key: &str,
        selected: bool,
        preview: bool,
        mainline: &HashSet<String>,
        short_len: usize,
        palette: &CanvasPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (glyph_key, primary, secondary, transition_tag, ref_tag, aria_desc) =
            match snapshot.resolve(key) {
                Some(ResolvedObject::Commit(commit)) => {
                    let resolved = icons::resolve_commit(snapshot, commit);
                    let title = if !commit.git_subject.is_empty() {
                        commit.git_subject.clone()
                    } else {
                        commit.label.clone()
                    };
                    let meta = format!(
                        "{} · {} · {}",
                        short_oid(&commit.oid, short_len),
                        commit.author_display,
                        format_timestamp(&commit.committed_at)
                    );
                    let transition = commit_transition_label(commit, mainline);
                    let ref_names = snapshot
                        .refs_for_commit(&commit.oid)
                        .into_iter()
                        .map(|r| r.short_name().to_owned())
                        .collect::<Vec<_>>();
                    let ref_badge = (!ref_names.is_empty()).then(|| ref_names.join(", "));
                    let mut aria = format!(
                        "Commit {}: {title}, by {}, source {}, {}",
                        short_oid(&commit.oid, short_len),
                        commit.author_display,
                        snapshot.repository,
                        resolved.accessible_name
                    );
                    if let Some(ref refs) = ref_badge {
                        aria.push_str(", refs ");
                        aria.push_str(refs);
                    }
                    if let Some(ref trans) = transition {
                        aria.push_str(", ");
                        aria.push_str(trans);
                    }
                    (resolved.key, title, meta, transition, ref_badge, aria)
                }
                Some(ResolvedObject::Evidence(ev)) => {
                    let resolved = icons::resolve_evidence(ev);
                    let kind_text = evidence_kind_label(&ev.evidence_kind());
                    let status_text = status_label(&ev.decision_status());
                    let time_text = format_event_time(&ev.at, &ev.at_kind);
                    let meta = format!("{kind_text} · {status_text} · {time_text}");
                    let source_tag = ev
                        .author
                        .as_deref()
                        .filter(|a| !a.is_empty())
                        .map(str::to_owned);
                    let origin = if !ev.source.is_empty() {
                        ev.source.as_str()
                    } else if !ev.provider.is_empty() {
                        ev.provider.as_str()
                    } else {
                        snapshot.repository.as_str()
                    };
                    let aria = format!(
                        "{kind_text} {}: {}, status {status_text}, source {origin}, {}",
                        ev.id, ev.label, resolved.accessible_name
                    );
                    (resolved.key, ev.label.clone(), meta, None, source_tag, aria)
                }
                Some(ResolvedObject::Passage(passage)) => {
                    let title = format!(
                        "{}:{}–{}",
                        passage.path, passage.lines_inclusive.0, passage.lines_inclusive.1
                    );
                    let meta = format!("Linked passage · {}", short_oid(&passage.oid, short_len));
                    let aria = format!("Linked passage {title}");
                    ("reference", title, meta, None, None, aria)
                }
                None => {
                    let short = strip_commit_key(key)
                        .map(|oid| short_oid(oid, short_len).to_owned())
                        .unwrap_or_else(|| key.to_owned());
                    (
                        "terminal",
                        short,
                        "Unavailable in current window".into(),
                        None,
                        None,
                        format!("Unavailable record {key}"),
                    )
                }
            };

        let tint = if selected {
            theme.blue
        } else {
            palette.ink_muted
        };
        let row_bg = if selected {
            theme.blue.opacity(0.12)
        } else if preview {
            theme.muted
        } else {
            theme.transparent
        };

        let key_owned = key.to_owned();
        let row_id = SharedString::from(format!("git-history-row-{key}"));

        h_flex()
            .id(row_id)
            .role(Role::ListItem)
            .aria_label(aria_desc)
            .aria_selected(selected)
            .when(selected, |row| row.aria_active_descendant())
            .test_support()
            .w_full()
            .h(rems(ROW_HEIGHT_REMS))
            .px(rems(0.625))
            .gap(rems(0.5))
            .items_center()
            .bg(row_bg)
            .border_b_1()
            .border_color(palette.hairline.opacity(0.45))
            .hover(|row| {
                row.bg(if selected {
                    theme.blue.opacity(0.16)
                } else {
                    theme.muted.opacity(0.7)
                })
            })
            .focus_visible(|row| row.border_1().border_color(theme.ring))
            .on_click(
                cx.listener(move |app, event: &gpui_kit::ClickEvent, window, cx| {
                    if app
                        .inspector
                        .state
                        .scrub
                        .accept_click(&key_owned, event.click_count())
                    {
                        app.select_git(&key_owned, true, window, cx);
                    }
                }),
            )
            .child(crate::git_art::glyph_tile(glyph_key, 18.0, tint))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems(0.125))
                    .child(
                        h_flex()
                            .gap(rems(0.375))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(0.75))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(palette.ink)
                                    .child(primary),
                            )
                            .when(preview, |line| {
                                line.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(rems(0.25))
                                        .rounded(rems(0.2))
                                        .bg(theme.blue.opacity(0.12))
                                        .text_size(rems(0.625))
                                        .text_color(theme.blue)
                                        .child("Preview"),
                                )
                            })
                            .when_some(ref_tag, |line, label| {
                                line.child(
                                    div()
                                        .flex_shrink_0()
                                        .max_w(rems(6.5))
                                        .truncate()
                                        .px(rems(0.25))
                                        .rounded(rems(0.2))
                                        .bg(theme.muted)
                                        .text_size(rems(0.625))
                                        .text_color(palette.ink_muted)
                                        .child(label),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(rems(0.375))
                            .items_center()
                            .text_size(rems(0.6875))
                            .text_color(palette.ink_muted)
                            .child(div().flex_1().min_w_0().truncate().child(secondary))
                            .when_some(transition_tag, |line, tag| {
                                line.child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .gap(rems(0.125))
                                        .items_center()
                                        .text_size(rems(0.625))
                                        .text_color(palette.ink_muted)
                                        .child(Icon::new(IconName::GitBranch).size(rems(0.625)))
                                        .child(tag),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    /// Synchronizes History scroll scrubbing to selection without feedback loops (§4).
    pub(super) fn sync_history_scrub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.graph.rows();
        if rows.is_empty() {
            return;
        }
        let rem_px = f32::from(window.rem_size());
        let row_h = (ROW_HEIGHT_REMS * rem_px).max(40.0);

        let scroll_y = (-f32::from(self.inspector.history_scroll.offset().y)).max(0.0);
        let max_scroll_y = f32::from(self.inspector.history_scroll.max_offset().y).max(0.0);
        let viewport_h = f32::from(self.inspector.history_scroll.bounds().size.height).max(row_h);

        let Some(ix) =
            reading_row_index_uniform(scroll_y, max_scroll_y, viewport_h, rows.len(), row_h)
        else {
            return;
        };
        let Some(candidate_key) = rows.get(ix) else {
            return;
        };

        self.inspector.state.last_history_reading_key = Some(candidate_key.clone());

        let committed_key = self.git.location.key.clone();
        if self
            .inspector
            .state
            .scrub
            .should_scrub(scroll_y, candidate_key, &committed_key)
        {
            // Genuine user scroll cancels any stale pending programmatic restore/reveal.
            self.inspector.state.pending_history_restore = None;
            self.inspector.state.pending_history_reveal_key = None;
            let key = candidate_key.clone();
            self.select_git(&key, false, window, cx);
        }
    }

    fn handle_history_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.platform
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
        {
            return;
        }
        let rows = self.graph.rows();
        if rows.is_empty() {
            return;
        }
        let current_ix = rows
            .iter()
            .position(|k| k == &self.git.location.key)
            .unwrap_or(rows.len().saturating_sub(1));

        match event.keystroke.key.as_str() {
            "up" => {
                let next_ix = current_ix.saturating_sub(1);
                if next_ix != current_ix {
                    let key = rows[next_ix].clone();
                    self.inspector.reveal(&rows, &key);
                    self.select_git(&key, false, window, cx);
                    cx.stop_propagation();
                }
            }
            "down" => {
                let next_ix = (current_ix + 1).min(rows.len().saturating_sub(1));
                if next_ix != current_ix {
                    let key = rows[next_ix].clone();
                    self.inspector.reveal(&rows, &key);
                    self.select_git(&key, false, window, cx);
                    cx.stop_propagation();
                }
            }
            "home" => {
                let key = rows[0].clone();
                self.inspector.reveal(&rows, &key);
                self.select_git(&key, false, window, cx);
                cx.stop_propagation();
            }
            "end" => {
                let key = rows[rows.len() - 1].clone();
                self.inspector.reveal(&rows, &key);
                self.select_git(&key, false, window, cx);
                cx.stop_propagation();
            }
            "enter" => {
                let key = rows[current_ix].clone();
                self.select_git(&key, true, window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

/// Computes the set of commit OIDs along the first-parent spine from `snapshot.tip`.
pub(super) fn first_parent_spine(snapshot: &Snapshot) -> HashSet<String> {
    let mut spine = HashSet::new();
    let mut cursor = snapshot.tip.as_str();
    let mut guard = snapshot.commits.len() + 1;
    while !cursor.is_empty() && guard > 0 {
        guard -= 1;
        if !spine.insert(cursor.to_owned()) {
            break;
        }
        let Some(commit) = snapshot.commit(cursor) else {
            break;
        };
        match commit.first_parent() {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    spine
}

fn commit_transition_label(commit: &Commit, mainline: &HashSet<String>) -> Option<String> {
    if commit.parents.len() > 1 {
        Some(format!("Merge ({})", commit.parents.len()))
    } else if !mainline.is_empty() && !mainline.contains(&commit.oid) {
        Some("Side branch".into())
    } else if commit.parents.is_empty() {
        Some("Root".into())
    } else {
        None
    }
}
