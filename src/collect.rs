//! Reads machines directly over SSH, with nothing installed on them.
//!
//! Every few seconds each machine's own `sh` runs [`PROBE`], which only reads and prints. SSH uses
//! the login, keys, Tailscale rules and known hosts this computer already has; it never asks for a
//! password and never accepts an unknown host key.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::builds::{Build, from_board};
use crate::telemetry::Kind;

const PROBE: &str = include_str!("probe.sh");
/// A machine that has not finished by then is given up on until the next round.
const PATIENCE: Duration = Duration::from_secs(20);
/// More output than any machine should send; the rest is refused.
const MOST_OUTPUT: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    /// Where `ssh` connects, such as `me@build`. `None` is this computer.
    pub ssh: Option<String>,
    pub kind: Option<Kind>,
}

/// One answer from a machine. What it did not say is `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub system: String,
    pub cores: u16,
    pub cpu: Option<f32>,
    pub total: f32,
    pub available: Option<f32>,
    pub free: Option<f32>,
    pub disk: Option<f32>,
    pub agents: Vec<Agent>,
    pub builds: Queued,
}

/// What a machine said about its build queue, apart from everything else it reported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Queued {
    /// It has no build scheduler, or one nobody could ask.
    #[default]
    Unknown,
    Builds(Vec<Build>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Agent {
    pub pid: u32,
    /// Process start marker supplied by the host.
    pub started: Option<String>,
    pub kind: String,
    pub memory: f32,
    /// Percent of the whole machine.
    pub cpu: Option<f32>,
    pub status: Option<String>,
    pub active_at: Option<u64>,
    pub folder: Option<String>,
    pub branch: Option<String>,
    /// Program name of the busiest process it started.
    pub doing: Option<String>,
    pub name: Option<String>,
}

pub fn read_hosts(path: &Path) -> Result<Vec<Host>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    parse_hosts(&text)
}

pub fn parse_hosts(text: &str) -> Result<Vec<Host>, String> {
    let root: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let machines = root["machines"]
        .as_array()
        .ok_or("`machines` is not a list")?;
    if machines.len() > crate::host::MOST_MACHINES {
        return Err(format!(
            "at most {} machines fit on one canvas",
            crate::host::MOST_MACHINES
        ));
    }
    let hosts = machines
        .iter()
        .map(|machine| {
            let name = machine["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .ok_or("a machine has no `name`")?;
            let ssh = machine["ssh"].as_str().map(str::to_string);
            if ssh.is_none() && machine["local"] != Value::Bool(true) {
                return Err(format!("`{name}` needs `ssh` or `\"local\": true`"));
            }
            // Keeps a destination from being read as an option.
            if ssh.as_deref().is_some_and(|to| {
                to.is_empty() || to.starts_with('-') || to.contains(char::is_whitespace)
            }) {
                return Err(format!("`{name}` has an unusable `ssh` destination"));
            }
            Ok(Host {
                name: name.to_string(),
                ssh,
                kind: machine["kind"].as_str().and_then(Kind::named),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if hosts.is_empty() {
        return Err("no machines are listed".into());
    }
    if hosts
        .iter()
        .enumerate()
        .any(|(ix, host)| hosts[..ix].iter().any(|h| h.name == host.name))
    {
        return Err("two machines have the same name".into());
    }
    Ok(hosts)
}

/// The computers on this Tailscale network, as a machines file to edit.
pub fn discover() -> Result<String, String> {
    let output = Command::new("tailscale")
        .args(["status", "--json"])
        .output()
        .map_err(|error| format!("cannot run `tailscale`: {error}"))?;
    let status: Value =
        serde_json::from_slice(&output.stdout).map_err(|error| format!("tailscale: {error}"))?;
    let mut machines = vec![json!({"name": "This computer", "local": true})];
    let peers = status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|peers| peers.values());
    for peer in peers.filter(|p| matches!(p["OS"].as_str(), Some("linux" | "macOS"))) {
        let dns = peer["DNSName"].as_str().unwrap_or_default();
        let host = dns.split('.').next().unwrap_or_default();
        if !host.is_empty() {
            machines.push(json!({"name": host, "ssh": host}));
        }
    }
    serde_json::to_string_pretty(&json!({ "machines": machines })).map_err(|e| e.to_string())
}

/// Ask one machine. Blocks for a second or two, so never call it on the UI thread.
pub fn ask(host: &Host) -> Result<Report, String> {
    let mut command = match &host.ssh {
        None => Command::new("sh"),
        Some(destination) => {
            let mut ssh = Command::new("ssh");
            ssh.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8"])
                .args([
                    "-o",
                    "StrictHostKeyChecking=yes",
                    "-o",
                    "ClearAllForwardings=yes",
                ])
                // One connection is kept open between rounds instead of signing in every time.
                .args(["-o", "ControlMaster=auto", "-o", "ControlPersist=90"])
                .args(["-o", "ControlPath=~/.ssh/fleet-%C"])
                .args(["--", destination, "sh"]);
            ssh
        }
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut stdin = child.stdin.take().ok_or("no input to the machine")?;
    let mut stdout = child.stdout.take().ok_or("no output from the machine")?;
    let mut stderr = child.stderr.take().ok_or("no errors from the machine")?;
    // A machine that refuses closes the pipe early; its own message says why.
    let _ = stdin.write_all(PROBE.as_bytes());
    drop(stdin);
    let read = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.by_ref().take(MOST_OUTPUT).read_to_string(&mut text);
        text
    });
    let complaint = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.by_ref().take(4096).read_to_string(&mut text);
        text
    });
    let started = Instant::now();
    let finished = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if started.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                // Tailscale holds a connection open until its owner approves it in a browser.
                let said = complaint.join().unwrap_or_default();
                if said.contains("requires an additional check") {
                    return Err("Approve this login in Tailscale".into());
                }
                return Err("Did not answer in time".into());
            }
        }
    };
    let text = read.join().unwrap_or_default();
    if finished && text.trim_end().ends_with("end\tok") {
        return parse_report(&text);
    }
    // The connection helper may keep this pipe open, so only wait for it after a failure.
    Err(reason(&complaint.join().unwrap_or_default()).into())
}

