//! Interactive changed-file folder tree and unified diff parser for the Git Details drawer.

use std::collections::{BTreeMap, BTreeSet};

/// Flattened display row produced from the interactive folder tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileTreeRow {
    Folder {
        /// Stable domain key for this folder (e.g., `"crates/agent_ui/src"`).
        folder_key: String,
        /// Display label (compressed single-child folder chain).
        display_name: String,
        depth: usize,
        file_count: usize,
        expanded: bool,
    },
    File {
        /// Exact original path string.
        full_path: String,
        /// File basename shown inside its folder.
        file_name: String,
        depth: usize,
        /// Index into the original comparison path/file slice.
        file_index: usize,
    },
}

/// Builds a compressed, deterministic interactive folder tree from changed file paths
/// and flattens visible rows honoring `collapsed_folders`.
pub(crate) fn build_visible_file_tree(
    paths: &[String],
    collapsed_folders: &BTreeSet<String>,
) -> Vec<FileTreeRow> {
    let mut root = DirNode::default();
    for (file_index, full_path) in paths.iter().enumerate() {
        let mut parts: Vec<&str> = full_path.split('/').collect();
        let file_name = parts.pop().unwrap_or(full_path.as_str()).to_owned();
        let mut node = &mut root;
        for segment in parts {
            if !segment.is_empty() {
                node = node.dirs.entry(segment.to_owned()).or_default();
            }
        }
        node.files.push((file_name, full_path.clone(), file_index));
    }

    let mut out = Vec::new();
    flatten_dir(&root, "", 0, collapsed_folders, &mut out);
    out
}

fn count_files(node: &DirNode) -> usize {
    node.files.len() + node.dirs.values().map(count_files).sum::<usize>()
}

fn flatten_dir(
    node: &DirNode,
    prefix: &str,
    depth: usize,
    collapsed: &BTreeSet<String>,
    out: &mut Vec<FileTreeRow>,
) {
    for (dir_name, child) in &node.dirs {
        // Compress chains of single-child directories that hold no direct files.
        let mut display_parts = vec![dir_name.as_str()];
        let mut cur = child;
        while cur.files.is_empty() && cur.dirs.len() == 1 {
            let (next_name, next_node) = cur.dirs.iter().next().expect("single child");
            display_parts.push(next_name.as_str());
            cur = next_node;
        }
        let display_name = display_parts.join("/");
        let folder_key = if prefix.is_empty() {
            display_name.clone()
        } else {
            format!("{prefix}/{display_name}")
        };
        let expanded = !collapsed.contains(&folder_key);
        let file_count = count_files(cur);
        out.push(FileTreeRow::Folder {
            folder_key: folder_key.clone(),
            display_name,
            depth,
            file_count,
            expanded,
        });
        if expanded {
            flatten_dir(cur, &folder_key, depth + 1, collapsed, out);
        }
    }

    let mut files = node.files.clone();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (file_name, full_path, file_index) in files {
        out.push(FileTreeRow::File {
            full_path,
            file_name,
            depth,
            file_index,
        });
    }
}

/// Kind of line inside a parsed unified diff hunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffLineKind {
    Context,
    Added,
    Deleted,
    Meta,
}

/// One line inside a parsed unified diff hunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffLine {
    pub(crate) kind: DiffLineKind,
    pub(crate) old_line: Option<u32>,
    pub(crate) new_line: Option<u32>,
    pub(crate) text: String,
}

/// One hunk (`@@ -old,count +new,count @@`) in a file diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffHunk {
    pub(crate) id: String,
    pub(crate) header: String,
    pub(crate) lines: Vec<DiffLine>,
}

/// Parsed unified diff for a single file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedFileDiff {
    pub(crate) path: String,
    pub(crate) old_path: Option<String>,
    pub(crate) is_binary: bool,
    pub(crate) is_rename: bool,
    pub(crate) is_new: bool,
    pub(crate) is_deleted: bool,
    pub(crate) added: usize,
    pub(crate) deleted: usize,
    pub(crate) hunks: Vec<DiffHunk>,
}

