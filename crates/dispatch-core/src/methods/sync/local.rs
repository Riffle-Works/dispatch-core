//! A project's board as the sync's [`Local`]: reads the line's tasks and
//! writes through home's rules as the sync's own actor, never as a person.

use std::collections::BTreeMap;

use home::model::{self, StatusModel};
use home::{Ack, Command};
use integrate::engine::{Incoming, Local, LocalComment, LocalTask};
use integrate::merge::Values;
use kernel::methods::Ctx;
use serde_json::{Value, json};

use crate::methods::project::Project;
use crate::methods::task::board::{Board, cid_or_new, random_hex, refused};

/// Who the sync writes as.
pub const ACTOR: &str = "agent:dispatch-sync";

pub struct BoardLocal<'a> {
    pub board: &'a Board,
    pub ctx: &'a Ctx<'a>,
    pub project: &'a Project,
    pub model: &'a StatusModel,
    /// Links other projects on this core hold: external to project id.
    pub elsewhere: BTreeMap<String, String>,
}

impl std::fmt::Debug for BoardLocal<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoardLocal")
            .field("project", &self.project.id)
            .finish_non_exhaustive()
    }
}

impl BoardLocal<'_> {
    fn submit(&self, command: &Command) -> Result<Ack, String> {
        let ack = self
            .board
            .submit_as(self.ctx, self.project, &cid_or_new(None), ACTOR, command)
            .map_err(|e| e.message)?;
        match ack {
            Ack::Refused(r) => Err(refused(r).message),
            other => Ok(other),
        }
    }

    /// Set a project's own status or lead (its container fields), keeping
    /// the rest; a null clears it.
    fn set_container(
        &self,
        id: &str,
        status: Option<Value>,
        lead: Option<Value>,
    ) -> Result<(), String> {
        let mut c = self
            .board
            .read_replica(self.project, |log| {
                Ok(home::containers::container(log.state(), id))
            })
            .map_err(|e| e.message)?;
        let text = |v: Value| v.as_str().map(str::to_owned);
        if let Some(s) = status {
            c.status = text(s);
        }
        if let Some(l) = lead {
            c.lead = text(l);
        }
        let value = serde_json::to_value(&c).map_err(|e| e.to_string())?;
        self.submit(&Command::Collection {
            kind: home::containers::CONTAINER.to_owned(),
            id: id.to_owned(),
            op: json!({ "op": "put", "value": value }),
        })
        .map(|_| ())
    }

    /// Make a task from board fields.
    fn create_task(&self, fields: Values) -> Result<String, String> {
        model::validate(&fields, self.model).map_err(|e| e.to_string())?;
        let mut full = model::defaults(self.model);
        full.extend(fields);
        let id = format!("t-{}", random_hex());
        match self.submit(&Command::Create {
            id: id.clone(),
            fields: full,
        })? {
            Ack::Applied { renamed, .. } => Ok(renamed.unwrap_or(id)),
            _ => Err("a create was answered oddly".into()),
        }
    }

    /// Append a record of `kind` to a task.
    pub fn append(&self, id: &str, kind: &str, entry: Value) -> Result<(), String> {
        self.submit(&Command::Append {
            id: id.to_owned(),
            kind: kind.to_owned(),
            entry,
        })
        .map(|_| ())
    }
}

/// A comment record as the sync sees it.
fn comment(task: &str, record: &home::Record) -> LocalComment {
    let entry = &record.entry;
    LocalComment {
        key: format!("{task}/{}", record.seq),
        text: entry
            .as_str()
            .or_else(|| entry["body"].as_str())
            .unwrap_or("")
            .to_owned(),
        author: entry["author"].as_str().map(str::to_owned),
        external: entry["external"].as_str().map(str::to_owned),
    }
}

