//! Cloud machines: `cloud.check` says what this machine has for setting one
//! up, and `cloud.add` sets one up over SSH or on Railway, links it as a
//! machine, copies the sign-ins the person agreed to, and ends with a test.

pub mod check;
pub mod cli;
pub mod consent;
pub mod detect;
pub mod image;
mod join_api;
mod keep;
pub mod place;
pub mod railway;
pub mod shell;
pub mod signins;
pub mod ssh;
pub mod team;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::links::Links;
use crate::links::server::Reach;
use crate::methods::machine::{Machine, cloud_name_free, link_cloud};
use shell::{Cmd, Shell};

/// What cloud setup needs from the core.
#[derive(Debug)]
pub struct Cloud {
    /// Where each Railway machine keeps the folder linked to its project.
    pub dir: PathBuf,
    pub shell: Arc<dyn Shell>,
}

/// One setup step, as it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub name: String,
    /// What it did or found.
    pub said: String,
}

impl Step {
    pub fn done(name: &str, said: String) -> Step {
        Step {
            name: name.into(),
            said,
        }
    }
}

/// A target set up: how to reach its core, and how to test its agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub reach: Vec<String>,
    pub steps: Vec<Step>,
    pub agent_test: Option<Cmd>,
    pub notes: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CheckParams {}

/// What this machine has for setting up a cloud machine.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Found {
    /// Hosts named in `~/.ssh/config`, for `cloud add ssh <host>`.
    ssh_hosts: Vec<String>,
    railway: detect::Railway,
    /// The agents' sign-ins here that a cloud machine can be given.
    sign_ins: Vec<signins::SignIn>,
    /// Your teams, by id, with the machine hosting each.
    teams: Vec<TeamHere>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TeamHere {
    id: String,
    host: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AddParams {
    /// `ssh` (a box of yours) or `railway` (a service in your Railway account).
    target: String,
    /// For `ssh`: the host, as `ssh` takes it (`user@host` or a config name).
    host: Option<String>,
    /// What to call the machine here (default `cloud`).
    name: Option<String>,
    /// The sign-ins the person agreed to copy there: `claude`, `github`,
    /// `codex`. None are copied unless named.
    #[serde(default)]
    sign_ins: Vec<String>,
    /// A token from `claude setup-token`, when this core's environment has none.
    claude_token: Option<String>,
    /// For `railway`: the workspace, when the account has several.
    workspace: Option<String>,
    /// How long to wait for the core there to answer (default 30 s over SSH,
    /// 120 s on Railway, whose first deploy pulls an image).
    wait_seconds: Option<u64>,
    /// Your teams to join it to, by id (`cloud check` lists them). None
    /// unless named: joining gives the machine a team's keys.
    #[serde(default)]
    teams: Vec<String>,
    /// For an agent: the gate its person approved for exactly this.
    approval: Option<String>,
}

/// What `cloud.add` came to: the machine set up, or a gate asked.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AddAnswer {
    #[serde(flatten)]
    added: Option<Added>,
    /// Asked of an agent: the gate its person answers. Once they approve,
    /// call again with `approval` set to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    asked: Option<String>,
}

/// What a test saw.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Observed {
    ok: bool,
    said: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Added {
    machine: Machine,
    steps: Vec<Step>,
    /// Whether the core there answered, and with what version.
    core: Observed,
    /// The agent there asked for one word with the copied sign-in; absent
    /// when it has no `claude`.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<Observed>,
    /// What still needs the person, such as tools the machine lacks.
    notes: Vec<String>,
    /// Each of your teams it joined, so `--on` reaches your shared projects.
    teams: Vec<team::Joined>,
}

fn found(ctx: &Ctx<'_>, cloud: &Cloud) -> Result<Found, RpcError> {
    let teams = team::teams(ctx.kernel)?
        .into_iter()
        .map(|(id, host)| TeamHere { id, host })
        .collect();
    Ok(Found {
        ssh_hosts: detect::ssh_hosts_here(),
        railway: detect::railway_here(&*cloud.shell),
        sign_ins: signins::gather(&*cloud.shell, None).0,
        teams,
    })
}

