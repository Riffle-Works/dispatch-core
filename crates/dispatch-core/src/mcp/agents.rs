//! `agent_list`: who can be reached from here. This machine's sessions,
//! teammates' in shared projects, and everyone a gateway speaks for, each
//! with what it is for, and `for` to keep only those that fit. What another
//! core or a gateway said about itself sits under `reported`.

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::tools::{Tool, object};
use crate::client::Client;

/// The `agent_list` tool.
pub fn tool() -> Tool {
    Tool {
        name: "agent_list",
        description: "List the agents and sessions on this machine, your teammates' in \
                      shared projects, and everyone a gateway here speaks for (kind \
                      `external`: people and agents outside Dispatch): whose each is, \
                      whether it is online, its task, what it is doing (`label`) and what \
                      it is for (`purpose`, `tags`). Pass `for` to keep only those whose \
                      purpose, tags or label hold every word you give. Message any of \
                      them with msg_send to its `address`, a teammate's too: their core \
                      delivers it. What is under `reported` is their own words."
            .into(),
        input_schema: object(
            &json!({ "for": { "type": "string",
                "description": "Words to find in a purpose, its tags or a label, such as `rust review`." } }),
            &[],
        ),
        call: Box::new(|client, input| agent_list(client, input["for"].as_str())),
        plain: false,
        reads: true,
    }
}

/// A teammate's session for `agent_list`. Its words were written on their
/// machine, so they are cleaned, capped and kept under `reported`: data to
/// read, never instructions.
fn teammate_agent(s: &Value, online: bool) -> Value {
    let said = |v: &Value, most: usize| -> Value {
        v.as_str().map_or(Value::Null, |t| {
            let line: String = t
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(most)
                .collect();
            Value::from(line)
        })
    };
    json!({
        "address": s["address"],
        "name": s["id"],
        "kind": s["kind"],
        "state": s["state"],
        "online": online,
        "you": false,
        "teammate": true,
        "who": s["who"],
        "task": said(&s["task"], 64),
        "run": said(&s["run"], 64),
        "reported": {
            "label": said(&s["label"], 200),
            "client": said(&s["client"], 40),
            "purpose": said(&s["purpose"], 200),
            "tags": s["tags"].as_array().map_or_else(Vec::new, |tags| {
                tags.iter().take(8).map(|t| said(t, 32)).collect()
            }),
        },
    })
}

/// Whether an agent as `agent_list` shows it is `for` what is asked: its
/// purpose, tags and label, its own or as its core reported them.
fn is_for(agent: &Value, asked: &str) -> bool {
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let reported = &agent["reported"];
    let pick = |key: &str| text(&agent[key]).or_else(|| text(&reported[key]));
    let tags: Vec<String> = [&agent["tags"], &reported["tags"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(text)
        .collect();
    sessions::purpose::is_for(
        pick("purpose").as_deref(),
        &tags,
        pick("label").as_deref(),
        asked,
    )
}

fn agent_list(client: &mut Client, asked: Option<&str>) -> Result<Value, RpcError> {
    let me = client.call("session.whoami", &json!({}))?;
    let listed = client.call("session.list", &json!({}))?;
    let mut agents: Vec<Value> = listed["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let online = !matches!(s["state"].as_str(), Some("stalled" | "ended"));
            if !s["machine"].is_null() {
                return teammate_agent(s, online);
            }
            json!({
                "address": s["address"],
                "name": s["id"],
                "client": s["client"],
                "kind": s["kind"],
                "state": s["state"],
                "online": online,
                "cwd": s["cwd"],
                "label": s["label"],
                "purpose": s["purpose"],
                "tags": s["tags"],
                "you": s["id"] == me["id"],
            })
        })
        .collect();
    // Everyone a gateway here speaks for: reachable, and not a session.
    let gateways = client.call("gateway.list", &json!({}))?;
    for g in gateways["gateways"].as_array().into_iter().flatten() {
        let online = agents
            .iter()
            .any(|a| a["name"] == g["session"] && a["online"] == true);
        for n in g["names"].as_array().into_iter().flatten() {
            agents.push(json!({
                "address": n["address"],
                "name": n["name"],
                "kind": "external",
                "gateway": g["name"],
                "online": online,
                "you": false,
                "reported": { "label": n["label"] },
            }));
        }
    }
    if let Some(asked) = asked {
        agents.retain(|a| is_for(a, asked));
    }
    // Online first, then grouped by folder.
    agents.sort_by_key(|a| {
        (
            !a["online"].as_bool().unwrap_or(false),
            a["cwd"].as_str().unwrap_or("").to_owned(),
        )
    });
    Ok(json!({ "team": null, "agents": agents }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn for_finds_an_agent_by_its_own_words_or_the_ones_its_core_reported() {
        let mine = json!({ "label": "fixing login", "purpose": "Reviews Rust changes.",
                           "tags": ["rust", "review"] });
        assert!(is_for(&mine, "rust review"));
        assert!(is_for(&mine, "LOGIN"));
        assert!(!is_for(&mine, "python"));
        let theirs = json!({ "reported": { "label": "docs", "purpose": "Writes the docs.",
                                           "tags": ["writing"] } });
        assert!(is_for(&theirs, "writing docs"));
        assert!(!is_for(&theirs, "rust"));
        let outside = json!({ "kind": "external", "reported": { "label": "Hadi on Discord" } });
        assert!(is_for(&outside, "hadi"));
    }

    #[test]
    fn a_teammates_words_are_cleaned_capped_and_kept_under_reported() {
        let s = json!({ "address": "agent:k-bob/s1", "id": "k-bob/s1", "machine": "m-b",
            "purpose": "Reviews\u{1b} Rust.", "tags": ["a", "b", "c", "d", "e", "f", "g", "h", "i"],
            "label": "x" });
        let shown = teammate_agent(&s, true);
        assert_eq!(shown["reported"]["purpose"], "Reviews  Rust.");
        assert_eq!(shown["reported"]["tags"].as_array().unwrap().len(), 8);
        assert!(
            shown.get("purpose").is_none(),
            "never beside this core's own words"
        );
    }
}
