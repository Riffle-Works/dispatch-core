//! Outbound webhooks (O1): a project's events, posted to a URL as they
//! happen, signed, and tried again with backoff when the receiver fails.
//!
//! `webhook.add` names a project, a URL and the events wanted (`task.*`
//! by default) and gives the signing secret once. Each delivery carries
//! `X-Dispatch-Signature: sha256=<hmac>` over `<timestamp>.<body>`, with
//! the timestamp in `X-Dispatch-Timestamp`. The core's timer queues new
//! events and posts what is due (`deliver::run_due`).

mod deliver;
mod model;
mod store;

use kernel::methods::{MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::task::board::Board;
pub use deliver::run_due;
use store::{Delivery, Hook};

/// Deliveries `webhook.deliveries` shows.
const SHOWN: i64 = 100;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AddParams {
    project: String,
    /// An http or https URL to post each event to.
    url: String,
    /// Events to send: names (`task.changed`), families (`task.*`) or `*`.
    /// `task.*` when left out.
    events: Option<Vec<String>>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Added {
    /// Signs every delivery. Shown this once.
    secret: String,
    #[serde(flatten)]
    hook: Hook,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct HookList {
    hooks: Vec<Hook>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdParams {
    id: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Removed {
    removed: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct DeliveryList {
    /// Newest first.
    deliveries: Vec<Delivery>,
}

fn add(ctx: &kernel::methods::Ctx<'_>, p: AddParams) -> Result<Added, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    model::check_url(&p.url).map_err(RpcError::invalid_params)?;
    let events = p.events.unwrap_or_else(|| vec!["task.*".into()]);
    if events.is_empty() {
        return Err(RpcError::invalid_params("name at least one event"));
    }
    for e in &events {
        model::check_pattern(e).map_err(RpcError::invalid_params)?;
    }
    let secret = format!("whsec_{}", kernel::random_hex(32));
    let now = kernel::now_ms();
    let hook = ctx
        .kernel
        .write(|w| store::add(w.conn(), &project.id, &p.url, &secret, &events, now))?;
    Ok(Added { secret, hook })
}

/// The hook `id`, once the caller may reach its project (to change it
/// when `write`).
fn hook_of(ctx: &kernel::methods::Ctx<'_>, id: i64, write: bool) -> Result<Hook, RpcError> {
    let hook = ctx
        .kernel
        .read(|conn| store::one(conn, id))?
        .ok_or_else(|| RpcError::not_found(format!("no webhook {id}")))?
        .hook;
    if write {
        Board::project(ctx, &hook.project)?;
    } else {
        Board::project_to_read(ctx, &hook.project)?;
    }
    Ok(hook)
}

/// Add this module's methods.
pub fn register(table: &mut MethodTable, _board: &Board) {
    table.add_migrations(store::MIGRATIONS);
    table.add(
        method(
            "webhook.add",
            "Post a project's events to a URL as they happen, signed.\n\nEach delivery carries \
             `X-Dispatch-Signature: sha256=<hmac>` of `<X-Dispatch-Timestamp>.<body>` under the \
             secret, shown once. A failed delivery is tried again with backoff, up to 8 times.",
            add,
        )
        .positional(&["url"])
        .cli_fills(&["project"])
        .render(|v| {
            format!(
                "Webhook {} added. Its secret, shown once:\n{}",
                v["id"],
                v["secret"].as_str().unwrap_or("")
            )
        }),
    );
    table.add(
        method(
            "webhook.list",
            "List a project's webhooks: never their secrets.",
            |ctx, p: ListParams| {
                let project = Board::project(ctx, &p.project)?;
                let hooks = ctx
                    .kernel
                    .read(|conn| store::all(conn, Some(&project.id)))?;
                Ok(HookList {
                    hooks: hooks.into_iter().map(|a| a.hook).collect(),
                })
            },
        )
        .cli_fills(&["project"]),
    );
    table.add(
        method(
            "webhook.remove",
            "Remove a webhook and its queued deliveries.",
            |ctx, p: IdParams| {
                hook_of(ctx, p.id, true)?;
                let removed = ctx.kernel.write(|w| store::remove(w.conn(), p.id))?;
                Ok(Removed { removed })
            },
        )
        .positional(&["id"]),
    );
    table.add(
        method(
            "webhook.deliveries",
            "A webhook's latest deliveries: what was sent, how it went, when it is tried next.",
            |ctx, p: IdParams| {
                hook_of(ctx, p.id, false)?;
                Ok(DeliveryList {
                    deliveries: ctx
                        .kernel
                        .read(|conn| store::deliveries(conn, p.id, SHOWN))?,
                })
            },
        )
        .positional(&["id"]),
    );
}

#[cfg(test)]
mod tests;
