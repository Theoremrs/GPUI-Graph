//! Right-hand Git inspector drawer: mutually exclusive History and Details tabs,
//! stable scroll anchor capture/restore, History virtualization, and evidence presentation.

#[path = "inspector/details.rs"]
mod details;
#[path = "inspector/diff.rs"]
mod diff;
#[path = "inspector/history.rs"]
mod history;
#[path = "inspector/provenance.rs"]
mod provenance;
#[path = "inspector/state.rs"]
mod state;
#[cfg(test)]
#[path = "inspector/tests.rs"]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_graph_canvas::CanvasPalette;
use gpui_graph_history::model::Snapshot;
use gpui_graph_history::navigation::Tab;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, VirtualListScrollHandle, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Role, ScrollHandle, Size, StatefulInteractiveElement as _,
    Styled as _, Window, div, point, px, rems, size,
};

pub(crate) use state::Anchor;

use crate::app::FleetApp;

/// Cached per-snapshot History metrics so 41k-commit repositories render in O(visible) per frame.
#[derive(Default)]
struct HistoryRenderCache {
    source_id: String,
    generation: u64,
    commit_count: usize,
    tip: String,
    mainline: Rc<HashSet<String>>,
    short_len: usize,
    row_count: usize,
    rem_bits: u32,
    item_sizes: Rc<Vec<Size<Pixels>>>,
}

/// Retained state for the right-hand Git inspector drawer.
pub(crate) struct Inspector {
    history_scroll: VirtualListScrollHandle,
    details_scroll: ScrollHandle,
    history_focus: FocusHandle,
    details_focus: FocusHandle,
    compare_input: Option<Entity<InputState>>,
    compare_input_source: Option<String>,
    state: state::InspectorState,
    measured_blocks: Rc<RefCell<Vec<state::MeasuredBlock>>>,
    mounted_history_rows: Rc<Cell<usize>>,
    history_cache: HistoryRenderCache,
    last_history_rows: Arc<Vec<String>>,
    last_history_rows_source: String,
    last_history_row_h: f32,
    details_restore_gen: Rc<Cell<u64>>,
    last_copied: Option<String>,
    last_copied_source: Option<String>,
}

impl Inspector {
    /// Creates a fresh inspector bound to the window's `FleetApp` context.
    pub(crate) fn new(cx: &mut Context<FleetApp>) -> Self {
        Self {
            history_scroll: VirtualListScrollHandle::new(),
            details_scroll: ScrollHandle::default(),
            history_focus: cx.focus_handle().tab_stop(true),
            details_focus: cx.focus_handle().tab_stop(true),
            compare_input: None,
            compare_input_source: None,
            state: state::InspectorState::default(),
            measured_blocks: Rc::new(RefCell::new(Vec::new())),
            mounted_history_rows: Rc::new(Cell::new(0)),
            history_cache: HistoryRenderCache {
                short_len: 7,
                ..HistoryRenderCache::default()
            },
            last_history_rows: Arc::new(Vec::new()),
            last_history_rows_source: String::new(),
            last_history_row_h: 52.0,
            details_restore_gen: Rc::new(Cell::new(0)),
            last_copied: None,
            last_copied_source: None,
        }
    }

    /// Reuse the ancestry and row measurements until the snapshot or row geometry changes.
    fn history_render_cache(
        &mut self,
        snapshot: &Snapshot,
        row_count: usize,
        row_h_px: f32,
    ) -> &HistoryRenderCache {
        self.refresh_snapshot_cache(snapshot);
        let rem_bits = row_h_px.to_bits();
        if self.history_cache.row_count != row_count || self.history_cache.rem_bits != rem_bits {
            self.history_cache.row_count = row_count;
            self.history_cache.rem_bits = rem_bits;
            self.history_cache.item_sizes = Rc::new(vec![size(px(320.0), px(row_h_px)); row_count]);
        }
        &self.history_cache
    }

    /// Returns the cached unambiguous OID display prefix length for `snapshot`.
    pub(super) fn cached_short_len(&mut self, snapshot: &Snapshot) -> usize {
        self.refresh_snapshot_cache(snapshot);
        self.history_cache.short_len
    }

    fn refresh_snapshot_cache(&mut self, snapshot: &Snapshot) {
        let same_snapshot = self.history_cache.source_id == snapshot.id
            && self.history_cache.generation == snapshot.generation
            && self.history_cache.commit_count == snapshot.commits.len()
            && self.history_cache.tip == snapshot.tip;
        if same_snapshot {
            return;
        }
        self.history_cache.source_id = snapshot.id.clone();
        self.history_cache.generation = snapshot.generation;
        self.history_cache.commit_count = snapshot.commits.len();
        self.history_cache.tip = snapshot.tip.clone();
        self.history_cache.mainline = Rc::new(history::first_parent_spine(snapshot));
        self.history_cache.short_len = snapshot.unambiguous_oid_prefix_len(7);
    }

