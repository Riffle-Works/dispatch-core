//! `message.wake` and `message.policy`: a session says what may start a
//! turn of it, and the operator says who may wake sessions here.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address;
use crate::mail::Mail;
use crate::wake::{self, May, Wake};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WakeParams {
    /// What may start a turn: `never`, `direct` (any mail sent to it
    /// directly) or `blocking` (blocking questions, and granted urgent
    /// mail). Leave out to read the setting.
    wake: Option<Wake>,
    /// Whose setting. A session leaves this out: it is its own, and it
    /// may set no other. The operator names a session's address, or a
    /// run's (`run:<id>`), whose setting comes before any its sessions made.
    address: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct WakeSetting {
    address: String,
    /// The setting given, or none: then it is what the address's kind
    /// starts with (`blocking` for a run, `never` for anything else).
    wake: Option<Wake>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PolicyParams {
    /// A sender's address, or a prefix ending in `*` (`ext:discord/*`,
    /// `agent:<device>/*`). Leave out to read the list.
    sender: Option<String>,
    /// `wake`: its mail may start a turn where the session's setting
    /// agrees. `mail`: it only waits in the inbox.
    may: Option<May>,
    /// Take the sender off the list.
    #[serde(default)]
    remove: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Entry {
    sender: String,
    may: May,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Policy {
    /// Longest match decides. A sender no entry names may wake when it is
    /// this core's own or a teammate's, and may only leave mail when a
    /// gateway speaks for it.
    senders: Vec<Entry>,
}

/// A sender or prefix as the list keeps it.
fn entry_ok(sender: &str) -> Result<(), RpcError> {
    let plain = sender.strip_suffix('*').unwrap_or(sender);
    let ok = !plain.is_empty()
        && sender.len() <= 256
        && plain.contains(':')
        && plain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(RpcError::invalid_params(format!(
            "sender: `{sender}` is no address or prefix"
        ))
        .hint("An address (agent:<device>/<session>, ext:<gateway>/<name>) or a prefix ending in `*`."))
    }
}

/// Refuse a prefix that takes in more than one gateway (`ext:*`,
/// `ext:disc*`). Removing a gateway takes its entries off the list, which
/// only works when every `ext:` prefix names one whole gateway
/// (`ext:discord/*`): a wider one would outlive the gateway and let the
/// next holder of a matching name wake agents on old permission. Only
/// adding is refused, so a wide entry already on the list can be removed.
fn one_gateway(sender: &str) -> Result<(), RpcError> {
    let Some(prefix) = sender.strip_suffix('*') else {
        return Ok(());
    };
    let names_gateway = prefix.strip_prefix("ext:").is_none_or(|rest| {
        rest.split_once('/')
            .is_some_and(|(gateway, _)| !gateway.is_empty())
    });
    if names_gateway {
        Ok(())
    } else {
        Err(
            RpcError::invalid_params(format!("sender: `{sender}` takes in more than one gateway"))
                .hint("Name one gateway: `ext:<gateway>/*`."),
        )
    }
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    let wake_of = mail.clone();
    table.add(
        method(
            "message.wake",
            "Say what may start a turn of a session's agent, or read the setting.\n\n\
             Mail always waits in the inbox. For an agent the core can start a turn of \
             (a run's, between turns or at its next tool call), mail its setting takes \
             becomes that turn, with words from outside this core fenced. A run starts \
             as `blocking`: only a blocking question sent to it directly, or urgent mail \
             the sender's hourly quota granted, wakes it. A session you drive by hand \
             cannot be given a turn it did not ask for, so its mail stays a line on its \
             next tool result whatever the setting. What the operator sets on a run's \
             address decides for the run, whatever its sessions set for themselves.",
            move |ctx, p: WakeParams| {
                ctx.kernel.write(|w| {
                    let sender = wake_of.sender(w.conn(), ctx.caller)?;
                    let address = match (&p.address, &sender.session) {
                        (None, _) => sender.address.clone(),
                        // Its own address only: a run's address is the
                        // operator's to set, and what is set there wins.
                        (Some(named), Some(_)) if *named != sender.address => {
                            return Err(sessions::tokens::forbidden(format!(
                                "`{}` sets only its own wake setting",
                                sender.address
                            )));
                        }
                        (Some(named), _) => {
                            address::parse(named, "address")?;
                            named.clone()
                        }
                    };
                    if let Some(setting) = p.wake {
                        wake::set_setting(w.conn(), &address, setting)?;
                    }
                    Ok(WakeSetting {
                        wake: wake::setting_of(w.conn(), std::slice::from_ref(&address))?,
                        address,
                    })
                })
            },
        )
        .access(Access::Session),
    );
    table.add(method(
        "message.policy",
        "Say who may wake this core's sessions, or read the list.\n\n\
         A sender on the list as `wake` may start a turn of a session whose own \
         setting agrees (`message.wake`); one listed as `mail` may only leave mail. \
         A sender no entry names may wake when it is one of this core's own sessions \
         or a teammate's, and may only leave mail when a gateway speaks for it. \
         A prefix for gateway senders names one gateway (`ext:<gateway>/*`); its \
         entries go when the gateway is removed.",
        move |ctx, p: PolicyParams| {
            ctx.kernel.write(|w| {
                if let Some(sender) = &p.sender {
                    entry_ok(sender)?;
                    match (p.may, p.remove) {
                        (_, true) => wake::set_policy(w.conn(), sender, None)?,
                        (Some(may), false) => {
                            one_gateway(sender)?;
                            wake::set_policy(w.conn(), sender, Some(may))?;
                        }
                        (None, false) => {
                            return Err(RpcError::invalid_params(
                                "may: say `wake` or `mail` for the sender, or `remove` it",
                            ));
                        }
                    }
                }
                Ok(Policy {
                    senders: wake::policy(w.conn())?
                        .into_iter()
                        .map(|(sender, may)| Entry { sender, may })
                        .collect(),
                })
            })
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_takes_an_address_or_a_prefix() {
        for ok in [
            "ext:discord/hadi",
            "ext:discord/*",
            "agent:Ab-c_9/*",
            "human:Ab-c_9",
        ] {
            assert!(entry_ok(ok).is_ok(), "{ok}");
        }
        for bad in ["", "*", "hadi", "ext:dis cord/*", "ext:discord/\n"] {
            assert!(entry_ok(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_gateway_prefix_names_one_whole_gateway() {
        for ok in [
            "ext:discord/*",
            "ext:discord/ha*",
            "ext:discord/hadi",
            "agent:*",
            "agent:Ab-c_9/*",
        ] {
            assert!(one_gateway(ok).is_ok(), "{ok}");
        }
        for wide in ["ext:*", "ext:disc*", "ext:discord*", "ext:/*"] {
            assert!(one_gateway(wide).is_err(), "{wide}");
        }
    }
}
