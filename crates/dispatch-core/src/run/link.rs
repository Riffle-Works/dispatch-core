//! A connection to the core that outlives the core: a call that finds the
//! core gone waits for the next one and is sent again. Everything inside a
//! run (the host, the hook, the prompt tool) talks through one, so a core
//! restart only pauses a run.

use std::time::{Duration, Instant};

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::client::Client;
use crate::paths::Paths;

/// How long a call keeps waiting for a core to come back.
const PATIENCE: Duration = Duration::from_mins(30);
/// How often a waiting process asks whether a person answered.
const POLL: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub struct Link {
    paths: Paths,
    client: Option<Client>,
}

impl Link {
    pub fn new(paths: Paths) -> Link {
        Link {
            paths,
            client: None,
        }
    }

    /// Call `method`, reconnecting while the core is away.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value, RpcError> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if self.client.is_none() {
                self.client = Client::connect(&self.paths).ok();
            }
            if let Some(client) = &mut self.client {
                match client.call(method, params) {
                    Err(err) if err.kind == ErrorKind::Unavailable => self.client = None,
                    other => return other,
                }
            }
            if Instant::now() >= deadline {
                return Err(RpcError::new(
                    ErrorKind::Unavailable,
                    format!(
                        "no core came back within {} minutes",
                        PATIENCE.as_secs() / 60
                    ),
                ));
            }
            std::thread::sleep(POLL);
        }
    }
}

/// What came of asking about a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Allowed; with an input, the call goes on with that one instead.
    Allow(Option<Value>),
    Deny(String),
    /// No opinion: the agent's own flow decides.
    Pass,
}

/// The method that decides a tool call here: the Overseer's agent asks
/// `overseer.decide` (its terminal says it is one), a run's `run.decide`.
fn decide_method() -> &'static str {
    if std::env::var_os("DISPATCH_OVERSEER").is_some() {
        "overseer.decide"
    } else {
        "run.decide"
    }
}

/// What Claude Code says about a call beside its tool and input.
#[derive(Debug, Clone, Copy, Default)]
pub struct Told<'a> {
    /// The session's scratchpad folder (its hook is told).
    pub scratchpad: Option<&'a str>,
    /// The folder its shell is in (its hook is told).
    pub cwd: Option<&'a str>,
    /// The call's id (its hook and its permission prompt are told).
    pub call: Option<&'a str>,
}

/// Ask the core about a tool call and, when it asks a person, wait for the
/// answer. `waiting` is told once, with the question, when that happens.
pub fn decide(
    link: &mut Link,
    tool: &str,
    input: &Value,
    stage: &str,
    told: Told<'_>,
    mut waiting: impl FnMut(&str),
) -> Result<Verdict, RpcError> {
    let mut ask = json!({ "tool": tool, "input": input, "stage": stage });
    let method = decide_method();
    if let Some(pad) = told.scratchpad {
        ask["scratchpad"] = json!(pad);
    }
    // The Overseer has no shell to place.
    if method == "run.decide" {
        for (key, value) in [("cwd", told.cwd), ("call", told.call)] {
            if let Some(value) = value {
                ask[key] = json!(value);
            }
        }
    }
    let mut answer = link.call(method, &ask)?;
    if answer["decision"] == "wait" {
        let gate = answer["gate"].as_str().unwrap_or_default().to_owned();
        waiting(answer["reason"].as_str().unwrap_or("a person is asked"));
        loop {
            let got = link.call("gate.get", &json!({ "gate": gate }))?;
            if got.get("answer").is_some_and(|a| !a.is_null()) {
                break;
            }
            std::thread::sleep(POLL);
        }
        let mut again = ask.clone();
        again["gate"] = json!(gate);
        answer = link.call(method, &again)?;
    }
    Ok(match answer["decision"].as_str() {
        Some("allow") => Verdict::Allow(answer.get("input").filter(|i| i.is_object()).cloned()),
        Some("pass") => Verdict::Pass,
        _ => Verdict::Deny(
            answer["reason"]
                .as_str()
                .unwrap_or("Dispatch denied this call")
                .to_owned(),
        ),
    })
}