    /// Captures the exact History and Details scroll anchors and folder disclosures (§4, §11).
    pub(crate) fn anchor(&self) -> Anchor {
        let history_scroll_y = (-f32::from(self.history_scroll.offset().y)).max(0.0);
        let details_scroll_y = (-f32::from(self.details_scroll.offset().y)).max(0.0);
        let viewport_h = f32::from(self.details_scroll.bounds().size.height).max(200.0);

        let (history_key, history_top_key, history_top_offset_px, history_scroll_y) =
            if let Some(pending) = self.state.pending_history_restore.as_ref() {
                (
                    pending.history_key.clone(),
                    pending.history_top_key.clone(),
                    pending.history_top_offset_px,
                    pending.history_scroll_y,
                )
            } else {
                let (top_key, top_off) = state::history_top_anchor(
                    &self.last_history_rows,
                    history_scroll_y,
                    self.last_history_row_h,
                )
                .map(|(k, off)| (Some(k), off))
                .unwrap_or((None, 0.0));

                let live_history_key = if !self.last_history_rows.is_empty() {
                    let max_y = f32::from(self.history_scroll.max_offset().y).max(0.0);
                    let hist_vp_h = f32::from(self.history_scroll.bounds().size.height)
                        .max(self.last_history_row_h);
                    state::reading_row_index_uniform(
                        history_scroll_y,
                        max_y,
                        hist_vp_h,
                        self.last_history_rows.len(),
                        self.last_history_row_h,
                    )
                    .and_then(|ix| self.last_history_rows.get(ix).cloned())
                } else {
                    None
                };

                (
                    live_history_key.or_else(|| self.state.last_history_reading_key.clone()),
                    top_key,
                    top_off,
                    history_scroll_y,
                )
            };

        let blocks = self.measured_blocks.borrow();
        let leading_sec = state::leading_block(&blocks, details_scroll_y);
        let leading_file = state::leading_file_block(&blocks, details_scroll_y, viewport_h);

        let details_hunk = leading_sec.and_then(|(b, _)| b.hunk_id.clone());
        let details_hunk_offset_px = leading_sec
            .filter(|(b, _)| b.hunk_id.is_some())
            .map(|(_, off)| off)
            .unwrap_or(0.0);

        let active_source = self.state.active_source.as_str();
        let active_key = self.state.active_key.as_str();
        let rec = self.state.record(active_source, active_key);

        Anchor {
            history_key,
            history_top_key,
            history_top_offset_px,
            history_scroll_y,
            details_source: (!active_source.is_empty()).then(|| active_source.to_owned()),
            details_key: (!active_key.is_empty()).then(|| active_key.to_owned()),
            details_section: leading_sec
                .map(|(b, _)| b.section_id.clone())
                .or_else(|| rec.and_then(|r| r.saved_section.clone())),
            details_section_offset_px: leading_sec
                .map(|(_, off)| off)
                .or_else(|| rec.map(|r| r.saved_section_offset_px))
                .unwrap_or(0.0),
            leading_path: leading_file
                .and_then(|(b, _)| b.path.clone())
                .or_else(|| rec.and_then(|r| r.saved_leading_path.clone())),
            details_local_offset_px: leading_file
                .map(|(_, off)| off)
                .or_else(|| leading_sec.map(|(_, off)| off))
                .or_else(|| rec.map(|r| r.saved_local_offset_px))
                .unwrap_or(0.0),
            details_scroll_y,
            details_hunk,
            details_hunk_offset_px,
            files_open: None,
            expanded_files: Default::default(),
            collapsed_folders: rec.map(|r| r.collapsed_folders.clone()).unwrap_or_default(),
            compare_base: None,
        }
    }

    /// Restores History and Details scroll anchors and folder disclosures (e.g. on Back/Forward or replay).
    pub(crate) fn restore(&mut self, anchor: &Anchor) {
        self.state.pending_history_reveal_key = None;
        self.state.pending_history_restore = Some(anchor.clone());
        self.state.last_history_reading_key = anchor
            .history_key
            .clone()
            .or_else(|| anchor.history_top_key.clone());

        if anchor.history_top_key.is_none() && anchor.history_key.is_none() {
            let hist_y = anchor.history_scroll_y.max(0.0);
            self.state.scrub.begin_programmatic(hist_y);
            self.history_scroll.set_offset(point(px(0.0), px(-hist_y)));
        }

        let det_y = anchor.details_scroll_y.max(0.0);
        self.bump_details_restore_gen();
        self.details_scroll.set_offset(point(px(0.0), px(-det_y)));
        self.state.pending_details_restore = Some(anchor.clone());

        if let Some(key) = anchor.details_key.as_deref() {
            let src = anchor
                .details_source
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(self.state.active_source.as_str())
                .to_owned();
            if !src.is_empty() {
                let rec = self.state.record_mut(&src, key);
                rec.collapsed_folders = anchor.collapsed_folders.clone();
                rec.saved_scroll_y = det_y;
                rec.saved_section = anchor.details_section.clone();
                rec.saved_section_offset_px = anchor.details_section_offset_px;
                rec.saved_leading_path = anchor.leading_path.clone();
                rec.saved_local_offset_px = anchor.details_local_offset_px;
            }
        }
    }

