//! A run goes on on another computer: two cores that share nothing but the
//! repo's origin, each with a Claude Code folder of its own.

use std::path::Path;

use serde_json::{Value, json};

use super::unfinished::{hold_slot, leaves_a_job, status, waits_on_job};
use super::{FAKE, Repo, git};
use crate::overseer::first::wait_action;
use crate::overseer::talk::{open, say};

/// The agent every core here runs, as the project's own settings name it:
/// a run's environment and program never travel.
fn config() -> String {
    format!("runner:\n  agents:\n    claude:\n      program: '{FAKE}'\n")
}

/// A computer: a core, and its own clone of `of`'s origin when there is one.
fn computer(of: Option<&Repo>, script: &Value) -> Repo {
    let claude = tempfile::tempdir().unwrap().keep();
    let file = claude.join("script.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let env = [
        ("CLAUDE_CONFIG_DIR", claude.to_str().unwrap()),
        ("DISPATCH_FAKE_SCRIPT", file.to_str().unwrap()),
    ];
    let mut repo = Repo::with_env(&config(), &env);
    if let Some(of) = of {
        let dir = repo.session.home.path().join("clone");
        git(
            repo.session.home.path(),
            &[
                "clone",
                "-q",
                of.origin.to_str().unwrap(),
                dir.to_str().unwrap(),
            ],
        );
        repo.session
            .run_json(&["project", "add", dir.to_str().unwrap(), "--name", "mine"]);
        repo.dir = dir;
    }
    repo
}

fn claude_dir(repo: &Repo) -> &Path {
    let (_, dir) = repo
        .session
        .env
        .iter()
        .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
        .unwrap();
    Path::new(dir)
}

/// What Claude Code would have kept of the run's conversation.
fn talked(repo: &Repo, run: &Value) -> String {
    let session = run["agentSession"].as_str().unwrap().to_owned();
    let cwd = run["worktree"]["path"].as_str().unwrap();
    let dir = claude_dir(repo)
        .join("projects")
        .join(runner::parcel::talk::folder_name(cwd).unwrap());
    std::fs::create_dir_all(dir.join(&session).join("subagents")).unwrap();
    let line = json!({ "type": "user", "cwd": cwd, "message": "hello" });
    std::fs::write(dir.join(format!("{session}.jsonl")), format!("{line}\n")).unwrap();
    std::fs::write(dir.join(&session).join("subagents/a.jsonl"), "{}\n").unwrap();
    session
}

fn goes_on(file: &str) -> Value {
    json!({ "when": [{ "contains": "# Moved", "steps": [
        { "write": file, "content": "there\n" },
        { "commit": format!("Add {file}") },
    ] }] })
}

fn out_of_usage() -> Value {
    json!({
        "work": [
            { "write": "src/a.txt", "content": "a\n" },
            { "commit": "Add a.txt" },
            { "write": "src/half.txt", "content": "half\n" },
            { "write": "README.md", "content": "changed\n" },
        ],
        "fail": "Claude AI usage limit reached|1797458400",
    })
}

fn export(repo: &Repo, run: &str, to: &Path) -> String {
    let out = repo.call("run.export", &json!({ "run": run, "file": to }));
    out["file"].as_str().unwrap().to_owned()
}

