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
