//! What is known about each machine, how sure it is, and what may be concluded from it.
//!
//! Pure data and rules: nothing here draws, and the graph library knows nothing about it.
//!
//! The rules follow orca-fleet-monitor (MIT, <https://github.com/mswdev/orca-fleet-monitor>,
//! `src/health.ts` and `src/merge.ts`): a CPU figure estimated from load average never sets health,
//! and free memory is never shown or judged as available memory.

use std::collections::BTreeMap;

use crate::builds::BuildQueue;

/// A reading older than this describes the past, so nothing is concluded from it.
pub const FRESH_FOR_S: u32 = 60;

/// Where a value came from. A value nobody reported has no reading at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Measured by the machine and sent as is.
    Reported,
    /// Derived from something else, such as load average.
    Estimated,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading<T> {
    pub value: T,
    pub basis: Basis,
    pub age_s: u32,
}

impl<T: Copy> Reading<T> {
    pub const fn reported(value: T, age_s: u32) -> Self {
        Self {
            value,
            basis: Basis::Reported,
            age_s,
        }
    }

    pub const fn estimated(value: T, age_s: u32) -> Self {
        Self {
            value,
            basis: Basis::Estimated,
            age_s,
        }
    }

    pub const fn is_fresh(&self) -> bool {
        self.age_s <= FRESH_FOR_S
    }

    pub const fn is_estimate(&self) -> bool {
        matches!(self.basis, Basis::Estimated)
    }

    /// The value, if it was measured recently enough to act on.
    pub fn settled(&self) -> Option<T> {
        (self.is_fresh() && !self.is_estimate()).then_some(self.value)
    }
}

/// Memory in GB. `free` is untouched RAM, which a healthy machine keeps near zero by caching;
/// `available` is what a new process could get.
#[derive(Debug, Clone, PartialEq)]
pub struct Memory {
    pub total: f32,
    pub available: Option<Reading<f32>>,
    pub free: Option<Reading<f32>>,
}

impl Memory {
    /// Memory in use as a share of total, from available memory only.
    pub fn in_use(&self) -> Option<f32> {
        let available = self.available.as_ref()?.settled()?;
        Some(share(self.total - available, self.total))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Connected,
    Offline {
        last_seen_s: u32,
    },
    /// It could not be asked, so nothing is known about it now.
    NoAccess {
        why: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Laptop,
    Desktop,
    Server,
    Runner,
    Rig,
}

impl Kind {
    #[cfg(test)]
    pub const ALL: [Self; 5] = [
        Self::Laptop,
        Self::Desktop,
        Self::Server,
        Self::Runner,
        Self::Rig,
    ];

    pub fn named(name: &str) -> Option<Self> {
        match name {
            "laptop" => Some(Self::Laptop),
            "desktop" => Some(Self::Desktop),
            "server" => Some(Self::Server),
            "runner" => Some(Self::Runner),
            "rig" => Some(Self::Rig),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub system: String,
    pub link: Link,
    pub cores: u16,
    pub cpu: Option<Reading<f32>>,
    pub memory: Memory,
    pub disk_free: Option<Reading<f32>>,
    /// Percent of all cores, oldest first; `None` where nothing arrived.
    pub cpu_history: Vec<Option<f32>>,
    /// Percent of memory in use, oldest first.
    pub memory_history: Vec<Option<f32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Busy,
    Strained,
    Critical,
}

impl Level {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Busy => "Busy",
            Self::Strained => "Strained",
            Self::Critical => "Critical",
        }
    }
}

/// Percentages at which a machine counts as busy, strained and critical.
#[derive(Debug, Clone, Copy)]
pub struct Thresholds(pub [f32; 3]);

pub const CPU: Thresholds = Thresholds([70.0, 85.0, 95.0]);
pub const MEMORY: Thresholds = Thresholds([75.0, 88.0, 95.0]);

impl Thresholds {
    pub fn level(self, percent: f32) -> Level {
        let [busy, strained, critical] = self.0;
        if percent >= critical {
            Level::Critical
        } else if percent >= strained {
            Level::Strained
        } else if percent >= busy {
            Level::Busy
        } else {
            Level::Ok
        }
    }

    pub const fn strained(self) -> f32 {
        self.0[1]
    }
}

/// A verdict with the readings it rests on and the ones it left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Health {
    /// `None` when no fresh measurement supports any verdict.
    pub level: Option<Level>,
    pub because: Vec<String>,
    pub not_judged: Vec<String>,
}

impl Health {
    pub fn label(&self) -> &'static str {
        self.level.map_or("Unknown", Level::label)
    }

