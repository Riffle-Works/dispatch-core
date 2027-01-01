//! The `session.*` methods.

use std::sync::Arc;

use kernel::methods::{Access, Caller, MethodTable, event, method, snapshot};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::registry::{Removed, SessionEvent, Sessions, TeammateEvent};
use crate::store::{self, Observed, Session};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    /// Include sessions that ended (they are kept for a day).
    #[serde(default)]
    ended: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SessionList {
    sessions: Vec<Session>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GetParams {
    /// The session's id or address.
    session: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AuthParams {
    /// The session's token, from `DISPATCH_SESSION_TOKEN`.
    token: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LabelParams {
    /// The session's id or address. A session labels itself and may leave
    /// it out.
    session: Option<String>,
    /// What it is working on, 1 to 200 characters.
    label: String,
}

pub(crate) fn register_events(table: &mut MethodTable, sessions: &Arc<Sessions>) {
    table.add_event(event::<SessionEvent>(
        "session.started",
        "A session started: a terminal, or an agent that joined.",
        "Append `session` to `sessions`.",
    ));
    table.add_event(event::<SessionEvent>(
        "session.changed",
        "A session's status, label or observed state changed.",
        "Replace the session whose `id` matches with `session`.",
    ));
    table.add_event(event::<Removed>(
        "session.removed",
        "A session that ended a day ago was forgotten.",
        "Remove the session whose `id` matches from `sessions`.",
    ));
    table.add_event(event::<TeammateEvent>(
        "session.teammate",
        "A teammate's session in a shared project started, changed, ended or was \
         forgotten. It carries its `machine` and `device`; only its own core can act on it.",
        "Replace the session whose `id` matches with `session`, or append `session` when \
         none does. Without `session`, remove the session whose `id` matches from `sessions`.",
    ));
    // This machine's sessions, then teammates' in the projects it shares,
    // as `session.list` with `ended` shows them.
    let all = sessions.clone();
    table.add_snapshot(snapshot("sessions", move |conn| {
        let mut list = all.reader.list(conn)?;
        list.extend(all.teammates(conn)?);
        Ok(list)
    }));
}

pub(crate) fn register_methods(table: &mut MethodTable, sessions: &Arc<Sessions>) {
    let list = sessions.clone();
    table.add(
        method(
            "session.list",
            "List the sessions on this machine and where each one is, then \
             teammates' sessions in the projects this core shares (each with \
             its `machine`; only its own core can act on it).",
            move |ctx, p: ListParams| {
                let mut all = ctx.kernel.read(|c| {
                    let mut all = list.reader.list(c)?;
                    all.extend(list.teammates(c)?);
                    Ok(all)
                })?;
                if !p.ended {
                    all.retain(|s| s.observed != Some(Observed::Ended));
                }
                Ok(SessionList { sessions: all })
            },
        )
        .reads()
        .access(Access::Session)
        .render(render_list),
    );
    let get = sessions.clone();
    table.add(
        method(
            "session.get",
            "Show one session.",
            move |ctx, p: GetParams| ctx.kernel.read(|c| get.reader.find(c, &p.session)),
        )
        .reads()
        .positional(&["session"])
        .access(Access::Session)
        .render(line),
    );
    let label = sessions.clone();
    table.add(
        method(
            "session.label",
            "Say what a session is working on.",
            move |ctx, p: LabelParams| {
                let text = p.label.trim();
                if text.is_empty() || text.chars().count() > 200 || text.contains('\n') {
                    return Err(RpcError::invalid_params(
                        "a label is one line of 1 to 200 characters",
                    ));
                }
                ctx.kernel.write(|w| {
                    let s = label.target(w.conn(), ctx.caller, p.session.as_deref())?;
                    store::set_label(w.conn(), &s.id, text)?;
                    label.emit_changed(w, &s.id)?;
                    label.reader.find(w.conn(), &s.id)
                })
            },
        )
        .positional(&["session", "label"])
        .access(Access::Session)
        .render(line),
    );
    let auth = sessions.clone();
    table.add(
        method(
            "session.auth",
            "Act as a session from now on, on this connection.\n\n\
             Present the token the core gave the session's program in \
             `DISPATCH_SESSION_TOKEN`. Every later call on the connection is that \
             session's: it may not act as the operator or on other sessions' things.",
            move |ctx, p: AuthParams| {
                let slot = ctx.stream.ok_or_else(|| {
                    RpcError::new(ErrorKind::Unavailable, "this transport keeps no identity")
                })?;
                auth.wait_for_start(&p.token);
                let (n, session) = ctx.kernel.read(|c| auth.authenticate(c, &p.token))?;
                slot.become_caller(Caller::session(ctx.caller.transport, n));
                Ok(session)
            },
        )
        .access(Access::Public)
        .render(line),
    );
}

fn line(s: &Value) -> String {
    let state = s["state"].as_str().unwrap_or("-");
    let label = s["label"]
        .as_str()
        .map(|l| format!("  \"{l}\""))
        .unwrap_or_default();
    let place = s["cwd"].as_str().unwrap_or("");
    format!(
        "{}  {}  {state}  {place}{label}",
        s["id"].as_str().unwrap_or("?"),
        s["kind"].as_str().unwrap_or("?"),
    )
}

fn render_list(v: &Value) -> String {
    let lines: Vec<String> = v["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(line)
        .collect();
    if lines.is_empty() {
        "No sessions.".into()
    } else {
        lines.join("\n")
    }
}
