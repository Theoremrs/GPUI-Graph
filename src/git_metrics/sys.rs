//! Low-overhead system telemetry for native GPUI benchmarks:
//! - Main-thread CPU time (`CLOCK_THREAD_CPUTIME_ID`) and process CPU time (`CLOCK_PROCESS_CPUTIME_ID`)
//! - Current and peak resident set size (RSS in bytes via macOS Mach `task_info` + `getrusage`)
//! - Hardware, OS, and compiled backend metadata

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Resident memory sample in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemorySample {
    /// Current resident set size in bytes.
    pub rss_bytes: u64,
    /// High-water mark resident set size in bytes observed for this process.
    pub peak_rss_bytes: u64,
}

/// Snapshot of monotonic wall-independent CPU clocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuInstant {
    /// Calling thread CPU time in nanoseconds.
    pub thread_ns: u64,
    /// Process-wide CPU time in nanoseconds (sum across threads).
    pub process_ns: u64,
}

impl CpuInstant {
    /// Capture current thread and process CPU clocks.
    pub fn now() -> Self {
        Self {
            thread_ns: thread_cpu_time_ns(),
            process_ns: process_cpu_time_ns(),
        }
    }

    /// Thread CPU elapsed duration since `earlier`.
    pub fn thread_elapsed_since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.thread_ns.saturating_sub(earlier.thread_ns))
    }

    /// Process CPU elapsed duration since `earlier`.
    pub fn process_elapsed_since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.process_ns.saturating_sub(earlier.process_ns))
    }
}

/// Runtime and compile-time environment metadata recorded alongside benchmark observations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentInfo {
    pub os: String,
    pub arch: String,
    pub cpu_count: usize,
    pub backend_feature: &'static str,
    pub build_profile: &'static str,
    pub timestamp_unix_s: u64,
}

impl EnvironmentInfo {
    pub fn capture() -> Self {
        let backend_feature = if cfg!(feature = "upstream") {
            "upstream"
        } else if cfg!(feature = "fast") {
            "fast"
        } else {
            "none"
        };
        let build_profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        let cpu_count = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);
        let timestamp_unix_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            cpu_count,
            backend_feature,
            build_profile,
            timestamp_unix_s,
        }
    }
}

#[cfg(unix)]
#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[cfg(target_os = "macos")]
const CLOCK_PROCESS_CPUTIME_ID: i32 = 12;
#[cfg(target_os = "macos")]
const CLOCK_THREAD_CPUTIME_ID: i32 = 16;

#[cfg(target_os = "linux")]
const CLOCK_PROCESS_CPUTIME_ID: i32 = 2;
#[cfg(target_os = "linux")]
const CLOCK_THREAD_CPUTIME_ID: i32 = 3;

#[cfg(unix)]
unsafe extern "C" {
    fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn read_clock_ns(clk_id: i32) -> u64 {
    let mut ts = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid aligned `timespec` struct for `clock_gettime`.
    let rc = unsafe { clock_gettime(clk_id, &mut ts) };
    if rc != 0 || ts.tv_sec < 0 || ts.tv_nsec < 0 {
        return 0;
    }
    (ts.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.tv_nsec as u64)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_clock_ns(_clk_id: i32) -> u64 {
    0
}

/// Calling thread CPU time in nanoseconds.
pub fn thread_cpu_time_ns() -> u64 {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        read_clock_ns(CLOCK_THREAD_CPUTIME_ID)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        0
    }
}

/// Process-wide CPU time in nanoseconds.
pub fn process_cpu_time_ns() -> u64 {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        read_clock_ns(CLOCK_PROCESS_CPUTIME_ID)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        0
    }
}

/// Sample current and peak resident set size (bytes) for the current process.
pub fn memory_sample() -> MemorySample {
    #[cfg(target_os = "macos")]
    {
        macos_memory_sample()
    }
    #[cfg(target_os = "linux")]
    {
        linux_memory_sample()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        MemorySample::default()
    }
}

#[cfg(target_os = "macos")]
fn macos_memory_sample() -> MemorySample {
    #[repr(C)]
    #[derive(Default)]
    struct TimeValue {
        seconds: i32,
        microseconds: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: TimeValue,
        system_time: TimeValue,
        policy: i32,
        suspend_count: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Timeval {
        tv_sec: i64,
        tv_usec: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Rusage {
        ru_utime: Timeval,
        ru_stime: Timeval,
        ru_maxrss: i64,
        ru_ixrss: i64,
        ru_idrss: i64,
        ru_isrss: i64,
        ru_minflt: i64,
        ru_majflt: i64,
        ru_nswap: i64,
        ru_inblock: i64,
        ru_oublock: i64,
        ru_msgsnd: i64,
        ru_msgrcv: i64,
        ru_nsignals: i64,
        ru_nvcsw: i64,
        ru_nivcsw: i64,
    }

    const MACH_TASK_BASIC_INFO: u32 = 20;
    const KERN_SUCCESS: i32 = 0;
    const RUSAGE_SELF: i32 = 0;

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut MachTaskBasicInfo,
            task_info_out_cnt: *mut u32,
        ) -> i32;
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }

    let mut info = MachTaskBasicInfo::default();
    let mut count = (std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<u32>()) as u32;
    // SAFETY: `info` matches macOS `mach_task_basic_info` layout and `count` is in `natural_t` units.
    let kr = unsafe { task_info(mach_task_self_, MACH_TASK_BASIC_INFO, &mut info, &mut count) };
    let (rss_bytes, mach_peak) = if kr == KERN_SUCCESS {
        (info.resident_size, info.resident_size_max)
    } else {
        (0, 0)
    };

    let mut usage = Rusage::default();
    // SAFETY: `usage` matches macOS 64-bit `struct rusage`. On macOS `ru_maxrss` is in bytes.
    let ru_peak = if unsafe { getrusage(RUSAGE_SELF, &mut usage) } == 0 && usage.ru_maxrss > 0 {
        usage.ru_maxrss as u64
    } else {
        0
    };

    MemorySample {
        rss_bytes,
        peak_rss_bytes: mach_peak.max(ru_peak).max(rss_bytes),
    }
}

#[cfg(target_os = "linux")]
fn linux_memory_sample() -> MemorySample {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return MemorySample::default();
    };
    let parse_kb = |prefix: &str| -> u64 {
        status
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|val| val.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1024)
    };
    let rss_bytes = parse_kb("VmRSS:");
    let peak_rss_bytes = parse_kb("VmHWM:").max(rss_bytes);
    MemorySample {
        rss_bytes,
        peak_rss_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_clocks_advance_under_work() {
        let start = CpuInstant::now();
        let mut acc = 0u64;
        for i in 0..500_000u64 {
            acc = acc.wrapping_add(i.wrapping_mul(31));
        }
        std::hint::black_box(acc);
        let end = CpuInstant::now();
        assert!(end.thread_ns >= start.thread_ns);
        assert!(end.process_ns >= start.process_ns);
        assert!(
            end.thread_elapsed_since(start).as_nanos() > 0,
            "thread CPU clock should observe real CPU work"
        );
    }

    #[test]
    fn memory_sample_reports_nonzero_rss() {
        let sample = memory_sample();
        assert!(sample.rss_bytes > 0, "current RSS must be positive");
        assert!(
            sample.peak_rss_bytes >= sample.rss_bytes,
            "peak RSS ({}) must be >= current RSS ({})",
            sample.peak_rss_bytes,
            sample.rss_bytes
        );
    }
}
