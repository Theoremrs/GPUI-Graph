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
