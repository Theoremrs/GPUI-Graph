//! Honest isolated single-input latency summaries and strict §11 scroll-preservation proofs.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

/// Statistical summary (in milliseconds) for a named group of isolated single-input timings.
#[derive(Debug, Clone, PartialEq)]
pub struct TimingSummary {
    pub count: usize,
    pub min_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl TimingSummary {
    /// Compute deterministic nearest-rank percentile summary from raw millisecond samples.
    pub fn from_samples(samples: &[f64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted: Vec<f64> = samples
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .collect();
        if sorted.is_empty() {
            return None;
        }
        sorted.sort_by(f64::total_cmp);
        let pct = |p: f64| -> f64 {
            let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
            let idx = rank.saturating_sub(1).min(sorted.len() - 1);
            sorted[idx]
        };
        Some(Self {
            count: sorted.len(),
            min_ms: sorted[0],
            p50_ms: pct(50.0),
            p95_ms: pct(95.0),
            max_ms: *sorted.last().expect("non-empty"),
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "count": self.count,
            "min_ms": round2(self.min_ms),
            "p50_ms": round2(self.p50_ms),
            "p95_ms": round2(self.p95_ms),
            "max_ms": round2(self.max_ms),
        })
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Collects honest isolated single-input-to-visible observations (never including pacing pauses).
#[derive(Debug, Default, Clone)]
pub struct TimingRecorder {
    groups: BTreeMap<String, Vec<f64>>,
}

impl TimingRecorder {
    pub fn record(&mut self, category: &str, elapsed_ms: f64) {
        if elapsed_ms.is_finite() && elapsed_ms >= 0.0 {
            self.groups
                .entry(category.to_owned())
                .or_default()
                .push(elapsed_ms);
        }
    }

    #[cfg(test)]
    pub fn summary(&self, category: &str) -> Option<TimingSummary> {
        self.groups
            .get(category)
            .and_then(|s| TimingSummary::from_samples(s))
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        for (k, samples) in &self.groups {
            if let Some(summary) = TimingSummary::from_samples(samples) {
                map.insert(k.clone(), summary.to_json());
            }
        }
        Value::Object(map)
    }
}

/// Captured Details-drawer state before or after a HEAD replay (§11 meaningful refresh invariant).
#[derive(Debug, Clone, PartialEq)]
pub struct RefreshStateSnapshot {
    pub tip: String,
    pub commit_count: usize,
    pub key: String,
    pub is_details_tab: bool,
    pub files_open: bool,
    pub expanded_files: BTreeSet<String>,
    pub details_scroll_y: f32,
    pub details_section: Option<String>,
    pub leading_path: Option<String>,
    pub leading_path_offset_px: f32,
}

/// Pure, strict verification of the §11 19-file scroll preservation invariant.
///
/// Fails if:
/// - HEAD did not actually advance or commit count did not increase.
/// - Selection or tab changed.
/// - Scroll offset was zero before replay (meaningless test!) or reset toward the top after replay.
/// - Top of the Details viewport was still in `"header"` rather than scrolled into the changed files.
/// - Leading visible changed file path is missing/empty before replay or shifted after replay.
/// - Local offset inside the leading visible path drifted across replay.
/// - Expanded file disclosures were empty before replay or lost after replay.
pub fn verify_scroll_preservation(
    before: &RefreshStateSnapshot,
    after: &RefreshStateSnapshot,
    max_scroll_drift_px: f32,
) -> Result<(), String> {
    if before.tip == after.tip {
        return Err(format!(
            "replay did not advance HEAD: still at {}",
            after.tip
        ));
    }
    if after.commit_count <= before.commit_count {
        return Err(format!(
            "replay did not add commits: before {}, after {}",
            before.commit_count, after.commit_count
        ));
    }
    if before.key != after.key {
        return Err(format!(
            "selection drifted on replay: expected {}, got {}",
            before.key, after.key
        ));
    }
    if !before.is_details_tab || !after.is_details_tab {
        return Err("Details tab must stay active across replay".into());
    }
    if before.files_open != after.files_open {
        return Err(format!(
            "files_open changed across replay: {} -> {}",
            before.files_open, after.files_open
        ));
    }
    if before.expanded_files.is_empty() {
        return Err(
            "meaningful 19-file refresh test requires at least one expanded file before replay"
                .into(),
        );
    }
    if before.expanded_files != after.expanded_files {
        return Err(format!(
            "expanded_files lost or mutated across replay: {:?} -> {:?}",
            before.expanded_files, after.expanded_files
        ));
    }
    if before.details_scroll_y <= 10.0 {
        return Err(format!(
            "meaningful 19-file refresh test requires nonzero scroll offset (> 10px), got {:.1}px",
            before.details_scroll_y
        ));
    }
    if after.details_scroll_y <= 10.0 {
        return Err(format!(
            "Details drawer reset to top on replay: {:.1}px -> {:.1}px",
            before.details_scroll_y, after.details_scroll_y
        ));
    }
    let drift = (after.details_scroll_y - before.details_scroll_y).abs();
    if drift > max_scroll_drift_px {
        return Err(format!(
            "Details scroll drifted by {drift:.1}px across replay ({:.1}px -> {:.1}px, limit {max_scroll_drift_px:.1}px)",
            before.details_scroll_y, after.details_scroll_y
        ));
    }
    match before.details_section.as_deref() {
        None | Some("") | Some("header") => {
            return Err(format!(
                "meaningful 19-file refresh test must scroll past the header into the file list, got section {:?}",
                before.details_section
            ));
        }
        Some(_) => {}
    }
    let before_path = before
        .leading_path
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            "meaningful 19-file refresh test requires an actual nonempty leading visible file path before replay".to_owned()
        })?;
    let after_path = after
        .leading_path
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            format!("leading visible file path disappeared across replay (was {before_path})")
        })?;
    if before_path != after_path {
        return Err(format!(
            "leading visible path shifted across replay: {before_path:?} -> {after_path:?}"
        ));
    }
    if !before.leading_path_offset_px.is_finite() || before.leading_path_offset_px < 0.0 {
        return Err(format!(
            "invalid pre-replay leading path local offset: {}",
            before.leading_path_offset_px
        ));
    }
    let local_drift = (after.leading_path_offset_px - before.leading_path_offset_px).abs();
    if local_drift > max_scroll_drift_px {
        return Err(format!(
            "leading path local offset drifted by {local_drift:.1}px across replay ({:.1}px -> {:.1}px, limit {max_scroll_drift_px:.1}px)",
            before.leading_path_offset_px, after.leading_path_offset_px
        ));
    }
    Ok(())
}