/// Parses a `git diff` unified patch into per-file structured diffs without panicking on truncation.
pub(crate) fn parse_unified_diff(patch: &str) -> Vec<ParsedFileDiff> {
    let mut files: Vec<ParsedFileDiff> = Vec::new();
    let mut current: Option<ParsedFileDiff> = None;
    let mut old_ln: u32 = 0;
    let mut new_ln: u32 = 0;
    let mut hunk_index: usize = 0;

    for raw_line in patch.lines() {
        if let Some(rest) = raw_line.strip_prefix("diff --git ") {
            if let Some(done) = current.take() {
                files.push(done);
            }
            let (old_p, new_p) = parse_diff_git_paths(rest);
            hunk_index = 0;
            current = Some(ParsedFileDiff {
                path: new_p.clone(),
                old_path: if old_p != new_p { Some(old_p) } else { None },
                is_binary: false,
                is_rename: false,
                is_new: false,
                is_deleted: false,
                added: 0,
                deleted: 0,
                hunks: Vec::new(),
            });
            continue;
        }

        let Some(file) = current.as_mut() else {
            continue;
        };

        if let Some(from) = raw_line.strip_prefix("rename from ") {
            file.is_rename = true;
            file.old_path = Some(unquote_git_path(from));
        } else if let Some(to) = raw_line.strip_prefix("rename to ") {
            file.is_rename = true;
            file.path = unquote_git_path(to);
        } else if raw_line.starts_with("new file mode ") {
            file.is_new = true;
        } else if raw_line.starts_with("deleted file mode ") {
            file.is_deleted = true;
        } else if raw_line.starts_with("Binary files ") || raw_line == "GIT binary patch" {
            file.is_binary = true;
        } else if raw_line.starts_with("@@ ") {
            let (o, n) = parse_hunk_starts(raw_line);
            old_ln = o;
            new_ln = n;
            let id = format!("hunk:{}:{hunk_index}", file.path);
            hunk_index += 1;
            file.hunks.push(DiffHunk {
                id,
                header: raw_line.to_owned(),
                lines: Vec::new(),
            });
        } else if let Some(hunk) = file.hunks.last_mut() {
            if let Some(body) = raw_line.strip_prefix('+') {
                file.added += 1;
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(new_ln),
                    text: body.to_owned(),
                });
                new_ln = new_ln.saturating_add(1);
            } else if let Some(body) = raw_line.strip_prefix('-') {
                file.deleted += 1;
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Deleted,
                    old_line: Some(old_ln),
                    new_line: None,
                    text: body.to_owned(),
                });
                old_ln = old_ln.saturating_add(1);
            } else if let Some(body) = raw_line.strip_prefix(' ') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    text: body.to_owned(),
                });
                old_ln = old_ln.saturating_add(1);
                new_ln = new_ln.saturating_add(1);
            } else if raw_line.starts_with('\\') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Meta,
                    old_line: None,
                    new_line: None,
                    text: raw_line.to_owned(),
                });
            }
        }
    }

    if let Some(done) = current.take() {
        files.push(done);
    }
    files
}

fn parse_diff_git_paths(rest: &str) -> (String, String) {
    if let Some((a, b)) = rest.split_once(" b/") {
        let a_clean = a.strip_prefix("a/").unwrap_or(a);
        return (unquote_git_path(a_clean), unquote_git_path(b));
    }
    let mut parts = rest.split_whitespace();
    let a = parts.next().unwrap_or("");
    let b = parts.next().unwrap_or(a);
    (
        unquote_git_path(a.strip_prefix("a/").unwrap_or(a)),
        unquote_git_path(b.strip_prefix("b/").unwrap_or(b)),
    )
}

fn unquote_git_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner
            .strip_prefix("a/")
            .or_else(|| inner.strip_prefix("b/"))
            .unwrap_or(inner)
            .to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn parse_hunk_starts(header: &str) -> (u32, u32) {
    let mut old_start = 1_u32;
    let mut new_start = 1_u32;
    for token in header.split_whitespace() {
        if let Some(rest) = token.strip_prefix('-')
            && let Some(num) = rest.split(',').next()
            && let Ok(parsed) = num.parse::<u32>()
        {
            old_start = parsed;
        } else if let Some(rest) = token.strip_prefix('+')
            && let Some(num) = rest.split(',').next()
            && let Ok(parsed) = num.parse::<u32>()
        {
            new_start = parsed;
        }
    }
    (old_start, new_start)
}

