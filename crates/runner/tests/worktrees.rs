//! Step 2: a worktree and branch per run.

use std::path::{Path, PathBuf};
use std::process::Command;

use runner::worktree::{Worktrees, changed_files, check_budget, dir_size};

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

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "first"]);
}

#[test]
fn two_runs_in_one_repo_never_see_each_others_changes() {
    let tmp = tempfile::Builder::new()
        .prefix("rw-")
        .tempdir_in("/tmp")
        .unwrap();
    let project = tmp.path().join("project");
    repo(&project);
    let trees = Worktrees {
        root: tmp.path().join("worktrees"),
        elsewhere: Vec::new(),
    };
    let a = trees.create(&project, "t-1", "r-a", u64::MAX).unwrap();
    let b = trees.create(&project, "t-2", "r-b", u64::MAX).unwrap();
    assert_ne!(a.path, b.path);
    assert_eq!(a.base, "main");

    std::fs::write(Path::new(&a.path).join("a.txt"), "from a\n").unwrap();
    git(Path::new(&a.path), &["add", "-A"]);
    git(Path::new(&a.path), &["commit", "-q", "-m", "a"]);
    std::fs::write(Path::new(&b.path).join("b.txt"), "from b\n").unwrap();

    assert!(
        !Path::new(&b.path).join("a.txt").exists(),
        "b sees a's commit"
    );
    assert!(
        !Path::new(&a.path).join("b.txt").exists(),
        "a sees b's edit"
    );
    assert!(
        !project.join("a.txt").exists(),
        "the checkout sees a's commit"
    );
    assert_eq!(changed_files(&a).unwrap(), vec!["a.txt".to_owned()]);
    assert_eq!(changed_files(&b).unwrap(), Vec::<String>::new());

    Worktrees::remove(&project, &a, false).unwrap();
    assert!(!Path::new(&a.path).exists());
    assert!(
        git(&project, &["branch", "--list", &a.branch]).is_empty(),
        "branch kept"
    );
}

#[test]
fn a_full_budget_refuses_a_new_worktree() {
    let tmp = tempfile::Builder::new()
        .prefix("rw-")
        .tempdir_in("/tmp")
        .unwrap();
    let project = tmp.path().join("project");
    repo(&project);
    let trees = Worktrees {
        root: tmp.path().join("worktrees"),
        elsewhere: Vec::new(),
    };
    trees.create(&project, "t-1", "r-a", u64::MAX).unwrap();
    let (used, truncated) = dir_size(&trees.root);
    assert!(used > 0 && !truncated);
    assert!(check_budget(used, used + 1).is_ok());
    let err = trees.create(&project, "t-2", "r-b", used).unwrap_err();
    assert!(err.message.contains("budget"), "{}", err.message);
}

#[test]
fn worktrees_left_in_an_old_folder_still_count_toward_the_budget() {
    let tmp = tempfile::Builder::new()
        .prefix("rw-")
        .tempdir_in("/tmp")
        .unwrap();
    let project = tmp.path().join("project");
    repo(&project);
    let old = Worktrees {
        root: tmp.path().join("old"),
        elsewhere: Vec::new(),
    };
    let a = old.create(&project, "t-1", "r-a", u64::MAX).unwrap();
    std::fs::write(Path::new(&a.path).join("big"), vec![0u8; 64 * 1024]).unwrap();
    // The folder changed: the new one is empty, the old run is not.
    let moved = Worktrees {
        root: tmp.path().join("new"),
        elsewhere: vec![PathBuf::from(&a.path)],
    };
    let err = moved.create(&project, "t-2", "r-b", 32 * 1024).unwrap_err();
    assert!(err.message.contains("budget"), "{}", err.message);
    let forgot = Worktrees {
        elsewhere: Vec::new(),
        ..moved
    };
    assert!(forgot.create(&project, "t-2", "r-b", 32 * 1024).is_ok());
}