/// Refuse what is wrong before anyone is asked: the gate shows only what can
/// run. For Railway, the workspace it will use, resolved now so it is shown.
fn checked(
    ctx: &Ctx<'_>,
    cloud: &Cloud,
    p: &AddParams,
    name: &str,
) -> Result<Option<String>, RpcError> {
    check::safe_component("machine", name)?;
    cloud_name_free(ctx.kernel, name)?;
    match (p.target.as_str(), p.host.as_deref()) {
        ("ssh", Some(host)) => check::host(host)?,
        ("ssh", None) => {
            return Err(RpcError::invalid_params("`ssh` needs a host")
                .hint("`cloud add ssh <host>`; `cloud check` lists your SSH config's hosts."));
        }
        ("railway", _) => {}
        (other, _) => {
            return Err(RpcError::invalid_params(format!(
                "`{other}` is not a cloud target; use `ssh` or `railway`"
            )));
        }
    }
    let workspace = if p.target == "railway" {
        let who = detect::railway_here(&*cloud.shell);
        if !who.signed_in {
            return Err(RpcError::conflict("the Railway CLI is not signed in here")
                .hint("Run `railway login`, then this again."));
        }
        Some(railway::workspace(&who.workspaces, p.workspace.as_deref())?)
    } else {
        None
    };
    signins::chosen(Vec::new(), &p.sign_ins).map_err(RpcError::invalid_params)?;
    team::picked(&team::teams(ctx.kernel)?, &p.teams).map_err(RpcError::invalid_params)?;
    if p.claude_token.is_some()
        && consent::who(ctx.caller.tier, ctx.caller.transport) != consent::Who::Person
    {
        return Err(RpcError::invalid_params(
            "only you pass a `claudeToken`, from your own terminal",
        ));
    }
    Ok(workspace)
}

/// Check, ask or take consent, then set up.
fn add_answer(
    ctx: &Ctx<'_>,
    cloud: &Cloud,
    links: &Links,
    p: &AddParams,
) -> Result<AddAnswer, RpcError> {
    let name = p.name.clone().unwrap_or_else(|| "cloud".into());
    let workspace = checked(ctx, cloud, p, &name)?;
    let shown = consent::Shown::new(
        "add",
        &name,
        Some(&p.target),
        p.host.as_deref(),
        &p.sign_ins,
        &p.teams,
    )
    .in_workspace(workspace.as_deref());
    match consent::allow(ctx, &shown, p.approval.as_deref())? {
        consent::Allowed::Asked(gate) => Ok(AddAnswer {
            added: None,
            asked: Some(gate),
        }),
        consent::Allowed::Go(by) => Ok(AddAnswer {
            added: Some(add(ctx, cloud, links, p, by, workspace.as_deref())?),
            asked: None,
        }),
    }
}

