//! Phase 4: runs, end to end, against fake agent CLIs. Never a real model.

mod agents;
mod approvals;
mod asking;
mod connectors;
mod diff;
mod elsewhere;
mod landing;
mod mail;
mod milestone_dispatch;
mod milestones;
mod monorepo;
mod outcome;
mod preview;
mod restart;
mod retry;
mod scope;
mod security;
mod slots;
mod starting;
mod talk;
mod timeouts;
mod worktrees;

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::Session;

/// The fake `claude` / `codex` / one-shot agent.
pub const FAKE: &str = env!("CARGO_BIN_EXE_dispatch-fake-agent");

pub fn git(dir: &Path, args: &[&str]) -> String {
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

/// A project with a git repo and a bare `origin`, registered with a core.
pub struct Repo {
    pub session: Session,
    pub dir: PathBuf,
    pub origin: PathBuf,
    /// The fake GitHub its project is connected to, when it is.
    pub github: Option<crate::fake_github::GithubServer>,
}

impl Repo {
    /// `config` is written to `.dispatch/config.yml` and committed.
    pub fn new(config: &str) -> Repo {
        Repo::make(config, None, &[])
    }

    /// The same, with `env` for its core.
    pub fn with_env(config: &str, env: &[(&str, &str)]) -> Repo {
        Repo::make(config, None, env)
    }

    /// The same, connected to a fake GitHub (`acme/app`), whose pull
    /// requests are pushed to the bare `origin`.
    pub fn with_github(config: &str) -> Repo {
        Repo::with_github_env(config, &[])
    }

    /// Connected to a fake GitHub, with `env` for its core.
    pub fn with_github_env(config: &str, env: &[(&str, &str)]) -> Repo {
        let server = crate::fake_github::GithubServer::start();
        let repo = Repo::make(config, Some(server), env);
        repo.call(
            "integrate.connect",
            &json!({ "project": "p", "provider": "github", "token": "ghp_fake", "repo": "acme/app" }),
        );
        repo
    }

    /// The fake GitHub.
    pub fn gh(&self) -> &integrate::fake::FakeGithub {
        &self.github.as_ref().expect("a repo with GitHub").fake
    }

    fn make(
        config: &str,
        github: Option<crate::fake_github::GithubServer>,
        env: &[(&str, &str)],
    ) -> Repo {
        let mut session = Session::new();
        session
            .env
            .extend(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        if let Some(g) = &github {
            session
                .env
                .push(("DISPATCH_GITHUB_API".into(), g.url.clone()));
        }
        let root = session.home.path().to_path_buf();
        let origin = root.join("origin.git");
        let dir = root.join("project");
        std::fs::create_dir_all(&dir).unwrap();
        git(
            &root,
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        );
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "one\ntwo\nthree\n").unwrap();
        std::fs::create_dir_all(dir.join(".dispatch")).unwrap();
        std::fs::write(dir.join(".dispatch/config.yml"), config).unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        git(&dir, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git(&dir, &["push", "-q", "origin", "main"]);
        session.run_json(&["project", "add", dir.to_str().unwrap(), "--name", "p"]);
        Repo {
            session,
            dir,
            origin,
            github,
        }
    }

    pub fn call(&self, method: &str, params: &Value) -> Value {
        let out = self.session.run(&["call", method, &params.to_string()]);
        assert!(
            out.status.success(),
            "{method}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// The error a call fails with.
    pub fn refused(&self, method: &str, params: &Value) -> String {
        let out = self.session.run(&["call", method, &params.to_string()]);
        assert!(!out.status.success(), "{method} should have been refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    pub fn task(&self, title: &str, writes: &[&str]) -> String {
        let t = self.call(
            "task.create",
            &json!({ "project": "p", "title": title, "writes": writes,
                     "body": "## Description\n\nDo the thing.\n" }),
        );
        t["task"]["id"].as_str().unwrap().to_owned()
    }

    /// Write a fake agent's script and start a run of `task` with it.
    pub fn start(&self, task: &str, agent: &str, script: &Value, extra: &Value) -> String {
        let file = self.session.home.path().join(format!("script-{task}.json"));
        std::fs::write(&file, script.to_string()).unwrap();
        let mut params = json!({ "project": "p", "task": task, "agent": agent, "program": FAKE,
                                 "env": { "DISPATCH_FAKE_SCRIPT": file } });
        for (k, v) in extra.as_object().into_iter().flatten() {
            params[k] = v.clone();
        }
        self.call("run.start", &params)["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub fn run(&self, id: &str) -> Value {
        self.call("run.get", &json!({ "run": id }))
    }

    /// Wait (up to a minute) until the run is in `state`.
    pub fn wait_state(&self, id: &str, state: &str) -> Value {
        self.wait_run(id, |r| r["state"] == state)
    }

    pub fn wait_run(&self, id: &str, mut ready: impl FnMut(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_mins(1);
        loop {
            let run = self.run(id);
            if ready(&run) {
                return run;
            }
            if Instant::now() >= deadline {
                let mut outs = String::new();
                let mut stack = vec![self.session.dir()];
                while let Some(d) = stack.pop() {
                    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                        let p = e.path();
                        if p.is_dir() { stack.push(p); continue; }
                        let n = p.file_name().unwrap().to_string_lossy().into_owned();
                        if n == "output" || n == "holder.log" {
                            let t = std::fs::read(&p).unwrap_or_default();
                            let t = String::from_utf8_lossy(&t[t.len().saturating_sub(3000)..]).into_owned();
                            outs.push_str(&format!("\n=== {}\n{t}", p.display()));
                        }
                    }
                }
                let sh = |c: &str| String::from_utf8_lossy(&std::process::Command::new("/bin/sh").arg("-c").arg(c).output().map(|o| [o.stdout, o.stderr].concat()).unwrap_or_default()).into_owned();
                outs.push_str(&format!("\n=== ps\n{}", sh("ps -axo pid,ppid,stat,etime,command | grep -E 'http.server|python|env -i|holder' | grep -v grep")));
                outs.push_str(&format!("\n=== listen\n{}", sh("lsof -nP -iTCP -sTCP:LISTEN | grep -iE 'python|Python' ")));
                outs.push_str(&format!("\n=== sample\n{}", sh("for p in $(pgrep -f http.server); do echo PID $p; sample $p 1 2>/dev/null | head -40; done")));
                panic!("timed out; the run is {run:#}\nRUNLOG {:#?}\nCORELOG\n{}\nOUTPUTS{outs}", self.log(id), self.session.log());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Every entry in a run's log.
    pub fn log(&self, id: &str) -> Vec<Value> {
        let (mut reader, mut writer) = self.session.operator_socket();
        let req =
            json!({ "jsonrpc": "2.0", "id": 2, "method": "run.log", "params": { "run": id } });
        writeln!(writer, "{req}").unwrap();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg["id"] == 2 {
                return msg["result"]["entries"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
            }
        }
    }

    /// The text of every log entry, one per line.
    pub fn log_text(&self, id: &str) -> String {
        self.log(id)
            .iter()
            .map(|e| {
                format!(
                    "[{}] {}",
                    e["kind"].as_str().unwrap_or(""),
                    e["text"].as_str().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The open gate a run's session waits on.
    pub fn wait_gate(&self, id: &str) -> String {
        let run = self.wait_run(id, |r| {
            r["session"].is_string()
                && self.call("session.get", &json!({ "session": r["session"] }))["waitingOn"]
                    .is_string()
        });
        self.call("session.get", &json!({ "session": run["session"] }))["waitingOn"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub fn task_view(&self, id: &str) -> Value {
        self.call("task.get", &json!({ "project": "p", "id": id }))
    }
}
