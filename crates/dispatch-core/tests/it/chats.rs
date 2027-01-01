//! Past Claude Code chats brought into Dispatch and carried on, against a
//! made-up home folder and a stand-in for `claude` that never calls a model.

use std::path::{Path, PathBuf};
use terminals::platform::Canonical as _;

use serde_json::{Value, json};

use crate::common::{Session, wait_for};

/// Answers `agents --json` with `open.json`; anything else is a chat being
/// carried on, which it writes down and stays in.
const CLAUDE: &str = r#"#!/bin/sh
if [ "$1" = agents ]; then cat "$HOME/open.json" 2>/dev/null || echo '[]'; exit 0; fi
printf '%s\n' "$*" >> "$HOME/started"
pwd -P > "$HOME/where"
exec sleep 1000
"#;

struct Mac {
    session: Session,
    home: PathBuf,
    repo: PathBuf,
}

fn say(who: &str, text: &str, cwd: &Path) -> Value {
    json!({ "type": who, "cwd": cwd, "entrypoint": "cli",
            "message": { "content": [{ "type": "text", "text": text }] } })
}

impl Mac {
    fn new() -> Mac {
        let mut session = Session::new();
        let base = session.home.path().canonical().unwrap();
        let (home, repo) = (base.join("me"), base.join("shop"));
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(bin.join("claude"), CLAUDE).unwrap();
        terminals::platform::make_executable(&bin.join("claude")).unwrap();
        // Some systems' login shells start PATH over.
        std::fs::write(
            home.join(".profile"),
            "PATH=\"$HOME/.local/bin:$PATH\"; export PATH\n",
        )
        .unwrap();
        session
            .env
            .push(("HOME".into(), home.display().to_string()));
        session
            .env
            .push(("CLAUDE_CONFIG_DIR".into(), String::new()));
        Mac {
            session,
            home,
            repo,
        }
    }

    fn transcript(&self, id: &str) -> PathBuf {
        self.home.join(format!(".claude/projects/-shop/{id}.jsonl"))
    }

