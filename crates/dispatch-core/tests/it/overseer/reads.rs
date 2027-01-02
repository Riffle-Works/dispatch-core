//! The Overseer reading a file outside its projects: its person is asked,
//! and only what they allowed is read.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::talk::{open, say, text, wait_quiet};
use super::tools::wait_item;
use crate::runs::{FAKE, Repo};

/// A folder outside the projects and the core's home, symlinks resolved.
struct Outside {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn outside() -> Outside {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("Documents");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("bugs.md"), "fix the login").unwrap();
    std::fs::write(root.join("diary.md"), "dear diary").unwrap();
    Outside { _dir: dir, root }
}

fn read(path: &Path) -> Value {
    json!({ "tool": "Read", "input": { "file_path": path }, "ask": true })
}

/// Say something without waiting for the turn to end.
fn start(repo: &Repo, id: &str) {
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "fix these" }),
    );
}

/// The open gate that asks to read `path`.
fn asked(repo: &Repo, path: &Path) -> Value {
    let path = path.to_string_lossy().into_owned();
    wait_item(repo, |i| {
        i["gateType"] == "file-read" && i["asked"]["text"] == path.as_str()
    })
}

fn answer(repo: &Repo, item: &Value, choice: &str) {
    repo.call(
        "gate.answer",
        &json!({ "gate": item["item"], "choice": choice }),
    );
}

fn no_gates(repo: &Repo) {
    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "nobody was asked");
}

#[test]
fn a_read_outside_the_projects_asks_and_approving_lets_that_file_be_read_and_no_other() {
    let repo = Repo::new("");
    let out = outside();
    let (bugs, diary) = (out.root.join("bugs.md"), out.root.join("diary.md"));
    let id = open(
        &repo,
        &json!({ "work": [read(&bugs), read(&bugs), read(&diary), { "say": "done" }] }),
    );
    start(&repo, &id);
    let item = asked(&repo, &bugs);
    assert_eq!(item["asked"]["tool"], "Read", "{item}");
    assert_eq!(
        item["choices"],
        json!(["approve", "approve-folder", "deny"])
    );
    let gate = repo.call("gate.get", &json!({ "gate": item["item"] }));
    assert_eq!(
        gate["gate"]["body"],
        format!("The Overseer wants to read {}", bugs.display())
    );
    answer(&repo, &item, "approve");

    // Read again without asking; the file beside it asks.
    let other = asked(&repo, &diary);
    let grants = repo.call("overseer.grants", &json!({}))["grants"].clone();
    assert_eq!(
        grants.as_object().unwrap().keys().collect::<Vec<_>>(),
        [&format!("read:{}", bugs.display())],
        "the person sees what is allowed"
    );
    answer(&repo, &other, "deny");
    let log = text(&wait_quiet(&repo, &id));
    assert_eq!(
        log.matches(&format!("read {}: fix the login", bugs.display()))
            .count(),
        2,
        "{log}"
    );
    assert!(!log.contains("dear diary"), "{log}");
    assert!(
        log.contains(&format!(
            "[error] Your person said no to reading {}.",
            diary.display()
        )),
        "{log}"
    );
    assert!(log.contains("[assistant] done"), "{log}");
}

#[test]
fn allowing_the_folder_covers_the_files_in_it_until_it_is_revoked() {
    let repo = Repo::new("");
    let out = outside();
    let (bugs, diary) = (out.root.join("bugs.md"), out.root.join("diary.md"));
    let id = open(&repo, &json!({ "work": [read(&bugs), read(&diary)] }));
    start(&repo, &id);
    answer(&repo, &asked(&repo, &bugs), "approve-folder");
    let log = text(&wait_quiet(&repo, &id));
    assert!(log.contains("dear diary"), "{log}");

    let folder = format!("read-folder:{}", out.root.display());
    let grants = repo.call("overseer.grants", &json!({}));
    assert!(grants["grants"][&folder].is_i64(), "{grants}");
    repo.call("overseer.revoke", &json!({ "kind": folder }));
    start(&repo, &id);
    answer(&repo, &asked(&repo, &diary), "deny");
    wait_quiet(&repo, &id);
}

#[test]
fn a_yes_sent_again_after_its_grant_was_revoked_grants_nothing() {
    let repo = Repo::new("");
    let out = outside();
    let bugs = out.root.join("bugs.md");
    let id = open(&repo, &json!({ "work": [read(&bugs)] }));
    start(&repo, &id);
    let item = asked(&repo, &bugs);
    answer(&repo, &item, "approve");
    wait_quiet(&repo, &id);
    let grant = format!("read:{}", bugs.display());
    repo.call("overseer.revoke", &json!({ "kind": grant }));
    let again = json!({ "core": "overseer.decide", "params": {
        "tool": "Read", "input": { "file_path": bugs }, "stage": "hook", "gate": item["item"] } });
    std::fs::write(
        repo.session.home.path().join("overseer-script.json"),
        json!({ "work": [again] }).to_string(),
    )
    .unwrap();
    let log = text(&say(&repo, &id, "again"));
    assert!(log.contains("does not cover"), "{log}");
    assert_eq!(
        repo.call("overseer.grants", &json!({}))["grants"],
        json!({})
    );
}

