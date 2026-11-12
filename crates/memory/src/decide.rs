//! How each memory op is decided: saving (directly, or as a proposal),
//! retiring, and a person's decision on a proposal.

use sequence::Stamp;

use crate::model::{Entry, Reason, Scope, Status, Trust, content_hash, handle};
use crate::rules::{
    Ack, Action, Event, NewEntry, Outcome, Proposal, ProposalState, REJECTION_HOLD_MS, Shelf, done,
    is_person, mint, refuse,
};

/// The id of a live entry a supersede or retire names, in the same scope.
fn target(shelf: &Shelf, reference: &str, scope: Scope) -> Result<String, Ack> {
    match shelf.resolve(reference) {
        Some(e) if e.status == Status::Active && e.scope == scope => Ok(e.id.clone()),
        Some(e) if e.status != Status::Active => Err(refuse(
            "invalid",
            format!("{} is already retired", e.handle),
        )),
        Some(e) => Err(refuse(
            "invalid",
            format!("{} is in another scope", e.handle),
        )),
        None => Err(refuse(
            "not-found",
            format!("no memory entry `{reference}`"),
        )),
    }
}

/// Refuse the same lesson twice: already remembered, already proposed, or
/// rejected in the last 30 days.
fn duplicate(shelf: &Shelf, stamp: &Stamp, new: &NewEntry, hash: &str) -> Option<Ack> {
    if let Some(e) = shelf.entries.values().find(|e| {
        e.status == Status::Active
            && e.scope == new.scope
            && content_hash(e.kind, &e.title, &e.body) == hash
    }) {
        return Some(refuse(
            "conflict",
            format!("already remembered as {}", e.handle),
        ));
    }
    shelf.proposals.values().find_map(|p| {
        let same = p.hash.as_deref() == Some(hash);
        match p.state {
            ProposalState::Open if same => {
                Some(refuse("conflict", format!("already proposed as {}", p.id)))
            }
            ProposalState::Rejected
                if same
                    && p.decided_ms
                        .is_some_and(|d| stamp.at_ms - d < REJECTION_HOLD_MS) =>
            {
                Some(refuse(
                    "conflict",
                    format!("a person rejected this lesson ({})", p.id),
                ))
            }
            _ => None,
        }
    })
}

pub(crate) fn save(
    shelf: &mut Shelf,
    stamp: &Stamp,
    new: &NewEntry,
    events: &mut Vec<Event>,
) -> Ack {
    let old = match new
        .supersedes
        .as_deref()
        .map(|r| target(shelf, r, new.scope))
    {
        Some(Err(ack)) => return ack,
        Some(Ok(id)) => Some(id),
        None => None,
    };
    let hash = content_hash(new.kind, &new.title, &new.body);
    if let Some(ack) = duplicate(shelf, stamp, new, &hash) {
        return ack;
    }
    let person = is_person(&stamp.actor);
    if new.scope == Scope::Team && !person {
        let id = mint("mp", &stamp.cid);
        let mut content = new.clone();
        content.supersedes.clone_from(&old);
        shelf.proposals.insert(
            id.clone(),
            Proposal {
                id: id.clone(),
                action: if old.is_some() {
                    Action::Supersede
                } else {
                    Action::Add
                },
                target: old,
                content: Some(content),
                reason: None,
                author: stamp.actor.clone(),
                hash: Some(hash),
                state: ProposalState::Open,
                decided_by: None,
                decision: None,
                result: None,
                created_ms: stamp.at_ms,
                decided_ms: None,
            },
        );
        events.push(Event::Proposal { id: id.clone() });
        return done(Outcome::Proposed, None, Some(id));
    }
    let trust = if person { Trust::Human } else { Trust::Agent };
    let id = create(
        shelf,
        stamp,
        new,
        old.as_deref(),
        trust,
        (None, None),
        events,
    );
    done(Outcome::Active, Some(id), None)
}

/// Write an entry, retiring the one it supersedes.
fn create(
    shelf: &mut Shelf,
    stamp: &Stamp,
    new: &NewEntry,
    old: Option<&str>,
    trust: Trust,
    (proposal, decided_by): (Option<String>, Option<String>),
    events: &mut Vec<Event>,
) -> String {
    let id = mint("mem", &stamp.cid);
    let author = shelf
        .proposals
        .get(proposal.as_deref().unwrap_or(""))
        .map_or_else(|| stamp.actor.clone(), |p| p.author.clone());
    shelf.entries.insert(
        id.clone(),
        Entry {
            id: id.clone(),
            handle: handle(&id),
            scope: new.scope,
            kind: new.kind,
            title: new.title.clone(),
            body: new.body.clone(),
            milestone: new.milestone.clone(),
            applies_to: new.applies_to.clone(),
            project: new.project.clone(),
            author,
            trust,
            status: Status::Active,
            reason: None,
            pinned: new.pinned && is_person(&stamp.actor),
            supersedes: old.map(str::to_owned),
            superseded_by: None,
            origin: new.origin.clone(),
            proposal,
            decided_by,
            rev: 1,
            created_ms: stamp.at_ms,
            updated_ms: stamp.at_ms,
        },
    );
    events.push(Event::Entry { id: id.clone() });
    if let Some(old) = old {
        end(shelf, stamp, old, Reason::Superseded, Some(&id), events);
    }
    id
}

