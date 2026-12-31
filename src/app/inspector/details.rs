//! Details tab for commits, decisions/evidence, linked passages, interactive changed folders,
//! parent comparison, explicit two-revision comparison, and inline unified diffs (§2–§4, §6–§8).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_graph_canvas::CanvasPalette;
use gpui_graph_history::icons;
use gpui_graph_history::model::{
    Commit, Comparison, DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE, Evidence, FileChangeKind,
    NO_LINKED_DECISIONS_MESSAGE, ParentStatus, Passage, ResolvedObject, Snapshot, commit_key,
    proposal_commit_gap,
};
use gpui_graph_history::navigation::RefreshOutcome;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, ElementExt as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, Bounds, Context, Div, ElementId, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, point,
    prelude::FluentBuilder as _, px, rems,
};

use super::diff::{
    DiffLineKind, FileTreeRow, ParsedFileDiff, build_visible_file_tree, find_file_diff,
    parse_unified_diff,
};
use super::provenance::{
    LinkedPassageView, evidence_kind_label, format_event_time, format_timestamp,
    missing_reason_note, passage_state_note, relation_label, resolve_linked_passage, short_oid,
    source_provenance_label, status_label, target_summary,
};
use super::state::{MeasuredBlock, resolve_restore_scroll_y};
use crate::app::FleetApp;

impl FleetApp {
    /// Renders the Details tab filling its parent height, preserving scroll anchors across refreshes.
    pub(super) fn render_git_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let (display_key_ref, is_preview) = self.git.active_display_key();
        let display_key = display_key_ref.to_owned();
        let source_id = self.git.location.source.clone();

        // Update tracked identity only for committed selections (never let hover preview clobber it).
        if !is_preview {
            let committed_pair = (source_id.clone(), display_key.clone());
            if self.inspector.state.last_committed_details_key.as_ref() != Some(&committed_pair) {
                self.inspector.state.last_committed_details_key = Some(committed_pair);
                self.inspector.state.active_source = source_id.clone();
                self.inspector.state.active_key = display_key.clone();
                self.inspector.bump_details_restore_gen();
                // Restore saved scroll position if we have a pending anchor for this key, or reset only
                // when switching to a genuinely different record with no pending restore.
                if let Some(pending) = self.inspector.state.pending_details_restore.as_ref() {
                    if pending.details_key.as_deref() == Some(display_key.as_str()) {
                        let y = pending.details_scroll_y.max(0.0);
                        self.inspector
                            .details_scroll
                            .set_offset(point(px(0.0), px(-y)));
                    } else {
                        // Drop stale pending restore targeting a previous commit.
                        self.inspector.state.pending_details_restore = None;
                        self.inspector
                            .details_scroll
                            .set_offset(point(px(0.0), px(0.0)));
                    }
                } else if let Some(saved) = self.inspector.state.record(&source_id, &display_key) {
                    let y = saved.saved_scroll_y.max(0.0);
                    self.inspector
                        .details_scroll
                        .set_offset(point(px(0.0), px(-y)));
                } else {
                    self.inspector
                        .details_scroll
                        .set_offset(point(px(0.0), px(0.0)));
                }
            }
        }

        // Clear per-frame measured blocks before rebuilding the block list.
        self.inspector.measured_blocks.borrow_mut().clear();

        let snapshot = self.git.source_arc(&source_id);
        let scroll_handle = self.inspector.details_scroll.clone();
        let blocks = self.inspector.measured_blocks.clone();

        let mut content = v_flex()
            .w_full()
            .px(rems(0.75))
            .py(rems(0.5))
            .gap(rems(0.625));