    pub fn is_strained(&self) -> bool {
        self.level >= Some(Level::Strained)
    }
}

impl Machine {
    pub const fn is_online(&self) -> bool {
        matches!(self.link, Link::Connected)
    }

    /// Why nothing current is known, for a machine that is not connected.
    pub fn absence(&self) -> Option<String> {
        match &self.link {
            Link::Connected => None,
            Link::Offline { last_seen_s } => {
                Some(format!("Offline · last seen {}", ago(*last_seen_s)))
            }
            Link::NoAccess { why } => Some(why.clone()),
        }
    }

    /// Age of the newest reading, or how long ago the machine was last heard from.
    pub fn seconds_since_heard(&self) -> Option<u32> {
        match &self.link {
            Link::Offline { last_seen_s } => Some(*last_seen_s),
            Link::NoAccess { .. } => None,
            Link::Connected => [self.cpu, self.memory.available, self.disk_free]
                .iter()
                .flatten()
                .map(|reading| reading.age_s)
                .min(),
        }
    }

    /// The most strained resource. Memory wins a tie between equal levels.
    pub fn strain(&self) -> Option<Strain> {
        if !self.is_online() {
            return None;
        }
        let memory = self.memory.in_use().map(|value| MEMORY.level(value));
        let cpu = self
            .cpu
            .and_then(|v| v.settled())
            .map(|value| CPU.level(value));
        if memory.max(cpu) < Some(Level::Strained) {
            None
        } else if memory >= cpu {
            Some(Strain::Memory)
        } else {
            Some(Strain::Cpu)
        }
    }

    /// The worse of the CPU and memory levels, from fresh measurements only.
    pub fn health(&self) -> Health {
        let mut health = Health {
            level: None,
            because: Vec::new(),
            not_judged: Vec::new(),
        };
        if let Some(why) = self.absence() {
            health.not_judged.push(why);
            return health;
        }
        match self.memory.in_use() {
            Some(in_use) => {
                let available = self.memory.available.map_or(0.0, |reading| reading.value);
                health.level = Some(MEMORY.level(in_use));
                health.because.push(format!(
                    "Memory: {} of {} GB available, {in_use:.0}% in use",
                    gb(available),
                    gb(self.memory.total),
                ));
            }
            None => health.not_judged.push(match self.memory.available {
                Some(reading) if reading.is_estimate() => "Available memory is an estimate".into(),
                Some(reading) => format!("Memory reading is from {}", ago(reading.age_s)),
                None if self.memory.free.is_some() => {
                    "Only free memory was reported, which is not available memory".into()
                }
                None => "Available memory was not reported".into(),
            }),
        }
        match self.cpu {
            Some(cpu) if cpu.settled().is_some() => {
                health.level = health.level.max(Some(CPU.level(cpu.value)));
                health
                    .because
                    .push(format!("CPU: {:.0}% measured", cpu.value));
            }
            Some(cpu) if cpu.is_estimate() => health.not_judged.push(format!(
                "CPU: about {:.0}%, estimated from load average",
                cpu.value
            )),
            Some(cpu) => health
                .not_judged
                .push(format!("CPU reading is from {}", ago(cpu.age_s))),
            None => health.not_judged.push("CPU was not reported".into()),
        }
        health
    }
}

/// Work waiting for a machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// Unique in the queue, and the same while the job waits, whatever its title or place.
    pub id: String,
    pub title: String,
    /// GB of memory it needs.
    pub memory: f32,
    pub cores: u16,
    /// GB of disk it writes while it works.
    pub disk: f32,
}

