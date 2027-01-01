//! Cleaning a worktree that holds another git repository (a submodule, or a
//! clone committed as one): git refuses to remove it unforced, so the clean
//! checks the repository inside itself, then removes it or says why not.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use runner::cleanup::apply::clean;
use runner::cleanup::rules::RunNow;
use runner::cleanup::scan::list;
use runner::cleanup::settings::Settings;
use runner::cleanup::targets::classify;
use runner::cleanup::{Cleaned, Item};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@t"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A project, a library beside it, and a finished run's worktree.
struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    wt: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        for name in ["repo", "lib"] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            std::fs::write(dir.join("README.md"), name).unwrap();
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-q", "-m", "first"]);
        }
        let (repo, wt) = (root.join("repo"), root.join("runs/r-1"));
        let shown = wt.to_string_lossy().into_owned();
        git(&repo, &["worktree", "add", "-q", "-b", "r-1", &shown]);
        Fixture {
            _tmp: tmp,
            root,
            repo,
            wt,
        }
    }

    /// A clone of the library committed to the run's branch as a bare link,
    /// as an agent's `git add -A` leaves it.
    fn with_clone() -> (Fixture, PathBuf) {
        let f = Fixture::new();
        let lib = f.root.join("lib").to_string_lossy().into_owned();
        git(&f.wt, &["clone", "-q", &lib, "scratch/lib"]);
        f.commit_all();
        let inner = f.wt.join("scratch/lib");
        (f, inner)
    }

    fn commit_all(&self) {
        git(&self.wt, &["add", "-A"]);
        git(&self.wt, &["commit", "-q", "-m", "work"]);
    }

    fn clean(&self, dry: bool, only: &[&Path]) -> Cleaned {
        let runs = BTreeMap::from([(self.wt.clone(), ("r-1".to_owned(), RunNow::TaskDone))]);
        let targets = classify(list(&self.repo, "p-1"), &[&self.root.join("runs")], &runs);
        let only: Vec<String> = only
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        clean(&targets, &Settings::default(), true, dry, Some(&only))
    }

    /// The dry run and the clean agree that it stays, for work inside it.
    fn kept(&self, because: &str) {
        for dry in [true, false] {
            let done = self.clean(dry, &[&self.wt]);
            let it: &Item = &done.items[0];
            assert_eq!(it.action, "keep", "{it:?}");
            assert!(it.flagged && it.why.contains(because), "{it:?}");
            assert!(self.wt.exists());
        }
    }
}

#[test]
fn a_listed_worktree_holding_a_saved_repository_is_removed_by_path() {
    let (f, _) = Fixture::with_clone();
    let dry = f.clean(true, &[&f.wt]);
    assert_eq!(dry.items[0].action, "remove", "{dry:#?}");
    let listed = PathBuf::from(&dry.items[0].path);
    let done = f.clean(false, &[&listed]);
    let it = &done.items[0];
    assert_eq!(
        (it.action.as_str(), it.error.as_deref()),
        ("remove", None),
        "{it:?}"
    );
    assert!(done.freed_bytes > 0 && !f.wt.exists());
    assert_ne!(git(&f.repo, &["branch", "--list", "r-1"]), "");
}

#[test]
fn a_repository_inside_with_work_only_there_keeps_the_worktree() {
    let (f, inner) = Fixture::with_clone();
    std::fs::write(inner.join("new.txt"), "x").unwrap();
    // Even when the project tells git not to look inside.
    git(&f.repo, &["config", "diff.ignoreSubmodules", "all"]);
    f.kept("`scratch/lib` inside it has uncommitted changes");

    git(&inner, &["add", "-A"]);
    git(&inner, &["commit", "-q", "-m", "local"]);
    git(&f.repo, &["config", "--unset", "diff.ignoreSubmodules"]);
    f.commit_all();
    f.kept("`scratch/lib` inside it has commits on no remote");

    // On a branch that is not checked out.
    git(&inner, &["branch", "aside"]);
    git(&inner, &["reset", "-q", "--hard", "origin/main"]);
    f.commit_all();
    f.kept("`scratch/lib` inside it has commits on no remote");

    git(&inner, &["push", "-q", "origin", "aside"]);
    std::fs::write(inner.join("README.md"), "stashed").unwrap();
    git(&inner, &["stash", "-q"]);
    f.kept("`scratch/lib` inside it has stashed changes");

    git(&inner, &["stash", "drop", "-q"]);
    assert_eq!(f.clean(true, &[&f.wt]).items[0].action, "remove");
}

