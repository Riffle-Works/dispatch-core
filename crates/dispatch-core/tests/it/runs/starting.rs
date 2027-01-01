//! How a run starts: from a base fetched from its upstream, and `starting`
//! until its agent says something, flagged when it says nothing in time.

use serde_json::json;

use super::{Repo, git};

#[test]
fn a_run_is_starting_until_its_agent_speaks_and_says_so_when_it_does_not() {
    let repo = Repo::with_env("", &[("DISPATCH_AGENT_START_WAIT_MS", "1000")]);
    let task = repo.task("Slow to start", &["x.txt"]);
    let script = json!({ "startDelayMs": 5000, "work": [{ "say": "hello" }] });
    let id = repo.start(&task, "claude", &script, &json!({}));
    assert_eq!(repo.run(&id)["state"], "starting");

    let stalled = repo.wait_run(&id, |r| r["reason"] == "stalled: the agent did not start");
    assert_eq!(stalled["state"], "starting", "{stalled:#}");
    let records = repo.task_view(&task)["records"].to_string();
    assert!(
        records.contains("stalled: the agent did not start"),
        "the task says so too: {records}"
    );

    let going = repo.wait_run(&id, |r| r["state"] != "starting");
    assert_ne!(going["reason"], "stalled: the agent did not start");
    assert!(
        repo.log_text(&id).contains("the agent started"),
        "{}",
        repo.log_text(&id)
    );
}