    /// Positions the virtualized History list on `key` without triggering a scrub selection loop.
    pub(crate) fn reveal(&mut self, rows: &[String], key: &str) {
        if rows.iter().any(|r| r == key) {
            self.state.pending_history_restore = None;
            self.state.pending_history_reveal_key = Some(key.to_owned());
            self.state.last_history_reading_key = Some(key.to_owned());
        }
    }

    /// Purges all cached inspector state, History caches, row lists, and copied IDs for a revoked source (§4, Test H).
    pub(crate) fn purge_source(&mut self, source_id: &str) {
        let was_active = self.state.active_source == source_id;
        self.state.purge_source(source_id);
        self.measured_blocks.borrow_mut().clear();
        self.bump_details_restore_gen();

        if self.history_cache.source_id == source_id {
            self.history_cache = HistoryRenderCache {
                short_len: 7,
                ..HistoryRenderCache::default()
            };
        }
        if self.last_history_rows_source == source_id {
            self.last_history_rows = Arc::new(Vec::new());
            self.last_history_rows_source.clear();
            self.mounted_history_rows.set(0);
        }
        if self.last_copied_source.as_deref() == Some(source_id) {
            self.last_copied = None;
            self.last_copied_source = None;
        }
        if was_active || self.compare_input_source.as_deref() == Some(source_id) {
            self.compare_input = None;
            self.compare_input_source = None;
        }
        if was_active {
            self.mounted_history_rows.set(0);
            self.history_scroll.set_offset(point(px(0.0), px(0.0)));
            self.details_scroll.set_offset(point(px(0.0), px(0.0)));
        }
    }

    pub(super) fn bump_details_restore_gen(&self) -> u64 {
        let next = self.details_restore_gen.get().wrapping_add(1);
        self.details_restore_gen.set(next);
        next
    }

    pub(crate) fn history_focus(&self) -> &FocusHandle {
        &self.history_focus
    }

    pub(crate) fn details_focus(&self) -> &FocusHandle {
        &self.details_focus
    }

    // --- Read-only accessors for tests ---

    #[cfg(test)]
    pub(crate) fn mounted_history_rows(&self) -> usize {
        self.mounted_history_rows.get()
    }

    #[cfg(test)]
    pub(crate) fn last_copied(&self) -> Option<&str> {
        self.last_copied.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn is_folder_expanded(&self, source: &str, key: &str, folder: &str) -> bool {
        self.state.is_folder_expanded(source, key, folder)
    }

    #[cfg(test)]
    pub(crate) fn cached_source_id(&self) -> &str {
        &self.history_cache.source_id
    }

    #[cfg(test)]
    pub(crate) fn cached_mainline_is_empty(&self) -> bool {
        self.history_cache.mainline.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn cached_history_rows_len(&self) -> usize {
        self.last_history_rows.len()
    }
}

impl FleetApp {
    /// Renders the full-height right-hand Git inspector drawer (mutually exclusive History/Details tabs + body).
    pub(crate) fn git_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let tab = self.git.location.tab;
        let row_count = self.graph.rows().len();

        let body = match tab {
            Tab::History => self.render_git_history(window, cx),
            Tab::Details => self.render_git_details(window, cx),
        };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_size(rems(0.75))
            .line_height(rems(1.125))
            .text_color(palette.ink)
            .child(
                h_flex()
                    .id("git-inspector-tabs")
                    .role(Role::TabList)
                    .aria_label("Inspector tabs")
                    .h(rems(2.125))
                    .flex_shrink_0()
                    .px(rems(0.5))
                    .gap(rems(0.25))
                    .items_center()
                    .border_b_1()
                    .border_color(palette.hairline)
                    .child(
                        Button::new("git-history")
                            .role(Role::Tab)
                            .aria_selected(tab == Tab::History)
                            .small()
                            .ghost()
                            .selected(tab == Tab::History)
                            .label(if row_count > 0 {
                                format!("History · {row_count}")
                            } else {
                                "History".to_owned()
                            })
                            .tooltip("History list (H)")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.git_tab(Tab::History, window, cx);
                            })),
                    )
                    .child(
                        Button::new("git-details")
                            .role(Role::Tab)
                            .aria_selected(tab == Tab::Details)
                            .small()
                            .ghost()
                            .selected(tab == Tab::Details)
                            .label("Details")
                            .tooltip("Selected record details (I)")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.git_tab(Tab::Details, window, cx);
                            })),
                    )
                    .child(div().flex_1()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }
}
