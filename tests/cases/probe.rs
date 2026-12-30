use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use super::collect::{Report, parse_report};

const PROBE: &str = include_str!("../../src/probe.sh");

fn mocked_probe(mocks: &str, home: &Path) -> Report {
    let mut child = Command::new("/bin/sh")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // Prevent even the Linux glob from touching the machine's process table. The mock awk
    // supplies uptime when the readable placeholder selects that clock.
    let probe = PROBE
        .replace("/proc/uptime", "/dev/null")
        .replace("/proc/", "/dev/null/");
    writeln!(stdin, "{mocks}\n{probe}").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{:?}", output);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.ends_with("end\tok\n"), "{text}");
    parse_report(&text).unwrap_or_else(|error| panic!("{error}: {text}"))
}

#[test]
fn probe_report_accepts_old_and_extended_agent_rows() {
    let old = "agent\t20\tcodex\t1048576\t2\tworking\t1000\t/work\tmain\trustc\tName";
    let text = format!(
        "os\tLinux\ncores\t8\ntotal_kb\t1048576\n{old}\n{old}\tlinux:12:34\n{old}\t\n{old}\ta\tb\n"
    );
    let agents = parse_report(&text).unwrap().agents;
    assert_eq!(agents.len(), 3);
    assert_eq!(agents[0].started, None);
    assert_eq!(agents[0], agents[2]);
    assert_eq!(agents[1].started.as_deref(), Some("linux:12:34"));
    assert_eq!(agents[1].name.as_deref(), Some("Name"));
    assert_eq!(agents[1].cpu, Some(25.0));
    let unmeasured = text.replace("\t2\tworking", "\t-\tworking");
    assert_eq!(parse_report(&unmeasured).unwrap().agents[0].cpu, None);
}

const LINUX_MOCKS: &str = r#"
uname() { echo Linux; }
sleep() { :; }
nproc() { echo 4; }
df() { echo '0 0 0 123'; }
readlink() { :; }
getconf() { case "$1" in CLK_TCK) echo 100;; PAGESIZE) echo 4096;; esac; }
awk() {
  case "$2" in
    /dev/null/stat) printf 'cpu 50 0 0 50 0 0 0 0\nbtime 1000\n' | command awk "$1";;
    /dev/null/meminfo) printf 'MemTotal: 1024\nMemAvailable: 512\n' | command awk "$1";;
    /dev/null) if [ "${before+x}" ]; then echo 12.50; else echo 10.00; fi;;
    *) command awk "$@";;
  esac
}
row() {
  printf '%s (%s) S %s 0 0 0 0 0 0 0 0 0 %s 0 %s 0 0 0 0 0 %s 0 1024\n' "$@"
}
cat() {
  case "$1" in
    /dev/null/20/stat) row 20 codex 1 1000 800 111;;
    /dev/null/22/stat) row 22 gemini 1 500 0 556;;
    *)
      if [ "${before+x}" ]; then
        row 20 codex 1 1000 800 111
        row 21 rustc 20 200 0 333
        row 22 gemini 1 500 0 555
      else
        row 20 codex 1 900 0 111
        row 21 'old ) worker' 20 700 0 222
        row 23 claude 1 2000 0 444
        row 22 rustc 23 1000 0 554
      fi;;
  esac
}
"#;

#[test]
fn linux_probe_accounts_for_reaped_children_and_reused_pids_over_elapsed_time() {
    let report = mocked_probe(LINUX_MOCKS, Path::new("/dev/null"));
    let codex = report.agents.iter().find(|agent| agent.pid == 20).unwrap();
    assert_eq!(codex.started.as_deref(), Some("linux:1000:111"));
    // Parent gained 9 s, including 7 s from the old child, and the replacement used 2 s.
    assert_eq!(codex.cpu, Some(40.0));
    assert_eq!(codex.doing.as_deref(), Some("rustc"));
    assert_eq!(report.agents.len(), 1, "metadata lookup saw PID 22 reused");
}

const MAC_MOCKS: &str = r#"
uname() { echo Darwin; }
top() { echo 'CPU usage: 20% user, 10% sys, 70% idle'; }
sysctl() { case "$2" in hw.ncpu) echo 4;; hw.memsize) echo 1048576;; esac; }
vm_stat() { echo 'Mach Virtual Memory Statistics: (page size of 4096 bytes)'; }
df() { echo '0 0 0 123'; }
lsof() { :; }
date() {
  if [ "$1" = -j ]; then
    [ "$2" = -f ] && [ "$3" = '%Y-%b-%dT%H:%M:%S' ] &&
      [ "$4" = '2026-Dec-30T03:04:06' ] && [ "$5" = +%s ] && echo 1798599846
  elif [ "${before+x}" ]; then echo 102.N
  else echo 100.N; fi
}
ps() {
  if [ "$1" = -p ]; then
    echo '20 1 1024 0:02.00 Wed Dec 30 03:04:06 2026 /bin/codex'
  elif [ "${before+x}" ]; then
    echo '20 1 1024 0:02.00 Wed Dec 30 03:04:06 2026 /bin/codex'
    echo '21 20 512 0:01.00 Wed Dec 30 03:04:07 2026 /bin/rustc'
  else
    echo '20 1 1024 1:30.00 Wed Dec 30 03:04:05 2026 /bin/claude'
  fi
}
"#;

#[test]
fn mac_probe_uses_start_time_and_whole_second_clock_fallback() {
    let report = mocked_probe(MAC_MOCKS, Path::new("/dev/null"));
    assert_eq!(report.agents.len(), 1);
    let agent = &report.agents[0];
    assert_eq!(agent.kind, "codex");
    assert_eq!(agent.started.as_deref(), Some("mac:2026-Dec-30T03:04:06"));
    assert_eq!(agent.cpu, Some(37.5));
    assert_eq!(agent.doing.as_deref(), Some("rustc"));
}

#[test]
fn claude_session_metadata_must_be_newer_than_the_process_start_window() {
    let home = tempfile::tempdir().unwrap();
    let sessions = home.path().join(".claude/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let index = sessions.join("20.json");
    for (mocks, birth, uncertainty) in [
        (LINUX_MOCKS, 1_001_110_u64, 1010),
        (MAC_MOCKS, 1_798_599_846_000, 1000),
    ] {
        let mocks = mocks.replace("codex", "claude");
        for (timestamp, accepted) in [
            (Some(birth - 1), false),
            (None, false),
            (Some(birth + 100), false),
            (Some(birth + uncertainty - 1), false),
            (Some(birth + uncertainty), true),
        ] {
            let updated = timestamp.map_or_else(String::new, |ms| format!(",\"updatedAt\": {ms}"));
            let contents = format!(r#"{{"name": "Current title", "status": "working"{updated}}}"#);
            std::fs::write(&index, contents).unwrap();
            let report = mocked_probe(&mocks, home.path());
            let agent = report.agents.iter().find(|agent| agent.pid == 20).unwrap();
            assert_eq!(agent.name.as_deref(), accepted.then_some("Current title"));
            assert_eq!(agent.status.as_deref(), accepted.then_some("working"));
            assert_eq!(
                agent.active_at,
                timestamp.filter(|_| accepted).map(|ms| ms / 1000)
            );
        }
    }
}
