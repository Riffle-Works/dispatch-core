//! What the line carries besides tasks: team docs and team memory,
//! decided by the `docs` and `memory` rules against this board, and the
//! record of which core syncs the project.

use sequence::Stamp;

use std::collections::BTreeMap;

use crate::rules::{Ack, Board, HomeEvent, Refusal, Syncer};

/// Apply a docs op to the board's team docs. A link may name a task on this
/// board.
pub(crate) fn doc(
    board: &mut Board,
    stamp: &Stamp,
    op: &docs::Op,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let Board {
        tasks,
        docs,
        memory,
        ..
    } = board;
    let known = |kind: &str, id: &str| match kind {
        "task" => tasks.get(id).is_some_and(|t| !t.removed),
        "memory" => memory.resolve(id).is_some(),
        _ => false,
    };
    let (ack, changed) = docs::apply(docs, stamp, op, &known);
    events.extend(changed.into_iter().map(|event| HomeEvent::Doc { event }));
    Ack::Doc(ack)
}

/// Apply a memory op to the board's team memory.
pub(crate) fn memory(
    board: &mut Board,
    stamp: &Stamp,
    op: &memory::Op,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let (ack, changed) = memory::apply(&mut board.memory, stamp, op);
    events.extend(changed.into_iter().map(|event| HomeEvent::Memory { event }));
    Ack::Memory(ack)
}

/// Hand the sync role over. Refused unless the caller names who holds it
/// now, so two cores taking it at once cannot both win.
pub(crate) fn syncer(
    board: &mut Board,
    stamp: &Stamp,
    core: Option<&str>,
    previous: Option<&str>,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let held = board.syncer.as_ref().map(|s| s.core.as_str());
    if held != previous {
        return Ack::Refused(Refusal::SyncHeld {
            syncer: board.syncer.clone(),
        });
    }
    if held == core {
        return Ack::Applied {
            seq: stamp.seq - 1,
            renamed: None,
            stale: BTreeMap::new(),
        };
    }
    board.syncer = core.map(|c| Syncer {
        core: c.to_owned(),
        by: stamp.actor.clone(),
        since_ms: stamp.at_ms,
    });
    events.push(HomeEvent::SyncerChanged {
        syncer: board.syncer.clone(),
        rev: stamp.seq,
    });
    Ack::Applied {
        seq: stamp.seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}
