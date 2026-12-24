//! A teammate's message for an agent here, checked before anything here
//! can read it: this core, the one that receives it, decides from what the
//! sealed line verified, whatever the sender's app says. What is not let in
//! is held out of every inbox, so no agent sees a word of it.

use home::Command;
use home::mail::TeamMail;
use kernel::Write;
use kernel::rpc::RpcError;
use link::Queued;
use messages::store::Origin;
use rusqlite::{Connection as Db, OptionalExtension};

use super::judge;
use super::rules::{self, By, Facts, State, Step};
use super::store::{self, Connection, Ends, Start};
use super::{Changed, EVENT};
use crate::links::{mailin, outbox};
use crate::methods::task::board::{cid_or_new, random_hex};
use crate::team::members::name_on;

/// Whether `mail` may be delivered now. When it may not, it is held or
/// refused here, and there is nothing left for the caller to do.
pub fn admit(
    w: &mut Write<'_>,
    ends: Ends<'_>,
    mail: &TeamMail,
    replies_to: Option<&str>,
) -> Result<bool, RpcError> {
    let now = kernel::now_ms();
    let policy = store::policy(w.conn(), ends.team)?;
    let lately = store::lately(w.conn(), ends.device, now)?;
    let found = store::last(w.conn(), ends)?;
    let step = rules::step(&Facts {
        mode: policy.mode,
        invited: invited(w.conn(), replies_to)?,
        last: found.as_ref().map(|(_, l)| *l),
        open: lately.open,
        asks: lately.asks,
        grades: lately.grades,
        bytes: size(mail),
        gradable: judge::gradable(mail),
        now_ms: now,
    });
    let start = |state, by, why| Start {
        mode: policy.mode,
        state,
        by,
        why,
    };
    match (step, found) {
        (Step::Deliver, _) => Ok(true),
        (Step::Go, Some((c, _))) => {
            store::touch(w.conn(), &c.id, now)?;
            Ok(true)
        }
        (Step::Join, Some((c, _))) => {
            store::hold(w.conn(), &c.id, mail)?;
            store::touch(w.conn(), &c.id, now)?;
            changed(w, store::get(w.conn(), &c.id)?)?;
            Ok(false)
        }
        (Step::Refuse(by, why), _) => {
            if let Some(id) = store::repeated(w.conn(), ends, why, now)? {
                store::touch(w.conn(), &id, now)?;
                return Ok(false);
            }
            let begin = start(State::Denied, Some(by), Some(why));
            let c = store::insert(w.conn(), ends, begin, &mail.body, now)?;
            if lately.told < rules::TOLD_PER_HOUR {
                tell(w.conn(), &c, mail)?;
            }
            changed(w, c)?;
            Ok(false)
        }
        (Step::Grade, _) => hold_new(w, ends, start(State::Grading, None, None), mail, now),
        (Step::Ask | Step::Go | Step::Join, _) => {
            hold_new(w, ends, start(State::Asked, None, None), mail, now)
        }
    }
}

fn hold_new(
    w: &mut Write<'_>,
    ends: Ends<'_>,
    start: Start<'_>,
    mail: &TeamMail,
    now: i64,
) -> Result<bool, RpcError> {
    let c = store::insert(w.conn(), ends, start, &mail.body, now)?;
    store::hold(w.conn(), &c.id, mail)?;
    changed(w, c)?;
    Ok(false)
}

fn size(mail: &TeamMail) -> usize {
    serde_json::to_string(mail).map_or(usize::MAX, |s| s.len())
}

/// Say that a connection changed.
pub fn changed(w: &mut Write<'_>, connection: Connection) -> Result<(), RpcError> {
    w.emit(EVENT, &Changed { connection })?;
    Ok(())
}