#[test]
fn files_in_a_link_that_is_no_repository_keep_the_worktree() {
    let (f, inner) = Fixture::with_clone();
    std::fs::remove_dir_all(inner.join(".git")).unwrap();
    f.kept("`scratch/lib` inside it has files git does not track");
}

#[test]
fn a_broken_repository_inside_is_not_answered_for_by_the_worktree_around_it() {
    let (f, inner) = Fixture::with_clone();
    std::fs::remove_file(inner.join(".git/HEAD")).unwrap();
    f.kept("`scratch/lib` inside it has a repository git cannot read");
}

#[cfg(unix)]
#[test]
fn commands_a_repository_inside_names_are_never_run() {
    let (f, inner) = Fixture::with_clone();
    let ran = f.root.join("ran");
    let touch = format!("touch {}; cat", ran.display());
    git(&inner, &["config", "core.fsmonitor", &touch]);
    // Its index too says to ask the command.
    git(&inner, &["update-index", "--fsmonitor"]);
    git(&inner, &["status"]);
    std::fs::remove_file(&ran).expect("git runs it when asked plainly");
    assert_eq!(f.clean(true, &[&f.wt]).items[0].action, "remove");
    assert!(!ran.exists(), "its fsmonitor ran");

    git(&inner, &["config", "filter.x.clean", &touch]);
    std::fs::write(inner.join(".git/info/attributes"), "* filter=x\n").unwrap();
    std::fs::write(inner.join("README.md"), "bil").unwrap();
    f.kept("`scratch/lib` inside it has a repository with its own filters");
    assert!(!ran.exists(), "its filter ran");
}

#[cfg(unix)]
#[test]
fn a_symlink_where_the_repository_was_is_not_followed() {
    let (f, inner) = Fixture::with_clone();
    std::fs::remove_dir_all(f.wt.join("scratch")).unwrap();
    std::fs::create_dir(f.wt.join("scratch")).unwrap();
    std::os::unix::fs::symlink(&f.wt, &inner).unwrap();
    // Git is told not to look there, so only the clean's own check sees it.
    git(&f.wt, &["update-index", "--skip-worktree", "scratch/lib"]);
    f.kept("`scratch/lib` inside it has a symlink in its place");
}

#[test]
fn a_submodule_is_checked_where_the_worktree_keeps_it() {
    let f = Fixture::new();
    let lib = f.root.join("lib").to_string_lossy().into_owned();
    git(&f.wt, &["submodule", "--quiet", "add", &lib, "vendor"]);
    f.commit_all();
    assert_eq!(f.clean(true, &[&f.wt]).items[0].action, "remove");

    // The branch drops the submodule; its commits are still only here.
    let inner = f.wt.join("vendor");
    git(&inner, &["commit", "-q", "--allow-empty", "-m", "local"]);
    git(&f.wt, &["rm", "-q", "-f", "--cached", "vendor"]);
    std::fs::remove_dir_all(&inner).unwrap();
    f.commit_all();
    // A loop in the folder that keeps it is not followed.
    #[cfg(unix)]
    {
        let store = PathBuf::from(git(&f.wt, &["rev-parse", "--absolute-git-dir"]));
        let store = store.join("modules");
        std::os::unix::fs::symlink(&store, store.join("vendor/modules")).unwrap();
    }
    f.kept("`vendor` inside it has commits on no remote");
}

#[test]
fn a_path_that_is_no_worktree_here_is_named() {
    let f = Fixture::new();
    let gone = f.root.join("runs/r-gone");
    let done = f.clean(false, &[&f.wt, &gone]);
    assert_eq!(done.items.len(), 1);
    assert_eq!(done.not_found, [gone.to_string_lossy()]);
}
