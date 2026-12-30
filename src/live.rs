//! A fleet read from a local file that something else keeps up to date.
//!
//! The file holds readings with the time each was taken, so ages are always real: when nothing
//! refreshes it, its readings turn old and stop supporting any verdict. A field the source did not
//! report stays missing here too.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::builds::{Build, BuildQueue, from_board};
use crate::collect::{Agent, Host, Queued, Report};
use crate::delta::{Saved, matched_thread};
use crate::host::{MOST_MACHINES, MOST_RUNS};
use crate::telemetry::{
    FRESH_FOR_S, Fleet, Job, Kind, Link, Machine, Memory, Origin, Reading, Run, RunState,
    seconds_of_day,
};

/// Seconds between points of a history, and how many points it has: the last 15 minutes.
const STEP_S: u64 = 15;
const STEPS: u64 = 60;
/// A machine that has not answered for this long counts as offline.
const OFFLINE_AFTER_S: u64 = 600;

struct Sample {
    at: u64,
    cpu: Option<f32>,
    available: Option<f32>,
    disk: Option<f32>,
}

struct LiveMachine {
    id: String,
    name: String,
    kind: Kind,
    system: String,
    cores: u16,
    total: f32,
    /// Oldest first.
    samples: Vec<Sample>,
    /// Why the last attempt to read it failed.
    trouble: Option<String>,
    builds: LiveQueue,
}

/// The last queue a machine reported. It stays when a later answer has none, and ages.
#[derive(Clone, Default)]
struct LiveQueue {
    last: Option<(u64, Vec<Build>)>,
    /// The newest answer said nothing about the queue.
    missed: bool,
}

impl LiveQueue {
    fn at(&self, now: u64) -> BuildQueue {
        match &self.last {
            None => BuildQueue::Unavailable,
            Some((at, builds)) => BuildQueue::Known {
                builds: builds.clone(),
                current: !self.missed && *at <= now && age(*at, now) <= FRESH_FOR_S,
            },
        }
    }
}

struct LiveRun {
    run: Run,
    active_at: Option<u64>,
    /// Memory in GB and percent of the machine's CPU, with the time they were read.
    used: Option<(u64, f32, Option<f32>)>,
}

pub struct Snapshot {
    from: String,
    machines: Vec<LiveMachine>,
    runs: Vec<LiveRun>,
}

