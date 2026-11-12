//! `message.unread`: how much mail is waiting, for the footer the MCP adds
//! to tool results and for agent hooks.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::UNREAD;
use crate::mail::Mail;
use crate::store::{self, Via};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct UnreadParams {
    /// The session to ask about. A session asks about itself and leaves
    /// this out; the operator names one, or gets their own.
    session: Option<String>,
}

/// What is waiting in an inbox.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Unread {
    pub recipient: String,
    /// Unread deliveries.
    pub count: usize,
    /// How many of them were sent to it directly, not through a channel.
    pub direct: usize,
    /// Who sent them, newest first, each once.
    pub from: Vec<String>,
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    let mail = mail.clone();
    table.add(
        method(
            "message.unread",
            "Count unread mail, and say who it is from.",
            move |ctx, p: UnreadParams| {
                ctx.kernel.read(|c| {
                    let recipient = match p.session.as_deref() {
                        None => mail.sender(c, ctx.caller)?.address,
                        Some(named) => mail.sessions.target(c, ctx.caller, Some(named))?.address,
                    };
                    let waiting = store::inbox(c, &recipient, &UNREAD, usize::MAX)?;
                    let mut from: Vec<String> = Vec::new();
                    for d in &waiting {
                        if let Some(m) = store::get_message(c, &d.message)?
                            && !from.contains(&m.from)
                        {
                            from.push(m.from);
                        }
                    }
                    Ok(Unread {
                        count: waiting.len(),
                        direct: waiting.iter().filter(|d| d.via == Via::Direct).count(),
                        from,
                        recipient,
                    })
                })
            },
        )
        .access(Access::Session),
    );
}
