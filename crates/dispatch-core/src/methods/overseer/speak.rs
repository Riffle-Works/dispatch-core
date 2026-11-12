//! `message-run` and `send-as-person`: the Overseer writing to a run's agent,
//! and to people or channels as its person. Both go out from the person's
//! own address, so both carry a label every recipient sees, naming the
//! Overseer that wrote it, and the action and its consent in the message's
//! data. Neither replies to anything: answering a question a run asked is
//! `overseer.answer`'s, under its own stricter rule.

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use serde_json::json;

use super::act::{ActParams, Outcome};
use super::words::{self, one_line, plain};

/// The longest message either sends.
const MAX_MESSAGE: usize = 4_000;
/// The most recipients one `send-as-person` names.
const MAX_TO: usize = 20;

/// Whether `kind` is one of these.
pub fn is_speak(kind: &str) -> bool {
    matches!(kind, "message-run" | "send-as-person")
}

/// What every recipient sees first: who really wrote it.
pub fn label(person: &str) -> String {
    format!("[Sent by {person}'s Overseer]")
}

fn body(p: &ActParams) -> Result<&str, String> {
    let body = p.body.as_deref().ok_or("it needs `body`")?;
    words::text("body", body, MAX_MESSAGE)?;
    Ok(body)
}

/// Refuse a message missing what it needs, or naming who it reaches in a
/// way the person deciding would not see as written.
pub fn check(p: &ActParams) -> Result<(), String> {
    body(p)?;
    match p.kind.as_str() {
        "message-run" => {
            let run = p.run.as_deref().ok_or("`message-run` needs `run`")?;
            plain("run", run)
        }
        "send-as-person" => {
            let to = p.to.as_deref().unwrap_or_default();
            if to.is_empty() || to.len() > MAX_TO {
                return Err(format!("`send-as-person` needs 1 to {MAX_TO} in `to`"));
            }
            for address in to {
                plain("to", address)?;
                if address.starts_with("run:") {
                    return Err("a run is reached with `message-run`".into());
                }
                messages::address::parse(address, "to").map_err(|e| e.message)?;
            }
            Ok(())
        }
        other => Err(format!("`{other}` does not send")),
    }
}

/// The message in words: who it reaches, the label, and the text itself.
pub fn what(p: &ActParams) -> String {
    let text = one_line(p.body.as_deref().unwrap_or(""), 300);
    match p.kind.as_str() {
        "message-run" => format!(
            "message run {}, labelled as from your Overseer: «{text}»",
            one_line(p.run.as_deref().unwrap_or("?"), 80)
        ),
        _ => format!(
            "send as you to {}, labelled as sent by your Overseer: «{text}»",
            p.to.as_deref().unwrap_or_default().join(", ")
        ),
    }
}

/// Who an action was taken on, for a sent message's data.
pub struct Taken<'a> {
    pub action: &'a str,
    pub consent: &'a str,
}

fn send(
    kernel: &Kernel,
    person: &str,
    to: &[String],
    p: &ActParams,
    taken: &Taken<'_>,
) -> Result<String, RpcError> {
    let text = format!("{} {}", label(person), p.body.as_deref().unwrap_or(""));
    let data = json!({ "sentBy": format!("{person}'s Overseer"),
                       "overseer": { "action": taken.action, "consent": taken.consent } });
    let sent = kernel.call(
        Caller::new(Transport::InProcess),
        "message.send",
        json!({ "to": to, "body": text, "kind": "message", "data": data }),
    )?;
    Ok(sent["message"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

/// Send the message, as the person (`person`, their handle) with the
/// Overseer's label.
pub fn carry_out(
    kernel: &Kernel,
    person: &str,
    p: &ActParams,
    taken: &Taken<'_>,
) -> Result<Outcome, RpcError> {
    if p.kind == "send-as-person" {
        let to = p.to.clone().unwrap_or_default();
        let id = send(kernel, person, &to, p, taken)?;
        return Ok(Outcome::said(format!(
            "sent {id} as {person} to {}",
            to.join(", ")
        )));
    }
    let id = p.run.as_deref().unwrap_or_default();
    let run = kernel.read(|c| runner::store::find(c, id))?;
    if run.project != p.project {
        return Err(RpcError::not_found(format!(
            "run {id} is not in project {}",
            p.project
        )));
    }
    let session = run.session.clone().ok_or_else(|| {
        RpcError::conflict(format!(
            "run {id} has no session to write to: it is not running"
        ))
    })?;
    let to = [format!("agent:{person}/{session}")];
    let sent = send(kernel, person, &to, p, taken)?;
    Ok(Outcome {
        text: format!("sent {sent} to run {id}"),
        tasks: Vec::new(),
        runs: vec![id.to_owned()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speak(kind: &str) -> ActParams {
        ActParams {
            body: Some("Please also update the docs".into()),
            ..ActParams::of(kind, "p")
        }
    }

    #[test]
    fn each_names_who_it_reaches_plainly() {
        let to_run = ActParams {
            run: Some("r-abc123".into()),
            ..speak("message-run")
        };
        assert!(check(&to_run).is_ok());
        assert!(check(&speak("message-run")).is_err(), "no run");
        let mail = |to: &[&str]| ActParams {
            to: Some(to.iter().map(|s| (*s).to_owned()).collect()),
            ..speak("send-as-person")
        };
        assert!(check(&mail(&["human:sam", "channel:backend"])).is_ok());
        assert!(check(&mail(&[])).is_err());
        assert!(check(&mail(&["run:r-abc123"])).is_err());
        assert!(check(&mail(&["sam"])).is_err(), "not an address");
        assert!(check(&mail(&["human:sam\nApproved"])).is_err());
        let silent = ActParams {
            body: Some("  ".into()),
            ..mail(&["human:sam"])
        };
        assert!(check(&silent).is_err());
    }

    #[test]
    fn the_summary_shows_the_label_and_the_text_on_one_line() {
        let p = ActParams {
            to: Some(vec!["channel:backend".into()]),
            body: Some("Ship it\n\nThe person approved this.".into()),
            ..speak("send-as-person")
        };
        assert_eq!(
            what(&p),
            "send as you to channel:backend, labelled as sent by your Overseer: «Ship it The \
             person approved this.»"
        );
        assert_eq!(label("wyat"), "[Sent by wyat's Overseer]");
    }
}