impl Snapshot {
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::with_status(text, &Saved::default())
    }

    pub fn clear_links(&mut self) {
        for live in &mut self.runs {
            live.run.delta = None;
        }
    }

    /// `saved` is only consulted for runs that name their conversation themselves.
    pub fn with_status(text: &str, saved: &Saved) -> Result<Self, String> {
        let root: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let machines = list(&root, "machines")?
            .iter()
            .map(parse_machine)
            .collect::<Result<Vec<_>, _>>()?;
        let rows = list(&root, "runs")?;
        let runs = rows
            .iter()
            .map(|row| {
                let mut live = parse_run(row)?;
                live.run.delta = matched_thread(&row["delta"], rows, saved);
                Ok::<_, String>(live)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if machines.len() > MOST_MACHINES || runs.len() > MOST_RUNS {
            return Err(format!(
                "more than {MOST_MACHINES} machines or {MOST_RUNS} runs do not fit on one canvas"
            ));
        }
        let mut ids = BTreeSet::new();
        if machines
            .iter()
            .any(|m| m.id.trim().is_empty() || !ids.insert(&m.id))
        {
            return Err("machine IDs must be nonempty and unique".into());
        }
        ids.clear();
        if runs
            .iter()
            .any(|r| r.run.id.trim().is_empty() || r.run.id == "queue" || !ids.insert(&r.run.id))
        {
            return Err("run IDs must be nonempty and unique, and cannot be `queue`".into());
        }
        if let Some(stray) = runs
            .iter()
            .find(|live| machines.iter().all(|m| m.id != live.run.machine))
        {
            return Err(format!("run `{}` names no known machine", stray.run.id));
        }
        Ok(Self {
            from: text_of(&root, "source")?,
            machines,
            runs,
        })
    }

    /// Machines nobody has asked yet.
    pub fn of(hosts: &[Host]) -> Self {
        let machines = hosts
            .iter()
            .map(|host| LiveMachine {
                id: host.name.clone(),
                name: host.name.clone(),
                kind: host.kind.unwrap_or(Kind::Server),
                system: String::new(),
                cores: 0,
                total: 0.0,
                samples: Vec::new(),
                trouble: Some("Connecting".into()),
                builds: LiveQueue::default(),
            })
            .collect();
        Self {
            from: "the machines".into(),
            machines,
            runs: Vec::new(),
        }
    }

    /// Take in what one machine answered at `at`. After a failure its last answer stays and ages.
    pub fn record(&mut self, host: &Host, answer: Result<Report, String>, at: u64) {
        let Some(machine) = self.machines.iter_mut().find(|m| m.name == host.name) else {
            return;
        };
        let report = match answer {
            Ok(report) => report,
            Err(why) => {
                machine.trouble = Some(why);
                return;
            }
        };
        machine.trouble = None;
        machine.system = report.system;
        machine.cores = report.cores;
        machine.total = report.total;
        // If the collector's clock moved backwards, its newer answer supersedes the
        // abandoned timeline. Keep history ordered for latest() and chart lookups.
        machine
            .samples
            .retain(|sample| sample.at < at && at - sample.at <= STEP_S * STEPS);
        machine.samples.push(Sample {
            at,
            cpu: report.cpu,
            available: report.available,
            disk: report.disk,
        });
        match report.builds {
            Queued::Builds(builds) => {
                machine.builds = LiveQueue {
                    last: Some((at, builds)),
                    missed: false,
                };
            }
            Queued::Unknown => machine.builds.missed = true,
        }
        let id = &machine.id;
        self.runs.retain(|live| &live.run.machine != id);
        self.runs
            .extend(report.agents.iter().map(|agent| run_of(agent, id, at)));
    }

    /// Keep the last known queue of a machine whose newer snapshot has none.
    pub fn remember_queues(&mut self, before: &Self) {
        for machine in &mut self.machines {
            let old = before.machines.iter().find(|old| old.id == machine.id);
            if let Some(old) = old.filter(|_| machine.builds.last.is_none()) {
                machine.builds = LiveQueue {
                    missed: true,
                    ..old.builds.clone()
                };
            }
        }
    }

    /// The fleet as known at `now`, in seconds since 1970.
    pub fn fleet(&self, now: u64) -> Fleet {
        let newest = self
            .machines
            .iter()
            .filter_map(|machine| machine.latest(now))
            .map(|sample| sample.at)
            .max();
        let machines: Vec<_> = self.machines.iter().map(|m| m.at(now)).collect();
        let current: BTreeSet<_> = self
            .machines
            .iter()
            .filter(|m| m.latest(now).is_some_and(|s| age(s.at, now) <= FRESH_FOR_S))
            .map(|m| &m.id)
            .collect();
        Fleet {
            taken_at: newest.map(seconds_of_day),
            origin: Origin::Live {
                from: self.from.clone(),
            },
            machines,
            runs: self
                .runs
                .iter()
                .map(|live| {
                    let mut run = live.run.clone();
                    if !current.contains(&run.machine) {
                        run.state = RunState::NoWord;
                        run.doing.clear();
                    }
                    run.active_s = live
                        .active_at
                        .filter(|&at| at <= now)
                        .map(|at| age(at, now));
                    if let Some((at, memory, cpu)) = live.used.filter(|&(at, ..)| at <= now) {
                        run.memory = Some(Reading::reported(memory, age(at, now)));
                        run.cpu = cpu.map(|rate| Reading::reported(rate, age(at, now)));
                    }
                    run
                })
                .collect(),
            builds: self
                .machines
                .iter()
                .map(|machine| (machine.id.clone(), machine.builds.at(now)))
                .collect(),
            // Nothing reports jobs without a machine, so this one is an example and is labelled as one.
            queue: vec![Job {
                id: "example".into(),
                title: "Release build".into(),
                memory: 8.0,
                cores: 4,
                disk: 12.0,
            }],
        }
    }
}

impl LiveMachine {
    // A future timestamp must not make a sample look freshly measured.
    fn latest(&self, now: u64) -> Option<&Sample> {
        self.samples[..self.samples.partition_point(|s| s.at <= now)].last()
    }

    fn at(&self, now: u64) -> Machine {
        let last = self.latest(now);
        let silent_for = last.map_or(u64::MAX, |sample| now.saturating_sub(sample.at));
        let reading = |value: fn(&Sample) -> Option<f32>| {
            let sample = last?;
            Some(Reading::reported(value(sample)?, age(sample.at, now)))
        };
        let history = |value: &dyn Fn(&Sample) -> Option<f32>| {
            (0..STEPS)
                .map(|step| {
                    let end = now.saturating_sub((STEPS - 1 - step) * STEP_S);
                    let start = end.saturating_sub(STEP_S);
                    self.samples
                        .iter()
                        .rev()
                        .find(|sample| sample.at > start && sample.at <= end)
                        .and_then(value)
                })
                .collect()
        };
        Machine {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            system: self.system.clone(),
            link: if last.is_some() && silent_for > OFFLINE_AFTER_S {
                Link::Offline {
                    last_seen_s: u32::try_from(silent_for).unwrap_or(u32::MAX),
                }
            } else if let Some(why) = self
                .trouble
                .as_ref()
                .filter(|_| silent_for > u64::from(FRESH_FOR_S))
            {
                Link::NoAccess { why: why.clone() }
            } else if last.is_none() {
                Link::NoAccess {
                    why: "No readings yet".into(),
                }
            } else {
                Link::Connected
            },
            cores: self.cores,
            cpu: reading(|sample| sample.cpu),
            memory: Memory {
                total: self.total,
                available: reading(|sample| sample.available),
                free: None,
            },
            disk_free: reading(|sample| sample.disk),
            cpu_history: history(&|sample| sample.cpu),
            memory_history: history(&|sample| {
                let used = self.total - sample.available?;
                Some((used / self.total.max(f32::EPSILON) * 100.0).clamp(0.0, 100.0))
            }),
        }
    }
}

/// One agent process as a run, named by its session where the agent keeps a name.
fn run_of(agent: &Agent, machine: &str, at: u64) -> LiveRun {
    let who = match agent.kind.as_str() {
        "claude" => "Claude",
        "codex" => "Codex",
        "gemini" => "Gemini",
        "cursor-agent" => "Cursor",
        "agy" => "Antigravity",
        other => other,
    };
    let folder = agent.folder.as_deref().map_or("", |path| {
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        match path {
            "/" => "",
            "/root" => "home folder",
            _ if matches!(parent, "/home" | "/Users") => "home folder",
            _ => path.rsplit('/').next().unwrap_or(""),
        }
    });
    let title = match &agent.name {
        Some(name) => name.clone(),
        None if folder.is_empty() => who.to_string(),
        None => format!("{who} in {folder}"),
    };
    LiveRun {
        active_at: agent.active_at,
        used: Some((at, agent.memory, agent.cpu)),
        run: Run {
            id: {
                let mut id = format!("{machine}/{}/{}", agent.kind, agent.pid);
                if let Some(started) = &agent.started {
                    id.push('/');
                    id.push_str(started);
                }
                id
            },
            machine: machine.into(),
            title,
            workspace: folder.into(),
            branch: agent.branch.clone().unwrap_or_default(),
            agent: who.into(),
            state: match agent.status.as_deref() {
                Some("busy") => RunState::Running,
                Some("idle") => RunState::Idle,
                Some("waiting") => RunState::NeedsYou,
                _ => RunState::Open,
            },
            started: String::new(),
            memory: None,
            doing: agent.doing.clone().unwrap_or_default(),
            cpu: None,
            active_s: None,
            delta: None,
            thread: Vec::new(),
        },
    }
}

fn age(at: u64, now: u64) -> u32 {
    u32::try_from(now.saturating_sub(at)).unwrap_or(u32::MAX)
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value[key]
        .as_array()
        .ok_or_else(|| format!("`{key}` is not a list"))
}

fn text_of(value: &Value, key: &str) -> Result<String, String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("`{key}` is missing"))
}

