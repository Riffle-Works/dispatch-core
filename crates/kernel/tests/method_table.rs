//! Step 3: one declaration makes a method callable, documented and a command.

use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};

use kernel::events::EventConfig;
use kernel::methods::{Caller, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use kernel::{CoreInfo, Kernel, cli, schema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SayParams {
    /// What to say back.
    text: String,
    /// How many times.
    times: Option<u32>,
    /// Shout it.
    #[serde(default)]
    loud: bool,
}

#[derive(Serialize, JsonSchema)]
struct Said {
    said: String,
}

fn kernel() -> Kernel {
    let mut table = MethodTable::new();
    table.add(
        method(
            "echo.say",
            "Say something back.\n\nRepeats `text`.",
            |_ctx, p: SayParams| {
                if p.text.is_empty() {
                    return Err(RpcError::invalid_params("text is empty"));
                }
                let mut said = p.text.repeat(p.times.unwrap_or(1) as usize);
                if p.loud {
                    said = said.to_uppercase();
                }
                Ok(Said { said })
            },
        )
        .positional(&["text"]),
    );
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "t".into(),
    };
    Kernel::in_memory(info, table, EventConfig::default()).unwrap()
}

fn wire(kernel: &Kernel, text: &str) -> Value {
    kernel
        .handle(Caller::new(Transport::InProcess), text, None)
        .expect("an answer")
}

#[test]
fn a_declared_method_is_callable() {
    let k = kernel();
    let out = wire(
        &k,
        r#"{"jsonrpc":"2.0","id":1,"method":"echo.say","params":{"text":"hi","times":2}}"#,
    );
    assert_eq!(
        out,
        json!({"jsonrpc":"2.0","id":1,"result":{"said":"hihi"}})
    );
}

#[test]
fn a_declared_method_is_in_the_schema() {
    let doc = schema::openrpc("test", kernel().table());
    let names: Vec<_> = doc["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].clone())
        .collect();
    assert_eq!(
        names,
        ["core.status", "core.stop", "echo.say", "events.subscribe"]
    );
    let m = &doc["methods"][2];
    assert_eq!(m["name"], "echo.say");
    assert_eq!(m["summary"], "Say something back.");
    let params = m["params"].as_array().unwrap();
    let names: Vec<_> = params.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["text", "times", "loud"]);
    assert_eq!(params[0]["required"], true);
    assert_eq!(params[1]["required"], false);
    assert_eq!(params[0]["schema"]["description"], "What to say back.");
    assert_eq!(
        m["result"]["schema"]["properties"]["said"]["type"],
        "string"
    );
}

/// Params that count how often their schema is made.
#[derive(Deserialize)]
struct Counted {}

static MADE: AtomicUsize = AtomicUsize::new(0);

impl JsonSchema for Counted {
    fn schema_name() -> Cow<'static, str> {
        "Counted".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        MADE.fetch_add(1, Ordering::Relaxed);
        schemars::json_schema!({ "type": "object" })
    }
}

/// Every command and every core builds the whole table, so a schema nobody
/// reads must cost nothing.
#[test]
fn a_schema_is_made_once_and_only_when_read() {
    let mut table = MethodTable::new();
    table.add(method("count.me", "Count.", |_ctx, _: Counted| {
        Ok(Said {
            said: String::new(),
        })
    }));
    let kernel = Kernel::in_memory(
        CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "t".into(),
        },
        table,
        EventConfig::default(),
    )
    .unwrap();
    wire(
        &kernel,
        r#"{"jsonrpc":"2.0","id":1,"method":"count.me","params":{}}"#,
    );
    assert_eq!(MADE.load(Ordering::Relaxed), 0, "declared and called");
    let def = kernel.table().get("count.me").unwrap();
    assert_eq!(def.params["type"], "object");
    assert_eq!(def.params["type"], "object");
    assert_eq!(MADE.load(Ordering::Relaxed), 1, "read twice");
}

#[test]
fn a_declared_method_is_a_cli_command() {
    let k = kernel();
    let words = ["echo", "say", "hi", "--times", "3", "--loud"];
    let (def, used) = cli::find(k.table(), &words).expect("found");
    assert_eq!((def.name, used), ("echo.say", 2));
    let params = cli::parse_args(def, &words[used..]).unwrap();
    assert_eq!(params, json!({"text":"hi","times":3,"loud":true}));
    let out = k
        .call(Caller::new(Transport::InProcess), def.name, params)
        .unwrap();
    assert_eq!(out, json!({"said":"HIHIHI"}));
    assert_eq!(
        cli::usage(def, "dispatch-core"),
        "dispatch-core echo say <text> [--times <integer>] [--loud]"
    );
    assert!(
        cli::help(def, "dispatch-core").contains("<text>           required. What to say back.")
    );
    let list = cli::list(k.table(), "dispatch-core");
    assert!(
        list.lines()
            .any(|l| l.contains("dispatch-core echo say ") && l.ends_with("  Say something back.")),
        "{list}"
    );
}

