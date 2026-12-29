//! Read-only adapter for saved Delta CLI contract 8 thread status metadata.
//! No subprocess, account, message or remote lookup. See docs/live-data.md.
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Thread(String);

impl Thread {
    pub fn url(&self) -> String {
        format!("delta://thread/{}", self.0)
    }
}

/// A plugin's source and external session ID identify the producer. The run must
/// independently supply its expected thread ID. A title, path or branch is never evidence.
fn producer(binding: &Value) -> Option<(&str, &str)> {
    let source = binding["source"].as_str()?;
    let session = binding["external_id"].as_str()?;
    (!source.trim().is_empty() && !session.trim().is_empty()).then_some((source, session))
}

pub fn matched_thread(binding: &Value, runs: &[Value], records: &[Value]) -> Option<Thread> {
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
    let mut matches = records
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
    Some(Thread(id.to_owned()))
}