/// Retire an entry.
fn end(
    shelf: &mut Shelf,
    stamp: &Stamp,
    id: &str,
    reason: Reason,
    by: Option<&str>,
    events: &mut Vec<Event>,
) {
    if let Some(e) = shelf
        .entries
        .get_mut(id)
        .filter(|e| e.status == Status::Active)
    {
        e.status = Status::Retired;
        e.reason = Some(reason);
        e.superseded_by = by.map(str::to_owned);
        e.rev += 1;
        e.updated_ms = stamp.at_ms;
        events.push(Event::Entry { id: id.to_owned() });
    }
}

pub(crate) fn retire(
    shelf: &mut Shelf,
    stamp: &Stamp,
    reference: &str,
    reason: &str,
    events: &mut Vec<Event>,
) -> Ack {
    let Some(scope) = shelf.resolve(reference).map(|e| e.scope) else {
        return refuse("not-found", format!("no memory entry `{reference}`"));
    };
    let id = match target(shelf, reference, scope) {
        Ok(id) => id,
        Err(ack) => return ack,
    };
    if scope == Scope::Team && !is_person(&stamp.actor) {
        if let Some(p) = shelf.proposals.values().find(|p| {
            p.state == ProposalState::Open
                && p.action == Action::Retire
                && p.target.as_deref() == Some(&id)
        }) {
            return refuse(
                "conflict",
                format!("its retirement is already proposed as {}", p.id),
            );
        }
        let pid = mint("mp", &stamp.cid);
        shelf.proposals.insert(
            pid.clone(),
            Proposal {
                id: pid.clone(),
                action: Action::Retire,
                target: Some(id),
                content: None,
                reason: Some(reason.to_owned()),
                author: stamp.actor.clone(),
                hash: None,
                state: ProposalState::Open,
                decided_by: None,
                decision: None,
                result: None,
                created_ms: stamp.at_ms,
                decided_ms: None,
            },
        );
        events.push(Event::Proposal { id: pid.clone() });
        return done(Outcome::Proposed, None, Some(pid));
    }
    end(shelf, stamp, &id, Reason::Forgotten, None, events);
    done(Outcome::Retired, Some(id), None)
}

pub(crate) fn decide(
    shelf: &mut Shelf,
    stamp: &Stamp,
    id: &str,
    approve: bool,
    reason: Option<&str>,
    events: &mut Vec<Event>,
) -> Ack {
    if !is_person(&stamp.actor) {
        return refuse("forbidden", "only a person can decide a memory proposal");
    }
    let Some(p) = shelf.proposals.get(id).cloned() else {
        return refuse("not-found", format!("no memory proposal `{id}`"));
    };
    if p.state != ProposalState::Open {
        return refuse(
            "invalid",
            format!("the proposal is already {:?}", p.state).to_lowercase(),
        );
    }
    let mut result = None;
    if approve {
        let trust = if is_person(&p.author) {
            Trust::Human
        } else {
            Trust::Confirmed
        };
        match (p.action, &p.content) {
            (Action::Retire, _) => {
                if let Some(t) = &p.target {
                    end(shelf, stamp, t, Reason::Forgotten, None, events);
                }
            }
            (_, Some(content)) => {
                let still = p.target.as_deref().filter(|t| {
                    shelf
                        .entries
                        .get(*t)
                        .is_some_and(|e| e.status == Status::Active)
                });
                let decided = (Some(p.id.clone()), Some(stamp.actor.clone()));
                result = Some(create(shelf, stamp, content, still, trust, decided, events));
            }
            (_, None) => {}
        }
    }
    let p = shelf.proposals.get_mut(id).expect("checked");
    p.state = if approve {
        ProposalState::Approved
    } else {
        ProposalState::Rejected
    };
    p.decided_by = Some(stamp.actor.clone());
    p.decision = reason.map(str::to_owned);
    p.decided_ms = Some(stamp.at_ms);
    p.result.clone_from(&result);
    events.push(Event::Proposal { id: id.to_owned() });
    let outcome = if approve {
        Outcome::Approved
    } else {
        Outcome::Rejected
    };
    done(outcome, result, Some(id.to_owned()))
}