#[test]
fn a_run_fetches_its_base_upstream_and_starts_from_it_when_local_is_behind() {
    let repo = Repo::new("");
    git(&repo.dir, &["branch", "--set-upstream-to", "origin/main"]);
    // Someone else pushes to origin; this checkout has not fetched since.
    let other = repo.session.home.path().join("other");
    git(
        repo.session.home.path(),
        &[
            "clone",
            "-q",
            repo.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    std::fs::write(other.join("NEW.md"), "new\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "elsewhere"]);
    git(&other, &["push", "-q", "origin", "main"]);

    let task = repo.task("Fresh", &["x.txt"]);
    let id = repo.start(&task, "claude", &json!({ "work": [] }), &json!({}));
    let run = repo.run(&id);
    let up = &run["worktree"]["upstream"];
    assert_eq!(up["name"], "origin/main", "{run:#}");
    assert_eq!(up["behind"], 1, "fetched before counting: {run:#}");
    assert!(up["fetchError"].is_null(), "{run:#}");
    assert_eq!(up["fromUpstream"], true, "{run:#}");
    let tip = git(&repo.dir, &["rev-parse", "origin/main"]);
    assert_eq!(run["worktree"]["baseSha"], tip.as_str(), "{run:#}");
    let wt = std::path::Path::new(run["worktree"]["path"].as_str().unwrap());
    assert!(wt.join("NEW.md").exists(), "cut from the fetched upstream");
    assert!(
        repo.log_text(&id)
            .contains("local main is 1 commit behind origin/main; the run starts from origin/main"),
        "{}",
        repo.log_text(&id)
    );

    // Local commits origin lacks are kept: the run starts from local main.
    std::fs::write(repo.dir.join("LOCAL.md"), "mine\n").unwrap();
    git(&repo.dir, &["add", "-A"]);
    git(&repo.dir, &["commit", "-q", "-m", "unpushed"]);
    let task = repo.task("Diverged", &["z.txt"]);
    let id = repo.start(&task, "claude", &json!({ "work": [] }), &json!({}));
    let run = repo.run(&id);
    assert_eq!(
        run["worktree"]["upstream"]["fromUpstream"], false,
        "{run:#}"
    );
    let local = git(&repo.dir, &["rev-parse", "main"]);
    assert_eq!(run["worktree"]["baseSha"], local.as_str(), "{run:#}");

    // Offline, the run still starts, and says the fetch failed.
    git(
        &repo.dir,
        &["remote", "set-url", "origin", "/nowhere/at/all.git"],
    );
    let task = repo.task("Offline", &["y.txt"]);
    let id = repo.start(&task, "claude", &json!({ "work": [] }), &json!({}));
    let up = &repo.run(&id)["worktree"]["upstream"];
    assert!(up["fetchError"].is_string(), "{up:#}");
    assert_eq!(up["behind"], 1, "{up:#}");
}

/// A checkout that tracks nothing goes stale as easily: its run starts from
/// `origin`'s branch of the same name.
#[test]
fn a_base_that_tracks_nothing_is_compared_with_origins_own() {
    let repo = Repo::new("");
    let other = repo.session.home.path().join("other");
    git(
        repo.session.home.path(),
        &[
            "clone",
            "-q",
            repo.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    std::fs::write(other.join("ONE.md"), "new\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "elsewhere"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let task = repo.task("Fresh", &["x.txt"]);
    let id = repo.start(&task, "claude", &json!({ "work": [] }), &json!({}));
    let run = repo.run(&id);
    assert_eq!(run["worktree"]["upstream"]["behind"], 1, "{run:#}");
    let wt = std::path::PathBuf::from(run["worktree"]["path"].as_str().unwrap());
    assert!(wt.join("ONE.md").exists(), "cut from origin/main");
}

/// `context` given at dispatch reaches the agent's opening prompt, trimmed,
/// and is kept on the run as the person's; one past 20,000 characters, or
/// one marked as the Overseer's over a socket, is refused.
#[test]
fn a_runs_context_reaches_its_agents_prompt_and_stays_on_the_run() {
    let repo = Repo::new("");
    let task = repo.task("With context", &["x.txt"]);
    let script = json!({ "echoPrompt": true, "work": [] });
    let extra = json!({ "context": "  Use the blue button, not the red one.\n" });
    let id = repo.start(&task, "claude", &script, &extra);
    repo.wait_run(&id, |_| repo.log_text(&id).contains("prompt: "));
    let log = repo.log_text(&id);
    assert!(
        log.contains(
            "## From the person who dispatched this\n\nThese instructions take precedence \
             over the description where they conflict.\n\nUse the blue button, not the red one."
        ),
        "{log}"
    );
    assert_eq!(
        repo.run(&id)["context"],
        "Use the blue button, not the red one."
    );
    assert_eq!(repo.run(&id)["contextFrom"], "person");

    let other = repo.task("Too much context", &["y.txt"]);
    let refused = repo.refused(
        "run.start",
        &json!({ "project": "p", "task": other, "context": "a".repeat(20_001) }),
    );
    assert!(refused.contains("`context` is longer than"), "{refused}");

    // Only the Overseer's in-process dispatch may mark context as its own.
    let marked = repo.refused(
        "run.start",
        &json!({ "project": "p", "task": other, "context": "x", "contextFrom": "overseer" }),
    );
    assert!(marked.contains("contextFrom"), "{marked}");
}

/// Start a run that works until stopped, stop it, and wait until its task
/// has no holder. `before` runs while it works.
fn stopped(repo: &Repo, before: impl FnOnce(&str)) -> String {
    let task = repo.task("Long job", &[]);
    let script = json!({ "work": [{ "say": "on it" }, { "sleepMs": 60_000 }] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "working");
    before(&task);
    repo.call("run.stop", &json!({ "run": id }));
    let claims = || repo.call("events.subscribe", &json!({}))["claims"].clone();
    crate::common::wait_for(|| claims().as_array().is_none_or(Vec::is_empty));
    task
}

#[test]
fn a_stopped_runs_task_is_ready_for_another_to_take() {
    let repo = Repo::new("");
    let task = stopped(&repo, |_| {});
    assert_eq!(repo.task_view(&task)["fields"]["status"], "ready");
    let next = repo.call("task.next", &json!({ "project": "p" }));
    assert!(next.to_string().contains(&task), "{next}");
}

#[test]
fn a_task_a_person_moved_stays_where_it_is_when_its_run_stops() {
    let repo = Repo::new("");
    let task = stopped(&repo, |task| {
        repo.call(
            "task.set",
            &json!({ "project": "p", "id": task, "status": "backlog" }),
        );
    });
    assert_eq!(repo.task_view(&task)["fields"]["status"], "draft");
}
