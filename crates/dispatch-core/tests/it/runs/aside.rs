//! Checks run aside: while one run's checks take their time, every other
//! run goes on (its person's message and answer, a review, a stop, a merge),
//! and checks still take the machine's check slots, the oldest run first.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Repo, git};
use crate::common::{alive, wait_for};

/// A project whose check holds a run that has `src/slow.txt` until
/// [`Lab::go`], writing down the processes it runs.
pub struct Lab {
    pub repo: Repo,
    dir: tempfile::TempDir,
}

/// The check: its shell and a child of it are written down, then it waits.
const GATE: &str = "security:\n  when: never\nlanding:\n  pollSeconds: 1\nverifySteps:\n  \
    - name: gate\n    command: 'if [ -f src/slow.txt ] && [ ! -f \"$ASIDE/go\" ]; then \
    sleep 300 & echo \"$$ $!\" >> \"$ASIDE/pids\"; \
    while [ ! -f \"$ASIDE/go\" ]; do sleep 0.1; done; kill $!; fi'\n";

pub fn bypass() -> Value {
    json!({ "mode": "bypassPermissions" })
}

/// An agent that commits `src/<name>.txt`, and `src/slow.txt` when its
/// person says so.
pub fn commits(name: &str) -> Value {
    json!({
        "echoPrompt": true,
        "work": [{ "write": format!("src/{name}.txt"), "content": "a\n" }, { "commit": "Add" }],
        "when": [
            { "contains": "make it slow", "steps": [
                { "write": "src/slow.txt", "content": "s\n" }, { "commit": "Slow" }] },
            { "contains": "Your person says", "steps": [{ "say": "Heard." }] },
        ],
    })
}

impl Lab {
    pub fn new(github: bool, env: &[(&str, &str)]) -> Lab {
        Lab::with(GATE, github, env)
    }

    pub fn with(config: &str, github: bool, env: &[(&str, &str)]) -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let mut env = env.to_vec();
        env.push(("ASIDE", dir.path().to_str().unwrap()));
        let repo = if github {
            Repo::with_github_env(config, &env)
        } else {
            Repo::with_env(config, &env)
        };
        Lab { repo, dir }
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.file(name)).unwrap_or_default()
    }

    /// Start a run of a new task that commits `src/<name>.txt`.
    pub fn start(&self, name: &str) -> String {
        let task = self.repo.task(name, &["src/**"]);
        self.repo.start(&task, "claude", &commits(name), &bypass())
    }

    /// Start a run whose check waits for [`Lab::go`]; once it runs, its id
    /// and its processes.
    pub fn slow(&self) -> (String, Vec<u32>) {
        let id = self.start("slow");
        (id, self.checking(1))
    }

    /// Wait until `n` slow checks started; the processes of the last.
    pub fn checking(&self, n: usize) -> Vec<u32> {
        let mut pids = Vec::new();
        wait_until(|| {
            let text = self.text("pids");
            let lines: Vec<&str> = text.lines().collect();
            if lines.len() < n || !text.ends_with('\n') {
                return false;
            }
            pids = lines[n - 1]
                .split_whitespace()
                .map(|p| p.parse().unwrap())
                .collect();
            true
        });
        assert_eq!(pids.len(), 2);
        pids
    }

    /// Let every slow check finish.
    pub fn go(&self) {
        std::fs::write(self.file("go"), "").unwrap();
    }

    /// Hold check slot `n`, as another core of this home would.
    pub fn hold(&self, n: usize) -> File {
        let dir = self.repo.session.home.path().join("check-slots");
        std::fs::create_dir_all(&dir).unwrap();
        let held = File::create(dir.join(format!("{n}.lock"))).unwrap();
        held.try_lock().unwrap();
        held
    }
}

/// Poll `ready` for up to a minute.
pub fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_mins(1);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `id`'s check still runs: nothing that happened meanwhile waited for it.
fn still_checking(lab: &Lab, id: &str, pids: &[u32]) {
    assert_eq!(lab.repo.run(id)["state"], "checking");
    assert!(pids.iter().all(|p| alive(*p)), "its check still runs");
}

#[test]
fn a_message_reaches_another_run_while_one_is_checked() {
    let lab = Lab::new(false, &[]);
    let other = lab.start("b");
    lab.repo.wait_state(&other, "ready");
    let (slow, pids) = lab.slow();

    lab.repo.call(
        "run.message",
        &json!({ "run": other, "text": "Look again." }),
    );
    wait_until(|| {
        lab.repo
            .log_text(&other)
            .contains("prompt: # Your person says\n\nLook again.")
    });
    still_checking(&lab, &slow, &pids);

    // Its own checks wait for the one slot, then both runs are done.
    lab.repo
        .wait_run(&other, |r| r["reason"] == "waiting for a check slot");
    lab.go();
    lab.repo.wait_state(&slow, "ready");
    lab.repo.wait_state(&other, "ready");
    assert_eq!(
        lab.repo.log_text(&other).matches("passed gate").count(),
        2,
        "checked once a turn"
    );
}

