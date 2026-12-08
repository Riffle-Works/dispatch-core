//! `notification.settings`, `notification.setSettings` and
//! `notification.deliver` (E3): where each kind goes, and handing what is
//! fresh to the desktop and the phone as events. Each notification is
//! delivered once; snoozing one makes it fresh again when the snooze ends.

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use notify::delivery::{self, Channels, Settings};
use notify::inbox::Kind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::inbox::{Item, ListParams, list};
use super::store;
use crate::methods::caller::me_actor;
use crate::methods::task::board::Board;

/// Older than this, a notification is not pushed when first delivered: the
/// first `deliver` does not replay a person's whole history.
const STALE_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetParams {
    /// The kind to change.
    kind: Kind,
    /// Show it on this machine's desktop. Unchanged when absent.
    desktop: Option<bool>,
    /// Push it to your paired phone. Unchanged when absent.
    phone: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SettingsView {
    /// Every kind, with where it goes.
    kinds: Vec<KindChannels>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct KindChannels {
    kind: Kind,
    #[serde(flatten)]
    channels: Channels,
}

/// What one delivery handed to each channel.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Delivered {
    person: String,
    notifications: Vec<Item>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Delivery {
    desktop: Vec<Item>,
    phone: Vec<Item>,
}

fn view(s: &Settings) -> SettingsView {
    SettingsView {
        kinds: Kind::ALL
            .iter()
            .map(|k| KindChannels {
                kind: *k,
                channels: delivery::channels(s, *k),
            })
            .collect(),
    }
}

fn set(ctx: &Ctx<'_>, p: &SetParams) -> Result<SettingsView, RpcError> {
    let actor = me_actor(ctx)?;
    ctx.kernel.write(|w| {
        let mut s = store::settings(w.conn(), &actor)?;
        let mut c = delivery::channels(&s, p.kind);
        c.desktop = p.desktop.unwrap_or(c.desktop);
        c.phone = p.phone.unwrap_or(c.phone);
        s.kinds.insert(p.kind, c);
        store::set_settings(w.conn(), &actor, &s)?;
        Ok(view(&s))
    })
}

/// Hand what is fresh to each channel, as `notification.desktop` and
/// `notification.phone` events, and mark it delivered.
fn deliver(board: &Board, ctx: &Ctx<'_>) -> Result<Delivery, RpcError> {
    let actor = me_actor(ctx)?;
    let now_ms = kernel::now_ms();
    let inbox = list(board, ctx, &ListParams::default())?;
    ctx.kernel.write(|w| {
        let mut marks = store::marks(w.conn(), &actor)?;
        let settings = store::settings(w.conn(), &actor)?;
        let mut fresh = Vec::new();
        for item in inbox.notifications {
            let key = (item.project.clone(), item.notification.id.clone());
            let mut m = marks.remove(&key).unwrap_or_default();
            if !m.fresh(now_ms) {
                continue;
            }
            m.delivered = true;
            store::put(w.conn(), &actor, &key.0, &key.1, &m)?;
            if now_ms.saturating_sub(item.notification.at_ms) <= STALE_MS {
                fresh.push(item);
            }
        }
        let bare: Vec<_> = fresh.iter().map(|i| i.notification.clone()).collect();
        let (desktop, phone) = delivery::route(&settings, &bare);
        let pick = |chosen: &[&notify::inbox::Notification]| -> Vec<Item> {
            fresh
                .iter()
                .filter(|i| chosen.iter().any(|n| n.id == i.notification.id))
                .cloned()
                .collect()
        };
        let out = Delivery {
            desktop: pick(&desktop),
            phone: pick(&phone),
        };
        for (name, items) in [
            ("notification.desktop", &out.desktop),
            ("notification.phone", &out.phone),
        ] {
            if !items.is_empty() {
                w.emit(
                    name,
                    &Delivered {
                        person: actor.clone(),
                        notifications: items.clone(),
                    },
                )?;
            }
        }
        Ok(out)
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    table.add_event(event::<Delivered>(
        "notification.desktop",
        "Notifications to show on this machine's desktop.",
        "Show each as an OS notification; nothing in the snapshot changes.",
    ));
    table.add_event(event::<Delivered>(
        "notification.phone",
        "Notifications to push to the person's paired phone.",
        "Push each to the phone; nothing in the snapshot changes.",
    ));
    table.add(
        method(
            "notification.settings",
            "Where each kind of notification goes: the desktop, your phone, both or neither.",
            move |ctx, _: Nothing| {
                let actor = me_actor(ctx)?;
                let s = ctx.kernel.read(|conn| store::settings(conn, &actor))?;
                Ok(view(&s))
            },
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "notification.setSettings",
            "Choose where one kind of notification goes.",
            move |ctx, p: SetParams| set(ctx, &p),
        )
        .access(Access::Session)
        .positional(&["kind"]),
    );
    let b = board.clone();
    table.add(
        method(
            "notification.deliver",
            "Hand your fresh notifications to the desktop and your phone, each once.",
            move |ctx, _: Nothing| deliver(&b, ctx),
        )
        .access(Access::Session),
    );
}
