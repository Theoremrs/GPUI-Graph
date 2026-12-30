# Live readings

[Fleet](../README.md) opens with sample data. To see your own machines, choose a local probe, SSH or a JSON file. The job in the queue remains an example. Live mode does not load chat transcripts.

## Start with this Mac

Run these commands in the repository root. The local directory is ignored by Git.

```sh
mkdir -p local
printf '%s\n' '{"machines":[{"name":"This Mac","local":true,"kind":"desktop"}]}' > local/machines.json
cargo run --locked -- --connect local/machines.json
```

## Add machines over SSH

List up to 500 machines, each with a unique, nonempty name. Edit the list to include the machines you want to monitor.

```json
{
  "machines": [
    {"name": "This Mac", "local": true, "kind": "desktop"},
    {"name": "Build", "ssh": "me@build", "kind": "server"}
  ]
}
```

`kind` picks the drawing: `laptop`, `desktop`, `server`, `runner` (a single board) or `rig` (a workstation with a screen). The drawing is an illustration, not a reading.

The login needs a known host key and noninteractive authentication. Fleet sends [a shell script](../src/probe.sh) to the machine’s own `sh` about every 15 seconds. Each machine answers independently. The script reads system counters and process information and prints its report without installing a service.

If you use Tailscale, you can generate a candidate list. Review the host names and logins and remove any machines you do not intend to query before using `--connect`.

```sh
mkdir -p local
cargo run --locked -- --discover > local/discovered.json
```

### What the probe returns

- CPU, available memory, cores and free disk space on Linux and macOS.
- Agent processes and the combined resource use of their descendants. Resident memory may double-count shared pages. CPU usage is measured over the sampling interval. The probe uses the process start time along with its ID to distinguish replacements. On macOS this time has one-second precision.
- Working folders, branches and the busiest child process when available.
- Claude Code session names, activity and status once the session index records an update past the process start time and its one-second margin of uncertainty.
- The machine's [build queue](#build-queues) when it runs Theorem's build scheduler.

The probe does not return full command lines. The login and process namespace determine which sessions are visible. Folder names, branch names, session titles, hosts and screenshots may still reveal private work. Keep these files outside version control.

### Build queues

If `theorem-build` is installed on a machine, the probe asks it for its status with `--json status`. With releases that support it, `--local` makes sure the machine answers for itself. This uses the scheduler's own read command, which may tidy up expired tickets as it always does. Fleet cannot start, stop or reorder a build.

A filter runs on the machine and passes on only the scheduler's handle for each build, its place, whether it waits for disk space, and the name of its Git repository. Commands, folders, owners and process IDs stay there. The status contains no build names. A build without a repository name appears as **Cargo build** or **Build**.

The readings above do not depend on the scheduler. If it is missing, answers with something else or takes longer than five seconds, the machine still reports. Below its name it says **Build queue unavailable** while you show its queue. A queue Fleet has read before stays visible as **Build queue may be out of date**.

The probe runs in a login's plain `sh`. If the scheduler's state is in another place set only in an interactive shell profile, such as `THEOREM_BUILD_ROOT`, the probe reads the default place instead.

## Read a JSON snapshot

An external collector can update a file instead. Fleet checks it every three seconds. Replace the example Unix timestamps with the actual measurement times and keep readings in chronological order.

```sh
cargo run --locked -- --live local/readings.json
```

```json
{
  "source": "Local readings",
  "machines": [{
    "id": "a", "name": "A", "kind": "server", "system": "Linux",
    "cores": 8, "memory_total_gb": 24.6,
    "readings": [{
      "at": 1700000000, "cpu_percent": 12,
      "memory_available_gb": 9.1, "disk_free_gb": 80
    }]
  }],
  "runs": [{
    "id": "r", "machine": "a", "title": "Build the docs", "model": "Example",
    "status": "running", "started_at": 1700000000, "active_at": 1700000000
  }]
}
```

A machine can carry the scheduler's own status under `builds`, with an optional `name` for each entry. See the [replay](../tests/fixtures/full-disk.json) for complete examples.

```json
"builds": {
  "running": [{"slot": 0, "handle": "sched7", "check": "cargo", "name": "Search"}],
  "waiting": [{"sequence": 8, "handle": "sched8", "check": "cargo", "waiting_for": "disk"}],
  "read_at_ms": 1700000000000
}
```

Without `read_at_ms` there is no telling whether the queue still holds, so it is shown as possibly out of date.

Give machines and runs stable, nonempty IDs, unique within each group. The run ID `queue` is reserved. Give each machine a positive core count and total memory. Omit missing measurements. Fleet ignores future samples, negative measurements, CPU above 100% and available memory above the total. Readings older than 60 seconds no longer support a placement recommendation. After ten minutes of silence Fleet treats a machine as offline. The [reader](../src/live.rs) and [decision rules](../src/telemetry.rs) describe the full behavior.

## Optional Delta conversation links

This is a read-only import for the JSON path. Fleet reads a second local file containing the relevant fields of saved `delta --json thread status` results. Fleet never runs the CLI, signs in, reads messages, joins a thread or posts. Only an explicit click on **Open in Delta** hands a local thread link to macOS.

Try the [invented run](../tests/fixtures/readings.json) and [matching status](../tests/fixtures/delta-status.json) without a CLI or an account.

```sh
cargo run --locked -- --live tests/fixtures/readings.json --delta-status tests/fixtures/delta-status.json
```

Open **Build the docs**. The inspector shows a saved match. The example ID is fictional, so there is no actual conversation to open. Omit `--delta-status` to see the same graph without a link. No measurements were provided, so the machine cannot pass a capacity check.

For an existing integration, include a `delta` object on each explicitly bound run with its `source`, `external_id` and expected `thread_id`. The source and session ID must be unique together. Preserve these values from the original registration. Never derive them from a title, folder, branch or share URL.

The [plugin guide](https://delta.dev/docs/cli/build-a-plugin) describes contract 8 and the status request for an already registered session.

```sh
delta --json thread status "$THREAD_ID" --source "$SOURCE" --external-id "$SESSION_ID"
```

The adapter accepts one status object or a JSON array. Retain only `operation`, `thread_id`, `producer.source`, `producer.external_id` and `access.state` from successful results, as in the fixture. Keep this file under the ignored `local/` directory. See the [reference status parser](https://github.com/zed-industries/delta-claude/blob/9ac24a11a82651559cf7c6bc30ccb024aadc96ea/hooks/cli/thread-commands.ts).

[Matching](../src/delta.rs) requires exactly one run and one status for the producer, the same thread ID and recorded access of `granted`. Only a status file modified within the last ten minutes can offer a link. A missing or future modification time, or a `"sample": true` flag in either the run’s `delta` object or the status, leaves the match visible without a link. A saved match does not guarantee current access. Fleet ignores supplied URLs and builds a [local Delta thread link](https://delta.dev/docs/cli/get-started) only for a single safe ID. Missing, ambiguous, malformed or mismatched evidence leaves the run unlinked. Both files are rechecked every three seconds.
