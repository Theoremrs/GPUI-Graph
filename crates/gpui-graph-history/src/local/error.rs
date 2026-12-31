use std::path::PathBuf;

/// Errors returned by read-only local Git operations, each paired with a
/// user-facing recovery message (§8).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LocalError {
    #[error("Git executable `{program}` not found: {detail}")]
    GitNotFound { program: String, detail: String },

    #[error("Not a Git repository: {} ({detail})", path.display())]
    NotARepository { path: PathBuf, detail: String },

    #[error("Git repository at {} has no commits yet", path.display())]
    EmptyRepository { path: PathBuf },

    #[error("Git ref `{reference}` does not exist")]
    MissingRef { reference: String },

    #[error("Git object `{oid}` is unavailable locally: {detail}")]
    UnavailableObject { oid: String, detail: String },

    #[error("Commit `{oid}` crosses a shallow clone boundary")]
    ShallowBoundary { oid: String },

    #[error("Invalid Git input: {detail}")]
    InvalidInput { detail: String },

    #[error("Git command `{operation}` failed (exit {exit_code:?}): {stderr}")]
    CommandFailed {
        operation: String,
        exit_code: Option<i32>,
        stderr: String,
    },

    #[error("Failed to parse Git output for `{operation}`: {detail}")]
    ParseError { operation: String, detail: String },
}

impl LocalError {
    /// Actionable, read-only recovery guidance suitable for UI display (§8).
    pub fn recovery_message(&self) -> String {
        match self {
            Self::GitNotFound { program, .. } => format!(
                "Install Git or ensure `{program}` is available on PATH, then reopen the repository."
            ),
            Self::NotARepository { path, .. } => format!(
                "Choose a directory inside a Git working tree, linked worktree, or bare repository (tried `{}`).",
                path.display()
            ),
            Self::EmptyRepository { .. } => {
                "This repository has no commits yet. Create an initial commit or open another repository."
                    .to_string()
            }
            Self::MissingRef { reference } => format!(
                "Ref `{reference}` is no longer present. Refresh refs or choose another branch or tag."
            ),
            Self::UnavailableObject { oid, .. } => format!(
                "Object `{oid}` is not available locally (the repository may be shallow, partial, or missing objects). Fetch missing history with Git outside this app, or choose an available commit."
            ),
            Self::ShallowBoundary { oid } => format!(
                "Parent history beyond `{oid}` is outside this shallow clone boundary. Deepen the clone with Git outside this app to inspect older commits."
            ),
            Self::InvalidInput { detail } => {
                format!("Check the reference, object ID, or path and try again ({detail}).")
            }
            Self::CommandFailed { operation, .. } => format!(
                "Reading repository data during `{operation}` failed. Verify repository integrity and permissions, then retry."
            ),
            Self::ParseError { operation, .. } => format!(
                "Unexpected Git output while running `{operation}`. Check your Git version and retry."
            ),
        }
    }

    /// True when the error represents a missing, corrupt, or shallow-boundary object.
    pub fn is_missing_object(&self) -> bool {
        matches!(
            self,
            Self::UnavailableObject { .. } | Self::ShallowBoundary { .. }
        )
    }
}

pub(crate) fn classify_git_failure(
    operation: &str,
    exit_code: Option<i32>,
    stderr: &str,
    target_hint: Option<&str>,
    is_shallow: bool,
) -> LocalError {
    let lower = stderr.to_ascii_lowercase();
    let trimmed = stderr.trim().to_string();

    if lower.contains("not a git repository") {
        return LocalError::NotARepository {
            path: PathBuf::from(target_hint.unwrap_or("")),
            detail: trimmed,
        };
    }

    if lower.contains("does not exist in") || lower.contains("exists on disk, but not in") {
        return LocalError::UnavailableObject {
            oid: target_hint.unwrap_or("").to_string(),
            detail: trimmed,
        };
    }

    if lower.contains("bad object")
        || lower.contains("missing object")
        || lower.contains("unable to read tree")
        || lower.contains("invalid object")
        || lower.contains("promisor")
        || lower.contains("lazy fetch")
        || lower.contains("could not read")
        || lower.contains("does not have our")
        || (lower.contains("not a valid object name") && looks_like_hex_oid(target_hint))
    {
        let oid = target_hint.unwrap_or("").to_string();
        if is_shallow && !oid.is_empty() {
            return LocalError::ShallowBoundary { oid };
        }
        return LocalError::UnavailableObject {
            oid,
            detail: trimmed,
        };
    }

    if (lower.contains("needed a single revision")
        || lower.contains("unknown revision")
        || lower.contains("ambiguous argument")
        || lower.contains("not a valid object name")
        || lower.contains("bad revision"))
        && let Some(hint) = target_hint
    {
        if looks_like_hex_oid(Some(hint)) {
            if is_shallow {
                return LocalError::ShallowBoundary {
                    oid: hint.to_string(),
                };
            }
            return LocalError::UnavailableObject {
                oid: hint.to_string(),
                detail: trimmed,
            };
        }
        return LocalError::MissingRef {
            reference: hint.to_string(),
        };
    }

    LocalError::CommandFailed {
        operation: operation.to_string(),
        exit_code,
        stderr: trimmed,
    }
}

fn looks_like_hex_oid(value: Option<&str>) -> bool {
    let Some(v) = value else {
        return false;
    };
    (v.len() == 40 || v.len() == 64) && v.bytes().all(|b| b.is_ascii_hexdigit())
}
