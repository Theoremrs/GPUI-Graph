//! A made-up fleet. Every name, reading and message here is invented.

use crate::telemetry::{
    Fleet, Job, Kind, Link, Machine, Memory, Origin, Reading, Run, RunState, Speaker, Turn,
};

pub const LAPTOP: &str = "laptop";
pub const MINI: &str = "mac-mini";
pub const BUILD: &str = "build-server";
pub const RUNNER: &str = "linux-runner";
pub const RIG: &str = "bench-rig";
pub const INDEX_RUN: &str = "index-rebuild";

/// Samples in each history, 15 s apart: the last 15 minutes.
const SAMPLES: usize = 60;

/// A history that drifts between `points` and always ends on the last one. The wobble is fixed, so
/// the same fleet is drawn every time.
fn history(points: &[f32], wobble: f32) -> Vec<Option<f32>> {
    let last = SAMPLES - 1;
    (0..SAMPLES)
        .map(|ix| {
            let along = ix as f32 / last as f32 * (points.len() - 1) as f32;
            let from = (along as usize).min(points.len() - 2);
            let base = points[from] + (points[from + 1] - points[from]) * (along - from as f32);
            let t = ix as f32;
            let noise = (t * 1.7).sin() * 0.6 + (t * 0.61 + 1.0).sin() * 0.4;
            let settle = if ix == last { 0.0 } else { 1.0 };
            Some((base + noise * wobble * settle).clamp(0.0, 100.0))
        })
        .collect()
}

fn memory(total: f32, available: f32, age_s: u32) -> Memory {
    Memory {
        total,
        available: Some(Reading::reported(available, age_s)),
        free: None,
    }
}

fn turn(speaker: Speaker, at: &'static str, text: &'static str) -> Turn {
    Turn { speaker, at, text }
}

pub fn fleet() -> Fleet {
    Fleet {
        taken_at: "14:32",
        origin: Origin::Synthetic,
        machines: machines(),
        runs: runs(),
        queue: vec![
            Job {
                title: "Integration tests",
                memory: 8.0,
                cores: 4,
                disk: 12.0,
            },
            Job {
                title: "Build the docs",
                memory: 2.0,
                cores: 2,
                disk: 1.0,
            },
        ],
    }
}

fn machines() -> Vec<Machine> {
    vec![
        Machine {
            id: LAPTOP,
            name: "Laptop",
            kind: Kind::Laptop,
            system: "macOS",
            link: Link::Connected,
            cores: 10,
            cpu: Some(Reading::reported(46.0, 2)),
            memory: memory(32.0, 13.4, 2),
            // Too full for the next job, though it has the memory and the cores.
            disk_free: Some(Reading::reported(6.4, 2)),
            cpu_history: history(&[28.0, 34.0, 62.0, 40.0, 38.0, 46.0], 7.0),
            memory_history: history(&[52.0, 54.0, 57.0, 58.0], 1.2),
        },
        Machine {
            id: MINI,
            name: "Mac mini",
            kind: Kind::Desktop,
            system: "macOS",
            link: Link::Connected,
            cores: 10,
            cpu: Some(Reading::reported(12.0, 4)),
            memory: memory(32.0, 23.8, 4),
            disk_free: Some(Reading::reported(388.0, 4)),
            cpu_history: history(&[18.0, 9.0, 22.0, 11.0, 12.0], 4.0),
            memory_history: history(&[27.0, 25.0, 26.0, 25.6], 0.8),
        },
        Machine {
            id: BUILD,
            name: "Build server",
            kind: Kind::Server,
            system: "Linux",
            link: Link::Connected,
            cores: 16,
            cpu: Some(Reading::reported(88.0, 3)),
            memory: memory(64.0, 5.9, 3),
            disk_free: Some(Reading::reported(41.0, 3)),
            cpu_history: history(&[31.0, 36.0, 58.0, 79.0, 90.0, 86.0, 88.0], 4.0),
            memory_history: history(&[38.0, 41.0, 55.0, 72.0, 84.0, 90.0, 90.8], 1.0),
        },
        // Its CPU is only estimated, so 100% does not make it strained. Memory was measured.
        Machine {
            id: RUNNER,
            name: "Linux runner",
            kind: Kind::Runner,
            system: "Linux",
            link: Link::Connected,
            cores: 8,
            cpu: Some(Reading::estimated(100.0, 6)),
            memory: memory(24.0, 14.6, 6),
            disk_free: Some(Reading::reported(73.0, 22 * 60)),
            cpu_history: history(&[88.0, 97.0, 100.0, 100.0], 3.0),
            memory_history: history(&[36.0, 40.0, 38.0, 39.2], 1.5),
        },
        Machine {
            id: RIG,
            name: "Bench rig",
            kind: Kind::Rig,
            system: "Linux",
            link: Link::Offline {
                last_seen_s: 3 * 3600,
            },
            cores: 32,
            cpu: None,
            memory: memory(128.0, 96.0, 3 * 3600),
            disk_free: None,
            cpu_history: Vec::new(),
            memory_history: Vec::new(),
        },
    ]
}

