//! Pure inspector state: stable scroll anchors, per-record disclosures,
//! History reading-position scrub math, and double-click / programmatic-scroll guards.

use std::collections::{BTreeMap, BTreeSet};

/// Stable scroll and disclosure anchor for History and Details (§4, §11).
///
/// Captures domain identities rather than fragile list indices so Back/Forward
/// and HEAD replay preserve the exact visible path, local offset, and disclosures.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Anchor {
    /// Stable key of the History row at the reading position.
    pub(crate) history_key: Option<String>,
    /// Stable key of the topmost visible History row in the viewport.
    pub(crate) history_top_key: Option<String>,
    /// Local pixel offset scrolled into `history_top_key` (preserves partial leading rows).
    pub(crate) history_top_offset_px: f32,
    /// Positive scroll magnitude (logical px from top) in History.
    pub(crate) history_scroll_y: f32,
    /// Stable source ID of the record shown in Details when captured.
    pub(crate) details_source: Option<String>,
    /// Stable key of the record shown in Details when captured.
    pub(crate) details_key: Option<String>,
    /// Stable section identifier at the top of the Details viewport.
    pub(crate) details_section: Option<String>,
    /// Leading visible changed file path in Details (for §11 19-file replay invariant).
    pub(crate) leading_path: Option<String>,
    /// Local vertical offset (logical px) within `details_section` (the block at viewport top).
    pub(crate) details_section_offset_px: f32,
    /// Local vertical offset (logical px) within the anchored leading file path.
    pub(crate) details_local_offset_px: f32,
    /// Positive scroll magnitude (logical px from top) in Details.
    pub(crate) details_scroll_y: f32,
    /// Active diff hunk identifier, if scrolled inside a hunk.
    pub(crate) details_hunk: Option<String>,
    /// Intra-hunk vertical offset in logical px (§4).
    pub(crate) details_hunk_offset_px: f32,
    /// Whether the changed-files disclosure group was open when captured.
    pub(crate) files_open: Option<bool>,
    /// Expanded file paths in Details when captured.
    pub(crate) expanded_files: BTreeSet<String>,
    /// Collapsed folder paths in Details when captured.
    pub(crate) collapsed_folders: BTreeSet<String>,
    /// Active explicit two-revision compare base OID, if any.
    pub(crate) compare_base: Option<String>,
}

impl Anchor {
    pub(crate) fn details_scroll_y(&self) -> f32 {
        self.details_scroll_y
    }

    pub(crate) fn history_scroll_y(&self) -> f32 {
        self.history_scroll_y
    }

    pub(crate) fn leading_path(&self) -> Option<&str> {
        self.leading_path.as_deref()
    }

    pub(crate) fn leading_path_offset_px(&self) -> f32 {
        self.details_local_offset_px
    }

    pub(crate) fn details_section(&self) -> Option<&str> {
        self.details_section.as_deref()
    }
}

/// Resolved layout bounds of one semantic block inside Details.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MeasuredBlock {
    pub(crate) section_id: String,
    pub(crate) path: Option<String>,
    pub(crate) hunk_id: Option<String>,
    /// Distance in logical px from the top of the scrollable Details document.
    pub(crate) content_top: f32,
    /// Height in logical px.
    pub(crate) height: f32,
}

/// Finds the leading visible block at `scroll_y` and the signed local offset inside it.
pub(crate) fn leading_block(
    blocks: &[MeasuredBlock],
    scroll_y: f32,
) -> Option<(&MeasuredBlock, f32)> {
    let scroll_y = scroll_y.max(0.0);
    let block = blocks
        .iter()
        .find(|b| b.content_top + b.height > scroll_y + 0.5)
        .or_else(|| blocks.last())?;
    let local = scroll_y - block.content_top;
    Some((block, local))
}

/// Finds the leading visible file block in the viewport `[scroll_y, scroll_y + viewport_h]`.
pub(crate) fn leading_file_block(
    blocks: &[MeasuredBlock],
    scroll_y: f32,
    viewport_h: f32,
) -> Option<(&MeasuredBlock, f32)> {
    let scroll_y = scroll_y.max(0.0);
    let view_bottom = scroll_y + viewport_h.max(1.0);
    let block = blocks.iter().find(|b| {
        b.path.is_some() && b.content_top + b.height > scroll_y + 0.5 && b.content_top < view_bottom
    })?;
    let local = (scroll_y - block.content_top).max(0.0);
    Some((block, local))
}

