use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::error::{LocalError, classify_git_failure};

/// Git object hash format reported by the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ObjectFormat {
    #[default]
    Sha1,
    Sha256,
}

impl ObjectFormat {
    pub fn from_git_name(name: &str) -> Self {
        match name.trim() {
            "sha256" => Self::Sha256,
            _ => Self::Sha1,
        }
    }

    pub fn hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }

    pub fn empty_tree_oid(self) -> &'static str {
        match self {
            Self::Sha1 => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
            Self::Sha256 => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        }
    }
}

pub(crate) fn validate_oid(oid: &str, format: ObjectFormat) -> Result<(), LocalError> {
    if oid.is_empty() || oid.starts_with('-') {
        return Err(LocalError::InvalidInput {
            detail: format!("invalid object ID `{oid}`"),
        });
    }
    let max_len = format.hex_len();
    if oid.len() < 4 || oid.len() > max_len || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(LocalError::InvalidInput {
            detail: format!("expected 4..={max_len} hex characters for object ID, got `{oid}`"),
        });
    }
    Ok(())
}

pub(crate) fn validate_ref(reference: &str) -> Result<(), LocalError> {
    if reference.is_empty()
        || reference.starts_with('-')
        || reference.contains('\0')
        || reference.contains("..")
        || reference.contains("@{")
        || reference.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return Err(LocalError::InvalidInput {
            detail: format!("unsafe or malformed reference `{reference}`"),
        });
    }
    Ok(())
}

pub(crate) fn validate_raw_path(path: &[u8]) -> Result<(), LocalError> {
    if path.is_empty() || path.contains(&0) {
        return Err(LocalError::InvalidInput {
            detail: "path must be non-empty and contain no NUL bytes".to_string(),
        });
    }
    Ok(())
}

pub(crate) fn raw_bytes_to_os_string(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(bytes.to_vec())
    }
    #[cfg(not(unix))]
    {
        OsString::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// Strictly read-only Git process runner (§8.3).
///
/// Disables optional locks, external diff tools, textconv, fsmonitor, auto GC,
/// interactive prompts, and promisor lazy fetches on every invocation.
#[derive(Debug, Clone)]
pub(crate) struct GitRunner {
    pub(crate) program: PathBuf,
    pub(crate) git_dir: Option<PathBuf>,
    pub(crate) is_shallow: bool,
}

/// Inherited Git environment variables cleared on every child invocation so an
/// explicit repository path / `--git-dir` is strictly isolated from ambient
/// shell or hook environments (§8.3).
pub(crate) const ISOLATED_GIT_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_EXEC_PATH",
    "GIT_CONFIG",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_REPLACE_REF_BASE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_SHALLOW_FILE",
    "GIT_NAMESPACE",
    "GIT_SUPER_PREFIX",
    "GIT_PREFIX",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_EXTERNAL_DIFF",
    "GIT_ASKPASS",
    "GIT_DIFF_OPTS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
];

impl GitRunner {
    pub(crate) fn new(program: PathBuf, git_dir: Option<PathBuf>, is_shallow: bool) -> Self {
        Self {
            program,
            git_dir,
            is_shallow,
        }
    }

    pub(crate) fn command(&self, work_dir: Option<&Path>, args: &[&str]) -> Command {
        let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.command_os(work_dir, &os_args)
    }

    pub(crate) fn command_os<S: AsRef<OsStr>>(
        &self,
        work_dir: Option<&Path>,
        args: &[S],
    ) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args([
            "--no-pager",
            "--no-optional-locks",
            "--literal-pathspecs",
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.pager=cat",
            "-c",
            "pager.log=false",
            "-c",
            "pager.diff=false",
            "-c",
            "pager.rev-list=false",
            "-c",
            "pager.for-each-ref=false",
            "-c",
            "pager.cat-file=false",
            "-c",
            "log.showSignature=false",
            "-c",
            "log.decorate=no",
            "-c",
            "log.mailmap=false",
            "-c",
            "i18n.logOutputEncoding=UTF-8",
            "-c",
            "diff.external=",
            "-c",
            "diff.textconv=",
            "-c",
            "diff.renames=true",
            "-c",
            "diff.mnemonicPrefix=false",
            "-c",
            "diff.noprefix=false",
            "-c",
            "color.ui=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "credential.helper=",
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "-c",
            "filter.lfs.smudge=cat",
            "-c",
            "filter.lfs.process=",
        ]);

        if let Some(dir) = work_dir {
            cmd.arg("-C").arg(dir);
        } else if let Some(git_dir) = &self.git_dir {
            cmd.arg("--git-dir").arg(git_dir);
        }

