//! The doc methods a person uses to decide: status, review, proposals,
//! publishing and deleting.

use docs::rules::Op;
use kernel::methods::{MethodTable, method};

use super::types::{DecideParams, DocParams, DocRemoved, PublishParams, StatusParams};
use super::{add, handlers, shelf};
use crate::methods::task::board::Board;

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "doc.status",
            "Accept, reopen, archive or restore a doc. Only a person can.",
            move |ctx, p: StatusParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Status {
                    doc: p.doc.clone(),
                    status: p.status,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, None), op)
            },
        )
        .positional(&["doc", "status"])
        .render(super::render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.review",
            "Mark a doc's head reviewed: its agent text has been read by a person.",
            move |ctx, p: DocParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Review { doc: p.doc.clone() };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, None), op)
            },
        )
        .positional(&["doc"])
        .render(super::render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.decide",
            "Approve or reject a proposed edit. Approving merges it over the current head.",
            move |ctx, p: DecideParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Decide {
                    doc: p.doc.clone(),
                    proposal: p.proposal,
                    approve: p.approve,
                    reason: p.reason,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, None), op)
            },
        )
        .positional(&["doc", "proposal"])
        .render(super::render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.publish",
            "Make a task that writes an accepted doc into the repository at a path.",
            move |ctx, p: PublishParams| {
                let project = Board::project(ctx, &p.project)?;
                handlers::publish(&b, ctx, &project, &p)
            },
        )
        .positional(&["doc", "path"]),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.delete",
            "Delete a doc. Only a person can; its id and slugs are never reused.",
            move |ctx, p: DocParams| {
                let project = Board::project(ctx, &p.project)?;
                let scope = shelf::locate(&b, ctx, &project, &p.doc)?;
                let cid = crate::methods::task::board::cid_or_new(p.cid);
                let op = Op::Delete { doc: p.doc.clone() };
                match shelf::apply(
                    &b,
                    ctx,
                    &project,
                    scope,
                    (&cid, &crate::methods::caller::principal(ctx)),
                    op,
                )? {
                    docs::Ack::Done { doc, .. } => Ok(DocRemoved { id: doc }),
                    docs::Ack::Refused(r) => Err(handlers::refused(r)),
                }
            },
        )
        .positional(&["doc"])
        .render(|v| format!("Deleted {}.", v["id"].as_str().unwrap_or(""))),
    );
}