/// Resolves the target vertical scroll magnitude (logical px) for `anchor` against measured blocks.
///
/// Always prioritizes the actual block straddling the viewport top (`details_hunk`, then
/// `details_section`) so being scrolled above the changed-files list never jumps down to the
/// first file (§4, §11).
pub(crate) fn resolve_restore_scroll_y(blocks: &[MeasuredBlock], anchor: &Anchor) -> f32 {
    if let Some(hunk) = anchor.details_hunk.as_deref()
        && let Some(block) = blocks.iter().find(|b| b.hunk_id.as_deref() == Some(hunk))
    {
        return (block.content_top + anchor.details_hunk_offset_px.max(0.0)).max(0.0);
    }
    if anchor.details_scroll_y <= 0.5 {
        return 0.0;
    }
    if let Some(section) = anchor.details_section.as_deref()
        && let Some(block) = blocks.iter().find(|b| b.section_id == section)
    {
        let local = if block.path.is_some()
            && block.path == anchor.leading_path
            && anchor.details_section_offset_px == 0.0
            && anchor.details_local_offset_px > 0.0
        {
            anchor.details_local_offset_px
        } else {
            anchor.details_section_offset_px
        };
        return (block.content_top + local).max(0.0);
    }
    let section_is_file_or_unset = anchor
        .details_section
        .as_deref()
        .is_none_or(|s| s.starts_with("file:") || s.starts_with("diff:"));
    if section_is_file_or_unset
        && let Some(path) = anchor.leading_path.as_deref()
        && let Some(block) = blocks.iter().find(|b| b.path.as_deref() == Some(path))
    {
        return (block.content_top + anchor.details_local_offset_px.max(0.0)).max(0.0);
    }
    anchor.details_scroll_y.max(0.0)
}

/// Captures the topmost visible History row key and its partial leading-row offset in logical px.
pub(crate) fn history_top_anchor(
    rows: &[String],
    scroll_y: f32,
    row_h: f32,
) -> Option<(String, f32)> {
    if rows.is_empty() {
        return None;
    }
    let row_h = row_h.max(1.0);
    let scroll_y = scroll_y.max(0.0);
    let top_ix = ((scroll_y / row_h).floor() as usize).min(rows.len() - 1);
    let offset_px = (scroll_y - top_ix as f32 * row_h).clamp(0.0, row_h);
    Some((rows[top_ix].clone(), offset_px))
}

/// Resolves a History scroll anchor against the current `rows` by stable object key,
/// preserving partial leading-row offsets across prepends (e.g. 41k background full load)
/// and row-cache reorders (§3, §4, §11).
pub(crate) fn resolve_history_restore_scroll_y(
    rows: &[String],
    anchor: &Anchor,
    selected_key: &str,
    row_h: f32,
    viewport_h: f32,
) -> Option<f32> {
    if rows.is_empty() {
        return None;
    }
    let row_h = row_h.max(1.0);
    let max_scroll_y = if viewport_h > 1.0 {
        (rows.len() as f32 * row_h - viewport_h).max(0.0)
    } else {
        f32::MAX
    };

    if let Some(top_key) = anchor.history_top_key.as_deref()
        && let Some(ix) = rows.iter().position(|k| k == top_key)
    {
        let local = anchor.history_top_offset_px.clamp(0.0, row_h);
        return Some((ix as f32 * row_h + local).clamp(0.0, max_scroll_y));
    }

    let fallback_key = anchor
        .history_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .or((!selected_key.is_empty()).then_some(selected_key));

    if let Some(key) = fallback_key
        && let Some(ix) = rows.iter().position(|k| k == key)
    {
        if viewport_h > 1.0 {
            if ix + 1 == rows.len() {
                return Some(max_scroll_y);
            }
            let centered = ix as f32 * row_h - (viewport_h - row_h) * 0.5;
            return Some(centered.clamp(0.0, max_scroll_y));
        }
        return Some((ix as f32 * row_h).max(0.0));
    }

    Some(anchor.history_scroll_y.clamp(0.0, max_scroll_y))
}

