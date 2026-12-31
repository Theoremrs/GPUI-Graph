use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model;

use super::compare::{FileChangeKind, FileDiffEntry};
use super::error::LocalError;
use super::{CommitBatch, DagNode, LocalRef, RefKind};

pub(crate) const COMMIT_FORMAT: &str =
    "tformat:%H%x00%T%x00%P%x00%an%x00%aI%x00%cI%x00%s%x00%B%x00";

pub(crate) const FOR_EACH_REF_FORMAT: &str = "%(refname)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)%00%(HEAD)%00%(symref)%00";

/// Parse NUL-delimited `git for-each-ref` records.
pub(crate) fn parse_for_each_ref(bytes: &[u8]) -> Result<Vec<LocalRef>, LocalError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }

    let mut refs = Vec::new();
    let mut fields: Vec<&[u8]> = Vec::with_capacity(7);
    let mut start = 0usize;

    for (idx, &b) in bytes.iter().enumerate() {
        if b == 0 {
            let mut slice = &bytes[start..idx];
            if fields.is_empty()
                && let Some(rest) = slice.strip_prefix(b"\n")
            {
                slice = rest;
            }
            fields.push(slice);
            start = idx + 1;

            if fields.len() == 7 {
                if let Some(parsed) = build_local_ref(&fields)? {
                    refs.push(parsed);
                }
                fields.clear();
            }
        }
    }

    if !fields.is_empty() {
        return Err(LocalError::ParseError {
            operation: "for-each-ref".to_string(),
            detail: format!("truncated ref record with {} fields", fields.len()),
        });
    }

    Ok(refs)
}

fn build_local_ref(fields: &[&[u8]]) -> Result<Option<LocalRef>, LocalError> {
    let name = lossy_str(fields[0]);
    if name.is_empty() {
        return Ok(None);
    }
    let obj_type = lossy_str(fields[1]);
    let obj_oid = lossy_str(fields[2]);
    let peeled_type = lossy_str(fields[3]);
    let peeled_oid = lossy_str(fields[4]);
    let head_marker = lossy_str(fields[5]);
    let symref_raw = lossy_str(fields[6]);

    let (kind, short_name) = classify_ref_name(&name);
    let is_annotated_tag = obj_type == "tag";
    let target = if is_annotated_tag && !peeled_oid.is_empty() {
        peeled_oid
    } else {
        obj_oid.clone()
    };

    // Skip non-commit refs (e.g. tags pointing directly to blobs/trees) only if
    // neither object nor peeled target is a commit.
    let points_to_commit = obj_type == "commit" || (is_annotated_tag && peeled_type == "commit");
    if !points_to_commit {
        return Ok(None);
    }

    let symref = if symref_raw.is_empty() {
        None
    } else {
        Some(symref_raw)
    };

    Ok(Some(LocalRef {
        name,
        short_name,
        kind,
        target,
        object_oid: obj_oid,
        is_annotated_tag,
        is_head: head_marker.trim() == "*",
        symref,
    }))
}

pub(crate) fn classify_ref_name(name: &str) -> (RefKind, String) {
    if let Some(short) = name.strip_prefix("refs/heads/") {
        (RefKind::LocalBranch, short.to_string())
    } else if let Some(short) = name.strip_prefix("refs/remotes/") {
        (RefKind::RemoteBranch, short.to_string())
    } else if let Some(short) = name.strip_prefix("refs/tags/") {
        (RefKind::Tag, short.to_string())
    } else {
        (RefKind::Other, name.to_string())
    }
}

/// Parse all commits from a buffered `rev-list --no-commit-header --format=COMMIT_FORMAT` payload.
pub(crate) fn parse_commits_bytes(bytes: &[u8]) -> Result<Vec<model::Commit>, LocalError> {
    let mut commits = Vec::new();
    let cancel = AtomicBool::new(false);
    read_commit_stream(bytes, 256, &cancel, |batch| {
        commits.extend(batch.commits);
        true
    })?;
    Ok(commits)
}

