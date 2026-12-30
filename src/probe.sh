# Sent to a machine over SSH and run by its own `sh`. It only reads, writes no file, and prints
# tab-separated facts. Command lines are looked at here to recognise an agent but never sent back,
# because they can hold secrets.
LC_ALL=C; export LC_ALL; PATH="$PATH:/usr/sbin:/sbin"; T=$(printf '\t')
os=$(uname -s)
say() { printf '%s\t%s\n' "$1" "$2"; }

# pid, parent, resident KB, CPU seconds so far, command. On Linux the seconds include children that
# have finished, which is where a compiler spends most of its time.
processes() {
  if [ "$os" = Linux ]; then
    cat /proc/[0-9]*/stat 2>/dev/null | awk -v hz="$(getconf CLK_TCK)" -v page="$(getconf PAGESIZE)" '
      { open = index($0, "("); close_ = 0
        for (i = length($0); i > open; i--) if (substr($0, i, 1) == ")") { close_ = i; break }
        split(substr($0, close_ + 2), f, " ")
        printf "%d %d %d %.2f %s\n", $1, f[2], f[22] * page / 1024, (f[12] + f[13] + f[14] + f[15]) / hz, substr($0, open + 1, close_ - open - 1) }'
  else
    ps -axo pid=,ppid=,rss=,time=,comm= | awk '
      { n = split($4, t, ":"); s = 0; for (i = 1; i <= n; i++) s = s * 60 + t[i]
        name = $0; sub(/^ *[^ ]+ +[^ ]+ +[^ ]+ +[^ ]+ +/, "", name); sub(/.*\//, "", name)
        printf "%d %d %d %.2f %s\n", $1, $2, $3, s, name }'
  fi
}

before=$(processes)
if [ "$os" = Linux ]; then
  busy() { awk '/^cpu / { idle = $5 + $6; all = 0; for (i = 2; i <= 9; i++) all += $i; print all, idle }' /proc/stat; }
  first=$(busy); sleep 1; second=$(busy)
  cpu=$(echo "$first $second" | awk '{ d = $3 - $1; if (d > 0) printf "%.1f", (d - $4 + $2) * 100 / d }')
  cores=$(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN)
  memory=$(awk '/^MemTotal:/ { t = $2 } /^MemAvailable:/ { a = $2 } /^MemFree:/ { f = $2 }
    END { printf "%s %s %s", t, (a == "" ? "-" : a), f }' /proc/meminfo)
  disk=$(df -Pk "$HOME" | awk 'END { print $4 }')
else
  cpu=$(top -l 2 -s 1 -n 0 | awk '/^CPU usage/ { idle = $7 } END { sub(/%/, "", idle); if (idle != "") printf "%.1f", 100 - idle }')
  cores=$(sysctl -n hw.ncpu)
  # What Activity Monitor leaves out of "Memory Used": neither app, wired nor compressed memory.
  memory=$(vm_stat | awk -v total="$(sysctl -n hw.memsize)" '
    /page size of/ { for (i = 1; i <= NF; i++) if ($i == "of") page = $(i + 1) }
    { v = $NF; sub(/\./, "", v) }
    /^Pages free/ { free = v } /^Pages wired/ { wired = v } /^Anonymous pages/ { app = v }
    /^Pages purgeable/ { purge = v } /occupied by compressor/ { packed = v }
    END { printf "%.0f %.0f %.0f", total / 1024, (total - (app - purge + wired + packed) * page) / 1024, free * page / 1024 }')
  disk=$(df -Pk "$HOME" | awk 'END { print $4 }')
fi
after=$(processes)

say os "$os"; say cores "$cores"; say cpu "$cpu"; say disk_kb "$disk"
set -- $memory; say total_kb "$1"; say available_kb "$2"; say free_kb "$3"

# Each agent with everything it started. An agent started by another agent counts towards it.
agents=$({ echo "$before"; echo "--"; echo "$after"; } | awk -v os="$os" '
  BEGIN { n = split("claude codex gemini opencode cursor-agent aider amp goose droid agy copilot qwen", a, " ")
          for (i = 1; i <= n; i++) known[a[i]] = 1 }
  $1 == "--" { later = 1; next }
  { if (!($1 in parent)) parent[$1] = $2
    if ($5 in known) agent[$1] = $5 }
  !later { was[$1] = $4; next }
  { parent[$1] = $2; rss[$1] = $3; now[$1] = $4; name[$1] = $5 }
  function owner(p,   top, hops) {
    while (p > 1 && hops++ < 64) { if (p in agent) top = p; if (!(p in parent)) break; p = parent[p] }
    return top }
  END {
    for (p in now) { top = owner(p); if (top == "") continue
      spent = now[p] - was[p]; kb[top] += rss[p]; cpu[top] += spent
      weight = spent * 1048576 + rss[p] / 1024
      if (!(p in agent) && weight > most[top]) { most[top] = weight; doing[top] = name[p] } }
    # A finished child has handed its seconds to its parent, so take back what it had before.
    if (os == "Linux") for (p in was) if (!(p in now)) { top = owner(p); if (top != "") cpu[top] -= was[p] }
    for (p in kb) if (p in now) printf "%d %s %d %.2f %s\n", p, agent[p], kb[p], (cpu[p] > 0 ? cpu[p] : 0), doing[p] }')

text_in() { tr -d '\n' < "$2" | sed -nE 's/.*"'"$1"'":"(([^"\\]|\\.)*)".*/\1/p'; }
echo "$agents" | while read -r pid kind kb used doing; do
  [ -n "$pid" ] || continue
  if [ "$os" = Linux ]; then where=$(readlink "/proc/$pid/cwd" 2>/dev/null)
  else where=$(lsof -a -p "$pid" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p'); fi
  name=; status=; seen=
  index="$HOME/.claude/sessions/$pid.json"
  if [ "$kind" = claude ] && [ -r "$index" ]; then
    name=$(text_in name "$index"); status=$(text_in status "$index")
    seen=$(tr -d '\n' < "$index" | sed -nE 's/.*"updatedAt":([0-9]+).*/\1/p')
  fi
  branch=
  if [ -n "$where" ] && [ "$where" != / ]; then
    branch=$(git -C "$where" symbolic-ref --short -q HEAD 2>/dev/null)
  fi
  printf 'agent\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$pid" "$kind" "$kb" "$used" "$status" "$seen" "$(echo "$where" | tr "$T" ' ')" "$branch" "$doing" "$name"
done
# The build scheduler's own list, where this machine has one. Its status names commands, folders and
# owners, so nothing of it is passed on as it is. `keep` checks each part that leaves this machine:
# the handle, numbers, whether disk space is missing, and the name of the repository. It has a few seconds; whatever goes wrong leaves the queue unknown.
tool=$(command -v theorem-build || echo "$HOME/.local/bin/theorem-build")
if [ -x "$tool" ]; then
  builds=$(python3 - "$tool" 2>/dev/null <<'PY'
import json, os, re, signal, subprocess, sys
MOST = 1 << 19
def late(*_): raise TimeoutError
signal.signal(signal.SIGALRM, late)
def read(*args, fine=(0,)):
    child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        text = child.stdout.read(MOST + 1)
        if len(text) > MOST or child.wait() not in fine: raise ValueError
        return text.decode("utf-8", "replace")
    finally:
        if child.poll() is None: child.kill()
        child.wait()
tool = sys.argv[1]
signal.alarm(5)
# Without --local a configured remote answers instead of this machine. Older releases have no remote.
local = ["--local"] if "--local" in read(tool, "--help") else []
board = json.loads(read(tool, *local, "--json", "status"))
running, waiting = board["running"], board["waiting"]
if not (isinstance(running, list) and isinstance(waiting, list)): raise ValueError
if len(running) + len(waiting) > 1000: raise ValueError
def folders(pids):
    if sys.platform.startswith("linux"):
        found = {}
        for pid in pids:
            try: found[pid] = os.readlink("/proc/%s/cwd" % pid)
            except OSError: pass
        return found
    found, pid = {}, None
    # It fails when one of several processes has just ended, and still lists the others.
    for line in read("lsof", "-a", "-d", "cwd", "-Fpn", "-p", ",".join(pids), fine=(0, 1)).splitlines() if pids else ():
        if not line: continue
        if line[0] == "p": pid = line[1:]
        elif line[0] == "n": found[pid] = line[1:]
    return found
def launcher(entry):
    match = re.fullmatch(r"sched(\d+)", str(entry.get("handle")))
    return match and match.group(1)
def folder_of(entry):
    folder = entry.get("cwd")
    return folder if isinstance(folder, str) else None
def repository(url):
    # The last part of the path, never the host in front of it.
    path = re.sub(r"^\w[\w+.-]*://[^/]*", "", url) if "://" in url else url.partition(":")[2] or url
    if not re.search(r"[/:]", url): return None
    name = path.rstrip("/").split("/")[-1]
    name = name[:-4] if name.endswith(".git") else name
    return name if re.fullmatch(r"[\w.\- ]{1,60}", name) else None
where, names = {}, {}
# A name is a kindness. Running out of time for it must not cost the queue.
signal.alarm(3)
try:
    # A ticket is held by its launcher, so the process it names is the one that waits.
    where = folders(sorted({launcher(e) for e in waiting if launcher(e)}))
except (OSError, ValueError): pass
except TimeoutError: signal.alarm(1)
try:
    for folder in sorted({f for f in [*where.values(), *map(folder_of, running)] if f}):
        try: name = repository(read("git", "-C", folder, "config", "--get", "remote.origin.url").strip())
        except (OSError, ValueError): continue
        if name: names[folder] = name
except TimeoutError: pass
signal.alarm(0)
def keep(entry, folder):
    kept = {k: entry[k] for k in ("sequence", "slot") if type(entry.get(k)) is int}
    if re.fullmatch(r"[\w.\-]{1,80}", str(entry.get("handle", ""))): kept["handle"] = str(entry["handle"])
    if entry.get("check") == "cargo": kept["check"] = "cargo"
    if entry.get("waiting_for") is not None: kept["waiting_for"] = "disk" if entry["waiting_for"] == "disk" else "other"
    if folder in names: kept["name"] = names[folder]
    return kept
print(json.dumps({
    "running": [keep(e, folder_of(e)) for e in running],
    "waiting": [keep(e, where.get(launcher(e))) for e in waiting]}, separators=(",", ":")))
PY
  ) && say builds "$builds"
fi
say end ok
