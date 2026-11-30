//! `gateway.grant`, `gateway.register`, `gateway.list` and
//! `gateway.remove`: the operator gives a session a gateway's name, the
//! session says who it speaks for, and the operator takes it away.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::gateway::{self, Gateway, Name};
use crate::mail::Mail;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GrantParams {
    /// The gateway's name, as it stands in `ext:<gateway>/<name>`: lowercase
    /// letters, digits, `.`, `_` and `-`.
    gateway: String,
    /// The session that will hold it: its id or address.
    session: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RegisterParams {
    /// The gateway's own name, as it stands in `ext:<gateway>/<name>`.
    gateway: String,
    /// Everyone it speaks for now: the whole list, replacing the last.
    names: Vec<Name>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveParams {
    /// The gateway to take away, with its names.
    gateway: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Gateways {
    gateways: Vec<Gateway>,
}

/// One gateway as the list has it now.
fn shown(conn: &rusqlite::Connection, name: &str) -> Result<Gateway, RpcError> {
    gateway::list(conn)?
        .into_iter()
        .find(|g| g.name == name)
        .ok_or_else(|| RpcError::internal("the gateway just written is gone"))
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    table.add_migrations(gateway::MIGRATIONS);
    let granting = mail.clone();
    table.add(
        method(
            "gateway.grant",
            "Give a gateway's name to one session.\n\n\
             Only the session given a name may register who it speaks for \
             (`gateway.register`) and send as `ext:<gateway>/<name>`. The gateway \
             starts speaking for nobody. Giving a name to the session that already \
             holds it changes nothing; a name another session holds is refused until \
             it is taken away (`gateway.remove`).",
            move |ctx, p: GrantParams| {
                ctx.kernel.write(|w| {
                    gateway::name_ok(&p.gateway)?;
                    let session = granting.sessions.reader.find(w.conn(), &p.session)?;
                    gateway::grant(w.conn(), &p.gateway, &session.id, kernel::now_ms())?;
                    shown(w.conn(), &p.gateway)
                })
            },
        )
        .positional(&["gateway", "session"]),
    );
    let registering = mail.clone();
    table.add(
        method(
            "gateway.register",
            "Say who the calling session's gateway speaks for.\n\n\
             A gateway is a program holding a session here that speaks for people or \
             agents elsewhere. The operator gives its session the gateway's name first \
             (`gateway.grant`); a name not given to the calling session is refused. \
             Each name it gives is then addressed \
             `ext:<gateway>/<name>`: mail to it is delivered to the gateway's session \
             (read it with `message.inbox`, which can hold until mail comes), its `to` \
             naming who it is for, and the gateway sends or replies with `as` set to \
             the name speaking. `names` is the whole list each time. A gateway's name \
             belongs to the session it was given to; join with the same key to keep \
             it across restarts. Words that come in this way are fenced before an \
             agent reads them and wake nobody until the operator allows it \
             (`message.policy`).",
            move |ctx, p: RegisterParams| {
                ctx.kernel.write(|w| {
                    let sender = registering.sender(w.conn(), ctx.caller)?;
                    let Some(session) = &sender.session else {
                        return Err(RpcError::invalid_params(
                            "a gateway is a session: join one (`session.join`) and register as it",
                        ));
                    };
                    gateway::name_ok(&p.gateway)?;
                    let names = gateway::checked(p.names)?;
                    gateway::set_names(w.conn(), &p.gateway, &session.id, &names)?;
                    shown(w.conn(), &p.gateway)
                })
            },
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "gateway.list",
            "List the gateways here and everyone each speaks for.",
            move |ctx, _: NoParams| {
                ctx.kernel.read(|c| {
                    Ok(Gateways {
                        gateways: gateway::list(c)?,
                    })
                })
            },
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "gateway.remove",
            "Take a gateway away, with its names and what they were allowed. Mail to \
             them is refused from then on; what was already delivered stays where it \
             is. Every `message.policy` entry for `ext:<gateway>/...` goes too, so \
             whoever is given the name next wakes nobody until the operator allows it \
             again.",
            move |ctx, p: RemoveParams| {
                ctx.kernel.write(|w| {
                    gateway::remove(w.conn(), &p.gateway)?;
                    Ok(Gateways {
                        gateways: gateway::list(w.conn())?,
                    })
                })
            },
        )
        .positional(&["gateway"]),
    );
}
