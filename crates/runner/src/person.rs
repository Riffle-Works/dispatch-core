//! The person talking to a run's agent (`run.message`). A message waits,
//! `queued`, until the agent can hear it: at once when the agent is between
//! turns (the run waits on its person, its checks failed, it is ready, or
//! its pull request is open), by resuming its
//! session with the message as the next turn; mid-turn, at its next tool
//! call, through Claude Code's hook (`run.heard`); otherwise when its turn
//! ends. The run's log records `sending` and `delivered`, kind `person`.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::Migration;
use messages::hearing::{Hearing, Turn, hearing};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Phase, Run, RunState, Step};
use crate::runtime::Runner;
use crate::store;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "runner/0002-person-messages",
        sql: "CREATE TABLE run_person (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              run TEXT NOT NULL,
              text TEXT NOT NULL,
              state TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );",
    },
    Migration {
        // `watch` for a watch's firing, which the agent reads as data.
        id: "runner/0006-person-source",
        sql: "ALTER TABLE run_person ADD COLUMN source TEXT;",
    },
];

/// Something queued for a run's agent: its person's words, or a watch's
/// firing (data, never its person speaking).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    pub watch: bool,
}

/// The longest message a person sends a run.
pub const MAX_TEXT: usize = 20_000;

/// A person's message to a run's agent.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonMessage {
    pub id: String,
    pub run: String,
    pub text: String,
    /// `queued` until the agent hears it, then `delivered`.
    pub state: String,
}

/// Where the run's agent is in its work, for [`messages::hearing`]: the
/// same question mail asks of any session.
pub fn turn(run: &Run) -> Turn {
    match run.state {
        RunState::Landed | RunState::Failed | RunState::Stopped | RunState::Closed => Turn::Ended,
        RunState::Waiting | RunState::Ready | RunState::ChecksFailed | RunState::PrOpen
            if run.pending.is_none() =>
        {
            Turn::Between
        }
        _ if crate::completion::waits_on_job(run) => Turn::Between,
        RunState::Starting | RunState::Working | RunState::Fixing => Turn::Mid,
        _ => Turn::Busy,
    }
}

/// Why a run cannot take a message, or `None` when it can.
pub fn refusal(run: &Run) -> Option<String> {
    if turn(run) != Turn::Ended {
        return None;
    }
    let ended = match run.state {
        RunState::Landed => "landed",
        RunState::Failed => "failed",
        RunState::Stopped => "was stopped",
        _ => "had its pull request closed",
    };
    Some(format!(
        "this run {ended}, so its agent is gone; start a new run on its task to go on \
         (`dispatch-core run start {}`)",
        run.task
    ))
}

/// Whether the agent is between turns, so a message resumes it now.
pub fn between_turns(run: &Run) -> bool {
    hearing(turn(run), true) == Hearing::NextTurn
}

/// Whether the agent is mid-turn on the task, so its next tool call hears
/// a message. A reviewer's session never does: it is not the agent.
pub fn mid_turn(run: &Run, phase: Phase) -> bool {
    hearing(turn(run), true) == Hearing::NextToolCall && !phase.is_review()
}

/// The texts of one source, in order.
fn of(said: &[Said], watch: bool) -> Vec<String> {
    said.iter()
        .filter(|s| s.watch == watch)
        .map(|s| s.text.trim().to_owned())
        .collect()
}

/// The next turn's prompt: what the person said, then what watches saw
/// (as data), in order.
pub fn resume_prompt(said: &[Said]) -> String {
    let mut out = Vec::new();
    let person = of(said, false);
    if !person.is_empty() {
        out.push("# Your person says".to_owned());
        out.extend(person.iter().map(|t| format!("\n{t}")));
    }
    let watched = of(said, true);
    if !watched.is_empty() {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push("# A watch fired".to_owned());
        out.extend(watched.iter().map(|t| format!("\n{t}")));
    }
    out.push(
        "\nGo on with the task with this in mind. If it changes nothing, say so and end \
         your turn."
            .to_owned(),
    );
    out.join("\n") + "\n"
}

