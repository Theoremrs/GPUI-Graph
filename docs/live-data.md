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

Each machine needs a unique name. Edit the list to include the machines you want to monitor.

```json
{
  "machines": [
    {"name": "This Mac", "local": true, "kind": "desktop"},
    {"name": "Build", "ssh": "me@build", "kind": "server"}
  ]
}
```

The login needs a known host key and noninteractive authentication. Fleet sends [a shell script](../src/probe.sh) to the machine’s own `sh` about every 15 seconds. Each machine answers independently. The script reads system counters and process information and prints its report without installing a service.

If you use Tailscale, you can generate a candidate list. Review the host names and logins and remove any machines you do not intend to query before using `--connect`.

```sh
mkdir -p local
cargo run --locked -- --discover > local/discovered.json
```

### What the probe returns

- CPU, available memory, cores and free disk space on Linux and macOS.
- Agent processes and the combined resource use of their descendants. Resident memory may double-count shared pages.
- Working folders, branches and the busiest child process when available.
- Claude Code session names, activity and status when its session index is available.

The probe does not return full command lines. The login and process namespace determine which sessions are visible. Folder names, branch names, session titles, hosts and screenshots may still reveal private work. Keep these files outside version control.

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

Give machines and runs stable, nonempty IDs, unique within each group. The run ID `queue` is reserved. Omit missing measurements. Readings older than 60 seconds no longer support a placement recommendation. After ten minutes of silence Fleet treats a machine as offline. The [reader](../src/live.rs) and [decision rules](../src/telemetry.rs) describe the full behavior.

## Optional Delta conversation links

This is a read-only import for the JSON path. Fleet reads a second local file containing the relevant fields of saved `delta --json thread status` results. Fleet never runs the CLI, signs in, reads messages, joins a thread or posts. Only an explicit click on **Open conversation in Delta** hands a local thread link to macOS.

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

[Matching](../src/delta.rs) requires exactly one run and one status for the producer, the same thread ID and recorded access of `granted`. A saved match does not guarantee current access. Fleet ignores supplied URLs and builds a [local Delta thread link](https://delta.dev/docs/cli/get-started) only for a single safe ID. Missing, ambiguous, malformed or mismatched evidence leaves the run unlinked. Both files are rechecked every three seconds.