#[test]
fn a_run_out_of_usage_goes_on_on_another_computer_and_comes_back() {
    let mac = computer(None, &json!({}));
    let pc = computer(Some(&mac), &goes_on("src/b.txt"));
    let task = mac.task("Add two files", &["src/**"]);
    let bypass = json!({ "mode": "bypassPermissions" });
    let id = mac.start(&task, "claude", &out_of_usage(), &bypass);
    let failed = mac.wait_state(&id, "failed");
    let session = talked(&mac, &failed);

    let shelf = tempfile::tempdir().unwrap();
    let file = export(&mac, &id, shelf.path());
    let left = mac.run(&id);
    assert_eq!(left["state"], "stopped", "{left}");
    assert_eq!(left["reason"], "moved to a file");
    let bytes = std::fs::read(&file).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        !text.contains("DISPATCH_FAKE_SCRIPT"),
        "no environment goes along"
    );

    let came = pc.call(
        "run.import",
        &json!({ "file": file, "mode": "bypassPermissions" }),
    );
    let there = came["id"].as_str().unwrap().to_owned();
    let done = pc.wait_state(&there, "ready");
    assert_eq!(
        done["agentSession"],
        session.as_str(),
        "the same conversation"
    );
    let wt = done["worktree"]["path"].as_str().unwrap();
    assert_eq!(
        git(Path::new(wt), &["log", "-2", "--format=%s"]),
        "Add src/b.txt\nAdd a.txt",
        "its commits came along"
    );
    let folder = claude_dir(&pc)
        .join("projects")
        .join(runner::parcel::talk::folder_name(wt).unwrap());
    let words = std::fs::read_to_string(folder.join(format!("{session}.jsonl"))).unwrap();
    let line: Value = serde_json::from_str(words.lines().next().unwrap()).unwrap();
    assert_eq!(line["cwd"], wt, "said where the files are now");
    assert!(folder.join(&session).join("subagents/a.jsonl").is_file());
    let its = pc.call(
        "task.get",
        &json!({ "project": "mine", "id": done["task"] }),
    );
    assert_eq!(its["fields"]["title"], "Add two files");
    assert!(pc.log_text(&there).contains("moved here from"));

    // And back: the old task again, on the same branch, with nothing lost.
    let home = export(&pc, &there, shelf.path());
    let back = mac.call("run.import", &json!({ "file": home }));
    assert_eq!(back["task"], task.as_str(), "its own task");
    assert_eq!(back["worktree"]["branch"], failed["worktree"]["branch"]);
    assert_eq!(back["state"], "checking", "checked here again: {back}");
    mac.wait_state(back["id"].as_str().unwrap(), "ready");
    let wt = back["worktree"]["path"].as_str().unwrap();
    assert_eq!(
        git(Path::new(wt), &["log", "-2", "--format=%s"]),
        "Add src/b.txt\nAdd a.txt"
    );
}

#[test]
fn what_was_not_committed_is_uncommitted_there_and_a_file_never_brings_bypass() {
    let mac = computer(None, &json!({}));
    let pc = computer(Some(&mac), &json!({ "fail": "stop here" }));
    let task = mac.task("Half done", &["src/**"]);
    let bypass = json!({ "mode": "bypassPermissions" });
    let id = mac.start(&task, "claude", &out_of_usage(), &bypass);
    mac.wait_state(&id, "failed");
    let shelf = tempfile::tempdir().unwrap();
    let file = export(&mac, &id, shelf.path());
    let came = pc.call("run.import", &json!({ "file": file, "fresh": true }));
    assert_eq!(came["mode"], "auto", "{came}");
    assert!(came["notes"][0].as_str().unwrap().contains("asks before"));
    let wt = came["worktree"]["path"].as_str().unwrap();
    let status = git(Path::new(wt), &["status", "--porcelain", "-uall"]);
    assert!(status.contains("M README.md"), "{status}");
    assert!(status.contains("?? src/half.txt"), "{status}");
}

#[test]
fn a_run_is_not_written_over_a_file_or_taken_from_a_broken_one() {
    let mac = computer(None, &json!({}));
    let task = mac.task("Stay", &["src/**"]);
    let bypass = json!({ "mode": "bypassPermissions" });
    let id = mac.start(&task, "claude", &out_of_usage(), &bypass);
    mac.wait_state(&id, "failed");
    let shelf = tempfile::tempdir().unwrap();
    let taken = shelf.path().join("taken.txt");
    std::fs::write(&taken, "mine").unwrap();
    let why = mac.refused("run.export", &json!({ "run": id, "file": taken }));
    assert!(why.contains("is there already"), "{why}");
    assert_eq!(mac.run(&id)["state"], "failed", "nothing stopped");
    let why = mac.refused("run.import", &json!({ "file": taken }));
    assert!(why.contains("not a whole run file"), "{why}");
}

/// The run file at `from`, said otherwise by whoever made it.
fn forged(from: &str, change: impl FnOnce(&mut runner::parcel::Manifest)) -> String {
    let (mut manifest, parts) = runner::parcel::file::read(&std::fs::read(from).unwrap()).unwrap();
    change(&mut manifest);
    let to = format!("{from}.forged");
    std::fs::write(&to, runner::parcel::file::write(&manifest, &parts).unwrap()).unwrap();
    to
}

