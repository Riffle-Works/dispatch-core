//! A run that asked its person something: it waits, keeping its task, and
//! the person's answer resumes its agent's session as the next turn.
//!
//! What counts and what the agent is told are decided here from values;
//! [`resume_answered`] does the IO, from the pipeline worker.

use kernel::Kernel;
use kernel::rpc::RpcError;
use messages::gates::{GateType, gate_type};
use messages::store::Message;
use rusqlite::Connection;

use crate::model::{Run, RunState, Step};
use crate::pipeline::Ctx;
use crate::runtime::Runner;
use crate::store;

/// The questions a run waits on, of those its session left open: tool
/// approvals and scope gates are answered while the call waits, so they
/// never hold a turn that ended.
pub fn awaited(open: &[Message]) -> Vec<String> {
    open.iter()
        .filter(|m| !matches!(gate_type(m), Some(GateType::ToolApproval | GateType::Scope)))
        .map(|m| m.id.clone())
        .collect()
}

/// The open questions the session at `address` asked that a run waits on.
pub(crate) fn open_from(conn: &Connection, address: &str) -> Result<Vec<String>, RpcError> {
    Ok(awaited(&messages::store::open_questions_from(
        conn, address,
    )?))
}

/// The next turn's prompt: each question the agent asked and the answer
/// it got, in the order it asked them.
pub fn resume_prompt(answered: &[(Message, Message)]) -> String {
    let mut out = vec!["# Your person answered".to_owned()];
    for (question, answer) in answered {
        out.push(format!("\nYou asked ({}):\n", question.id));
        out.extend(question.body.lines().map(|line| format!("> {line}")));
        let choice = answer
            .choice
            .as_ref()
            .map_or_else(String::new, |c| format!(" `{c}`"));
        out.push(format!(
            "\nThey answered{choice}:\n\n{}",
            answer.body.trim()
        ));
    }
    out.push(
        "\nGo on with the task from where you stopped. If you still cannot go on \
         without your person, ask again and end your turn."
            .to_owned(),
    );
    out.join("\n") + "\n"
}

/// Each question paired with its answer, or `None` while one is open.
fn answers(
    conn: &Connection,
    asked: &[String],
) -> Result<Option<Vec<(Message, Message)>>, RpcError> {
    let mut out = Vec::new();
    for id in asked {
        let Some(question) = messages::store::get_message(conn, id)? else {
            continue;
        };
        let Some(answer) = messages::store::answer_to(conn, id)? else {
            return Ok(None);
        };
        out.push((question, answer));
    }
    Ok(Some(out))
}

/// Move every waiting run whose questions are all answered on: its next
/// prompt is the answers, and resuming it is pending.
pub(crate) fn resume_answered(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    let waiting: Vec<Run> = kernel
        .read(store::list)?
        .into_iter()
        .filter(|r| r.state == RunState::Waiting && r.pending.is_none())
        .collect();
    for run in waiting {
        let Some(answered) = kernel.read(|c| answers(c, &run.asked))? else {
            continue;
        };
        let mut prompt = resume_prompt(&answered);
        kernel.write(|w| {
            let mut spec = store::spec(w.conn(), &run.id)?;
            if !run.adapter.abilities().resume || run.agent_session.is_none() {
                // An agent that cannot be resumed starts over: it needs the
                // task again.
                prompt = format!("{}\n\n{prompt}", spec.prompt);
            }
            spec.current = prompt;
            store::save_spec(w.conn(), &run.id, &spec)
        })?;
        // What an answer leads to does not depend on the project's policy.
        let policy = crate::model::Policy {
            fix_cap: 0,
            auto_merge: false,
        };
        runner.update(kernel, &run.id, |r| {
            if r.state != RunState::Waiting {
                return Ok(());
            }
            let (state, action) = crate::model::advance(r, &Step::Answered, policy);
            r.state = state;
            r.pending = Some(action);
            r.asked.clear();
            r.reason = None;
            Ok(())
        })?;
        runner.log(
            kernel,
            &run.id,
            "system",
            "its person answered; resuming the agent",
        )?;
    }
    Ok(())
}

/// Start the agent again, resumed, with the answers as its prompt.
pub(crate) fn resume(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    cx.runner
        .start_phase(cx.kernel, &run.id, crate::model::Phase::Answer)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use messages::store::Kind;
    use serde_json::json;

    use super::*;

    fn message(id: &str, kind: Kind, body: &str, data: Option<serde_json::Value>) -> Message {
        Message {
            id: id.into(),
            thread: id.into(),
            reply_to: None,
            from: "agent:me/t-1".into(),
            to: vec!["human:me".into()],
            kind,
            body: body.into(),
            data,
            urgent: false,
            blocking: true,
            choices: None,
            choice: None,
            created_at_ms: 0,
        }
    }

    #[test]
    fn a_run_waits_on_its_questions_but_not_on_a_tool_call_it_was_asked_about() {
        let open = [
            message("m-1", Kind::Question, "Which cache?", None),
            message(
                "m-2",
                Kind::Question,
                "Run ls?",
                Some(json!({ "type": "tool-approval", "tool": "Bash", "input": {} })),
            ),
            message(
                "m-3",
                Kind::Question,
                "Wake t-2?",
                Some(json!({ "type": "wake", "target": "t-2", "message": "go" })),
            ),
        ];
        assert_eq!(awaited(&open), ["m-1", "m-3"]);
    }

    #[test]
    fn the_resumed_turn_hears_each_question_and_its_answer() {
        let mut answer = message("m-9", Kind::Answer, "Use IndexedDB.", None);
        answer.choice = Some("approve".into());
        let prompt = resume_prompt(&[(
            message("m-1", Kind::Question, "Which cache?\nIt matters.", None),
            answer,
        )]);
        assert!(prompt.contains("> Which cache?\n> It matters."), "{prompt}");
        assert!(
            prompt.contains("They answered `approve`:\n\nUse IndexedDB."),
            "{prompt}"
        );
        assert!(prompt.contains("Go on with the task"), "{prompt}");
    }
}