#[test]
fn the_cli_refuses_what_the_schema_refuses() {
    let k = kernel();
    let def = k.table().get("echo.say").unwrap();
    let err = cli::parse_args(def, &["--times", "3"]).unwrap_err();
    assert!(err.message.contains("missing <text>"), "{}", err.message);
    let err = cli::parse_args(def, &["hi", "--nope"]).unwrap_err();
    assert!(err.message.contains("unknown option --nope"));
    let err = cli::parse_args(def, &["hi", "--times", "x"]).unwrap_err();
    assert!(err.message.contains("whole number"));
}

#[test]
fn unknown_method_and_bad_params_give_the_documented_errors() {
    let k = kernel();
    let out = wire(
        &k,
        r#"{"jsonrpc":"2.0","id":2,"method":"echo.nope","params":{}}"#,
    );
    assert_eq!(out["id"], 2);
    assert_eq!(out["error"]["code"], -32601);
    assert_eq!(out["error"]["data"]["kind"], "method_not_found");

    let out = wire(
        &k,
        r#"{"jsonrpc":"2.0","id":3,"method":"echo.say","params":{"text":1}}"#,
    );
    assert_eq!(out["error"]["code"], -32602);
    assert_eq!(out["error"]["data"]["kind"], "invalid_params");

    let out = wire(
        &k,
        r#"{"jsonrpc":"2.0","id":4,"method":"echo.say","params":{"text":"a","x":1}}"#,
    );
    assert_eq!(
        out["error"]["data"]["kind"], "invalid_params",
        "unknown fields are refused"
    );

    let out = wire(&k, "{oops");
    assert_eq!(out["error"]["data"]["kind"], "parse");
    assert_eq!(out["id"], Value::Null);
}

#[test]
fn a_notification_gets_no_answer() {
    let k = kernel();
    let none = k.handle(
        Caller::new(Transport::InProcess),
        r#"{"jsonrpc":"2.0","method":"echo.say","params":{"text":"hi"}}"#,
        None,
    );
    assert_eq!(none, None);
}

#[test]
fn a_session_caller_reaches_only_methods_declared_for_sessions() {
    let k = kernel();
    let session = Caller::session(Transport::InProcess, 7);
    let err = k
        .call(session, "echo.say", json!({ "text": "hi" }))
        .unwrap_err();
    assert_eq!(err.kind, kernel::rpc::ErrorKind::Forbidden);
    assert!(
        k.call(session, "core.status", json!({})).is_err(),
        "core methods need the operator"
    );
    assert!(
        k.call(
            Caller::new(Transport::InProcess),
            "echo.say",
            json!({ "text": "hi" })
        )
        .is_ok()
    );
    let doc = schema::openrpc("test", k.table());
    assert_eq!(doc["methods"][0]["x-access"], "operator");
}

