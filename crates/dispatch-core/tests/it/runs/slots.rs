//! Heavy-job pacing: a run's checks take one of the machine's check slots
//! (one by default), shared by every core of this home. A run that finds
//! none free waits, saying so, and checks once one frees. While a core marks
//! the machine busy, new runs wait to start and `slot run` waits too.

use std::fs::File;

use serde_json::json;

use super::Repo;

const VERIFY: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n";

#[test]
fn a_run_waits_for_a_free_check_slot_and_says_so() {
    let repo = Repo::new(VERIFY);
    // Another core of this home is checking: it holds the only slot.
    let dir = repo.session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();

    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let waiting = repo.wait_run(&id, |r| r["reason"] == "waiting for a check slot");
    assert_eq!(waiting["state"], "checking", "{waiting:#}");
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(
        repo.run(&id)["state"],
        "checking",
        "still waiting while held"
    );
    let log = repo.log_text(&id);
    assert_eq!(
        log.matches("waiting for a check slot").count(),
        1,
        "said once: {log}"
    );
    assert!(!log.contains("passed has-a"), "{log}");

    drop(held);
    let ready = repo.wait_state(&id, "ready");
    assert_ne!(ready["reason"], "waiting for a check slot", "{ready:#}");
    assert!(repo.log_text(&id).contains("passed has-a"));
}

/// `slot run` is how an agent asks for a slot for its own heavy builds: it
/// waits while every slot is held, then runs the command exactly as given
/// and exits with its code.
#[test]
fn slot_run_waits_for_a_free_slot_then_runs_the_command_verbatim() {
    let session = crate::common::Session::new();
    let dir = session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();

    let mark = session.home.path().join("ran");
    let script = format!("touch '{}'; echo ran --json -h; exit 3", mark.display());
    let mut child = session
        .command()
        .args(["slot", "run", "--", "sh", "-c", &script])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // It says it waits; the command has not run.
    let mut said = String::new();
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    std::io::BufRead::read_line(&mut stderr, &mut said).unwrap();
    assert!(said.contains("waiting for a check slot"), "{said}");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!mark.exists(), "nothing runs while the slot is held");

    drop(held);
    let out = child.wait_with_output().unwrap();
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut stderr, &mut rest).unwrap();
    assert!(!rest.contains("waiting"), "said once: {rest}");
    assert!(mark.exists());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ran --json -h\n");
    assert_eq!(out.status.code(), Some(3), "its exit code passes through");
}

/// With `--wait`, a caller that has its own time limit is told no slot came
/// free, and the command never runs.
#[test]
fn slot_run_gives_up_after_its_wait_limit_without_running_the_command() {
    let session = crate::common::Session::new();
    let dir = session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();

    let ran = session.home.path().join("ran");
    let script = format!("touch '{}'", ran.display());
    let out = session
        .command()
        .args(["slot", "run", "--wait", "1", "--", "sh", "-c", &script])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(75));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("the command did not run"), "{said}");
    assert!(!ran.exists());
}

/// Mark this home's machine busy, as a watching core does, as of now.
fn mark_busy(home: &std::path::Path, why: &str) -> std::path::PathBuf {
    let dir = home.join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let mark = dir.join("busy");
    std::fs::write(&mark, json!({ "why": why, "atMs": now }).to_string()).unwrap();
    mark
}

/// A busy machine holds a new run's start, saying why, without starting its
/// agent; `machine.status` counts it; it starts once the machine calms.
#[test]
fn a_new_run_waits_to_start_while_the_machine_is_busy() {
    let repo = Repo::new(VERIFY);
    let mark = mark_busy(repo.session.home.path(), "memory pressure is high");
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let held = repo.run(&id);
    assert_eq!(held["state"], "starting", "{held:#}");
    assert_eq!(
        held["reason"], "waiting: the machine is busy (memory pressure is high)",
        "{held:#}"
    );
    assert!(held["session"].is_null(), "no agent yet: {held:#}");
    let status = repo.call("machine.status", &json!({}));
    assert_eq!(status["busy"], true, "{status:#}");
    assert_eq!(status["why"], "memory pressure is high");
    assert_eq!(status["waiting"], 1);
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(repo.run(&id)["session"].is_null(), "still held");

    std::fs::remove_file(&mark).unwrap();
    let ready = repo.wait_state(&id, "ready");
    assert!(
        !ready["reason"]
            .as_str()
            .unwrap_or("")
            .starts_with("waiting"),
        "{ready:#}"
    );
    let log = repo.log_text(&id);
    assert_eq!(
        log.matches("the machine is busy").count(),
        1,
        "said once: {log}"
    );
    assert!(
        log.contains("starting the agent") && log.contains("passed has-a"),
        "{log}"
    );
    assert_eq!(repo.call("machine.status", &json!({}))["busy"], false);
}

