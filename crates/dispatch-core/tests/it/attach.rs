//! Step 4: attaching to a terminal, with flow control per viewer.

use std::io::{BufRead, BufReader, Write};
use terminals::platform::Stream;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::common::{Session, Stage, within};

/// One raw connection to the core.
struct Conn {
    reader: BufReader<Stream>,
    writer: Stream,
    next_id: i64,
}

impl Conn {
    fn open(session: &Session) -> Conn {
        let (reader, writer) = session.operator_socket();
        Conn {
            writer,
            reader,
            next_id: 0,
        }
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    /// Call and wait for the answer; notifications before it are returned too.
    fn call(&mut self, method: &str, params: &Value) -> (Value, Vec<Value>) {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.writer, "{request}").unwrap();
        let mut before = Vec::new();
        loop {
            let message = self.read();
            if message["id"] == id {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return (message["result"].clone(), before);
            }
            before.push(message);
        }
    }

    /// Call, and wait for the attachment to close: its notice can come
    /// before the call's answer as well as after it.
    fn closed_by(&mut self, method: &str, params: &Value) -> Value {
        let (_, before) = self.call(method, params);
        let is_closed = |m: &Value| m["method"] == "terminal.closed";
        if let Some(closed) = before.into_iter().find(is_closed) {
            return closed;
        }
        loop {
            let message = self.read();
            if is_closed(&message) {
                return message;
            }
        }
    }
}

fn decode(message: &Value) -> String {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(message["params"]["data"].as_str().unwrap())
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[test]
fn a_stalled_viewer_gets_a_fresh_repaint_and_other_viewers_are_not_held_up() {
    within(std::time::Duration::from_secs(120), stalled_viewer);
}

fn stalled_viewer(stage: &Stage) {
    stage.at("starting the core and a shell");
    let session = Session::new();
    let _core = session.start_foreground();
    let shell = session.run_json(&["call", "terminal.run", r#"{"argv":["/bin/sh"]}"#]);
    let id = shell["id"].as_str().unwrap().to_owned();

    // A stops giving credit after 4 KiB; B has no window at all.
    stage.at("attaching A and B");
    let mut slow = Conn::open(&session);
    let (a, _) = slow.call(
        "terminal.attach",
        &json!({ "terminal": id, "window": 4096, "backlog": 8192 }),
    );
    let mut fast = Conn::open(&session);
    let (b, _) = fast.call("terminal.attach", &json!({ "terminal": id }));
    let first = fast.read();
    assert_eq!(first["method"], "terminal.output");
    assert_eq!(first["params"]["attach"], b["attach"]);

    stage.at("B reading the output up to done-2");
    session.run_json(&[
        "terminal",
        "send",
        &id,
        "i=0; while [ $i -lt 3000 ]; do echo line-$i; i=$((i+1)); done; echo done-$((1+1))",
        "--enter",
    ]);
    let mut seen = String::new();
    while !seen.contains("done-2") {
        let message = fast.read();
        if message["method"] == "terminal.output" {
            seen.push_str(&decode(&message));
        }
    }
    assert!(seen.contains("line-2999"), "B got every line as it came");

    // A gets credit back. What it missed comes as a repaint of the screen,
    // never as the whole backlog. The repaint can already be on its way: A's
    // queue overflows as soon as 8 KiB wait for it, and a repaint goes out
    // whenever A has any credit left, so a slow stream task can send it
    // before A runs out. A's view, the last repaint and what followed it,
    // then ends at what B saw.
    stage.at("A reading its repaint up to done-2");
    let (_, mut early) = slow.call(
        "terminal.credit",
        &json!({ "attach": a["attach"], "bytes": 1_000_000 }),
    );
    let (mut view, mut repaints, mut sent) = (String::new(), 0, 0);
    while !view.contains("done-2") {
        let message = if early.is_empty() {
            slow.read()
        } else {
            early.remove(0)
        };
        if message["method"] != "terminal.output" {
            continue;
        }
        let text = decode(&message);
        sent += text.len();
        if message["params"]["repaint"] == true {
            repaints += 1;
            view = text;
        } else {
            view.push_str(&text);
        }
    }
    assert!(repaints > 0, "A was sent a repaint");
    assert!(
        sent < seen.len(),
        "A was not sent the whole backlog: {sent} of {} bytes",
        seen.len()
    );

    stage.at("A detaching");
    let closed = slow.closed_by("terminal.detach", &json!({ "attach": a["attach"] }));
    assert_eq!(closed["params"]["reason"], "detached");

    // Typing through an attachment reaches the program; its end closes B.
    stage.at("B waiting for the shell to end");
    let closed = fast.closed_by(
        "terminal.input",
        &json!({ "attach": b["attach"], "text": "exit 7\r" }),
    );
    assert_eq!(closed["params"]["reason"], "ended");
    assert_eq!(closed["params"]["exitCode"], 7);
}