#[test]
fn an_overseer_method_reaches_only_the_session_the_role_check_names() {
    let mut table = MethodTable::new();
    table.add(
        method("watch.look", "Look.", |_, _: Empty| {
            Ok(json!({ "ok": true }))
        })
        .access(kernel::methods::Access::Overseer),
    );
    table.set_overseer_check(Box::new(|_, n| n == 3));
    let info = CoreInfo {
        name: "t".into(),
        version: "0".into(),
        session: "t".into(),
    };
    let k = Kernel::in_memory(info, table, EventConfig::default()).unwrap();
    let overseer = Caller::session(Transport::InProcess, 3);
    let other = Caller::session(Transport::InProcess, 4);
    assert!(k.call(overseer, "watch.look", json!({})).is_ok());
    let err = k.call(other, "watch.look", json!({})).unwrap_err();
    assert_eq!(err.kind, kernel::rpc::ErrorKind::Forbidden);
    assert!(
        k.call(Caller::new(Transport::InProcess), "watch.look", json!({}))
            .is_ok(),
        "the operator reaches it too"
    );
    let doc = schema::openrpc("t", k.table());
    let look = doc["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "watch.look")
        .unwrap();
    assert_eq!(look["x-access"], "overseer");
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[test]
fn a_phone_reaches_only_methods_opened_to_phones() {
    let mut table = MethodTable::new();
    table.add(method(
        "echo.open",
        "Opened to phones.",
        |_ctx, _p: Empty| Ok(json!({})),
    ));
    table.add(method("echo.shut", "Not opened.", |_ctx, _p: Empty| {
        Ok(json!({}))
    }));
    table.add(method(
        "echo.run",
        "Opened, but not with a program.",
        |_ctx, _p: Value| Ok(json!({})),
    ));
    table.open_to_phone("echo.open");
    table.open_to_phone_without("echo.run", &["program"]);
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "t".into(),
    };
    let k = Kernel::in_memory(info, table, EventConfig::default()).unwrap();
    let phone = Caller::phone(Transport::Relay, 1);
    assert!(k.call(phone, "echo.open", json!({})).is_ok());
    let err = k.call(phone, "echo.shut", json!({})).unwrap_err();
    assert_eq!(err.kind, kernel::rpc::ErrorKind::Forbidden);
    assert!(err.message.contains("echo.shut"), "{}", err.message);
    assert!(k.call(phone, "echo.run", json!({ "task": "t" })).is_ok());
    assert!(
        k.call(phone, "echo.run", json!({ "program": null }))
            .is_ok()
    );
    let err = k
        .call(phone, "echo.run", json!({ "program": "/bin/sh" }))
        .unwrap_err();
    assert!(
        err.message.contains("may not set `program`"),
        "{}",
        err.message
    );
    let err = k
        .call(phone, "echo.run", json!(["t", "/bin/sh"]))
        .unwrap_err();
    assert!(err.message.contains("by name"), "{}", err.message);
    assert!(
        k.call(phone, "core.stop", json!({})).is_err(),
        "nothing the table did not open"
    );
    assert!(
        k.call(phone, "core.status", json!({})).is_ok(),
        "the kernel opens reading what runs"
    );
    let doc = schema::openrpc("t", k.table());
    let by = |name: &str| {
        doc["methods"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(by("echo.open")["x-phone"], true);
    assert!(by("echo.shut").get("x-phone").is_none());
}

/// A table with an operator method, a session method and an Overseer
/// method, and a token check that lets token 1 call only `echo.read`
/// while `live` says it is live.
fn token_kernel(live: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Kernel {
    use std::sync::atomic::Ordering;
    let mut table = MethodTable::new();
    for (name, access) in [
        ("echo.read", kernel::methods::Access::Operator),
        ("echo.write", kernel::methods::Access::Operator),
        ("echo.mine", kernel::methods::Access::Session),
        ("echo.watch", kernel::methods::Access::Overseer),
    ] {
        table.add(method(name, "Echo.", |_, _: Empty| Ok(json!({ "ok": true }))).access(access));
    }
    table.set_overseer_check(Box::new(|_, _| true));
    table.set_token_check(Box::new(move |_, id, def| {
        if !live.load(Ordering::SeqCst) {
            return Err(RpcError::new(kernel::rpc::ErrorKind::Forbidden, "revoked"));
        }
        if id == 1 && def.name == "echo.read" {
            Ok(())
        } else {
            Err(RpcError::new(
                kernel::rpc::ErrorKind::Forbidden,
                "out of scope",
            ))
        }
    }));
    let info = CoreInfo {
        name: "t".into(),
        version: "0".into(),
        session: "t".into(),
    };
    Kernel::in_memory(info, table, EventConfig::default()).unwrap()
}

#[test]
fn a_token_is_held_to_its_check_on_every_call_and_is_never_a_session() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let live = std::sync::Arc::new(AtomicBool::new(true));
    let k = token_kernel(live.clone());
    let token = Caller::token(Transport::Socket, 1);
    assert_eq!(token.session_row(), None, "a token is never a session");
    assert!(k.call(token, "echo.read", json!({})).is_ok());
    // Past its scope: neither the operator's other methods, nor what a
    // session or the Overseer may call.
    for m in ["echo.write", "echo.mine", "echo.watch"] {
        let err = k.call(token, m, json!({})).unwrap_err();
        assert_eq!(err.kind, kernel::rpc::ErrorKind::Forbidden, "{m}");
    }
    // Another token is held to its own scope.
    assert!(
        k.call(Caller::token(Transport::Socket, 2), "echo.read", json!({}))
            .is_err()
    );
    // Revoked or expired: refused from the next call on.
    live.store(false, Ordering::SeqCst);
    assert!(k.call(token, "echo.read", json!({})).is_err());
}

#[test]
fn a_table_without_a_token_check_takes_no_token() {
    let k = kernel();
    let err = k
        .call(
            Caller::token(Transport::Socket, 1),
            "echo.say",
            json!({ "text": "hi" }),
        )
        .unwrap_err();
    assert_eq!(err.kind, kernel::rpc::ErrorKind::Forbidden);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct BringParams {
    /// Which to bring.
    chats: Vec<String>,
    /// Where to.
    project: Option<String>,
}

#[test]
fn a_list_is_given_as_plain_words() {
    let mut table = MethodTable::new();
    table.add(
        method("chat.bring", "Bring.", |_ctx, p: BringParams| {
            let _ = p.project;
            Ok(Said {
                said: p.chats.join(" "),
            })
        })
        .positional(&["chats"]),
    );
    let def = table.get("chat.bring").unwrap();
    let parse = |words: &[&str]| cli::parse_args(def, words);
    assert_eq!(parse(&["a"]).unwrap(), json!({ "chats": ["a"] }));
    let all = json!({ "chats": ["a", "b"], "project": "app" });
    for words in [
        &["a", "b", "--project", "app"][..],
        &["a", "--project", "app", "b"],
        &[r#"["a","b"]"#, "--project", "app"],
    ] {
        assert_eq!(parse(words).unwrap(), all, "{words:?}");
    }
    assert!(parse(&[]).unwrap_err().message.contains("<chats>"));
    let usage = cli::usage(def, "d");
    assert_eq!(usage, "d chat bring <chats>... [--project <string>]");
}