/// Pure verification for §1 step 5 (`9bf75d5` with collapsed files surviving replay).
pub fn verify_collapsed_refresh(
    before: &RefreshStateSnapshot,
    after: &RefreshStateSnapshot,
) -> Result<(), String> {
    if before.tip == after.tip {
        return Err(format!(
            "replay did not advance HEAD: still at {}",
            after.tip
        ));
    }
    if before.key != after.key {
        return Err(format!(
            "selection drifted on replay: expected {}, got {}",
            before.key, after.key
        ));
    }
    if !before.is_details_tab || !after.is_details_tab {
        return Err("Details tab must stay active across replay".into());
    }
    if before.files_open {
        return Err("expected changed-files group to be collapsed before replay".into());
    }
    if after.files_open {
        return Err("collapsed changed-files group reopened unexpectedly on replay".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_19file_before() -> RefreshStateSnapshot {
        RefreshStateSnapshot {
            tip: "78edf1d".into(),
            commit_count: 13,
            key: "commit:d3bba51492c0d68d92de388204f6e257fd2b0740".into(),
            is_details_tab: true,
            files_open: true,
            expanded_files: BTreeSet::from(["crates/acp_thread/src/acp_thread.rs".into()]),
            details_scroll_y: 540.0,
            details_section: Some("file:crates/acp_thread/src/compaction.rs".into()),
            leading_path: Some("crates/acp_thread/src/compaction.rs".into()),
            leading_path_offset_px: 12.0,
        }
    }

    #[test]
    fn scroll_preservation_accepts_preserved_state() {
        let before = sample_19file_before();
        let mut after = before.clone();
        after.tip = "d5b6a7f".into();
        after.commit_count = 14;
        after.details_scroll_y = 540.5;
        after.leading_path_offset_px = 12.5;
        assert!(verify_scroll_preservation(&before, &after, 2.0).is_ok());
    }

    #[test]
    fn scroll_preservation_rejects_reset_to_top() {
        let before = sample_19file_before();
        let mut after = before.clone();
        after.tip = "d5b6a7f".into();
        after.commit_count = 14;
        after.details_scroll_y = 0.0;
        let err = verify_scroll_preservation(&before, &after, 2.0).unwrap_err();
        assert!(err.contains("reset to top"), "{err}");
    }

    #[test]
    fn scroll_preservation_rejects_header_or_missing_leading_path() {
        let mut header_before = sample_19file_before();
        header_before.details_section = Some("header".into());
        let mut after = header_before.clone();
        after.tip = "d5b6a7f".into();
        after.commit_count = 14;
        let err = verify_scroll_preservation(&header_before, &after, 2.0).unwrap_err();
        assert!(err.contains("header"), "{err}");

        let mut no_path = sample_19file_before();
        no_path.leading_path = None;
        let mut after2 = no_path.clone();
        after2.tip = "d5b6a7f".into();
        after2.commit_count = 14;
        let err2 = verify_scroll_preservation(&no_path, &after2, 2.0).unwrap_err();
        assert!(
            err2.contains("nonempty leading visible file path"),
            "{err2}"
        );
    }

    #[test]
    fn scroll_preservation_rejects_lost_expanded_file_or_shifted_path_or_local_drift() {
        let before = sample_19file_before();
        let mut after = before.clone();
        after.tip = "d5b6a7f".into();
        after.commit_count = 14;
        after.expanded_files.clear();
        assert!(verify_scroll_preservation(&before, &after, 2.0).is_err());

        let mut after_shift = before.clone();
        after_shift.tip = "d5b6a7f".into();
        after_shift.commit_count = 14;
        after_shift.leading_path = Some("Cargo.lock".into());
        assert!(verify_scroll_preservation(&before, &after_shift, 2.0).is_err());

        let mut after_local_drift = before.clone();
        after_local_drift.tip = "d5b6a7f".into();
        after_local_drift.commit_count = 14;
        after_local_drift.leading_path_offset_px = 45.0;
        assert!(verify_scroll_preservation(&before, &after_local_drift, 2.0).is_err());
    }

    #[test]
    fn timing_summary_percentiles_are_deterministic() {
        let mut rec = TimingRecorder::default();
        for v in [12.0, 4.0, 8.0, 20.0, 16.0, 2.0, 6.0, 10.0, 14.0, 18.0] {
            rec.record("warm_search_type", v);
        }
        let s = rec.summary("warm_search_type").expect("recorded");
        assert_eq!(s.count, 10);
        assert_eq!(s.min_ms, 2.0);
        assert_eq!(s.p50_ms, 10.0);
        assert_eq!(s.p95_ms, 20.0);
        assert_eq!(s.max_ms, 20.0);
    }
}