fn runs() -> Vec<Run> {
    use Speaker::{Agent, Command, Person};
    vec![
        Run {
            id: "onboarding-copy",
            machine: LAPTOP,
            title: "Shorten onboarding",
            workspace: "site",
            branch: "copy-pass",
            agent: "Claude",
            state: RunState::NeedsYou,
            started: "14:05",
            memory: Some(Reading::reported(0.9, 2)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "14:05",
                    "Shorten the first three onboarding screens.",
                ),
                turn(
                    Agent,
                    "14:18",
                    "Two versions are ready. Which one should I keep?",
                ),
            ],
        },
        Run {
            id: "filter-review",
            machine: LAPTOP,
            title: "Review search filters",
            workspace: "search",
            branch: "filters",
            agent: "Codex",
            state: RunState::Running,
            started: "14:21",
            memory: Some(Reading::reported(1.6, 2)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "14:21",
                    "Review the filter changes before I merge them.",
                ),
                turn(Agent, "14:30", "Reading the date filter tests now."),
            ],
        },
        Run {
            id: "release-notes",
            machine: MINI,
            title: "Draft release notes",
            workspace: "handbook",
            branch: "notes-4.2",
            agent: "Claude",
            state: RunState::Running,
            started: "14:27",
            memory: Some(Reading::reported(0.7, 4)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "14:27",
                    "Draft the 4.2 notes from the merged changes.",
                ),
                turn(
                    Agent,
                    "14:31",
                    "Grouping 23 changes by the people they affect.",
                ),
            ],
        },
        Run {
            id: "type-check",
            machine: BUILD,
            title: "Fix type errors",
            workspace: "search",
            branch: "strict-types",
            agent: "Codex",
            state: RunState::Running,
            started: "14:12",
            memory: Some(Reading::reported(3.4, 3)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(Person, "14:12", "Turn on strict types and fix what breaks."),
                turn(Agent, "14:29", "41 of 58 errors fixed. Checking the rest."),
            ],
        },
        Run {
            id: INDEX_RUN,
            machine: BUILD,
            title: "Rebuild search index",
            workspace: "search",
            branch: "index-v2",
            agent: "Claude",
            state: RunState::Running,
            started: "14:21",
            memory: Some(Reading::reported(38.4, 3)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "14:21",
                    "Rebuild the whole index, and keep the old one loaded so we can compare results.",
                ),
                turn(
                    Agent,
                    "14:22",
                    "Building 24 shards at once. The old index stays in memory until the comparison is done.",
                ),
                turn(Command, "14:22", "index rebuild --shards 24 --keep-old"),
                turn(
                    Agent,
                    "14:31",
                    "17 of 24 shards built. Both indexes are loaded.",
                ),
            ],
        },
        Run {
            id: "api-tests",
            machine: BUILD,
            title: "Repair API tests",
            workspace: "gateway",
            branch: "flaky-tests",
            agent: "Claude",
            state: RunState::Running,
            started: "13:58",
            memory: Some(Reading::reported(6.1, 3)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "13:58",
                    "Find out why the API tests fail one time in ten.",
                ),
                turn(
                    Agent,
                    "14:26",
                    "It is a shared port. Running the suite 50 times to confirm.",
                ),
            ],
        },
        Run {
            id: "dependency-scan",
            machine: RUNNER,
            title: "Scan dependencies",
            workspace: "gateway",
            branch: "main",
            agent: "Codex",
            state: RunState::Running,
            started: "14:09",
            memory: Some(Reading::reported(2.2, 6)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "14:09",
                    "Check every dependency for known problems.",
                ),
                turn(Agent, "14:30", "312 of 480 checked. Two need an update."),
            ],
        },
        Run {
            id: "link-check",
            machine: RUNNER,
            title: "Check handbook links",
            workspace: "handbook",
            branch: "main",
            agent: "Claude",
            state: RunState::Running,
            started: "14:25",
            memory: Some(Reading::reported(0.5, 6)),
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(Person, "14:25", "Find dead links in the handbook."),
                turn(Agent, "14:31", "Six dead links so far."),
            ],
        },
        Run {
            id: "benchmarks",
            machine: RIG,
            title: "Compare index speed",
            workspace: "search",
            branch: "index-v2",
            agent: "Codex",
            state: RunState::NoWord,
            started: "11:10",
            memory: None,
            doing: "",
            cpu: None,
            active_s: None,
            thread: vec![
                turn(
                    Person,
                    "11:10",
                    "Benchmark the new index against the old one.",
                ),
                turn(Agent, "11:32", "First pass done. Starting the second."),
            ],
        },
    ]
}
