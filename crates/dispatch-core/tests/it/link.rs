//! Phase 5: two of your machines share a project. Two cores in separate
//! sessions joined by a pipe are two machines as far as the link can tell;
//! stopping the home core cuts the link.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use terminals::platform::Canonical as _;

use serde_json::{Value, json};

use crate::common::{BIN, Session};

/// Two cores, `home` and `away`. Away reaches home through a pipe that only
/// connects while `flag` exists, so a test can cut the link while both cores
/// keep working.
pub struct Pair {
    pub home: Session,
    pub away: Session,
    pub home_folder: tempfile::TempDir,
    pub away_folder: tempfile::TempDir,
    flag: std::path::PathBuf,
}

fn json_out(cmd: &mut Command) -> Value {
    let out = cmd.arg("--json").output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

impl Pair {
    pub fn new() -> Pair {
        Pair::over("exec $CONNECT")
    }

    /// A pair whose pipe runs what is sent to the home through the shell
    /// command `there` and its answers through `back`. When either ends, or
    /// the home does, so does the pipe. `$AWAY` is a folder to write in.
    pub fn through(there: &str, back: &str) -> Pair {
        Pair::over(&format!(
            r#"p="$AWAY/pipe.$$"; mkfifo "$p.in" "$p.out"; exec 3<&0;
            {{ {there}; }} <&3 >"$p.in" & a=$!; $CONNECT <"$p.in" >"$p.out" & b=$!;
            {{ {back}; }} <"$p.out"; kill $a $b"#
        ))
    }

    fn over(pipe: &str) -> Pair {
        let home = Session::new();
        let mut away = Session::new();
        away.name = "away".into();
        let home_folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
        let away_folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
        let flag = away.home.path().join("link-up");
        std::fs::write(&flag, "").unwrap();
        let pair = Pair {
            home,
            away,
            home_folder,
            away_folder,
            flag,
        };
        pair.on_home(&[
            "project",
            "add",
            pair.home_folder.path().to_str().unwrap(),
            "--name",
            "shared",
        ]);
        // The pipe: the home core's `connect`, which never starts a core.
        let home_dir = pair.home.home.path().to_str().unwrap().to_owned();
        let script = format!(
            "test -e '{}' || exit 1; AWAY='{}'; \
             CONNECT='env DISPATCH_SESSION=test DISPATCH_CORE_HOME={home_dir} {BIN} connect --no-start'; {pipe}",
            pair.flag.display(),
            pair.away.home.path().display()
        );
        let mut add = pair.away.command();
        add.args(["machine", "add", "homebox"]);
        for word in ["sh", "-c", &script] {
            add.args(["--command", word]);
        }
        json_out(&mut add);
        pair.wait_for_link("up");
        pair.on_away(&[
            "project",
            "link",
            "--machine",
            "homebox",
            "--project",
            "shared",
            "--path",
            pair.away_folder.path().to_str().unwrap(),
        ]);
        pair
    }

    pub fn on_home(&self, args: &[&str]) -> Value {
        json_out(
            self.home
                .command()
                .current_dir(self.home_folder.path())
                .args(args),
        )
    }

    pub fn on_away(&self, args: &[&str]) -> Value {
        json_out(
            self.away
                .command()
                .current_dir(self.away_folder.path())
                .args(args),
        )
    }

    fn wait_for_link(&self, state: &str) {
        wait_until(&format!("homebox to be {state}"), || {
            self.on_away(&["machine", "list"])["machines"][0]["status"]["state"] == state
        });
    }

    /// Titles and statuses, in id order, as each machine shows them.
    fn board(&self, away: bool) -> Vec<(String, String, String)> {
        let list = if away {
            self.on_away(&["task", "list", "--all"])
        } else {
            self.on_home(&["task", "list", "--all"])
        };
        list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["id"].as_str().unwrap().to_owned(),
                    t["fields"]["title"].as_str().unwrap().to_owned(),
                    t["fields"]["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    pub fn wait_same_board(&self) {
        wait_until("both machines to show the same board", || {
            self.board(true) == self.board(false)
        });
    }

    /// Cut the link: no new pipe connects, and restarting the home core
    /// closes the open one. Both cores keep working.
    pub fn cut(&self) {
        std::fs::remove_file(&self.flag).unwrap();
        json_out(self.home.command().args(["core", "restart"]));
        self.wait_for_link("down");
    }

    /// Let the pipe connect again, without waiting for it to be up.
    pub fn reconnect(&self) {
        std::fs::write(&self.flag, "").unwrap();
    }

    pub fn restore(&self) {
        self.reconnect();
        self.wait_for_link("up");
    }
}

pub fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_mins(1);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn id_of(created: &Value) -> String {
    created["task"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_dropped_pipe_reconnects_by_itself_and_says_so() {
    let pair = Pair::new();
    json_out(pair.home.command().args(["core", "stop"]));
    pair.wait_for_link("down");
    // The link may say `down` a moment before it records why.
    crate::common::wait_for(|| {
        pair.on_away(&["machine", "list"])["machines"][0]["status"]["error"].is_string()
    });
    // Any command starts the home core again; the link finds it by itself.
    pair.on_home(&["project", "list"]);
    pair.wait_for_link("up");
}

#[test]
fn two_cores_editing_one_board_end_with_the_same_board() {
    let pair = Pair::new();
    let a = id_of(&pair.on_home(&["task", "create", "from home"]));
    let b = id_of(&pair.on_away(&["task", "create", "from away"]));
    pair.on_away(&["task", "set", &a, "--status", "ready"]);
    pair.on_home(&["task", "set", &b, "--status", "working"]);
    pair.wait_same_board();
    let board = pair.board(false);
    assert_eq!(board.len(), 2);
    assert!(board.contains(&(a, "from home".into(), "ready".into())));
    assert!(board.contains(&(b, "from away".into(), "working".into())));
}

#[test]
fn edits_made_while_the_link_is_down_arrive_in_order_and_show_at_once() {
    let pair = Pair::new();
    let id = id_of(&pair.on_home(&["task", "create", "notes"]));
    pair.wait_same_board();
    pair.cut();
    for n in 1..=5 {
        pair.on_away(&["task", "comment", &id, &format!("offline {n}")]);
    }
    let shown = pair.on_away(&["task", "get", &id]);
    assert_eq!(shown["pending"], true, "not yet synced");
    assert_eq!(
        shown["records"].as_array().unwrap().len(),
        5,
        "the local view shows them at once"
    );

    pair.restore();
    wait_until("the comments to reach the home", || {
        pair.on_home(&["task", "get", &id])["records"]
            .as_array()
            .unwrap()
            .len()
            == 5
    });
    let at_home: Vec<Value> = pair.on_home(&["task", "get", &id])["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["entry"].clone())
        .collect();
    assert_eq!(
        at_home,
        (1..=5)
            .map(|n| json!(format!("offline {n}")))
            .collect::<Vec<_>>()
    );
    wait_until("the pending mark to clear", || {
        pair.on_away(&["task", "get", &id])["pending"] == false
    });
}

#[test]
fn an_offline_edit_that_lost_is_dropped_and_leaves_a_note_naming_what_won() {
    let pair = Pair::new();
    let created = pair.on_home(&["task", "create", "t-9", "--status", "ready"]);
    let id = id_of(&created);
    let rev = created["task"]["revs"]["status"]
        .as_u64()
        .unwrap()
        .to_string();
    let base = format!(r#"{{"status":{rev}}}"#);
    pair.wait_same_board();
    pair.cut();
    // Away, offline, moves it to review against the rev it saw.
    pair.on_away(&["task", "set", &id, "--status", "review", "--base", &base]);
    assert_eq!(
        pair.on_away(&["task", "get", &id])["fields"]["status"],
        "review"
    );
    // Meanwhile at home, someone moves it on first.
    pair.on_home(&["task", "set", &id, "--status", "landed", "--base", &base]);
    pair.restore();
    wait_until("the home's answer to reach away", || {
        let shown = pair.on_away(&["task", "get", &id]);
        shown["fields"]["status"] == "landed" && shown["pending"] == false
    });
    let records = pair.on_home(&["task", "get", &id])["records"].clone();
    let note = records[0]["entry"].as_str().unwrap();
    assert!(note.contains(r#"status = "landed""#), "{note}");
    assert_eq!(records[0]["actor"], "system:link");
}

#[test]
fn an_offline_claim_that_is_refused_warns_and_changes_nothing_else() {
    let pair = Pair::new();
    let id = id_of(&pair.on_home(&["task", "create", "contested"]));
    pair.wait_same_board();
    pair.cut();
    let claim = pair.on_away(&["task", "claim", &id, "--holder", "away-run"]);
    assert_eq!(
        claim["holder"], "away-run",
        "unconfirmed, but held here for now"
    );
    pair.on_home(&["task", "claim", &id, "--holder", "home-run"]);
    pair.restore();
    wait_until("the refused claim to settle", || {
        pair.on_away(&["task", "get", &id])["pending"] == false
    });
    let note = pair.on_home(&["task", "get", &id])["records"][0]["entry"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(note.contains("`home-run` holds the task"), "{note}");
}

/// Send many commands to a core through one `connect`, so a long log is
/// quick to make.
pub fn many_comments(session: &Session, folder: &Path, id: &str, count: usize) {
    let mut child = session
        .command()
        .current_dir(folder)
        .args(["connect"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let project = folder.canonical().unwrap().to_str().unwrap().to_owned();
    let mut stdin = child.stdin.take().unwrap();
    for n in 0..count {
        let req = json!({ "jsonrpc": "2.0", "id": n, "method": "task.comment",
                          "params": { "project": project, "id": id, "text": format!("c{n}") } });
        writeln!(stdin, "{req}").unwrap();
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn a_core_that_was_away_for_a_long_time_catches_up_from_a_snapshot() {
    let pair = Pair::new();
    let id = id_of(&pair.on_home(&["task", "create", "busy"]));
    pair.wait_same_board();
    pair.cut();
    many_comments(&pair.home, pair.home_folder.path(), &id, 2100);
    pair.restore();
    wait_until("away to catch up", || {
        pair.on_away(&["task", "get", &id])["records"]
            .as_array()
            .unwrap()
            .len()
            == 2100
    });
}

#[test]
fn after_moving_the_home_both_machines_agree_and_nothing_is_lost() {
    let pair = Pair::new();
    let before = id_of(&pair.on_home(&["task", "create", "made before the move"]));
    pair.wait_same_board();
    pair.on_away(&["task", "comment", &before, "from away, before"]);
    wait_until("the comment to reach the home", || {
        pair.on_home(&["task", "get", &before])["records"]
            .as_array()
            .unwrap()
            .len()
            == 1
    });
    // The home must be able to reach the machine taking over.
    let away_dir = pair.away.home.path().to_str().unwrap().to_owned();
    let mut add = pair.home.command();
    add.args(["machine", "add", "awaybox"]);
    for word in [
        "env",
        "DISPATCH_SESSION=away",
        &format!("DISPATCH_CORE_HOME={away_dir}"),
        BIN,
        "connect",
        "--no-start",
    ] {
        add.args(["--command", word]);
    }
    json_out(&mut add);
    wait_until("home to reach away", || {
        pair.on_home(&["machine", "list"])["machines"][0]["status"]["state"] == "up"
    });

    let moved = pair.on_away(&["project", "home", "--here"]);
    assert!(moved.get("machine").is_none(), "away is home now: {moved}");
    assert_eq!(pair.on_home(&["project", "home"])["machine"], "awaybox");

    // The old home's edits now go to the new home and come back.
    let after = id_of(&pair.on_home(&["task", "create", "made after the move"]));
    pair.on_away(&["task", "comment", &before, "from away, after"]);
    pair.wait_same_board();
    let board = pair.board(true);
    assert!(
        board.iter().any(|(id, ..)| *id == before) && board.iter().any(|(id, ..)| *id == after)
    );
    wait_until("the comments to agree", || {
        pair.on_home(&["task", "get", &before])["records"]
            == pair.on_away(&["task", "get", &before])["records"]
    });
    assert_eq!(
        pair.on_away(&["task", "get", &before])["records"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_program_started_on_another_machine_runs_there_and_shows_here() {
    let pair = Pair::new();
    let started = pair.on_away(&[
        "terminal",
        "run",
        "--on",
        "homebox",
        "--command",
        "echo remote-hello; sleep 30",
    ]);
    let id = started["id"].as_str().unwrap().to_owned();
    // It runs on the home machine, not here.
    let home_ids: Vec<Value> = pair.on_home(&["terminal", "list"])["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].clone())
        .collect();
    assert!(home_ids.contains(&Value::from(id.clone())), "{home_ids:?}");
    let here = pair.on_away(&["terminal", "list"])["terminals"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(here, 0, "nothing runs on this machine");
    // Every machine's terminals in one list, addressed machine/id.
    let remote = format!("homebox/{id}");
    let all = pair.on_away(&["machine", "terminals"]);
    assert!(
        all["terminals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == remote.as_str()),
        "{all}"
    );
    wait_until("the remote program's output to read here", || {
        pair.on_away(&["terminal", "read", &remote])["screen"]
            .to_string()
            .contains("remote-hello")
    });
    // Reading and editing a file there.
    let file = pair.home_folder.path().join("note.txt");
    let file = file.to_str().unwrap();
    pair.on_away(&[
        "file",
        "write",
        "--on",
        "homebox",
        "--path",
        file,
        "--text",
        "edited from away",
    ]);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "edited from away");
    assert_eq!(
        pair.on_away(&["file", "read", "--on", "homebox", "--path", file])["text"],
        "edited from away"
    );
    pair.on_away(&["terminal", "kill", &remote]);
}