/// What went wrong with a connection, in a few words that fit on a card.
pub fn reason(complaint: &str) -> &'static str {
    let said = |words: &str| complaint.contains(words);
    if said("tailnet policy") {
        "Tailscale does not allow this login"
    } else if said("Permission denied") {
        "Sign-in refused"
    } else if said("Host key verification failed") {
        "Unknown host key"
    } else if said("Connection refused") {
        "SSH is turned off there"
    } else if said("Could not resolve") {
        "No machine by that name"
    } else if said("timed out") || said("No route") || said("unreachable") {
        "Cannot be reached"
    } else {
        "No usable answer"
    }
}

pub fn parse_report(text: &str) -> Result<Report, String> {
    const KB_PER_GIB: f32 = 1024.0 * 1024.0;
    let mut report = Report::default();
    let mut agents = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let value = fields.get(1).copied().unwrap_or_default();
        let number = || {
            value
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.0)
        };
        match fields[0] {
            "os" => {
                report.system = if value == "Darwin" { "macOS" } else { value }.to_string();
            }
            "cores" => report.cores = value.parse().unwrap_or(0),
            "cpu" => report.cpu = number().map(|cpu| cpu.min(100.0)),
            // Memory in units of 2^30 bytes and disk in 10^9, as the systems themselves show them.
            "total_kb" => report.total = number().unwrap_or(0.0) / KB_PER_GIB,
            "available_kb" => report.available = number().map(|kb| kb / KB_PER_GIB),
            "free_kb" => report.free = number().map(|kb| kb / KB_PER_GIB),
            "disk_kb" => report.disk = number().map(|kb| kb * 1024.0 / 1e9),
            "agent" => agents.push(fields),
            // Anything but a readable board leaves the queue unknown, and the machine's own
            // readings as they are.
            "builds" => {
                report.builds = serde_json::from_str(value)
                    .ok()
                    .and_then(|board| from_board(&board))
                    .map_or(Queued::Unknown, Queued::Builds);
            }
            _ => {}
        }
    }
    if report.cores == 0 || report.total <= 0.0 {
        return Err("No usable answer".into());
    }
    let cores = f32::from(report.cores);
    report.agents = agents
        .iter()
        .filter_map(|fields| parse_agent(fields, cores, KB_PER_GIB))
        .collect();
    Ok(report)
}

fn parse_agent(fields: &[&str], cores: f32, kb_per_gib: f32) -> Option<Agent> {
    let [
        _,
        pid,
        kind,
        kb,
        used,
        status,
        seen,
        folder,
        branch,
        doing,
        name,
        tail @ ..,
    ] = fields
    else {
        return None;
    };
    if tail.len() > 1 {
        return None;
    }
    let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
    Some(Agent {
        pid: pid.parse().ok()?,
        started: tail.first().and_then(|marker| some(marker)),
        kind: some(kind)?,
        memory: kb.parse::<f32>().ok()? / kb_per_gib,
        // The probe reports CPU seconds per elapsed second. Legacy probes assumed one second.
        cpu: used
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|rate| (rate / cores * 100.0).min(100.0)),
        status: some(status),
        active_at: seen.parse::<u64>().ok().map(|ms| ms / 1000),
        folder: some(folder),
        branch: some(branch),
        doing: some(doing),
        // The name is sent as it stands in a JSON file.
        name: serde_json::from_str(&format!("\"{name}\""))
            .ok()
            .filter(|name: &String| !name.is_empty()),
    })
}
