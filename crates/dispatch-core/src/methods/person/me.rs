//! `person.me`: where the operator stands in a project. The access check in
//! `methods::caller` asks it, through the method table, while the store is
//! held, so asked by `id` it reads only the project's line and never takes
//! the store. Keep it that way: a store lock here would deadlock every
//! method that reaches a project.

use home::people::{self, Role};
use kernel::methods::{Ctx, Transport};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{PersonView, view};
use crate::methods::caller;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MeParams {
    /// Project id or name.
    project: Option<String>,
    /// The project's id, read from its line alone: what the core's own
    /// access check asks with, in process only.
    id: Option<String>,
}

/// Where the operator stands in a project. A session sees the person it
/// works for.
#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeView {
    pub project: String,
    /// The operator, when they are one of the project's people.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<PersonView>,
    /// Their role, when they are one of its people.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    /// Whether the project lists any people.
    pub directory: bool,
    /// Whether any of its people is an owner or admin.
    pub managed: bool,
    /// Whether the project is private: shut to anyone not one of its people.
    pub private: bool,
}

/// Whether `id` is a project id this core makes (`p-` and hex), so it is
/// safe as a file name.
fn is_project_id(id: &str) -> bool {
    id.strip_prefix("p-")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
}

pub(super) fn me(board: &Board, ctx: &Ctx<'_>, p: &MeParams) -> Result<MeView, RpcError> {
    let id = match (&p.id, &p.project) {
        // Only the core itself, in process, asks past the access check.
        (Some(id), None) if ctx.caller.transport == Transport::InProcess => id.clone(),
        (Some(_), None) => {
            return Err(RpcError::invalid_params(
                "`id` is the core's own access check; name the project with `project`",
            ));
        }
        (None, Some(key)) => Board::project_to_read(ctx, key)?.id,
        _ => {
            return Err(RpcError::invalid_params(
                "name the project by `project` or by `id`, one of them",
            ));
        }
    };
    if !is_project_id(&id) {
        return Err(RpcError::invalid_params(format!(
            "`{id}` is not a project id"
        )));
    }
    // A project whose line was never opened here holds no people yet;
    // asking `homes` for it would make an empty one.
    let line = board.homes.attachments(&id).with_extension("db");
    if !line.exists() {
        return Ok(MeView {
            project: id,
            ..MeView::default()
        });
    }
    let actor = caller::operator_actor();
    let device = board.links.secrets().device_id();
    let held = Project {
        id: id.clone(),
        name: id.clone(),
        path: String::new(),
        added_at_ms: 0,
        home: None,
        repo: None,
        subdir: None,
        parent: None,
    };
    board.read_replica(&held, |log| {
        let state = log.state();
        let all = people::people(state);
        let person = people::operator(state, &actor, device.as_deref()).and_then(|(handle, _)| {
            let item = state.collections.get(people::PERSON)?.get(&handle)?;
            view(&held, &handle, item)
        });
        Ok(MeView {
            project: id.clone(),
            role: person.as_ref().map(|p| p.person.role),
            person,
            directory: !all.is_empty(),
            managed: all.iter().any(|(_, p)| p.role.manages()),
            private: people::is_private(state),
        })
    })
}