        if is_preview {
            content = content.child(
                h_flex()
                    .id("git-details-preview")
                    .role(Role::Status)
                    .aria_label("Preview mode: click node to open and keep scroll state")
                    .test_support()
                    .px(rems(0.5))
                    .py(rems(0.25))
                    .gap(rems(0.375))
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().blue.opacity(0.10))
                    .text_size(rems(0.6875))
                    .text_color(cx.theme().blue)
                    .child(Icon::new(IconName::Eye).size(rems(0.75)))
                    .child("Preview · click node to open and keep scroll state"),
            );
        }

        if let Some(err) = self.git.error.clone() {
            content = content.child(
                v_flex()
                    .id("git-details-error")
                    .role(Role::Alert)
                    .aria_label(format!("Repository read issue: {err}"))
                    .test_support()
                    .p(rems(0.5))
                    .gap(rems(0.25))
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().red.opacity(0.10))
                    .text_color(palette.ink)
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.theme().red)
                            .child("Repository read issue"),
                    )
                    .child(err),
            );
        }

        if let Some(outcome) = self.git.refresh_outcome.clone() {
            content = content.children(self.render_refresh_outcome(&outcome, cx));
        }

        if self.git.loading && snapshot.is_some() {
            content = content.child(
                h_flex()
                    .id("git-details-loading")
                    .role(Role::Status)
                    .aria_label("Refreshing details")
                    .test_support()
                    .gap(rems(0.375))
                    .items_center()
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(Spinner::new().xsmall())
                    .child("Refreshing details…"),
            );
        }

        match snapshot.as_deref() {
            None => {
                content = content.child(
                    v_flex()
                        .id("git-details-empty")
                        .test_support()
                        .gap(rems(0.25))
                        .text_color(palette.ink_muted)
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.ink)
                                .child(if self.git.loading {
                                    "Loading repository…"
                                } else {
                                    "Nothing selected"
                                }),
                        )
                        .child("Select a commit or decision from the graph, History, or Search."),
                );
            }
            Some(snap) => match snap.resolve(&display_key) {
                Some(ResolvedObject::Commit(commit)) => {
                    content = self.append_commit_details(
                        content,
                        snap,
                        commit,
                        &display_key,
                        is_preview,
                        &scroll_handle,
                        &blocks,
                        window,
                        cx,
                    );
                }
                Some(ResolvedObject::Evidence(ev)) => {
                    content = self.append_evidence_details(
                        content,
                        snap,
                        ev,
                        &display_key,
                        is_preview,
                        &scroll_handle,
                        &blocks,
                        window,
                        cx,
                    );
                }
                Some(ResolvedObject::Passage(passage)) => {
                    content = self.append_passage_details(
                        content,
                        snap,
                        passage,
                        &scroll_handle,
                        &blocks,
                        cx,
                    );
                }
                None => {
                    content = content.child(self.render_outside_or_missing(&display_key, cx));
                }
            },
        }

        // If a restore anchor for the currently displayed record is pending, refine scroll position
        // once blocks have been measured — guarded by generation so newer scrolls/navigations win.
        if !is_preview
            && let Some(pending) = self.inspector.state.pending_details_restore.take()
            && pending.details_key.as_deref() == Some(display_key.as_str())
        {
            let blocks_ref = self.inspector.measured_blocks.clone();
            let handle_ref = self.inspector.details_scroll.clone();
            let gen_ref = self.inspector.details_restore_gen.clone();
            let expected_gen = gen_ref.get();
            window.on_next_frame(move |_window, _cx| {
                if gen_ref.get() != expected_gen {
                    return;
                }
                let measured = blocks_ref.borrow();
                if !measured.is_empty() {
                    let target_y = resolve_restore_scroll_y(&measured, &pending);
                    let cur_y = (-f32::from(handle_ref.offset().y)).max(0.0);
                    if (target_y - cur_y).abs() > 1.0 {
                        handle_ref.set_offset(point(px(0.0), px(-target_y)));
                    }
                }
            });
        }

        // Outer non-scrolling relative wrapper holds the viewport-pinned scrollbar and stops
        // wheel propagation to the canvas/History AFTER `git-details-scroll` consumes the wheel event.
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_hidden()
            .on_scroll(cx.listener(|app, _, window, cx| {
                // Scrolling Details must never advance History or pan the canvas (§4),
                // and a manual user scroll cancels any pending programmatic restore.
                cx.stop_propagation();
                app.inspector.state.pending_details_restore = None;
                app.inspector.bump_details_restore_gen();
                cx.defer_in(window, |app, _, _| {
                    app.inspector.capture_current_details_position();
                });
            }))
            .child(
                div()
                    .id("git-details-scroll")
                    .role(Role::Region)
                    .aria_label("Details")
                    .test_support()
                    .track_focus(&self.inspector.details_focus)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.inspector.details_scroll)
                    .child(content),
            )
            .vertical_scrollbar(&scroll_handle)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn append_commit_details(
        &mut self,
        mut col: Div,
        snapshot: &Snapshot,
        commit: &Commit,
        display_key: &str,
        is_preview: bool,
        scroll_handle: &ScrollHandle,
        blocks: &Rc<RefCell<Vec<MeasuredBlock>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let resolved = icons::resolve_commit(snapshot, commit);
        let source_id = snapshot.id.clone();
        let short_len = self.inspector.cached_short_len(snapshot);
        let rec_state = self
            .inspector
            .state
            .record(&source_id, display_key)
            .cloned()
            .unwrap_or_default();

        // 1. Header block
        let subject = if !commit.git_subject.is_empty() {
            commit.git_subject.clone()
        } else {
            commit.label.clone()
        };
        let message_body = commit_body(&commit.message, &subject);
        let refs = snapshot.refs_for_commit(&commit.oid);
        let pinned = self.git.location.pinned;

        let header = v_flex()
            .gap(rems(0.375))
            .child(
                h_flex()
                    .items_start()
                    .gap(rems(0.5))
                    .child(crate::git_art::glyph_tile(resolved.key, 26.0, theme.blue))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(rems(0.125))
                            .child(
                                div()
                                    .text_size(rems(0.875))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.ink)
                                    .child(subject),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.6875))
                                    .text_color(palette.ink_muted)
                                    .child(source_provenance_label(snapshot)),
                            ),
                    )
                    .when(!is_preview, |row| {
                        row.child(
                            Button::new("git-details-pin")
                                .xsmall()
                                .ghost()
                                .selected(pinned)
                                .toggled(pinned)
                                .accessibility_label(if pinned {
                                    "Unpin Details"
                                } else {
                                    "Pin Details"
                                })
                                .icon(Icon::new(IconName::Pin).size(rems(0.75)))
                                .tooltip(if pinned {
                                    "Unpin Details (allow hover preview)"
                                } else {
                                    "Pin Details"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.git.location.pinned = !app.git.location.pinned;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            // Copyable full OID + refs
            .child(
                h_flex()
                    .gap(rems(0.375))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(0.6875))
                            .text_color(palette.ink_muted)
                            .child(commit.oid.clone()),
                    )
                    .child(
                        Clipboard::new("git-copy-oid")
                            .xsmall()
                            .value(commit.oid.clone())
                            .accessibility_label("Copy full commit ID")
                            .tooltip("Copy full commit ID")
                            .on_copied({
                                let oid_copy = commit.oid.clone();
                                let src_copy = source_id.clone();
                                let entity = cx.entity().downgrade();
                                move |_val, _window, cx| {
                                    let _ = entity.update(cx, |app, cx| {
                                        app.inspector.last_copied = Some(oid_copy.clone());
                                        app.inspector.last_copied_source = Some(src_copy.clone());
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            )
            .when(!refs.is_empty(), |block| {
                block.child(
                    h_flex()
                        .flex_wrap()
                        .gap(rems(0.25))
                        .children(refs.iter().map(|r| {
                            let ref_glyph = if r.name.starts_with("refs/tags/") {
                                "tag"
                            } else {
                                "branch"
                            };
                            h_flex()
                                .px(rems(0.375))
                                .py(rems(0.125))
                                .gap(rems(0.25))
                                .rounded(rems(0.25))
                                .bg(theme.muted)
                                .text_size(rems(0.6875))
                                .text_color(palette.ink)
                                .child(crate::git_art::glyph(ref_glyph, 11.0, palette.ink_muted))
                                .child(r.short_name().to_owned())
                        })),
                )
            })
            // Author & timestamps (authored vs committed kept distinct)
            .child(
                v_flex()
                    .gap(rems(0.125))
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(format!(
                        "Author: {} · Committed {}",
                        commit.author_display,
                        format_timestamp(&commit.committed_at)
                    ))
                    .when(
                        !commit.authored_at.is_empty() && commit.authored_at != commit.committed_at,
                        |meta| {
                            meta.child(format!(
                                "Authored {}",
                                format_timestamp(&commit.authored_at)
                            ))
                        },
                    ),
            )
            // Deterministic icon resolution readout (§6)
            .child(self.render_icon_reason_row(
                &source_id,
                display_key,
                resolved.key,
                resolved.accessible_name,
                &resolved.reason,
                rec_state.show_icon_reason,
                cx,
            ))
            .when_some(message_body, |block, body| {
                block.child(
                    div()
                        .pt(rems(0.25))
                        .text_size(rems(0.75))
                        .line_height(rems(1.125))
                        .text_color(palette.ink)
                        .child(body),
                )
            });

        col = col.child(measure_block(
            header,
            "header".into(),
            None,
            None,
            scroll_handle,
            blocks,
        ));

        // 2. Ordered parents, parent picker & explicit two-revision compare (§3, §8, Test D)
        let parents_section = self.render_parents_and_compare(
            snapshot,
            commit,
            display_key,
            short_len,
            &rec_state,
            cx,
        );
        col = col.child(measure_block(
            parents_section,
            "parents".into(),
            None,
            None,
            scroll_handle,
            blocks,
        ));

        // 3. Linked passage (§1, §7)
        if let Some(lp) = resolve_linked_passage(snapshot, display_key) {
            let passage_el = self.render_linked_passage(&lp, cx);
            col = col.child(measure_block(
                passage_el,
                format!("passage:{}", lp.passage_id),
                None,
                None,
                scroll_handle,
                blocks,
            ));
        }

        // 4. Related evidence / decisions (bidirectional + explicit empty message)
        let evidence_section = self.render_related_links(snapshot, display_key, true, cx);
        col = col.child(measure_block(
            evidence_section,
            "evidence".into(),
            None,
            None,
            scroll_handle,
            blocks,
        ));

        // 5. Changed files (interactive folder tree) + inline local diffs
        col = self.append_changed_files_blocks(
            col,
            snapshot,
            commit,
            display_key,
            short_len,
            &rec_state.collapsed_folders,
            scroll_handle,
            blocks,
            window,
            cx,
        );

        col
    }

    fn render_parents_and_compare(
        &self,
        snapshot: &Snapshot,
        commit: &Commit,
        display_key: &str,
        short_len: usize,
        rec_state: &super::state::RecordViewState,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let active_parent = self
            .git
            .location
            .parent
            .as_deref()
            .or_else(|| commit.first_parent());
        let compare_base = self.git.location.compare_base.clone();
        let source_id = snapshot.id.clone();
        let key_for_toggle = display_key.to_owned();
        let key_for_swap = display_key.to_owned();
        let src_for_swap = source_id.clone();

        let mut section = v_flex()
            .gap(rems(0.375))
            .pt(rems(0.375))
            .border_t_1()
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .items_center()
                    .gap(rems(0.375))
                    .child(
                        div()
                            .flex_1()
                            .text_size(rems(0.6875))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.ink_muted)
                            .child(if commit.parents.is_empty() {
                                "Root commit"
                            } else if commit.parents.len() == 1 {
                                "Parent"
                            } else {
                                "Ordered parents"
                            }),
                    )
                    .child(
                        Button::new("git-compare-toggle")
                            .xsmall()
                            .outline()
                            .selected(rec_state.compare_open || compare_base.is_some())
                            .aria_expanded(rec_state.compare_open)
                            .label(if compare_base.is_some() {
                                "Comparing…"
                            } else {
                                "Compare…"
                            })
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.inspector.ensure_compare_input(window, cx);
                                let rec =
                                    app.inspector.state.record_mut(&source_id, &key_for_toggle);
                                rec.compare_open = !rec.compare_open;
                                cx.notify();
                            })),
                    ),
            );

        if commit.parents.is_empty() {
            section = section.child(
                div()
                    .text_size(rems(0.75))
                    .text_color(palette.ink_muted)
                    .child("No parents · compares against empty tree"),
            );
        } else {
            for (ix, parent_oid) in commit.parents.iter().enumerate() {
                let short = short_oid(parent_oid, short_len).to_owned();
                let is_active_cmp =
                    compare_base.is_none() && active_parent == Some(parent_oid.as_str());
                let status = snapshot.classify_parent(parent_oid);
                let parent_cmp = commit.comparison_for(parent_oid);
                let cmp_hint = parent_cmp.map(|c| {
                    if c.identical_trees == Some(true) || c.is_empty_diff() {
                        "0 files".to_owned()
                    } else {
                        let count = c.paths.len();
                        format!("{count} {}", if count == 1 { "file" } else { "files" })
                    }
                });

                let parent_oid_pick = parent_oid.clone();
                let parent_oid_jump = parent_oid.clone();

                let mut row = h_flex().gap(rems(0.25)).items_center();

                // Parent comparison selector (especially critical for merges like fb3a190 in Test D!)
                row = row.child(
                    Button::new(SharedString::from(format!("git-parent-{short}")))
                        .xsmall()
                        .ghost()
                        .selected(is_active_cmp)
                        .aria_selected(is_active_cmp)
                        .label(match &cmp_hint {
                            Some(hint) => format!("P{} {short} ({hint})", ix + 1),
                            None => format!("P{} {short}", ix + 1),
                        })
                        .tooltip(format!("Compare against parent {} ({parent_oid})", ix + 1))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.git_compare_revisions(None, window, cx);
                            app.git_parent(&parent_oid_pick, window, cx);
                        })),
                );

                match status {
                    ParentStatus::InWindow(parent_commit) => {
                        let parent_title = if !parent_commit.label.is_empty() {
                            parent_commit.label.clone()
                        } else {
                            parent_commit.git_subject.clone()
                        };
                        row = row
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(0.6875))
                                    .text_color(palette.ink_muted)
                                    .child(parent_title),
                            )
                            .child(
                                Button::new(SharedString::from(format!("git-parent-jump-{short}")))
                                    .xsmall()
                                    .ghost()
                                    .icon(Icon::new(IconName::ArrowUpRight).size(rems(0.75)))
                                    .tooltip(format!("Open parent commit {short}"))
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.select_git(
                                            &commit_key(&parent_oid_jump),
                                            true,
                                            window,
                                            cx,
                                        );
                                    })),
                            );
                    }
                    ParentStatus::OutOfWindowBoundary => {
                        row = row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(0.6875))
                                .text_color(palette.ink_muted)
                                .child("Boundary parent (outside window)"),
                        );
                    }
                    ParentStatus::ShallowBoundary => {
                        row = row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(0.6875))
                                .text_color(theme.yellow)
                                .child("Shallow boundary"),
                        );
                    }
                    ParentStatus::Unavailable => {
                        row = row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(0.6875))
                                .text_color(palette.ink_muted)
                                .child("Parent object unavailable"),
                        );
                    }
                }
                section = section.child(row);
            }
        }

        // Active two-revision comparison banner with labeled sides (§8)
        if let Some(base_oid) = compare_base.as_deref() {
            let (left_label, right_label) = match self.git.detailed_comparison.as_ref() {
                Some(dc) if !rec_state.compare_swapped => (
                    format!("Base: {}", dc.base_label),
                    format!("Head: {}", dc.head_label),
                ),
                Some(dc) => (
                    format!("Base: {}", dc.head_label),
                    format!("Head: {}", dc.base_label),
                ),
                None if rec_state.compare_swapped => (
                    format!("Base: {}", short_oid(&commit.oid, short_len)),
                    format!("Head: {}", short_oid(base_oid, short_len)),
                ),
                None => (
                    format!("Base: {}", short_oid(base_oid, short_len)),
                    format!("Head: {}", short_oid(&commit.oid, short_len)),
                ),
            };
            section = section.child(
                h_flex()
                    .id("git-compare-sides")
                    .test_support()
                    .px(rems(0.5))
                    .py(rems(0.25))
                    .gap(rems(0.375))
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_size(rems(0.6875))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.ink)
                            .child(format!("{left_label} → {right_label}")),
                    )
                    .child(
                        Button::new("git-compare-swap")
                            .xsmall()
                            .ghost()
                            .label("Swap")
                            .on_click(cx.listener(move |app, _, _, cx| {
                                let rec =
                                    app.inspector.state.record_mut(&src_for_swap, &key_for_swap);
                                rec.compare_swapped = !rec.compare_swapped;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("git-compare-clear")
                            .xsmall()
                            .ghost()
                            .label("Clear")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.git_compare_revisions(None, window, cx);
                            })),
                    ),
            );
        }

        // Explicit two-revision comparison picker (§8)
        if rec_state.compare_open {
            let tip_oid = snapshot.tip.clone();
            let current_oid = commit.oid.clone();
            let mut compare_box = v_flex()
                .id("git-compare-panel")
                .test_support()
                .p(rems(0.5))
                .gap(rems(0.375))
                .rounded(theme.radius)
                .bg(theme.muted.opacity(0.6))
                .text_size(rems(0.6875))
                .child(
                    div()
                        .text_color(palette.ink_muted)
                        .child("Compare any revision against this commit (OID prefix or ref):"),
                );

            if let Some(input) = self.inspector.compare_input.as_ref() {
                compare_box = compare_box.child(
                    h_flex()
                        .gap(rems(0.25))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(input)
                                    .id("git-compare-base")
                                    .aria_label("Compare base revision OID or ref")
                                    .xsmall(),
                            ),
                        )
                        .child(
                            Button::new("git-compare-apply")
                                .xsmall()
                                .outline()
                                .label("Compare")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.apply_compare_input(window, cx);
                                })),
                        ),
                );
            }

            if !tip_oid.is_empty() && tip_oid != current_oid {
                let tip_short = short_oid(&tip_oid, short_len).to_owned();
                compare_box = compare_box.child(
                    h_flex()
                        .gap(rems(0.25))
                        .items_center()
                        .child(div().text_color(palette.ink_muted).child("Quick base:"))
                        .child(
                            Button::new("git-compare-tip")
                                .xsmall()
                                .ghost()
                                .label(format!("Tip {tip_short}"))
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.git_compare_revisions(Some(tip_oid.clone()), window, cx);
                                })),
                        ),
                );
            }

            section = section.child(compare_box);
        }

        section
    }

    fn render_linked_passage(&self, lp: &LinkedPassageView, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let state_note = passage_state_note(&lp.content_state);

        let mut box_div = v_flex()
            .id("git-linked-passage")
            .test_support()
            .pl(rems(0.625))
            .py(rems(0.125))
            .gap(rems(0.375))
            // Single margin rule per §2 (no nested cards inside cards).
            .border_l_2()
            .border_color(theme.blue.opacity(0.65))
            .child(
                h_flex()
                    .gap(rems(0.375))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(rems(0.6875))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.ink_muted)
                            .child("Linked passage"),
                    )
                    .when_some(lp.author.clone(), |row, author| {
                        row.child(
                            div()
                                .text_size(rems(0.6875))
                                .text_color(palette.ink_muted)
                                .child(author),
                        )
                    }),
            );

        if let Some(excerpt) = lp.excerpt.as_deref().filter(|s| !s.is_empty()) {
            box_div = box_div.child(
                div()
                    .text_size(rems(0.75))
                    .line_height(rems(1.125))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.ink)
                    .child(format!("“{excerpt}”")),
            );
        }

        if !lp.summary.is_empty() {
            box_div = box_div.child(
                div()
                    .text_size(rems(0.75))
                    .line_height(rems(1.125))
                    .text_color(palette.ink)
                    .child(lp.summary.clone()),
            );
        }

        box_div = box_div.child(
            div()
                .text_size(rems(0.6875))
                .text_color(palette.ink_muted)
                .child(format!(
                    "{}:{}–{} · {}",
                    lp.path,
                    lp.lines_inclusive.0,
                    lp.lines_inclusive.1,
                    short_oid(&lp.revision_oid, 7)
                )),
        );

        if let Some(note) = lp.curated_note.as_ref() {
            box_div = box_div.child(
                div()
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(note.clone()),
            );
        }

        if let Some(content) = lp.content.as_deref().filter(|c| !c.is_empty()) {
            box_div = box_div.child(
                div()
                    .p(rems(0.375))
                    .rounded(theme.radius)
                    .bg(theme.muted.opacity(0.6))
                    .text_size(rems(0.6875))
                    .text_color(palette.ink)
                    .child(content.to_owned()),
            );
        } else if let Some(note) = state_note {
            box_div = box_div.child(
                div()
                    .id("git-passage-missing")
                    .role(Role::Status)
                    .aria_label(note.clone())
                    .test_support()
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(note),
            );
        }

        // Direct bidirectional in-app actions (§1, §7, native-api.md)
        let mut actions = h_flex().flex_wrap().gap(rems(0.25));
        let mut has_actions = false;

        if let Some(review_key) = lp.review_target.clone() {
            has_actions = true;
            actions = actions.child(
                Button::new("git-review")
                    .xsmall()
                    .outline()
                    .label("Read review")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.select_git(&review_key, true, window, cx);
                    })),
            );
        }
        if let Some(proposal_key) = lp.proposal_target.clone() {
            has_actions = true;
            actions = actions.child(
                Button::new("git-proposal")
                    .xsmall()
                    .outline()
                    .label("Inspect proposal change")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.select_git(&proposal_key, true, window, cx);
                    })),
            );
        }
        if let Some(landed_key) = lp.landed_target.clone() {
            has_actions = true;
            actions = actions.child(
                Button::new("git-landed")
                    .xsmall()
                    .outline()
                    .label("Return to landed commit")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.select_git(&landed_key, true, window, cx);
                    })),
            );
        }
        if has_actions {
            box_div = box_div.child(actions);
        }

        // External source links open only on deliberate user click (§7).
        let ext_url = lp
            .review_source_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .or_else(|| (!lp.url.is_empty()).then_some(lp.url.as_str()));
        if let Some(url) = ext_url {
            box_div = box_div.child(external_link(
                "git-passage-source-link",
                "Open source on GitHub",
                url,
            ));
        }

        box_div.into_any_element()
    }

    fn render_related_links(
        &self,
        snapshot: &Snapshot,
        key: &str,
        show_empty_decisions_message: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let directed = snapshot.links_for(key);
        let direct_evidence = snapshot.records_for_anchor(key);

        let mut seen = BTreeSet::new();
        let mut items: Vec<(String, String, String, String, bool)> = Vec::new();

        for dl in &directed {
            let dedup = format!("{}:{}", dl.link.relation, dl.other_key);
            if !seen.insert(dedup) {
                continue;
            }
            let rel = relation_label(dl.direction, &dl.link.relation_kind());
            let (title, meta, in_window) = target_summary(snapshot, dl.other_key);
            items.push((rel, dl.other_key.to_owned(), title, meta, in_window));
        }

        for ev in direct_evidence {
            if ev.id == key {
                continue;
            }
            if items.iter().any(|(_, target, _, _, _)| target == &ev.id) {
                continue;
            }
            let (title, meta, in_window) = target_summary(snapshot, &ev.id);
            items.push((
                "Related evidence".into(),
                ev.id.clone(),
                title,
                meta,
                in_window,
            ));
        }

        let mut col = v_flex()
            .gap(rems(0.25))
            .pt(rems(0.375))
            .border_t_1()
            .border_color(palette.hairline)
            .child(
                div()
                    .text_size(rems(0.6875))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.ink_muted)
                    .child("Decisions & links"),
            );

        if items.is_empty() {
            if show_empty_decisions_message {
                col = col.child(
                    div()
                        .id("git-no-decisions")
                        .role(Role::Status)
                        .aria_label(NO_LINKED_DECISIONS_MESSAGE)
                        .test_support()
                        .text_size(rems(0.75))
                        .text_color(palette.ink_muted)
                        .child(NO_LINKED_DECISIONS_MESSAGE),
                );
            }
            return col;
        }

        for (ix, (rel, target_key, title, meta, in_window)) in items.into_iter().enumerate() {
            let target_click = target_key.clone();
            let row_id = SharedString::from(format!("git-link-{ix}-{target_key}"));
            let accessible_action = format!("{rel}: open {title} ({meta})");
            let row = h_flex()
                .gap(rems(0.375))
                .py(rems(0.1875))
                .items_center()
                .child(
                    div()
                        .w(rems(5.75))
                        .flex_shrink_0()
                        .truncate()
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(rel),
                )
                .child(if in_window {
                    Button::new(row_id)
                        .xsmall()
                        .ghost()
                        .accessibility_label(accessible_action)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .tooltip(format!("{title} ({meta})"))
                        .label(title)
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.select_git(&target_click, true, window, cx);
                        }))
                        .into_any_element()
                } else {
                    div()
                        .id(row_id)
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(format!("{title} · {meta}"))
                        .into_any_element()
                });
            col = col.child(row);
        }

        col
    }

    #[allow(clippy::too_many_arguments)]
    fn append_changed_files_blocks(
        &self,
        col: Div,
        snapshot: &Snapshot,
        commit: &Commit,
        display_key: &str,
        short_len: usize,
        collapsed_folders: &BTreeSet<String>,
        scroll_handle: &ScrollHandle,
        blocks: &Rc<RefCell<Vec<MeasuredBlock>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let (theme_radius, theme_muted, theme_green, theme_red, theme_ring) = {
            let t = cx.theme();
            (t.radius, t.muted, t.green, t.red, t.ring)
        };
        let files_open = self.git.location.files_open;
        let expanded_files = self.git.location.expanded_files.clone();
        let active_comparison = self.resolve_active_comparison(commit);

        let (file_count, added, deleted) = match active_comparison.as_ref() {
            Some(cmp) => (cmp.paths.len(), cmp.added, cmp.deleted),
            None => (0, 0, 0),
        };

        // Group changed-files header and tree rows with tight row spacing (separate from section gaps).
        let mut files_col = v_flex().w_full().gap(rems(0.125));

        // Changed files group disclosure header (`git-files`, keyboard focusable + Enter/Space)
        let files_focus = keyed_tab_focus("git-files-focus", window, cx);
        let files_header = h_flex()
            .id("git-files")
            .role(Role::Button)
            .aria_label(format!("Changed files ({file_count})"))
            .aria_expanded(files_open)
            .test_support()
            .track_focus(&files_focus)
            .pt(rems(0.375))
            .py(rems(0.25))
            .border_t_1()
            .border_color(palette.hairline)
            .gap(rems(0.375))
            .items_center()
            .rounded(theme_radius)
            .hover(|row| row.bg(theme_muted.opacity(0.6)))
            .focus_visible(|row| row.border_1().border_color(theme_ring))
            .on_click(cx.listener(|app, _, window, cx| {
                app.git_toggle_files(window, cx);
            }))
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
                if is_activate_key(event) {
                    app.git_toggle_files(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                Icon::new(if files_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(rems(0.75))
                .text_color(palette.ink_muted),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(rems(0.75))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.ink)
                    .child(format!("Changed files ({file_count})")),
            )
            .when(added > 0 || deleted > 0, |row| {
                row.child(
                    h_flex()
                        .gap(rems(0.375))
                        .text_size(rems(0.6875))
                        .child(div().text_color(theme_green).child(format!("+{added}")))
                        .child(div().text_color(theme_red).child(format!("-{deleted}"))),
                )
            });

        files_col = files_col.child(measure_block(
            files_header,
            "files-header".into(),
            None,
            None,
            scroll_handle,
            blocks,
        ));

        if !files_open {
            return col.child(files_col);
        }

        let Some(cmp) = active_comparison else {
            files_col = files_col.child(measure_block(
                div()
                    .id("git-diff-unavailable")
                    .role(Role::Status)
                    .aria_label(DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE)
                    .test_support()
                    .text_size(rems(0.75))
                    .text_color(palette.ink_muted)
                    .child(DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE),
                "diff-unavailable".into(),
                None,
                None,
                scroll_handle,
                blocks,
            ));
            return col.child(files_col);
        };

        if cmp.identical_trees == Some(true) || cmp.is_empty_diff() {
            let parent_label = if cmp.parent.is_empty() {
                "empty tree".to_owned()
            } else {
                short_oid(&cmp.parent, short_len).to_owned()
            };
            let msg = format!("Identical trees · 0 changed files against {parent_label}");
            files_col = files_col.child(measure_block(
                div()
                    .id("git-diff-empty")
                    .role(Role::Status)
                    .aria_label(msg.clone())
                    .test_support()
                    .text_size(rems(0.75))
                    .text_color(palette.ink_muted)
                    .child(msg),
                "diff-empty".into(),
                None,
                None,
                scroll_handle,
                blocks,
            ));
            return col.child(files_col);
        }

        let parsed_diffs: Vec<ParsedFileDiff> = cmp
            .patch
            .as_deref()
            .map(parse_unified_diff)
            .unwrap_or_default();

        // Single unique sample diff notice when patch bodies are absent in sample mode.
        if cmp.patch.is_none() {
            files_col = files_col.child(measure_block(
                div()
                    .id("git-diff-unavailable")
                    .role(Role::Status)
                    .aria_label(DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE)
                    .test_support()
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE),
                "diff-unavailable".into(),
                None,
                None,
                scroll_handle,
                blocks,
            ));
        }

        let tree_rows = build_visible_file_tree(&cmp.paths, collapsed_folders);
        let source_id = snapshot.id.clone();

        for row in tree_rows {
            match row {
                FileTreeRow::Folder {
                    folder_key,
                    display_name,
                    depth,
                    file_count,
                    expanded,
                } => {
                    let src_toggle = source_id.clone();
                    let key_toggle = display_key.to_owned();
                    let folder_toggle = folder_key.clone();
                    let src_key = source_id.clone();
                    let key_key = display_key.to_owned();
                    let folder_key_down = folder_key.clone();
                    let indent = rems(depth as f32 * 0.75);
                    let folder_focus = keyed_tab_focus(
                        SharedString::from(format!("git-folder-focus-{folder_key}")),
                        window,
                        cx,
                    );
                    let folder_el = h_flex()
                        .id(SharedString::from(format!("git-folder-{folder_key}")))
                        .role(Role::Button)
                        .aria_label(format!("Folder {folder_key} ({file_count} files)"))
                        .aria_expanded(expanded)
                        .test_support()
                        .track_focus(&folder_focus)
                        .pl(indent)
                        .py(rems(0.1875))
                        .gap(rems(0.25))
                        .items_center()
                        .rounded(theme_radius)
                        .hover(|el| el.bg(theme_muted.opacity(0.6)))
                        .focus_visible(|el| el.border_1().border_color(theme_ring))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.inspector.state.toggle_folder(
                                &src_toggle,
                                &key_toggle,
                                &folder_toggle,
                            );
                            cx.notify();
                        }))
                        .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
                            if is_activate_key(event) {
                                app.inspector.state.toggle_folder(
                                    &src_key,
                                    &key_key,
                                    &folder_key_down,
                                );
                                cx.notify();
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(rems(0.6875))
                            .text_color(palette.ink_muted),
                        )
                        .child(crate::git_art::glyph("folder", 12.0, palette.ink_muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(0.75))
                                .text_color(palette.ink_muted)
                                .child(display_name),
                        )
                        .child(
                            div()
                                .text_size(rems(0.6875))
                                .text_color(palette.ink_muted)
                                .child(format!("{file_count}")),
                        );

                    files_col = files_col.child(measure_block(
                        folder_el,
                        format!("folder:{folder_key}"),
                        None,
                        None,
                        scroll_handle,
                        blocks,
                    ));
                }
                FileTreeRow::File {
                    full_path,
                    file_name,
                    depth,
                    file_index,
                } => {
                    let is_expanded = expanded_files.contains(&full_path);
                    let meta = cmp.files.get(file_index);
                    let parsed = find_file_diff(&parsed_diffs, &full_path);
                    let status_tag = file_status_tag(meta, parsed);
                    let stat_pair = file_stat_pair(meta, parsed);
                    let indent = rems(depth as f32 * 0.75);
                    let path_toggle = full_path.clone();
                    let path_key = full_path.clone();
                    let path_filter = full_path.clone();
                    let file_glyph = file_icon_key(&full_path);
                    let file_focus = keyed_tab_focus(
                        SharedString::from(format!("git-file-focus-{full_path}")),
                        window,
                        cx,
                    );

                    // Sibling layout: disclosure button (`git-file-*`) and filter button (`git-file-filter-*`)
                    // never nest interactive buttons inside each other (AX Section C.2).
                    let file_disclosure = h_flex()
                        .id(SharedString::from(format!("git-file-{full_path}")))
                        .role(Role::Button)
                        .aria_label(format!("Changed file {full_path}"))
                        .aria_expanded(is_expanded)
                        .test_support()
                        .track_focus(&file_focus)
                        .flex_1()
                        .min_w_0()
                        .pl(indent)
                        .py(rems(0.1875))
                        .gap(rems(0.25))
                        .items_center()
                        .rounded(theme_radius)
                        .hover(|el| el.bg(theme_muted.opacity(0.6)))
                        .focus_visible(|el| el.border_1().border_color(theme_ring))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.git_toggle_file(&path_toggle, window, cx);
                        }))
                        .on_key_down(cx.listener(move |app, event: &KeyDownEvent, window, cx| {
                            if is_activate_key(event) {
                                app.git_toggle_file(&path_key, window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            Icon::new(if is_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(rems(0.6875))
                            .text_color(palette.ink_muted),
                        )
                        .child(crate::git_art::glyph(file_glyph, 12.0, palette.ink_muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(0.75))
                                .text_color(palette.ink)
                                .child(file_name),
                        )
                        .when_some(status_tag, |row, tag| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(rems(0.625))
                                    .text_color(palette.ink_muted)
                                    .child(tag),
                            )
                        })
                        .when_some(stat_pair, |row, (a, d)| {
                            row.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap(rems(0.25))
                                    .text_size(rems(0.625))
                                    .child(div().text_color(theme_green).child(format!("+{a}")))
                                    .child(div().text_color(theme_red).child(format!("-{d}"))),
                            )
                        });

                    let file_row = h_flex()
                        .w_full()
                        .gap(rems(0.125))
                        .items_center()
                        .child(file_disclosure)
                        .child(
                            Button::new(SharedString::from(format!("git-file-filter-{full_path}")))
                                .xsmall()
                                .ghost()
                                .accessibility_label(format!("Filter history to {full_path}"))
                                .icon(Icon::new(IconName::Search).size(rems(0.6875)))
                                .tooltip(format!("Filter history to {full_path}"))
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    let fp = app.git.location.first_parent;
                                    app.git_scope(fp, Some(path_filter.clone()), window, cx);
                                })),
                        );

                    files_col = files_col.child(measure_block(
                        file_row,
                        format!("file:{full_path}"),
                        Some(full_path.clone()),
                        None,
                        scroll_handle,
                        blocks,
                    ));

                    if is_expanded {
                        files_col = self.append_expanded_file_diff(
                            files_col,
                            &full_path,
                            meta,
                            parsed,
                            cmp.patch.is_some(),
                            scroll_handle,
                            blocks,
                            cx,
                        );
                    }
                }
            }
        }

        if cmp.truncated {
            files_col = files_col.child(measure_block(
                h_flex()
                    .pt(rems(0.25))
                    .gap(rems(0.5))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(rems(0.6875))
                            .text_color(palette.ink_muted)
                            .child("Diff truncated for size"),
                    )
                    .child(
                        Button::new("git-more-patch")
                            .xsmall()
                            .outline()
                            .label("Load more diff")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.git_more_patch(window, cx);
                            })),
                    ),
                "more-patch".into(),
                None,
                None,
                scroll_handle,
                blocks,
            ));
        }

        col.child(files_col)
    }

    #[allow(clippy::too_many_arguments)]
    fn append_expanded_file_diff(
        &self,
        mut col: Div,
        path: &str,
        meta: Option<&gpui_graph_history::model::FileChange>,
        parsed: Option<&ParsedFileDiff>,
        has_patch_text: bool,
        scroll_handle: &ScrollHandle,
        blocks: &Rc<RefCell<Vec<MeasuredBlock>>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();

        if meta.is_some_and(|m| m.binary) || parsed.is_some_and(|p| p.is_binary) {
            return col.child(measure_block(
                div()
                    .id(SharedString::from(format!("git-file-diff-{path}")))
                    .test_support()
                    .pl(rems(1.25))
                    .py(rems(0.25))
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child("Binary file changed — text diff not shown."),
                format!("diff:{path}"),
                Some(path.to_owned()),
                None,
                scroll_handle,
                blocks,
            ));
        }

        if let Some(old_path) = meta
            .and_then(|m| m.old_path.as_deref())
            .or_else(|| parsed.and_then(|p| p.old_path.as_deref()))
        {
            col = col.child(
                div()
                    .pl(rems(1.25))
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(format!("Renamed from {old_path}")),
            );
        }

        let Some(diff) = parsed else {
            let note = if has_patch_text {
                "No text hunks loaded for this file yet (may be beyond truncation limit)."
            } else {
                DIFF_UNAVAILABLE_IN_SAMPLE_MESSAGE
            };
            return col.child(measure_block(
                div()
                    .id(SharedString::from(format!("git-file-diff-{path}")))
                    .test_support()
                    .pl(rems(1.25))
                    .py(rems(0.25))
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child(note),
                format!("diff:{path}"),
                Some(path.to_owned()),
                None,
                scroll_handle,
                blocks,
            ));
        };

        if diff.hunks.is_empty() {
            return col.child(measure_block(
                div()
                    .id(SharedString::from(format!("git-file-diff-{path}")))
                    .test_support()
                    .pl(rems(1.25))
                    .py(rems(0.25))
                    .text_size(rems(0.6875))
                    .text_color(palette.ink_muted)
                    .child("Metadata or mode change only (no line hunks)."),
                format!("diff:{path}"),
                Some(path.to_owned()),
                None,
                scroll_handle,
                blocks,
            ));
        }

        for hunk in &diff.hunks {
            let mut hunk_box = v_flex()
                .ml(rems(0.75))
                .rounded(theme.radius)
                .border_1()
                .border_color(palette.hairline)
                .overflow_hidden()
                .text_size(rems(0.6875))
                .child(
                    div()
                        .px(rems(0.375))
                        .py(rems(0.125))
                        .bg(theme.muted)
                        .text_color(palette.ink_muted)
                        .truncate()
                        .child(hunk.header.clone()),
                );

            for line in &hunk.lines {
                let (prefix, bg, fg) = match line.kind {
                    DiffLineKind::Added => ("+", theme.green.opacity(0.12), palette.ink),
                    DiffLineKind::Deleted => ("-", theme.red.opacity(0.12), palette.ink),
                    DiffLineKind::Context => (" ", theme.transparent, palette.ink_muted),
                    DiffLineKind::Meta => ("\\", theme.transparent, palette.ink_muted),
                };
                let ln_label = match (line.old_line, line.new_line) {
                    (Some(o), Some(n)) => format!("{o:>4} {n:>4}"),
                    (Some(o), None) => format!("{o:>4}     "),
                    (None, Some(n)) => format!("     {n:>4}"),
                    (None, None) => "         ".to_owned(),
                };
                hunk_box = hunk_box.child(
                    h_flex()
                        .px(rems(0.375))
                        .gap(rems(0.375))
                        .bg(bg)
                        .text_color(fg)
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(palette.ink_muted)
                                .child(ln_label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(match line.kind {
                                    DiffLineKind::Added => theme.green,
                                    DiffLineKind::Deleted => theme.red,
                                    _ => palette.ink_muted,
                                })
                                .child(prefix),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(line.text.clone())),
                );
            }

            col = col.child(measure_block(
                hunk_box,
                format!("diff:{path}:{}", hunk.id),
                Some(path.to_owned()),
                Some(hunk.id.clone()),
                scroll_handle,
                blocks,
            ));
        }

        col
    }

    #[allow(clippy::too_many_arguments)]
    fn append_evidence_details(
        &mut self,
        mut col: Div,
        snapshot: &Snapshot,
        ev: &Evidence,
        display_key: &str,
        is_preview: bool,
        scroll_handle: &ScrollHandle,
        blocks: &Rc<RefCell<Vec<MeasuredBlock>>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let (theme_blue, theme_radius, theme_muted) = {
            let t = cx.theme();
            (t.blue, t.radius, t.muted)
        };
        let resolved = icons::resolve_evidence(ev);
        let kind_label = evidence_kind_label(&ev.evidence_kind());
        let status_text = status_label(&ev.decision_status());
        let source_id = snapshot.id.clone();
        let rec_state = self
            .inspector
            .state
            .record(&source_id, display_key)
            .cloned()
            .unwrap_or_default();
        let pinned = self.git.location.pinned;

        let header = v_flex()
            .gap(rems(0.375))
            .child(
                h_flex()
                    .items_start()
                    .gap(rems(0.5))
                    .child(crate::git_art::glyph_tile(resolved.key, 26.0, theme_blue))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(rems(0.125))
                            .child(
                                div()
                                    .text_size(rems(0.875))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.ink)
                                    .child(ev.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.6875))
                                    .text_color(palette.ink_muted)
                                    .child(format!("{kind_label} · {status_text} · {}", ev.id)),
                            ),
                    )
                    .when(!is_preview, |row| {
                        row.child(
                            Button::new("git-details-pin")
                                .xsmall()
                                .ghost()
                                .selected(pinned)
                                .toggled(pinned)
                                .accessibility_label(if pinned {
                                    "Unpin Details"
                                } else {
                                    "Pin Details"
                                })
                                .icon(Icon::new(IconName::Pin).size(rems(0.75)))
                                .tooltip(if pinned {
                                    "Unpin Details"
                                } else {
                                    "Pin Details"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.git.location.pinned = !app.git.location.pinned;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            // Copyable stable evidence ID + typed provenance
            .child(
                h_flex()
                    .gap(rems(0.375))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(0.6875))
                            .text_color(palette.ink_muted)
                            .child(format!(
                                "{} · {}",
                                ev.author.as_deref().unwrap_or("Author not recorded"),
                                format_event_time(&ev.at, &ev.at_kind)
                            )),
                    )
                    .child(
                        Clipboard::new("git-copy-oid")
                            .xsmall()
                            .value(ev.id.clone())
                            .accessibility_label("Copy record ID")
                            .tooltip("Copy record ID")
                            .on_copied({
                                let id_copy = ev.id.clone();
                                let src_copy = source_id.clone();
                                let entity = cx.entity().downgrade();
                                move |_val, _window, cx| {
                                    let _ = entity.update(cx, |app, cx| {
                                        app.inspector.last_copied = Some(id_copy.clone());
                                        app.inspector.last_copied_source = Some(src_copy.clone());
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            )
            .when(
                ev.opened_at.is_some() || ev.closed_at.is_some() || ev.merged_at.is_some(),
                |block| {
                    let mut dates = Vec::new();
                    if let Some(o) = ev.opened_at.as_deref() {
                        dates.push(format!("Opened {}", format_timestamp(o)));
                    }
                    if let Some(m) = ev.merged_at.as_deref() {
                        dates.push(format!("Merged {}", format_timestamp(m)));
                    } else if let Some(c) = ev.closed_at.as_deref() {
                        dates.push(format!("Closed {}", format_timestamp(c)));
                    }
                    block.child(
                        div()
                            .text_size(rems(0.6875))
                            .text_color(palette.ink_muted)
                            .child(dates.join(" · ")),
                    )
                },
            )
            .child(self.render_icon_reason_row(
                &source_id,
                display_key,
                resolved.key,
                resolved.accessible_name,
                &resolved.reason,
                rec_state.show_icon_reason,
                cx,
            ))
            .when(!ev.summary.is_empty(), |block| {
                block.child(
                    div()
                        .pt(rems(0.25))
                        .text_size(rems(0.75))
                        .line_height(rems(1.125))
                        .text_color(palette.ink)
                        .child(ev.summary.clone()),
                )
            })
            .when_some(ev.reason.clone(), |block, reason| {
                block.child(
                    div()
                        .text_size(rems(0.75))
                        .text_color(palette.ink)
                        .child(format!("Stated reason: {reason}")),
                )
            })
            .when_some(missing_reason_note(snapshot, ev), |block, note| {
                block.child(
                    div()
                        .id("git-missing-reason")
                        .role(Role::Status)
                        .aria_label(note.clone())
                        .test_support()
                        .p(rems(0.5))
                        .rounded(theme_radius)
                        .bg(theme_muted)
                        .text_size(rems(0.75))
                        .text_color(palette.ink_muted)
                        .child(note),
                )
            })
            .when_some(ev.closure.as_ref(), |block, closure| {
                block.child(
                    v_flex()
                        .gap(rems(0.125))
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(format!(
                            "Closed by {} on {}",
                            closure.actor,
                            format_timestamp(&closure.date)
                        ))
                        .when(!closure.url.is_empty(), |inner| {
                            inner.child(external_link(
                                "git-closure-link",
                                "Open closing comment",
                                &closure.url,
                            ))
                        }),
                )
            })
            .when(!ev.source.is_empty(), |block| {
                block.child(external_link(
                    "git-evidence-source-link",
                    "Open primary source",
                    &ev.source,
                ))
            });

        col = col.child(measure_block(
            header,
            "header".into(),
            None,
            None,
            scroll_handle,
            blocks,
        ));

        // Related commit OR explicit proposal-without-commit gap (§3)
        if let Some(oid) = ev.commit.as_deref().filter(|o| !o.is_empty()) {
            let key_commit = commit_key(oid);
            let in_window = snapshot.commit(oid).is_some();
            let short = short_oid(oid, 7).to_owned();
            let commit_block = h_flex()
                .pt(rems(0.375))
                .border_t_1()
                .border_color(palette.hairline)
                .gap(rems(0.375))
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child("Related commit"),
                )
                .child(if in_window {
                    Button::new("git-evidence-commit")
                        .xsmall()
                        .outline()
                        .label(format!("Open {short}"))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.select_git(&key_commit, true, window, cx);
                        }))
                        .into_any_element()
                } else {
                    div()
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(format!("{short} (outside window)"))
                        .into_any_element()
                });
            col = col.child(measure_block(
                commit_block,
                "related-commit".into(),
                None,
                None,
                scroll_handle,
                blocks,
            ));
        } else if let Some(gap) = proposal_commit_gap(snapshot, &ev.id) {
            let gap_block = v_flex()
                .id("git-proposal-gap")
                .test_support()
                .pt(rems(0.375))
                .border_t_1()
                .border_color(palette.hairline)
                .gap(rems(0.25))
                .child(
                    div()
                        .text_size(rems(0.6875))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.ink_muted)
                        .child("No landed commit in this source"),
                )
                .child(
                    div()
                        .text_size(rems(0.75))
                        .text_color(palette.ink_muted)
                        .child(gap.explanation),
                );
            col = col.child(measure_block(
                gap_block,
                "proposal-gap".into(),
                None,
                None,
                scroll_handle,
                blocks,
            ));
        }

        // Linked passage (§1, §7)
        if let Some(lp) = resolve_linked_passage(snapshot, display_key) {
            let passage_el = self.render_linked_passage(&lp, cx);
            col = col.child(measure_block(
                passage_el,
                format!("passage:{}", lp.passage_id),
                None,
                None,
                scroll_handle,
                blocks,
            ));
        }

        // Bidirectional links
        let links_el = self.render_related_links(snapshot, display_key, false, cx);
        col = col.child(measure_block(
            links_el,
            "evidence".into(),
            None,
            None,
            scroll_handle,
            blocks,
        ));

        col
    }

    fn append_passage_details(
        &self,
        mut col: Div,
        snapshot: &Snapshot,
        passage: &Passage,
        scroll_handle: &ScrollHandle,
        blocks: &Rc<RefCell<Vec<MeasuredBlock>>>,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(lp) = resolve_linked_passage(snapshot, &passage.id) {
            let el = self.render_linked_passage(&lp, cx);
            col = col.child(measure_block(
                el,
                format!("passage:{}", passage.id),
                Some(passage.path.clone()),
                None,
                scroll_handle,
                blocks,
            ));
        }
        col
    }

    #[allow(clippy::too_many_arguments)]
    fn render_icon_reason_row(
        &self,
        source_id: &str,
        display_key: &str,
        glyph_key: &'static str,
        accessible_name: &'static str,
        reason: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = CanvasPalette::of(cx);
        let src = source_id.to_owned();
        let key = display_key.to_owned();
        v_flex()
            .gap(rems(0.125))
            .child(
                h_flex().gap(rems(0.25)).items_center().child(
                    Button::new("git-icon-reason-toggle")
                        .xsmall()
                        .ghost()
                        .aria_expanded(expanded)
                        .label("Why this icon?")
                        .accessibility_label(format!("Why this icon? {accessible_name}"))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let rec = app.inspector.state.record_mut(&src, &key);
                            rec.show_icon_reason = !rec.show_icon_reason;
                            cx.notify();
                        })),
                ),
            )
            .when(expanded, |box_div| {
                box_div.child(
                    div()
                        .id("git-icon-reason")
                        .test_support()
                        .text_size(rems(0.6875))
                        .text_color(palette.ink_muted)
                        .child(format!("{accessible_name} ({glyph_key}) · {reason}")),
                )
            })
    }

    fn render_refresh_outcome(
        &self,
        outcome: &RefreshOutcome,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        match outcome {
            RefreshOutcome::Preserved => None,
            RefreshOutcome::OutsideCurrentHistory {
                key,
                verified_routes,
            } => {
                let mut banner = v_flex()
                    .id("git-outside-history")
                    .role(Role::Status)
                    .aria_label("Outside current history")
                    .test_support()
                    .p(rems(0.5))
                    .gap(rems(0.25))
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_size(rems(0.75))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.ink)
                            .child("Outside current history"),
                    )
                    .child(
                        div()
                            .text_color(palette.ink_muted)
                            .child("This object is outside the active ref or filter scope."),
                    );
                for (ix, route_src) in verified_routes.iter().enumerate() {
                    let src = route_src.clone();
                    let k = key.clone();
                    banner = banner.child(
                        Button::new(SharedString::from(format!("git-outside-route-{ix}")))
                            .xsmall()
                            .outline()
                            .label(format!("Open in {route_src}"))
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.jump(&src, &k, None, window, cx);
                            })),
                    );
                }
                Some(banner.into_any_element())
            }
            RefreshOutcome::Removed {
                nearest_ancestor, ..
            } => {
                let ancestor = nearest_ancestor.clone();
                Some(
                    v_flex()
                        .id("git-removed-object")
                        .role(Role::Status)
                        .aria_label("Object removed from current history")
                        .test_support()
                        .p(rems(0.5))
                        .gap(rems(0.25))
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_size(rems(0.75))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.ink)
                                .child("Object removed from current history"),
                        )
                        .when_some(ancestor, |box_div, oid| {
                            let short = short_oid(&oid, 7).to_owned();
                            box_div.child(
                                Button::new("git-nearest-ancestor")
                                    .xsmall()
                                    .outline()
                                    .label(format!("Open surviving ancestor {short}"))
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.select_git(&commit_key(&oid), true, window, cx);
                                    })),
                            )
                        })
                        .into_any_element(),
                )
            }
            RefreshOutcome::Revoked { .. } => Some(
                div()
                    .id("git-revoked-source")
                    .role(Role::Status)
                    .aria_label("Access to this source was revoked and its cached content cleared.")
                    .test_support()
                    .p(rems(0.5))
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_size(rems(0.75))
                    .text_color(palette.ink_muted)
                    .child("Access to this source was revoked and its cached content cleared.")
                    .into_any_element(),
            ),
        }
    }

    fn render_outside_or_missing(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let mut verified_sources: Vec<(String, String)> = Vec::new();
        for src in &self.git.sources {
            if src.id != self.git.location.source && src.resolve(key).is_some() {
                verified_sources.push((src.id.clone(), src.title.clone()));
            }
        }
        let mut box_div = v_flex()
            .id("git-outside-history")
            .role(Role::Status)
            .aria_label(if verified_sources.is_empty() {
                "Object unavailable in this source"
            } else {
                "Outside current history"
            })
            .test_support()
            .p(rems(0.5))
            .gap(rems(0.375))
            .rounded(theme.radius)
            .bg(theme.muted)
            .text_size(rems(0.75))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.ink)
                    .child(if verified_sources.is_empty() {
                        "Object unavailable in this source"
                    } else {
                        "Outside current history"
                    }),
            )
            .child(
                div()
                    .text_color(palette.ink_muted)
                    .child(format!("Identity: {key}")),
            );

        for (ix, (src_id, src_title)) in verified_sources.into_iter().enumerate() {
            let target_key = key.to_owned();
            box_div = box_div.child(
                Button::new(SharedString::from(format!("git-verified-route-{ix}")))
                    .xsmall()
                    .outline()
                    .label(format!("Open in {src_title}"))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.jump(&src_id, &target_key, None, window, cx);
                    })),
            );
        }

        if let Some(tip) = self
            .git
            .source()
            .map(|s| s.tip.clone())
            .filter(|t| !t.is_empty())
        {
            let short = short_oid(&tip, 7).to_owned();
            box_div = box_div.child(
                Button::new("git-return-tip")
                    .xsmall()
                    .ghost()
                    .label(format!("Return to tip {short}"))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.select_git(&commit_key(&tip), true, window, cx);
                    })),
            );
        }

        box_div.into_any_element()
    }

    fn resolve_active_comparison(&self, commit: &Commit) -> Option<Comparison> {
        let desired_base = self
            .git
            .location
            .compare_base
            .as_deref()
            .or(self.git.location.parent.as_deref())
            .or_else(|| commit.first_parent());

        // Prefer shell's loaded local/active comparison when it matches the desired base (or root).
        if let Some(loaded) = self.git.comparison.as_ref() {
            let matches_base = match desired_base {
                Some(base) => loaded.parent == base,
                None => loaded.is_root || loaded.parent.is_empty(),
            };
            if matches_base {
                return Some((**loaded).clone());
            }
        }

        if let Some(base) = desired_base
            && let Some(found) = commit.comparison_for(base)
        {
            return Some(found.clone());
        }

        if self.git.location.compare_base.is_none() {
            return commit.default_comparison().cloned();
        }
        None
    }

    fn apply_compare_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .inspector
            .compare_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if raw.is_empty() {
            self.git_compare_revisions(None, window, cx);
            return;
        }

        let resolved = self.git.source().and_then(|snap| {
            if let Some(r) = snap.ref_by_name(&raw) {
                return Some(r.target.clone());
            }
            if let Some(c) = snap.commit_by_key(&raw) {
                return Some(c.oid.clone());
            }
            let prefix_hits = snap.commits_by_oid_prefix(&raw);
            if prefix_hits.len() == 1 {
                return Some(prefix_hits[0].oid.clone());
            }
            None
        });

        let target = resolved.unwrap_or(raw);
        self.git_compare_revisions(Some(target), window, cx);
    }
}

