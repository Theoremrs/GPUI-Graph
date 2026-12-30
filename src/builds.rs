//! Builds waiting for a machine, as its own scheduler orders them.
//!
//! The domain comes first and knows no scheduler. [`from_board`] is the only place that knows the
//! status board of Theorem's build scheduler (`theorem-build --json status`); another build system
//! needs its own function that returns the same [`Build`]s, and nothing else changes.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// More than any real queue. A longer answer is refused rather than quietly cut short.
pub const MOST_BUILDS: usize = 1000;
const LONGEST_NAME: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildState {
    Compiling,
    Waiting,
    /// The scheduler itself says why this one cannot take its turn. Never worked out here.
    Held(Hold),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Disk,
    /// A reason this version of Fleet has no words for.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    /// Unique on its machine, and the same for as long as the build exists. Not for display.
    pub id: String,
    pub name: String,
    pub state: BuildState,
}

impl Build {
    /// The state in words, for people who do not see the card.
    pub const fn state_label(&self) -> &'static str {
        match self.state {
            BuildState::Compiling => "Compiling",
            BuildState::Waiting => "Waiting to build",
            BuildState::Held(Hold::Disk) => "Waiting for disk space",
            BuildState::Held(Hold::Other) => "Held back",
        }
    }
}

/// What is known about one machine's queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BuildQueue {
    /// Nobody has been able to read it, which says nothing about whether builds are waiting.
    #[default]
    Unavailable,
    Known {
        /// What is compiling, then what waits, in the scheduler's own order.
        builds: Vec<Build>,
        /// Whether this is recent enough to describe the present.
        current: bool,
    },
}

impl BuildQueue {
    pub fn builds(&self) -> &[Build] {
        match self {
            Self::Unavailable => &[],
            Self::Known { builds, .. } => builds,
        }
    }

    pub const fn is_current(&self) -> bool {
        matches!(self, Self::Known { current: true, .. })
    }

    /// Said on the machine's card while its queue is open, when the builds do not say it already.
    pub fn note(&self) -> Option<&'static str> {
        match self {
            Self::Unavailable => Some("Build queue unavailable"),
            Self::Known { current: false, .. } => Some("Build queue may be out of date"),
            Self::Known { builds, .. } if builds.is_empty() => Some("No builds waiting"),
            Self::Known { .. } => None,
        }
    }
}

/// Read a status board. `None` when it is not one, so a scheduler that answers with something else
/// is never taken for an empty queue.
///
/// Commands, folders, owners and sequence numbers are never kept.
pub fn from_board(board: &Value) -> Option<Vec<Build>> {
    let waiting = board["waiting"].as_array()?;
    let running = board["running"].as_array()?;
    if waiting.len() + running.len() > MOST_BUILDS {
        return None;
    }
    let running = running.iter().map(|entry| (entry, true));
    let entries: Vec<_> = running
        .chain(waiting.iter().map(|entry| (entry, false)))
        .enumerate()
        .map(|(row, (entry, compiling))| (key(entry, row), entry, compiling))
        .collect();

    // A build holds its ticket until it has a slot, so for a moment it is on both lists.
    let compiling: BTreeSet<&str> = entries
        .iter()
        .filter(|(.., compiling)| *compiling)
        .map(|(key, ..)| key.as_str())
        .collect();
    let entries: Vec<_> = entries
        .iter()
        .filter(|(key, _, now)| *now || !compiling.contains(key.as_str()))
        .collect();
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (key, ..) in &entries {
        *seen.entry(key).or_default() += 1;
    }
    let mut used = BTreeSet::new();
    Some(
        entries
            .iter()
            .enumerate()
            .map(|(row, (key, entry, compiling))| Build {
                id: {
                    let mut id = match entry["sequence"].as_u64() {
                        Some(sequence) if seen[key.as_str()] > 1 => format!("{key}/{sequence}"),
                        _ => key.clone(),
                    };
                    // Two cards must never share an identity, whatever the board says.
                    if !used.insert(id.clone()) {
                        id = format!("{id}#{row}");
                        used.insert(id.clone());
                    }
                    id
                },
                name: name_of(entry),
                state: match (compiling, &entry["waiting_for"]) {
                    (true, _) => BuildState::Compiling,
                    (false, Value::Null) => BuildState::Waiting,
                    (false, Value::String(what)) if what == "disk" => BuildState::Held(Hold::Disk),
                    (false, _) => BuildState::Held(Hold::Other),
                },
            })
            .collect(),
    )
}

/// The scheduler keeps a ticket's handle while its rank changes, while it is parked for disk space
/// and once it compiles. The sequence is not kept: a build that yields its turn draws a new one.
fn key(entry: &Value, row: usize) -> String {
    let text = |key: &str| entry[key].as_str().filter(|text| !text.is_empty());
    match (
        text("handle"),
        entry["sequence"].as_u64(),
        entry["slot"].as_u64(),
    ) {
        (Some(handle), ..) => format!("{handle}/{}", text("check").unwrap_or_default()),
        (None, Some(sequence), _) => format!("ticket-{sequence}"),
        (None, None, Some(slot)) => format!("slot-{slot}"),
        _ => format!("row-{row}"),
    }
}

/// A name someone gave the project, or a plain description. Never an identifier or a path.
fn name_of(entry: &Value) -> String {
    let readable = |name: &&str| {
        name.chars().count() <= LONGEST_NAME
            && name.chars().any(char::is_alphabetic)
            && !name.contains(|c: char| c.is_control() || matches!(c, '/' | '\\'))
    };
    match entry["name"].as_str().map(str::trim).filter(readable) {
        Some(name) => name.into(),
        None if entry["check"] == "cargo" => "Cargo build".into(),
        None => "Build".into(),
    }
}
