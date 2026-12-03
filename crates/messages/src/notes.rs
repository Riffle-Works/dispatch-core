//! Notes to a parent: the core tells a session when a terminal it started
//! is blocked (needs it) or ends. The note is a `notice` from the core
//! itself, so it waits in the parent's inbox like any mail.

use kernel::Write;
use kernel::rpc::RpcError;
use terminals::observe::{Change, Observer};
use terminals::status::StatusState;
use terminals::store::{Reason, Terminal};

use crate::mail::{Mail, Sender};
use crate::store::Kind;
use crate::validate::Draft;

fn name(t: &Terminal) -> String {
    t.name
        .as_ref()
        .map_or_else(|| t.id.clone(), |n| format!("{} ({n})", t.id))
}

/// The note for a change, if the parent should hear about it.
fn note(mail: &Mail, change: Change, t: &Terminal) -> Option<String> {
    let mut noted = mail
        .noted_blocked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match change {
        Change::Ended => {
            noted.remove(&t.id);
            Some(match (t.reason, t.exit_code) {
                (Some(Reason::Exited), Some(code)) => {
                    format!("{} ended with exit code {code}.", name(t))
                }
                (Some(Reason::Killed), _) => format!("{} was killed.", name(t)),
                (Some(Reason::Lost), _) => format!("{} was lost: its holder disappeared.", name(t)),
                (Some(Reason::Failed), _) => format!("{} could not start.", name(t)),
                _ => format!("{} ended.", name(t)),
            })
        }
        Change::Changed => {
            let blocked = t
                .status
                .as_ref()
                .filter(|s| s.state == StatusState::Blocked);
            match blocked {
                Some(status) if noted.insert(t.id.clone()) => Some(match &status.message {
                    Some(msg) => format!("{} is blocked and needs you: {msg}", name(t)),
                    None => format!("{} is blocked and needs you.", name(t)),
                }),
                Some(_) => None,
                None => {
                    noted.remove(&t.id);
                    None
                }
            }
        }
        Change::Started => None,
    }
}

impl Observer for Mail {
    fn terminal(&self, w: &mut Write<'_>, change: Change, t: &Terminal) -> Result<(), RpcError> {
        if change == Change::Ended
            && let Some(session) = self.sessions.reader.get(w.conn(), &t.id)?
        {
            self.withdraw(w, &session)?;
        }
        let Some(parent) = &t.parent else {
            return Ok(());
        };
        let Some(body) = note(self, change, t) else {
            return Ok(());
        };
        let Some(session) = self.sessions.reader.get(w.conn(), parent)? else {
            return Ok(());
        };
        let system = Sender::system();
        let draft = Draft {
            to: vec![session.address],
            body,
            kind: Some(Kind::Notice),
            data: Some(serde_json::json!({ "terminal": t.id })),
            ..Draft::default()
        };
        self.send(w, &system, &draft).map(|_| ())
    }
}