/// A run whose agent finished waits to check while the machine is busy, and
/// a busy mark no core refreshed is stale and holds nothing.
#[test]
fn checks_wait_while_the_machine_is_busy_and_a_stale_mark_holds_nothing() {
    let repo = Repo::new(VERIFY);
    let task = repo.task("Add a", &["src/**"]);
    // Busy only once the agent has started: its turn ends into a busy machine.
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" },
                 { "sleepMs": 1500 }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let mark = mark_busy(repo.session.home.path(), "CPU load 30 on 16 cores");
    let waiting = repo.wait_run(&id, |r| {
        r["reason"] == "waiting: the machine is busy (CPU load 30 on 16 cores)"
    });
    assert_eq!(waiting["state"], "checking", "{waiting:#}");
    assert!(!repo.log_text(&id).contains("passed has-a"));

    std::fs::write(&mark, json!({ "why": "old", "atMs": 1 }).to_string()).unwrap();
    repo.wait_state(&id, "ready");
    assert!(repo.log_text(&id).contains("passed has-a"));
}

/// `slot run` waits while the machine is busy, saying why once, then runs.
#[test]
fn slot_run_waits_while_the_machine_is_busy() {
    let session = crate::common::Session::new();
    let mark = mark_busy(session.home.path(), "swap grew 600 MB");
    let ran = session.home.path().join("ran");
    let script = format!("touch '{}'", ran.display());
    let mut child = session
        .command()
        .args(["slot", "run", "--", "sh", "-c", &script])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    std::io::BufRead::read_line(&mut stderr, &mut said).unwrap();
    assert!(
        said.contains("the machine is busy (swap grew 600 MB)"),
        "{said}"
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!ran.exists(), "nothing runs while the machine is busy");

    std::fs::remove_file(&mark).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(ran.exists());
}

/// Jobs get the slot in the order they asked, whoever looks first when it
/// frees; one that gave up or died holds no one up.
#[test]
fn slot_run_serves_who_asked_first() {
    let session = crate::common::Session::new();
    let dir = session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();

    let ran = session.home.path().join("ran");
    let in_line = |n: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::fs::read_dir(dir.join("line")).map_or(0, Iterator::count) < n {
            assert!(std::time::Instant::now() < deadline, "{n} never lined up");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let mut jobs: Vec<_> = (1..=6)
        .map(|n| {
            let script = format!("echo {n} >> '{}'", ran.display());
            let job = session
                .command()
                .args(["slot", "run", "--", "sh", "-c", &script])
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            in_line(n);
            job
        })
        .collect();
    jobs[1].kill().unwrap();
    jobs[1].wait().unwrap();
    drop(held);
    for (i, job) in jobs.iter_mut().enumerate() {
        assert_eq!(job.wait().unwrap().success(), i != 1, "job {}", i + 1);
    }
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "1\n3\n4\n5\n6\n");
}

/// A run that only answers a question builds nothing, so it settles while
/// another job holds the slot.
#[test]
fn a_report_that_changed_nothing_waits_for_no_slot() {
    let repo = Repo::new(VERIFY);
    let dir = repo.session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();
    let task = repo.task("Survey the TODOs", &[]);
    let id = repo.start(
        &task,
        "claude",
        &json!({ "work": [{ "mcp": "record_report", "arguments": { "text": "None." } }] }),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "landed");
    drop(held);
}