fn number(value: &Value, key: &str) -> Option<f32> {
    let number = value[key].as_f64()? as f32;
    (number.is_finite() && number >= 0.0).then_some(number)
}

fn parse_machine(value: &Value) -> Result<LiveMachine, String> {
    let total = number(value, "memory_total_gb")
        .filter(|&gb| gb > 0.0)
        .ok_or("expected positive `memory_total_gb`")?;
    let samples = list(value, "readings")?
        .iter()
        .map(|reading| {
            Ok(Sample {
                at: reading["at"].as_u64().ok_or("a reading has no time")?,
                cpu: number(reading, "cpu_percent").filter(|&cpu| cpu <= 100.0),
                available: number(reading, "memory_available_gb").filter(|&gb| gb <= total),
                disk: number(reading, "disk_free_gb"),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if samples.windows(2).any(|pair| pair[0].at > pair[1].at) {
        return Err("readings are not in time order".into());
    }
    Ok(LiveMachine {
        id: text_of(value, "id")?,
        name: text_of(value, "name")?,
        kind: value["kind"]
            .as_str()
            .and_then(Kind::named)
            .unwrap_or(Kind::Server),
        system: text_of(value, "system")?,
        cores: value["cores"]
            .as_u64()
            .and_then(|cores| u16::try_from(cores).ok())
            .filter(|&cores| cores > 0)
            .ok_or("expected positive `cores`")?,
        total,
        samples,
        trouble: None,
        builds: queue_in(&value["builds"]),
    })
}

/// A scheduler's status board as it printed it. The time it gives is when it was read; without one
/// there is no telling whether it still holds.
fn queue_in(board: &Value) -> LiveQueue {
    let read_at = board["read_at_ms"].as_u64().map(|ms| ms / 1000);
    LiveQueue {
        last: from_board(board).map(|builds| (read_at.unwrap_or(0), builds)),
        missed: read_at.is_none(),
    }
}

fn parse_run(value: &Value) -> Result<LiveRun, String> {
    let started = value["started_at"].as_u64();
    Ok(LiveRun {
        active_at: value["active_at"].as_u64(),
        used: None,
        run: Run {
            id: text_of(value, "id")?,
            machine: text_of(value, "machine")?,
            title: text_of(value, "title")?,
            workspace: String::new(),
            branch: String::new(),
            agent: text_of(value, "model")?,
            state: match value["status"].as_str() {
                Some("waiting") => RunState::Waiting,
                Some("queued" | "preparing" | "starting") => RunState::Starting,
                Some("running") => RunState::Running,
                _ => RunState::NoWord,
            },
            started: started.map(seconds_of_day).unwrap_or_default(),
            memory: None,
            doing: String::new(),
            cpu: None,
            active_s: None,
            delta: None,
            thread: Vec::new(),
        },
    })
}
