//! A core that comes back online sends what it queued in a few calls, and
//! the home ends up exactly as when each change had its own.

use serde_json::{Value, json};

use crate::fake_server::FakeServer;
use crate::link::{Pair, id_of, many_comments, wait_until};
use crate::server;

/// Keep each line sent to the home, one file per test.
const COUNTED: &str = r#"tee -a "$AWAY/wire""#;

/// A home from before `link.submitMany`: it is asked for another name.
const OLDER: &str = r#"tee -a "$AWAY/wire" | while IFS= read -r l; do case "$l" in
    *link.submitMany*) l="${l%%submitMany*}submitNone${l#*submitMany}";; esac;
    printf '%s\n' "$l"; done"#;

/// How many times the home was asked for `method`.
fn asked(pair: &Pair, method: &str) -> usize {
    std::fs::read_to_string(pair.away.home.path().join("wire"))
        .unwrap()
        .matches(&format!("\"method\":\"{method}\""))
        .count()
}

fn project_id(pair: &Pair) -> String {
    pair.on_home(&["project", "list"])["projects"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Call a method on the home core.
fn call_home(pair: &Pair, method: &str, params: &Value) -> Value {
    pair.on_home(&["call", method, &params.to_string()])
}

/// The home's log: each entry's id and command.
fn log(pair: &Pair) -> Vec<(String, Value)> {
    let hello = call_home(
        pair,
        "link.hello",
        &json!({ "project": project_id(pair), "after": 0 }),
    );
    hello["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["cid"].as_str().unwrap().to_owned(), e["command"].clone()))
        .collect()
}

/// The comments on a task at the home, in order.
fn comments(pair: &Pair, id: &str) -> Vec<String> {
    pair.on_home(&["task", "get", id])["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["entry"].as_str().unwrap().to_owned())
        .collect()
}

fn numbered(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("c{n}")).collect()
}

fn settled(pair: &Pair, id: &str) {
    wait_until("the queue to empty", || {
        pair.on_away(&["task", "get", id])["pending"] == false
    });
}

/// A pair with one task both sides hold and `count` comments queued away.
fn queued(there: &str, back: &str, count: usize) -> (Pair, String) {
    let pair = Pair::through(there, back);
    let id = id_of(&pair.on_home(&["task", "create", "busy"]));
    pair.wait_same_board();
    pair.cut();
    many_comments(&pair.away, pair.away_folder.path(), &id, count);
    (pair, id)
}

#[test]
fn a_long_queue_goes_in_a_few_calls_in_the_order_made() {
    let (pair, id) = queued(COUNTED, "cat", 200);
    pair.restore();
    settled(&pair, &id);
    assert_eq!(comments(&pair, &id), numbered(200));
    let calls = asked(&pair, "link.submitMany");
    assert!((1..=8).contains(&calls), "{calls} calls for 200 changes");
    assert_eq!(asked(&pair, "link.submit"), 0);
}

#[test]
fn a_home_without_the_method_gets_one_change_per_call() {
    let (pair, id) = queued(OLDER, "cat", 30);
    pair.restore();
    settled(&pair, &id);
    assert_eq!(comments(&pair, &id), numbered(30));
    assert_eq!(asked(&pair, "link.submit"), 30);
    assert_eq!(asked(&pair, "link.submitMany"), 1, "asked once per pipe");
}

#[test]
fn a_link_that_keeps_dropping_loses_and_repeats_nothing() {
    // Each connection dies after some bytes, first of the answers, then of
    // the changes, at another place each time.
    let there = r#"n=$(cat "$AWAY/n" 2>/dev/null || echo 0); echo $((n+1)) > "$AWAY/n";
        if [ -e "$AWAY/drops" ] && [ $((n % 2)) = 1 ]; then dd bs=1 count=$((1500 + n * 1733 % 4000)) 2>/dev/null;
        else cat; fi"#;
    let back = r#"n=$(cat "$AWAY/m" 2>/dev/null || echo 0); echo $((n+1)) > "$AWAY/m";
        if [ -e "$AWAY/drops" ] && [ $((n % 2)) = 0 ]; then dd bs=1 count=$((900 + n * 1733 % 4000)) 2>/dev/null;
        else cat; fi"#;
    let (pair, id) = queued(there, back, 300);
    std::fs::write(pair.away.home.path().join("drops"), "").unwrap();
    let opened = || {
        std::fs::read_to_string(pair.away.home.path().join("n"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap()
    };
    let before = opened();
    pair.reconnect();
    settled(&pair, &id);
    let opened = opened() - before;
    assert!(opened >= 4, "the queue took {opened} connections");
    assert_eq!(comments(&pair, &id), numbered(300));
}

/// Keep each line sent to the home, after a `--` for each connection. While
/// `drop` is there, the network goes down as the fourth run of changes is
/// sent: the home has answered three and never sees that one.
const DROPS_FOURTH: &str = r#"n=0; echo -- >> "$AWAY/wire"; while IFS= read -r l; do
    printf '%s\n' "$l" >> "$AWAY/wire"; case "$l" in *link.submitMany*) n=$((n+1));; esac;
    if [ $n = 4 ] && [ -e "$AWAY/drop" ]; then rm "$AWAY/drop" "$AWAY/link-up"; exit; fi;
    printf '%s\n' "$l"; done"#;

/// The changes sent on each connection since the wire was last emptied, one
/// list of ids per `link.submitMany`.
fn runs(pair: &Pair) -> Vec<Vec<Vec<String>>> {
    let wire = std::fs::read_to_string(pair.away.home.path().join("wire")).unwrap();
    let mut connections = Vec::new();
    for line in wire.lines() {
        if line == "--" {
            connections.push(Vec::new());
            continue;
        }
        let request: Value = serde_json::from_str(line).unwrap();
        if request["method"] == "link.submitMany" {
            let changes = request["params"]["changes"].as_array().unwrap();
            let cids = changes
                .iter()
                .map(|c| c["cid"].as_str().unwrap().to_owned());
            connections.last_mut().unwrap().push(cids.collect());
        }
    }
    connections.retain(|runs| !runs.is_empty());
    connections
}

/// A queue of several runs, one change in it refused, whose link drops
/// midway. `meanwhile` runs while the link is down, given a task at home.
fn dropped_midway(meanwhile: impl FnOnce(&Pair, &str)) {
    let pair = Pair::through(DROPS_FOURTH, "cat");
    let created = pair.on_home(&["task", "create", "busy", "--status", "ready"]);
    let id = id_of(&created);
    let other = id_of(&pair.on_home(&["task", "create", "other"]));
    let rev = created["task"]["revs"]["status"].as_u64().unwrap();
    let base = format!(r#"{{"status":{rev}}}"#);
    pair.wait_same_board();
    pair.cut();
    pair.on_away(&["task", "set", &id, "--title", "renamed"]);
    pair.on_away(&["task", "set", &id, "--status", "review", "--base", &base]);
    many_comments(&pair.away, pair.away_folder.path(), &id, 200);
    pair.on_home(&["task", "set", &id, "--status", "landed", "--base", &base]);

    // At every look, away shows each change once and in order.
    let look = || {
        let shown = pair.on_away(&["task", "get", &id]);
        assert_eq!(shown["fields"]["title"], "renamed");
        let made: Vec<&str> = shown["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["actor"] != "system:link")
            .map(|r| r["entry"].as_str().unwrap())
            .collect();
        assert_eq!(made, numbered(200));
        shown["pending"] == true
    };
    assert!(look());
    let file = |name: &str| pair.away.home.path().join(name);
    std::fs::write(file("wire"), "").unwrap();
    std::fs::write(file("drop"), "").unwrap();
    pair.reconnect();
    wait_until("the link to drop", || {
        assert!(look(), "still queued");
        !file("link-up").exists()
    });
    meanwhile(&pair, &other);
    assert!(look(), "still queued while the link is down");
    pair.reconnect();
    wait_until("the queue to empty", || !look());

    let mut at_home = comments(&pair, &id);
    let note = at_home.iter().position(|c| c.contains("landed")).unwrap();
    at_home.remove(note);
    assert_eq!(at_home, numbered(200), "each once, in the order made");

    let sent = runs(&pair);
    assert_eq!(sent.len(), 2, "two connections sent changes");
    let lost = &sent[0][3];
    let again: Vec<&String> = sent[1].iter().flatten().collect();
    assert_eq!(again[0], &lost[0], "goes on where the link dropped");
    for taken in sent[0][..3].iter().flatten() {
        assert!(
            !again.contains(&taken),
            "{taken} was taken, then sent again"
        );
    }
    assert_eq!(
        pair.on_home(&["task", "get", &id])["fields"]["status"],
        "landed"
    );
}

#[test]
fn a_link_that_drops_midway_goes_on_where_it_was_with_every_change_in_view() {
    dropped_midway(|_, _| {});
}

#[test]
fn a_dropped_queue_goes_on_even_when_a_snapshot_brings_what_the_home_took() {
    // More than the home sends as entries, so none arrives by its own id.
    dropped_midway(|pair, other| {
        many_comments(&pair.home, pair.home_folder.path(), other, 2100);
    });
}

/// Offline edits where one lost to the home, one names a task the home
/// removed, and later ones build on both: the commands in the order the
/// home took them, each with whether it is a note.
fn log_after_refusals(there: &str) -> Vec<Value> {
    let pair = Pair::through(there, "cat");
    let created = pair.on_home(&["task", "create", "contested", "--status", "ready"]);
    let id = id_of(&created);
    let gone = id_of(&pair.on_home(&["task", "create", "gone"]));
    let rev = created["task"]["revs"]["status"].as_u64().unwrap();
    let base = format!(r#"{{"status":{rev}}}"#);
    pair.wait_same_board();
    pair.cut();
    pair.on_away(&["task", "comment", &id, "before"]);
    pair.on_away(&["task", "set", &id, "--status", "review", "--base", &base]);
    pair.on_away(&["task", "comment", &id, "after the lost edit"]);
    pair.on_away(&["task", "comment", &gone, "on a removed task"]);
    pair.on_away(&["task", "set", &id, "--title", "renamed"]);
    pair.on_home(&["task", "set", &id, "--status", "landed", "--base", &base]);
    pair.on_home(&["task", "remove", &gone]);
    pair.restore();
    settled(&pair, &id);
    wait_until("the last edit", || {
        pair.on_home(&["task", "get", &id])["fields"]["title"] == "renamed"
    });
    assert_eq!(
        pair.on_home(&["task", "get", &id])["fields"]["status"],
        "landed"
    );
    log(&pair)
        .into_iter()
        .map(|(cid, command)| {
            let text = command.to_string().replace(&id, "T").replace(&gone, "G");
            json!([cid.starts_with("note:"), text])
        })
        .collect()
}

#[test]
fn refused_changes_leave_the_home_the_same_log_as_one_change_per_call() {
    let many = log_after_refusals(COUNTED);
    let one = log_after_refusals(OLDER);
    assert_eq!(many, one);
    let notes: Vec<usize> = (0..many.len()).filter(|n| many[*n][0] == true).collect();
    assert_eq!(notes.len(), 1, "one note, none for the removed task");
    let after = many[notes[0] + 1][1].as_str().unwrap();
    assert!(after.contains("after the lost edit"), "{after}");
}

#[test]
fn a_run_stops_at_the_first_failure_and_a_change_sent_twice_applies_once() {
    let pair = Pair::new();
    let id = id_of(&pair.on_home(&["task", "create", "busy"]));
    let project = project_id(&pair);
    let change = |cid: &str| {
        json!({ "project": project, "cid": cid, "actor": "human:me",
                "command": { "type": "append", "id": id, "kind": "comment", "entry": cid } })
    };
    let bad = json!({ "project": project, "cid": "x", "actor": "human:me",
                      "command": { "type": "no such command" } });
    let send = |changes: Value| call_home(&pair, "link.submitMany", &json!({ "changes": changes }));
    let first = send(json!([change("a"), change("b"), bad, change("c")]));
    assert_eq!(first["results"].as_array().unwrap().len(), 2);
    assert_eq!(first["error"]["data"]["kind"], "invalid_params", "{first}");
    assert_eq!(comments(&pair, &id), ["a", "b"], "c did not overtake");

    // The answer was lost, so all are sent again, one of them twice.
    let again = send(json!([change("a"), change("b"), change("c"), change("c")]));
    assert_eq!(again["results"][0], first["results"][0], "the same answer");
    assert_eq!(again["results"].as_array().unwrap().len(), 4);
    call_home(&pair, "link.submit", &change("c"));
    assert_eq!(comments(&pair, &id), ["a", "b", "c"]);
}

/// Queue comments on a device while its server refuses the team's list,
/// let them go, and wait until a teammate has them all.
fn sealed_queue(server: &FakeServer, takes_many: bool, count: usize) -> (u32, u32) {
    server.with(|s| s.takes_many = takes_many);
    let f = server::found_and_share(server);
    let bob = server::join_bob(server, &f.alice, &f.team, &f.sealed);
    let id = f.alice.run(&["task", "list"])["tasks"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let busy = kernel::rpc::RpcError::conflict("not now").to_json();
    let asked = server.with(|s| {
        s.refuse.insert("team.roster".into(), busy);
        s.rosters.len()
    });
    // A sync that had its list already would still send: once each link has
    // been turned away, none does.
    wait_until("both links to be held", || {
        let links = server.with(|s| s.rosters[asked..].iter().map(|r| r.0).collect::<Vec<_>>());
        links.iter().any(|l| *l != links[0])
    });
    let calls = || {
        (
            server.calls("sealed.submitMany"),
            server.calls("sealed.submit"),
        )
    };
    let before = calls();
    many_comments(&f.alice.session, f.alice.folder.path(), &id, count);
    server.with(|s| s.refuse.clear());
    let texts = |d: &server::Device| -> Vec<String> {
        d.run(&["task", "get", &id])["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["entry"].as_str().unwrap().to_owned())
            .collect()
    };
    wait_until("the teammate to have them", || {
        let mine = texts(&f.alice);
        assert!(mine.len() >= count, "{} of {count} in view", mine.len());
        texts(&bob).len() >= count
    });
    assert_eq!(texts(&bob), numbered(count));
    wait_until("the queue to empty", || {
        f.alice.run(&["task", "get", &id])["pending"] == false
    });
    let after = calls();
    (after.0 - before.0, after.1 - before.1)
}

#[test]
fn sealed_changes_go_in_a_few_calls_too() {
    let server = FakeServer::start("tok-good");
    let (many, one) = sealed_queue(&server, true, 60);
    assert!((1..=5).contains(&many), "{many} calls for 60 changes");
    assert!(one <= 2, "{one} single calls");
}

#[test]
fn a_sealed_queue_goes_on_where_the_link_dropped() {
    let server = FakeServer::start("tok-good");
    server.with(|s| s.cut_at_run = Some(3));
    sealed_queue(&server, true, 60);
    // 10 and 20 were taken, the run of 30 was lost and only it goes again.
    assert_eq!(server.with(|s| s.runs.clone()), [10, 20, 30, 10, 20]);
}

/// The records on a task as `device` shows them: who made each, and its text.
fn records(device: &server::Device, id: &str) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    device.run(&["task", "get", id])["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (text(&r["actor"]), text(&r["entry"])))
        .collect()
}

#[test]
fn a_teammates_snapshot_over_sent_changes_settles_them_refused_ones_with_a_note() {
    let server = FakeServer::start("tok-good");
    server.with(|s| s.takes_many = true);
    let f = server::found_and_share(&server);
    let bob = server::join_bob(&server, &f.alice, &f.team, &f.sealed);
    let task = f.alice.run(&["task", "list"])["tasks"][0].clone();
    let id = task["id"].as_str().unwrap();
    let base = format!(r#"{{"status":{}}}"#, task["revs"]["status"]);
    let alice = f.alice.me(&f.team);

    // Alice queues more than a snapshot covers; Bob's edit wins one of them.
    server.with(|s| s.keep_out = Some((alice.clone(), 0)));
    let edit = ["task", "set", id, "--base", &base, "--status"];
    f.alice.run(&["task", "set", id, "--title", "renamed"]);
    f.alice.run(&[&edit[..], &["review"]].concat());
    many_comments(&f.alice.session, f.alice.folder.path(), id, 250);
    bob.run(&[&edit[..], &["landed"]].concat());

    // Her link drops after the home took them all and before she reads any.
    server.with(|s| s.keep_out = Some((alice, 1)));
    let made = |d: &server::Device| -> Vec<String> {
        let all = records(d, id).into_iter();
        all.filter(|(actor, _)| actor != "system:link")
            .map(|(_, text)| text)
            .collect()
    };
    wait_until("bob to have them", || made(&bob).len() == 250);
    wait_until("bob's snapshot", || server.calls("sealed.putSnapshot") > 1);
    let runs = server.with(|s| s.runs.len());
    assert_eq!(made(&f.alice), numbered(250), "still in view");
    server.with(|s| s.keep_out = None);

    wait_until("the queue to empty", || {
        f.alice.run(&["task", "get", id])["pending"] == false
    });
    assert_eq!(server.with(|s| s.runs.len()), runs, "none was sent again");
    let notes = |d: &server::Device| -> Vec<String> {
        let all = records(d, id).into_iter();
        all.filter(|(actor, _)| actor == "system:link")
            .map(|(_, text)| text)
            .collect()
    };
    wait_until("the note to reach bob", || !notes(&bob).is_empty());
    for device in [&f.alice, &bob] {
        assert_eq!(made(device), numbered(250), "each once, in order");
        let notes = notes(device);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains(r#"status = "landed""#), "{notes:?}");
        let fields = device.run(&["task", "get", id])["fields"].clone();
        assert_eq!(
            (&fields["title"], &fields["status"]),
            (&json!("renamed"), &json!("landed"))
        );
    }
}

#[test]
fn a_refusal_from_before_a_drop_is_noted_after_the_whole_queue() {
    let server = FakeServer::start("tok-good");
    server.with(|s| s.takes_many = true);
    let f = server::found_and_share(&server);
    let bob = server::join_bob(&server, &f.alice, &f.team, &f.sealed);
    let task = f.alice.run(&["task", "list"])["tasks"][0].clone();
    let id = task["id"].as_str().unwrap();
    let base = format!(r#"{{"status":{}}}"#, task["revs"]["status"]);
    let edit = ["task", "set", id, "--base", &base, "--status"];

    // Alice's first change loses to Bob's; the link drops at her third call.
    let alice = f.alice.me(&f.team);
    server.with(|s| s.keep_out = Some((alice, 0)));
    f.alice.run(&[&edit[..], &["review"]].concat());
    many_comments(&f.alice.session, f.alice.folder.path(), id, 60);
    bob.run(&[&edit[..], &["landed"]].concat());
    wait_until("bob's edit to be lined up", || {
        bob.run(&["task", "get", id])["pending"] == false
    });
    server.with(|s| {
        s.cut_at_run = Some(3);
        s.keep_out = None;
    });
    wait_until("the queue to empty", || {
        f.alice.run(&["task", "get", id])["pending"] == false
    });
    wait_until("bob to have it all", || records(&bob, id).len() == 61);
    assert_eq!(server.with(|s| s.runs.clone()), [10, 20, 31, 10, 20]);
    for device in [&f.alice, &bob] {
        let (mut texts, mut actors) = (Vec::new(), Vec::new());
        for (actor, text) in records(device, id) {
            actors.push(actor);
            texts.push(text);
        }
        assert_eq!(texts[..60], numbered(60), "the note comes last");
        assert_eq!(actors[60], "system:link");
    }
}

#[test]
fn an_older_server_still_gets_every_sealed_change() {
    let server = FakeServer::start("tok-good");
    let (many, one) = sealed_queue(&server, false, 30);
    assert_eq!(many, 1, "asked once per connection");
    assert!(one >= 30, "{one} single calls");
}

#[test]
fn a_queue_longer_than_a_servers_limit_gets_through_on_one_connection() {
    let server = FakeServer::start("tok-good");
    server.with(|s| s.limit = Some((40.0, 50.0)));
    // An older server, so each change is a message.
    let opened = server.with(|s| s.auth.len());
    sealed_queue(&server, false, 150);
    assert!(server.calls("over the limit") > 0, "the limit was met");
    let opened = server.with(|s| s.auth.len()) - opened;
    assert_eq!(opened, 2, "one connection per device, never reopened");
}
