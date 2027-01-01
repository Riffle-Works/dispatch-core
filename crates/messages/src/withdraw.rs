//! Questions no one waits on any more. When the agent that asked is gone
//! for good (its run stopped, failed or landed), its open questions leave
//! its person's attention: the core answers each, marked `withdrawn` with
//! why, and a reply that comes later is refused, saying so.

use kernel::Write;
use kernel::rpc::RpcError;
use rusqlite::Connection;
use serde_json::json;

use crate::gates::{GateType, gate_type};
use crate::mail::{Mail, Sender, Sent};
use crate::store::{self, Kind, Message};
use crate::validate::Draft;

/// The key of an answer's data that says its question was withdrawn, and
/// why.
pub const KEY: &str = "withdrawn";

/// Whether withdrawing the asker's questions takes `question`: a plain
/// question or a gate on the asker's own tool call does; a gate about
/// something that outlives the asker (a wake, say) stays for a person.
pub fn withdraws(question: &Message) -> bool {
    matches!(
        gate_type(question),
        None | Some(GateType::ToolApproval | GateType::Scope)
    )
}

/// Why `answer` withdrew its question, when it did.
pub fn why(answer: &Message) -> Option<&str> {
    answer.data.as_ref()?.get(KEY)?.as_str()
}

/// Whether `draft` from `sender` is the core withdrawing a question: it
/// answers with no choice, whatever choices the question offered.
pub(crate) fn is_withdrawal(sender: &Sender, draft: &Draft) -> bool {
    sender.address == crate::address::SYSTEM
        && draft
            .data
            .as_ref()
            .is_some_and(|d| d.get(KEY).is_some_and(serde_json::Value::is_string))
}

/// The error for answering `question`, which is answered already: a plain
/// one when the core withdrew it.
pub(crate) fn answered(conn: &Connection, question: &Message) -> Result<RpcError, RpcError> {
    let answer = store::answer_to(conn, &question.id)?;
    Ok(match answer.as_ref().and_then(why) {
        Some(why) => RpcError::conflict(format!(
            "{} was withdrawn ({why}); no one waits on an answer now",
            question.id
        )),
        None => RpcError::conflict(format!("{} is already answered", question.id)),
    })
}

impl Mail {
    /// Withdraw the open blocking questions asked from any of `from`,
    /// saying `why`. Answers how many were withdrawn.
    pub fn withdraw_questions(
        &self,
        w: &mut Write<'_>,
        from: &[String],
        why: &str,
    ) -> Result<usize, RpcError> {
        let mut n = 0;
        for address in from {
            for question in store::open_questions_from(w.conn(), address)? {
                if !withdraws(&question) {
                    continue;
                }
                let choice = gate_type(&question).map(|_| "deny");
                self.withdraw_one(w, &question, choice, why)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Withdraw a tool-approval gate that needs no person's yes any more,
    /// saying `why`: the call it holds goes on.
    pub fn withdraw_allowed(
        &self,
        w: &mut Write<'_>,
        gate: &Message,
        why: &str,
    ) -> Result<(), RpcError> {
        self.withdraw_one(w, gate, Some("approve"), why).map(|_| ())
    }

    /// Withdraw `question` with `choice`, saying `why`. Refused once it is
    /// answered.
    pub(crate) fn withdraw_one(
        &self,
        w: &mut Write<'_>,
        question: &Message,
        choice: Option<&str>,
        why: &str,
    ) -> Result<Sent, RpcError> {
        let draft = Draft {
            to: vec![question.from.clone()],
            body: format!("Withdrawn: {why}."),
            kind: Some(Kind::Answer),
            reply_to: Some(question.id.clone()),
            choice: choice.map(str::to_owned),
            data: Some(json!({ KEY: why })),
            ..Draft::default()
        };
        self.send(w, &Sender::system(), &draft)
    }
}
