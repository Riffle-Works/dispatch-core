//! Cleaning up worktrees: each rule, on real repos in temp folders.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use runner::cleanup::apply::clean;
use runner::cleanup::rules::{Origin, RunNow};
use runner::cleanup::scan::list;
use runner::cleanup::settings::{Cleanup, Settings};
use runner::cleanup::targets::classify;
use runner::cleanup::{Cleaned, Target};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@t"])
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

/// A project with an `origin` it has pushed `main` to, ignoring `target/`.
struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::Builder::new()
            .prefix("wc-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (repo, remote) = (root.join("repo"), root.join("remote.git"));
        git(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        git(
            &repo,
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        Fixture {
            _tmp: tmp,
            root,
            repo,
        }
    }

    /// A worktree on a new branch, under `folder`.
    fn worktree(&self, folder: &str, branch: &str) -> PathBuf {
        let path = self.root.join(folder).join(branch);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                &path.to_string_lossy(),
            ],
        );
        path
    }

    /// Merge `branch` into main (and push main).
    fn merge(&self, branch: &str) {
        git(
            &self.repo,
            &["merge", "-q", "--no-ff", "-m", "merge", branch],
        );
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }

    fn targets(&self, runs: &BTreeMap<PathBuf, (String, RunNow)>) -> Vec<Target> {
        classify(list(&self.repo, "p-1"), &[&self.root.join("runs")], runs)
    }

    fn clean(&self, s: &Settings, explicit: bool, dry: bool) -> Cleaned {
        self.clean_runs(s, explicit, dry, &BTreeMap::new())
    }

    fn clean_runs(
        &self,
        s: &Settings,
        explicit: bool,
        dry: bool,
        runs: &BTreeMap<PathBuf, (String, RunNow)>,
    ) -> Cleaned {
        clean(&self.targets(runs), s, explicit, dry, None)
    }
}

fn commit(wt: &Path, file: &str) {
    std::fs::write(wt.join(file), file).unwrap();
    git(wt, &["add", "-A"]);
    git(wt, &["commit", "-q", "-m", file]);
}

/// Make everything in a worktree and its git files `days` old.
fn age(wt: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    let gitdir = PathBuf::from(git(wt, &["rev-parse", "--absolute-git-dir"]));
    let mut stack = vec![wt.to_path_buf(), gitdir];
    while let Some(p) = stack.pop() {
        if p.is_dir() && p.file_name().is_some_and(|n| n != ".git") {
            for e in std::fs::read_dir(&p).unwrap().flatten() {
                stack.push(e.path());
            }
        }
        if let Ok(f) = std::fs::File::open(&p) {
            let _ = f.set_modified(then);
        }
    }
}

fn projects_on() -> Settings {
    Settings {
        projects: true,
        ..Settings::default()
    }
}

fn item<'a>(c: &'a Cleaned, wt: &Path) -> &'a runner::cleanup::Item {
    c.items
        .iter()
        .find(|i| Path::new(&i.path) == wt)
        .unwrap_or_else(|| panic!("no item for {}: {c:#?}", wt.display()))
}

#[test]
fn a_merged_clean_project_worktree_is_removed_with_its_branch() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-a");
    commit(&wt, "a.txt");
    f.merge("feat-a");
    age(&wt, 2);
    let done = f.clean(&projects_on(), false, false);
    let it = item(&done, &wt);
    assert_eq!(
        (it.action.as_str(), it.error.as_deref()),
        ("remove", None),
        "{it:?}"
    );
    assert!(!wt.exists());
    assert_eq!(git(&f.repo, &["branch", "--list", "feat-a"]), "");
    assert!(
        f.repo.join(".git").is_dir(),
        "the main checkout's .git stays"
    );
    assert!(f.repo.join("a.txt").exists());
}

#[test]
fn a_squash_merged_worktree_counts_as_merged() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-sq");
    commit(&wt, "s.txt");
    git(&f.repo, &["merge", "-q", "--squash", "feat-sq"]);
    git(
        &f.repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "squash",
        ],
    );
    age(&wt, 2);
    let done = f.clean(&projects_on(), false, true);
    assert_eq!(item(&done, &wt).action, "remove");
}

