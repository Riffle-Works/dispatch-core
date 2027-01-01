//! Git repositories inside a worktree: submodules, and clones committed as
//! a bare link. Git never removes a worktree holding one unless forced, and
//! forcing skips git's own checks, so what only they hold is looked for here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::scan::read_git;

/// The repositories inside one worktree.
#[derive(Debug, Default)]
pub(super) struct Nested {
    /// There are some, so git removes the worktree only when forced.
    pub any: bool,
    /// Work that would go with them, as the end of a sentence.
    pub unsaved: Option<String>,
}

/// Look for repositories inside `dir`, and for work only they hold.
pub(super) fn look(dir: &Path) -> Nested {
    let (Some(links), Some(git_dir)) = (links(dir), ask(dir, &["rev-parse", "--absolute-git-dir"]))
    else {
        return Nested {
            any: false,
            unsaved: Some("git could not list what is in it".into()),
        };
    };
    let modules = Path::new(&git_dir).join("modules");
    let stores = stores(&modules);
    let named = |name: &Path, what: &str| format!("`{}` inside it has {what}", name.display());
    let unsaved = links
        .iter()
        .find_map(|l| checkout(dir, l).map(|what| named(l, &what)))
        .or_else(|| {
            stores.iter().find_map(|s| {
                let name = s.strip_prefix(&modules).unwrap_or(s);
                // Named outright: git never looks past a broken one.
                let at = format!("--git-dir={}", s.display());
                only_here(s, &[&at]).map(|what| named(name, what))
            })
        });
    Nested {
        any: !links.is_empty() || holds_files(&modules),
        unsaved,
    }
}

/// `git status` of a worktree. Git would run it in each repository inside
/// too, by that one's config; [`look`] checks those itself.
pub(super) fn status(dir: &Path) -> Option<String> {
    read_git(dir, &["status", "--porcelain", "--ignore-submodules=dirty"])
}

/// The paths `dir` has committed or staged as links to another repository.
fn links(dir: &Path) -> Option<Vec<PathBuf>> {
    let listed = ask(dir, &["ls-files", "--stage", "-z"])?;
    Some(
        listed
            .split('\0')
            .filter(|l| l.starts_with("160000 "))
            .filter_map(|l| Some(PathBuf::from(l.split_once('\t')?.1)))
            .collect(),
    )
}

/// What would be lost with the repository checked out at `link` in `base`.
fn checkout(base: &Path, link: &Path) -> Option<String> {
    let dir = &base.join(link);
    if dir.symlink_metadata().is_err() {
        return None;
    }
    let (Ok(base), Ok(real)) = (base.canonicalize(), dir.canonicalize()) else {
        return Some("a folder that could not be read".into());
    };
    if real != base.join(link) {
        return Some("a symlink in its place".into());
    }
    if dir.join(".git").symlink_metadata().is_err() {
        // `git status` of the worktree says nothing of files here.
        return holds_files(dir).then(|| "files git does not track".into());
    }
    // With a broken `.git`, git answers for the worktree around it.
    let top = ask(dir, &["rev-parse", "--show-toplevel"]);
    if top.and_then(|t| Path::new(&t).canonicalize().ok()) != Some(real) {
        return Some("a repository git cannot read".into());
    }
    // `git status` runs the filters a repository's config names.
    if filters(dir) != Some(false) {
        return Some("a repository with its own filters, so its state is unknown".into());
    }
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--ignore-submodules=dirty",
    ];
    if ask(dir, &status).is_none_or(|s| !s.is_empty()) {
        return Some("uncommitted changes".into());
    }
    only_here(dir, &[])
        .map(str::to_owned)
        .or_else(|| look(dir).unsaved)
}

/// A reading git command in a repository an agent may have written the
/// config of: no fsmonitor command, and nothing fetched.
fn ask(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(["-c", "core.fsmonitor=false", "-C"])
        .arg(dir)
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = || String::from_utf8_lossy(&out.stdout).trim().to_owned();
    out.status.success().then(text)
}

/// Whether the repository's own config names a filter command; `None` when
/// git could not say. The person's own (global) filters are theirs.
fn filters(dir: &Path) -> Option<bool> {
    let listed = ask(
        dir,
        &["config", "--list", "--show-scope", "--name-only", "-z"],
    )?;
    let words: Vec<&str> = listed.split('\0').collect();
    Some(
        words
            .chunks(2)
            .any(|w| matches!(w, ["local" | "worktree", key] if key.starts_with("filter."))),
    )
}

/// What a repository has on no remote: commits on any branch, or a stash.
/// `at` is how git is pointed at it, when not by `dir`.
fn only_here(dir: &Path, at: &[&str]) -> Option<&'static str> {
    let unpushed = [
        "rev-list",
        "-n",
        "1",
        "HEAD",
        "--branches",
        "--not",
        "--remotes",
    ];
    if ask(dir, &[at, &unpushed].concat()).is_none_or(|s| !s.is_empty()) {
        return Some("commits on no remote");
    }
    let stash = ["rev-parse", "--verify", "-q", "refs/stash"];
    ask(dir, &[at, &stash].concat()).map(|_| "stashed changes")
}

/// The git folders of a worktree's submodules, kept under its own
/// `modules` even once the branch drops the submodule.
fn stores(modules: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![modules.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue; // never through a symlink
        }
        if dir.join("HEAD").is_file() {
            stack.push(dir.join("modules"));
            found.push(dir);
            continue;
        }
        let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        stack.extend(entries.map(|e| e.path()));
    }
    found
}

fn holds_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}
