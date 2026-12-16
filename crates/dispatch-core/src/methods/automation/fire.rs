//! Firing an automation: once this machine approved it (`approval`) and
//! past the rate limit, a conversation of its own and an Overseer turn in
//! it with the automation's instructions. An unapproved firing waits on
//! the person instead; one the limit drops is counted, never saved up.

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::approval;
use super::decide::{self, DEFAULT_PER_HOUR};
use super::prompt::{Told, prompt};
use super::store::{self, Row};
use crate::methods::overseer::automate;
use crate::methods::overseer::live::Live;

/// One firing to start.
pub struct Fire<'a> {
    pub project: &'a str,
    pub id: &'a str,
    /// The automation's value, as its collection holds it.
    pub value: &'a Value,
    /// What happened, in a line.
    pub why: String,
    pub dry: bool,
    /// A person ran it by hand (`automation.run`).
    pub manual: bool,
    /// The task that set it off, if one did: its grants cover that task
    /// alone.
    pub task: Option<&'a str>,
}

/// An automation's grants, by name.
pub fn grants(value: &Value) -> Vec<String> {
    value["grants"]
        .as_array()
        .map(|g| {
            g.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// An automation's cap on firings an hour.
pub fn cap(value: &Value) -> u64 {
    value["maxPerHour"].as_u64().unwrap_or(DEFAULT_PER_HOUR)
}

/// Start `f`, or say why not. Answers the firing as it stands: `running`,
/// or `failed` when its turn did not start.
pub fn fire(kernel: &Kernel, live: &Live, f: &Fire<'_>) -> Result<Row, RpcError> {
    let now = kernel::now_ms();
    let fingerprint = approval::fingerprint(f.value);
    let approved = kernel.write(|w| {
        if approval::approved(w.conn(), f.project, f.id)?.as_deref() == Some(&fingerprint) {
            return Ok(true);
        }
        approval::ask(w.conn(), f.project, f.id, &fingerprint)?;
        store::dropped(w.conn(), f.project, f.id, "it waits on your approval")?;
        Ok(false)
    })?;
    if !approved {
        return Err(RpcError::conflict(format!(
            "automation `{}` is not approved on this machine as it stands, so it did not fire",
            f.id
        ))
        .hint("`automation.approve` approves it, after `automation.get` shows what it does."));
    }
    let admitted = kernel.write(|w| {
        let load = store::load(w.conn(), f.project, f.id, now)?;
        match decide::admit(&load, cap(f.value), f.manual) {
            Ok(()) => Ok(Ok(())),
            Err(why) => {
                store::dropped(w.conn(), f.project, f.id, &why)?;
                Ok(Err(why))
            }
        }
    })?;
    if let Err(why) = admitted {
        return Err(RpcError::conflict(format!(
            "automation `{}` did not fire: {why}",
            f.id
        )));
    }
    let name = f.value["name"].as_str().unwrap_or(f.id).to_owned();
    let granted = grants(f.value);
    let conversation = automate::open(kernel, f.id, f.project, &name)?;
    let row = Row {
        id: format!("af-{}", kernel::random_hex(4)),
        project: f.project.to_owned(),
        automation: f.id.to_owned(),
        name: name.clone(),
        conversation: Some(conversation.id.clone()),
        why: f.why.clone(),
        grants: granted.clone(),
        dry: f.dry,
        manual: f.manual,
        task: f.task.map(str::to_owned),
        state: "starting".into(),
        error: None,
        at_ms: now,
        ended_ms: None,
    };
    kernel.write(|w| store::insert(w.conn(), &row))?;
    let said = prompt(&Told {
        name: &name,
        project: f.project,
        why: &f.why,
        instructions: f.value["instructions"].as_str().unwrap_or_default(),
        grants: &granted,
        dry: f.dry,
        task: f.task,
        mark: &kernel::random_hex(8),
    });
    let started = automate::start(kernel, live, &conversation.id, &said);
    kernel.write(|w| match &started {
        Ok(_) => store::set_state(w.conn(), &row.id, "running", None),
        Err(err) => store::set_state(w.conn(), &row.id, "failed", Some(&err.message)),
    })?;
    if let Err(err) = &started {
        let _ = automate::end_if_over(kernel, &conversation.id);
        crate::server::log(&format!("automation {}: {}", f.id, err.message));
    }
    kernel.read(|conn| store::get(conn, &row.id))
}

/// Settle every running firing whose turn is over: its conversation ends
/// and the firing is `done`.
pub fn settle(kernel: &Kernel) -> Result<(), RpcError> {
    for f in kernel.read(store::running)? {
        let over = match &f.conversation {
            Some(c) => automate::end_if_over(kernel, c)?,
            None => true,
        };
        if over {
            kernel.write(|w| store::set_state(w.conn(), &f.id, "done", None))?;
        }
    }
    Ok(())
}
