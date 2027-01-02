//! What the runner commits for an agent that left work uncommitted, and
//! what it never does.

use std::path::{Path, PathBuf};
use std::process::Command;

use runner::leftovers::{Held, Leftovers, MAX_BINARY, commit, said};
use runner::worktree::{Worktree, Worktrees, uncommitted};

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

/// A project and one run's worktree of it.
struct Lab {
    tmp: tempfile::TempDir,
    wt: Worktree,
}

impl Lab {
    fn new() -> Lab {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        std::fs::write(project.join("README.md"), "hello\n").unwrap();
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-q", "-m", "first"]);
        let trees = Worktrees {
            root: tmp.path().join("worktrees"),
            elsewhere: Vec::new(),
        };
        let wt = trees.create(&project, "t-1", "r-a", u64::MAX).unwrap();
        Lab { tmp, wt }
    }

    fn dir(&self) -> &Path {
        Path::new(&self.wt.path)
    }

    fn exclude_file(&self) -> PathBuf {
        self.tmp.path().join("project/.git/info/exclude")
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        let file = self.dir().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }

    /// Commit what is left; the files the run's commits then changed.
    fn commit(&self) -> (Leftovers, Vec<String>) {
        let left = commit(&self.wt, "r-a").unwrap();
        let files = git(
            self.dir(),
            &["diff", "--name-only", &self.wt.base_sha, "HEAD"],
        );
        (left, files.lines().map(str::to_owned).collect())
    }
}

fn big_binary() -> Vec<u8> {
    vec![0; usize::try_from(MAX_BINARY).unwrap() + 1]
}

fn held(path: &str) -> Held {
    Held {
        path: path.to_owned(),
        bytes: MAX_BINARY + 1,
    }
}

#[test]
fn what_an_agent_left_is_committed() {
    let lab = Lab::new();
    lab.write("src/new file é.txt", b"new\n");
    std::fs::remove_file(lab.dir().join("README.md")).unwrap();
    let (left, files) = lab.commit();
    assert!(left.committed && left.held.is_empty(), "{left:?}");
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(uncommitted(&lab.wt).unwrap(), Vec::<String>::new());
    assert_eq!(lab.commit().0, Leftovers::default(), "nothing is left");
}

#[test]
fn a_new_worktree_keeps_scratch_out_of_git() {
    let lab = Lab::new();
    lab.write(".dispatch-scratch/target/a.o", b"x");
    lab.write("apps/web/.dispatch-scratch/b.o", b"x");
    assert_eq!(uncommitted(&lab.wt).unwrap(), Vec::<String>::new());
    let text = std::fs::read_to_string(lab.exclude_file()).unwrap();
    assert!(text.lines().any(|l| l == ".dispatch-scratch/"), "{text}");
}

#[test]
fn what_a_person_excluded_stays_excluded() {
    let lab = Lab::new();
    let file = lab.exclude_file();
    std::fs::write(&file, b"caf\xe9\nmine").unwrap();
    let project = lab.tmp.path().join("project");
    for _ in 0..2 {
        runner::git::exclude(&project, ".dispatch-scratch/").unwrap();
    }
    let now = std::fs::read(&file).unwrap();
    assert_eq!(now, b"caf\xe9\nmine\n.dispatch-scratch/\n");
}

#[test]
fn scratch_is_never_committed_even_where_git_does_not_exclude_it() {
    let lab = Lab::new();
    std::fs::write(lab.exclude_file(), "").unwrap();
    lab.write(".dispatch-scratch/target/a.o", b"x");
    lab.write("apps/web/.dispatch-scratch/b.o", b"x");
    lab.write("src/a.txt", b"a\n");
    let (left, files) = lab.commit();
    assert!(left.committed, "{left:?}");
    assert_eq!(files, ["src/a.txt"]);
}

#[test]
fn scratch_an_agent_staged_is_not_committed() {
    let lab = Lab::new();
    lab.write(".dispatch-scratch/a.o", b"x");
    git(lab.dir(), &["add", "-f", ".dispatch-scratch/a.o"]);
    let (left, files) = lab.commit();
    assert!(!left.committed, "{left:?}");
    assert_eq!(files, Vec::<String>::new());
    assert!(lab.dir().join(".dispatch-scratch/a.o").exists());
}

#[test]
fn a_large_binary_is_left_and_named_and_the_rest_committed() {
    let lab = Lab::new();
    lab.write("out/[app] é.bin", &big_binary());
    lab.write("staged.bin", &big_binary());
    git(lab.dir(), &["add", "staged.bin"]);
    lab.write("icon.png", &[0; 64]);
    lab.write("big.txt", &vec![b'a'; big_binary().len()]);
    let (left, files) = lab.commit();
    assert!(left.committed);
    assert_eq!(left.held, [held("out/[app] é.bin"), held("staged.bin")]);
    assert_eq!(files, ["big.txt", "icon.png"]);
    assert!(lab.dir().join("staged.bin").exists());
}

#[test]
fn a_large_binary_staged_though_ignored_is_left() {
    let lab = Lab::new();
    lab.write(".gitignore", b"*.bin\n");
    lab.write("a.bin", &big_binary());
    git(lab.dir(), &["add", "-f", "a.bin"]);
    let (left, files) = lab.commit();
    assert_eq!(left.held, [held("a.bin")]);
    assert_eq!(files, [".gitignore"]);
}

#[test]
fn a_large_binary_alone_makes_no_commit() {
    let lab = Lab::new();
    lab.write("a.bin", &big_binary());
    let (left, files) = lab.commit();
    assert!(!left.committed);
    assert_eq!(left.held, [held("a.bin")]);
    assert_eq!(files, Vec::<String>::new());
}

/// The base's own binaries come with a merge of it: holding one back would
/// undo it.
#[test]
fn a_large_binary_a_merge_brings_is_kept_in_it() {
    let lab = Lab::new();
    let project = lab.tmp.path().join("project");
    std::fs::write(project.join("base.bin"), big_binary()).unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "asset"]);
    lab.write("src/a.txt", b"a\n");
    git(lab.dir(), &["add", "-A"]);
    git(lab.dir(), &["commit", "-q", "-m", "a"]);
    git(lab.dir(), &["merge", "-q", "--no-commit", "main"]);
    let (left, files) = lab.commit();
    assert!(left.committed && left.held.is_empty(), "{left:?}");
    assert_eq!(files, ["base.bin", "src/a.txt"]);
}

#[test]
fn what_was_left_is_said_in_one_line() {
    assert_eq!(said(&[]), None);
    assert_eq!(
        said(&[held("a.bin")]).unwrap(),
        "left uncommitted, binaries over 1 MiB: a.bin (1.0 MiB)"
    );
    let many: Vec<Held> = (0..7).map(|n| held(&format!("{n}.bin"))).collect();
    let text = said(&many).unwrap();
    assert!(text.ends_with("4.bin (1.0 MiB) and 2 more"), "{text}");
}