/// Creates a stable tab-stoppable `FocusHandle` keyed by element identity for keyboard disclosures.
fn keyed_tab_focus(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut Context<FleetApp>,
) -> FocusHandle {
    window
        .use_keyed_state(id.into(), cx, |_, cx| cx.focus_handle().tab_stop(true))
        .read(cx)
        .clone()
}

/// True when the keyboard event is an unmodified Enter or Space activation key.
fn is_activate_key(event: &KeyDownEvent) -> bool {
    !event.keystroke.modifiers.platform
        && !event.keystroke.modifiers.control
        && !event.keystroke.modifiers.alt
        && matches!(event.keystroke.key.as_str(), "enter" | "space")
}

/// Renders an external URL `Link` wrapped with an accessible `Role::Link` and destination description (§4, §7).
fn external_link(id: &'static str, label: &'static str, url: &str) -> AnyElement {
    div()
        .id(id)
        .role(Role::Link)
        .aria_label(label)
        .aria_description(url.to_owned())
        .test_support()
        .child(
            Link::new(SharedString::from(format!("{id}-inner")))
                .href(url.to_owned())
                .text_size(rems(0.6875))
                .child(label),
        )
        .into_any_element()
}

/// Attaches a zero-layout prepaint bounds observer recording a `MeasuredBlock` for exact scroll anchors.
fn measure_block<E: IntoElement>(
    element: E,
    section_id: String,
    path: Option<String>,
    hunk_id: Option<String>,
    scroll_handle: &ScrollHandle,
    blocks: &Rc<RefCell<Vec<MeasuredBlock>>>,
) -> Div {
    let scroll_handle = scroll_handle.clone();
    let blocks = blocks.clone();
    div()
        .relative()
        .w_full()
        .on_prepaint(move |bounds: Bounds<Pixels>, _window, _cx| {
            let vp_top = f32::from(scroll_handle.bounds().top());
            let scroll_y = (-f32::from(scroll_handle.offset().y)).max(0.0);
            let content_top = (f32::from(bounds.top()) - vp_top + scroll_y).max(0.0);
            let height = f32::from(bounds.size.height).max(0.0);
            blocks.borrow_mut().push(MeasuredBlock {
                section_id,
                path,
                hunk_id,
                content_top,
                height,
            });
        })
        .child(element)
}

