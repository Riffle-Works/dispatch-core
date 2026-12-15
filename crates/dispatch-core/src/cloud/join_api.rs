//! `cloud.join`, `cloud.place` and `cloud.clone`: what puts a cloud machine
//! in your teams and gives it its copy of a shared project.

use std::sync::Arc;

use kernel::methods::{MethodTable, method};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Cloud;
use super::team::Joined;
use crate::links::Links;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct JoinParams {
    /// The machine, as `machine list` names it.
    machine: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct JoinedAll {
    teams: Vec<Joined>,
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
            "Join one of your machines to each of your teams, so runs started `--on` it reach \
             your shared projects. It is given this core's way to each team's host and an \
             invite from here; nothing else is asked of you.",
            move |ctx, p: JoinParams| {
                let teams = super::team::join_all(ctx.kernel, &l, &p.machine)?;
                Ok(JoinedAll { teams })
            },
        )
        .positional(&["machine"])
        .render(|v| {
            let said: Vec<String> = v["teams"]
                .as_array()
                .into_iter()
                .flatten()
                .map(super::team::line)
                .collect();
            if said.is_empty() {
                "You are in no team yet.".into()
            } else {
                said.join("\n")
            }
        }),
    );
    let l = links.clone();
    table.add(method(
        "cloud.place",
        "The id of a machine's copy of one of your shared projects, made when missing: \
         it joins the team, clones the repo and links the project. A project only on this \
         machine is refused with the command that shares it.",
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
