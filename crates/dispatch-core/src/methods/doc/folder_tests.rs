//! Team docs kept in a folder of a repo, through the API, in process: they
//! round-trip through the files, edits made outside are picked up, agents'
//! writes are reviewed as before, paths cannot lead out, and the core's docs
//! can be brought in.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::methods::query::tests::Core;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// The folder of the project `name`, made a git repo.
fn repo(core: &Core, name: &str) -> PathBuf {
    let list = core.call("project.list", json!({}));
    let path = list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap()["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = PathBuf::from(path);
    if !path.join(".git").exists() {
        git(&path, &["init", "-q"]);
    }
    path
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn list(core: &Core) -> Vec<Value> {
    core.call("doc.list", json!({ "project": "demo", "scope": "team" }))["docs"]
        .as_array()
        .unwrap()
        .clone()
}

fn by_slug<'a>(docs: &'a [Value], slug: &str) -> &'a Value {
    docs.iter()
        .find(|d| d["slug"] == slug)
        .unwrap_or_else(|| panic!("no `{slug}` in {docs:?}"))
}

/// A demo project whose docs live in `docs/` of its repo, holding a guide
/// and one page of it.
fn with_folder() -> (Core, PathBuf) {
    let core = Core::new();
    let repo = repo(&core, "demo");
    write(&repo.join("docs/guide.md"), "# Guide\n\nHello.\n");
    write(&repo.join("docs/guide/setup.md"), "Install it.\n");
    let set = core.call(
        "doc.source.set",
        json!({ "project": "demo", "folder": "docs" }),
    );
    assert_eq!(set["kind"], "folder");
    assert_eq!(set["docs"], 2);
    (core, repo)
}

#[test]
fn docs_round_trip_through_a_folder_of_the_repo() {
    let (core, repo) = with_folder();
    let docs = list(&core);
    let guide = by_slug(&docs, "guide");
    let setup = by_slug(&docs, "guide-setup");
    assert_eq!(guide["title"], "Guide");
    assert_eq!(setup["title"], "Setup", "no heading: the file's name");
    assert_eq!(setup["parent"], guide["id"]);
    assert_eq!(guide["file"]["path"], "guide.md");
    assert_eq!(guide["file"]["uncommitted"], true, "untracked in git");

    let got = core.call("doc.get", json!({ "project": "demo", "doc": "guide" }));
    assert_eq!(got["text"], "# Guide\n\nHello.\n");

    // A new page goes into its parent's folder, as a file.
    let made = core.call(
        "doc.create",
        json!({ "project": "demo", "title": "Deploy", "body": "Ship it.\n", "parent": "guide" }),
    );
    assert_eq!(made["doc"]["file"]["path"], "guide/deploy.md");
    assert_eq!(
        std::fs::read_to_string(repo.join("docs/guide/deploy.md")).unwrap(),
        "Ship it.\n"
    );

    // A save writes the file; a new title becomes its first heading.
    let rev = got["rev"].as_u64().unwrap();
    core.call(
        "doc.save",
        json!({ "project": "demo", "doc": "guide", "body": "# Guide\n\nHello again.\n",
                "base": rev, "title": "Handbook" }),
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("docs/guide.md")).unwrap(),
        "# Handbook\n\nHello again.\n"
    );
    let docs = list(&core);
    assert_eq!(by_slug(&docs, "guide")["title"], "Handbook");
    assert_eq!(docs.len(), 3, "the save made no second doc: {docs:?}");

    // Nothing was committed; once a person commits, the files read clean.
    git(&repo, &["add", "docs"]);
    git(&repo, &["commit", "-qm", "docs"]);
    let docs = list(&core);
    assert!(
        docs.iter().all(|d| d["file"]["uncommitted"] == false),
        "{docs:?}"
    );
}