fn commit_body(message: &str, subject: &str) -> Option<String> {
    let trimmed = message.trim();
    if trimmed.is_empty() || trimmed == subject.trim() {
        return None;
    }
    let body = trimmed
        .strip_prefix(subject.trim())
        .unwrap_or(trimmed)
        .trim();
    (!body.is_empty()).then(|| body.to_owned())
}

fn file_icon_key(path: &str) -> &'static str {
    if path.ends_with(".rs") {
        "rust"
    } else if path.ends_with(".py") {
        "python"
    } else if path.ends_with(".yaml")
        || path.ends_with(".yml")
        || path.ends_with(".toml")
        || path.ends_with(".json")
    {
        "configuration"
    } else {
        "file"
    }
}

fn file_status_tag(
    meta: Option<&gpui_graph_history::model::FileChange>,
    parsed: Option<&ParsedFileDiff>,
) -> Option<&'static str> {
    if meta.is_some_and(|m| m.binary) || parsed.is_some_and(|p| p.is_binary) {
        return Some("Binary");
    }
    if let Some(m) = meta {
        return match m.status {
            FileChangeKind::Added => Some("Added"),
            FileChangeKind::Deleted => Some("Deleted"),
            FileChangeKind::Renamed => Some("Renamed"),
            FileChangeKind::Copied => Some("Copied"),
            FileChangeKind::TypeChanged => Some("Type"),
            _ => None,
        };
    }
    if let Some(p) = parsed {
        if p.is_rename {
            return Some("Renamed");
        }
        if p.is_new {
            return Some("Added");
        }
        if p.is_deleted {
            return Some("Deleted");
        }
    }
    None
}