/// Stream commits from a `BufRead` in batches of `batch_size`.
pub(crate) fn read_commit_stream<R, F>(
    mut reader: R,
    batch_size: usize,
    cancel: &AtomicBool,
    mut on_batch: F,
) -> Result<(usize, bool), LocalError>
where
    R: BufRead,
    F: FnMut(CommitBatch) -> bool,
{
    let batch_size = batch_size.max(1);
    let mut batch = Vec::with_capacity(batch_size);
    let mut total_loaded = 0usize;
    let mut field_bufs: [Vec<u8>; 8] = std::array::from_fn(|_| Vec::new());

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok((total_loaded, true));
        }

        field_bufs[0].clear();
        let n0 = reader
            .read_until(0, &mut field_bufs[0])
            .map_err(|e| LocalError::ParseError {
                operation: "rev-list".to_string(),
                detail: e.to_string(),
            })?;
        if n0 == 0 {
            break;
        }
        // Trailing newline after the final record
        if field_bufs[0] == b"\n" {
            break;
        }

        // Strip trailing NUL and optional leading '\n' emitted by tformat between records.
        if field_bufs[0].last() == Some(&0) {
            field_bufs[0].pop();
        }
        let oid = {
            let f0_slice = field_bufs[0].strip_prefix(b"\n").unwrap_or(&field_bufs[0]);
            if f0_slice.is_empty() {
                break;
            }
            lossy_str(f0_slice)
        };

        for buf in &mut field_bufs[1..] {
            buf.clear();
            let n = reader
                .read_until(0, buf)
                .map_err(|e| LocalError::ParseError {
                    operation: "rev-list".to_string(),
                    detail: e.to_string(),
                })?;
            if n == 0 || buf.last() != Some(&0) {
                return Err(LocalError::ParseError {
                    operation: "rev-list".to_string(),
                    detail: "unexpected EOF inside commit record".to_string(),
                });
            }
            buf.pop();
        }

        let tree = lossy_str(&field_bufs[1]);
        let parents_raw = lossy_str(&field_bufs[2]);
        let parents: Vec<String> = parents_raw
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        let author_display = lossy_str(&field_bufs[3]);
        let authored_at = lossy_str(&field_bufs[4]);
        let committed_at = lossy_str(&field_bufs[5]);
        let git_subject = lossy_str(&field_bufs[6]);
        let message = lossy_str(&field_bufs[7]).trim_end_matches('\n').to_string();

        let commit = model::Commit {
            oid,
            tree,
            label: git_subject.clone(),
            git_subject,
            author_display,
            committed_at,
            authored_at,
            message,
            parents,
            comparisons: Vec::new(),
            comparisons_available: true,
            ..Default::default()
        };

        batch.push(commit);
        total_loaded += 1;

        if batch.len() >= batch_size {
            let chunk = std::mem::replace(&mut batch, Vec::with_capacity(batch_size));
            let keep_going = on_batch(CommitBatch {
                commits: chunk,
                loaded_so_far: total_loaded,
                done: false,
            });
            if !keep_going || cancel.load(Ordering::Relaxed) {
                return Ok((total_loaded, true));
            }
        }
    }

    if !batch.is_empty() {
        let keep_going = on_batch(CommitBatch {
            commits: batch,
            loaded_so_far: total_loaded,
            done: true,
        });
        if !keep_going {
            return Ok((total_loaded, true));
        }
    }

    Ok((total_loaded, false))
}

pub(crate) type ParsedDag = (Vec<DagNode>, Vec<String>, HashMap<String, Vec<String>>);