#[test]
fn edits_made_outside_dispatch_are_picked_up() {
    let (core, repo) = with_folder();
    write(
        &repo.join("docs/guide.md"),
        "# Guide\n\nRewritten by hand.\n",
    );
    write(&repo.join("docs/faq.md"), "# FAQ\n");
    std::fs::remove_file(repo.join("docs/guide/setup.md")).unwrap();

    let docs = list(&core);
    let slugs: Vec<&str> = docs.iter().map(|d| d["slug"].as_str().unwrap()).collect();
    assert_eq!(slugs.len(), 2, "{slugs:?}");
    assert!(
        slugs.contains(&"faq") && slugs.contains(&"guide"),
        "{slugs:?}"
    );
    let got = core.call("doc.get", json!({ "project": "demo", "doc": "guide" }));
    assert_eq!(got["text"], "# Guide\n\nRewritten by hand.\n");
    let last = got["revisions"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["cause"], "sync");
    assert_eq!(last["author"], "repo");
    assert_eq!(last["summary"], "Changed outside Dispatch");
    assert_eq!(
        last["unreviewed"], true,
        "nobody reviewed an edit found on disk"
    );
    assert_eq!(got["doc"]["unreviewed"], true);
    let faq = core.call("doc.get", json!({ "project": "demo", "doc": "faq" }));
    assert_eq!(
        faq["doc"]["unreviewed"], true,
        "a new file is unreviewed too"
    );

    // A person's Mark reviewed clears it, as for any doc.
    core.call("doc.review", json!({ "project": "demo", "doc": "guide" }));
    let got = core.call("doc.get", json!({ "project": "demo", "doc": "guide" }));
    assert_eq!(got["doc"]["unreviewed"], false);
}

#[test]
fn only_the_read_after_choosing_the_folder_is_taken_as_it_is() {
    let (core, repo) = with_folder();
    let docs = list(&core);
    assert!(
        docs.iter().all(|d| d["unreviewed"] == false),
        "the folder the person chose: {docs:?}"
    );
    // Emptied, the mirror holds nothing; what comes next was not chosen.
    std::fs::remove_file(repo.join("docs/guide.md")).unwrap();
    std::fs::remove_dir_all(repo.join("docs/guide")).unwrap();
    assert_eq!(list(&core), Vec::<Value>::new());
    write(&repo.join("docs/later.md"), "# Later\n");
    assert_eq!(by_slug(&list(&core), "later")["unreviewed"], true);
}

#[test]
fn agents_writes_follow_the_review_rules() {
    let (core, repo) = with_folder();
    // A draft: an agent's save lands in the file, marked unreviewed.
    let base = core.call("doc.get", json!({ "project": "demo", "doc": "guide" }))["rev"].clone();
    let saved = core.call(
        "doc.save",
        json!({ "project": "demo", "doc": "guide", "body": "# Guide\n\nBy an agent.\n",
                "base": base, "author": "run:r-1" }),
    );
    assert_eq!(saved["outcome"], "saved");
    assert_eq!(saved["doc"]["unreviewed"], true);
    assert!(
        std::fs::read_to_string(repo.join("docs/guide.md"))
            .unwrap()
            .contains("By an agent.")
    );

    // Accepted: an agent's save is a proposal, and the file waits for a person.
    core.call("doc.review", json!({ "project": "demo", "doc": "guide" }));
    core.call(
        "doc.status",
        json!({ "project": "demo", "doc": "guide", "status": "accepted" }),
    );
    let base = core.call("doc.get", json!({ "project": "demo", "doc": "guide" }))["rev"].clone();
    let proposed = core.call(
        "doc.save",
        json!({ "project": "demo", "doc": "guide", "body": "# Guide\n\nProposed.\n",
                "base": base, "author": "run:r-1" }),
    );
    assert_eq!(proposed["outcome"], "proposed");
    let file = || std::fs::read_to_string(repo.join("docs/guide.md")).unwrap();
    assert!(file().contains("By an agent."), "{}", file());
    core.call(
        "doc.decide",
        json!({ "project": "demo", "doc": "guide", "proposal": proposed["proposal"],
                "approve": true }),
    );
    assert!(file().contains("Proposed."), "{}", file());
}

#[test]
fn moving_renaming_and_deleting_are_done_in_the_repo() {
    let (core, _repo) = with_folder();
    for (method, extra) in [
        ("doc.rename", json!({ "slug": "manual" })),
        ("doc.move", json!({ "parent": null })),
        ("doc.delete", json!({})),
    ] {
        let mut p = json!({ "project": "demo", "doc": "guide-setup" });
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        let err = core.try_call(method, p).unwrap_err();
        assert!(
            err.message.contains("in the repo"),
            "{method}: {}",
            err.message
        );
    }
}

#[test]
fn a_folder_cannot_lead_out_of_the_repo() {
    let core = Core::new();
    let repo = repo(&core, "demo");
    let outside = tempfile::tempdir().unwrap();
    write(&outside.path().join("secret.md"), "# Secret\n");
    for folder in ["../escape", "/etc", "docs/../.."] {
        let err = core
            .try_call(
                "doc.source.set",
                json!({ "project": "demo", "folder": folder }),
            )
            .unwrap_err();
        assert!(
            err.message.contains("cannot hold docs"),
            "{folder}: {}",
            err.message
        );
    }
    crate::platform::symlink(outside.path(), repo.join("linked")).unwrap();
    let err = core
        .try_call(
            "doc.source.set",
            json!({ "project": "demo", "folder": "linked" }),
        )
        .unwrap_err();
    assert!(err.message.contains("outside the repo"), "{}", err.message);
    assert_eq!(
        core.call("doc.source.get", json!({ "project": "demo" }))["kind"],
        "core"
    );
}