/// Whether a job fits on a machine as last measured. Only ever a preview.
#[derive(Debug, Clone, PartialEq)]
pub enum Fit {
    /// It fits and leaves the machine below the strained threshold.
    Fits { left: f32, in_use_after: f32 },
    /// It cannot run well there.
    No(String),
    /// The readings do not settle it either way.
    CannotTell(String),
}

/// Judge a job against memory, disk and CPU. One measured shortage settles it; short of that, any
/// reading that is missing, old or estimated leaves the answer open.
pub fn fit(machine: &Machine, job: &Job) -> Fit {
    match &machine.link {
        Link::NoAccess { why } => return Fit::CannotTell(why.clone()),
        Link::Offline { .. } => return Fit::No("Offline".into()),
        Link::Connected => {}
    }
    let total = machine.memory.total;
    let mut unknown = Vec::new();
    let mut settle = |what: &str, reading: Option<Reading<f32>>| {
        let settled = reading.and_then(|reading| reading.settled());
        if settled.is_none() {
            unknown.push(match reading {
                Some(reading) if reading.is_estimate() => format!("{what} estimated"),
                Some(reading) => format!("{what} {} old", span(reading.age_s)),
                None => format!("{what} unknown"),
            });
        }
        settled
    };
    let available = settle("memory", machine.memory.available);
    let disk = settle("disk", machine.disk_free);
    let cpu = settle("CPU", machine.cpu);

    if let Some(available) = available {
        let (need, has) = (gb(job.memory), gb(available));
        if available < job.memory {
            return Fit::No(format!("Needs {need} GB memory, has {has}"));
        }
        let left = available - job.memory;
        if share(total - left, total) >= MEMORY.strained() {
            return Fit::No(format!("Would leave only {} GB memory", gb(left)));
        }
    }
    if let Some(free) = disk.filter(|free| *free < job.disk) {
        let (need, has) = (gb(job.disk), gb(free));
        return Fit::No(format!("Needs {need} GB disk, has {has}"));
    }
    if let Some(cpu) = cpu {
        let idle = f32::from(machine.cores) * (100.0 - cpu) / 100.0;
        if idle < f32::from(job.cores) {
            return Fit::No(format!("Needs {} cores, {idle:.0} idle", job.cores));
        }
    }
    match available {
        Some(available) if unknown.is_empty() => {
            let left = available - job.memory;
            Fit::Fits {
                left,
                in_use_after: share(total - left, total),
            }
        }
        _ => Fit::CannotTell(unknown.join(" · ")),
    }
}

/// The machine that would be left with the largest share of its memory available.
pub fn best_place<'a>(
    machines: impl IntoIterator<Item = &'a Machine>,
    job: &Job,
) -> Option<&'a Machine> {
    machines
        .into_iter()
        .filter_map(|machine| match fit(machine, job) {
            Fit::Fits { in_use_after, .. } => Some((machine, in_use_after)),
            _ => None,
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.id.cmp(&b.0.id)))
        .map(|(machine, _)| machine)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Running,
    /// Stopped until a person answers.
    NeedsYou,
    /// Stopped until something it started finishes.
    Waiting,
    Starting,
    /// Open, with nothing to do.
    Idle,
    /// Its program is open, and what it is doing is not reported.
    Open,
    /// Its machine went away, so nobody knows.
    NoWord,
}

impl RunState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::NeedsYou => "Needs you",
            Self::Waiting => "Waiting",
            Self::Starting => "Starting",
            Self::Idle => "Idle",
            Self::Open => "Open",
            Self::NoWord => "No word",
        }
    }
}

/// One entry of the conversation that a run belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub speaker: Speaker,
    pub at: &'static str,
    pub text: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    Person,
    Agent,
    Command,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub id: String,
    pub machine: String,
    pub title: String,
    pub workspace: String,
    pub branch: String,
    pub agent: String,
    pub state: RunState,
    pub started: String,
    /// Memory held by the run's processes, in GB.
    pub memory: Option<Reading<f32>>,
    /// The busiest program it has started, where that is reported.
    pub doing: String,
    /// Percent of the whole machine's CPU used by the run's processes.
    pub cpu: Option<Reading<f32>>,
    /// Seconds since it last did anything, where that is reported.
    pub active_s: Option<u32>,
    pub thread: Vec<Turn>,
    pub delta: Option<crate::delta::Thread>,
}

