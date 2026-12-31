//! Statistical aggregation and machine-readable JSON reporting for §10 Git benchmarks.

use serde_json::{Map, Value, json};

use super::sys::{EnvironmentInfo, MemorySample};

/// Summary distribution for a sequence of millisecond measurements.
#[derive(Debug, Clone, PartialEq)]
pub struct DistributionMs {
    pub samples: usize,
    pub min_ms: f64,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}

impl DistributionMs {
    /// Compute exact nearest-rank percentile statistics from millisecond observations.
    pub fn from_samples(raw: &[f64]) -> Self {
        if raw.is_empty() {
            return Self {
                samples: 0,
                min_ms: 0.0,
                mean_ms: 0.0,
                p50_ms: 0.0,
                p95_ms: 0.0,
                p99_ms: 0.0,
                max_ms: 0.0,
            };
        }
        let mut sorted: Vec<f64> = raw
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .collect();
        if sorted.is_empty() {
            return Self::from_samples(&[]);
        }
        sorted.sort_by(f64::total_cmp);
        let n = sorted.len();
        let sum: f64 = sorted.iter().sum();
        Self {
            samples: n,
            min_ms: sorted[0],
            mean_ms: sum / n as f64,
            p50_ms: percentile(&sorted, 0.50),
            p95_ms: percentile(&sorted, 0.95),
            p99_ms: percentile(&sorted, 0.99),
            max_ms: sorted[n - 1],
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "samples": self.samples,
            "min_ms": round3(self.min_ms),
            "mean_ms": round3(self.mean_ms),
            "p50_ms": round3(self.p50_ms),
            "p95_ms": round3(self.p95_ms),
            "p99_ms": round3(self.p99_ms),
            "max_ms": round3(self.max_ms),
        })
    }
}

/// Nearest-rank percentile on a non-empty ascending slice (`p` in `[0.0, 1.0]`).
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    let clamped = p.clamp(0.0, 1.0);
    if clamped <= 0.0 {
        return sorted[0];
    }
    let rank = (clamped * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Paired wall-clock and main-thread CPU timing distribution for a benchmark group.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupTiming {
    pub wall: DistributionMs,
    pub cpu: DistributionMs,
    pub process_cpu: DistributionMs,
}

impl GroupTiming {
    pub fn from_samples(wall_ms: &[f64], thread_cpu_ms: &[f64], process_cpu_ms: &[f64]) -> Self {
        Self {
            wall: DistributionMs::from_samples(wall_ms),
            cpu: DistributionMs::from_samples(thread_cpu_ms),
            process_cpu: DistributionMs::from_samples(process_cpu_ms),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "wall_ms": self.wall.to_json(),
            "cpu_ms": self.cpu.to_json(),
            "process_cpu_ms": self.process_cpu.to_json(),
        })
    }
}

/// Mounted node count summary over a measured group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MountStats {
    pub min: usize,
    pub median: usize,
    pub max: usize,
}

impl MountStats {
    pub fn from_counts(counts: &[usize]) -> Self {
        if counts.is_empty() {
            return Self::default();
        }
        let mut sorted = counts.to_vec();
        sorted.sort_unstable();
        Self {
            min: sorted[0],
            median: sorted[sorted.len() / 2],
            max: sorted[sorted.len() - 1],
        }
    }

    pub fn to_json(self) -> Value {
        json!({
            "min": self.min,
            "median": self.median,
            "max": self.max,
        })
    }
}

/// Budget comparison for §10 proposed acceptance targets.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetAssessment {
    pub metric: String,
    pub target_ms: f64,
    pub observed_ms: f64,
    pub met: bool,
}

impl BudgetAssessment {
    pub fn new(metric: impl Into<String>, target_ms: f64, observed_ms: f64) -> Self {
        Self {
            metric: metric.into(),
            target_ms,
            observed_ms,
            met: observed_ms <= target_ms,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "metric": self.metric,
            "target_ms": round3(self.target_ms),
            "observed_ms": round3(self.observed_ms),
            "met": self.met,
        })
    }
}

/// Named phase memory checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseMemory {
    pub phase: String,
    pub sample: MemorySample,
}