/// Parse `git rev-list --parents <tip>` into ordered nodes, first-parent walk, and reverse child map.
pub(crate) fn parse_dag_parents(bytes: &[u8], tip_oid: &str) -> Result<ParsedDag, LocalError> {
    let text = std::str::from_utf8(bytes).map_err(|e| LocalError::ParseError {
        operation: "rev-list --parents".to_string(),
        detail: e.to_string(),
    })?;

    let mut nodes = Vec::new();
    let mut index_by_oid: HashMap<String, usize> = HashMap::new();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();

    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else {
            continue;
        };
        let parents: Vec<String> = parts.map(ToString::to_string).collect();
        for p in &parents {
            children.entry(p.clone()).or_default().push(oid.to_string());
        }
        let idx = nodes.len();
        index_by_oid.insert(oid.to_string(), idx);
        nodes.push(DagNode {
            oid: oid.to_string(),
            parents,
        });
    }

    // Walk ordered first-parents from tip_oid, matching `git rev-list --first-parent`.
    let mut first_parent_oids = Vec::new();
    let mut visited = HashSet::new();
    let mut current = Some(tip_oid.to_string());
    while let Some(oid) = current {
        if !visited.insert(oid.clone()) {
            break;
        }
        let Some(&idx) = index_by_oid.get(&oid) else {
            break;
        };
        first_parent_oids.push(oid);
        current = nodes[idx].parents.first().cloned();
    }

    Ok((nodes, first_parent_oids, children))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NumstatEntry {
    pub(crate) path: String,
    pub(crate) raw_path: Vec<u8>,
    pub(crate) old_path: Option<String>,
    pub(crate) raw_old_path: Option<Vec<u8>>,
    pub(crate) added: Option<u64>,
    pub(crate) deleted: Option<u64>,
    pub(crate) is_binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NameStatusEntry {
    pub(crate) path: String,
    pub(crate) raw_path: Vec<u8>,
    pub(crate) old_path: Option<String>,
    pub(crate) raw_old_path: Option<Vec<u8>>,
    pub(crate) status: FileChangeKind,
}

/// Parse `git diff-tree -r -M --numstat -z` output losslessly.
pub(crate) fn parse_numstat_z(bytes: &[u8]) -> Result<Vec<NumstatEntry>, LocalError> {
    let tokens: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < tokens.len() {
        let tok = tokens[i];
        if tok.is_empty() {
            i += 1;
            continue;
        }
        let mut parts = tok.splitn(3, |&b| b == b'\t');
        let Some(add_raw) = parts.next() else {
            return Err(LocalError::ParseError {
                operation: "diff-tree --numstat".to_string(),
                detail: "missing added column".to_string(),
            });
        };
        let Some(del_raw) = parts.next() else {
            return Err(LocalError::ParseError {
                operation: "diff-tree --numstat".to_string(),
                detail: "missing deleted column".to_string(),
            });
        };
        let Some(path_raw) = parts.next() else {
            return Err(LocalError::ParseError {
                operation: "diff-tree --numstat".to_string(),
                detail: "missing path column".to_string(),
            });
        };

        let (added, deleted, is_binary) = if add_raw == b"-" && del_raw == b"-" {
            (None, None, true)
        } else {
            let a = std::str::from_utf8(add_raw)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| LocalError::ParseError {
                    operation: "diff-tree --numstat".to_string(),
                    detail: format!("invalid added count `{}`", lossy_str(add_raw)),
                })?;
            let d = std::str::from_utf8(del_raw)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| LocalError::ParseError {
                    operation: "diff-tree --numstat".to_string(),
                    detail: format!("invalid deleted count `{}`", lossy_str(del_raw)),
                })?;
            (Some(a), Some(d), false)
        };

        if path_raw.is_empty() {
            // Rename/copy format: "<add>\t<del>\t\0<old_path>\0<new_path>\0"
            if i + 2 >= tokens.len() {
                return Err(LocalError::ParseError {
                    operation: "diff-tree --numstat".to_string(),
                    detail: "truncated rename entry".to_string(),
                });
            }
            let raw_old = tokens[i + 1].to_vec();
            let raw_new = tokens[i + 2].to_vec();
            let old_path = lossy_str(&raw_old);
            let new_path = lossy_str(&raw_new);
            out.push(NumstatEntry {
                path: new_path,
                raw_path: raw_new,
                old_path: Some(old_path),
                raw_old_path: Some(raw_old),
                added,
                deleted,
                is_binary,
            });
            i += 3;
        } else {
            let raw_new = path_raw.to_vec();
            out.push(NumstatEntry {
                path: lossy_str(&raw_new),
                raw_path: raw_new,
                old_path: None,
                raw_old_path: None,
                added,
                deleted,
                is_binary,
            });
            i += 1;
        }
    }

    Ok(out)
}