    fn chat(&self, id: &str, lines: &[Value]) {
        let path = self.transcript(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(path, text.join("\n") + "\n").unwrap();
    }

    fn call(&self, method: &str, params: &Value) -> Value {
        self.session
            .run_json(&["call", method, &params.to_string()])
    }

    fn refused(&self, method: &str, params: &Value) -> String {
        let out = self.session.run(&["call", method, &params.to_string()]);
        assert!(!out.status.success(), "{method} should have been refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn started(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.home.join("started")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }
}

#[test]
fn an_import_is_listed_once_read_back_and_forgotten() {
    let mac = Mac::new();
    mac.chat("a1", &[say("user", "Fix the login loop", &mac.repo)]);
    mac.chat("b2", &[say("user", "Something else", &mac.repo)]);
    let done = mac.call("chat.import", &json!({ "chats": ["a1", "nope"] }));
    assert_eq!(done["chats"][0]["title"], "Fix the login loop");
    assert_eq!(done["missing"], json!(["nope"]));
    mac.call("chat.import", &json!({ "chats": ["a1", "a1"] }));

    let listed = mac.call("chat.imported", &json!({}));
    assert_eq!(listed["chats"].as_array().unwrap().len(), 1);
    assert_eq!(listed["chats"][0]["folder"], mac.repo.to_str().unwrap());
    let found = mac.call("chat.search", &json!({ "mine": true }));
    let imported = |id: &str| {
        let chats = found["chats"].as_array().unwrap();
        chats.iter().find(|c| c["id"] == id).unwrap()["imported"].clone()
    };
    assert_eq!(imported("a1"), true);
    assert_eq!(imported("b2"), Value::Null);

    mac.call("chat.forget", &json!({ "chat": "a1" }));
    assert_eq!(
        mac.call("chat.imported", &json!({}))["chats"],
        json!([]),
        "it is out of Dispatch"
    );
    assert!(mac.transcript("a1").is_file(), "Claude Code's own stays");
    assert!(!mac.session.dir().join("chats/a1.jsonl").exists());
    mac.refused("chat.forget", &json!({ "chat": "../../a1" }));

    // With only the copy left, forgetting gives it back to Claude Code.
    mac.call("chat.import", &json!({ "chats": ["a1"] }));
    let said = std::fs::read(mac.transcript("a1")).unwrap();
    std::fs::remove_file(mac.transcript("a1")).unwrap();
    mac.call("chat.forget", &json!({ "chat": "a1" }));
    assert_eq!(std::fs::read(mac.transcript("a1")).unwrap(), said);
}

#[test]
fn what_is_said_in_an_import_later_is_here_too_and_outlives_claude_codes_own() {
    let mac = Mac::new();
    let first = say("user", "Fix the login loop", &mac.repo);
    mac.chat("a1", std::slice::from_ref(&first));
    mac.call("chat.import", &json!({ "chats": ["a1"] }));
    // Timestamps of a file written twice at once can be the same.
    std::thread::sleep(std::time::Duration::from_millis(20));
    mac.chat(
        "a1",
        &[
            first,
            say("assistant", "The cookie was dropped.", &mac.repo),
        ],
    );
    mac.call("chat.imported", &json!({}));

    // Claude Code deletes a transcript a month after its last word.
    std::fs::remove_file(mac.transcript("a1")).unwrap();
    let read = mac.call("chat.read", &json!({ "chat": "a1" }));
    assert_eq!(read["messages"][1]["text"], "The cookie was dropped.");
    assert_eq!(
        mac.call("chat.imported", &json!({}))["chats"][0]["id"],
        "a1"
    );

    // Carried on, it is put back where Claude Code looks for it.
    mac.call("chat.continue", &json!({ "chat": "a1" }));
    wait_for(|| mac.started() == ["--resume a1"]);
    let back = std::fs::read_to_string(mac.transcript("a1")).unwrap();
    assert!(back.contains("The cookie was dropped."));
}

#[test]
fn a_chat_goes_on_in_its_folder_and_only_once() {
    let mac = Mac::new();
    let gone = mac.repo.join(".claude/worktrees/x");
    mac.chat("a1", &[say("user", "Fix the login loop", &gone)]);
    let first = mac.call("chat.continue", &json!({ "chat": "a1" }));
    assert_eq!(first["already"], false);
    assert_eq!(
        first["folder"],
        mac.repo.to_str().unwrap(),
        "the worktree is gone, so its repository"
    );
    let again = mac.call("chat.continue", &json!({ "chat": "a1" }));
    assert_eq!(again["terminal"], first["terminal"]);
    assert_eq!(again["already"], true);
    // Away from its folder, Claude Code is given the transcript itself.
    let resumed = format!("--resume {}", mac.transcript("a1").display());
    wait_for(|| mac.started() == [resumed.as_str()]);
    wait_for(|| {
        std::fs::read_to_string(mac.home.join("where"))
            .is_ok_and(|w| w.trim() == mac.repo.to_str().unwrap())
    });
    let t = mac.call("terminal.get", &json!({ "terminal": first["terminal"] }));
    assert_eq!(t["name"], "Fix-the-login-loop");

    // Once it is closed there, it starts again.
    mac.call("terminal.kill", &json!({ "terminal": first["terminal"] }));
    wait_for(|| {
        let next = mac.call("chat.continue", &json!({ "chat": "a1" }));
        next["terminal"] != first["terminal"]
    });
    assert!(
        mac.refused("chat.continue", &json!({ "chat": "a1;x" }))
            .contains("no chat")
    );
}

#[test]
fn an_import_names_its_live_session() {
    let mac = Mac::new();
    mac.chat("a1", &[say("user", "Fix the login loop", &mac.repo)]);
    mac.call("chat.import", &json!({ "chats": ["a1"] }));
    let session = || mac.call("chat.imported", &json!({}))["chats"][0]["session"].clone();
    assert_eq!(session(), Value::Null);
    // Claude Code in a window of its own joins with the chat's id as its key.
    let join = json!({ "client": "claude-code", "key": "a1", "cwd": mac.repo });
    let joined = mac.call("session.join", &join);
    assert_eq!(session(), joined["session"]["id"]);
    let went_on = mac.call("chat.continue", &json!({ "chat": "a1" }));
    assert_eq!(session(), went_on["terminal"], "the terminal it goes on in");
}

#[test]
fn a_chat_open_in_another_program_is_not_started_beside_it() {
    let mac = Mac::new();
    mac.chat("a1", &[say("user", "Fix the login loop", &mac.repo)]);
    let me = std::process::id();
    let open = json!([{ "pid": me, "sessionId": "a1", "cwd": mac.repo, "kind": "interactive" }]);
    std::fs::write(mac.home.join("open.json"), open.to_string()).unwrap();
    let told = mac.call("chat.continue", &json!({ "chat": "a1" }));
    assert_eq!(told["terminal"], Value::Null);
    assert_eq!(told["elsewhere"]["pid"], me);
    assert_eq!(mac.started(), [""; 0]);

    // A copy may go on beside it.
    let copy = mac.call("chat.continue", &json!({ "chat": "a1", "fork": true }));
    assert!(copy["terminal"].is_string());
    wait_for(|| mac.started() == ["--resume a1 --fork-session"]);
}

#[test]
fn a_chat_open_in_one_of_dispatchs_own_terminals_is_shown_there() {
    let mac = Mac::new();
    mac.chat("a1", &[say("user", "Fix the login loop", &mac.repo)]);
    let t = mac.call(
        "terminal.run",
        &json!({ "argv": ["/bin/sh", "-c", "sleep 1000; :"] }),
    );
    let open = json!([{ "pid": t["pid"], "sessionId": "a1", "cwd": mac.repo }]);
    std::fs::write(mac.home.join("open.json"), open.to_string()).unwrap();
    let shown = mac.call("chat.continue", &json!({ "chat": "a1" }));
    assert_eq!(shown["terminal"], t["id"]);
    assert_eq!(shown["already"], true);
    assert_eq!(mac.started(), [""; 0]);
}

#[test]
fn without_claude_code_it_says_so() {
    let mac = Mac::new();
    mac.chat("a1", &[say("user", "Hi", &mac.repo)]);
    std::fs::remove_file(mac.home.join(".local/bin/claude")).unwrap();
    // This machine may have a real one; the test's own PATH has none.
    std::fs::write(
        mac.home.join(".profile"),
        "PATH=/usr/bin:/bin; export PATH\n",
    )
    .unwrap();
    let said = mac.refused("chat.continue", &json!({ "chat": "a1" }));
    assert!(said.contains("Claude Code is not installed"), "{said}");
}
