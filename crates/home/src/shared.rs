//! What the line carries besides tasks: team docs, decided by `docs`'
//! rules against this board.

use sequence::Stamp;

use crate::rules::{Ack, Board, HomeEvent};

/// Apply a docs op to the board's team docs. A link may name a task on this
/// board.
pub(crate) fn doc(
    board: &mut Board,
    stamp: &Stamp,
    op: &docs::Op,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let Board { tasks, docs, .. } = board;
    let known = |kind: &str, id: &str| match kind {
        "task" => tasks.get(id).is_some_and(|t| !t.removed),
        _ => false,
    };
    let (ack, changed) = docs::apply(docs, stamp, op, &known);
    events.extend(changed.into_iter().map(|event| HomeEvent::Doc { event }));
    Ack::Doc(ack)
}