/// Parse `git diff-tree -r -M --name-status -z` output losslessly.
pub(crate) fn parse_name_status_z(bytes: &[u8]) -> Result<Vec<NameStatusEntry>, LocalError> {
    let tokens: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < tokens.len() {
        let code_raw = tokens[i];
        if code_raw.is_empty() {
            i += 1;
            continue;
        }
        let code = lossy_str(code_raw);
        let first = code.chars().next().unwrap_or('?');
        if matches!(first, 'R' | 'C') {
            if i + 2 >= tokens.len() {
                return Err(LocalError::ParseError {
                    operation: "diff-tree --name-status".to_string(),
                    detail: "truncated rename/copy status entry".to_string(),
                });
            }
            let similarity = code[1..].parse::<u8>().unwrap_or(100);
            let raw_old = tokens[i + 1].to_vec();
            let raw_new = tokens[i + 2].to_vec();
            let old_path = lossy_str(&raw_old);
            let new_path = lossy_str(&raw_new);
            let status = if first == 'R' {
                FileChangeKind::Renamed {
                    from: old_path.clone(),
                    similarity,
                }
            } else {
                FileChangeKind::Copied {
                    from: old_path.clone(),
                    similarity,
                }
            };
            out.push(NameStatusEntry {
                path: new_path,
                raw_path: raw_new,
                old_path: Some(old_path),
                raw_old_path: Some(raw_old),
                status,
            });
            i += 3;
        } else {
            if i + 1 >= tokens.len() {
                return Err(LocalError::ParseError {
                    operation: "diff-tree --name-status".to_string(),
                    detail: "truncated status entry".to_string(),
                });
            }
            let raw_new = tokens[i + 1].to_vec();
            let path = lossy_str(&raw_new);
            let status = match first {
                'A' => FileChangeKind::Added,
                'M' => FileChangeKind::Modified,
                'D' => FileChangeKind::Deleted,
                'T' => FileChangeKind::TypeChanged,
                _ => FileChangeKind::Other(code),
            };
            out.push(NameStatusEntry {
                path,
                raw_path: raw_new,
                old_path: None,
                raw_old_path: None,
                status,
            });
            i += 2;
        }
    }

    Ok(out)
}

pub(crate) fn merge_diff_entries(
    numstat: Vec<NumstatEntry>,
    name_status: Vec<NameStatusEntry>,
) -> (
    Vec<FileDiffEntry>,
    Vec<model::RawPath>,
    Vec<model::FileChange>,
) {
    let mut stat_by_raw: HashMap<Vec<u8>, NumstatEntry> = numstat
        .into_iter()
        .map(|entry| (entry.raw_path.clone(), entry))
        .collect();

    let mut merged = Vec::with_capacity(name_status.len());
    let mut raw_paths = Vec::with_capacity(name_status.len());
    let mut model_files = Vec::with_capacity(name_status.len());

    for ns in name_status {
        let stat = stat_by_raw.remove(&ns.raw_path);
        let (added, deleted, is_binary, old_path, raw_old_path) = match stat {
            Some(s) => (
                s.added,
                s.deleted,
                s.is_binary,
                ns.old_path.or(s.old_path),
                ns.raw_old_path.or(s.raw_old_path),
            ),
            None => (None, None, false, ns.old_path, ns.raw_old_path),
        };
        let model_status = to_model_change_kind(&ns.status);
        let mut fc = model::FileChange::from_raw(
            ns.raw_path.clone(),
            model_status,
            is_binary,
            added,
            deleted,
        );
        if let Some(raw_old) = raw_old_path {
            fc = fc.with_raw_old_path(raw_old);
        }
        raw_paths.push(model::RawPath::from_bytes(ns.raw_path));
        model_files.push(fc);
        merged.push(FileDiffEntry {
            path: ns.path,
            old_path,
            status: ns.status,
            added,
            deleted,
            is_binary,
        });
    }

    // Preserve any stray numstat entries deterministically.
    let mut leftovers: Vec<_> = stat_by_raw.into_values().collect();
    leftovers.sort_by(|a, b| a.raw_path.cmp(&b.raw_path));
    for s in leftovers {
        let mut fc = model::FileChange::from_raw(
            s.raw_path.clone(),
            model::FileChangeKind::Modified,
            s.is_binary,
            s.added,
            s.deleted,
        );
        if let Some(raw_old) = s.raw_old_path {
            fc = fc.with_raw_old_path(raw_old);
        }
        raw_paths.push(model::RawPath::from_bytes(s.raw_path));
        model_files.push(fc);
        merged.push(FileDiffEntry {
            path: s.path,
            old_path: s.old_path,
            status: FileChangeKind::Modified,
            added: s.added,
            deleted: s.deleted,
            is_binary: s.is_binary,
        });
    }

    (merged, raw_paths, model_files)
}