#[test]
fn a_merged_worktree_changed_within_the_hour_is_left() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-new");
    commit(&wt, "n.txt");
    f.merge("feat-new");
    let done = f.clean(&projects_on(), false, false);
    assert_eq!(item(&done, &wt).action, "keep");
    assert!(wt.exists());
}

#[test]
fn uncommitted_changes_keep_a_worktree_and_flag_it() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-dirty");
    commit(&wt, "d.txt");
    f.merge("feat-dirty");
    std::fs::write(wt.join("scratch.txt"), "not committed").unwrap();
    age(&wt, 2);
    let done = f.clean(&projects_on(), true, false);
    let it = item(&done, &wt);
    assert_eq!(it.action, "keep");
    assert!(it.flagged && it.why.contains("uncommitted"), "{it:?}");
    assert!(wt.join("scratch.txt").exists());
}

#[test]
fn commits_on_no_remote_keep_a_worktree_even_after_days() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-local");
    commit(&wt, "l.txt");
    age(&wt, 30);
    let s = Settings {
        cleanup: Cleanup::AfterDays,
        after_days: 7,
        ..projects_on()
    };
    let done = f.clean(&s, true, false);
    let it = item(&done, &wt);
    assert_eq!(it.action, "keep");
    assert!(it.flagged && it.why.contains("no remote"), "{it:?}");
    assert!(wt.exists());
}

#[test]
fn after_days_removes_a_pushed_idle_worktree_and_keeps_its_branch() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-pushed");
    commit(&wt, "p.txt");
    git(&wt, &["push", "-q", "origin", "feat-pushed"]);
    age(&wt, 10);
    let on_land = f.clean(&projects_on(), false, true);
    assert_eq!(
        item(&on_land, &wt).action,
        "keep",
        "on-land leaves unmerged work"
    );
    let s = Settings {
        cleanup: Cleanup::AfterDays,
        after_days: 7,
        ..projects_on()
    };
    let done = f.clean(&s, false, false);
    assert_eq!(item(&done, &wt).action, "remove");
    assert!(!wt.exists());
    assert_ne!(git(&f.repo, &["branch", "--list", "feat-pushed"]), "");
}

#[test]
fn never_removes_nothing_on_its_own_but_a_person_may() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-never");
    commit(&wt, "v.txt");
    f.merge("feat-never");
    age(&wt, 2);
    let s = Settings {
        cleanup: Cleanup::Never,
        prune_build_output: false,
        ..projects_on()
    };
    assert_eq!(item(&f.clean(&s, false, false), &wt).action, "keep");
    assert!(wt.exists());
    assert_eq!(item(&f.clean(&s, true, false), &wt).action, "remove");
    assert!(!wt.exists());
}

#[test]
fn project_worktrees_are_left_unless_opted_in() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-opt");
    commit(&wt, "o.txt");
    f.merge("feat-opt");
    age(&wt, 2);
    let done = f.clean(&Settings::default(), true, false);
    let it = item(&done, &wt);
    assert_eq!(it.action, "keep");
    assert!(it.why.contains("worktrees.projects"), "{it:?}");
    assert!(wt.exists());
}

#[test]
fn idle_build_output_git_ignores_is_deleted_and_the_source_kept() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-build");
    commit(&wt, "b.txt");
    std::fs::create_dir_all(wt.join("target/debug")).unwrap();
    std::fs::write(wt.join("target/debug/big"), vec![0u8; 4096]).unwrap();
    // Not ignored: tracked source that happens to be called node_modules.
    std::fs::create_dir_all(wt.join("node_modules")).unwrap();
    std::fs::write(wt.join("node_modules/keep.js"), "x").unwrap();
    commit(&wt, "node_modules/keep.js");
    age(&wt, 2);
    let dry = f.clean(&projects_on(), false, true);
    let it = item(&dry, &wt);
    assert_eq!(it.action, "prune", "{it:?}");
    assert!(it.bytes >= 4096);
    assert!(wt.join("target").exists(), "a dry run deletes nothing");
    let done = f.clean(&projects_on(), false, false);
    assert_eq!(item(&done, &wt).action, "prune");
    assert!(!wt.join("target").exists());
    assert!(wt.join("b.txt").exists() && wt.join("node_modules/keep.js").exists());
}