#[test]
fn an_answer_reaches_another_run_while_one_is_checked() {
    let lab = Lab::new(false, &[]);
    let task = lab.repo.task("Ask", &["src/**"]);
    let me = std::env::var("USER").unwrap_or_default().to_lowercase();
    let script = json!({
        "echoPrompt": true,
        "work": [{ "mcp": "msg_send", "arguments": { "to": [format!("human:{me}")],
            "body": "Which store?", "kind": "question", "blocking": true } }],
        "when": [{ "contains": "Use IndexedDB", "steps": [
            { "write": "src/b.txt", "content": "b\n" }, { "commit": "Add b" }] }],
    });
    let other = lab.repo.start(&task, "claude", &script, &bypass());
    let asked = lab.repo.wait_state(&other, "waiting")["asked"][0].clone();
    let (slow, pids) = lab.slow();

    lab.repo.call(
        "message.reply",
        &json!({ "message": asked, "body": "Use IndexedDB." }),
    );
    lab.repo.wait_state(&other, "checking");
    still_checking(&lab, &slow, &pids);
    lab.go();
    lab.repo.wait_state(&other, "ready");
}

#[test]
fn a_review_of_another_run_goes_on_while_one_is_checked() {
    let lab = Lab::new(false, &[]);
    let other = lab.start("b");
    lab.repo.wait_state(&other, "ready");
    let (slow, pids) = lab.slow();

    lab.repo.call("run.review", &json!({ "run": other }));
    let done = lab.repo.wait_run(&other, |r| {
        r["state"] == "ready" && r["verdict"].is_string()
    });
    assert!(done["pending"].is_null(), "{done:#}");
    still_checking(&lab, &slow, &pids);
    lab.go();
    lab.repo.wait_state(&slow, "ready");
}

#[test]
fn another_run_closes_when_its_pull_request_merges_while_one_is_checked() {
    let lab = Lab::new(true, &[]);
    let other = lab.start("b");
    let open = lab.repo.wait_state(&other, "pr-open");
    let (slow, pids) = lab.slow();

    lab.repo.gh().merge(1);
    wait_until(|| {
        lab.repo
            .log_text(&other)
            .contains("worktree and branch removed")
    });
    let wt = open["worktree"]["path"].as_str().unwrap();
    assert!(!Path::new(wt).exists());
    still_checking(&lab, &slow, &pids);
    lab.go();
    lab.repo.wait_state(&slow, "pr-open");
}

#[test]
fn a_stopped_run_gives_its_task_back_while_another_is_checked() {
    let lab = Lab::new(false, &[]);
    let task = lab.repo.task("Long", &["src/**"]);
    let script = json!({ "work": [{ "sleepMs": 120_000 }] });
    let other = lab.repo.start(&task, "claude", &script, &bypass());
    lab.repo.wait_state(&other, "working");
    let (slow, pids) = lab.slow();

    lab.repo.call("run.stop", &json!({ "run": other }));
    // Its task says so once the claim is given back.
    let ended = format!("Run {other} ended: stopped by a person");
    wait_until(|| lab.repo.task_view(&task).to_string().contains(&ended));
    still_checking(&lab, &slow, &pids);
    lab.go();
    lab.repo.wait_state(&slow, "ready");
}

/// Each check says when it began and ended.
const TIMED: &str = "security:\n  when: never\nverifySteps:\n  - name: timed\n    command: \
    'echo \"+ $(ls src)\" >> \"$ASIDE/times\"; sleep 2; echo \"- $(ls src)\" >> \"$ASIDE/times\"'\n";

/// The most checks that ran at once, and the order they began in.
fn at_once(times: &str) -> (usize, Vec<String>) {
    let (mut now, mut most, mut began) = (0, 0, Vec::new());
    for line in times.lines() {
        if let Some(name) = line.strip_prefix("+ ") {
            now += 1;
            most = most.max(now);
            began.push(name.to_owned());
        } else {
            now -= 1;
        }
    }
    (most, began)
}

/// Three runs wait for held slots, then all are checked.
fn three(slots: usize) -> (usize, Vec<String>) {
    let lab = Lab::with(
        TIMED,
        false,
        &[("DISPATCH_CHECK_SLOTS", &slots.to_string())],
    );
    let held: Vec<File> = (0..slots).map(|n| lab.hold(n)).collect();
    let runs: Vec<String> = ["a", "b", "c"].iter().map(|n| lab.start(n)).collect();
    for id in &runs {
        lab.repo
            .wait_run(id, |r| r["reason"] == "waiting for a check slot");
    }
    // Waiting says nothing more until something changes.
    let before: Vec<Value> = runs.iter().map(|id| lab.repo.run(id)).collect();
    std::thread::sleep(Duration::from_secs(3));
    let after: Vec<Value> = runs.iter().map(|id| lab.repo.run(id)).collect();
    assert_eq!(before, after, "a run that waits is not written again");
    drop(held);
    for id in &runs {
        let ready = lab.repo.wait_state(id, "ready");
        assert_ne!(ready["reason"], "waiting for a check slot", "{ready:#}");
    }
    at_once(&lab.text("times"))
}

