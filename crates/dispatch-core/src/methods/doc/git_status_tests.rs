//! Telling changed files from committed ones without running anything the
//! repo's config names: no clean filter, no fsmonitor command.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{differing, not_committed, parse_tree};
use crate::methods::doc::source::{Folder, Stored};

/// `git` as anyone would run it, with the repo's own config.
fn plain(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repo with `docs/a.md` and `docs/b.md` committed.
fn repo() -> (tempfile::TempDir, Folder) {
    let dir = tempfile::tempdir().unwrap();
    let top = crate::platform::canonical(dir.path()).unwrap();
    std::fs::create_dir(top.join("docs")).unwrap();
    std::fs::write(top.join("docs/a.md"), "# A\n").unwrap();
    std::fs::write(top.join("docs/b.md"), "# B\n").unwrap();
    plain(&top, &["init", "-q"]);
    plain(&top, &["add", "docs"]);
    plain(&top, &["commit", "-qm", "docs"]);
    let folder = Folder {
        stored: Stored {
            repo_project: "p".into(),
            folder: "docs".into(),
        },
        root: top.join("docs"),
        repo: top,
    };
    (dir, folder)
}

fn marker_hook(folder: &Folder, name: &str) -> PathBuf {
    let marker = folder.repo.join(name);
    let hook = folder.repo.join(format!("{name}.sh"));
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch '{}'\ncat\n",
            marker.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    crate::platform::make_executable(&hook).unwrap();
    marker
}

#[test]
fn ids_that_differ_or_are_missing_are_not_committed() {
    let tree = [
        "100644 blob aaa\tdocs/a.md",
        "100644 blob bbb\tdocs/sub/b.md",
        "040000 tree ccc\tdocs/sub",
        "100644 blob ddd\tother/x.md",
        "",
    ]
    .join("\0");
    let head = parse_tree(&tree, "docs");
    assert_eq!(
        head,
        BTreeMap::from([
            ("a.md".to_owned(), "aaa".to_owned()),
            ("sub/b.md".to_owned(), "bbb".to_owned()),
        ])
    );
    let disk = BTreeMap::from([
        ("a.md".to_owned(), "aaa".to_owned()),
        ("sub/b.md".to_owned(), "zzz".to_owned()),
        ("new.md".to_owned(), "nnn".to_owned()),
    ]);
    let got = differing(&head, &disk, &["a.md", "sub/b.md", "new.md", "never.md"]);
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["new.md", "sub/b.md"]);
}

#[test]
fn a_configured_clean_filter_does_not_run() {
    let (_dir, folder) = repo();
    let marker = marker_hook(&folder, "clean-ran");
    plain(
        &folder.repo,
        &[
            "config",
            "filter.mark.clean",
            &folder
                .repo
                .join("clean-ran.sh")
                .display()
                .to_string()
                .replace('\\', "/"),
        ],
    );
    std::fs::write(
        folder.repo.join(".git/info/attributes"),
        "*.md filter=mark\n",
    )
    .unwrap();
    std::fs::write(folder.root.join("a.md"), "# A, changed\n").unwrap();
    std::fs::write(folder.root.join("c.md"), "# C\n").unwrap();

    // As configured, git runs the repo's filter when it hashes a file...
    // (Not `git status`: it hashes only the files its timestamps leave in
    // doubt, so whether it runs the filter depends on the clock.)
    plain(&folder.repo, &["hash-object", "docs/a.md"]);
    assert!(marker.exists(), "the control run should run the filter");
    std::fs::remove_file(&marker).unwrap();

    // ...but not when the core asks what is committed.
    let got = not_committed(&folder, &["a.md", "b.md", "c.md"]).unwrap();
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["a.md", "c.md"]);
    assert!(!marker.exists(), "the repo's clean filter ran");
}

#[test]
fn a_configured_fsmonitor_command_does_not_run() {
    let (_dir, folder) = repo();
    let marker = marker_hook(&folder, "fsmonitor-ran");
    plain(
        &folder.repo,
        &[
            "config",
            "core.fsmonitor",
            &folder
                .repo
                .join("fsmonitor-ran.sh")
                .display()
                .to_string()
                .replace('\\', "/"),
        ],
    );
    std::fs::write(folder.root.join("a.md"), "# A, changed\n").unwrap();

    plain(&folder.repo, &["status", "--porcelain"]);
    assert!(marker.exists(), "the control run should run the fsmonitor");
    std::fs::remove_file(&marker).unwrap();

    let got = not_committed(&folder, &["a.md", "b.md"]).unwrap();
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["a.md"]);
    assert!(!marker.exists(), "the repo's fsmonitor command ran");
}

#[test]
fn a_repo_with_no_commit_has_nothing_committed() {
    let dir = tempfile::tempdir().unwrap();
    let top = crate::platform::canonical(dir.path()).unwrap();
    std::fs::create_dir(top.join("docs")).unwrap();
    std::fs::write(top.join("docs/a.md"), "# A\n").unwrap();
    plain(&top, &["init", "-q"]);
    let folder = Folder {
        stored: Stored {
            repo_project: "p".into(),
            folder: "docs".into(),
        },
        root: top.join("docs"),
        repo: top,
    };
    let got = not_committed(&folder, &["a.md"]).unwrap();
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["a.md"]);
}