#[test]
fn fresh_build_output_is_left() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-fresh");
    std::fs::create_dir_all(wt.join("target")).unwrap();
    std::fs::write(wt.join("target/x"), "x").unwrap();
    let done = f.clean(&projects_on(), false, false);
    assert_eq!(item(&done, &wt).action, "keep");
    assert!(wt.join("target/x").exists());
}

#[test]
fn a_dry_run_lists_what_would_go_and_changes_nothing() {
    let f = Fixture::new();
    let wt = f.worktree("wts", "feat-dry");
    commit(&wt, "y.txt");
    f.merge("feat-dry");
    age(&wt, 2);
    let dry = f.clean(&projects_on(), true, true);
    assert!(dry.dry_run);
    let it = item(&dry, &wt);
    assert_eq!(it.action, "remove");
    assert!(it.bytes > 0 && dry.freed_bytes >= it.bytes);
    assert!(wt.exists());
    assert_ne!(git(&f.repo, &["branch", "--list", "feat-dry"]), "");
}

#[test]
fn only_cleans_the_paths_named() {
    let f = Fixture::new();
    let (a, b) = (f.worktree("wts", "feat-1"), f.worktree("wts", "feat-2"));
    for (wt, br) in [(&a, "feat-1"), (&b, "feat-2")] {
        commit(wt, &format!("{br}.txt"));
        f.merge(br);
        age(wt, 2);
    }
    let only = [a.to_string_lossy().into_owned()];
    let done = clean(
        &f.targets(&BTreeMap::new()),
        &projects_on(),
        true,
        false,
        Some(&only),
    );
    assert_eq!(done.items.len(), 1);
    assert!(!a.exists() && b.exists());
}

#[test]
fn the_main_checkout_is_never_a_target() {
    let f = Fixture::new();
    age(&f.repo, 30);
    let s = Settings {
        cleanup: Cleanup::AfterDays,
        after_days: 1,
        ..projects_on()
    };
    let done = f.clean(&s, true, false);
    assert!(done.items.is_empty(), "{done:#?}");
    assert!(f.repo.join(".git").is_dir());
}

#[test]
fn a_runs_worktree_follows_its_run() {
    let f = Fixture::new();
    let mut runs = BTreeMap::new();
    let mut made = Vec::new();
    for (name, now) in [
        ("r-live", RunNow::Live),
        ("r-ended", RunNow::Ended),
        ("r-over", RunNow::Over),
        ("r-done", RunNow::TaskDone),
    ] {
        let wt = f.worktree("runs", name);
        commit(&wt, &format!("{name}.txt"));
        git(&wt, &["push", "-q", "origin", name]);
        age(&wt, 2);
        runs.insert(wt.clone(), (name.to_owned(), now));
        made.push(wt);
    }
    // Run worktrees are cleaned without opting in to project ones.
    let done = f.clean_runs(&Settings::default(), false, false, &runs);
    let actions: Vec<_> = made
        .iter()
        .map(|wt| {
            let it = item(&done, wt);
            assert_eq!(it.origin, Origin::Run);
            it.action.as_str()
        })
        .collect();
    // Live and over-but-open keep their worktrees (pruning has nothing to do);
    // landed and done-task ones go.
    assert_eq!(actions, ["keep", "remove", "keep", "remove"]);
    assert!(made[0].exists() && !made[1].exists() && made[2].exists() && !made[3].exists());
}

