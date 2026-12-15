//! A run whose agent waits mid-turn on its person: a tool approval, a scope
//! gate or a blocking question it sent a person. Its state stays where it
//! is; `waitingOn` names the questions until each is answered, and every
//! change is a `run.changed` event.
//!
//! [`change`] and [`apply`] decide from values; [`follow`] does the IO.

use kernel::Kernel;
use kernel::events::Event;
use kernel::rpc::RpcError;
use serde_json::Value;

use crate::model::Run;
use crate::runtime::Runner;
use crate::store;

/// What a sent message means for the run that waits on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// The session `session` asked a person `question` and waits for it.
    Asked { session: String, question: String },
    /// `question` was answered.
    Answered { question: String },
}

/// What a `message.sent` event means for a waiting run, if anything.
pub fn change(event: &Event) -> Option<Held> {
    if event.kind != "message.sent" {
        return None;
    }
    let m = event.data.get("message")?;
    let text = |k: &str| m.get(k).and_then(Value::as_str);
    match text("kind")? {
        "question" => {
            let to_person = m
                .get("to")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .any(|a| a.starts_with("human:"));
            if !to_person || m.get("blocking") != Some(&Value::Bool(true)) {
                return None;
            }
            let (_, session) = text("from")?.rsplit_once('/')?;
            Some(Held::Asked {
                session: session.to_owned(),
                question: text("id")?.to_owned(),
            })
        }
        "answer" => Some(Held::Answered {
            question: text("replyTo")?.to_owned(),
        }),
        _ => None,
    }
}

/// Apply `held` to `run`; whether it changed. Only the session that holds
/// the run's agent now makes it wait.
pub fn apply(run: &mut Run, held: &Held) -> bool {
    match held {
        Held::Asked { session, question } => {
            let live = run.phase.is_some() && run.session.as_deref() == Some(session.as_str());
            if !live || run.waiting_on.contains(question) {
                return false;
            }
            run.waiting_on.push(question.clone());
            true
        }
        Held::Answered { question } => {
            let before = run.waiting_on.len();
            run.waiting_on.retain(|q| q != question);
            run.waiting_on.len() != before
        }
    }
}

/// Follow one core event onto the runs it holds or frees.
pub(crate) fn follow(runner: &Runner, kernel: &Kernel, event: &Event) -> Result<(), RpcError> {
    let Some(held) = change(event) else {
        return Ok(());
    };
    let ids: Vec<String> = kernel.read(|c| match &held {
        Held::Asked { session, .. } => Ok(store::run_of_session(c, session)?
            .map(|(id, _)| id)
            .into_iter()
            .collect()),
        Held::Answered { question } => Ok(store::list(c)?
            .into_iter()
            .filter(|r| r.waiting_on.contains(question))
            .map(|r| r.id)
            .collect()),
    })?;
    for id in ids {
        let mut run = kernel.read(|c| store::find(c, &id))?;
        if !apply(&mut run, &held) {
            continue;
        }
        runner.update(kernel, &id, |r| {
            apply(r, &held);
            Ok(())
        })?;
        if let Held::Asked { question, .. } = &held {
            runner.log(
                kernel,
                &id,
                "system",
                &format!("waiting on its person to answer {question}"),
            )?;
        }
    }
    Ok(())
}