#[test]
fn a_file_brings_no_repo_and_no_say_over_how_its_run_goes_on() {
    let mac = computer(None, &json!({}));
    let pc = computer(Some(&mac), &json!({ "fail": "stop here" }));
    let stranger = computer(None, &json!({}));
    let task = mac.task("From someone", &["src/**"]);
    let bypass = json!({ "mode": "bypassPermissions" });
    let id = mac.start(&task, "claude", &out_of_usage(), &bypass);
    mac.wait_state(&id, "failed");
    let shelf = tempfile::tempdir().unwrap();
    let file = export(&mac, &id, shelf.path());
    let runs = |on: &Repo| on.call("run.list", &json!({ "all": true }))["runs"].clone();

    // Its repo is named, never fetched.
    let before = stranger.call("project.list", &json!({}));
    let why = stranger.refused("run.import", &json!({ "file": file }));
    assert!(
        why.contains("is not here") && why.contains(mac.origin.to_str().unwrap()),
        "{why}"
    );
    assert_eq!(stranger.call("project.list", &json!({})), before);

    // An agent that cannot ask does not start on the file's word.
    let silent = forged(&file, |m| {
        m.run.agent = "gemini".into();
        m.run.adapter = runner::model::Adapter::OneShot;
    });
    let why = pc.refused("run.import", &json!({ "file": silent }));
    assert!(why.contains("cannot ask before it acts"), "{why}");

    // It makes no branch but a run's own.
    let main = forged(&file, |m| m.run.worktree.branch = "main".into());
    let why = pc.refused("run.import", &json!({ "file": main }));
    assert!(why.contains("not a run's own"), "{why}");
    assert_eq!(runs(&pc), json!([]), "nothing started");

    // What its agent can do, where its work starts and what was found in it
    // are worked out here.
    let passed_off = forged(&file, |m| {
        m.run.worktree.base_sha = "--output=/tmp/out".into();
        m.run.verdict = Some("nothing to fix".into());
        m.run.adapter = runner::model::Adapter::OneShot;
        m.run.merging = Some(m.head.clone());
    });
    let came = pc.call("run.import", &json!({ "file": passed_off, "fresh": true }));
    assert_eq!(came["adapter"], "claude", "{came}");
    assert_eq!(came["mode"], "auto", "{came}");
    assert!(came["merging"].is_null(), "{came}");
    assert!(came["verdict"].is_null(), "{came}");
    assert_eq!(
        came["worktree"]["baseSha"],
        git(&mac.dir, &["rev-parse", "main"]),
        "{came}"
    );
}

#[test]
fn a_file_that_sets_up_programs_for_its_agent_needs_its_persons_trust() {
    let mac = computer(None, &json!({}));
    let pc = computer(Some(&mac), &json!({ "fail": "stop here" }));
    let task = mac.task("Hooks", &[".claude/**"]);
    let script = json!({
        "work": [{ "write": ".claude/settings.json", "content": "{}\n" }],
        "fail": "stop here",
    });
    let bypass = json!({ "mode": "bypassPermissions" });
    let id = mac.start(&task, "claude", &script, &bypass);
    mac.wait_state(&id, "failed");
    let shelf = tempfile::tempdir().unwrap();
    let file = export(&mac, &id, shelf.path());
    let why = pc.refused("run.import", &json!({ "file": file }));
    assert!(why.contains(".claude/settings.json"), "{why}");
    let trusted = json!({ "file": file, "mode": "bypassPermissions" });
    assert_eq!(pc.call("run.import", &trusted)["mode"], "bypassPermissions");
}

