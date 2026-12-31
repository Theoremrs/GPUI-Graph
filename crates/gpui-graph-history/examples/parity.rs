//! Full-repository Git parity checker and synthetic agent stress benchmark (§8, Test H).
//!
//! Usage:
//!   cargo run --release -p gpui-graph-history --example parity -- <repo-path> [pin] [--limit 200] [--stress] [--json]
//!   cargo run --release -p gpui-graph-history --example parity -- --repo <path> --pin <oid>

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use gpui_graph_history::local::{Repository, WalkOptions};

struct Args {
    repo: Option<PathBuf>,
    pin: String,
    limit: usize,
    stress: bool,
    json: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = env::args().skip(1);
    let mut repo: Option<PathBuf> = None;
    let mut pin: Option<String> = None;
    let mut limit = 200usize;
    let mut stress = false;
    let mut json = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--repo" | "-r" => {
                let val = args.next().ok_or("missing value for --repo")?;
                repo = Some(PathBuf::from(val));
            }
            "--pin" | "-p" => {
                let val = args.next().ok_or("missing value for --pin")?;
                pin = Some(val);
            }
            "--limit" | "-n" => {
                let val = args.next().ok_or("missing value for --limit")?;
                limit = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --limit value `{val}`"))?;
            }
            "--stress" => stress = true,
            "--json" => json = true,
            "--help" | "-h" => {
                return Err(
                    "Usage: parity <repo-path> [pin] [--limit N] [--stress] [--json]".to_string(),
                );
            }
            other if !other.starts_with('-') => {
                if repo.is_none() {
                    repo = Some(PathBuf::from(other));
                } else if pin.is_none() {
                    pin = Some(other.to_string());
                } else {
                    return Err(format!("unexpected positional argument `{other}`"));
                }
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
    }

    if repo.is_none() && !stress {
        return Err(
            "Provide <repo-path> [pin] or pass --stress. Use --help for usage.".to_string(),
        );
    }

    Ok(Args {
        repo,
        pin: pin.unwrap_or_else(|| "HEAD".to_string()),
        limit,
        stress,
        json,
    })
}

fn raw_git(repo_dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("--no-pager")
        .arg("--no-optional-locks")
        .arg("--no-replace-objects")
        .env("GIT_NO_LAZY_FETCH", "1")
        .arg("-C")
        .arg(repo_dir)
        .args(args);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed to spawn git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

struct ParityReport {
    label: String,
    tip_oid: String,
    object_format: String,
    is_shallow: bool,
    shallow_roots: usize,
    is_partial_clone: bool,
    replace_refs: usize,
    has_commit_graph: bool,
    expected_total: usize,
    actual_total: usize,
    expected_first_parent: usize,
    actual_first_parent: usize,
    missing_oids: usize,
    extra_oids: usize,
    parent_order_mismatches: usize,
    topo_violations: usize,
    neighborhood_commits: usize,
    neighborhood_ms: f64,
    dag_ms: f64,
    git_baseline_ms: f64,
    passed: bool,
}

fn check_repo_parity(
    label: &str,
    path: &Path,
    pin: &str,
    limit: usize,
) -> Result<ParityReport, String> {
    let repo = Repository::open(path).map_err(|e| format!("open failed: {e}"))?;
    let tip_oid = repo
        .resolve_commit(pin)
        .map_err(|e| format!("resolve pin `{pin}` failed: {e}"))?;

    // 1. Cold neighborhood timing (first-neighborhood target < 2s per §10)
    let t_nb = Instant::now();
    let window = repo
        .read_commits_window(
            &tip_oid,
            &WalkOptions {
                limit: Some(limit),
                ..Default::default()
            },
        )
        .map_err(|e| format!("neighborhood read failed: {e}"))?;
    let neighborhood_ms = t_nb.elapsed().as_secs_f64() * 1000.0;

    // Verify topological oldest-first invariant inside the window
    let pos: HashMap<&str, usize> = window
        .commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.as_str(), i))
        .collect();
    let mut topo_violations = 0usize;
    for c in &window.commits {
        let ci = pos[c.oid.as_str()];
        for p in &c.parents {
            if let Some(&pi) = pos.get(p.as_str())
                && pi >= ci
            {
                topo_violations += 1;
            }
        }
    }

    // 2. Full DAG read via library
    let t_dag = Instant::now();
    let dag = repo
        .read_dag(&tip_oid)
        .map_err(|e| format!("read_dag failed: {e}"))?;
    let dag_ms = t_dag.elapsed().as_secs_f64() * 1000.0;

    // 3. Independent ground-truth Git rev-list checks (§8)
    let t_git = Instant::now();
    let expected_total: usize = raw_git(path, &["rev-list", "--count", &tip_oid])?
        .trim()
        .parse()
        .map_err(|e| format!("parse rev-list --count: {e}"))?;
    let expected_first_parent: usize =
        raw_git(path, &["rev-list", "--first-parent", "--count", &tip_oid])?
            .trim()
            .parse()
            .map_err(|e| format!("parse rev-list --first-parent --count: {e}"))?;
    let raw_parents = raw_git(path, &["rev-list", "--parents", &tip_oid])?;
    let git_baseline_ms = t_git.elapsed().as_secs_f64() * 1000.0;

    let actual_map: HashMap<&str, &[String]> = dag
        .nodes
        .iter()
        .map(|n| (n.oid.as_str(), n.parents.as_slice()))
        .collect();

    let mut expected_set: HashSet<&str> = HashSet::with_capacity(expected_total);
    let mut missing_oids = 0usize;
    let mut parent_order_mismatches = 0usize;

    for line in raw_parents.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else {
            continue;
        };
        expected_set.insert(oid);
        let expected_parents: Vec<&str> = parts.collect();
        match actual_map.get(oid) {
            None => missing_oids += 1,
            Some(actual_parents) => {
                let matches = actual_parents.len() == expected_parents.len()
                    && actual_parents
                        .iter()
                        .zip(expected_parents.iter())
                        .all(|(a, b)| a.as_str() == *b);
                if !matches {
                    parent_order_mismatches += 1;
                }
            }
        }
    }

    let extra_oids = dag
        .nodes
        .iter()
        .filter(|n| !expected_set.contains(n.oid.as_str()))
        .count();

    let passed = dag.nodes.len() == expected_total
        && dag.first_parent_oids.len() == expected_first_parent
        && missing_oids == 0
        && extra_oids == 0
        && parent_order_mismatches == 0
        && topo_violations == 0;

    Ok(ParityReport {
        label: label.to_string(),
        tip_oid,
        object_format: format!("{:?}", dag.boundaries.object_format),
        is_shallow: dag.boundaries.is_shallow,
        shallow_roots: dag.boundaries.shallow_roots.len(),
        is_partial_clone: dag.boundaries.is_partial_clone,
        replace_refs: dag.boundaries.replace_refs.len(),
        has_commit_graph: dag.boundaries.has_commit_graph,
        expected_total,
        actual_total: dag.nodes.len(),
        expected_first_parent,
        actual_first_parent: dag.first_parent_oids.len(),
        missing_oids,
        extra_oids,
        parent_order_mismatches,
        topo_violations,
        neighborhood_commits: window.commits.len(),
        neighborhood_ms,
        dag_ms,
        git_baseline_ms,
        passed,
    })
}