/// Map the top and bottom of the scroll range to the oldest and newest History rows.
/// (avoids allocating a 41k-element `Vec` during scroll scrubbing on large repositories).
pub(crate) fn reading_row_index_uniform(
    scroll_y: f32,
    max_scroll_y: f32,
    viewport_h: f32,
    row_count: usize,
    row_h: f32,
) -> Option<usize> {
    if row_count == 0 {
        return None;
    }
    if row_count == 1 {
        return Some(0);
    }
    let scroll_y = scroll_y.max(0.0);
    if max_scroll_y <= 0.5 || scroll_y <= 1.0 {
        return Some(0);
    }
    if scroll_y >= max_scroll_y - 1.0 {
        return Some(row_count - 1);
    }
    let ratio = (scroll_y / max_scroll_y).clamp(0.0, 1.0);
    let reading_y = scroll_y + ratio * viewport_h.max(0.0);
    let ix = (reading_y / row_h.max(1.0)).floor() as usize;
    Some(ix.min(row_count - 1))
}

/// Return only the movement needed to bring a uniform-height row into view.
pub(crate) fn minimal_reveal_scroll_y_uniform(
    row_ix: usize,
    row_count: usize,
    row_h: f32,
    current_scroll_y: f32,
    viewport_h: f32,
) -> Option<f32> {
    if row_ix >= row_count {
        return None;
    }
    let row_h = row_h.max(1.0);
    let top = row_ix as f32 * row_h;
    let bottom = top + row_h;
    let current = current_scroll_y.max(0.0);
    let view_h = viewport_h.max(1.0);
    if top >= current && bottom <= current + view_h {
        return None;
    }
    if top < current {
        Some(top)
    } else {
        Some((bottom - view_h).max(0.0))
    }
}

/// Suppresses programmatic scroll feedback loops, coalesces momentum scrubs,
/// and prevents duplicate activation on double-click (§4).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScrubGuard {
    programmatic_target_y: Option<f32>,
    last_observed_y: f32,
    last_emitted_key: Option<String>,
    last_click_key: Option<String>,
}

impl ScrubGuard {
    pub(crate) fn begin_programmatic(&mut self, target_y: f32) {
        let clamped = target_y.max(0.0);
        self.programmatic_target_y = Some(clamped);
        self.last_observed_y = clamped;
    }

    pub(crate) fn should_scrub(
        &mut self,
        current_y: f32,
        candidate_key: &str,
        committed_key: &str,
    ) -> bool {
        let y = current_y.max(0.0);
        if let Some(target) = self.programmatic_target_y {
            if (y - target).abs() <= 1.5 {
                self.last_observed_y = y;
                return false;
            }
            self.programmatic_target_y = None;
        }
        if (y - self.last_observed_y).abs() <= 0.5 {
            return false;
        }
        self.last_observed_y = y;
        if candidate_key == committed_key || self.last_emitted_key.as_deref() == Some(candidate_key)
        {
            return false;
        }
        self.last_emitted_key = Some(candidate_key.to_owned());
        true
    }

    pub(crate) fn accept_click(&mut self, key: &str, click_count: usize) -> bool {
        if click_count > 1 && self.last_click_key.as_deref() == Some(key) {
            return false;
        }
        self.last_click_key = Some(key.to_owned());
        true
    }
}

/// Per-record Details UI state retained by `(source_id, object_key)` (§4).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RecordViewState {
    pub(crate) collapsed_folders: BTreeSet<String>,
    pub(crate) compare_open: bool,
    pub(crate) compare_swapped: bool,
    pub(crate) show_icon_reason: bool,
    pub(crate) saved_scroll_y: f32,
    pub(crate) saved_section: Option<String>,
    pub(crate) saved_section_offset_px: f32,
    pub(crate) saved_leading_path: Option<String>,
    pub(crate) saved_local_offset_px: f32,
}

impl Default for RecordViewState {
    fn default() -> Self {
        Self {
            collapsed_folders: BTreeSet::new(),
            compare_open: false,
            compare_swapped: false,
            show_icon_reason: false,
            saved_scroll_y: 0.0,
            saved_section: None,
            saved_section_offset_px: 0.0,
            saved_leading_path: None,
            saved_local_offset_px: 0.0,
        }
    }
}