#[test]
fn a_fresh_worktree_no_run_knows_is_left_while_a_run_may_be_starting() {
    let f = Fixture::new();
    let wt = f.worktree("runs", "r-new");
    let done = f.clean(&Settings::default(), true, false);
    assert_eq!(item(&done, &wt).action, "keep");
    age(&wt, 2);
    let later = f.clean(&Settings::default(), true, false);
    assert_eq!(item(&later, &wt).action, "remove");
}

#[test]
fn a_resting_run_whose_task_is_done_goes_only_once_merged_and_clean() {
    let f = Fixture::new();
    let mut runs = BTreeMap::new();
    let mut made = Vec::new();
    for name in ["r-merged", "r-pushed", "r-dirty"] {
        let wt = f.worktree("runs", name);
        commit(&wt, &format!("{name}.txt"));
        git(&wt, &["push", "-q", "origin", name]);
        runs.insert(wt.clone(), (name.to_owned(), RunNow::Resting));
        made.push(wt);
    }
    f.merge("r-merged");
    f.merge("r-dirty");
    std::fs::write(made[2].join("notes.txt"), "left\n").unwrap();
    let done = f.clean_runs(&Settings::default(), true, false, &runs);
    let got: Vec<_> = made
        .iter()
        .map(|wt| {
            let it = item(&done, wt);
            (it.action.as_str(), it.why.as_str())
        })
        .collect();
    assert_eq!(
        got,
        [
            ("remove", "its task is done and its branch is merged"),
            (
                "keep",
                "its run is live (its task is done but its branch is not merged)"
            ),
            (
                "keep",
                "its run is live (its task is done but it has uncommitted changes)"
            ),
        ]
    );
    assert!(!made[0].exists() && made[1].exists() && made[2].exists());
}

#[test]
fn a_cherry_picked_worktree_counts_as_merged_only_when_every_commit_is() {
    let f = Fixture::new();
    let (all, half) = (f.worktree("wts", "feat-cp"), f.worktree("wts", "feat-half"));
    commit(&all, "p.txt");
    commit(&all, "q.txt");
    commit(&half, "h1.txt");
    commit(&half, "h2.txt");
    git(
        &f.repo,
        &["cherry-pick", "feat-cp~1", "feat-cp", "feat-half~1"],
    );
    // Main moves p.txt on, so the squash check (same file contents) misses it.
    std::fs::write(f.repo.join("p.txt"), "changed on main\n").unwrap();
    git(&f.repo, &["commit", "-q", "-am", "later"]);
    age(&all, 2);
    age(&half, 2);
    let done = f.clean(&projects_on(), false, true);
    assert_eq!(item(&done, &all).action, "remove", "{done:#?}");
    assert_eq!(item(&done, &half).action, "keep", "{done:#?}");
}

#[test]
fn build_output_goes_from_an_over_run_now_and_an_idle_one_after_a_day() {
    let f = Fixture::new();
    let mut runs = BTreeMap::new();
    let mut made = Vec::new();
    for (name, now) in [
        ("r-live", RunNow::Live),
        ("r-over", RunNow::Over),
        ("r-idle", RunNow::Idle),
        ("r-idle-old", RunNow::Idle),
    ] {
        let wt = f.worktree("runs", name);
        commit(&wt, &format!("{name}.txt"));
        std::fs::create_dir_all(wt.join("target")).unwrap();
        std::fs::write(wt.join("target/x"), "x").unwrap();
        runs.insert(wt.clone(), (name.to_owned(), now));
        made.push(wt);
    }
    age(&made[0], 2);
    age(&made[3], 2);
    let done = f.clean_runs(&Settings::default(), false, false, &runs);
    let got: Vec<_> = made
        .iter()
        .map(|wt| item(&done, wt).action.as_str())
        .collect();
    assert_eq!(got, ["keep", "prune", "keep", "prune"], "{done:#?}");
    assert!(made[0].join("target/x").exists() && made[2].join("target/x").exists());
    assert!(!made[1].join("target").exists() && !made[3].join("target").exists());
    assert!(made[3].join("r-idle-old.txt").exists(), "the source stays");
    assert!(made.iter().all(|wt| wt.exists()), "no run's worktree goes");

    let off = Settings {
        prune_build_output: false,
        ..Settings::default()
    };
    std::fs::create_dir_all(made[1].join("target")).unwrap();
    let kept = f.clean_runs(&off, false, false, &runs);
    assert_eq!(item(&kept, &made[1]).action, "keep");
}

