//! Asking the Overseer's person about a file outside the projects, and
//! keeping their yes as a grant of this conversation: `overseer.grants`
//! shows it, `overseer.revoke` ends it. Only the core raises this gate
//! (`gate.ask` refuses any client) and only a person answers one.

use std::path::PathBuf;

use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::decide::{Decided, decided, note, wait_on};
use super::live::{Live, say, set_waiting};
use super::reading::{self, Against, Reading, file_grant, folder_grant, folder_of};
use super::store::{self, Conversation};
use super::{grants, look};

/// The gate's type.
const GATE: &str = "file-read";

/// Where this user's cores keep their data: every session's, not only this
/// one's. `live` works in `<home>/<session>/overseer`.
fn core_home(live: &Live) -> PathBuf {
    let home = live.dir.ancestors().nth(2).unwrap_or(&live.dir);
    terminals::platform::canonical(home).unwrap_or_else(|_| home.to_owned())
}

/// Decide a `Read`; `gate` is the one it waited on, if it did.
pub fn read(
    live: &Live,
    ctx: &Ctx<'_>,
    c: &Conversation,
    input: &Value,
    gate: Option<&str>,
    folders: &[PathBuf],
) -> Result<Decided, RpcError> {
    if let Some(gate) = gate
        && let Some(stop) = answered(ctx, c, gate)?
    {
        return Ok(stop);
    }
    let allowed = ctx.kernel.read(|conn| grants::reads(conn, &c.id))?;
    let against = Against {
        folders,
        core: &core_home(live),
        grants: &allowed,
    };
    // Decided afresh after a yes too: the path may lead elsewhere by now.
    let refused = match reading::decide(input, &against) {
        Reading::Allow(path) => {
            let mut input = input.clone();
            input["file_path"] = json!(path);
            return Ok(Decided {
                input: Some(input),
                ..decided("allow", None, None)
            });
        }
        Reading::Ask(path) if gate.is_none() => return ask(ctx, c, &path),
        Reading::Ask(_) => format!(
            "{} What your person allowed does not cover where that path leads now; Read it again \
             to ask.",
            look::REFUSED
        ),
        Reading::Refuse(why) => why,
    };
    note(ctx, c, &format!("Read: refused, {refused}"))?;
    Ok(decided("deny", Some(refused), None))
}

fn ask(ctx: &Ctx<'_>, c: &Conversation, path: &str) -> Result<Decided, RpcError> {
    let inside = Caller {
        transport: Transport::InProcess,
        ..ctx.caller
    };
    let body = format!("The Overseer wants to read {path}");
    let data = json!({ "tool": "Read", "path": path, "folder": folder_of(path) });
    wait_on(ctx, inside, c, GATE, body, &data)
}

/// Take the answer to `gate`: a yes becomes a grant; anything that ends the
/// call here (still waiting, or a no) is answered.
fn answered(ctx: &Ctx<'_>, c: &Conversation, gate: &str) -> Result<Option<Decided>, RpcError> {
    let got = ctx
        .kernel
        .call(ctx.caller, "gate.get", json!({ "gate": gate }))?;
    let Some(answer) = got.get("answer").filter(|a| !a.is_null()) else {
        return Ok(Some(decided("wait", None, Some(gate.to_owned()))));
    };
    let data = &got["gate"]["data"];
    // A yes to any other gate of this session says nothing about a file.
    let Some(path) = data["path"].as_str().filter(|_| data["type"] == GATE) else {
        return Err(RpcError::invalid_params(format!(
            "gate `{gate}` does not ask to read a file"
        )));
    };
    let choice = answer["choice"].as_str().unwrap_or("deny");
    let given = match choice {
        "approve" => vec![file_grant(path)],
        "approve-folder" => vec![file_grant(path), folder_grant(folder_of(path))],
        _ => Vec::new(),
    };
    let by = answer["from"].as_str().unwrap_or_default();
    // Taken once: sent again after the grant was revoked, it grants nothing.
    let key = format!("read-answer:{gate}");
    ctx.kernel.write(|w| {
        if store::has_line(w.conn(), &c.id, &key)? {
            return Ok(());
        }
        let text = format!("Read: a person answered {choice}");
        say(w, &c.id, Some(&key), "system", &text, true)?;
        set_waiting(w, &c.id, None)?;
        grants::allow_reads(w.conn(), &given, by, &c.id)
    })?;
    if !given.is_empty() {
        return Ok(None);
    }
    let said = answer["body"]
        .as_str()
        .filter(|b| *b != choice)
        .map(|b| format!(" They said: {b}"))
        .unwrap_or_default();
    Ok(Some(decided(
        "deny",
        Some(format!(
            "Your person said no to reading {path}.{said} Go on without it, and do not ask again \
             unless they bring it up."
        )),
        None,
    )))
}