#[test]
fn symlinks_in_the_folder_are_neither_read_nor_written_through() {
    let (core, repo) = with_folder();
    let outside = tempfile::tempdir().unwrap();
    write(&outside.path().join("secret.md"), "# Secret\n");
    crate::platform::symlink(
        outside.path().join("secret.md"),
        repo.join("docs/secret.md"),
    )
    .unwrap();
    crate::platform::symlink(outside.path(), repo.join("docs/elsewhere")).unwrap();

    let got = core.call("doc.source.get", json!({ "project": "demo" }));
    let skipped: Vec<&str> = got["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["path"].as_str().unwrap())
        .collect();
    assert_eq!(skipped, ["elsewhere", "secret.md"]);
    assert_eq!(list(&core).len(), 2, "neither link became a doc");

    let root = crate::platform::canonical(&repo.join("docs")).unwrap();
    let err = super::folder::write_file(&root, "elsewhere/x.md", "x").unwrap_err();
    assert!(
        err.message.contains("not a folder Dispatch writes into"),
        "{}",
        err.message
    );
    for bad in ["../x.md", "a/../../x.md", ".git/x.md", "x.txt"] {
        assert!(super::folder::write_file(&root, bad, "x").is_err(), "{bad}");
    }
    assert!(!outside.path().join("x.md").exists());

    // Past the friendly check, the write itself refuses the link: each
    // folder is opened from the one above without following it.
    std::fs::create_dir(root.join("real")).unwrap();
    crate::platform::symlink(outside.path(), root.join("real/linked")).unwrap();
    for dirs in [&["elsewhere"][..], &["real", "linked"][..]] {
        let wrote = crate::platform::write_beneath(&root, dirs, "x.md", b"x");
        assert!(wrote.is_err(), "{dirs:?} was written through");
    }
    assert!(
        !outside.path().join("x.md").exists(),
        "a write left the folder"
    );
    crate::platform::write_beneath(&root, &["real", "deeper"], "y.md", b"y").unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("real/deeper/y.md")).unwrap(),
        "y"
    );
}

#[test]
fn the_folder_may_be_in_another_projects_repo() {
    let mut core = Core::new();
    core.project("handbook");
    let other = repo(&core, "handbook");
    write(&other.join("pages/intro.md"), "# Intro\n");
    let set = core.call(
        "doc.source.set",
        json!({ "project": "demo", "folder": "pages", "from": "handbook" }),
    );
    assert_eq!(set["docs"], 1);
    assert_eq!(by_slug(&list(&core), "intro")["title"], "Intro");
}

#[test]
fn the_cores_docs_can_be_brought_into_the_folder() {
    let core = Core::new();
    let repo = repo(&core, "demo");
    core.call(
        "doc.create",
        json!({ "project": "demo", "title": "Plan", "body": "Steps.\n" }),
    );
    core.call(
        "doc.create",
        json!({ "project": "demo", "title": "Risks", "body": "# Risks\n", "parent": "plan" }),
    );
    core.call(
        "doc.status",
        json!({ "project": "demo", "doc": "plan", "status": "accepted" }),
    );
    write(&repo.join("docs/.keep"), "");
    core.call(
        "doc.source.set",
        json!({ "project": "demo", "folder": "docs" }),
    );
    let got = core.call("doc.source.import", json!({ "project": "demo" }));
    assert_eq!(got["written"].as_array().unwrap().len(), 2, "{got}");
    assert_eq!(
        std::fs::read_to_string(repo.join("docs/plan/risks.md")).unwrap(),
        "# Risks\n"
    );
    let docs = list(&core);
    assert_eq!(by_slug(&docs, "plan")["status"], "accepted");
    assert_eq!(
        by_slug(&docs, "plan-risks")["parent"],
        by_slug(&docs, "plan")["id"]
    );

    // Again: every file is there, so nothing is written.
    let again = core.call("doc.source.import", json!({ "project": "demo" }));
    assert_eq!(again["written"].as_array().unwrap().len(), 0);
    assert_eq!(again["skipped"].as_array().unwrap().len(), 2);
}
