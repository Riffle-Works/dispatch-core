//! A run carried to another computer: what may go, where it lands, and what
//! of its conversation changes.

use std::collections::BTreeMap;

use runner::model::{Run, Usages};
use runner::parcel::place::{Here, repo_key, same};
use runner::parcel::unpack::prompt;
use runner::parcel::{Manifest, Place, Source, Words, file, refusal, talk};
use serde_json::json;

fn run(state: &str) -> Run {
    serde_json::from_value(json!({
        "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "state": state, "phase": null, "round": 0, "session": null,
        "agentSession": "s-1", "costUsd": 0.0, "turns": 0, "tokens": 0,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
        "approvedTools": [], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": null,
        "createdAtMs": 0, "updatedAtMs": 0
    }))
    .unwrap()
}

#[test]
fn a_run_goes_unless_it_is_finished_or_its_files_are_gone() {
    for state in ["working", "failed", "stopped", "interrupted", "pr-open"] {
        assert_eq!(refusal(&run(state), true), None, "{state}");
    }
    assert!(refusal(&run("landed"), true).unwrap().contains("finished"));
    assert!(refusal(&run("closed"), true).unwrap().contains("finished"));
    assert!(refusal(&run("working"), false).unwrap().contains("gone"));
}

#[test]
fn two_clones_of_one_repo_are_known_by_any_address_of_it() {
    let key = repo_key("https://github.com/Acme/App.git");
    for same in [
        "git@github.com:acme/app.git",
        "ssh://git@github.com/acme/app",
        "https://me:tok@GitHub.com/acme/app/",
    ] {
        assert_eq!(repo_key(same), key, "{same}");
    }
    assert_ne!(repo_key("https://github.com/acme/app2"), key);
    assert_ne!(repo_key("https://gitlab.com/acme/app"), key);
}

#[test]
fn the_project_is_the_same_one_else_one_on_its_repo_and_folder() {
    let here = |id: &str, origin: &str, subdir: Option<&str>| Here {
        id: id.into(),
        home: None,
        origin: Some(origin.into()),
        subdir: subdir.map(str::to_owned),
    };
    let all = [
        here("p-a", "git@github.com:acme/app.git", None),
        here("p-b", "git@github.com:acme/app.git", Some("web")),
        here("p-c", "git@github.com:acme/other.git", None),
    ];
    let mut source = Source {
        name: "app".into(),
        ids: vec!["p-away".into()],
        origin: Some("https://github.com/acme/app".into()),
        subdir: Some("web".into()),
    };
    assert_eq!(same(&all, &source, &[]).unwrap().id, "p-b");
    // One it was in before wins over its repo.
    let been = [Place {
        project: "p-c".into(),
        task: "t".into(),
        run: "r".into(),
    }];
    assert_eq!(same(&all, &source, &been).unwrap().id, "p-c");
    source.origin = None;
    assert!(same(&all, &source, &[]).is_none());
}

#[test]
fn a_parcel_reads_back_whole_and_a_cut_one_is_refused() {
    let manifest = Manifest {
        format: 1,
        os: "macos".into(),
        source: Source::default(),
        task: Words::default(),
        run: run("working"),
        log: Vec::new(),
        been: Vec::new(),
        head: "h".into(),
        snap: "s".into(),
    };
    let parts = BTreeMap::from([
        ("git".to_owned(), b"\x00\nbinary\n".to_vec()),
        ("talk".to_owned(), b"{}\n".to_vec()),
    ]);
    let bytes = file::write(&manifest, &parts).unwrap();
    let (back, read) = file::read(&bytes).unwrap();
    assert_eq!((back.run.id.as_str(), &read), ("r-1", &parts));
    let cut = file::read(&bytes[..bytes.len() - 1]).unwrap_err();
    assert!(cut.message.contains("end is missing"), "{cut:?}");
    assert!(file::read(b"hello").is_err());
    let newer = file::read(b"dispatch-run 99\n{}\n").unwrap_err();
    assert!(newer.message.contains("newer Dispatch"), "{newer:?}");
}

#[test]
fn only_the_folder_of_a_conversations_lines_changes() {
    let thought = r#"{"type":"assistant","message":{"thinking":"in /Users/me/w/r-1/src","signature":"x"},"cwd":"/Users/me/w/r-1"}"#;
    let inside = r#"{"cwd":"/Users/me/w/r-1/src/a","z":1,"a":2}"#;
    let other = r#"{"cwd":"/Users/me/w/r-10","n":1.0}"#;
    let text = format!("{thought}\n{inside}\n{other}\nnot json\n");
    let now = talk::moved(&text, "/Users/me/w/r-1", r"C:\w\r-2");
    let lines: Vec<&str> = now.lines().collect();
    assert_eq!(
        lines[0],
        r#"{"type":"assistant","message":{"thinking":"in /Users/me/w/r-1/src","signature":"x"},"cwd":"C:\\w\\r-2"}"#
    );
    assert_eq!(lines[1], r#"{"cwd":"C:\\w\\r-2\\src\\a","z":1,"a":2}"#);
    assert_eq!(lines[2], other, "another run's folder");
    assert_eq!(lines[3], "not json");
}

#[test]
fn the_field_moves_even_when_the_same_words_were_said_first() {
    let line = r#"{"said":{"cwd":"/w/r-1"},"cwd":"/w/r-1"}"#;
    assert_eq!(
        talk::moved(line, "/w/r-1", "/x/r-2").trim_end(),
        r#"{"said":{"cwd":"/w/r-1"},"cwd":"/x/r-2"}"#
    );
}

#[test]
fn a_conversations_files_stay_beside_it() {
    assert!(talk::beside("talk/subagents/a.jsonl").is_some());
    for bad in [
        "talk/../x",
        "talk//etc/x",
        "talk/C:/x",
        r"talk/..\x",
        "talk/",
        "git",
    ] {
        assert!(talk::beside(bad).is_none(), "{bad}");
    }
    assert!(!talk::id_ok("../x"));
    assert_eq!(
        talk::folder_name(r"C:\Users\me\w.t\r-1").unwrap(),
        "C--Users-me-w-t-r-1"
    );
    assert!(talk::folder_name(&"x".repeat(300)).is_none());
}

#[test]
fn the_agent_hears_where_its_files_are_and_its_tasks_new_id() {
    let told = prompt("macos", "/w/r-1", "/x/r-2", true, Some("t-9"));
    assert!(told.starts_with("# Moved"), "{told}");
    assert!(told.contains("from a Mac"), "{told}");
    assert!(told.contains("under `/w/r-1` you used before is under `/x/r-2` now"));
    assert!(told.contains("id here is `t-9`"), "{told}");
    let same = prompt("macos", "/w/r-1", "/x/r-2", false, None);
    assert!(!same.contains("id here"), "{same}");
    assert!(same.contains("Another agent worked on this task"), "{same}");
}