fn file_stat_pair(
    meta: Option<&gpui_graph_history::model::FileChange>,
    parsed: Option<&ParsedFileDiff>,
) -> Option<(u64, u64)> {
    if let Some(m) = meta
        && (m.added.is_some() || m.deleted.is_some())
    {
        return Some((m.added.unwrap_or(0), m.deleted.unwrap_or(0)));
    }
    parsed.map(|p| (p.added as u64, p.deleted as u64))
}

impl super::Inspector {
    pub(super) fn ensure_compare_input(&mut self, window: &mut Window, cx: &mut Context<FleetApp>) {
        if self.compare_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Base OID or ref…"));
            self.compare_input = Some(input);
        }
        if !self.state.active_source.is_empty() {
            self.compare_input_source = Some(self.state.active_source.clone());
        }
    }

    pub(super) fn capture_current_details_position(&mut self) {
        let scroll_y = (-f32::from(self.details_scroll.offset().y)).max(0.0);
        let vp_h = f32::from(self.details_scroll.bounds().size.height).max(200.0);
        let blocks = self.measured_blocks.borrow();
        let leading_sec = super::state::leading_block(&blocks, scroll_y);
        let leading_file = super::state::leading_file_block(&blocks, scroll_y, vp_h);
        let source = self.state.active_source.clone();
        let key = self.state.active_key.clone();
        if !source.is_empty() && !key.is_empty() {
            let rec = self.state.record_mut(&source, &key);
            rec.saved_scroll_y = scroll_y;
            rec.saved_section = leading_sec.map(|(b, _)| b.section_id.clone());
            rec.saved_section_offset_px = leading_sec.map(|(_, off)| off).unwrap_or(0.0);
            rec.saved_leading_path = leading_file.and_then(|(b, _)| b.path.clone());
            rec.saved_local_offset_px = leading_file
                .map(|(_, off)| off)
                .or_else(|| leading_sec.map(|(_, off)| off))
                .unwrap_or(0.0);
        }
    }
}