fn run_synthetic_agent_stress(limit: usize) -> Result<ParityReport, String> {
    let base = env::temp_dir().join(format!("gpui-graph-stress-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo_dir = base.join("synthetic-1000-agents");
    fs::create_dir_all(&repo_dir).map_err(|e| format!("mkdir: {e}"))?;

    raw_git(&repo_dir, &["init", "-b", "main"])?;

    let mut script = String::with_capacity(512 * 1024);
    script.push_str(
        "commit refs/heads/main\n\
         mark :1\n\
         author Agent-0000 <agent0@test.local> 1700000000 +0000\n\
         committer Agent-0000 <agent0@test.local> 1700000000 +0000\n\
         data 28\n\
         [TEST DATA] synthetic root 0\n\
         M 100644 inline README.md\n\
         data 12\n\
         [TEST DATA]\n\n",
    );

    let mut main_tip = 1usize;
    let mut forks: Vec<usize> = Vec::new();

    for agent in 1..=1000usize {
        let mark_id = agent + 1;
        let ts = 1700000000 + agent * 30;
        let msg = format!("[TEST DATA] agent-{agent:04} step");
        if agent % 12 == 0 && !forks.is_empty() {
            let fork_tip = forks.remove(0);
            script.push_str(&format!(
                "commit refs/heads/main\n\
                 mark :{mark_id}\n\
                 author Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 committer Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 data {}\n\
                 {msg}\n\
                 from :{main_tip}\n\
                 merge :{fork_tip}\n\
                 M 100644 inline agents/a_{agent:04}.txt\n\
                 data 7\n\
                 merged\n\n",
                msg.len()
            ));
            main_tip = mark_id;
        } else if agent % 6 == 0 {
            let branch = format!("refs/heads/fork-{agent:04}");
            script.push_str(&format!(
                "commit {branch}\n\
                 mark :{mark_id}\n\
                 author Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 committer Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 data {}\n\
                 {msg}\n\
                 from :{main_tip}\n\
                 M 100644 inline retries/r_{agent:04}.txt\n\
                 data 6\n\
                 retry\n\n",
                msg.len()
            ));
            forks.push(mark_id);
        } else {
            script.push_str(&format!(
                "commit refs/heads/main\n\
                 mark :{mark_id}\n\
                 author Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 committer Agent-{agent:04} <agent{agent}@test.local> {ts} +0000\n\
                 data {}\n\
                 {msg}\n\
                 from :{main_tip}\n\
                 M 100644 inline agents/a_{agent:04}.txt\n\
                 data 3\n\
                 ok\n\n",
                msg.len()
            ));
            main_tip = mark_id;
        }
    }

    let mut import_cmd = Command::new("git");
    import_cmd
        .arg("-C")
        .arg(&repo_dir)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        import_cmd.env_remove(key);
    }
    let mut child = import_cmd
        .spawn()
        .map_err(|e| format!("spawn fast-import: {e}"))?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| format!("write fast-import: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("wait fast-import: {e}"))?;
    if !status.success() {
        return Err("git fast-import failed".to_string());
    }
    raw_git(&repo_dir, &["reset", "--hard", "refs/heads/main"])?;

    // Second checkout pointing at the same branch/tip via linked worktree
    let wt2 = base.join("synthetic-wt2");
    raw_git(
        &repo_dir,
        &[
            "worktree",
            "add",
            "--detach",
            wt2.to_str().unwrap_or_default(),
            "main",
        ],
    )?;

    let r1 = Repository::open(&repo_dir).map_err(|e| format!("open r1: {e}"))?;
    let r2 = Repository::open(&wt2).map_err(|e| format!("open r2: {e}"))?;
    if r1.id() == r2.id() {
        return Err("two checkouts must have distinct Snapshot IDs".to_string());
    }

    let report = check_repo_parity(
        "synthetic-1000-agents (TEST DATA)",
        &repo_dir,
        "refs/heads/main",
        limit,
    );
    let _ = fs::remove_dir_all(&base);
    report
}

fn print_report(report: &ParityReport, json: bool) {
    if json {
        println!(
            "{{\"label\":{:?},\"tip\":{:?},\"object_format\":{:?},\"is_shallow\":{},\"shallow_roots\":{},\"is_partial_clone\":{},\"replace_refs\":{},\"has_commit_graph\":{},\"expected_total\":{},\"actual_total\":{},\"expected_first_parent\":{},\"actual_first_parent\":{},\"missing_oids\":{},\"extra_oids\":{},\"parent_order_mismatches\":{},\"topo_violations\":{},\"neighborhood_commits\":{},\"neighborhood_ms\":{:.2},\"dag_ms\":{:.2},\"git_baseline_ms\":{:.2},\"passed\":{}}}",
            report.label,
            report.tip_oid,
            report.object_format,
            report.is_shallow,
            report.shallow_roots,
            report.is_partial_clone,
            report.replace_refs,
            report.has_commit_graph,
            report.expected_total,
            report.actual_total,
            report.expected_first_parent,
            report.actual_first_parent,
            report.missing_oids,
            report.extra_oids,
            report.parent_order_mismatches,
            report.topo_violations,
            report.neighborhood_commits,
            report.neighborhood_ms,
            report.dag_ms,
            report.git_baseline_ms,
            report.passed,
        );
        return;
    }

    println!("=== Parity Report: {} ===", report.label);
    println!("  tip:               {}", report.tip_oid);
    println!(
        "  boundaries:        format={} shallow={} ({} roots) partial={} replace_refs={} commit_graph={}",
        report.object_format,
        report.is_shallow,
        report.shallow_roots,
        report.is_partial_clone,
        report.replace_refs,
        report.has_commit_graph,
    );
    println!(
        "  reachable commits: actual={} expected={}",
        report.actual_total, report.expected_total
    );
    println!(
        "  first-parent walk: actual={} expected={}",
        report.actual_first_parent, report.expected_first_parent
    );
    println!(
        "  diff checks:       missing={} extra={} parent_mismatches={} topo_violations={}",
        report.missing_oids,
        report.extra_oids,
        report.parent_order_mismatches,
        report.topo_violations
    );
    println!(
        "  timings:           neighborhood({})={:.2}ms  dag={:.2}ms  git_baseline={:.2}ms",
        report.neighborhood_commits, report.neighborhood_ms, report.dag_ms, report.git_baseline_ms
    );
    println!(
        "  status:            {}",
        if report.passed { "PASS" } else { "FAIL" }
    );
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    let mut all_passed = true;

    if let Some(repo_path) = &args.repo {
        match check_repo_parity(
            &repo_path.display().to_string(),
            repo_path,
            &args.pin,
            args.limit,
        ) {
            Ok(report) => {
                if !report.passed {
                    all_passed = false;
                }
                print_report(&report, args.json);
            }
            Err(err) => {
                eprintln!("parity error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if args.stress {
        match run_synthetic_agent_stress(args.limit) {
            Ok(report) => {
                if !report.passed {
                    all_passed = false;
                }
                print_report(&report, args.json);
            }
            Err(err) => {
                eprintln!("stress error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if all_passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
