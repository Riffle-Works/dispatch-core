//! Where each kind of notification goes (E3): the desktop, a paired phone,
//! both or neither, as the person sets it.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::inbox::{Kind, Notification};

/// Where one kind goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Channels {
    pub desktop: bool,
    pub phone: bool,
}

/// A person's delivery settings: per kind, over the defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub kinds: BTreeMap<Kind, Channels>,
}

/// Every kind reaches the desktop; what asks something of you (assigned,
/// mentioned, a reminder, overdue) reaches the phone too.
pub fn default_channels(kind: Kind) -> Channels {
    Channels {
        desktop: true,
        phone: matches!(
            kind,
            Kind::Assigned | Kind::Mentioned | Kind::Reminder | Kind::Overdue
        ),
    }
}

/// Where a notification of `kind` goes under `settings`.
pub fn channels(settings: &Settings, kind: Kind) -> Channels {
    settings
        .kinds
        .get(&kind)
        .copied()
        .unwrap_or_else(|| default_channels(kind))
}

/// Of `fresh` notifications (not yet delivered, read, archived or
/// snoozed), the ones each channel gets.
pub fn route<'a>(
    settings: &Settings,
    fresh: &'a [Notification],
) -> (Vec<&'a Notification>, Vec<&'a Notification>) {
    let desktop = fresh
        .iter()
        .filter(|n| channels(settings, n.kind).desktop)
        .collect();
    let phone = fresh
        .iter()
        .filter(|n| channels(settings, n.kind).phone)
        .collect();
    (desktop, phone)
}
