//! `automation.set`, and what it and `automation.run` refuse. Nothing here
//! approves what it writes: only `automation.approve`, given the
//! fingerprint its person was shown, does. Turning an automation on, or
//! firing it by hand (a dry run too), needs it approved as it stands; with
//! the fingerprint the caller was shown, a version changed since is
//! refused. Switching an approved automation on or off from here, and
//! nothing else, keeps its approval: what it does is what was approved.

use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::{Map, Value, json};

use super::types::{Entry, SetParams};
use super::{approval, entry, found, templates, tools};
use crate::methods::collection;
use crate::methods::overseer::automate;
use crate::methods::task::board::{Board, random_hex};

/// Each grant must be an action the Overseer knows.
fn check_grants(grants: &[String]) -> Result<(), RpcError> {
    let known: Vec<&str> = automate::actions_known()
        .iter()
        .chain(tools::TOOL_GRANTS)
        .copied()
        .collect();
    match grants.iter().find(|g| !known.contains(&g.as_str())) {
        Some(bad) => Err(RpcError::invalid_params(format!(
            "`{bad}` is not an action or tool; grant any of: {}",
            known.join(", ")
        ))),
        None => Ok(()),
    }
}

fn changed_since(id: &str) -> RpcError {
    RpcError::conflict(format!(
        "automation `{id}` changed since you were shown it, so nothing was done"
    ))
    .hint("`automation.get` shows it as it stands, with its fingerprint.")
}

fn not_approved(id: &str, what: &str) -> RpcError {
    RpcError::conflict(format!(
        "automation `{id}` is not approved on this machine as it stands, so it was not {what}"
    ))
    .hint("`automation.approve` approves it, after `automation.get` shows what it does.")
}

/// Whether a change may be written. `now` is the automation as it stands
/// (its fingerprint, and whether it is approved), `None` for a new one;
/// `shown` the fingerprint the caller was shown; `enabling` whether the
/// change turns it on.
pub fn may_set(
    id: &str,
    now: Option<(&str, bool)>,
    shown: Option<&str>,
    enabling: bool,
) -> Result<(), RpcError> {
    if let Some(shown) = shown
        && now.is_none_or(|(print, _)| print != shown)
    {
        return Err(changed_since(id));
    }
    if enabling && now.is_some_and(|(_, approved)| !approved) {
        return Err(not_approved(id, "turned on"));
    }
    Ok(())
}

/// Whether an automation may be fired by hand: approved as it stands
/// (`print`), and the version `shown`, when the caller names one.
pub fn may_run(id: &str, print: &str, shown: Option<&str>, approved: bool) -> Result<(), RpcError> {
    if shown.is_some_and(|s| s != print) {
        return Err(changed_since(id));
    }
    if !approved {
        return Err(not_approved(id, "fired"));
    }
    Ok(())
}

/// Whether a write keeps the approval the automation had: it was approved,
/// the change only switched it on or off, and what landed is what was
/// meant (nothing else changed it between the read and the write).
pub fn keeps_approval(
    was_approved: bool,
    fields: &Map<String, Value>,
    meant: &str,
    now: &str,
) -> bool {
    was_approved && fields.keys().all(|k| k == "enabled") && meant == now
}

pub fn set(b: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<Entry, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    if let Some(g) = &p.grants {
        check_grants(g)?;
    }
    let existing = match &p.id {
        Some(key) => found(b, ctx, &project, key).ok(),
        None => None,
    };
    let was_approved = match &existing {
        Some((id, value)) => ctx
            .kernel
            .read(|conn| approval::is_approved(conn, &project.id, id, value))?,
        None => false,
    };
    let print_now = existing.as_ref().map(|(_, v)| approval::fingerprint(v));
    let named = existing
        .as_ref()
        .map(|(id, _)| id.clone())
        .or_else(|| p.id.clone())
        .unwrap_or_default();
    may_set(
        &named,
        print_now.as_deref().map(|print| (print, was_approved)),
        p.fingerprint.as_deref(),
        p.enabled == Some(true),
    )?;
    let mut fields = Map::new();
    if let Some(key) = &p.template {
        let t = templates::find(key).ok_or_else(|| {
            RpcError::invalid_params(format!(
                "no built-in automation `{key}`; `automation.templates` lists them"
            ))
        })?;
        fields.insert("name".into(), Value::from(t.name));
        fields.insert("trigger".into(), t.trigger);
        fields.insert("instructions".into(), Value::from(t.instructions));
        fields.insert("grants".into(), Value::from(t.grants));
        fields.insert("template".into(), Value::from(t.key));
    }
    for (k, v) in [
        ("name", p.name.map(Value::from)),
        ("trigger", p.trigger),
        ("instructions", p.instructions.map(Value::from)),
        ("grants", p.grants.map(Value::from)),
        ("enabled", p.enabled.map(Value::from)),
        ("maxPerHour", p.max_per_hour.map(Value::from)),
    ] {
        if let Some(v) = v {
            fields.insert(k.into(), v);
        }
    }
    // What the caller meant to store: their fields laid on the version as
    // it stood. A change that lands from elsewhere between the read and
    // the write makes the stored value differ.
    let mut meant = existing
        .as_ref()
        .and_then(|(_, v)| v.as_object().cloned())
        .unwrap_or_default();
    let (id, op) = if let Some((id, _)) = existing {
        meant.extend(fields.clone());
        (id, json!({ "op": "patch", "fields": fields }))
    } else {
        fields.entry("enabled").or_insert(Value::Bool(true));
        meant.extend(fields.clone());
        let id = p.id.unwrap_or_else(|| format!("au-{}", random_hex()));
        (id, json!({ "op": "put", "value": fields }))
    };
    let item = collection::write(b, ctx, &project, "automation", &id, op)?;
    let print = approval::fingerprint(&item.value);
    let meant = approval::fingerprint(&Value::Object(meant));
    if keeps_approval(was_approved, &fields, &meant, &print) {
        let by = crate::methods::caller::principal(ctx);
        ctx.kernel
            .write(|w| approval::approve(w.conn(), &project.id, &id, &print, &by))?;
    }
    entry(ctx, &project, &id, &item.value)
}
