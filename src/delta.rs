//! Read-only adapter for saved Delta CLI contract 8 thread status metadata.
//! No subprocess, account, message or remote lookup. See docs/live-data.md.
use serde_json::Value;

use crate::telemetry::ago;

/// A saved status older than this says little about a conversation now.
const RECENT_S: u32 = 600;

/// A conversation that a saved status names. Nothing here has asked Delta whether it still exists,
/// whether this account can still see it, or whether Delta is installed.
#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    id: String,
    standing: Standing,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Standing {
    /// Marked as made up in either file.
    Example,
    /// Seconds since the status was saved, where that is known.
    Saved(Option<u32>),
}

impl Thread {
    /// Where to find it, if the evidence is good enough to offer that.
    pub fn url(&self) -> Option<String> {
        matches!(self.standing, Standing::Saved(Some(age)) if age <= RECENT_S)
            .then(|| format!("delta://thread/{}", self.id))
    }

    pub fn evidence(&self) -> String {
        match self.standing {
            Standing::Example => "Example match. There is no conversation to open.".into(),
            Standing::Saved(None) => "Matched in a saved status of unknown age.".into(),
            Standing::Saved(Some(age)) if age > RECENT_S => {
                format!("Last matched {}. Save a new status to open it.", ago(age))
            }
            Standing::Saved(Some(age)) => {
                format!("Matched {}. Not checked with Delta since.", ago(age))
            }
        }
    }
}

/// Saved statuses, and how long ago they were saved.
#[derive(Default)]
pub struct Saved {
    pub records: Vec<Value>,
    pub age_s: Option<u32>,
}

impl Saved {
    /// Anything that cannot be read is no evidence at all.
    pub fn parse(text: &str, age_s: Option<u32>) -> Self {
        let records = match serde_json::from_str(text) {
            Ok(Value::Array(records)) => records,
            Ok(record @ Value::Object(_)) => vec![record],
            _ => Vec::new(),
        };
        Self { records, age_s }
    }
}

/// A plugin's source and external session ID identify the producer. The run must
/// independently supply its expected thread ID. A title, path or branch is never evidence.
fn producer(binding: &Value) -> Option<(&str, &str)> {
    let source = binding["source"].as_str()?;
    let session = binding["external_id"].as_str()?;
    (!source.trim().is_empty() && !session.trim().is_empty()).then_some((source, session))
}

pub fn matched_thread(binding: &Value, runs: &[Value], saved: &Saved) -> Option<Thread> {
    let key = producer(binding)?;
    let id = binding["thread_id"].as_str()?;
    // This becomes one path segment in a fixed local scheme. Ignore any supplied URL.
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    if runs
        .iter()
        .filter(|run| producer(&run["delta"]) == Some(key))
        .count()
        != 1
    {
        return None;
    }
    let mut matches = saved
        .records
        .iter()
        .filter(|status| producer(&status["producer"]) == Some(key));
    let status = matches.next()?;
    if matches.next().is_some()
        || status["operation"] != "status"
        || status.get("error").is_some_and(|e| !e.is_null())
        || status["access"]["state"] != "granted"
        || status["thread_id"] != id
    {
        return None;
    }
    Some(Thread {
        id: id.to_owned(),
        standing: if binding["sample"] == true || status["sample"] == true {
            Standing::Example
        } else {
            Standing::Saved(saved.age_s)
        },
    })
}