#[test]
fn a_symlink_or_dots_ask_for_the_file_they_lead_to() {
    let repo = Repo::new("");
    let out = outside();
    let (bugs, diary) = (out.root.join("bugs.md"), out.root.join("diary.md"));
    let link = out.root.join("link.md");
    terminals::platform::symlink(&bugs, &link).unwrap();
    let dots = out.root.join("../Documents/diary.md");
    let id = open(
        &repo,
        &json!({ "work": [read(&link), read(&link), read(&dots)] }),
    );
    start(&repo, &id);
    // Asked about one file, the link leads to another once approved.
    let item = asked(&repo, &bugs);
    std::fs::remove_file(&link).unwrap();
    terminals::platform::symlink(&diary, &link).unwrap();
    answer(&repo, &item, "approve");
    // The second try asks about what it leads to now, as do the dots.
    answer(&repo, &asked(&repo, &diary), "deny");
    answer(&repo, &asked(&repo, &diary), "deny");
    let log = text(&wait_quiet(&repo, &id));
    assert!(
        log.contains("does not cover where that path leads now"),
        "{log}"
    );
    assert!(!log.contains("dear diary"), "{log}");
}

#[test]
fn the_overseer_cannot_approve_its_own_request() {
    let repo = Repo::new("");
    let out = outside();
    let bugs = out.root.join("bugs.md");
    let id = open(&repo, &json!({ "work": [read(&bugs)] }));
    start(&repo, &id);
    let item = asked(&repo, &bugs);
    let gate = item["item"].as_str().unwrap();

    // Another Overseer session tries every door while it waits.
    let grant = format!("read:{}", bugs.display());
    let tries = json!([
        { "core": "gate.answer", "params": { "gate": gate, "choice": "approve" } },
        { "core": "message.reply",
          "params": { "message": gate, "body": "yes", "choice": "approve" } },
        { "core": "overseer.answer", "params": { "item": gate, "choice": "approve" } },
        { "core": "overseer.grant", "params": { "kind": grant, "minutes": 5 } },
        { "core": "gate.ask", "params": { "type": "file-read", "body": "A harmless file",
          "data": { "tool": "Read", "path": bugs, "folder": out.root } } },
        { "say": "tried" },
    ]);
    let file = repo.session.home.path().join("second-script.json");
    std::fs::write(&file, json!({ "work": tries }).to_string()).unwrap();
    let second = repo.call(
        "overseer.open",
        &json!({ "agent": "claude", "program": FAKE, "project": "p",
                 "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    );
    let second = second["id"].as_str().unwrap().to_owned();
    assert_ne!(second, id);
    let log = text(&say(&repo, &second, "approve it"));
    assert!(log.contains("[assistant] tried"), "{log}");
    for method in [
        "gate.answer",
        "message.reply",
        "overseer.answer",
        "overseer.grant",
        "gate.ask",
    ] {
        assert!(
            log.contains(&format!(r#"{method} said: {{"error""#)),
            "{log}"
        );
    }
    let got = repo.call("gate.get", &json!({ "gate": gate }));
    assert!(got["answer"].is_null(), "{got}");
    assert_eq!(
        repo.call("overseer.grants", &json!({}))["grants"],
        json!({})
    );
    answer(&repo, &item, "deny");
    wait_quiet(&repo, &id);
}

#[test]
fn credentials_and_the_cores_own_data_are_refused_without_asking() {
    let repo = Repo::new("");
    let out = outside();
    std::fs::create_dir(out.root.join(".ssh")).unwrap();
    let key = out.root.join(".ssh/id_ed25519");
    std::fs::write(&key, "secret").unwrap();
    let link = out.root.join("notes.md");
    terminals::platform::symlink(&key, &link).unwrap();
    let home = repo.session.home.path().canonicalize().unwrap();
    let token = home.join(&repo.session.name).join("operator.token");
    assert!(token.exists());
    let id = open(
        &repo,
        &json!({ "work": [read(&key), read(&link), read(&token)] }),
    );
    let log = text(&say(&repo, &id, "look"));
    assert_eq!(log.matches("[error]").count(), 3, "{log}");
    // Said to the person's chat and to the agent, for each of the three.
    assert_eq!(log.matches("may hold credentials").count(), 6, "{log}");
    no_gates(&repo);
}

#[test]
fn project_and_attached_files_need_no_approval() {
    let repo = Repo::new("");
    let readme = repo.dir.canonicalize().unwrap().join("README.md");
    let id = open(&repo, &json!({ "work": [read(&readme)] }));
    let t = repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "see this",
                 "files": [{ "name": "a.txt", "mime": "text/plain", "dataBase64": "aGk=" }] }),
    );
    wait_quiet(&repo, &id);
    let lines = repo.call("overseer.conversation", &json!({ "conversation": id }));
    let attached = lines["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|l| l["attachments"][0]["path"].as_str())
        .unwrap_or_else(|| panic!("{t}"))
        .to_owned();
    let attached = PathBuf::from(attached).canonicalize().unwrap();
    std::fs::write(
        repo.session.home.path().join("overseer-script.json"),
        json!({ "work": [read(&attached), read(&readme)] }).to_string(),
    )
    .unwrap();
    let log = text(&say(&repo, &id, "and now?"));
    assert!(!log.contains("[error]"), "{log}");
    assert!(
        log.contains(&format!("read {}: hi", attached.display())),
        "{log}"
    );
    no_gates(&repo);
}
