//! Phase 10, sync: the line names the one core that syncs a project.

use std::path::Path;

use serde_json::Value;

use crate::common::Session;

fn run(session: &Session, folder: &Path, args: &[&str]) -> (bool, Value) {
    let mut args = args.to_vec();
    args.push("--json");
    let out = session
        .command()
        .current_dir(folder)
        .args(&args)
        .output()
        .unwrap();
    let text = if out.status.success() {
        out.stdout
    } else {
        out.stderr
    };
    (
        out.status.success(),
        serde_json::from_slice(&text).unwrap_or(Value::Null),
    )
}

#[test]
fn a_core_takes_the_sync_role_and_another_must_name_it_to_take_over() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let f = folder.path();
    session.run_json(&["project", "add", f.to_str().unwrap()]);
    let (_, before) = run(&session, f, &["sync", "role"]);
    assert_eq!(before["syncer"], Value::Null);
    let (ok, taken) = run(&session, f, &["sync", "take"]);
    assert!(ok);
    assert_eq!(taken["mine"], true);
    let me = taken["thisCore"].as_str().unwrap().to_owned();
    let (ok, _) = run(&session, f, &["sync", "take", "--from", "core-elsewhere"]);
    assert!(!ok, "naming the wrong holder is refused");
    let (ok, released) = run(&session, f, &["sync", "release"]);
    assert!(ok);
    assert_eq!(released["syncer"], Value::Null);
    assert_eq!(released["thisCore"], me.as_str());
}

#[test]
fn a_connection_keeps_its_token_and_only_the_syncer_may_sync() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let f = folder.path();
    session.run_json(&["project", "add", f.to_str().unwrap()]);
    let (ok, made) = run(
        &session,
        f,
        &[
            "integrate",
            "connect",
            "--provider",
            "github",
            "--token",
            "ghp_secret",
            "--repo",
            "acme/app",
        ],
    );
    assert!(ok, "{made}");
    assert!(
        made["notice"]
            .as_str()
            .unwrap()
            .contains("readable by GitHub")
    );
    let (_, status) = run(&session, f, &["integrate", "status"]);
    assert_eq!(status["connections"][0]["settings"]["repo"], "acme/app");
    assert!(
        !status.to_string().contains("ghp_secret"),
        "the token is never shown"
    );
    let (ok, refused) = run(&session, f, &["integrate", "sync", "--provider", "github"]);
    assert!(!ok, "a core that does not hold the sync role may not sync");
    assert!(
        refused.to_string().contains("no core syncs this project"),
        "{refused}"
    );
    let (ok, _) = run(
        &session,
        f,
        &[
            "integrate",
            "connect",
            "--provider",
            "github",
            "--token",
            "t",
            "--repo",
            "nope",
        ],
    );
    assert!(!ok);
    let (ok, _) = run(
        &session,
        f,
        &["integrate", "disconnect", "--provider", "github"],
    );
    assert!(ok);
}

/// A project folder whose `origin` is `origin`, and a stand-in for `gh`
/// running `gh`, first on the login shell's PATH.
fn with_gh(gh: &str, origin: &str) -> (Session, tempfile::TempDir) {
    let mut session = Session::new();
    let home = session.home.path().join("me");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("gh"), format!("#!/bin/sh\n{gh}\n")).unwrap();
    terminals::platform::make_executable(&bin.join("gh")).unwrap();
    // Some systems' login shells start PATH over; some profiles talk.
    std::fs::write(
        home.join(".profile"),
        "PATH=\"$HOME/bin:$PATH\"; export PATH\necho welcome\n",
    )
    .unwrap();
    session
        .env
        .push(("HOME".into(), home.display().to_string()));
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    for args in [&["init", "-q"][..], &["remote", "add", "origin", origin]] {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(folder.path())
            .args(args)
            .status()
            .unwrap();
        assert!(ok.success());
    }
    session.run_json(&["project", "add", folder.path().to_str().unwrap()]);
    (session, folder)
}

const SHORT: [&str; 4] = ["integrate", "connect", "--provider", "github"];

#[test]
fn the_short_github_command_connects_with_the_origin_and_the_gh_sign_in() {
    let (session, folder) = with_gh(
        r#"[ "$1 $2" = "auth token" ] && echo gho_secret"#,
        "https://me:ghp_inurl@github.com/acme/app.git",
    );
    let (ok, made) = run(&session, folder.path(), &SHORT);
    assert!(ok, "{made}");
    assert_eq!(made["settings"]["repo"], "acme/app");
    let (_, status) = run(&session, folder.path(), &["integrate", "status"]);
    assert_eq!(status["connections"][0]["settings"]["repo"], "acme/app");
    for text in [made.to_string(), status.to_string(), session.log()] {
        assert!(!text.contains("gho_secret"), "the token is shown: {text}");
        assert!(!text.contains("ghp_inurl"), "the origin's token: {text}");
    }
}

#[test]
fn a_signed_out_gh_is_refused_with_a_command_that_then_works() {
    let (session, folder) = with_gh(
        "echo 'no oauth token found for github.com' >&2; exit 1",
        "git@github.com:acme/app.git",
    );
    let (ok, refused) = run(&session, folder.path(), &SHORT);
    assert!(!ok);
    let text = refused.to_string();
    assert!(text.contains("`gh` is not signed in to GitHub"), "{text}");
    let command = text
        .split('`')
        .find(|t| t.starts_with("dispatch-core integrate connect"))
        .unwrap_or_else(|| panic!("no command in {text}"))
        .replace("<token>", "ghp_typed");
    let args: Vec<&str> = command.split(' ').skip(1).collect();
    // From anywhere, not only the project's folder.
    let (ok, made) = run(&session, session.home.path(), &args);
    assert!(ok, "{command}: {made}");
    assert_eq!(made["settings"]["repo"], "acme/app");
}
