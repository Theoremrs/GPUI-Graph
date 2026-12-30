//! Plays a file of recorded snapshots, so a queue can be watched as it changes without a scheduler.

use serde_json::Value;

use crate::live::Snapshot;
use crate::telemetry::Fleet;

/// Each frame is a file for `--live`, with the time `now` at which it is looked at.
pub fn parse(text: &str) -> Result<Vec<Fleet>, String> {
    let root: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let frames = root["frames"].as_array().ok_or("`frames` is not a list")?;
    let mut before: Option<Snapshot> = None;
    let mut fleets = Vec::with_capacity(frames.len());
    for frame in frames {
        let now = frame["now"].as_u64().ok_or("a frame has no `now`")?;
        let mut snapshot = Snapshot::parse(&frame.to_string())?;
        if let Some(before) = &before {
            snapshot.remember_queues(before);
        }
        fleets.push(snapshot.fleet(now));
        before = Some(snapshot);
    }
    if fleets.is_empty() {
        return Err("there are no frames".into());
    }
    Ok(fleets)
}
