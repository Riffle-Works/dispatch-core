//! `cloud.join`, `cloud.place` and `cloud.clone`: what puts a cloud machine
//! in your teams and gives it its copy of a shared project.

use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Cloud;
use super::consent::{Allowed, Shown};
use super::team::Joined;
use crate::links::Links;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct JoinParams {
    /// The machine, as `machine list` names it.
    machine: String,
    /// Your teams to join it to, by id. Joining gives it a team's keys.
    teams: Vec<String>,
    /// For an agent: the gate its person approved for exactly this.
    approval: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct JoinedAll {
    teams: Vec<Joined>,
    /// Asked of an agent: the gate its person answers first.
    #[serde(skip_serializing_if = "Option::is_none")]
    asked: Option<String>,
}

/// Join the teams named, with the person's consent.
fn join(ctx: &Ctx<'_>, links: &Links, p: &JoinParams) -> Result<JoinedAll, RpcError> {
    super::check::safe_component("machine", &p.machine)?;
    super::team::picked(&super::team::teams(ctx.kernel)?, &p.teams)
        .map_err(RpcError::invalid_params)?;
    let shown = Shown::new("join", &p.machine, None, None, &[], &p.teams);
    match super::consent::allow(ctx, &shown, p.approval.as_deref())? {
        Allowed::Asked(gate) => Ok(JoinedAll {
            teams: Vec::new(),
            asked: Some(gate),
        }),
        Allowed::Go(by) => {
            let teams = super::team::join_picked(ctx.kernel, links, by, &p.machine, &p.teams)?;
            Ok(JoinedAll { teams, asked: None })
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PlaceParams {
    machine: String,
    /// This core's project: its id, name or folder.
    project: String,
    /// Wait until this task shows on that machine's copy of the board.
    task: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Placed {
    /// The project's id on that machine.
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CloneParams {
    /// What `git clone` takes.
    url: String,
    /// The folder's name under this core's clones.
    name: String,
}

pub fn register(table: &mut MethodTable, cloud: &Arc<Cloud>, links: &Arc<Links>) {
    let l = links.clone();
    table.add(
        method(
            "cloud.join",
            "Join one of your machines to the teams you name, so runs started `--on` it reach \
             those shared projects. It is given this core's way to each team's host and an \
             invite from here. An agent asks you first through a gate.",
            move |ctx, p: JoinParams| join(ctx, &l, &p),
        )
        .positional(&["machine"])
        .access(Access::Session)
        .render(|v| {
            if let Some(gate) = v["asked"].as_str() {
                return format!("Asked your person: gate {gate}. Once they approve, call again with --approval {gate}.");
            }
            let said: Vec<String> = v["teams"]
                .as_array()
                .into_iter()
                .flatten()
                .map(super::team::line)
                .collect();
            if said.is_empty() {
                "No team named.".into()
            } else {
                said.join("\n")
            }
        }),
    );
    let l = links.clone();
    table.add(method(
        "cloud.place",
        "The id of a machine's copy of one of your shared projects, made when missing: it \
         clones the repo and links the project. The machine must be in the project's team \
         already (`cloud join`); a project only on this machine is refused with the command \
         that shares it.",
        move |ctx, p: PlaceParams| {
            let project =
                super::place::place(ctx.kernel, &l, &p.machine, &p.project, p.task.as_deref())?;
            Ok(Placed { project })
        },
    ));
    let c = cloud.clone();
    table.add(method(
        "cloud.clone",
        "Clone a repo once into this core's clones folder, for a shared project's copy; \
         `GH_TOKEN` signs in to GitHub when set.",
        move |_ctx, p: CloneParams| super::place::clone(&c, &p.url, &p.name),
    ));
}