impl Run {
    /// Where it works, or which model does the work when the place is not reported.
    pub fn place(&self) -> String {
        if !self.doing.is_empty() {
            format!("Running {}", self.doing)
        } else if self.workspace.is_empty() {
            self.agent.clone()
        } else if self.branch.is_empty() {
            self.workspace.clone()
        } else {
            format!("{} / {}", self.workspace, self.branch)
        }
    }
}

/// What a strained machine is short of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strain {
    Memory,
    Cpu,
}

/// Whether a fleet was made up or read from real machines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Synthetic,
    Live { from: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fleet {
    pub taken_at: Option<String>,
    pub origin: Origin,
    pub machines: Vec<Machine>,
    pub runs: Vec<Run>,
    pub queue: Vec<Job>,
    /// By machine. One that is missing here has never reported a queue.
    pub builds: BTreeMap<String, BuildQueue>,
}

impl Fleet {
    pub fn machine(&self, id: &str) -> Option<&Machine> {
        self.machines.iter().find(|machine| machine.id == id)
    }

    pub fn run(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|run| run.id == id)
    }

    pub fn builds_on(&self, machine: &str) -> &BuildQueue {
        const NOTHING: &BuildQueue = &BuildQueue::Unavailable;
        self.builds.get(machine).unwrap_or(NOTHING)
    }

    pub fn runs_on<'a>(&'a self, machine: &str) -> impl Iterator<Item = &'a Run> {
        self.runs.iter().filter(move |run| run.machine == machine)
    }

    /// The run to look at first on a strained machine, when one stands out: it has the largest
    /// measured share of whatever is strained, and at least a quarter of what is in use.
    pub fn run_behind_strain(&self, machine: &Machine) -> Option<(&Run, Strain)> {
        let strain = machine.strain()?;
        let in_use = match strain {
            Strain::Memory => machine.memory.total - machine.memory.available?.settled()?,
            Strain::Cpu => machine.cpu?.settled()?,
        };
        self.runs_on(&machine.id)
            .filter_map(|run| {
                let share = match strain {
                    Strain::Memory => run.memory,
                    Strain::Cpu => run.cpu,
                };
                Some((run, share?.settled()?))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, share)| *share >= in_use * 0.25)
            .map(|(run, _)| (run, strain))
    }

    /// Memory in use that no listed run accounts for. Unknown while any run's own share is.
    pub fn other_memory(&self, machine: &Machine) -> Option<f32> {
        let used = machine.memory.total - machine.memory.available?.settled()?;
        let runs: f32 = self
            .runs_on(&machine.id)
            .map(|run| run.memory?.settled())
            .sum::<Option<f32>>()?;
        (used >= runs).then_some(used - runs)
    }
}

fn share(part: f32, whole: f32) -> f32 {
    (part / whole.max(f32::EPSILON) * 100.0).clamp(0.0, 100.0)
}

/// Gigabytes with one decimal, and none when it would be zero.
pub fn gb(value: f32) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_string)
}

/// Local clock time, as `14:32`, of a moment given in seconds since 1970.
pub fn seconds_of_day(at: u64) -> String {
    let local = i64::try_from(at).unwrap_or(0) + utc_offset_s();
    let minutes = local.rem_euclid(86_400) / 60;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Seconds this computer's clock is ahead of UTC, asked once: `date` knows the time zone rules.
fn utc_offset_s() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        let output = std::process::Command::new("date").arg("+%z").output();
        let text = output.map_or(String::new(), |out| {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        });
        let digits: i64 = text.parse().unwrap_or(0);
        (digits / 100) * 3600 + (digits % 100) * 60
    })
}

/// Memory held by a run, in MB when it is too little to say in GB.
pub fn held(value: f32) -> String {
    if value < 0.095 {
        format!("{:.0} MB", value * 1024.0)
    } else {
        format!("{} GB", gb(value))
    }
}

pub fn ago(seconds: u32) -> String {
    format!("{} ago", span(seconds))
}

fn span(seconds: u32) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h", seconds / 3600),
    }
}
