//! Git repositories inside a worktree: submodules, and clones committed as
//! a bare link. Git never removes a worktree holding one unless forced, and
//! forcing skips git's own checks, so what only they hold is looked for here.

use std::path::{Path, PathBuf};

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
    let (Some(links), Some(git_dir)) = (
        links(dir),
        read_git(dir, &["rev-parse", "--absolute-git-dir"]),
    ) else {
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
        .find_map(|l| checkout(&dir.join(l)).map(|what| named(l, &what)))
        .or_else(|| {
            stores.iter().find_map(|s| {
                let name = s.strip_prefix(&modules).unwrap_or(s);
                only_here(s).map(|what| named(name, what))
            })
        });
    Nested {
        any: !links.is_empty() || holds_files(&modules),
        unsaved,
    }
}

/// The paths `dir` has committed or staged as links to another repository.
fn links(dir: &Path) -> Option<Vec<PathBuf>> {
    let listed = read_git(dir, &["ls-files", "--stage", "-z"])?;
    Some(
        listed
            .split('\0')
            .filter(|l| l.starts_with("160000 "))
            .filter_map(|l| Some(PathBuf::from(l.split_once('\t')?.1)))
            .collect(),
    )
}

/// What would be lost with the repository checked out at `dir`.
fn checkout(dir: &Path) -> Option<String> {
    if dir.join(".git").symlink_metadata().is_err() {
        // `git status` says nothing of files here, and run in this folder
        // it would answer for the worktree around it.
        return holds_files(dir).then(|| "files git does not track".into());
    }
    let status = ["status", "--porcelain", "--ignore-submodules=none"];
    if read_git(dir, &status).is_none_or(|s| !s.is_empty()) {
        return Some("uncommitted changes".into());
    }
    only_here(dir)
        .map(str::to_owned)
        .or_else(|| look(dir).unsaved)
}

/// What the repository at `dir` (a checkout or a git folder) has on no
/// remote: commits on any branch, or a stash.
fn only_here(dir: &Path) -> Option<&'static str> {
    let unpushed = [
        "rev-list",
        "-n",
        "1",
        "HEAD",
        "--branches",
        "--not",
        "--remotes",
    ];
    if read_git(dir, &unpushed).is_none_or(|s| !s.is_empty()) {
        return Some("commits on no remote");
    }
    read_git(dir, &["rev-parse", "--verify", "-q", "refs/stash"]).map(|_| "stashed changes")
}

/// The git folders of a worktree's submodules, kept under its own
/// `modules` even once the branch drops the submodule.
fn stores(modules: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![modules.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if dir.join("HEAD").is_file() {
            stack.push(dir.join("modules"));
            found.push(dir);
            continue;
        }
        let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        stack.extend(entries.map(|e| e.path()).filter(|p| p.is_dir()));
    }
    found
}

fn holds_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}
