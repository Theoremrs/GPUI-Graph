//! A made-up fleet. Every name, reading and message here is invented.

use std::collections::BTreeMap;

use crate::builds::{Build, BuildQueue, BuildState, Hold};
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
        taken_at: Some("14:32".into()),
        origin: Origin::Synthetic,
        machines: machines(),
        runs: runs(),
        queue: vec![
            Job {
                id: "integration-tests".into(),
                title: "Integration tests".into(),
                memory: 8.0,
                cores: 4,
                disk: 12.0,
            },
            Job {
                id: "docs".into(),
                title: "Build the docs".into(),
                memory: 2.0,
                cores: 2,
                disk: 1.0,
            },
        ],
        builds: builds(),
    }
}

/// One of each: a plain queue, one with a build at work and two short of disk space, an empty one,
/// one nobody could read, and the last word from a machine that went away.
fn builds() -> BTreeMap<String, BuildQueue> {
    use BuildState::{Compiling, Held, Waiting};
    let queue = |current, entries: &[(&str, &str, BuildState)]| BuildQueue::Known {
        builds: entries
            .iter()
            .map(|(id, name, state)| Build {
                id: (*id).into(),
                name: (*name).into(),
                state: *state,
            })
            .collect(),
        current,
    };
    [
        (LAPTOP, queue(true, &[])),
        (
            MINI,
            queue(
                true,
                &[
                    ("m1", "Search engine", Waiting),
                    ("m2", "Gateway", Waiting),
                    ("m3", "Handbook", Waiting),
                    ("m4", "Search tools", Waiting),
                    ("m5", "Site", Waiting),
                ],
            ),
        ),
        (
            BUILD,
            queue(
                true,
                &[
                    ("b1", "Search engine", Compiling),
                    ("b4", "Handbook", Waiting),
                    ("b2", "Gateway", Held(Hold::Disk)),
                    ("b3", "Search engine", Held(Hold::Disk)),
                ],
            ),
        ),
        (RUNNER, BuildQueue::Unavailable),
        (RIG, queue(false, &[("r1", "Search tools", Waiting)])),
    ]
    .map(|(machine, queue)| (machine.to_string(), queue))
    .into()
}

fn machines() -> Vec<Machine> {
    vec![
        Machine {
            id: LAPTOP.into(),
            name: "Laptop".into(),
            kind: Kind::Laptop,
            system: "macOS".into(),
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
            id: MINI.into(),
            name: "Mac mini".into(),
            kind: Kind::Desktop,
            system: "macOS".into(),
            link: Link::Connected,
            cores: 10,
            cpu: Some(Reading::reported(12.0, 4)),
            memory: memory(32.0, 23.8, 4),
            disk_free: Some(Reading::reported(388.0, 4)),
            cpu_history: history(&[18.0, 9.0, 22.0, 11.0, 12.0], 4.0),
            memory_history: history(&[27.0, 25.0, 26.0, 25.6], 0.8),
        },
        Machine {
            id: BUILD.into(),
            name: "Build server".into(),
            kind: Kind::Server,
            system: "Linux".into(),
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
            id: RUNNER.into(),
            name: "Linux runner".into(),
            kind: Kind::Runner,
            system: "Linux".into(),
            link: Link::Connected,
            cores: 8,
            cpu: Some(Reading::estimated(100.0, 6)),
            memory: memory(24.0, 14.6, 6),
            disk_free: Some(Reading::reported(73.0, 22 * 60)),
            cpu_history: history(&[88.0, 97.0, 100.0, 100.0], 3.0),
            memory_history: history(&[36.0, 40.0, 38.0, 39.2], 1.5),
        },
        Machine {
            id: RIG.into(),
            name: "Bench rig".into(),
            kind: Kind::Rig,
            system: "Linux".into(),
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
            id: "onboarding-copy".into(),
            machine: LAPTOP.into(),
            title: "Shorten onboarding".into(),
            workspace: "site".into(),
            branch: "copy-pass".into(),
            agent: "Claude".into(),
            state: RunState::NeedsYou,
            started: "14:05".into(),
            memory: Some(Reading::reported(0.9, 2)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
            id: "filter-review".into(),
            machine: LAPTOP.into(),
            title: "Review search filters".into(),
            workspace: "search".into(),
            branch: "filters".into(),
            agent: "Codex".into(),
            state: RunState::Running,
            started: "14:21".into(),
            memory: Some(Reading::reported(1.6, 2)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
            id: "release-notes".into(),
            machine: MINI.into(),
            title: "Draft release notes".into(),
            workspace: "handbook".into(),
            branch: "notes-4.2".into(),
            agent: "Claude".into(),
            state: RunState::Running,
            started: "14:27".into(),
            memory: Some(Reading::reported(0.7, 4)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
            id: "type-check".into(),
            machine: BUILD.into(),
            title: "Fix type errors".into(),
            workspace: "search".into(),
            branch: "strict-types".into(),
            agent: "Codex".into(),
            state: RunState::Running,
            started: "14:12".into(),
            memory: Some(Reading::reported(3.4, 3)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
            thread: vec![
                turn(Person, "14:12", "Turn on strict types and fix what breaks."),
                turn(Agent, "14:29", "41 of 58 errors fixed. Checking the rest."),
            ],
        },
        Run {
            id: INDEX_RUN.into(),
            machine: BUILD.into(),
            title: "Rebuild search index".into(),
            workspace: "search".into(),
            branch: "index-v2".into(),
            agent: "Claude".into(),
            state: RunState::Running,
            started: "14:21".into(),
            memory: Some(Reading::reported(38.4, 3)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
            id: "api-tests".into(),
            machine: BUILD.into(),
            title: "Repair API tests".into(),
            workspace: "gateway".into(),
            branch: "flaky-tests".into(),
            agent: "Claude".into(),
            state: RunState::Running,
            started: "13:58".into(),
            memory: Some(Reading::reported(6.1, 3)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
            id: "dependency-scan".into(),
            machine: RUNNER.into(),
            title: "Scan dependencies".into(),
            workspace: "gateway".into(),
            branch: "main".into(),
            agent: "Codex".into(),
            state: RunState::Running,
            started: "14:09".into(),
            memory: Some(Reading::reported(2.2, 6)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
            id: "link-check".into(),
            machine: RUNNER.into(),
            title: "Check handbook links".into(),
            workspace: "handbook".into(),
            branch: "main".into(),
            agent: "Claude".into(),
            state: RunState::Running,
            started: "14:25".into(),
            memory: Some(Reading::reported(0.5, 6)),
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
            thread: vec![
                turn(Person, "14:25", "Find dead links in the handbook."),
                turn(Agent, "14:31", "Six dead links so far."),
            ],
        },
        Run {
            id: "benchmarks".into(),
            machine: RIG.into(),
            title: "Compare index speed".into(),
            workspace: "search".into(),
            branch: "index-v2".into(),
            agent: "Codex".into(),
            state: RunState::NoWord,
            started: "11:10".into(),
            memory: None,
            doing: "".into(),
            cpu: None,
            active_s: None,
            delta: None,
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