/// Set up the target, then link, then test.
fn add(
    ctx: &Ctx<'_>,
    cloud: &Cloud,
    links: &Links,
    p: &AddParams,
    by: kernel::methods::Caller,
    workspace: Option<&str>,
) -> Result<Added, RpcError> {
    let name = p.name.clone().unwrap_or_else(|| "cloud".into());
    let (_, secrets) = signins::gather(&*cloud.shell, p.claude_token.as_deref());
    let secrets = signins::chosen(secrets, &p.sign_ins).map_err(RpcError::invalid_params)?;
    let version = kernel::VERSION;
    let person = sessions::operator_name().unwrap_or_else(sessions::operator_from_env);
    let (setup, wait) = match (p.target.as_str(), p.host.as_deref()) {
        ("ssh", Some(host)) => (
            ssh::setup(&*cloud.shell, host, version, &secrets, &person)?,
            30,
        ),
        ("ssh", None) => {
            return Err(RpcError::invalid_params("`ssh` needs a host")
                .hint("`cloud add ssh <host>`; `cloud check` lists your SSH config's hosts."));
        }
        ("railway", _) => {
            image::ready(version)?;
            // The workspace the person was shown, resolved before asking.
            let ws = workspace.unwrap_or_default().to_owned();
            let dir = cloud.dir.join(&name);
            std::fs::create_dir_all(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
            let setup =
                railway::setup(&*cloud.shell, &dir, &name, &ws, version, &secrets, &person)?;
            (setup, 120)
        }
        (other, _) => {
            return Err(RpcError::invalid_params(format!(
                "`{other}` is not a cloud target; use `ssh` or `railway`"
            )));
        }
    };
    let machine = link_cloud(
        ctx.kernel,
        links,
        &name,
        &Reach::Command(setup.reach.clone()),
        &p.target,
    )?;
    let core = test_core(
        links,
        &name,
        Duration::from_secs(p.wait_seconds.unwrap_or(wait)),
    );
    let agent = setup.agent_test.as_ref().filter(|_| core.ok).map(|cmd| {
        let out = cloud.shell.run(cmd);
        Observed {
            ok: out.ok && !out.stdout.trim().is_empty(),
            said: out.said(),
        }
    });
    let teams = if core.ok {
        team::join_picked(ctx.kernel, links, by, &name, &p.teams)?
    } else {
        Vec::new()
    };
    let mut notes = setup.notes;
    notes.push(format!(
        "Next: `dispatch-core run start <task> --on {name}`."
    ));
    Ok(Added {
        machine: Machine {
            status: links.status(&name),
            ..machine
        },
        steps: setup.steps,
        core,
        agent,
        notes,
        teams,
    })
}

/// Wait for the link to come up, then ask the core there what it is.
fn test_core(links: &Links, name: &str, wait: Duration) -> Observed {
    let until = Instant::now() + wait;
    loop {
        let status = links.status(name);
        if status.state == "up" {
            return match links.call(name, "core.status", json!({})) {
                Ok(v) => Observed {
                    ok: true,
                    said: format!(
                        "dispatch-core {} answers",
                        v["version"].as_str().unwrap_or("?")
                    ),
                },
                Err(e) => Observed {
                    ok: false,
                    said: e.message,
                },
            };
        }
        if Instant::now() >= until {
            let why = status
                .error
                .unwrap_or_else(|| format!("its link is {}", status.state));
            return Observed {
                ok: false,
                said: format!("no answer yet: {why}"),
            };
        }
        crate::links::blocking(|| std::thread::sleep(Duration::from_millis(250)));
    }
}

fn render_added(v: &serde_json::Value) -> String {
    if let Some(gate) = v["asked"].as_str() {
        return format!(
            "Asked your person: gate {gate}. Once they approve, call again with --approval {gate}."
        );
    }
    let mut lines = Vec::new();
    for s in v["steps"].as_array().into_iter().flatten() {
        lines.push(format!(
            "✓ {}: {}",
            s["name"].as_str().unwrap_or(""),
            s["said"].as_str().unwrap_or("")
        ));
    }
    let mark = |o: &serde_json::Value| if o["ok"] == true { "✓" } else { "✗" };
    lines.push(format!(
        "{} core: {}",
        mark(&v["core"]),
        v["core"]["said"].as_str().unwrap_or("")
    ));
    if v["agent"].is_object() {
        lines.push(format!(
            "{} agent: {}",
            mark(&v["agent"]),
            v["agent"]["said"].as_str().unwrap_or("")
        ));
    }
    lines.extend(v["teams"].as_array().into_iter().flatten().map(team::line));
    lines.extend(
        v["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_owned)),
    );
    lines.join("\n")
}

pub fn register(table: &mut MethodTable, cloud: &Arc<Cloud>, links: &Arc<Links>) {
    table.add_migrations(consent::MIGRATIONS);
    join_api::register(table, cloud, links);
    let c = cloud.clone();
    table.add(method(
        "cloud.check",
        "What this machine has for setting up a cloud machine: the hosts in your SSH config, \
         whether the Railway CLI is signed in, and which agent sign-ins could be copied.",
        move |ctx, _: CheckParams| found(ctx, &c),
    ));
    let (c, l) = (cloud.clone(), links.clone());
    table.add(
        method(
            "cloud.add",
            "Set up a machine for runs: your own box over SSH, or a service in your Railway \
             account.\n\nInstalls this release there (over SSH the release build, on Railway its \
             Docker image with a volume at /data), copies the sign-ins you name, links it as a \
             machine, and tests that its core and agent answer.",
            move |ctx, p: AddParams| add_answer(ctx, &c, &l, &p),
        )
        .positional(&["target", "host"])
        // An agent may ask; it goes on only with its person's yes (`consent`).
        .access(Access::Session)
        .render(render_added),
    );
}