/// What the agent is told mid-turn.
pub fn heard_text(said: &[Said]) -> String {
    let mut out = Vec::new();
    let person = of(said, false);
    if !person.is_empty() {
        out.push(format!(
            "[Dispatch] Your person says, while you work:\n\n{}",
            person.join("\n\n")
        ));
    }
    let watched = of(said, true);
    if !watched.is_empty() {
        out.push(format!(
            "[Dispatch] A watch fired while you work:\n\n{}",
            watched.join("\n\n")
        ));
    }
    out.join("\n\n")
}

fn queued(conn: &Connection, run: &str) -> Result<Vec<(String, Said)>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, text, source FROM run_person WHERE run = ?1 AND state = 'queued' ORDER BY n",
    )?;
    let rows = stmt.query_map([run], |r| {
        let source: Option<String> = r.get(2)?;
        Ok((
            r.get(0)?,
            Said {
                text: r.get(1)?,
                watch: source.as_deref() == Some("watch"),
            },
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Mark every queued message to `run` delivered and log it; what was said,
/// a person's links spelled out for the agent.
fn deliver(runner: &Runner, kernel: &Kernel, run: &str) -> Result<Vec<Said>, RpcError> {
    let taken = kernel.write(|w| {
        let taken = queued(w.conn(), run)?;
        for (id, _) in &taken {
            w.conn().execute(
                "UPDATE run_person SET state = 'delivered' WHERE id = ?1",
                [id],
            )?;
        }
        Ok(taken)
    })?;
    for (id, said) in &taken {
        let kind = if said.watch { "watch" } else { "person" };
        runner.log(kernel, run, kind, &format!("delivered {id}"))?;
    }
    let spelled = |mut said: Said| {
        if !said.watch {
            said.text = crate::linked::for_agent(kernel, &said.text);
        }
        said
    };
    Ok(taken.into_iter().map(|(_, said)| spelled(said)).collect())
}

/// Resume a run between turns with what its person said.
fn resume(runner: &Runner, kernel: &Kernel, run: &Run) -> Result<(), RpcError> {
    let texts = deliver(runner, kernel, &run.id)?;
    if texts.is_empty() {
        return Ok(());
    }
    resume_with(
        runner,
        kernel,
        run,
        resume_prompt(&texts),
        "its person spoke; resuming the agent",
    )
}

/// Resume a run between turns with `prompt` as its next turn, logging
/// `why`.
pub(crate) fn resume_with(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    mut prompt: String,
    why: &str,
) -> Result<(), RpcError> {
    kernel.write(|w| {
        let mut spec = store::spec(w.conn(), &run.id)?;
        if !run.adapter.abilities().resume || run.agent_session.is_none() {
            // An agent that cannot be resumed starts over: it needs the task.
            prompt = format!("{}\n\n{prompt}", spec.prompt);
        }
        spec.current = prompt;
        store::save_spec(w.conn(), &run.id, &spec)
    })?;
    runner.update(kernel, &run.id, |r| {
        let (state, action) = crate::model::advance(r, &Step::PersonSaid);
        r.state = state;
        r.pending = Some(action);
        r.asked.clear();
        r.completion.get_or_insert_default().outside();
        r.reason = None;
        Ok(())
    })?;
    runner.log(kernel, &run.id, "system", why)?;
    runner.poke();
    Ok(())
}

/// Queue a person's message to a run, and resume the agent at once when it
/// is between turns.
pub fn send(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    text: &str,
) -> Result<PersonMessage, RpcError> {
    queue(runner, kernel, id, text, None)
}

/// Queue a watch's firing for a run's agent, the way its person's words go
/// but framed as data: it reaches the agent under `# A watch fired`.
pub fn watch_fired(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    text: &str,
) -> Result<PersonMessage, RpcError> {
    queue(runner, kernel, id, text, Some("watch"))
}

fn queue(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    text: &str,
    source: Option<&str>,
) -> Result<PersonMessage, RpcError> {
    if text.trim().is_empty() {
        return Err(RpcError::invalid_params("`text` is empty"));
    }
    if text.chars().count() > MAX_TEXT {
        return Err(RpcError::invalid_params(format!(
            "`text` is longer than {MAX_TEXT} characters"
        )));
    }
    let run = kernel.read(|c| store::find(c, id))?;
    if let Some(why) = refusal(&run) {
        return Err(RpcError::new(ErrorKind::Conflict, why));
    }
    let message = format!("p-{}", kernel::random_hex(4));
    kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO run_person (id, run, text, state, at_ms, source)
             VALUES (?1, ?2, ?3, 'queued', ?4, ?5)",
            (&message, &run.id, text, kernel::now_ms(), source),
        )?;
        Ok(())
    })?;
    runner.log(
        kernel,
        &run.id,
        source.unwrap_or("person"),
        &format!("sending {message}: {text}"),
    )?;
    if between_turns(&run) {
        resume(runner, kernel, &run)?;
    }
    let state = kernel.read(|c| {
        Ok(c.query_row(
            "SELECT state FROM run_person WHERE id = ?1",
            [&message],
            |r| r.get(0),
        )?)
    })?;
    Ok(PersonMessage {
        id: message,
        run: run.id,
        text: text.to_owned(),
        state,
    })
}

/// What the person said that the agent mid-turn has not heard yet, marked
/// delivered; empty when it is not mid-turn.
pub fn heard(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    phase: Phase,
) -> Result<Vec<Said>, RpcError> {
    if !mid_turn(run, phase) {
        return Ok(Vec::new());
    }
    deliver(runner, kernel, &run.id)
}

/// Resume every run between turns that has messages waiting: ones sent
/// while its agent was busy and whose turn has since ended.
pub(crate) fn resume_spoken(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    let runs: Vec<Run> = kernel.read(store::unfinished)?;
    for run in runs.iter().filter(|r| between_turns(r)) {
        if !kernel.read(|c| queued(c, &run.id))?.is_empty() {
            resume(runner, kernel, run)?;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MessageParams {
    /// The run's id.
    run: String,
    /// What to say to its agent, as the person.
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// What the agent mid-turn should hear now.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Heard {
    /// The person's words and the mail for the agent, or none.
    context: Option<String>,
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.message",
            "Say something to a run's agent, as its person.\n\nBetween turns (the run \
             waits on you, its checks failed, it is ready, or its pull request is open) it \
             resumes the agent with it as the next turn; what it commits then goes through \
             the checks again and updates its pull request. Mid-turn the agent hears \
             it at its next tool call, or when its turn ends. The run's log shows it \
             (`person`: sending, then delivered). Refused for a run that has ended.",
            move |ctx, p: MessageParams| send(&r, ctx.kernel, &p.run, &p.text),
        )
        .positional(&["run", "text"]),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.heard",
            "What the run's person said that its agent, mid-turn, has not heard yet, and \
             the mail its wake setting lets in; both are marked delivered.\n\nCalled by \
             the run's own session (Claude Code's hook).",
            move |ctx, _: NoParams| {
                let (run, phase) = r.mine(ctx.kernel, ctx.caller)?;
                let texts = heard(&r, ctx.kernel, &run, phase)?;
                let said = (!texts.is_empty()).then(|| heard_text(&texts));
                let mail = crate::mailed::heard(&r, ctx.kernel, &run, phase)?;
                let context: Vec<String> = said.into_iter().chain(mail).collect();
                Ok(Heard {
                    context: (!context.is_empty()).then(|| context.join("\n\n")),
                })
            },
        )
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, watch: bool) -> Said {
        Said {
            text: text.into(),
            watch,
        }
    }

    #[test]
    fn the_resumed_turn_carries_the_persons_words() {
        let prompt = resume_prompt(&[
            said("Use IndexedDB.", false),
            said("And add a test.", false),
        ]);
        assert!(prompt.starts_with("# Your person says\n\nUse IndexedDB.\n\nAnd add a test."));
        assert!(heard_text(&[said("Stop.", false)]).ends_with("while you work:\n\nStop."));
    }

    #[test]
    fn a_watch_firing_reaches_the_agent_as_data_never_as_its_person() {
        let only = resume_prompt(&[said("CI is green", true)]);
        assert!(only.starts_with("# A watch fired\n\nCI is green"), "{only}");
        assert!(!only.contains("Your person says"), "{only}");
        let both = resume_prompt(&[said("ship it", false), said("deploy live", true)]);
        assert!(
            both.starts_with("# Your person says\n\nship it\n\n# A watch fired\n\ndeploy live"),
            "{both}"
        );
        let mid = heard_text(&[said("deploy live", true)]);
        assert_eq!(
            mid,
            "[Dispatch] A watch fired while you work:\n\ndeploy live"
        );
    }
}