fn to_model_change_kind(kind: &FileChangeKind) -> model::FileChangeKind {
    match kind {
        FileChangeKind::Added => model::FileChangeKind::Added,
        FileChangeKind::Modified => model::FileChangeKind::Modified,
        FileChangeKind::Deleted => model::FileChangeKind::Deleted,
        FileChangeKind::Renamed { .. } => model::FileChangeKind::Renamed,
        FileChangeKind::Copied { .. } => model::FileChangeKind::Copied,
        FileChangeKind::TypeChanged => model::FileChangeKind::TypeChanged,
        FileChangeKind::Other(_) => model::FileChangeKind::Unknown,
    }
}

/// Convert potentially mid-character-truncated UTF-8 bytes cleanly into a `String`
/// of at most `max_bytes` UTF-8 bytes.
pub(crate) fn truncate_utf8_lossy(bytes: &[u8], max_bytes: usize) -> String {
    let slice = if bytes.len() > max_bytes {
        &bytes[..max_bytes]
    } else {
        bytes
    };
    let s = String::from_utf8_lossy(slice);
    if s.len() <= max_bytes {
        return s.into_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Stream NUL-delimited `git log --no-renames -m --name-only -z --format=tformat:%x1e%H`
/// emitting `(commit_oid, raw_paths)` batches incrementally.
pub(crate) fn read_path_log_stream<R, F>(
    mut reader: R,
    oid_len: usize,
    batch_size: usize,
    cancel: &AtomicBool,
    mut on_batch: F,
) -> Result<(usize, bool), LocalError>
where
    R: BufRead,
    F: FnMut(Vec<(String, Vec<model::RawPath>)>) -> bool,
{
    let batch_size = batch_size.max(1);
    let mut buf = Vec::new();
    let mut current_oid: Option<String> = None;
    let mut current_paths: Vec<model::RawPath> = Vec::new();
    let mut expect_leading_nl = false;
    let mut batch: Vec<(String, Vec<model::RawPath>)> = Vec::with_capacity(batch_size);
    let mut entries_emitted = 0usize;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok((entries_emitted, true));
        }
        buf.clear();
        let n = reader
            .read_until(0, &mut buf)
            .map_err(|e| LocalError::ParseError {
                operation: "log --name-only".to_string(),
                detail: e.to_string(),
            })?;
        if n == 0 {
            break;
        }
        if buf.last() == Some(&0) {
            buf.pop();
        }

        if is_commit_marker(&buf, oid_len) {
            if let Some(prev_oid) = current_oid.take() {
                let paths = std::mem::take(&mut current_paths);
                batch.push((prev_oid, paths));
                entries_emitted += 1;
                if batch.len() >= batch_size {
                    let chunk = std::mem::replace(&mut batch, Vec::with_capacity(batch_size));
                    if !on_batch(chunk) || cancel.load(Ordering::Relaxed) {
                        return Ok((entries_emitted, true));
                    }
                }
            }
            current_oid = Some(lossy_str(&buf[1..]));
            expect_leading_nl = true;
        } else {
            let slice = if expect_leading_nl {
                expect_leading_nl = false;
                buf.strip_prefix(b"\n").unwrap_or(&buf)
            } else {
                &buf
            };
            if !slice.is_empty() && current_oid.is_some() {
                current_paths.push(model::RawPath::from_bytes(slice));
            }
        }
    }

    if let Some(last_oid) = current_oid.take() {
        batch.push((last_oid, current_paths));
        entries_emitted += 1;
    }

    if !batch.is_empty() && !on_batch(batch) {
        return Ok((entries_emitted, true));
    }

    Ok((entries_emitted, false))
}

fn is_commit_marker(token: &[u8], oid_len: usize) -> bool {
    token.len() == 1 + oid_len
        && token[0] == 0x1e
        && token[1..].iter().all(|b| b.is_ascii_hexdigit())
}

fn lossy_str(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