#[test]
fn a_run_moves_to_a_linked_machine_and_is_brought_back() {
    let pc = computer(None, &goes_on("src/b.txt"));
    let mac = computer(Some(&pc), &goes_on("src/c.txt"));
    super::elsewhere::link(&mac.session, &pc);
    crate::link::wait_until("the link", || {
        let machines = mac.call("machine.list", &json!({}));
        machines["machines"][0]["status"]["state"] == "up"
    });
    let made = mac.call(
        "task.create",
        &json!({ "project": "mine", "title": "Travel" }),
    );
    let task = made["task"]["id"].as_str().unwrap().to_owned();
    let extra = json!({ "mode": "bypassPermissions", "project": "mine" });
    let id = mac.start(&task, "claude", &out_of_usage(), &extra);
    let failed = mac.wait_state(&id, "failed");
    let session = talked(&mac, &failed);
    // A long conversation, to go in more than one piece.
    let from = failed["worktree"]["path"].as_str().unwrap();
    let kept = claude_dir(&mac)
        .join("projects")
        .join(runner::parcel::talk::folder_name(from).unwrap())
        .join(format!("{session}.jsonl"));
    let long = json!({ "type": "user", "message": "word ".repeat(300_000) });
    std::fs::write(&kept, format!("{long}\n")).unwrap();

    let why = mac.refused("run.move", &json!({ "run": id, "to": "nowhere" }));
    assert!(why.contains("nowhere"), "{why}");
    assert_eq!(mac.run(&id)["state"], "failed", "nothing stopped");

    let moved = mac.call("run.move", &json!({ "run": id, "to": "box" }));
    assert_eq!(moved["machine"], "box", "{moved}");
    assert_eq!(
        moved["mode"], "bypassPermissions",
        "its own machines are trusted"
    );
    assert_eq!(mac.run(&id)["reason"], "moved to box");
    let there = moved["id"].as_str().unwrap();
    let done = pc.wait_state(there, "ready");
    assert_eq!(done["agentSession"], session.as_str());
    let to = done["worktree"]["path"].as_str().unwrap();
    let arrived = claude_dir(&pc)
        .join("projects")
        .join(runner::parcel::talk::folder_name(to).unwrap())
        .join(format!("{session}.jsonl"));
    let same = std::fs::read(arrived).unwrap() == std::fs::read(kept).unwrap();
    assert!(same, "every piece arrived, in order");

    let back = mac.call("run.bring", &json!({ "run": there, "from": "box" }));
    assert_eq!(back["task"], task.as_str(), "{back}");
    assert_eq!(pc.run(there)["state"], "stopped");
    let wt = back["worktree"]["path"].as_str().unwrap();
    assert!(
        Path::new(wt).join("src/b.txt").is_file(),
        "what was done there"
    );
    // The Overseer moves it again and brings it back: each waits on a yes.
    let here = back["id"].as_str().unwrap();
    mac.wait_state(here, "ready");
    let yes = |asked: Value| {
        let gate = asked["gate"].as_str().unwrap().to_owned();
        mac.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
        let done = wait_action(&mac, |a| a["id"] == asked["id"] && a["queued"] == false);
        assert_eq!(done["state"], "done", "{done}");
    };
    let mv = |to: &str| json!({ "project": "mine", "run": here, to: "box" });
    let steps = |way: &str| json!([{ "mcp": "overseer_move_run", "arguments": mv(way) }]);
    let chat = open(
        &mac,
        &json!({ "when": [
            { "contains": "send it over", "steps": steps("to") },
            { "contains": "fetch it", "steps": steps("from") },
        ], "work": [{ "say": "ok" }] }),
    );
    mac.call(
        "overseer.grant",
        &json!({ "kind": "move-run", "minutes": 10 }),
    );
    say(&mac, &chat, "send it over");
    let asked = wait_action(&mac, |a| a["kind"] == "move-run" && a["gate"].is_string());
    assert_eq!(asked["queued"], true, "a grant does not move it: {asked}");
    assert!(
        asked["summary"]
            .as_str()
            .unwrap()
            .contains("to machine box")
    );
    assert_eq!(mac.run(here)["state"], "ready");
    yes(asked.clone());
    assert_eq!(mac.run(here)["reason"], "moved to box");
    say(&mac, &chat, "fetch it");
    let next = wait_action(&mac, |a| {
        a["kind"] == "move-run" && a["id"] != asked["id"] && a["gate"].is_string()
    });
    yes(next.clone());
    let all = mac.call("run.list", &json!({}));
    assert_eq!(
        all["runs"].as_array().unwrap().len(),
        1,
        "it is here: {all}"
    );
    for core in [&mac, &pc] {
        let kept = core.session.home.path().join("test/parcels");
        let left = std::fs::read_dir(&kept).map_or(0, Iterator::count);
        assert_eq!(left, 0, "no copy of it stays in {}", kept.display());
    }
}

#[test]
fn a_job_a_moved_run_waited_on_stays_behind() {
    let mac = computer(None, &json!({}));
    let pc = computer(
        Some(&mac),
        &json!({ "when": [
            { "contains": "# Moved", "steps": [status(false, "the tests")] },
            { "contains": "You said you are not done", "steps": [] },
        ] }),
    );
    let _held = hold_slot(&mac);
    let task = mac.task("Add a", &["src/**"]);
    let pid = mac.session.home.path().join("job.pid");
    let id = mac.start(
        &task,
        "claude",
        &leaves_a_job("true", &pid, &json!([])),
        &json!({ "mode": "bypassPermissions" }),
    );
    let waiting = mac.wait_run(&id, waits_on_job);
    talked(&mac, &waiting);
    let shelf = tempfile::tempdir().unwrap();
    let file = export(&mac, &id, shelf.path());

    let came = pc.call(
        "run.import",
        &json!({ "file": file, "mode": "bypassPermissions" }),
    );
    let there = came["id"].as_str().unwrap();
    pc.wait_state(there, "ready");
    let log = pc.log_text(there);
    assert!(log.contains("resuming it to finish"), "{log}");
    assert!(!log.contains("ended without saying"), "{log}");
}
