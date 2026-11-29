//! `message.markRead`: the caller says a message it received is handled,
//! so its own delivery of it is read on every view of this core.

use std::sync::Arc;

use kernel::Write;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::UNREAD;
use crate::mail::{Mail, Sender, set_state};
use crate::store::{self, Delivery, DeliveryState};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MarkReadParams {
    /// The message, as its `id` in the caller's inbox.
    message: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Marked {
    /// The caller's deliveries of the message, as they now stand.
    deliveries: Vec<Delivery>,
}

/// Mark `recipient`'s unread deliveries of `message` read, under any of
/// its addresses; how many moved. Nobody else's delivery is touched.
pub(crate) fn mark_read(
    w: &mut Write<'_>,
    message: &str,
    recipient: &Sender,
) -> Result<usize, RpcError> {
    let mine: Vec<Delivery> = store::deliveries_of(w.conn(), message)?
        .into_iter()
        .filter(|d| recipient.is(&d.recipient) && UNREAD.contains(&d.state))
        .collect();
    for d in &mine {
        set_state(w, &d.id, DeliveryState::Read)?;
    }
    Ok(mine.len())
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    let mail = mail.clone();
    table.add(
        method(
            "message.markRead",
            "Mark a message you received read: handled, so `message.unread` and \
             `message.inbox` stop counting it. Only your own delivery of it changes; \
             one already read or answered stays as it is.",
            move |ctx, p: MarkReadParams| {
                ctx.kernel.write(|w| {
                    let me = mail.sender(w.conn(), ctx.caller)?;
                    let missing =
                        || RpcError::not_found(format!("no message `{}` for you", p.message));
                    let theirs: Vec<Delivery> = store::deliveries_of(w.conn(), &p.message)?
                        .into_iter()
                        .filter(|d| me.is(&d.recipient))
                        .collect();
                    if theirs.is_empty() {
                        return Err(missing());
                    }
                    mark_read(w, &p.message, &me)?;
                    let deliveries = store::deliveries_of(w.conn(), &p.message)?
                        .into_iter()
                        .filter(|d| me.is(&d.recipient))
                        .collect();
                    Ok(Marked { deliveries })
                })
            },
        )
        .positional(&["message"])
        .access(Access::Session),
    );
}
