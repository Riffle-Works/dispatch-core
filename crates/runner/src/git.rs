//! Running git. Every call names its folder and its arguments, and a
//! failure carries what git printed, so an error says what git saw.

use std::path::Path;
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
    use std::io::Write as _;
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
