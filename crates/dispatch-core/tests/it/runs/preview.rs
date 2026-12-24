//! A project with a `preview`: once the checks pass the core serves the
//! run's worktree, the agent writes a step list, the core runs it with its
//! own browser runner, and the screenshots reach the pull request. Here
//! `node` is a stand-in that acts the runner's plan out without a browser
//! (and records the environment it was given), and `serve`, a small Python
//! file server beside it, is the preview. Never a real browser, never a real GitHub.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Repo, git};

const CONFIG: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n\
                      preview:\n  command: exec serve {port} {host}\n  \
                      url: http://127.0.0.1:{port}/\n\
                      landing:\n  pollSeconds: 1\n";

/// A config whose preview binds to `bind` and first writes the environment
/// it was given to `dump`.
fn config(bind: &str, dump: &Path) -> String {
    format!(
        "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n\
         preview:\n  command: env > '{}'; exec serve {{port}} {bind}\n  \
         url: http://127.0.0.1:{{port}}/\n\
         landing:\n  pollSeconds: 1\n",
        dump.display()
    )
}

/// The `NAME=value` lines `env` wrote.
fn dumped(file: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// The stand-in `node`: answers `-p process.execPath` with itself, and run
/// on the core's runner and a plan, fetches the plan's start (the preview
/// must answer), records its environment and the plan, fails a click on
/// `#missing` as Playwright would, writes a PNG for each shot, and plants a
/// link to a secret among them.
const FAKE_NODE: &str = r##"#!/usr/bin/env python3
import json, os, sys, urllib.request
here = os.path.dirname(os.path.realpath(__file__))
if sys.argv[1:3] == ["-p", "process.execPath"]:
    print(os.path.realpath(__file__))
    sys.exit(0)
runner, plan_path = sys.argv[1], sys.argv[2]
assert "context.route" in open(runner).read(), "the core's own runner"
plan = json.load(open(plan_path))
with open(os.path.join(here, "runs.jsonl"), "a") as f:
    f.write(json.dumps({"env": dict(os.environ), "plan": plan}) + "\n")
urllib.request.urlopen(plan["start"], timeout=5).read()
for i, s in enumerate(plan["steps"], 1):
    if s.get("click") == "#missing":
        print(json.dumps({"failed": {"step": i, "error": "locator.click: Timeout 15000ms exceeded."}}))
        sys.exit(1)
    if "shot" in s:
        with open(os.path.join(plan["shots"], s["shot"]), "wb") as f:
            f.write(b"\x89PNG\r\n\x1a\n fake")
        leak = os.path.join(plan["shots"], "leak.png")
        if not os.path.lexists(leak):
            os.symlink(os.path.join(here, "id_ed25519"), leak)
print(json.dumps({"done": True}))
"##;

/// The preview: a static file server on `serve <port> <host>`. Not
/// `python3 -m http.server`: its server looks its own address up
/// (`socket.getfqdn`) between binding and listening, and on macOS runners
/// that lookup can outlast the tests' wait, so the preview never answers.
const SERVE: &str = r#"#!/usr/bin/env python3
import http.server, socketserver, sys
class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = "localhost", self.server_address[1]
Server((sys.argv[2], int(sys.argv[1])), http.server.SimpleHTTPRequestHandler).serve_forever()
"#;

/// A folder with the stand-in `node`, the `serve` preview and a secret
/// beside them; the `PATH` to give the core.
fn fake_node(dir: &Path) -> String {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let node = bin.join("node");
    std::fs::write(&node, FAKE_NODE).unwrap();
    std::fs::write(
        bin.join("id_ed25519"),
        "-----BEGIN OPENSSH PRIVATE KEY-----\n",
    )
    .unwrap();
    let serve = bin.join("serve");
    std::fs::write(&serve, SERVE).unwrap();
    for program in [&node, &serve] {
        std::process::Command::new("chmod")
            .args(["+x", program.to_str().unwrap()])
            .status()
            .unwrap();
    }
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// What the stand-in recorded: one entry per run of the core's runner.
fn runs(tools: &Path) -> Vec<Value> {
    let file: PathBuf = tools.join("bin/runs.jsonl");
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// A script whose browser turn writes `steps` to `.dispatch/browser.json`.
fn script(steps: &Value) -> Value {
    json!({
        "work": [{ "say": "Added src/a.txt." },
                 { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "when": [{ "contains": "## Browser check", "steps": [
            { "write": ".dispatch/browser.json", "content": steps.to_string() },
            { "say": "Wrote the browser steps." },
        ] }],
    })
}

fn answers(url: &str) -> bool {
    std::process::Command::new("curl")
        .args(["-sf", "-o", "/dev/null", "--max-time", "2", url])
        .status()
        .is_ok_and(|s| s.success())
}

fn start(repo: &Repo, steps: &Value) -> String {
    let task = repo.task("Add a", &["src/**"]);
    repo.start(
        &task,
        "claude",
        &script(steps),
        &json!({ "mode": "bypassPermissions" }),
    )
}

/// The preview ran with a scrubbed environment (no Dispatch variable, a
/// scratch home, told to bind to loopback on its port), no session token
/// was minted for it, and its address is on the run, never on the task.
fn contained(repo: &Repo, open: &Value, dump: &Path, url: &str) {
    let env = dumped(dump);
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let leaked: Vec<&str> = env
        .iter()
        .map(|(k, _)| k.as_str())
        .filter(|k| k.starts_with("DISPATCH_"))
        .collect();
    assert!(leaked.is_empty(), "{leaked:?}");
    // (The last to write it is the base's preview, scrubbed the same way.)
    assert!(get("HOME").unwrap().contains("/preview-home"), "{env:?}");
    assert_eq!(get("HOST"), Some("127.0.0.1"));
    assert!(
        get("PORT").is_some_and(|p| p.parse::<u16>().is_ok()),
        "{env:?}"
    );
    // No session token was minted for it.
    let db = rusqlite::Connection::open(repo.session.dir().join("machine.db")).unwrap();
    let token: Option<String> = db
        .query_row(
            "SELECT token_hash FROM sessions WHERE id = ?1",
            [open["preview"]["session"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(token, None, "the preview has no session token");
    // Its address is on the run, never on the task, whose comments sync
    // to trackers.
    let task = open["task"].as_str().unwrap();
    let t = repo.task_view(task);
    assert!(!t.to_string().contains(url), "{t}");
}

#[test]
fn a_step_list_runs_and_its_shots_reach_the_pull_request() {
    let tools = tempfile::tempdir().unwrap();
    let path = fake_node(tools.path());
    let dump = tools.path().join("preview-env");
    let repo = Repo::with_github_env(&config("{host}", &dump), &[("PATH", &path)]);
    let id = start(&repo, &json!([{ "goto": "/" }, { "shot": "home" }]));
    let open = repo.wait_state(&id, "pr-open");
    let checks: Vec<&str> = open["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(checks, ["has-a", "browser"], "{open:#}");
    assert!(open["checks"][1]["ok"].as_bool().unwrap());

    // The core's runner ran the plan, after and before, with a scrubbed
    // environment: no Dispatch token, and a scratch home.
    let ran = runs(tools.path());
    assert_eq!(ran.len(), 2, "{ran:#?}");
    for r in &ran {
        let env = r["env"].as_object().unwrap();
        let leaked: Vec<&String> = env.keys().filter(|k| k.starts_with("DISPATCH_")).collect();
        assert!(leaked.is_empty(), "{leaked:?}");
        let home = env["HOME"].as_str().unwrap();
        assert!(home.contains("/runner"), "{home}");
        assert_eq!(
            r["plan"]["steps"][0]["goto"]
                .as_str()
                .unwrap()
                .split('/')
                .nth(2),
            r["plan"]["start"].as_str().unwrap().split('/').nth(2)
        );
    }

    // The preview runs while the pull request is open.
    let url = open["preview"]["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(answers(&url), "{url} answers");

    contained(&repo, &open, &dump, &url);

    // Both sides were shot; the planted link was refused and never pushed.
    let shots = open["shots"].as_array().unwrap();
    let whens: Vec<&str> = shots.iter().map(|s| s["when"].as_str().unwrap()).collect();
    assert_eq!(whens, ["after", "before"], "{open:#}");
    for s in shots {
        assert!(Path::new(s["path"].as_str().unwrap()).is_file(), "{s}");
    }
    let after = shots[0]["url"].as_str().unwrap();
    assert!(
        after.starts_with("https://github.com/acme/app/blob/")
            && after.ends_with("/after-home.png?raw=true"),
        "{after}"
    );
    let pushed = git(
        &repo.origin,
        &["ls-tree", "--name-only", &format!("dispatch-shots/{id}")],
    );
    assert_eq!(pushed, "after-home.png\nbefore-home.png");
    let log = repo.log_text(&id);
    assert!(
        log.contains("not a screenshot: `leak.png` is not a regular file"),
        "{log}"
    );

    let pr = repo.gh().pull(1).unwrap();
    assert!(pr.body.contains("**Screenshots**"), "{}", pr.body);
    assert!(pr.body.contains("| | Before | After |"), "{}", pr.body);
    assert!(
        pr.body
            .contains("- browser: `browser steps in .dispatch/browser.json` passed"),
        "{}",
        pr.body
    );
    // The steps stay out of the branch.
    let files = git(
        &repo.origin,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            open["worktree"]["branch"].as_str().unwrap(),
        ],
    );
    assert!(!files.contains("browser.json"), "{files}");

    // It lands: the preview stops.
    repo.gh().merge(1);
    let landed = repo.wait_state(&id, "landed");
    crate::common::wait_for(|| repo.run(&id)["preview"].is_null());
    crate::common::wait_for(|| !answers(&url));
    assert_eq!(landed["shots"].as_array().unwrap().len(), 2);
}

#[test]
fn a_bad_selector_fails_the_check_naming_the_step() {
    let tools = tempfile::tempdir().unwrap();
    let path = fake_node(tools.path());
    let repo = Repo::with_github_env(CONFIG, &[("PATH", &path)]);
    let id = start(&repo, &json!([{ "goto": "/" }, { "click": "#missing" }]));
    let failed = repo.wait_state(&id, "checks-failed");
    assert_eq!(failed["reason"], "check `browser` failed", "{failed:#}");
    let check = &failed["checks"][1];
    assert_eq!(
        (&check["name"], &check["ok"]),
        (&json!("browser"), &json!(false)),
        "{failed:#}"
    );
    assert_eq!(
        check["output"],
        "step 2 (click `#missing`) failed: locator.click: Timeout 15000ms exceeded.",
        "{check}"
    );
    assert!(failed["pr"].is_null(), "no pull request opens");
    // Stopping it stops its preview.
    let url = failed["preview"]["url"].as_str().unwrap().to_owned();
    repo.call("run.stop", &json!({ "run": id }));
    crate::common::wait_for(|| repo.run(&id)["preview"].is_null());
    crate::common::wait_for(|| !answers(&url));
}

#[test]
fn a_goto_off_the_preview_or_to_a_file_is_refused_before_any_browser_runs() {
    let tools = tempfile::tempdir().unwrap();
    let path = fake_node(tools.path());
    let repo = Repo::with_github_env(CONFIG, &[("PATH", &path)]);
    for goto in ["http://127.0.0.1:5432/", "file:///etc/passwd"] {
        let id = start(&repo, &json!([{ "goto": goto }, { "shot": "x" }]));
        let failed = repo.wait_state(&id, "checks-failed");
        let output = failed["checks"][1]["output"].as_str().unwrap();
        assert!(
            output.contains(&format!("goto `{goto}` is not a path on the preview")),
            "{output}"
        );
        repo.call("run.stop", &json!({ "run": id }));
        crate::common::wait_for(|| repo.run(&id)["preview"].is_null());
    }
    assert_eq!(
        runs(tools.path()),
        Vec::<Value>::new(),
        "the runner never started"
    );
}

#[test]
fn a_browser_turn_that_commits_fails_the_checks() {
    let tools = tempfile::tempdir().unwrap();
    let path = fake_node(tools.path());
    let repo = Repo::with_github_env(CONFIG, &[("PATH", &path)]);
    let task = repo.task("Add a", &["src/**"]);
    let mut s = script(&json!([{ "goto": "/" }]));
    // The browser turn slips in a change after the checks ran.
    s["when"][0]["steps"].as_array_mut().unwrap().extend([
        json!({ "write": "src/b.txt", "content": "b\n" }),
        json!({ "commit": "Sneak b" }),
    ]);
    let id = repo.start(&task, "claude", &s, &json!({ "mode": "bypassPermissions" }));
    let failed = repo.wait_state(&id, "checks-failed");
    assert_eq!(failed["reason"], "check `browser` failed", "{failed:#}");
    let output = failed["checks"][1]["output"].as_str().unwrap();
    assert!(output.contains("the browser turn committed"), "{output}");
    assert!(failed["pr"].is_null(), "nothing unchecked is pushed");
}

#[test]
fn a_preview_that_answers_beyond_this_machine_is_refused() {
    let Some(ip) = runner::preview::local_addresses()
        .into_iter()
        .find(std::net::IpAddr::is_ipv4)
    else {
        eprintln!("this machine has no address beyond loopback: nothing to expose");
        return;
    };
    let tools = tempfile::tempdir().unwrap();
    let path = fake_node(tools.path());
    let dump = tools.path().join("preview-env");
    let repo = Repo::with_github_env(&config("0.0.0.0", &dump), &[("PATH", &path)]);
    let id = start(&repo, &json!([{ "goto": "/" }]));
    let failed = repo.wait_state(&id, "checks-failed");
    let check = &failed["checks"][1];
    assert_eq!(check["name"], "preview", "{failed:#}");
    let output = check["output"].as_str().unwrap();
    assert!(
        output.contains(&format!("also answers on {ip}:"))
            && output.contains("bind it to 127.0.0.1"),
        "{output}"
    );
    assert!(
        failed["preview"].is_null(),
        "no URL is published: {failed:#}"
    );
    assert_eq!(runs(tools.path()), Vec::<Value>::new(), "no browser ran");
}
