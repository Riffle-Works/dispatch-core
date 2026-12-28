//! `worktrees.usage` measures worktrees by a path of its own. It says what
//! the cleaner's look and `size` say, and the cleaner's decisions, on real
//! worktrees in every state, stay what they were.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use runner::cleanup::apply::clean;
use runner::cleanup::measure::{Measured, measure};
use runner::cleanup::scan::{list, look, size};
use runner::cleanup::settings::Settings;
use runner::cleanup::targets::classify;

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

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

/// Make a worktree and its git files two days old.
fn age(wt: &Path) {
    let then = SystemTime::now() - Duration::from_hours(48);
    let mut stack = vec![
        wt.to_path_buf(),
        PathBuf::from(git(wt, &["rev-parse", "--absolute-git-dir"])),
    ];
    while let Some(p) = stack.pop() {
        if p.is_dir() {
            stack.extend(std::fs::read_dir(&p).unwrap().flatten().map(|e| e.path()));
        }
        if let Ok(f) = std::fs::File::open(&p) {
            let _ = f.set_modified(then);
        }
    }
}

/// A project with an `origin`, and a worktree in each state, named for it.
fn worktrees(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join(".gitignore"), "target/\n.next/\n*.log\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let remote = root.join("remote.git").to_string_lossy().into_owned();
    git(&repo, &["remote", "add", "origin", &remote]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    for name in [
        "build", "detached", "dirty", "fresh", "locked", "logs", "merged", "pushed", "unmerged",
    ] {
        let wt = root.join("wts").join(name);
        git(
            &repo,
            &["worktree", "add", "-q", "-b", name, &wt.to_string_lossy()],
        );
        write(&wt.join(format!("src/{name}.txt")), 10);
        git(&wt, &["add", "-A"]);
        git(&wt, &["commit", "-q", "-m", name]);
        if !["unmerged", "build", "pushed"].contains(&name) {
            git(&repo, &["merge", "-q", "--no-ff", "-m", "merge", name]);
        }
        match name {
            "pushed" => drop(git(&wt, &["push", "-q", "origin", name])),
            "dirty" => write(&wt.join("scratch.txt"), 7),
            "logs" => write(&wt.join("out.log"), 70),
            "detached" => drop(git(&wt, &["checkout", "-q", "--detach"])),
            "locked" => drop(git(&repo, &["worktree", "lock", &wt.to_string_lossy()])),
            "build" => {
                write(&wt.join("target/debug/big"), 4096);
                write(&wt.join("target/node_modules/in.js"), 11);
                write(&wt.join("web/.next/page.js"), 300);
                // Not ignored, so not build output.
                write(&wt.join("node_modules/keep.js"), 50);
                // A repository of its own inside.
                write(&wt.join("vendor/.git/objects/pack"), 900);
                write(&wt.join("vendor/target/lib"), 33);
            }
            _ => {}
        }
        if name != "fresh" {
            age(&wt);
        }
    }
    git(&repo, &["push", "-q", "origin", "main"]);
    repo
}

#[test]
fn usage_measures_what_the_cleaners_look_and_size_do() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let repo = worktrees(&root);
    let targets = classify(list(&repo, "p-1"), &[], &BTreeMap::new());
    assert_eq!(targets.len(), 9);
    let now = SystemTime::now();
    for t in &targets {
        let looked = look(&t.found, t.origin, None, now);
        let by_look = Measured {
            bytes: size(&t.found.path),
            build_bytes: looked.builds.iter().map(|d| size(d)).sum(),
            idle_ms: looked.facts.idle_ms,
        };
        assert_eq!(measure(&t.found, now), by_look, "{:?}", t.found.path);
        if t.found.path.ends_with("build") {
            assert_eq!(looked.builds.len(), 3, "{:?}", looked.builds);
            assert!(by_look.build_bytes >= 4096 + 11 + 300 + 33);
        } else {
            assert_eq!(by_look.build_bytes, 0);
        }
    }
}

#[test]
fn the_cleaner_decides_every_state_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let repo = worktrees(&root);
    let targets = classify(list(&repo, "p-1"), &[], &BTreeMap::new());
    let settings = Settings {
        projects: true,
        ..Settings::default()
    };
    let done = clean(&targets, &settings, true, true, None);
    let mut got: Vec<(&str, &str, &str, bool)> = done
        .items
        .iter()
        .map(|i| {
            let name = i.path.rsplit(['/', '\\']).next().unwrap();
            (name, i.action.as_str(), i.why.as_str(), i.flagged)
        })
        .collect();
    got.sort_unstable();
    let merged = "its branch is merged";
    let waits = "nothing says it may go yet";
    assert_eq!(
        got,
        [
            ("build", "prune", "idle 48 hours", false),
            ("detached", "remove", merged, false),
            (
                "dirty",
                "keep",
                "its branch is merged, but it has uncommitted changes",
                true
            ),
            ("fresh", "keep", waits, false),
            (
                "locked",
                "keep",
                "it is locked (`git worktree lock`)",
                false
            ),
            ("logs", "remove", merged, false),
            ("merged", "remove", merged, false),
            ("pushed", "keep", waits, false),
            ("unmerged", "keep", waits, false),
        ]
    );
}