/// Finds the parsed diff matching `path`.
pub(crate) fn find_file_diff<'a>(
    diffs: &'a [ParsedFileDiff],
    path: &str,
) -> Option<&'a ParsedFileDiff> {
    diffs
        .iter()
        .find(|d| d.path == path || d.old_path.as_deref() == Some(path))
}

/// Internal directory node used during tree construction.
#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<(String, String, usize)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_single_child_folders_and_collapses_subtrees() {
        let paths: Vec<String> = vec![
            "Cargo.lock".into(),
            "Cargo.toml".into(),
            "crates/acp_thread/src/acp_thread.rs".into(),
            "crates/acp_thread/src/compaction.rs".into(),
            "crates/agent/src/agent.rs".into(),
            "crates/agent/src/tests/mod.rs".into(),
            "crates/sidebar/src/sidebar_tests.rs".into(),
        ];

        let all_open = build_visible_file_tree(&paths, &BTreeSet::new());
        // Should contain compressed folder "crates/acp_thread/src" and "crates/sidebar/src"
        assert!(all_open.iter().any(|r| matches!(
            r,
            FileTreeRow::Folder { folder_key, file_count: 2, expanded: true, .. }
                if folder_key == "crates/acp_thread/src"
        )));
        assert!(all_open.iter().any(|r| matches!(
            r,
            FileTreeRow::File { full_path, depth: 0, .. } if full_path == "Cargo.toml"
        )));

        // Collapsing "crates/acp_thread/src" hides its 2 files while keeping others visible.
        let mut collapsed = BTreeSet::new();
        collapsed.insert("crates/acp_thread/src".to_string());
        let after = build_visible_file_tree(&paths, &collapsed);
        assert!(!after.iter().any(|r| matches!(
            r,
            FileTreeRow::File { full_path, .. } if full_path.starts_with("crates/acp_thread/src/")
        )));
        assert!(after.iter().any(|r| matches!(
            r,
            FileTreeRow::Folder { folder_key, expanded: false, file_count: 2, .. }
                if folder_key == "crates/acp_thread/src"
        )));
    }

    #[test]
    fn parses_hunks_renames_binary_and_truncated_patches() {
        let patch = "\
diff --git a/src/old.rs b/src/new.rs
similarity index 92%
rename from src/old.rs
rename to src/new.rs
--- a/src/old.rs
+++ b/src/new.rs
@@ -10,3 +10,4 @@ fn keep() {
 context line
-removed line
+added line 1
+added line 2
diff --git a/assets/logo.png b/assets/logo.png
new file mode 100644
Binary files /dev/null and b/assets/logo.png differ
diff --git a/src/trunc.rs b/src/trunc.rs
--- a/src/trunc.rs
+++ b/src/trunc.rs
@@ -1,2 +1,2 @@
-old
+trun";

        let parsed = parse_unified_diff(patch);
        assert_eq!(parsed.len(), 3);

        let renamed = find_file_diff(&parsed, "src/new.rs").expect("renamed");
        assert!(renamed.is_rename);
        assert_eq!(renamed.old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(renamed.added, 2);
        assert_eq!(renamed.deleted, 1);
        assert_eq!(renamed.hunks.len(), 1);
        assert_eq!(renamed.hunks[0].lines[0].old_line, Some(10));
        assert_eq!(renamed.hunks[0].lines[0].new_line, Some(10));
        assert_eq!(renamed.hunks[0].lines[1].kind, DiffLineKind::Deleted);
        assert_eq!(renamed.hunks[0].lines[2].kind, DiffLineKind::Added);

        let bin = find_file_diff(&parsed, "assets/logo.png").expect("binary");
        assert!(bin.is_binary);
        assert!(bin.is_new);

        let trunc = find_file_diff(&parsed, "src/trunc.rs").expect("truncated");
        assert_eq!(trunc.hunks.len(), 1);
        assert_eq!(trunc.added, 1);
        assert_eq!(trunc.deleted, 1);
    }
}