impl Local for BoardLocal<'_> {
    fn linked_elsewhere(&mut self, external: &str) -> Option<String> {
        self.elsewhere.get(external).cloned()
    }

    fn tasks(&mut self) -> Result<Vec<LocalTask>, String> {
        self.board
            .read_replica(self.project, |log| {
                Ok(log
                    .state()
                    .tasks
                    .iter()
                    .filter(|(_, t)| !t.removed)
                    .map(|(id, t)| {
                        let mut fields: Values = t
                            .fields
                            .iter()
                            .map(|(k, f)| (k.clone(), f.value.clone()))
                            .collect();
                        if fields.get("kind").and_then(Value::as_str) == Some("project") {
                            let c = home::containers::container(log.state(), id);
                            fields.insert("containerStatus".into(), json!(c.status));
                            fields.insert("lead".into(), json!(c.lead));
                        }
                        LocalTask {
                            id: id.clone(),
                            updated: fields
                                .get("updated")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            fields,
                            authors: t
                                .fields
                                .iter()
                                .map(|(k, f)| (k.clone(), f.actor.clone()))
                                .collect(),
                            comments: t
                                .records
                                .iter()
                                .filter(|r| r.kind == "comment")
                                .map(|r| comment(id, r))
                                .collect(),
                        }
                    })
                    .collect())
            })
            .map_err(|e| e.message)
    }

    fn create(&mut self, mut fields: Values) -> Result<String, String> {
        let status = fields.remove("containerStatus");
        let lead = fields.remove("lead");
        let id = self.create_task(fields)?;
        if status.as_ref().is_some_and(|v| !v.is_null())
            || lead.as_ref().is_some_and(|v| !v.is_null())
        {
            self.set_container(&id, status, lead)?;
        }
        Ok(id)
    }

    fn set(&mut self, id: &str, mut fields: Values) -> Result<(), String> {
        let status = fields.remove("containerStatus");
        let lead = fields.remove("lead");
        if status.is_some() || lead.is_some() {
            self.set_container(id, status, lead)?;
        }
        if fields.is_empty() {
            return Ok(());
        }
        model::validate(&fields, self.model).map_err(|e| e.to_string())?;
        self.submit(&Command::Set {
            id: id.to_owned(),
            fields,
            base: std::collections::BTreeMap::new(),
        })
        .map(|_| ())
    }

    fn comment(&mut self, id: &str, c: &Incoming) -> Result<(), String> {
        let entry = json!({
            "body": c.body,
            "author": c.author,
            "source": c.source,
            "external": c.external,
            "untrusted": true,
        });
        self.submit(&Command::Append {
            id: id.to_owned(),
            kind: "comment".into(),
            entry,
        })
        .map(|_| ())
    }

    fn note(&mut self, id: &str, text: &str) -> Result<(), String> {
        self.submit(&Command::Append {
            id: id.to_owned(),
            kind: "ledger".into(),
            entry: json!({ "text": text, "by": "sync" }),
        })
        .map(|_| ())
    }
}

/// The `external` links the sync wrote in other projects on this core that
/// are connected to the same service, team and repository as `linked`, so a
/// second connection to one team never copies the first one's issues again.
pub fn links_elsewhere(
    board: &Board,
    ctx: &Ctx<'_>,
    linked: &super::store::Linked,
) -> BTreeMap<String, String> {
    let same = |l: &super::store::Linked| {
        l.project != linked.project
            && l.provider == linked.provider
            && l.settings.team == linked.settings.team
            && l.settings.repo == linked.settings.repo
    };
    let Ok(others) = ctx.kernel.read(|conn| {
        let peers: Vec<String> = super::store::list(conn, None)?
            .into_iter()
            .filter(|l| same(l))
            .map(|l| l.project)
            .collect();
        Ok(crate::methods::project::all(conn)?
            .into_iter()
            .filter(|p| peers.contains(&p.id))
            .collect::<Vec<_>>())
    }) else {
        return BTreeMap::new();
    };
    let mut links = BTreeMap::new();
    for other in &others {
        let _ = board.read_replica(other, |log| {
            for t in log.state().tasks.values().filter(|t| !t.removed) {
                let Some(field) = t.fields.get("external") else {
                    continue;
                };
                if field.actor != ACTOR {
                    continue;
                }
                if let Some(ext) = field.value.as_str() {
                    links.insert(ext.to_owned(), other.id.clone());
                }
            }
            Ok(())
        });
    }
    links
}
