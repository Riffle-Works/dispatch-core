//! An issue's values as Linear's input, and the inputs that need their
//! own call: a cycle's id by number, and archiving.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{Linear, api};
use crate::http::Http;
use crate::merge::Values;
use crate::tracker::{Issue, Result};

impl<H: Http> Linear<H> {
    /// Archive or unarchive an issue when `values` says to and it is not
    /// so already. Says whether it changed.
    pub(super) fn archive(&self, now: &Issue, values: &Values) -> Result<bool> {
        let Some(want) = values.get("archived").and_then(Value::as_bool) else {
            return Ok(false);
        };
        if want == now.archived {
            return Ok(false);
        }
        let q = if want {
            "mutation($id: String!) { issueArchive(id: $id) { success } }"
        } else {
            "mutation($id: String!) { issueUnarchive(id: $id) { success } }"
        };
        self.query(q, &json!({ "id": now.id }))?;
        Ok(true)
    }

    /// The id of the team's cycle numbered `n`.
    pub(super) fn cycle_id(&self, n: u64) -> Result<String> {
        if let Some(found) = self.cycles.borrow().as_ref() {
            return found
                .get(&n)
                .cloned()
                .ok_or_else(|| api(format!("Linear has no cycle {n} in this team")));
        }
        let data = self.query(
            "query($f: CycleFilter) { cycles(filter: $f, first: 250) { nodes { id number } } }",
            &json!({ "f": { "team": { "id": { "eq": self.team } } } }),
        )?;
        let map: BTreeMap<u64, String> = data["cycles"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| Some((c["number"].as_u64()?, c["id"].as_str()?.to_owned())))
            .collect();
        *self.cycles.borrow_mut() = Some(map);
        self.cycle_id(n)
    }

    /// Canonical values as Linear's issue input.
    pub(super) fn input(&self, values: &Values) -> Result<Value> {
        let mut input = serde_json::Map::new();
        for (field, value) in values {
            match field.as_str() {
                "title" => {
                    input.insert("title".into(), value.clone());
                }
                "body" => {
                    input.insert("description".into(), value.clone());
                }
                "priority" => {
                    input.insert("priority".into(), value.clone());
                }
                "assignee" => {
                    input.insert("assigneeId".into(), value.clone());
                }
                "status" => {
                    let name = value.as_str().unwrap_or("").to_lowercase();
                    let id =
                        self.names("states")?.get(&name).cloned().ok_or_else(|| {
                            api(format!("Linear has no state `{name}` in this team"))
                        })?;
                    input.insert("stateId".into(), Value::from(id));
                }
                "labels" => {
                    let known = self.names("labels")?;
                    let ids: Vec<String> = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|n| {
                            known
                                .get(n)
                                .cloned()
                                .ok_or_else(|| api(format!("Linear has no label `{n}`")))
                        })
                        .collect::<Result<_>>()?;
                    input.insert("labelIds".into(), Value::from(ids));
                }
                "container" => {
                    input.insert("projectId".into(), value["project"].clone());
                    input.insert("projectMilestoneId".into(), value["milestone"].clone());
                }
                "parent" => {
                    input.insert("parentId".into(), value.clone());
                }
                "estimate" | "dueDate" => {
                    input.insert(field.clone(), value.clone());
                }
                "cycle" => {
                    let id = match value.as_u64() {
                        None => Value::Null,
                        Some(n) => Value::from(self.cycle_id(n)?),
                    };
                    input.insert("cycleId".into(), id);
                }
                _ => {}
            }
        }
        Ok(Value::Object(input))
    }
}
