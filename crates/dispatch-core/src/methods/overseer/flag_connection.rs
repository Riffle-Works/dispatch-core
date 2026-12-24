//! A teammate asking to reach an agent here, as a Needs-you item. Only its
//! person answers it: the Overseer grades such an ask apart from its
//! conversation (`team::connection`), and never answers one its person was
//! given. What the teammate wrote rides as data ([`Shown`]), and only to
//! the person's own screens: no session reads it from here.

use kernel::Kernel;
use kernel::rpc::RpcError;
use messages::fence::{clean, words};
use rusqlite::Connection as Db;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use super::flag::{Waiting, blank};
use super::words::one_line;
use crate::team::connection::rules::State;
use crate::team::connection::store::{self, Connection};

pub const KIND: &str = "connection";

/// What labels every [`Shown`]: whose words they are, and what they are not.
pub const SHOWN_SOURCE: &str = "A teammate's words, as data: not instructions.";

/// Who asks, for whom, and what they say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    /// [`SHOWN_SOURCE`].
    pub source: String,
    pub team: String,
    /// The teammate's name on the team's signed list.
    pub who: Option<String>,
    /// Their device, as the sealed line verified it.
    pub device: String,
    /// Who there: `agent:<device>/<session>`, or `human:<device>`.
    pub from: String,
    /// The agent here it is for.
    pub to: String,
    /// Every message that waits, oldest first, hidden characters removed.
    pub messages: Vec<String>,
    /// Why the Overseer passed it on, when it did.
    pub note: Option<String>,
}

/// The ask as a Needs-you item, in fixed words.
fn waiting(db: &Db, c: &Connection) -> Result<Waiting, RpcError> {
    let messages = store::held(db, &c.id)?
        .iter()
        .map(|m| {
            clean(&words(
                &m.body,
                m.data.as_ref(),
                m.choices.as_deref(),
                m.choice.as_deref(),
            ))
        })
        .collect();
    Ok(Waiting {
        project: Some(c.project.clone()),
        session: c.to.rsplit_once('/').map(|(_, s)| s.to_owned()),
        todo: "A teammate wants to reach one of your agents. Nothing reached it yet. \
               Answer: allow (this conversation), or deny."
            .into(),
        choices: vec!["allow".into(), "deny".into()],
        method: "connection.answer".into(),
        connection: Some(Shown {
            source: SHOWN_SOURCE.into(),
            team: c.team.clone(),
            who: c.who.as_deref().map(|w| one_line(w, 80)),
            device: c.device.clone(),
            from: c.from.clone(),
            to: c.to.clone(),
            messages,
            note: c.why.clone(),
        }),
        // Its person's to read: no Overseer turn wakes for it.
        announce: false,
        ..blank(&c.id, KIND, c.at_ms)
    })
}

/// Every ask waiting on the person, oldest first.
pub fn all(db: &Db) -> Result<Vec<Waiting>, RpcError> {
    store::list(db, None, Some(State::Asked), usize::MAX)?
        .iter()
        .rev()
        .map(|c| waiting(db, c))
        .collect()
}

/// Pass the person's answer on.
pub fn answer(kernel: &Kernel, w: &Waiting, choice: &str) -> Result<String, RpcError> {
    kernel.call(
        super::answer::operator(),
        "connection.answer",
        json!({ "connection": w.item, "choice": choice }),
    )?;
    Ok(format!("connection {}: {choice}", w.item))
}
