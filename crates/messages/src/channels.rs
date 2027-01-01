//! Channels: named groups of addresses. A message to `channel:<name>` goes
//! to every member but the sender. Members are sessions and people, never
//! runs or other channels.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::{self, Address};
use crate::mail::Mail;
use crate::store;

/// A channel and who is in it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub name: String,
    /// Member addresses, sorted.
    pub members: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ChannelEvent {
    channel: Channel,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MemberParams {
    /// The channel's name, such as `backend` (without `channel:`).
    channel: String,
    /// Who joins or leaves. A session can only add or remove itself and
    /// leaves this out; the operator may name any session or person.
    member: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Debug, Serialize, JsonSchema)]
struct ChannelList {
    channels: Vec<Channel>,
}

fn list(conn: &Connection) -> Result<Vec<Channel>, RpcError> {
    let mut stmt = conn.prepare("SELECT name FROM channels ORDER BY name")?;
    let names: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    names
        .into_iter()
        .map(|name| {
            let members = store::channel_members(conn, &name)?.unwrap_or_default();
            Ok(Channel { name, members })
        })
        .collect()
}

impl Mail {
    /// Add or remove a member; answers with the channel as it now stands.
    fn membership(
        &self,
        w: &mut kernel::Write<'_>,
        caller: kernel::methods::Caller,
        p: &MemberParams,
        join: bool,
    ) -> Result<Channel, RpcError> {
        let raw = format!("channel:{}", p.channel);
        let Address::Channel { name } = address::parse(&raw, "channel")? else {
            return Err(RpcError::invalid_params("channel: not a channel name"));
        };
        let sender = self.sender(w.conn(), caller)?;
        let member = match (&p.member, &sender.session) {
            (None, _) => sender.address.clone(),
            (Some(m), Some(_)) if *m != sender.address => {
                return Err(sessions::tokens::forbidden(
                    "a session joins and leaves channels only as itself",
                ));
            }
            (Some(m), _) => m.clone(),
        };
        match address::parse(&member, "member")? {
            Address::Agent { .. } | Address::Human { .. } => {}
            Address::Run { .. } | Address::Ext { .. } => {
                return Err(RpcError::invalid_params(
                    "member: channels hold sessions and people here, not runs or a gateway's names",
                ));
            }
            Address::Channel { .. } => {
                return Err(RpcError::invalid_params(
                    "member: a channel cannot join a channel",
                ));
            }
        }
        let now = kernel::now_ms();
        if join {
            w.conn().execute(
                "INSERT OR IGNORE INTO channels (name, created_at_ms) VALUES (?1, ?2)",
                (&name, now),
            )?;
            w.conn().execute(
                "INSERT OR IGNORE INTO channel_members (channel, member) VALUES (?1, ?2)",
                (&name, &member),
            )?;
        } else {
            w.conn().execute(
                "DELETE FROM channel_members WHERE channel = ?1 AND member = ?2",
                (&name, &member),
            )?;
        }
        let members = store::channel_members(w.conn(), &name)?
            .ok_or_else(|| RpcError::not_found(format!("no channel `{name}`")))?;
        let channel = Channel { name, members };
        w.emit(
            "channel.changed",
            &ChannelEvent {
                channel: channel.clone(),
            },
        )?;
        Ok(channel)
    }
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    table.add_event(event::<ChannelEvent>(
        "channel.changed",
        "A channel was created or its members changed.",
        "Replace the channel whose `name` matches with `channel`, or append it.",
    ));
    table.add_snapshot(snapshot("channels", list));
    let join = mail.clone();
    table.add(
        method(
            "channel.join",
            "Join a channel, creating it if it is new.",
            move |ctx, p: MemberParams| {
                ctx.kernel
                    .write(|w| join.membership(w, ctx.caller, &p, true))
            },
        )
        .positional(&["channel"])
        .access(Access::Session),
    );
    let leave = mail.clone();
    table.add(
        method(
            "channel.leave",
            "Leave a channel.",
            move |ctx, p: MemberParams| {
                ctx.kernel
                    .write(|w| leave.membership(w, ctx.caller, &p, false))
            },
        )
        .positional(&["channel"])
        .access(Access::Session),
    );
    table.add(
        method(
            "channel.list",
            "List channels and their members.",
            |ctx, _: ListParams| {
                Ok(ChannelList {
                    channels: ctx.kernel.read(list)?,
                })
            },
        )
        .reads()
        .access(Access::Session),
    );
}
