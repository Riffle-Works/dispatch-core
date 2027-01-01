//! Shell commands that only tidy or commit a run's own worktree, which auto
//! mode never asks a person about: Claude Code asks about every `rm` of a
//! symlink that leads out, though `rm` takes the link and not its target.
//!
//! Every part of the command must be known (`shell` reads it, or gives up)
//! and every path removed must be in the worktree. Anything else is not
//! judged dangerous, only not known: it follows the run's mode.

mod shell;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};

use shell::{Simple, Then};

/// Whether `command`, run in `cwd`, only removes files in `worktree`, adds
/// and commits there, and looks at the result.
pub fn stays(command: &str, cwd: &Path, worktree: &Path) -> bool {
    let (Some(root), Some(mut base)) = (crate::real::real(worktree), crate::real::real(cwd)) else {
        return false;
    };
    if !base.starts_with(&root) {
        return false;
    }
    let Some(mut parts) = shell::read(command) else {
        return false;
    };
    // Only a leading `cd` whose success all the rest depends on: after any
    // other, where the next command runs is not known. Nor is it after a
    // relative one (`CDPATH`, zsh's `cd +1`).
    if let Some(Simple {
        words,
        then: Then::IfOk,
    }) = parts.first()
        && let [cd, to] = words.as_slice()
        && cd == "cd"
    {
        let Some(there) = crate::real::real(Path::new(to)) else {
            return false;
        };
        let plain = Path::new(to).is_absolute() && !climbs(to);
        if !plain || !there.is_dir() || !there.starts_with(&root) {
            return false;
        }
        base = there;
        parts.remove(0);
        if parts.iter().rev().skip(1).any(|p| p.then != Then::IfOk) {
            return false;
        }
    }
    !parts.is_empty() && parts.iter().all(|p| known(&p.words, &base, &root))
}

fn climbs(path: &str) -> bool {
    path.split('/').any(|part| part == "." || part == "..")
}

fn known(words: &[String], base: &Path, root: &Path) -> bool {
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    match program.as_str() {
        "rm" => removes(args, "rRfvd", base, root),
        "unlink" | "rmdir" => removes(args, "", base, root),
        "git" => own_checkout(base, root) && git(args),
        "echo" | "true" | "pwd" => true,
        _ => false,
    }
}

/// Whether every operand of a removal is in the worktree, and every flag is
/// one of `flags`.
fn removes(args: &[String], flags: &str, base: &Path, root: &Path) -> bool {
    let mut only_paths = false;
    let mut any = false;
    for arg in args {
        if !only_paths && arg == "--" {
            only_paths = true;
        } else if !only_paths && arg.starts_with('-') {
            if arg.len() < 2 || !arg[1..].chars().all(|c| flags.contains(c)) {
                return false;
            }
        } else if removable(arg, base, root) {
            any = true;
        } else {
            return false;
        }
    }
    any
}

/// Whether removing `path` removes something in the worktree, other than
/// git's own files. What it names is not followed when it is a link, so only
/// the folder holding it must be inside; `link/` is followed.
fn removable(path: &str, base: &Path, root: &Path) -> bool {
    // `.//x` is `x` here, not `/x`.
    let dotted = path.starts_with("./");
    let path = path
        .strip_prefix("./")
        .map_or(path, |p| p.trim_start_matches('/'));
    if path.is_empty() || climbs(path) {
        return false;
    }
    // Nor is `./C:/x` the drive's.
    if dotted
        && !matches!(
            Path::new(path).components().next(),
            Some(Component::Normal(_))
        )
    {
        return false;
    }
    let full = base.join(path);
    let real = if path.ends_with('/') {
        crate::real::real(&full)
    } else {
        full.parent()
            .and_then(crate::real::real)
            .zip(full.file_name())
            .map(|(dir, name)| dir.join(name))
    };
    real.as_deref()
        .and_then(|r| r.strip_prefix(root).ok())
        .is_some_and(|inside| {
            inside.components().next().is_some()
                && !inside
                    .components()
                    .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        })
}

/// Whether git run in `base` works on the worktree, not on a repository
/// nested in it, whose settings are its own: one with a `.git`, or a folder
/// that is itself a repository (it has a `HEAD`).
fn own_checkout(base: &Path, root: &Path) -> bool {
    base.ancestors()
        .take_while(|dir| *dir != root)
        .flat_map(|dir| [dir.join(".git"), dir.join("HEAD")])
        .all(|sign| sign.symlink_metadata().is_err())
}

fn git(args: &[String]) -> bool {
    let Some((sub, args)) = args.split_first() else {
        return false;
    };
    let flags: &[&str] = match sub.as_str() {
        "commit" => return commits(args),
        "add" => &["-A", "--all", "-u", "--update", "-v", "-N"],
        "status" => &["-s", "-b", "-sb", "--short", "--branch", "--porcelain"],
        "log" => &["--oneline", "--stat", "-n"],
        // Given two paths, it reads files anywhere.
        "diff" if args.iter().any(|a| !a.starts_with("--") || a == "--") => return false,
        "diff" => &["--stat", "--cached", "--staged", "--name-only", "--check"],
        "rev-parse" => &["--short"],
        _ => return false,
    };
    let count = |a: &str| sub == "log" && a[1..].bytes().all(|b| b.is_ascii_digit());
    args.iter()
        .take_while(|a| *a != "--")
        .all(|a| !a.starts_with('-') || flags.contains(&a.as_str()) || (a.len() > 1 && count(a)))
}

/// A plain commit: its message given or on stdin, and no flag that rewrites
/// a commit, skips the repo's hooks or reads a file.
fn commits(args: &[String]) -> bool {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let ok = match arg.as_str() {
            "--" => return true,
            "--quiet" | "--all" | "--signoff" => true,
            "--message" => args.next().is_some(),
            "--file" => args.next().is_some_and(|f| f == "-"),
            a if a.starts_with("--") => a.starts_with("--message=") || a == "--file=-",
            a => match a.strip_prefix('-') {
                None => true,
                Some(letters) => {
                    let plain = letters.trim_end_matches(['m', 'F']);
                    plain.chars().all(|c| "qasv".contains(c))
                        && match &letters[plain.len()..] {
                            "" => !plain.is_empty(),
                            "m" => args.next().is_some(),
                            "F" => args.next().is_some_and(|f| f == "-"),
                            _ => false,
                        }
                }
            },
        };
        if !ok {
            return false;
        }
    }
    true
}

/// How many calls' folders are remembered: most calls are never asked about.
const KEPT: usize = 256;

/// The folder each recent shell call runs in. Claude Code tells its hook,
/// not its permission prompt, so the hook's word is kept for the prompt by
/// the call's id. Lost with the core: the call then follows the run's mode.
#[derive(Debug, Default)]
pub struct Folders(VecDeque<(String, String, PathBuf)>);

impl Folders {
    pub fn keep(&mut self, run: &str, call: &str, cwd: &str) {
        self.take(run, call);
        if self.0.len() == KEPT {
            self.0.pop_front();
        }
        self.0.push_back((run.into(), call.into(), cwd.into()));
    }

    pub fn take(&mut self, run: &str, call: &str) -> Option<PathBuf> {
        let at = self.0.iter().position(|(r, c, _)| r == run && c == call)?;
        self.0.remove(at).map(|(_, _, cwd)| cwd)
    }
}