impl PhaseMemory {
    pub fn to_json(&self) -> Value {
        json!({
            "phase": self.phase,
            "rss_bytes": self.sample.rss_bytes,
            "rss_mib": round3(self.sample.rss_bytes as f64 / (1024.0 * 1024.0)),
            "peak_rss_bytes": self.sample.peak_rss_bytes,
            "peak_rss_mib": round3(self.sample.peak_rss_bytes as f64 / (1024.0 * 1024.0)),
        })
    }
}

/// Complete machine-readable §10 benchmark report emitted by `--bench-git <path>`.
#[derive(Debug, Clone)]
pub struct MetricsReport {
    pub schema: &'static str,
    pub env: EnvironmentInfo,
    pub repo_path: String,
    pub repo_tip_oid: String,
    pub total_commits_loaded: usize,
    pub total_commits_indexed: usize,
    pub window_size: [f32; 2],
    pub scale_factor: f32,
    pub theme: String,
    pub ibm_plex_sans: bool,
    pub groups: Map<String, Value>,
    pub budgets: Vec<BudgetAssessment>,
    pub memory_phases: Vec<PhaseMemory>,
    pub peak_rss_bytes: u64,
    pub notes: Vec<String>,
}

impl MetricsReport {
    pub fn to_json(&self) -> Value {
        let budgets_met = self.budgets.iter().filter(|b| b.met).count();
        let budgets_total = self.budgets.len();
        json!({
            "schema": self.schema,
            "environment": {
                "os": self.env.os,
                "arch": self.env.arch,
                "cpu_count": self.env.cpu_count,
                "backend": self.env.backend_feature,
                "build_profile": self.env.build_profile,
                "timestamp_unix_s": self.env.timestamp_unix_s,
                "window_size": self.window_size,
                "scale_factor": self.scale_factor,
                "theme": self.theme,
                "ibm_plex_sans": self.ibm_plex_sans,
            },
            "repository": {
                "path": self.repo_path,
                "tip_oid": self.repo_tip_oid,
                "total_commits_loaded": self.total_commits_loaded,
                "total_commits_indexed": self.total_commits_indexed,
            },
            "groups": self.groups,
            "budgets": {
                "met_count": budgets_met,
                "total_count": budgets_total,
                "all_met": budgets_met == budgets_total,
                "items": self.budgets.iter().map(BudgetAssessment::to_json).collect::<Vec<_>>(),
            },
            "memory": {
                "peak_rss_bytes": self.peak_rss_bytes,
                "peak_rss_mib": round3(self.peak_rss_bytes as f64 / (1024.0 * 1024.0)),
                "phases": self.memory_phases.iter().map(PhaseMemory::to_json).collect::<Vec<_>>(),
            },
            "notes": self.notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_match_nearest_rank() {
        let samples: Vec<f64> = (1..=100).map(|n| n as f64).collect();
        let dist = DistributionMs::from_samples(&samples);
        assert_eq!(dist.samples, 100);
        assert_eq!(dist.min_ms, 1.0);
        assert_eq!(dist.p50_ms, 50.0);
        assert_eq!(dist.p95_ms, 95.0);
        assert_eq!(dist.p99_ms, 99.0);
        assert_eq!(dist.max_ms, 100.0);
        assert!((dist.mean_ms - 50.5).abs() < 1e-9);
    }

    #[test]
    fn empty_distribution_is_zeroed() {
        let dist = DistributionMs::from_samples(&[]);
        assert_eq!(dist.samples, 0);
        assert_eq!(dist.p95_ms, 0.0);
    }

    #[test]
    fn mount_stats_computes_min_median_max() {
        let stats = MountStats::from_counts(&[40, 12, 24, 18, 30]);
        assert_eq!(stats.min, 12);
        assert_eq!(stats.median, 24);
        assert_eq!(stats.max, 40);
    }

    #[test]
    fn budget_assessment_checks_threshold() {
        let ok = BudgetAssessment::new("warm_search_p95", 100.0, 42.5);
        assert!(ok.met);
        let miss = BudgetAssessment::new("steady_pan_p95", 16.7, 19.2);
        assert!(!miss.met);
    }
}