#[test]
fn with_one_slot_checks_run_one_at_a_time_the_oldest_run_first() {
    let (most, began) = three(1);
    assert_eq!(most, 1);
    assert_eq!(began, ["a.txt", "b.txt", "c.txt"]);
}

#[test]
fn with_more_slots_that_many_checks_run_at_once() {
    assert_eq!(three(2).0, 2);
}

/// A check that timed out has the machine to itself when it runs again,
/// however many slots are free, as its log says.
#[test]
fn a_check_that_timed_out_runs_again_with_no_other_beside_it() {
    let limited = "  - name: hang\n    command: 'if [ -f src/hang.txt ]; then echo x >> \
        \"$ASIDE/tries\"; [ $(wc -l < \"$ASIDE/tries\") -gt 1 ] || sleep 60; fi'\n    \
        timeoutMinutes: 0.02\n";
    let lab = Lab::with(
        &format!("{GATE}{limited}"),
        false,
        &[("DISPATCH_CHECK_SLOTS", "3")],
    );
    let (slow, pids) = lab.slow();
    let hung = lab.start("hang");
    lab.repo
        .wait_run(&hung, |r| r["reason"] == "waiting for a check slot");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(lab.text("tries").lines().count(), 1, "not beside another");
    still_checking(&lab, &slow, &pids);

    lab.go();
    let done = lab.repo.wait_state(&hung, "ready");
    assert_eq!(done["checks"][1]["ok"], true, "{done:#}");
    assert_eq!(lab.text("tries").lines().count(), 2);
    lab.repo.wait_state(&slow, "ready");
}

#[test]
fn a_busy_machine_holds_the_next_check_and_not_the_one_running() {
    let lab = Lab::new(false, &[("DISPATCH_CHECK_SLOTS", "2")]);
    let (slow, pids) = lab.slow();
    let mark = lab.repo.session.home.path().join("check-slots/busy");
    // The other run's agent starts on a calm machine and ends on a busy one.
    let task = lab.repo.task("b", &["src/**"]);
    let mut script = commits("b");
    script["work"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "sleepMs": 2000 }));
    let other = lab.repo.start(&task, "claude", &script, &bypass());
    lab.repo.wait_state(&other, "working");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    std::fs::write(
        &mark,
        json!({ "why": "load", "atMs": now + 30_000 }).to_string(),
    )
    .unwrap();
    lab.repo.wait_run(&other, |r| {
        r["reason"] == "waiting: the machine is busy (load)"
    });
    std::thread::sleep(Duration::from_secs(2));
    assert!(!lab.repo.log_text(&other).contains("passed gate"));
    still_checking(&lab, &slow, &pids);

    std::fs::remove_file(&mark).unwrap();
    lab.repo.wait_state(&other, "ready");
    still_checking(&lab, &slow, &pids);
    lab.go();
    lab.repo.wait_state(&slow, "ready");
}

/// Checks that use git, side by side in worktrees of one repository, while
/// another of its runs is merged and its worktree removed.
#[test]
fn runs_of_one_repository_are_checked_side_by_side_while_one_lands() {
    let config = "security:\n  when: never\nlanding:\n  local: true\nverifySteps:\n  \
        - name: git\n    command: 'i=0; while [ $i -lt 40 ]; do git status --porcelain && \
        git update-ref refs/checked/$$ HEAD && git worktree list && git log -1 || exit 1; \
        i=$((i+1)); done; touch \"$ASIDE/$$.done\"; sleep 1'\n";
    let lab = Lab::with(config, false, &[("DISPATCH_CHECK_SLOTS", "3")]);
    let first = lab.start("first");
    let ready = lab.repo.wait_state(&first, "ready");
    let runs: Vec<String> = ["a", "b", "c"].iter().map(|n| lab.start(n)).collect();
    for id in &runs {
        lab.repo.wait_state(id, "checking");
    }
    lab.repo.call("run.merge", &json!({ "run": first }));
    lab.repo.wait_state(&first, "landed");
    wait_for(|| {
        lab.repo
            .log_text(&first)
            .contains("worktree and branch removed")
    });
    assert!(!Path::new(ready["worktree"]["path"].as_str().unwrap()).exists());
    for id in &runs {
        let done = lab.repo.wait_state(id, "ready");
        assert_eq!(done["checks"][0]["ok"], true, "{done:#}");
        assert!(Path::new(done["worktree"]["path"].as_str().unwrap()).exists());
    }
    assert!(git(&lab.repo.dir, &["ls-tree", "-r", "--name-only", "main"]).contains("first.txt"));
}
