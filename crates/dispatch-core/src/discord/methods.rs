//! `discord.status`, `discord.reload` and `discord.disconnect`: the
//! operator's view of the built-in Discord gateway. Setting it up is the
//! CLI's `discord connect`, so the bot token never goes through the API.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Discord;
use super::bridge::{GATEWAY, address};
use super::config;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// Someone the Discord gateway speaks for.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Reached {
    /// `ext:discord/<name>`: write to them here.
    address: String,
    /// Their Discord user id.
    discord_id: String,
}

/// Where the built-in Discord gateway stands.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Status {
    /// Whether `dispatch-core discord connect` set it up here.
    configured: bool,
    /// The channel mail is posted in, by id.
    channel: Option<String>,
    people: Vec<Reached>,
    /// The gateway as `gateway.list` shows it, with its health.
    gateway: Option<Value>,
    /// What to do next, when something is missing.
    next: Option<String>,
}

fn status(discord: &Discord, kernel: &kernel::Kernel) -> Result<Status, RpcError> {
    let config = config::read(discord.secrets())?;
    let listed = kernel.call(
        kernel::methods::Caller::new(kernel::methods::Transport::InProcess),
        "gateway.list",
        json!({}),
    )?;
    let gateway = listed["gateways"]
        .as_array()
        .and_then(|all| all.iter().find(|g| g["name"] == GATEWAY))
        .cloned();
    let next = match (&config, gateway.as_ref().map(|g| g["health"].clone())) {
        (None, _) => Some("run `dispatch-core discord connect` to set it up".to_owned()),
        (Some(_), Some(h)) if h == "trouble" => {
            Some("see `report.detail`; fix it, then `dispatch-core discord reload`".to_owned())
        }
        _ => None,
    };
    Ok(Status {
        configured: config.is_some(),
        channel: config.as_ref().map(|c| c.channel.clone()),
        people: config
            .iter()
            .flat_map(|c| &c.people)
            .map(|p| Reached {
                address: address(&p.name),
                discord_id: p.id.clone(),
            })
            .collect(),
        gateway,
        next,
    })
}

pub fn register(table: &mut MethodTable, discord: &Arc<Discord>) {
    let looking = discord.clone();
    table.add(
        method(
            "discord.status",
            "Where the built-in Discord gateway stands.\n\n\
             Whether it is set up, the channel it posts in, everyone it speaks for \
             (`ext:discord/<name>`), and its health as `gateway.list` shows it. Set \
             it up with `dispatch-core discord connect`.",
            move |ctx, _: NoParams| status(&looking, ctx.kernel),
        )
        .access(Access::Operator),
    );
    let reloading = discord.clone();
    table.add(
        method(
            "discord.reload",
            "Start the built-in Discord gateway again from its settings.\n\n\
             `dispatch-core discord connect` calls this after it saves them.",
            move |ctx, _: NoParams| {
                reloading.restart()?;
                status(&reloading, ctx.kernel)
            },
        )
        .access(Access::Operator),
    );
    let leaving = discord.clone();
    table.add(
        method(
            "discord.disconnect",
            "Stop the built-in Discord gateway and forget its token and settings.\n\n\
             Its names are taken away (`gateway.remove`), so mail to them is \
             refused from then on.",
            move |ctx, _: NoParams| {
                leaving.stop();
                config::remove(leaving.secrets())?;
                let operator = kernel::methods::Caller::new(kernel::methods::Transport::InProcess);
                let _ = ctx
                    .kernel
                    .call(operator, "gateway.remove", json!({ "gateway": GATEWAY }));
                status(&leaving, ctx.kernel)
            },
        )
        .access(Access::Operator),
    );
}
