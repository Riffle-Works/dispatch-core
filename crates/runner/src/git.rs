//! Running git. Every call names its folder and its arguments, and a
//! failure carries what git printed, so an error says what git saw.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kernel::rpc::{ErrorKind, RpcError};

/// Run `git args` in `dir`; its trimmed stdout, or an error with its stderr.
pub fn git(dir: &Path, args: &[&str]) -> Result<String, RpcError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        // A repo's hooks are its own business; the runner's commits and
        // merges are bookkeeping, not a person's.
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|err| RpcError::internal(format!("run git: {err}")))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    Err(RpcError::new(
        ErrorKind::Conflict,
        format!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    ))
}

/// Run `git args` in `dir` with `input` on its stdin; its trimmed stdout.
pub fn git_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Result<String, RpcError> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| RpcError::internal(format!("run git: {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input)
            .map_err(|err| RpcError::internal(format!("write to git: {err}")))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|err| RpcError::internal(format!("run git: {err}")))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    Err(RpcError::new(
        ErrorKind::Conflict,
        format!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    ))
}

/// Whether `git args` succeeds in `dir`.
pub fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git(dir, args).is_ok()
}

/// Lines of `git args` output, without blanks.
pub fn git_lines(dir: &Path, args: &[&str]) -> Result<Vec<String>, RpcError> {
    Ok(git(dir, args)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Keep what matches `pattern` out of git: adds it, once, to the
/// repository's `info/exclude`, which its worktrees share.
pub fn exclude(dir: &Path, pattern: &str) -> Result<(), RpcError> {
    let file = PathBuf::from(git(dir, &["rev-parse", "--git-path", "info/exclude"])?);
    let file = if file.is_absolute() {
        file
    } else {
        dir.join(file)
    };
    let failed = |e: std::io::Error| RpcError::internal(format!("{}: {e}", file.display()));
    let had = match std::fs::read(&file) {
        Ok(had) => had,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(failed(e)),
    };
    if String::from_utf8_lossy(&had)
        .lines()
        .any(|l| l.trim() == pattern)
    {
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let sep = if had.is_empty() || had.ends_with(b"\n") {
        ""
    } else {
        "\n"
    };
    // Added to, never rewritten: the rest of it is a person's.
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&file)
        .and_then(|mut f| f.write_all(format!("{sep}{pattern}\n").as_bytes()))
        .map_err(failed)
}