/// Pure retained state owned by `Inspector`.
#[derive(Clone, Debug, Default)]
pub(crate) struct InspectorState {
    pub(crate) records: BTreeMap<(String, String), RecordViewState>,
    pub(crate) scrub: ScrubGuard,
    pub(crate) pending_details_restore: Option<Anchor>,
    pub(crate) pending_history_restore: Option<Anchor>,
    pub(crate) pending_history_reveal_key: Option<String>,
    pub(crate) active_source: String,
    pub(crate) active_key: String,
    pub(crate) last_history_reading_key: Option<String>,
    pub(crate) last_committed_details_key: Option<(String, String)>,
}

impl InspectorState {
    pub(crate) fn record_mut(&mut self, source: &str, key: &str) -> &mut RecordViewState {
        self.records
            .entry((source.to_owned(), key.to_owned()))
            .or_default()
    }

    pub(crate) fn record(&self, source: &str, key: &str) -> Option<&RecordViewState> {
        self.records.get(&(source.to_owned(), key.to_owned()))
    }

    pub(crate) fn toggle_folder(&mut self, source: &str, key: &str, folder: &str) -> bool {
        let rec = self.record_mut(source, key);
        if rec.collapsed_folders.contains(folder) {
            rec.collapsed_folders.remove(folder);
            true
        } else {
            rec.collapsed_folders.insert(folder.to_owned());
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn is_folder_expanded(&self, source: &str, key: &str, folder: &str) -> bool {
        self.record(source, key)
            .is_none_or(|rec| !rec.collapsed_folders.contains(folder))
    }

    pub(crate) fn purge_source(&mut self, source: &str) {
        self.records.retain(|(src, _), _| src != source);
        if self
            .pending_details_restore
            .as_ref()
            .and_then(|a| a.details_source.as_deref())
            == Some(source)
        {
            self.pending_details_restore = None;
        }
        if self
            .pending_history_restore
            .as_ref()
            .and_then(|a| a.details_source.as_deref())
            == Some(source)
        {
            self.pending_history_restore = None;
        }
        if self
            .last_committed_details_key
            .as_ref()
            .is_some_and(|(src, _)| src == source)
        {
            self.last_committed_details_key = None;
        }
        if self.active_source == source {
            self.active_source.clear();
            self.active_key.clear();
            self.scrub = ScrubGuard::default();
            self.pending_details_restore = None;
            self.pending_history_restore = None;
            self.pending_history_reveal_key = None;
            self.last_history_reading_key = None;
            self.last_committed_details_key = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_19_file_blocks() -> Vec<MeasuredBlock> {
        let mut blocks = vec![
            MeasuredBlock {
                section_id: "header".into(),
                path: None,
                hunk_id: None,
                content_top: 0.0,
                height: 120.0,
            },
            MeasuredBlock {
                section_id: "parents".into(),
                path: None,
                hunk_id: None,
                content_top: 120.0,
                height: 60.0,
            },
            MeasuredBlock {
                section_id: "files-header".into(),
                path: None,
                hunk_id: None,
                content_top: 180.0,
                height: 32.0,
            },
        ];
        let mut y = 212.0;
        for i in 0..19 {
            let path = format!("crates/mod_{i:02}/src/file_{i:02}.rs");
            blocks.push(MeasuredBlock {
                section_id: format!("file:{path}"),
                path: Some(path),
                hunk_id: None,
                content_top: y,
                height: 28.0,
            });
            y += 28.0;
        }
        blocks
    }

    #[test]
    fn leading_file_and_anchor_restore_preserve_exact_path_and_local_offset() {
        let blocks = sample_19_file_blocks();
        // Scrolled into file 05 by 9.5 px (212 + 5 * 28 + 9.5 = 361.5).
        let scroll_y = 361.5;
        let (file_block, offset) =
            leading_file_block(&blocks, scroll_y, 300.0).expect("leading file");
        assert_eq!(
            file_block.path.as_deref(),
            Some("crates/mod_05/src/file_05.rs")
        );
        assert!((offset - 9.5).abs() < 0.01);

        let anchor = Anchor {
            details_key: Some("commit:d3bba51".into()),
            details_section: Some(file_block.section_id.clone()),
            leading_path: file_block.path.clone(),
            details_local_offset_px: offset,
            details_scroll_y: scroll_y,
            ..Anchor::default()
        };

        // Even if header height grows by 40px after replay, restoring by leading_path lands at exact local offset!
        let mut shifted = blocks.clone();
        for b in &mut shifted {
            if b.path.is_some() {
                b.content_top += 40.0;
            }
        }
        let restored_y = resolve_restore_scroll_y(&shifted, &anchor);
        assert!((restored_y - (scroll_y + 40.0)).abs() < 0.01);
    }

    #[test]
    fn r1_restore_above_first_file_does_not_jump_to_file() {
        let mut blocks = sample_19_file_blocks();
        // Realistic top container padding (8px) above first measured block.
        for b in &mut blocks {
            b.content_top += 8.0;
        }
        // Scrolled at 0.0 (top padding + header at top, file_00 visible lower in 300px viewport).
        let (sec, sec_off) = leading_block(&blocks, 0.0).expect("header block");
        let (file, file_off) = leading_file_block(&blocks, 0.0, 300.0).expect("file in viewport");
        assert_eq!(sec.section_id, "header");
        assert!((sec_off - (-8.0)).abs() < 0.01);
        let anchor = Anchor {
            details_key: Some("commit:d3bba51".into()),
            details_section: Some(sec.section_id.clone()),
            details_section_offset_px: sec_off,
            leading_path: file.path.clone(),
            details_local_offset_px: file_off,
            details_scroll_y: 0.0,
            ..Anchor::default()
        };
        assert!(
            resolve_restore_scroll_y(&blocks, &anchor) < 0.5,
            "must stay at header top 0.0, got {}",
            resolve_restore_scroll_y(&blocks, &anchor)
        );

        // Scrolled to 4.0 inside top padding (still above block content_top = 8.0).
        let (sec_pad, sec_pad_off) = leading_block(&blocks, 4.0).expect("header block");
        let anchor_pad = Anchor {
            details_key: Some("commit:d3bba51".into()),
            details_section: Some(sec_pad.section_id.clone()),
            details_section_offset_px: sec_pad_off,
            leading_path: file.path.clone(),
            details_local_offset_px: 0.0,
            details_scroll_y: 4.0,
            ..Anchor::default()
        };
        let y_pad = resolve_restore_scroll_y(&blocks, &anchor_pad);
        assert!(
            (y_pad - 4.0).abs() < 0.5,
            "must preserve 4.0 top-padding offset without jumping to content_top 8.0, got {y_pad}"
        );

        // Scrolled to 65.0 inside header (still above first file at 220.0).
        let (sec2, sec2_off) = leading_block(&blocks, 65.0).expect("header block");
        let (file2, file2_off) =
            leading_file_block(&blocks, 65.0, 300.0).expect("file in viewport");
        let anchor2 = Anchor {
            details_key: Some("commit:d3bba51".into()),
            details_section: Some(sec2.section_id.clone()),
            details_section_offset_px: sec2_off,
            leading_path: file2.path.clone(),
            details_local_offset_px: file2_off,
            details_scroll_y: 65.0,
            ..Anchor::default()
        };
        let y2 = resolve_restore_scroll_y(&blocks, &anchor2);
        assert!(
            (y2 - 65.0).abs() < 0.5,
            "must preserve 65.0 header offset instead of jumping to file, got {y2}"
        );
    }

    #[test]
    fn r2_history_anchor_preserves_partial_leading_row_across_prepends_and_reorders() {
        let row_h = 52.0;
        let viewport_h = 400.0;
        let initial_250: Vec<String> = (1000..1250).map(|i| format!("commit:{i:040x}")).collect();

        // Scrolled to row 238 with 19.5px partial offset into row 238.
        let scroll_y = 238.0 * row_h + 19.5;
        let (top_key, top_off) = history_top_anchor(&initial_250, scroll_y, row_h).expect("anchor");
        assert_eq!(top_key, initial_250[238]);
        assert!((top_off - 19.5).abs() < 0.01);

        let anchor = Anchor {
            history_key: Some(initial_250[249].clone()),
            history_top_key: Some(top_key.clone()),
            history_top_offset_px: top_off,
            history_scroll_y: scroll_y,
            ..Anchor::default()
        };

        // Prepend 1,000 older commits (simulating background full history load).
        let mut prepended: Vec<String> = (0..1000).map(|i| format!("commit:{i:040x}")).collect();
        prepended.extend(initial_250.iter().cloned());

        let restored = resolve_history_restore_scroll_y(
            &prepended,
            &anchor,
            &initial_250[249],
            row_h,
            viewport_h,
        )
        .expect("restored y");
        let expected = 1238.0 * row_h + 19.5;
        assert!(
            (restored - expected).abs() < 0.01,
            "prepended History restore should preserve row key + partial offset: expected {expected}, got {restored}"
        );

        // Reorder rows so top_key moves to index 42.
        let mut reordered = initial_250.clone();
        reordered.reverse();
        let new_ix = reordered.iter().position(|k| k == &top_key).unwrap();
        let restored_reordered = resolve_history_restore_scroll_y(
            &reordered,
            &anchor,
            &initial_250[249],
            row_h,
            viewport_h,
        )
        .expect("reordered y");
        let expected_reordered = new_ix as f32 * row_h + 19.5;
        assert!(
            (restored_reordered - expected_reordered).abs() < 0.01,
            "reordered History restore should follow stable key: expected {expected_reordered}, got {restored_reordered}"
        );
    }

    #[test]
    fn reading_row_index_reaches_both_ends_and_is_monotonic() {
        let viewport = 220.0;
        let max_scroll = 880.0 - viewport; // 660

        assert_eq!(
            reading_row_index_uniform(0.0, max_scroll, viewport, 20, 44.0),
            Some(0)
        );
        assert_eq!(
            reading_row_index_uniform(max_scroll, max_scroll, viewport, 20, 44.0),
            Some(19)
        );

        let mut prev = 0;
        for step in 0..=66 {
            let y = step as f32 * 10.0;
            let ix = reading_row_index_uniform(y, max_scroll, viewport, 20, 44.0).unwrap();
            assert!(ix >= prev, "reading row must be monotonic at y={y}");
            prev = ix;
        }
        assert_eq!(prev, 19);
    }

    #[test]
    fn reveal_moves_only_for_an_obscured_row() {
        let reveal = |ix| minimal_reveal_scroll_y_uniform(ix, 20, 44.0, 88.0, 220.0);
        assert_eq!(reveal(2), None);
        assert_eq!(reveal(6), None);
        assert_eq!(reveal(7), Some(132.0));
        assert_eq!(reveal(1), Some(44.0));
        assert_eq!(reveal(20), None);
    }

    #[test]
    fn scrub_guard_suppresses_programmatic_scroll_and_coalesces_duplicates() {
        let mut guard = ScrubGuard::default();
        guard.begin_programmatic(240.0);
        // Programmatic reveal landing at 240.0 must NOT emit a scrub selection.
        assert!(!guard.should_scrub(240.0, "commit:b", "commit:a"));
        // Same key as committed must NOT re-emit.
        assert!(!guard.should_scrub(260.0, "commit:a", "commit:a"));
        // Genuine user wheel scroll moving to 310.0 emits once.
        assert!(guard.should_scrub(310.0, "commit:c", "commit:a"));
        // Momentum event staying on commit:c coalesces.
        assert!(!guard.should_scrub(320.0, "commit:c", "commit:c"));
    }

    #[test]
    fn double_click_produces_single_activation() {
        let mut guard = ScrubGuard::default();
        assert!(guard.accept_click("commit:9bf75d5", 1));
        assert!(!guard.accept_click("commit:9bf75d5", 2));
        // Clicking a different row activates normally.
        assert!(guard.accept_click("commit:13fc525", 1));
    }

    #[test]
    fn folder_toggle_and_source_purge_behave_cleanly() {
        let mut st = InspectorState::default();
        assert!(st.is_folder_expanded("src1", "commit:a", "crates/agent_ui"));
        assert!(!st.toggle_folder("src1", "commit:a", "crates/agent_ui"));
        assert!(!st.is_folder_expanded("src1", "commit:a", "crates/agent_ui"));
        assert!(st.toggle_folder("src1", "commit:a", "crates/agent_ui"));
        assert!(st.is_folder_expanded("src1", "commit:a", "crates/agent_ui"));

        st.toggle_folder("src1", "commit:a", "crates/agent_ui");
        st.purge_source("src1");
        assert!(st.record("src1", "commit:a").is_none());
    }
}