/// Whether the message replied to (already matched to these two ends) is
/// in a conversation someone on this core started: an agent here asked, so
/// the answer comes back. One a teammate started stays theirs, however
/// often an agent here replied in it.
fn invited(db: &Db, replies_to: Option<&str>) -> Result<bool, RpcError> {
    let Some(target) = replies_to else {
        return Ok(false);
    };
    let origin: Option<Option<String>> = db
        .query_row(
            "SELECT root.origin FROM messages m JOIN messages root ON root.id = m.thread
             WHERE m.id = ?1",
            [target],
            |r| r.get(0),
        )
        .optional()?;
    let team = messages::store::text(&Origin::Team);
    Ok(origin.is_some_and(|o| o.is_none_or(|o| o != team)))
}

/// Tell the sender their message was refused, in fixed words, from this
/// device's person to the session that wrote, answering a question so
/// nothing there waits on it. It joins only their own thread, so their core
/// takes it whatever its own setting.
fn tell(db: &Db, c: &Connection, mail: &TeamMail) -> Result<(), RpcError> {
    let me = name_on(db, &c.team, &mail.to_device).unwrap_or_else(|| "your teammate".into());
    let kind = match mail.kind.as_str() {
        "question" | "handoff" => "answer",
        _ => "message",
    };
    let note = TeamMail {
        id: format!("m-{}{}", random_hex(), random_hex()),
        to_device: c.device.clone(),
        to_session: mail.from_session.clone(),
        from_session: None,
        kind: kind.into(),
        body: format!(
            "Not delivered: Dispatch on {me}'s machine did not pass this on to their agent. \
             Ask {me} in person if it matters. (Written by Dispatch, not by {me}.)"
        ),
        data: None,
        urgent: false,
        blocking: false,
        choices: None,
        choice: None,
        reply_to: Some(mail.id.clone()),
        expires_at_ms: None,
    };
    let queued = Queued {
        cid: cid_or_new(None),
        actor: messages::address::SYSTEM.to_owned(),
        at_ms: kernel::now_ms(),
        command: Command::Mail {
            device: None,
            mail: note,
        },
    };
    outbox::queue(db, &c.project, &queued)?;
    store::told(db, &c.id)
}

/// Let a connection in: what it holds is delivered, in order, to the
/// session it was for (held there when it ended meanwhile). A device no
/// longer on the team gets nothing in.
pub fn allow(
    w: &mut Write<'_>,
    operator: &str,
    c: &Connection,
    by: By,
    why: Option<&str>,
) -> Result<Connection, RpcError> {
    let now = kernel::now_ms();
    if !crate::team::members::is_member(w.conn(), &c.team, &c.device)? {
        return deny(w, c, By::Limit, "That device is no longer on the team.");
    }
    let mail = store::held(w.conn(), &c.id)?;
    let reader = sessions::store::Reader {
        operator: operator.to_owned(),
    };
    for m in &mail {
        let session = match &m.to_session {
            Some(id) => reader.get(w.conn(), id)?,
            None => None,
        };
        let Some(session) = session else { continue };
        if m.expires_at_ms.is_some_and(|at| at <= now) {
            continue;
        }
        let ended = session.observed == Some(sessions::store::Observed::Ended);
        mailin::hand_over(w, &c.project, &c.device, m, &session.address, ended)?;
    }
    let done = store::decide(w.conn(), &c.id, State::Allowed, by, why, now)?;
    changed(w, done.clone())?;
    Ok(done)
}

/// Refuse a connection that waits: what it holds is let go, and its sender
/// told once.
pub fn deny(w: &mut Write<'_>, c: &Connection, by: By, why: &str) -> Result<Connection, RpcError> {
    let now = kernel::now_ms();
    let first = store::held(w.conn(), &c.id)?.into_iter().next();
    let done = store::decide(w.conn(), &c.id, State::Denied, by, Some(why), now)?;
    let told = store::lately(w.conn(), &c.device, now)?.told;
    if let Some(mail) = first
        && told < rules::TOLD_PER_HOUR
    {
        tell(w.conn(), &done, &mail)?;
    }
    changed(w, done.clone())?;
    Ok(done)
}