#[test]
fn a_finished_runs_worktree_with_local_commits_goes_and_its_branch_keeps_them() {
    let f = Fixture::new();
    let mut runs = BTreeMap::new();
    let mut made = Vec::new();
    for (name, now) in [
        ("r-ended", RunNow::Ended),
        ("r-done", RunNow::TaskDone),
        ("r-over", RunNow::Over),
    ] {
        let wt = f.worktree("runs", name);
        commit(&wt, &format!("{name}.txt"));
        age(&wt, 2);
        runs.insert(wt.clone(), (name.to_owned(), now));
        made.push(wt);
    }
    let done = f.clean_runs(&Settings::default(), false, false, &runs);
    let got: Vec<_> = made
        .iter()
        .map(|wt| item(&done, wt).action.as_str())
        .collect();
    assert_eq!(got, ["remove", "remove", "keep"], "{done:#?}");
    assert!(item(&done, &made[1]).why.contains("branch keeps"));
    assert!(!made[0].exists() && !made[1].exists() && made[2].exists());
    for name in ["r-ended", "r-done"] {
        let files = git(&f.repo, &["show", "--name-only", "--format=", name]);
        assert_eq!(files, format!("{name}.txt"), "the commit stays on {name}");
    }
}

#[test]
fn a_finished_runs_worktree_with_uncommitted_changes_loses_only_its_build_output() {
    let f = Fixture::new();
    let wt = f.worktree("runs", "r-dirty");
    commit(&wt, "d.txt");
    std::fs::write(wt.join("scratch.txt"), "not committed").unwrap();
    std::fs::create_dir_all(wt.join("target")).unwrap();
    std::fs::write(wt.join("target/x"), "x").unwrap();
    let runs = BTreeMap::from([(wt.clone(), ("r-dirty".to_owned(), RunNow::TaskDone))]);
    let done = f.clean_runs(&Settings::default(), false, false, &runs);
    let it = item(&done, &wt);
    assert_eq!(it.action, "prune", "{it:?}");
    assert!(it.why.contains("uncommitted"), "{it:?}");
    assert!(!wt.join("target").exists());
    assert!(wt.join("scratch.txt").exists() && wt.join("d.txt").exists());

    let again = f.clean_runs(&Settings::default(), false, false, &runs);
    let it = item(&again, &wt);
    assert_eq!(it.action, "keep");
    assert!(it.flagged && it.why.contains("uncommitted"), "{it:?}");
}

#[test]
fn a_run_in_a_set_folder_is_a_runs_worktree() {
    let f = Fixture::new();
    // Outside the default `runs` folder: where `worktrees.folder` put it.
    let wt = f.worktree("elsewhere", "r-moved");
    commit(&wt, "m.txt");
    git(&wt, &["push", "-q", "origin", "r-moved"]);
    age(&wt, 2);
    let runs = BTreeMap::from([(wt.clone(), ("r-moved".to_owned(), RunNow::Ended))]);
    let done = f.clean_runs(&Settings::default(), false, false, &runs);
    let it = item(&done, &wt);
    assert_eq!((it.origin, it.action.as_str()), (Origin::Run, "remove"));
    assert!(!wt.exists());

    // Under the set folder, a worktree no run knows is a run's too.
    let stray = f.worktree("elsewhere", "r-stray");
    let found = list(&f.repo, "p-1");
    let roots = [f.root.join("runs"), f.root.join("elsewhere")];
    let marked = classify(found, &[&roots[0], &roots[1]], &BTreeMap::new());
    let t = marked
        .iter()
        .find(|t| t.found.path == stray)
        .expect("listed");
    assert_eq!(t.origin, Origin::Run);
}
