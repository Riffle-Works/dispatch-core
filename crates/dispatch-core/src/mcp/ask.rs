//! The MCP's blocking ask. `msg_ask` sends a blocking question and loops
//! on `message.wait`, which the core holds, so the agent makes one call and
//! gets the answer back; `msg_wait` picks up a wait that ran out of time.

use std::time::{Duration, Instant};

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::tools::{Tool, object};
use crate::client::Client;

/// How long an ask waits when the agent names no time, and the most it may.
const DEFAULT_WAIT_S: u64 = 600;
const MAX_WAIT_S: u64 = 3600;
/// The longest the core holds one `message.wait`.
const HOLD_MS: u64 = 50_000;

/// How long to hold the next `message.wait` with `left` of the agent's time
/// to go, or `None` when that time is up.
pub fn next_hold(left: Duration) -> Option<u64> {
    let ms = u64::try_from(left.as_millis()).unwrap_or(u64::MAX);
    (ms > 0).then(|| ms.min(HOLD_MS))
}

fn wait_seconds(input: &Value) -> u64 {
    input["waitSeconds"]
        .as_u64()
        .unwrap_or(DEFAULT_WAIT_S)
        .clamp(1, MAX_WAIT_S)
}

/// Wait on `message` until it is settled or `seconds` pass; the last
/// `message.wait` answer either way.
fn wait(client: &mut Client, message: &Value, seconds: u64) -> Result<Value, RpcError> {
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let hold = next_hold(left).unwrap_or(1);
        let got = client.call(
            "message.wait",
            &json!({ "message": message, "timeoutMs": hold }),
        )?;
        if got["state"] != "waiting"
            || next_hold(until.saturating_duration_since(Instant::now())).is_none()
        {
            return Ok(got);
        }
    }
}

const WAIT_SECONDS: &str = "How long to wait, in seconds (default 600, at most 3600).";

/// `msg_ask`: a blocking question and the wait for its answer, as one call.
pub fn ask_tool() -> Tool {
    Tool {
        name: "msg_ask",
        description: "Ask a session or a person a question and wait for the answer, in one \
                      call. It comes back `answered` with the `answer`, `expired` when the \
                      question's deadline passed first, `failed` when it reached nobody, or \
                      `waiting` when your wait ran out: then go on with other work and call \
                      msg_wait with the message's id later. Use it when you cannot go on \
                      without the answer; for anything else send with msg_send."
            .into(),
        input_schema: object(
            &json!({
                "to": { "type": "array", "items": { "type": "string" },
                        "description": "Addresses, as agent_list shows them." },
                "body": { "type": "string", "description": "The question." },
                "choices": { "type": "array", "items": { "type": "string" },
                             "description": "The answers it allows, when only some make sense." },
                "data": { "description": "Structured data to go with it." },
                "expiresAtMs": { "type": "integer",
                                 "description": "A deadline, in milliseconds since 1970: unread by then, it expires." },
                "waitSeconds": { "type": "integer", "minimum": 1, "description": WAIT_SECONDS },
            }),
            &["to", "body"],
        ),
        call: Box::new(|client, input| {
            let mut draft = json!({ "to": input["to"], "body": input["body"],
                                    "kind": "question", "blocking": true });
            for key in ["choices", "data", "expiresAtMs"] {
                if let Some(value) = input.get(key).filter(|v| !v.is_null()) {
                    draft[key] = value.clone();
                }
            }
            let sent = client.call("message.send", &draft)?;
            wait(client, &sent["message"]["id"], wait_seconds(&input))
        }),
        plain: false,
        reads: false,
    }
}

/// `msg_wait`: wait again for the answer to a question already asked.
pub fn wait_tool() -> Tool {
    Tool {
        name: "msg_wait",
        description: "Wait for the answer to a question or handoff you already sent (with \
                      msg_ask or msg_send). It comes back as msg_ask does."
            .into(),
        input_schema: object(
            &json!({
                "message": { "type": "string", "description": "The question's id." },
                "waitSeconds": { "type": "integer", "minimum": 1, "description": WAIT_SECONDS },
            }),
            &["message"],
        ),
        call: Box::new(|client, input| wait(client, &input["message"], wait_seconds(&input))),
        plain: false,
        // `message.wait` marks nothing.
        reads: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_hold_is_what_is_left_of_the_agents_time_up_to_the_cores_cap() {
        assert_eq!(next_hold(Duration::from_secs(600)), Some(HOLD_MS));
        assert_eq!(next_hold(Duration::from_millis(700)), Some(700));
        assert_eq!(next_hold(Duration::ZERO), None);
        assert_eq!(wait_seconds(&json!({})), DEFAULT_WAIT_S);
        assert_eq!(wait_seconds(&json!({ "waitSeconds": 0 })), 1);
        assert_eq!(wait_seconds(&json!({ "waitSeconds": 99_999 })), MAX_WAIT_S);
    }
}