        for arg in args {
            cmd.arg(arg.as_ref());
        }
        for key in ISOLATED_GIT_ENV_VARS {
            cmd.env_remove(key);
        }
        cmd.env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_PAGER", "cat")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        cmd
    }

    pub(crate) fn run(
        &self,
        operation: &str,
        args: &[&str],
        target_hint: Option<&str>,
    ) -> Result<Vec<u8>, LocalError> {
        let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.run_inner(None, operation, &os_args, target_hint)
    }

    pub(crate) fn run_os<S: AsRef<OsStr>>(
        &self,
        operation: &str,
        args: &[S],
        target_hint: Option<&str>,
    ) -> Result<Vec<u8>, LocalError> {
        self.run_inner(None, operation, args, target_hint)
    }

    pub(crate) fn run_in_dir(
        &self,
        dir: &Path,
        operation: &str,
        args: &[&str],
        target_hint: Option<&str>,
    ) -> Result<Vec<u8>, LocalError> {
        let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.run_inner(Some(dir), operation, &os_args, target_hint)
    }

    fn run_inner<S: AsRef<OsStr>>(
        &self,
        work_dir: Option<&Path>,
        operation: &str,
        args: &[S],
        target_hint: Option<&str>,
    ) -> Result<Vec<u8>, LocalError> {
        let output = self
            .command_os(work_dir, args)
            .output()
            .map_err(|err| self.map_spawn_error(operation, err))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(classify_git_failure(
                operation,
                output.status.code(),
                &stderr,
                target_hint,
                self.is_shallow,
            ));
        }

        Ok(output.stdout)
    }

    /// Spawn a streaming read-only Git command with piped stdout and stderr.
    pub(crate) fn spawn_stream(&self, operation: &str, args: &[&str]) -> Result<Child, LocalError> {
        let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.spawn_stream_os(operation, &os_args)
    }

    pub(crate) fn spawn_stream_os<S: AsRef<OsStr>>(
        &self,
        operation: &str,
        args: &[S],
    ) -> Result<Child, LocalError> {
        self.command_os(None, args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| self.map_spawn_error(operation, err))
    }

    /// Run a Git command and capture at most `max_bytes` from stdout, stopping
    /// and reaping the process immediately when output exceeds `max_bytes`.
    pub(crate) fn run_capped(
        &self,
        operation: &str,
        args: &[&str],
        max_bytes: usize,
        target_hint: Option<&str>,
    ) -> Result<(Vec<u8>, bool), LocalError> {
        let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.run_capped_os(operation, &os_args, max_bytes, target_hint)
    }

    pub(crate) fn run_capped_os<S: AsRef<OsStr>>(
        &self,
        operation: &str,
        args: &[S],
        max_bytes: usize,
        target_hint: Option<&str>,
    ) -> Result<(Vec<u8>, bool), LocalError> {
        let mut child = self.spawn_stream_os(operation, args)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| LocalError::CommandFailed {
                operation: operation.to_string(),
                exit_code: None,
                stderr: "missing stdout pipe".to_string(),
            })?;
        let mut stderr_pipe = child.stderr.take();

        let cap = max_bytes.saturating_add(1);
        let mut buf = Vec::with_capacity(cap.min(64 * 1024));
        let mut chunk = [0u8; 8192];
        let mut truncated = false;

        loop {
            let remaining = cap.saturating_sub(buf.len());
            if remaining == 0 {
                truncated = true;
                break;
            }
            let to_read = remaining.min(chunk.len());
            match stdout.read(&mut chunk[..to_read]) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > max_bytes {
                        truncated = true;
                        buf.truncate(max_bytes);
                        break;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(stdout);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(LocalError::CommandFailed {
                        operation: operation.to_string(),
                        exit_code: None,
                        stderr: e.to_string(),
                    });
                }
            }
        }

        drop(stdout);

        if truncated {
            let _ = child.kill();
            let _ = child.wait();
            return Ok((buf, true));
        }

        let mut stderr_bytes = Vec::new();
        if let Some(mut pipe) = stderr_pipe.take() {
            let _ = pipe.read_to_end(&mut stderr_bytes);
        }

        let status = child
            .wait()
            .map_err(|err| self.map_spawn_error(operation, err))?;
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            return Err(classify_git_failure(
                operation,
                status.code(),
                &stderr,
                target_hint,
                self.is_shallow,
            ));
        }

        Ok((buf, false))
    }

    pub(crate) fn map_spawn_error(&self, operation: &str, err: std::io::Error) -> LocalError {
        if err.kind() == ErrorKind::NotFound {
            LocalError::GitNotFound {
                program: self.program.display().to_string(),
                detail: err.to_string(),
            }
        } else {
            LocalError::CommandFailed {
                operation: operation.to_string(),
                exit_code: None,
                stderr: err.to_string(),
            }
        }
    }
}
